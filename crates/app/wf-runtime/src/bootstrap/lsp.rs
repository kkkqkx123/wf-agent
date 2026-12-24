//! LSP manager bootstrap: hand the global settings directory to the
//! pooled session manager. Sessions themselves spawn lazily on first
//! use from `wf-api` (per trusted workspace request); bootstrap only
//! records where `lsp-settings.json` lives so per-project merges can
//! layer `.wf/lsp.json` on top at ensure time.

use super::config::LspRuntimeConfig;

pub fn init_lsp(config: &LspRuntimeConfig) {
    if config.settings_dir.is_some() {
        wf_api::lsp::global_manager().set_settings_dir(config.settings_dir.clone());
    }
}
