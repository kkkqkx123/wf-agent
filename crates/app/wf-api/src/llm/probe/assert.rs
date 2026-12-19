//! One-line assertion language for probe runs.
//!
//! The shape borrows hurl's line-oriented assertions without parsing hurl
//! files: every line is `[not] <source> <operator> <expected>`. Sources are
//! fixed, operators are fixed, and there is deliberately no boolean
//! composition — several conditions are several lines, so a failure points
//! at exactly one expectation.

use regex::Regex;

use super::types::{AssertOutcome, ProbeResponse};

/// Max characters of an actual value carried back in a failure report.
const ACTUAL_PREVIEW_CHARS: usize = 200;

/// A grammar error. Kept apart from an evaluation failure so a typo never
/// reads as "the endpoint is broken".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssertSyntaxError {
    pub line: String,
    pub reason: String,
}

impl std::fmt::Display for AssertSyntaxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.line, self.reason)
    }
}

/// Where a value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Status,
    Header(String),
    JsonPath(Vec<Segment>),
    Body,
    Duration,
    StreamEvents,
    StreamFirst,
}

/// One step of the supported JSON path subset.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Field(String),
    Index(usize),
    Wildcard,
}

/// Comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Eq,
    Ne,
    Contains,
    Matches,
    Exists,
    Gt,
    Ge,
    Lt,
    Le,
}

/// Right-hand side, pre-parsed so evaluation never re-parses.
#[derive(Debug, Clone)]
struct Expected {
    text: String,
    number: Option<f64>,
    regex: Option<Regex>,
}

/// One parsed assertion line.
#[derive(Debug, Clone)]
pub struct Assertion {
    /// Original text, echoed back in the report.
    pub expr: String,
    negated: bool,
    source: Source,
    op: Op,
    expected: Expected,
}

/// Parse every line up front; a grammar error aborts before any request.
pub fn parse(lines: &[String]) -> Result<Vec<Assertion>, AssertSyntaxError> {
    let mut out = Vec::with_capacity(lines.len());
    for raw in lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push(parse_line(trimmed)?);
    }
    Ok(out)
}

fn syntax(line: &str, reason: &str) -> AssertSyntaxError {
    AssertSyntaxError {
        line: line.to_string(),
        reason: reason.to_string(),
    }
}

fn parse_line(line: &str) -> Result<Assertion, AssertSyntaxError> {
    let (negated, rest) = match line.strip_prefix("not ") {
        Some(rest) => (true, rest.trim_start()),
        None => (false, line),
    };

    let (source, rest) = parse_source(rest, line)?;
    let (op, rest) = parse_op(rest, line)?;
    let expected = parse_expected(op, rest, line)?;

    Ok(Assertion {
        expr: line.to_string(),
        negated,
        source,
        op,
        expected,
    })
}

/// Split off the source prefix and return the remainder.
fn parse_source<'a>(input: &'a str, line: &str) -> Result<(Source, &'a str), AssertSyntaxError> {
    if let Some(rest) = keyword_rest(input, "status") {
        return Ok((Source::Status, rest));
    }
    if let Some(rest) = keyword_rest(input, "duration") {
        return Ok((Source::Duration, rest));
    }
    if let Some(rest) = keyword_rest(input, "body") {
        return Ok((Source::Body, rest));
    }
    if let Some(rest) = keyword_rest(input, "stream.events") {
        return Ok((Source::StreamEvents, rest));
    }
    if let Some(rest) = keyword_rest(input, "stream.first") {
        return Ok((Source::StreamFirst, rest));
    }
    if let Some(rest) = keyword_rest(input, "header") {
        let (name, rest) = split_word(rest).ok_or_else(|| syntax(line, "header name missing"))?;
        return Ok((Source::Header(name.to_ascii_lowercase()), rest));
    }
    if let Some(rest) = keyword_rest(input, "jsonpath") {
        let (path, rest) = split_word(rest).ok_or_else(|| syntax(line, "json path missing"))?;
        let segments = parse_json_path(path).map_err(|reason| syntax(line, &reason))?;
        return Ok((Source::JsonPath(segments), rest));
    }
    Err(syntax(
        line,
        "unknown source; expected status, header, jsonpath, body, duration or stream.*",
    ))
}

/// Match a leading keyword that must be followed by whitespace.
fn keyword_rest<'a>(input: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(keyword)?;
    if rest.is_empty() {
        return None;
    }
    rest.char_indices()
        .next()
        .filter(|(_, ch)| ch.is_whitespace())
        .map(|(idx, _)| &rest[idx..])
        .map(str::trim_start)
        .filter(|rest| !rest.is_empty())
}

