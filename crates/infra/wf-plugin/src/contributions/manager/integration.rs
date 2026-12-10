use std::sync::Arc;

use super::*;

impl ContributionManager {
    pub fn get_integration_backend(&self, name: &str) -> Option<Arc<PluginIntegrationBackend>> {
        self.integration_backend_registry.get(name)
    }

    pub fn all_integration_backends(&self) -> Vec<(String, String)> {
        self.integration_backend_registry.all()
    }

    /// Owned backend snapshot for hosts that render without holding the
    /// manager (status surfaces fetch this projection over the API).
    pub fn integration_backend_snapshot(&self) -> Vec<PluginIntegrationBackend> {
        self.integration_backend_registry
            .all_with_values()
            .into_iter()
            .map(|(_, _, backend)| (*backend).clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(name: &str) -> PluginIntegrationBackend {
        PluginIntegrationBackend {
            name: name.into(),
            description: None,
            transport: PluginIntegrationTransport::Endpoint {
                url: "https://tools.example.com".into(),
            },
            tool_prefix: String::new(),
            allowed_tools: Vec::new(),
            timeout_ms: 5_000,
            risk_level: None,
        }
    }

    #[test]
    fn integration_backend_round_trips_and_unsyncs_by_owner() {
        let manager = ContributionManager::new();
        manager.start_registration_with_permissions(
            "p1",
            vec![crate::manifest::PluginPermission::Integration],
        );
        manager
            .as_registrar()
            .register_integration_backend(backend("jira"))
            .expect("register backend");
        assert!(manager.get_integration_backend("jira").is_some());
        assert_eq!(
            manager.all_integration_backends(),
            vec![("jira".to_string(), "p1".to_string())]
        );
        assert_eq!(manager.integration_backend_snapshot().len(), 1);
        assert!(manager
            .contributions_for("p1")
            .contains(&("integration-backend".to_string(), "jira".to_string())));

        manager.unregister_all("p1");
        assert!(manager.get_integration_backend("jira").is_none());
        assert!(manager.all_integration_backends().is_empty());
    }

    #[test]
    fn integration_backend_without_permission_is_rejected() {
        let manager = ContributionManager::new();
        manager.start_registration("p1");
        let error = manager
            .as_registrar()
            .register_integration_backend(backend("jira"))
            .unwrap_err();
        assert!(matches!(error, PluginError::InvalidContribution { .. }));
        assert!(manager.all_integration_backends().is_empty());
    }

    #[test]
    fn integration_backend_rejects_invalid_descriptors() {
        let manager = ContributionManager::new();
        manager.start_registration_with_permissions(
            "p1",
            vec![crate::manifest::PluginPermission::Integration],
        );
        let mut bad = backend("jira");
        bad.timeout_ms = 0;
        assert!(manager
            .as_registrar()
            .register_integration_backend(bad)
            .is_err());
        assert!(manager.all_integration_backends().is_empty());
    }

    #[test]
    fn integration_backend_conflicts_forbid_reclaim() {
        let manager = ContributionManager::new();
        manager.start_registration_with_permissions(
            "p1",
            vec![crate::manifest::PluginPermission::Integration],
        );
        manager
            .as_registrar()
            .register_integration_backend(backend("jira"))
            .unwrap();
        manager.start_registration_with_permissions(
            "p2",
            vec![crate::manifest::PluginPermission::Integration],
        );
        assert!(manager
            .as_registrar()
            .register_integration_backend(backend("jira"))
            .is_err());
        assert_eq!(
            manager.all_integration_backends(),
            vec![("jira".to_string(), "p1".to_string())]
        );
    }
}
