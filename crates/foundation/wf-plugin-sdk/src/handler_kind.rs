//! `handler_type` values the host passes to a plugin's single dispatch entry.
//!
//! Native, Lua and Wasm guests share one string-keyed dispatch channel
//! (`dispatch(handler_type, handler_name, input_json)`), so these constants
//! and the companion [`HandlerKind`] enum are the single spelling of the
//! keys the host emits. Handler names inside a type follow the platform
//! convention: plain registered names for node/tool/event/middleware/hook,
//! `<name>/<op>` for llm-codec, llm-auth and llm-images, and the registered
//! name for the retrieval extensions.

/// Node executor dispatch, handler name is the registered node type.
pub const NODE: &str = "node";
/// Tool executor dispatch, handler name is the registered tool type.
pub const TOOL: &str = "tool";
/// Event handler dispatch, handler name is the event type.
pub const EVENT: &str = "event";
/// Middleware dispatch, handler name is the middleware phase.
pub const MIDDLEWARE: &str = "mw";
/// Sync hook handler dispatch, handler name is the hook entry name.
pub const HOOK: &str = "hook";
/// Model codec dispatch, handler name is `<codec>/<op>`.
pub const LLM_CODEC: &str = "llm-codec";
/// Provider authentication dispatch, handler name is `<auth>/<op>`.
pub const LLM_AUTH: &str = "llm-auth";
/// Image generation dispatch, handler name is `<images>/<op>`.
pub const LLM_IMAGES: &str = "llm-images";
/// Full-text analyzer dispatch, handler name is the registered name.
pub const TEXT_ANALYZER: &str = "text-analyzer";
/// Vector encoding dispatch, handler name is the registered name.
pub const VECTOR_ENCODING: &str = "vector-encoding";
/// Ingest metadata enrichment dispatch, handler name is the registered name.
pub const METADATA_EXTRACTOR: &str = "metadata-extractor";
/// Chunk splitting dispatch, handler name is the registered name.
pub const CHUNK_SPLITTER: &str = "chunk-splitter";
/// Route selection dispatch, handler name is the registered name.
pub const ROUTE_SELECTOR: &str = "route-selector";
/// Postprocessing dispatch, handler name is the registered name.
pub const POSTPROCESSOR: &str = "postprocessor";
/// Answer scoring dispatch, handler name is the registered name.
pub const EVAL_JUDGE: &str = "eval-judge";

/// Typed view of the `handler_type` strings above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandlerKind {
    Node,
    Tool,
    Event,
    Middleware,
    Hook,
    LlmCodec,
    LlmAuth,
    LlmImages,
    TextAnalyzer,
    VectorEncoding,
    MetadataExtractor,
    ChunkSplitter,
    RouteSelector,
    Postprocessor,
    EvalJudge,
}

impl HandlerKind {
    /// Every handler type the native dispatch contract can carry.
    pub const ALL: [HandlerKind; 15] = [
        HandlerKind::Node,
        HandlerKind::Tool,
        HandlerKind::Event,
        HandlerKind::Middleware,
        HandlerKind::Hook,
        HandlerKind::LlmCodec,
        HandlerKind::LlmAuth,
        HandlerKind::LlmImages,
        HandlerKind::TextAnalyzer,
        HandlerKind::VectorEncoding,
        HandlerKind::MetadataExtractor,
        HandlerKind::ChunkSplitter,
        HandlerKind::RouteSelector,
        HandlerKind::Postprocessor,
        HandlerKind::EvalJudge,
    ];

    /// The wire string the host passes as `handler_type`.
    pub fn as_str(self) -> &'static str {
        match self {
            HandlerKind::Node => NODE,
            HandlerKind::Tool => TOOL,
            HandlerKind::Event => EVENT,
            HandlerKind::Middleware => MIDDLEWARE,
            HandlerKind::Hook => HOOK,
            HandlerKind::LlmCodec => LLM_CODEC,
            HandlerKind::LlmAuth => LLM_AUTH,
            HandlerKind::LlmImages => LLM_IMAGES,
            HandlerKind::TextAnalyzer => TEXT_ANALYZER,
            HandlerKind::VectorEncoding => VECTOR_ENCODING,
            HandlerKind::MetadataExtractor => METADATA_EXTRACTOR,
            HandlerKind::ChunkSplitter => CHUNK_SPLITTER,
            HandlerKind::RouteSelector => ROUTE_SELECTOR,
            HandlerKind::Postprocessor => POSTPROCESSOR,
            HandlerKind::EvalJudge => EVAL_JUDGE,
        }
    }

    /// Parse a wire string; returns `None` for unknown values so a plugin
    /// can reject or ignore handler types added by a newer host.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            NODE => Some(HandlerKind::Node),
            TOOL => Some(HandlerKind::Tool),
            EVENT => Some(HandlerKind::Event),
            MIDDLEWARE => Some(HandlerKind::Middleware),
            HOOK => Some(HandlerKind::Hook),
            LLM_CODEC => Some(HandlerKind::LlmCodec),
            LLM_AUTH => Some(HandlerKind::LlmAuth),
            LLM_IMAGES => Some(HandlerKind::LlmImages),
            TEXT_ANALYZER => Some(HandlerKind::TextAnalyzer),
            VECTOR_ENCODING => Some(HandlerKind::VectorEncoding),
            METADATA_EXTRACTOR => Some(HandlerKind::MetadataExtractor),
            CHUNK_SPLITTER => Some(HandlerKind::ChunkSplitter),
            ROUTE_SELECTOR => Some(HandlerKind::RouteSelector),
            POSTPROCESSOR => Some(HandlerKind::Postprocessor),
            EVAL_JUDGE => Some(HandlerKind::EvalJudge),
            _ => None,
        }
    }
}

impl std::fmt::Display for HandlerKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_round_trips_through_its_wire_string() {
        for kind in HandlerKind::ALL {
            assert_eq!(HandlerKind::parse(kind.as_str()), Some(kind));
            assert_eq!(kind.to_string(), kind.as_str());
        }
        assert_eq!(HandlerKind::parse("unknown"), None);
    }

    #[test]
    fn wire_strings_are_unique() {
        let mut all: Vec<&str> = HandlerKind::ALL.iter().map(|k| k.as_str()).collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), HandlerKind::ALL.len());
    }
}
