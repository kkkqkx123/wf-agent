//! Short-lived editing leases for definition writes issued by CLI and TUI
//! frontends.
//!
//! The server keeps one single-writer lease per definition and requires the
//! `x-wf-edit-lease` header on every definition mutation, plus an `if-match`
//! revision precondition on formal replacement, deletion, rollback, version
//! bump and publish switches. A command acquires the lease, reads the
//! current revision under that lease, performs the single guarded request
//! and releases the lease afterwards. One command finishes well inside the
//! lease TTL, so no background heartbeat is kept.

use serde_json::{json, Value};
use wf_client::WfClient;

use crate::error::{CliError, CliResult};

/// Request header carrying the editing lease token.
pub const LEASE_HEADER: &str = "x-wf-edit-lease";
/// Request header carrying the revision the write is based on.
pub const IF_MATCH_HEADER: &str = "if-match";
/// Owner name reported to other editors while a CLI command holds the lease.
pub const CLI_OWNER_NAME: &str = "wf-cli";
/// Owner name reported to other editors while a TUI action holds the lease.
pub const TUI_OWNER_NAME: &str = "wf-tui";

/// Definition kinds that live behind the editing lease and write guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardedKind {
    Workflow,
    Agent,
    Node,
    Trigger,
}

impl GuardedKind {
    /// Base path of the kind's lock endpoints.
    fn lock_base(self) -> &'static str {
        match self {
            Self::Workflow => "/api/v1/workflows",
            Self::Agent => "/api/v1/agents",
            Self::Node => "/api/v1/templates/node",
            Self::Trigger => "/api/v1/templates/trigger",
        }
    }

    /// Path of the definition document read used to obtain the revision.
    fn revision_path(self, id: &str) -> String {
        match self {
            Self::Agent => format!("/api/v1/agent-definitions/{id}"),
            other => format!("{}/{id}", other.lock_base()),
        }
    }

    /// Revision field of the definition document; agent definitions carry
    /// it inside `definition`.
    fn revision_of(self, doc: &Value) -> u64 {
        let root = match self {
            Self::Agent => doc.get("definition"),
            _ => Some(doc),
        };
        root.and_then(|node| node.get("revision"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    }

    fn lock_path(self, id: &str, action: &str) -> String {
        format!("{}/{id}/lock/{action}", self.lock_base())
    }
}

/// Active lease owned by one command invocation.
struct EditLease {
    kind: GuardedKind,
    id: String,
    lease_id: String,
}

impl EditLease {
    async fn acquire(
        client: &WfClient,
        kind: GuardedKind,
        id: &str,
        owner_name: &str,
    ) -> CliResult<Self> {
        let owner_id = format!(
            "{owner_name}:{}-{}",
            std::process::id(),
            wf_common::generate_id()
        );
        let body = json!({ "owner_id": owner_id, "owner_name": owner_name });
        let view: Value = client
            .post_json(&kind.lock_path(id, "acquire"), &body)
            .await
            .map_err(|err| {
                CliError::Business(format!("cannot acquire the editing lease for {id}: {err}"))
            })?;
        let lease_id = view
            .get("lease_id")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                CliError::Business(format!(
                    "editing lease response for {id} carried no lease token"
                ))
            })?
            .to_string();
        Ok(Self {
            kind,
            id: id.to_string(),
            lease_id,
        })
    }

    async fn current_revision(&self, client: &WfClient) -> CliResult<u64> {
        let doc: Value = client.get_json(&self.kind.revision_path(&self.id)).await?;
        Ok(self.kind.revision_of(&doc))
    }

    fn headers(&self, revision: u64) -> Vec<(&'static str, String)> {
        vec![
            (LEASE_HEADER, self.lease_id.clone()),
            (IF_MATCH_HEADER, revision.to_string()),
        ]
    }

    /// Release the lease on a best-effort basis. A failed release never
    /// hides the write outcome; an unreleased lease expires after the
    /// server-side TTL.
    async fn release(self, client: &WfClient) {
        let body = json!({ "lease_id": self.lease_id });
        let _: Result<Value, _> = client
            .post_json(&self.kind.lock_path(&self.id, "release"), &body)
            .await;
    }
}

async fn guarded_request(
    client: &WfClient,
    method: &str,
    kind: GuardedKind,
    id: &str,
    owner_name: &str,
    path: &str,
    body: Option<&Value>,
) -> CliResult<Value> {
    let lease = EditLease::acquire(client, kind, id, owner_name).await?;
    let outcome = match lease.current_revision(client).await {
        Ok(revision) => {
            let headers = lease.headers(revision);
            client
                .request_json_with_headers::<Value>(method, path, body, &headers)
                .await
                .map_err(CliError::from)
        }
        Err(err) => Err(err),
    };
    lease.release(client).await;
    outcome
}

/// Guarded PUT against a definition, returning the unwrapped response body.
pub async fn guarded_put(
    client: &WfClient,
    kind: GuardedKind,
    id: &str,
    owner_name: &str,
    path: &str,
    body: &Value,
) -> CliResult<Value> {
    guarded_request(client, "PUT", kind, id, owner_name, path, Some(body)).await
}

/// Guarded POST against a definition (rollback, publish switches, version
/// bumps), returning the unwrapped response body.
pub async fn guarded_post(
    client: &WfClient,
    kind: GuardedKind,
    id: &str,
    owner_name: &str,
    path: &str,
    body: &Value,
) -> CliResult<Value> {
    guarded_request(client, "POST", kind, id, owner_name, path, Some(body)).await
}

/// Guarded DELETE against a definition, returning the unwrapped response
/// body.
pub async fn guarded_delete(
    client: &WfClient,
    kind: GuardedKind,
    id: &str,
    owner_name: &str,
    path: &str,
) -> CliResult<Value> {
    guarded_request(client, "DELETE", kind, id, owner_name, path, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_lookup_reads_the_kind_specific_field() {
        let workflow = json!({ "id": "w1", "revision": 7 });
        assert_eq!(GuardedKind::Workflow.revision_of(&workflow), 7);

        let node = json!({ "id": "n1", "revision": 3 });
        assert_eq!(GuardedKind::Node.revision_of(&node), 3);

        let agent = json!({ "id": "a1", "definition": { "revision": 5 } });
        assert_eq!(GuardedKind::Agent.revision_of(&agent), 5);

        // A definition without a revision field is at revision zero.
        assert_eq!(GuardedKind::Trigger.revision_of(&json!({ "id": "t1" })), 0);
    }

    #[test]
    fn headers_carry_the_lease_and_the_revision_precondition() {
        let lease = EditLease {
            kind: GuardedKind::Workflow,
            id: "w1".to_string(),
            lease_id: "lease-1".to_string(),
        };
        assert_eq!(
            lease.headers(4),
            vec![
                (LEASE_HEADER, "lease-1".to_string()),
                (IF_MATCH_HEADER, "4".to_string()),
            ]
        );
    }

    #[test]
    fn lock_and_revision_paths_follow_the_kind() {
        assert_eq!(
            GuardedKind::Workflow.lock_path("w1", "acquire"),
            "/api/v1/workflows/w1/lock/acquire"
        );
        assert_eq!(
            GuardedKind::Agent.revision_path("a1"),
            "/api/v1/agent-definitions/a1"
        );
        assert_eq!(
            GuardedKind::Node.lock_path("n1", "release"),
            "/api/v1/templates/node/n1/lock/release"
        );
        assert_eq!(
            GuardedKind::Trigger.revision_path("t1"),
            "/api/v1/templates/trigger/t1"
        );
    }
}
