//! Single-use connect tickets for browser credentialed streams.
//!
//! Browsers cannot attach custom headers to WebSocket or EventSource
//! requests, so the long-lived API key otherwise has to travel in the query
//! string where reverse proxies, CDN access logs and in-page scripts can read
//! it. A ticket is a short-lived, single-use, scope-bound token minted over a
//! normal authenticated REST call (key in the header) and consumed once by the
//! stream handler, so the persistent key never enters the stream URL.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, Uri};
use serde::Serialize;
use utoipa::ToSchema;

use crate::middleware::CorsConfig;

/// Query parameter carrying the ticket on a stream handshake.
pub(crate) const TICKET_QUERY: &str = "ticket";
/// Header a client must send to mint a ticket (mirrors the reference service).
pub(crate) const TICKET_HEADER: &str = "x-wf-ticket";
pub(crate) const TICKET_HEADER_VALUE: &str = "1";
/// Ticket lifetime in seconds.
pub(crate) const TICKET_TTL_SECS: i64 = 60;
/// Upper bound on live tickets so a minting loop cannot grow memory.
const TICKET_CAPACITY: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TicketScope {
    Pty { id: String },
    Lsp { id: String },
    Events,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct StreamTicket {
    pub ticket: String,
    pub expires_in: i64,
}

struct TicketRecord {
    scope: TicketScope,
    expires_at: Instant,
}

#[derive(Default)]
struct TicketStore {
    tickets: HashMap<String, TicketRecord>,
}

fn store() -> &'static Mutex<TicketStore> {
    static STORE: OnceLock<Mutex<TicketStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(TicketStore::default()))
}

fn lock() -> std::sync::MutexGuard<'static, TicketStore> {
    match store().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Drop expired tickets and, if the store is still full, evict the
/// earliest-expiring entry so minting never blocks behind a full map.
fn prune(store: &mut TicketStore) {
    prune_with_capacity(store, TICKET_CAPACITY);
}

fn prune_with_capacity(store: &mut TicketStore, capacity: usize) {
    let now = Instant::now();
    store.tickets.retain(|_, record| record.expires_at > now);
    while store.tickets.len() >= capacity {
        let victim = store
            .tickets
            .iter()
            .min_by_key(|(_, record)| record.expires_at)
            .map(|(ticket, _)| ticket.clone());
        match victim {
            Some(ticket) => {
                store.tickets.remove(&ticket);
            }
            None => break,
        }
    }
}

fn issue_with_ttl(scope: TicketScope, ttl: Duration) -> String {
    let ticket = wf_api::generate_id();
    let mut store = lock();
    prune(&mut store);
    store.tickets.insert(
        ticket.clone(),
        TicketRecord {
            scope,
            expires_at: Instant::now() + ttl,
        },
    );
    ticket
}

pub(crate) fn issue(scope: TicketScope) -> String {
    issue_with_ttl(scope, Duration::from_secs(TICKET_TTL_SECS as u64))
}

/// Atomically consume a ticket. Returns true only when the ticket exists, has
/// not expired and matches the requested scope.
pub(crate) fn consume(ticket: &str, scope: &TicketScope) -> bool {
    let mut store = lock();
    match store.tickets.remove(ticket) {
        Some(record) => record.expires_at > Instant::now() && &record.scope == scope,
        None => false,
    }
}

/// Central ticket exemption table: every request that authenticates with a
/// single-use credential in its own handler instead of the API key.
/// Covers event stream tickets, realtime websocket tickets, terminal connect
/// tickets and pairing connect codes. The auth middleware only defers; each
/// handler still consumes and validates its own credential.
pub(crate) fn is_auth_exempt_request(uri: &Uri) -> bool {
    is_stream_ticket_request(uri) || is_pairing_connect_request(uri)
}

fn is_pairing_connect_request(uri: &Uri) -> bool {
    uri.path() == "/api/v1/server/connect" || uri.path().starts_with("/api/v1/server/connect/")
}

/// Whether a request is a stream handshake that presents a ticket instead of
/// the API key. The auth middleware uses this to defer validation to the
/// stream handler. The events ticket scope covers both the SSE stream and the
/// realtime websocket, so browsers never place the long-lived key in a URL.
pub(crate) fn is_stream_ticket_request(uri: &Uri) -> bool {
    if crate::middleware::query_param(uri, TICKET_QUERY).is_none() {
        return false;
    }
    let path = uri.path();
    is_pty_connect_path(path)
        || is_lsp_connect_path(path)
        || path == "/api/v1/events/stream"
        || path == "/api/v1/ws"
}

fn is_lsp_connect_path(path: &str) -> bool {
    match path.strip_prefix("/api/v1/lsp/sessions/") {
        Some(rest) => {
            let id = rest.strip_suffix("/connect").unwrap_or("");
            !id.is_empty() && !id.contains('/')
        }
        None => false,
    }
}

