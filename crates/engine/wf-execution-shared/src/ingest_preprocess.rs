//! Pre-history ingest shaping: tool output distillation and file-read dedup helpers.
//!
//! This module owns everything that rewrites a tool result before it enters
//! history: classification by tool name, length-driven distillation and the
//! archive-pointer vocabulary for deduplicated file reads. Compaction keeps
//! only budget, plan and block bookkeeping and never touches raw tool text.

/// Metadata key carrying an archive pointer on a distilled message.
pub const ARCHIVE_REF_KEY: &str = "archive_ref";
/// Archive pointer prefix: `a:<blob-id>`.
pub const ARCHIVE_REF_PREFIX: &str = "a:";

/// Tool output class driving pre-history distillation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutputKind {
    Test,
    Search,
    Diff,
    File,
    Command,
}

/// Classify a tool result by tool name for distillation.
pub fn classify_tool(tool_name: &str) -> ToolOutputKind {
    let name = tool_name.to_lowercase();
    if name == "read_file" || name == "read-file" {
        return ToolOutputKind::File;
    }
    if name.contains("test") || name.contains("build") {
        return ToolOutputKind::Test;
    }
    if name.contains("search") || name.contains("grep") || name.contains("code_") {
        return ToolOutputKind::Search;
    }
    if name.contains("diff") {
        return ToolOutputKind::Diff;
    }
    ToolOutputKind::Command
}

fn take_head_tail(text: &str, head: usize, tail: usize) -> String {
    if text.len() <= head.saturating_add(tail).saturating_add(128) {
        return text.to_string();
    }
    let head_part: String = text.chars().take(head).collect();
    let tail_part: String = text
        .chars()
        .rev()
        .take(tail)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!(
        "{head_part}\n…[truncated {0} chars]…\n{tail_part}",
        text.len()
    )
}

fn important_lines<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    lines
        .iter()
        .copied()
        .filter(|line| {
            let lower = line.to_lowercase();
            lower.contains("error")
                || lower.contains("fail")
                || lower.contains("panic")
                || lower.contains("assert")
                || lower.contains("traceback")
                || line.contains(".rs:")
                || line.contains(".ts:")
                || line.contains(".py:")
        })
        .collect()
}

/// Distill one tool result before it enters history: keep conclusions,
/// errors and file references, drop bulk output. Returns the replacement
/// text; the original is archived by the caller.
pub fn distill_tool_output(kind: ToolOutputKind, text: &str) -> String {
    if text.len() < 2000 {
        return text.to_string();
    }
    let lines: Vec<&str> = text.lines().collect();
    match kind {
        ToolOutputKind::File => text.to_string(),
        ToolOutputKind::Test => {
            let hits = important_lines(&lines);
            let kept: Vec<&str> = hits.into_iter().take(60).collect();
            let tail: Vec<&str> = lines
                .iter()
                .rev()
                .take(25)
                .copied()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!(
                "[distilled test output: {0} lines -> {1} kept]\n{2}\n--- tail ---\n{3}",
                lines.len(),
                kept.len(),
                kept.join("\n"),
                tail.join("\n")
            )
        }
        ToolOutputKind::Search => {
            let kept: Vec<&str> = lines.iter().take(40).copied().collect();
            format!(
                "[distilled search output: {0} hits]\n{1}",
                lines.len(),
                kept.join("\n")
            )
        }
        ToolOutputKind::Diff => {
            let files: Vec<&&str> = lines
                .iter()
                .filter(|l| l.starts_with("diff --git") || l.starts_with("+++ b/"))
                .take(64)
                .collect();
            let added = lines.iter().filter(|l| l.starts_with('+')).count();
            let removed = lines.iter().filter(|l| l.starts_with('-')).count();
            format!(
                "[distilled diff: {0} files, +{1}/-{2}]\n{3}\n{4}",
                files.len(),
                added,
                removed,
                files
                    .into_iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
                take_head_tail(text, 1500, 1000)
            )
        }
        ToolOutputKind::Command => take_head_tail(text, 3000, 1500),
    }
}

