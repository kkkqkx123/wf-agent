//! Cross-run long-term memory with per-principal isolation.
//!
//! Memory lives outside execution: reads and writes name a principal
//! namespace, tenants never see each other. Retrieval is key-value plus
//! substring text match; semantic retrieval is a later enhancement and is
//! not attempted here. Workflow consumption is explicit: nodes or variable
//! mappings opt in, the variable table semantics and the checkpoint format
//! stay untouched. Filtering and permissions reuse the existing channels
//! by keeping memory values as plain JSON the caller already governs.

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde_json::Value;

/// Principal-namespaced key-value memory. The outer key is the principal,
/// the inner key is the memory slot.
#[derive(Debug, Default, Clone)]
pub struct LongTermStore {
    inner: Arc<DashMap<String, Arc<DashMap<String, Value>>>>,
}

impl LongTermStore {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(DashMap::new()),
        }
    }

    fn namespace(&self, principal: &str) -> Arc<DashMap<String, Value>> {
        if let Some(existing) = self.inner.get(principal) {
            return existing.value().clone();
        }
        let created = Arc::new(DashMap::new());
        self.inner.insert(principal.to_string(), created.clone());
        created
    }

    /// Write one memory slot for a principal.
    pub fn write(&self, principal: &str, key: &str, value: Value) {
        self.namespace(principal).insert(key.to_string(), value);
    }

    /// Read one memory slot for a principal. Other principals stay invisible.
    pub fn read(&self, principal: &str, key: &str) -> Option<Value> {
        self.inner
            .get(principal)?
            .get(key)
            .map(|entry| entry.value().clone())
    }

    /// List all slots visible to a principal.
    pub fn list(&self, principal: &str) -> HashMap<String, Value> {
        self.inner
            .get(principal)
            .map(|ns| {
                ns.iter()
                    .map(|entry| (entry.key().clone(), entry.value().clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Substring text match over a principal's slots. Values render through
    /// the shared display helper so numbers, booleans and text all match.
    pub fn recall_text_contains(&self, principal: &str, needle: &str) -> Vec<(String, Value)> {
        let Some(ns) = self.inner.get(principal) else {
            return Vec::new();
        };
        let mut hits: Vec<(String, Value)> = ns
            .iter()
            .filter(|entry| {
                wf_common::template::value_to_display_string(entry.value()).contains(needle)
            })
            .map(|entry| (entry.key().clone(), entry.value().clone()))
            .collect();
        hits.sort_by(|a, b| a.0.cmp(&b.0));
        hits
    }

    /// Explicit workflow consumption: copy named slots into the execution
    /// variable map under caller-chosen variable names. Missing slots are
    /// skipped, never an error, so unconfigured memory keeps old graphs
    /// running unchanged.
    pub fn inject_into_variables(
        &self,
        principal: &str,
        mapping: &HashMap<String, String>,
        variables: &crate::variable::VariableStore,
    ) {
        for (memory_key, variable_name) in mapping {
            if let Some(value) = self.read(principal, memory_key) {
                variables.insert(variable_name.clone(), value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn principals_are_isolated() {
        let store = LongTermStore::new();
        store.write("alice", "city", Value::String("paris".to_string()));
        assert_eq!(
            store.read("alice", "city"),
            Some(Value::String("paris".to_string()))
        );
        assert_eq!(store.read("bob", "city"), None);
        assert!(store.list("bob").is_empty());
    }

    #[test]
    fn text_recall_matches_display_text() {
        let store = LongTermStore::new();
        store.write("alice", "a", Value::String("likes paris bread".to_string()));
        store.write("alice", "b", Value::String("likes tokyo fish".to_string()));
        let hits = store.recall_text_contains("alice", "paris");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "a");
        assert!(store.recall_text_contains("bob", "paris").is_empty());
    }

    #[test]
    fn explicit_injection_skips_missing_slots() {
        let store = LongTermStore::new();
        store.write("alice", "city", Value::String("paris".to_string()));
        let vars: crate::variable::VariableStore = Arc::new(DashMap::new());
        let mut mapping = HashMap::new();
        mapping.insert("city".to_string(), "home_city".to_string());
        mapping.insert("missing".to_string(), "other".to_string());
        store.inject_into_variables("alice", &mapping, &vars);
        assert_eq!(
            vars.get("home_city").map(|v| v.clone()),
            Some(Value::String("paris".to_string()))
        );
        assert!(vars.get("other").is_none());
    }
}