fn is_pty_connect_path(path: &str) -> bool {
    match path.strip_prefix("/api/v1/pty/") {
        Some(rest) => {
            let id = rest.strip_suffix("/connect").unwrap_or("");
            !id.is_empty() && !id.contains('/')
        }
        None => false,
    }
}

/// Shared guard for ticket minting endpoints: the client must present the
/// marker header and an origin allowed by the CORS policy.
pub(crate) fn ticket_request_authorized(headers: &HeaderMap, cors: &CorsConfig) -> bool {
    let marker = headers
        .get(TICKET_HEADER)
        .and_then(|value| value.to_str().ok());
    if marker != Some(TICKET_HEADER_VALUE) {
        return false;
    }
    let origin = headers
        .get(axum::http::header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    // Non-CORS/same-origin requests may omit Origin; only validate it when
    // present.
    origin
        .map(|value| crate::middleware::origin_allowed(Some(value), cors))
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_then_consume_once() {
        let ticket = issue_with_ttl(TicketScope::Events, Duration::from_secs(60));
        assert!(consume(&ticket, &TicketScope::Events));
        // Single use: the second consume must fail.
        assert!(!consume(&ticket, &TicketScope::Events));
    }

    #[test]
    fn consume_rejects_wrong_scope() {
        let ticket = issue_with_ttl(TicketScope::Events, Duration::from_secs(60));
        assert!(!consume(&ticket, &TicketScope::Pty { id: "pty-x".into() }));
        // The rejected consume still removes the ticket.
        assert!(!consume(&ticket, &TicketScope::Events));
    }

    #[test]
    fn consume_rejects_expired() {
        let ticket = issue_with_ttl(TicketScope::Events, Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        assert!(!consume(&ticket, &TicketScope::Events));
    }

    #[test]
    fn consume_rejects_unknown() {
        assert!(!consume("never-issued", &TicketScope::Events));
    }

    #[test]
    fn pty_connect_path_matching() {
        assert!(is_pty_connect_path("/api/v1/pty/pty-1/connect"));
        assert!(!is_pty_connect_path("/api/v1/pty/pty-1"));
        assert!(!is_pty_connect_path("/api/v1/pty/connect"));
        assert!(!is_pty_connect_path("/api/v1/other/pty-1/connect"));
    }

    #[test]
    fn ticket_minting_requires_marker_and_allowed_origin() {
        assert!(!ticket_request_authorized(
            &HeaderMap::new(),
            &CorsConfig::default()
        ));

        let mut headers = HeaderMap::new();
        headers.insert(
            TICKET_HEADER,
            axum::http::HeaderValue::from_static(TICKET_HEADER_VALUE),
        );
        assert!(ticket_request_authorized(&headers, &CorsConfig::default()));

        headers.insert(
            axum::http::header::ORIGIN,
            axum::http::HeaderValue::from_static("https://app.example"),
        );
        let configured = CorsConfig {
            allowed_origins: vec!["https://app.example".to_string()],
            ..CorsConfig::default()
        };
        assert!(ticket_request_authorized(&headers, &configured));

        headers.insert(
            axum::http::header::ORIGIN,
            axum::http::HeaderValue::from_static("https://evil.example"),
        );
        assert!(!ticket_request_authorized(&headers, &configured));
    }

    #[test]
    fn auth_exemption_covers_only_stream_handshakes() {
        let exempt = |raw: &str| is_auth_exempt_request(&raw.parse::<Uri>().expect("uri"));
        assert!(exempt("/api/v1/events/stream?ticket=t-1"));
        assert!(exempt("/api/v1/pty/pty-1/connect?ticket=t-1"));
        assert!(exempt("/api/v1/lsp/sessions/lsp-1/connect?ticket=t-1"));
        assert!(exempt("/api/v1/server/connect?code=c-1"));
        assert!(!exempt("/api/v1/events/stream"));
        assert!(!exempt("/api/v1/workflows?ticket=t-1"));
    }

    #[test]
    fn prune_drops_expired_then_earliest_live_entry() {
        let now = Instant::now();
        let mut store = TicketStore::default();
        store.tickets.insert(
            "expired".to_string(),
            TicketRecord {
                scope: TicketScope::Events,
                expires_at: now - Duration::from_secs(1),
            },
        );
        store.tickets.insert(
            "soon".to_string(),
            TicketRecord {
                scope: TicketScope::Events,
                expires_at: now + Duration::from_secs(1),
            },
        );
        store.tickets.insert(
            "later".to_string(),
            TicketRecord {
                scope: TicketScope::Events,
                expires_at: now + Duration::from_secs(5),
            },
        );

        prune_with_capacity(&mut store, 3);
        assert!(!store.tickets.contains_key("expired"));
        assert!(store.tickets.contains_key("soon"));
        assert!(store.tickets.contains_key("later"));

        prune_with_capacity(&mut store, 2);
        assert!(!store.tickets.contains_key("soon"));
        assert!(store.tickets.contains_key("later"));
    }
}
