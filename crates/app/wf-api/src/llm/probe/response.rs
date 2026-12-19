//! Response capture.
//!
//! Nothing is parsed: the probe keeps the status line, the headers and the
//! raw body so a non-JSON provider (or a WAF page, or an HTML login gate) is
//! still observable. JSON prettifying happens in the client, and only in the
//! client.

use std::collections::BTreeMap;

use futures::StreamExt;

use super::request::{mask_secrets, BuiltRequest};
use super::types::{ProbeResponse, StreamEvent};

/// Body text kept per probe; past this the operator gets a truncation flag
/// instead of a multi-megabyte payload.
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// Text kept per streamed chunk.
const MAX_CHUNK_BYTES: usize = 64 * 1024;

/// Send the request and capture whatever comes back.
///
/// A network failure is a captured outcome, not an error return: the caller
/// still needs the echo and the classification to show the operator what
/// happened.
pub(super) async fn execute(built: &BuiltRequest, stream: bool, retries: u32) -> ProbeResponse {
    let mut attempt = 0;
    loop {
        let response = try_once(built, stream).await;
        attempt += 1;
        let retryable = response.status >= 500 || response.network_error.is_some();
        if !retryable || attempt > retries || built.request.try_clone().is_none() {
            return response;
        }
        // Retries stay opt-in and un-exponential: this is a debug tool, so a
        // short fixed pause keeps the timeline readable.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Capture produced by the streaming path.
pub(super) struct StreamCapture {
    pub body: String,
    pub body_bytes: usize,
    pub body_truncated: bool,
    pub ttft_ms: Option<u64>,
    pub events: Vec<StreamEvent>,
    pub network_error: Option<String>,
}

/// Drain a streamed body, reporting every chunk through `on_chunk`.
///
/// The callback is synchronous on purpose: the server forwards chunks into an
/// unbounded channel, and awaiting inside the reader would back-pressure the
/// provider stream on a slow client.
pub(super) async fn read_streaming(
    response: reqwest::Response,
    started: std::time::Instant,
    mut on_chunk: impl FnMut(usize, u64, &str),
) -> StreamCapture {
    let mut events = Vec::new();
    let mut buffer: Vec<u8> = Vec::new();
    let mut truncated = false;
    let mut ttft_ms: Option<u64> = None;
    let mut network_error = None;
    let mut body_stream = response.bytes_stream();
    while let Some(chunk) = body_stream.next().await {
        match chunk {
            Ok(bytes) => {
                let at_ms = started.elapsed().as_millis() as u64;
                if ttft_ms.is_none() {
                    ttft_ms = Some(at_ms);
                }
                let text = String::from_utf8_lossy(&bytes).to_string();
                let (kept, chunk_truncated) = truncate_bytes(&text, MAX_CHUNK_BYTES);
                let seq = events.len() + 1;
                on_chunk(seq, at_ms, &kept);
                events.push(StreamEvent {
                    seq,
                    at_ms,
                    text: kept,
                    truncated: chunk_truncated,
                });
                if buffer.len() < MAX_BODY_BYTES {
                    buffer.extend_from_slice(&bytes);
                } else {
                    truncated = true;
                }
            }
            Err(err) => {
                network_error = Some(classify(&err));
                break;
            }
        }
    }
    if buffer.len() > MAX_BODY_BYTES {
        buffer.truncate(MAX_BODY_BYTES);
        truncated = true;
    }
    let body_bytes = buffer.len();
    StreamCapture {
        body: String::from_utf8_lossy(&buffer).to_string(),
        body_bytes,
        body_truncated: truncated,
        ttft_ms,
        events,
        network_error,
    }
}

async fn try_once(built: &BuiltRequest, stream: bool) -> ProbeResponse {
    let Some(request) = built.request.try_clone() else {
        return ProbeResponse {
            network_error: Some("request body cannot be replayed".to_string()),
            ..ProbeResponse::default()
        };
    };
    let started = std::time::Instant::now();
    let response = match built.client.execute(request).await {
        Ok(response) => response,
        Err(err) => {
            return ProbeResponse {
                network_error: Some(classify(&err)),
                elapsed_ms: started.elapsed().as_millis() as u64,
                ..ProbeResponse::default()
            };
        }
    };

    let status = response.status();
    let headers = collect_headers(&response);
    let content_type = headers.get("content-type").cloned();

    if stream {
        let captured = read_streaming(response, started, |_, _, _| {}).await;
        return ProbeResponse {
            status: status.as_u16(),
            status_text: status.canonical_reason().unwrap_or_default().to_string(),
            headers,
            content_type,
            body: captured.body,
            body_bytes: captured.body_bytes,
            body_truncated: captured.body_truncated,
            elapsed_ms: started.elapsed().as_millis() as u64,
            ttft_ms: captured.ttft_ms,
            stream_events: captured.events,
            network_error: captured.network_error,
        };
    }

    let body_result = response.bytes().await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match body_result {
        Ok(bytes) => {
            let truncated = bytes.len() > MAX_BODY_BYTES;
            let kept = if truncated {
                &bytes[..MAX_BODY_BYTES]
            } else {
                &bytes[..]
            };
            ProbeResponse {
                status: status.as_u16(),
                status_text: status.canonical_reason().unwrap_or_default().to_string(),
                headers,
                content_type,
                body: String::from_utf8_lossy(kept).to_string(),
                body_bytes: bytes.len(),
                body_truncated: truncated,
                elapsed_ms,
                ttft_ms: Some(elapsed_ms),
                stream_events: Vec::new(),
                network_error: None,
            }
        }
        Err(err) => ProbeResponse {
            status: status.as_u16(),
            status_text: status.canonical_reason().unwrap_or_default().to_string(),
            headers,
            content_type,
            elapsed_ms,
            network_error: Some(classify(&err)),
            ..ProbeResponse::default()
        },
    }
}

fn collect_headers(response: &reqwest::Response) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in response.headers() {
        let key = name.as_str().to_ascii_lowercase();
        let text = value.to_str().unwrap_or("<binary>");
        // Set-Cookie is folded into a count: the values are per-session and
        // uninteresting to a probe, while leaking them into a panel is not.
        if key == "set-cookie" {
            out.insert(key, "<redacted>".to_string());
            continue;
        }
        out.entry(key)
            .and_modify(|existing| {
                existing.push_str(", ");
                existing.push_str(text);
            })
            .or_insert_with(|| text.to_string());
    }
    out
}

/// Short, stable classification for the operator; never carries the URL.
fn classify(err: &reqwest::Error) -> String {
    let kind = if err.is_timeout() {
        "timeout"
    } else if err.is_connect() {
        "connect"
    } else if err.is_body() || err.is_decode() {
        "body"
    } else if err.is_request() {
        "request"
    } else {
        "transport"
    };
    format!("{kind}: {err}")
}

fn truncate_bytes(text: &str, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_string(), false);
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// Mask every known secret in a captured response.
pub(super) fn mask_response(mut response: ProbeResponse, secrets: &[String]) -> ProbeResponse {
    response.body = mask_secrets(&response.body, secrets);
    for event in response.stream_events.iter_mut() {
        event.text = mask_secrets(&event.text, secrets);
    }
    for value in response.headers.values_mut() {
        *value = mask_secrets(value, secrets);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_respects_char_boundaries() {
        let text = "中文内容";
        let (kept, truncated) = truncate_bytes(text, 4);
        assert!(truncated);
        assert_eq!(kept, "中");
    }

    #[test]
    fn masking_covers_body_headers_and_chunks() {
        let secret = "sk-abcdefghijkl".to_string();
        let response = ProbeResponse {
            body: format!("echo {secret}"),
            headers: [("x-echo".to_string(), secret.clone())]
                .into_iter()
                .collect(),
            stream_events: vec![StreamEvent {
                seq: 1,
                at_ms: 1,
                text: format!("data: {secret}"),
                truncated: false,
            }],
            ..ProbeResponse::default()
        };
        let masked = mask_response(response, &[secret]);
        assert!(masked.body.contains("***"));
        assert_eq!(
            masked.headers.get("x-echo").map(String::as_str),
            Some("***")
        );
        assert!(masked.stream_events[0].text.contains("***"));
    }
}