fn split_word(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let (head, tail) = input.split_at(idx);
    let tail = tail.trim_start();
    (!head.is_empty() && !tail.is_empty()).then_some((head, tail))
}

fn parse_op<'a>(input: &'a str, line: &str) -> Result<(Op, &'a str), AssertSyntaxError> {
    let (token, rest) = match split_word(input) {
        Some((token, rest)) => (token, rest),
        None => (input.trim(), ""),
    };
    let op = match token {
        "==" => Op::Eq,
        "!=" => Op::Ne,
        "contains" => Op::Contains,
        "matches" => Op::Matches,
        "exists" => Op::Exists,
        ">" => Op::Gt,
        ">=" => Op::Ge,
        "<" => Op::Lt,
        "<=" => Op::Le,
        other => {
            return Err(syntax(
                line,
                &format!(
                    "unknown operator '{other}'; expected ==, !=, contains, matches, exists or a comparison"
                ),
            ));
        }
    };
    if op == Op::Exists && !rest.trim().is_empty() {
        return Err(syntax(line, "exists takes no expected value"));
    }
    Ok((op, rest.trim()))
}

fn parse_expected(op: Op, raw: &str, line: &str) -> Result<Expected, AssertSyntaxError> {
    if op == Op::Exists {
        return Ok(Expected {
            text: String::new(),
            number: None,
            regex: None,
        });
    }
    if raw.is_empty() {
        return Err(syntax(line, "expected value missing"));
    }

    // `/.../` is a regex literal; the operator decides whether it is used as
    // a pattern or compared as text.
    if raw.len() > 2 && raw.starts_with('/') && raw.ends_with('/') {
        let pattern = &raw[1..raw.len() - 1];
        let regex =
            Regex::new(pattern).map_err(|err| syntax(line, &format!("invalid regex: {err}")))?;
        return Ok(Expected {
            text: pattern.to_string(),
            number: raw.parse::<f64>().ok(),
            regex: Some(regex),
        });
    }

    let text = strip_quotes(raw);
    Ok(Expected {
        text: text.clone(),
        number: text.parse::<f64>().ok(),
        regex: None,
    })
}

fn strip_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return trimmed[1..trimmed.len() - 1].to_string();
        }
    }
    trimmed.to_string()
}

/// Parse the supported subset: `$`, `.field`, `[index]`, `[*]`.
fn parse_json_path(path: &str) -> Result<Vec<Segment>, String> {
    let Some(mut rest) = path.strip_prefix('$') else {
        return Err("json path must start with '$'".to_string());
    };
    let mut segments = Vec::new();
    while !rest.is_empty() {
        if let Some(tail) = rest.strip_prefix('.') {
            let end = tail.find(['.', '[']).unwrap_or(tail.len());
            if end == 0 {
                return Err("empty field name in json path".to_string());
            }
            segments.push(Segment::Field(tail[..end].to_string()));
            rest = &tail[end..];
            continue;
        }
        if let Some(tail) = rest.strip_prefix('[') {
            let Some(close) = tail.find(']') else {
                return Err("unterminated '[' in json path".to_string());
            };
            let inner = &tail[..close];
            if inner == "*" {
                segments.push(Segment::Wildcard);
            } else {
                let index = inner
                    .parse::<usize>()
                    .map_err(|_| format!("bad array index '{inner}'"))?;
                segments.push(Segment::Index(index));
            }
            rest = &tail[close + 1..];
            continue;
        }
        return Err(format!("unexpected '{rest}' in json path"));
    }
    Ok(segments)
}

/// Evaluate parsed assertions against a captured response.
pub fn evaluate(assertions: &[Assertion], response: &ProbeResponse) -> Vec<AssertOutcome> {
    assertions
        .iter()
        .map(|assertion| evaluate_one(assertion, response))
        .collect()
}

fn evaluate_one(assertion: &Assertion, response: &ProbeResponse) -> AssertOutcome {
    // Resolve once and reuse: a jsonpath source parses the body, and doing
    // it twice for the preview needlessly doubles that work.
    let resolved = resolve(&assertion.source, response);
    let outcome = match &resolved {
        Ok(values) => compare(assertion, values),
        Err(reason) => (false, Some(reason.clone())),
    };
    let (mut passed, reason) = outcome;
    if assertion.negated {
        passed = !passed;
    }
    AssertOutcome {
        expr: assertion.expr.clone(),
        passed,
        actual: preview(&resolved.unwrap_or_default()),
        reason: if passed { None } else { reason },
    }
}