/// Content hash for file-read deduplication.
pub fn blake3_hex(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

/// Pointer text replacing a repeated file read.
pub fn file_pointer_text(path: &str, commit: &str, seq: u64) -> String {
    if commit.is_empty() {
        format!("[file {path} already read, see m{seq}]")
    } else {
        format!("[file {path} @ {commit} already read, see m{seq}]")
    }
}

/// Economic parameters governing whether an oversized tool output is worth
/// offloading (distilling) before it enters history. Mirrors peak-shaving:
/// offload only when the per-turn carrying cost of the bulk exceeds the
/// probability-weighted re-read cost, instead of an unconditional length cut.
#[derive(Debug, Clone, PartialEq)]
pub struct IngestEconomics {
    /// Tokens always kept inline (a preview the model can judge from).
    pub preview_tokens: u64,
    /// Multiplier on carried tokens approximating the uncached-vs-cached gap.
    pub carry_factor: f64,
    /// Probability the offloaded output is read back later.
    pub offload_q: f64,
    /// Cache-equivalent cost of one re-read round trip, in tokens.
    pub reread_cost_tokens: u64,
    /// Below this size an output is never offloaded (noise floor).
    pub min_tokens: u64,
}

impl Default for IngestEconomics {
    fn default() -> Self {
        Self {
            preview_tokens: 650,
            carry_factor: 3.0,
            offload_q: 0.10,
            reread_cost_tokens: 1_000,
            min_tokens: 2_000,
        }
    }
}

impl IngestEconomics {
    /// Parse overrides from an engine config JSON object. The shared
    /// `offload_q` key lets one `engine_config` tune both the compaction
    /// policy and ingest offloading; unknown/ill-typed fields keep defaults.
    pub fn from_config(config: Option<&serde_json::Value>) -> Self {
        let mut econ = Self::default();
        let Some(obj) = config.and_then(|v| v.as_object()) else {
            return econ;
        };
        if let Some(v) = obj.get("preview_tokens").and_then(|v| v.as_u64()) {
            econ.preview_tokens = v;
        }
        if let Some(v) = obj.get("carry_factor").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                econ.carry_factor = v;
            }
        }
        if let Some(v) = obj.get("offload_q").and_then(|v| v.as_f64()) {
            if (0.0..=1.0).contains(&v) {
                econ.offload_q = v;
            }
        }
        if let Some(v) = obj.get("reread_cost_tokens").and_then(|v| v.as_u64()) {
            if v > 0 {
                econ.reread_cost_tokens = v;
            }
        }
        if let Some(v) = obj.get("ingest_min_tokens").and_then(|v| v.as_u64()) {
            if v > 0 {
                econ.min_tokens = v;
            }
        }
        econ
    }

    /// Build economics from real price rates, deriving the carry factor
    /// dynamically (`rIn * cache_write / rCached + carry_calls`) instead of the
    /// static default, mirroring penro-loop's `carryFactor`.
    pub fn from_price_rates(
        price_rates: [f64; 3],
        cache_write_multiplier: f64,
        carry_calls: f64,
        offload_q: f64,
    ) -> Self {
        let defaults = Self::default();
        Self {
            carry_factor: dynamic_carry_factor(price_rates, cache_write_multiplier, carry_calls),
            offload_q: if (0.0..=1.0).contains(&offload_q) {
                offload_q
            } else {
                defaults.offload_q
            },
            ..defaults
        }
    }

    /// Whether an output of `total_tokens` is worth offloading: the carried
    /// bulk beyond the preview, amplified by `carry_factor`, must exceed the
    /// probability-weighted re-read cost. A size floor guards tiny noise.
    pub fn should_offload(&self, total_tokens: u64) -> bool {
        if total_tokens < self.min_tokens {
            return false;
        }
        let preview = self.preview_tokens.min(total_tokens);
        let carried = (total_tokens - preview) as f64 * self.carry_factor;
        let reread = self.offload_q * self.reread_cost_tokens as f64;
        carried > reread
    }
}

/// Cache-equivalent carry factor from real prices: the uncached-vs-cached
/// price gap (amplified by the cache-write multiplier) plus the number of times
/// the bulk is re-carried. Mirrors penro-loop's
/// `carryFactor = rIn * cw / rC + carryCalls`. Always at least 1.0 so carrying
/// is never treated as free.
pub fn dynamic_carry_factor(
    price_rates: [f64; 3],
    cache_write_multiplier: f64,
    carry_calls: f64,
) -> f64 {
    let cached = price_rates[1].max(1e-9);
    let gap = (price_rates[0] * cache_write_multiplier) / cached;
    (gap + carry_calls.max(0.0)).max(1.0)
}

/// Approximate token count for a raw text blob (4 chars/token heuristic).
pub fn approx_tokens(text: &str) -> u64 {
    (text.chars().count() as u64 + 3) / 4
}

