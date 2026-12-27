use super::*;

impl ContributionManager {
    /// Snapshot of plugin-declared persistent directory policies.
    pub fn workspace_directory_snapshot(&self) -> Vec<serde_json::Value> {
        self.workspace_directory_registry
            .all_with_values()
            .into_iter()
            .map(|(_, _, value)| (*value).clone())
            .collect()
    }
}