fn preview(values: &[String]) -> Option<String> {
    if values.is_empty() {
        return None;
    }
    let joined = values.join(", ");
    Some(truncate_chars(&joined, ACTUAL_PREVIEW_CHARS))
}

fn truncate_chars(input: &str, limit: usize) -> String {
    if input.chars().count() <= limit {
        return input.to_string();
    }
    let head: String = input.chars().take(limit).collect();
    format!("{head}…")
}

/// Resolve one source into string values; a wildcard path yields one value
/// per match.
fn resolve(source: &Source, response: &ProbeResponse) -> Result<Vec<String>, String> {
    match source {
        Source::Status => Ok(vec![response.status.to_string()]),
        Source::Duration => Ok(vec![response.elapsed_ms.to_string()]),
        Source::Body => Ok(vec![response.body.clone()]),
        Source::StreamEvents => Ok(vec![response.stream_events.len().to_string()]),
        Source::StreamFirst => Ok(response
            .stream_events
            .first()
            .map(|event| vec![event.text.clone()])
            .unwrap_or_default()),
        Source::Header(name) => Ok(response
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| vec![value.clone()])
            .unwrap_or_default()),
        Source::JsonPath(segments) => {
            let parsed: serde_json::Value = serde_json::from_str(&response.body)
                .map_err(|err| format!("body is not JSON: {err}"))?;
            Ok(resolve_segments(&parsed, segments)
                .into_iter()
                .filter(|value| !value.is_null())
                .map(scalar_text)
                .collect())
        }
    }
}

/// Render a JSON value the way an operator expects to compare it: strings
/// unquoted, everything else as compact JSON.
fn scalar_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn compare(assertion: &Assertion, values: &[String]) -> (bool, Option<String>) {
    if assertion.op == Op::Exists {
        return (values.iter().any(|value| !value.is_empty()), None);
    }
    if values.is_empty() {
        return (false, Some("no value at source".to_string()));
    }

    let mut last_reason = None;
    for value in values {
        match compare_one(assertion, value) {
            Ok(true) => return (true, None),
            Ok(false) => last_reason = Some("value did not match".to_string()),
            Err(reason) => last_reason = Some(reason),
        }
    }
    (false, last_reason)
}

fn compare_one(assertion: &Assertion, value: &str) -> Result<bool, String> {
    let expected = &assertion.expected;
    match assertion.op {
        Op::Eq => Ok(value == expected.text),
        Op::Ne => Ok(value != expected.text),
        Op::Contains => Ok(value.contains(&expected.text)),
        Op::Matches => match expected.regex.as_ref() {
            Some(regex) => Ok(regex.is_match(value)),
            None => Err("matches requires a /regex/ literal".to_string()),
        },
        Op::Gt | Op::Ge | Op::Lt | Op::Le => {
            let left: f64 = value
                .parse()
                .map_err(|_| format!("'{value}' is not numeric"))?;
            let Some(right) = expected.number else {
                return Err(format!("'{}' is not numeric", expected.text));
            };
            Ok(match assertion.op {
                Op::Gt => left > right,
                Op::Ge => left >= right,
                Op::Lt => left < right,
                Op::Le => left <= right,
                _ => false,
            })
        }
        Op::Exists => Ok(!value.is_empty()),
    }
}

/// True when every outcome passed.
pub fn all_passed(outcomes: &[AssertOutcome]) -> bool {
    outcomes.iter().all(|outcome| outcome.passed)
}

/// Failed expressions, for compact batch rows.
pub fn failed_expressions(outcomes: &[AssertOutcome]) -> Vec<String> {
    outcomes
        .iter()
        .filter(|outcome| !outcome.passed)
        .map(|outcome| outcome.expr.clone())
        .collect()
}

/// Walk the supported path subset over an already-parsed body.
fn resolve_segments<'a>(
    root: &'a serde_json::Value,
    segments: &[Segment],
) -> Vec<&'a serde_json::Value> {
    let mut current = vec![root];
    for segment in segments {
        let mut next = Vec::new();
        for value in current {
            match segment {
                Segment::Field(name) => {
                    if let Some(child) = value.get(name) {
                        next.push(child);
                    }
                }
                Segment::Index(index) => {
                    if let Some(child) = value.get(*index) {
                        next.push(child);
                    }
                }
                Segment::Wildcard => match value {
                    serde_json::Value::Array(items) => next.extend(items.iter()),
                    serde_json::Value::Object(map) => next.extend(map.values()),
                    _ => {}
                },
            }
        }
        current = next;
    }
    current
}