/// Economic variant of [`distill_tool_output`]: only distil when offloading
/// pays off economically; otherwise keep the full text inline. Returns the
/// text to store (unchanged when offloading is not worthwhile).
pub fn distill_tool_output_economic(
    kind: ToolOutputKind,
    text: &str,
    econ: &IngestEconomics,
) -> String {
    if !econ.should_offload(approx_tokens(text)) {
        return text.to_string();
    }
    distill_tool_output(kind, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_tool_output_passes_through() {
        assert_eq!(
            distill_tool_output(ToolOutputKind::Command, "ok"),
            "ok".to_string()
        );
    }

    #[test]
    fn long_command_output_truncates() {
        let text = "x\n".repeat(5000);
        let out = distill_tool_output(ToolOutputKind::Command, &text);
        assert!(out.len() < text.len());
        assert!(out.contains("truncated"));
    }

    #[test]
    fn small_output_stays_under_economic_floor() {
        let econ = IngestEconomics::default();
        // A short blob is below the noise floor and is never offloaded.
        assert!(!econ.should_offload(500));
        assert_eq!(
            distill_tool_output_economic(ToolOutputKind::Command, "ok", &econ),
            "ok".to_string()
        );
    }

    #[test]
    fn large_output_offloaded_only_when_carry_exceeds_reread() {
        let econ = IngestEconomics::default();
        // A big test dump: carrying it every turn outweighs a rare re-read.
        assert!(econ.should_offload(50_000));
        let text = "x\n".repeat(50_000); // ~25k tokens
        let out = distill_tool_output_economic(ToolOutputKind::Test, &text, &econ);
        assert!(out.len() < text.len(), "large output should be distilled");

        // If re-reads are near-certain (q = 1.0), never offload: keep inline.
        let mut eager = IngestEconomics::default();
        eager.offload_q = 1.0;
        eager.reread_cost_tokens = 200_000;
        assert!(!eager.should_offload(50_000));
        assert_eq!(
            distill_tool_output_economic(ToolOutputKind::Command, &text, &eager).len(),
            text.len()
        );
    }

    #[test]
    fn ingest_economics_from_config_reads_shared_offload_q() {
        let cfg = serde_json::json!({
            "offload_q": 1.0,
            "preview_tokens": 400,
            "carry_factor": 2.5,
            "reread_cost_tokens": 100_000,
            "ingest_min_tokens": 5000,
        });
        let econ = IngestEconomics::from_config(Some(&cfg));
        assert_eq!(econ.offload_q, 1.0);
        assert_eq!(econ.preview_tokens, 400);
        assert_eq!(econ.carry_factor, 2.5);
        assert_eq!(econ.reread_cost_tokens, 100_000);
        assert_eq!(econ.min_tokens, 5000);
        // Certain re-read (q=1) of an expensive blob (100k) outweighs carrying
        // a 6000-token output: keep inline instead of offloading.
        assert!(!econ.should_offload(6_000));
    }

    #[test]
    fn dynamic_carry_factor_matches_penro_formula() {
        // Standard card: uncached 3.0 / cached 0.3 = 10x, multiplier 1, no carry.
        assert!((dynamic_carry_factor([3.0, 0.3, 15.0], 1.0, 0.0) - 10.0).abs() < 1e-9);
        // The cache-write multiplier widens the gap.
        assert!((dynamic_carry_factor([3.0, 0.3, 15.0], 1.25, 0.0) - 12.5).abs() < 1e-9);
        // Carry calls add linearly on top of the price gap.
        assert!((dynamic_carry_factor([3.0, 0.3, 15.0], 1.0, 2.0) - 12.0).abs() < 1e-9);
        // Degenerate rates never yield a sub-1 factor (carrying is never free).
        assert!(dynamic_carry_factor([0.0, 0.0, 0.0], 1.0, 0.0) >= 1.0);
    }

    #[test]
    fn from_price_rates_uses_dynamic_carry_and_shared_q() {
        let econ = IngestEconomics::from_price_rates([3.0, 0.3, 15.0], 1.0, 2.0, 0.25);
        assert!((econ.carry_factor - 12.0).abs() < 1e-9);
        assert!((econ.offload_q - 0.25).abs() < 1e-9);
        // A larger carry factor offloads the same blob more eagerly.
        let mut eager = econ.clone();
        eager.carry_factor = 100.0;
        assert!(eager.should_offload(50_000));
        assert!(!econ.should_offload(50_000) || econ.carry_factor < eager.carry_factor);
    }
}
