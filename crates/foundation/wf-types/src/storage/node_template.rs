use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NodeTemplateStorageMetadata {
    pub id: super::super::Id,
    pub name: String,
    pub node_type: String,
    pub description: Option<String>,
    /// Business version label of the template, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Default node configuration merged under explicit node config at
    /// graph resolution time. Persisted with the template so a saved
    /// version snapshot restores the same defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_config: Option<serde_json::Value>,
    /// First-class derivation lineage: set when created from a template or
    /// cloned. Absent means sourceless; never backfilled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_from: Option<super::super::workflow::definition::DefinitionDerivation>,
    /// Optimistic-lock revision assigned by the formal save: one for a new
    /// row, incremented on every subsequent save. Zero is the unsaved
    /// state and stays off the wire.
    #[serde(default, skip_serializing_if = "crate::version::revision_is_zero")]
    pub revision: u64,
    pub created_at: super::super::Timestamp,
    pub updated_at: super::super::Timestamp,
}