/// Extract values from a JSON body with the same path subset assertions use.
///
/// Shared with the model-list preset so the two cannot disagree about what a
/// path means.
pub(super) fn extract_json_path(body: &str, path: &str) -> Result<Vec<String>, String> {
    let segments = parse_json_path(path)?;
    let parsed: serde_json::Value =
        serde_json::from_str(body).map_err(|err| format!("body is not JSON: {err}"))?;
    Ok(resolve_segments(&parsed, &segments)
        .into_iter()
        .filter(|value| !value.is_null())
        .map(scalar_text)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, body: &str) -> ProbeResponse {
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("content-type".to_string(), "application/json".to_string());
        headers.insert("x-request-id".to_string(), "req-1".to_string());
        ProbeResponse {
            status,
            status_text: String::new(),
            headers,
            content_type: Some("application/json".to_string()),
            body: body.to_string(),
            body_bytes: body.len(),
            body_truncated: false,
            elapsed_ms: 42,
            ttft_ms: None,
            stream_events: Vec::new(),
            network_error: None,
        }
    }

    fn eval_one(line: &str, resp: &ProbeResponse) -> AssertOutcome {
        let parsed = parse(&[line.to_string()]).expect("parse");
        evaluate(&parsed, resp).remove(0)
    }

    #[test]
    fn status_comparisons() {
        let resp = response(200, "{}");
        assert!(eval_one("status == 200", &resp).passed);
        assert!(!eval_one("status == 201", &resp).passed);
        assert!(eval_one("status < 400", &resp).passed);
        assert!(eval_one("not status == 500", &resp).passed);
    }

    #[test]
    fn header_sources_are_case_insensitive() {
        let resp = response(200, "{}");
        assert!(eval_one("header Content-Type contains json", &resp).passed);
        assert!(eval_one("header x-request-id exists", &resp).passed);
        assert!(!eval_one("header x-missing exists", &resp).passed);
    }

    #[test]
    fn jsonpath_supports_index_and_wildcard() {
        let body = r#"{"data":[{"id":"a"},{"id":"b"}],"ok":true}"#;
        let resp = response(200, body);
        assert!(eval_one("jsonpath $.data[0].id == \"a\"", &resp).passed);
        assert!(eval_one("jsonpath $.data[*].id contains \"b\"", &resp).passed);
        assert!(eval_one("jsonpath $.ok == true", &resp).passed);
        assert!(!eval_one("jsonpath $.data[9].id exists", &resp).passed);
    }

    #[test]
    fn body_and_stream_sources() {
        let mut resp = response(200, "hello OK world");
        resp.stream_events.push(super::super::types::StreamEvent {
            seq: 1,
            at_ms: 3,
            text: "data: hi".to_string(),
            truncated: false,
        });
        assert!(eval_one("body contains \"OK\"", &resp).passed);
        assert!(eval_one("body matches /hel+o/", &resp).passed);
        assert!(eval_one("stream.events >= 1", &resp).passed);
        assert!(eval_one("stream.first contains \"data:\"", &resp).passed);
        assert!(eval_one("duration < 100", &resp).passed);
    }

    #[test]
    fn syntax_errors_are_reported_before_evaluation() {
        let err = parse(&["status ~= 200".to_string()]).expect_err("bad operator");
        assert!(err.reason.contains("unknown operator"));
        let err = parse(&["nonsense == 1".to_string()]).expect_err("bad source");
        assert!(err.reason.contains("unknown source"));
        let err = parse(&["body matches /[a-/".to_string()]).expect_err("bad regex");
        assert!(err.reason.contains("invalid regex"));
        let err = parse(&["jsonpath data == 1".to_string()]).expect_err("bad path");
        assert!(err.reason.contains("start with"));
        let err = parse(&["status exists 1".to_string()]).expect_err("exists takes none");
        assert!(err.reason.contains("takes no expected value"));
    }

    #[test]
    fn empty_lines_are_skipped() {
        let parsed = parse(&["   ".to_string(), "status == 200".to_string()]).expect("parse");
        assert_eq!(parsed.len(), 1);
    }

    #[test]
    fn jsonpath_reports_non_json_body() {
        let resp = response(200, "<html>nope</html>");
        let outcome = eval_one("jsonpath $.a == 1", &resp);
        assert!(!outcome.passed);
        assert!(outcome.reason.expect("reason").contains("not JSON"));
    }
}
