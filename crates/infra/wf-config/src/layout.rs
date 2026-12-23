//! Centralized filesystem layout for the configuration subsystem.
//!
//! Every well-known directory / file name used when locating configuration
//! sources lives here so that path conventions are defined in exactly one
//! place. Domain modules (mcp, skill, preset, orchestrator, ...) compose
//! these constants instead of hardcoding their own path fragments.

/// Project-layer file root: `{project_root}/.wf`. Holds per-project
/// overrides; travels with the business repository, never with the
/// release artifact.
pub const PROJECT_WF_DIR: &str = ".wf";

/// Directory name of configuration documentation samples. Files below
/// are never loaded; see `config-examples/README.md`.
pub const EXAMPLES_DIR: &str = "config-examples";

/// Index file name shared by index-based config families.
pub const INDEX_FILE_NAME: &str = "index.json";

/// Directory name of each effective config family. Every family resolves
/// from the user settings layer and the project dotfile layer; samples
/// live under `config-examples/` and have no family constant so nothing
/// resolves them by accident.
pub mod family {
    /// Infrastructure domain files with fixed filenames, resolved from
    /// `{settings_dir}/infrastructure/` and `{project_root}/.wf/infrastructure/`.
    pub const INFRASTRUCTURE: &str = "infrastructure";
    /// Server transport and middleware files, resolved from
    /// `{settings_dir}/server/` and `{project_root}/.wf/server/`.
    pub const SERVER: &str = "server";
    /// LLM authentication declarations (user-level `llm-auth` under the
    /// project dotfile directory or the explicit settings directory).
    pub const LLM_AUTH: &str = "llm-auth";
    /// LLM profile declarations, one file per profile.
    /// Resolved from `{settings_dir}/llm-profiles/` and
    /// `{project_root}/.wf/llm-profiles/`.
    pub const LLM_PROFILES: &str = "llm-profiles";
    /// LLM provider declarations, one file per provider definition.
    /// Resolved from `{settings_dir}/llm-providers/` and
    /// `{project_root}/.wf/llm-providers/`.
    pub const LLM_PROVIDERS: &str = "llm-providers";
}

/// Default global settings file names inside `{settings_dir}`.
pub mod settings_file {
    /// Global MCP settings (`mcp-settings.json`).
    pub const MCP: &str = "mcp-settings.json";
    /// Global skill settings (`skill-settings.json`).
    pub const SKILL: &str = "skill-settings.json";
    /// Global ACP external-agent settings (`acp-settings.json`).
    pub const ACP: &str = "acp-settings.json";
}

/// Project ACP external-agent settings (`{project_root}/.wf/acp.json`).
pub const PROJECT_ACP_FILE: &str = "acp.json";

/// Volatile machine-local metadata under `{project_root}/.wf/meta`:
/// session caches, diagnostics and other files that must never be
/// version-controlled or enter checkpoint scans.
pub const META_DIR: &str = "meta";

/// Volatile spill output under `{project_root}/.wf/tmp`: oversized
/// command output and other regenerable artifacts.
pub const TMP_DIR: &str = "tmp";

/// Managed code-context service stores under
/// `{project_root}/.wf/code-context`: the embedded metadata, vector and
/// keyword stores owned by this workspace. Workspace-scoped so two projects
/// never share one index, and ignored so the stores never enter version
/// control.
pub const CODE_CONTEXT_DIR: &str = "code-context";

/// External component store: executables the integrations spawn (code-context
/// server, ssh-wrapper CLI). One store per machine: the binary is shared,
/// while each workspace keeps its own index data under `.wf/code-context`.
pub const COMPONENTS_DIR: &str = "components";

/// Default component store root, before `WF_COMPONENTS_ROOT`. Host-global on
/// purpose: the same executable serves every workspace, so resolving a
/// per-workspace copy would reintroduce the version drift this layer removes.
/// Personal use lands under the XDG data directory; service deployments pin
/// the path through the environment file.
pub fn default_components_root() -> std::path::PathBuf {
    if let Some(base) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        return std::path::PathBuf::from(base)
            .join("wf")
            .join(COMPONENTS_DIR);
    }
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return std::path::PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("wf")
            .join(COMPONENTS_DIR);
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(PROJECT_WF_DIR).join(COMPONENTS_DIR))
        .unwrap_or_else(|_| std::path::PathBuf::from(COMPONENTS_DIR))
}

/// Content of the `.gitignore` maintained inside each volatile directory:
/// ignore everything but keep the ignore file itself tracked-ignored.
pub const VOLATILE_GITIGNORE_CONTENT: &str = "*\n!.gitignore\n";

/// Name of the ignore file maintained inside volatile directories.
pub const GITIGNORE_FILE: &str = ".gitignore";

/// Ensure the volatile `.wf` subdirectories exist with their internal
/// ignore files. Only `{project_root}/.wf/{meta,tmp}/.gitignore` are
/// created or written; the outer workspace `.gitignore` is never touched
/// so tracked `.wf` configuration keeps its sync behavior. A present
/// ignore file with custom content is left alone (never force-overwritten).
pub fn ensure_project_wf_volatile_dirs(project_root: &std::path::Path) -> std::io::Result<()> {
    for subdir in [META_DIR, TMP_DIR] {
        let dir = project_root.join(PROJECT_WF_DIR).join(subdir);
        std::fs::create_dir_all(&dir)?;
        let ignore = dir.join(GITIGNORE_FILE);
        if std::fs::read(&ignore).is_err() {
            std::fs::write(&ignore, VOLATILE_GITIGNORE_CONTENT)?;
        }
    }
    Ok(())
}

/// Create the managed code-context data directory with its ignore file and
/// return the path. The stores are regenerable index caches, so they follow
/// the same never-commit convention as the other volatile directories.
pub fn ensure_project_code_context_dir(
    project_root: &std::path::Path,
) -> std::io::Result<std::path::PathBuf> {
    let dir = project_root.join(PROJECT_WF_DIR).join(CODE_CONTEXT_DIR);
    std::fs::create_dir_all(&dir)?;
    let ignore = dir.join(GITIGNORE_FILE);
    if std::fs::read(&ignore).is_err() {
        std::fs::write(&ignore, VOLATILE_GITIGNORE_CONTENT)?;
    }
    Ok(dir)
}

/// Project-layer infrastructure directory:
/// `{project_root}/.wf/infrastructure`. Holds per-project domain
/// overrides; wins over the settings layer.
pub fn project_infra_dir(project_root: &std::path::Path) -> std::path::PathBuf {
    project_root
        .join(PROJECT_WF_DIR)
        .join(family::INFRASTRUCTURE)
}

/// Global settings-layer infrastructure directory:
/// `{settings_dir}/infrastructure`. Holds per-operator domain overrides.
pub fn settings_infra_dir(settings_dir: &std::path::Path) -> std::path::PathBuf {
    settings_dir.join(family::INFRASTRUCTURE)
}

/// Project-layer server family directory: `{project_root}/.wf/server`.
/// Wins over the settings layer.
pub fn project_server_dir(project_root: &std::path::Path) -> std::path::PathBuf {
    project_root.join(PROJECT_WF_DIR).join(family::SERVER)
}

/// Global settings-layer server family directory: `{settings_dir}/server`.
pub fn settings_server_dir(settings_dir: &std::path::Path) -> std::path::PathBuf {
    settings_dir.join(family::SERVER)
}

/// Documentation samples are never loaded: any file whose name contains
/// `.example.` is skipped by index expansion and family globs so checked-in
/// samples cannot leak into a running configuration.
pub fn is_example_path(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.contains(".example."))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volatile_dirs_are_created_with_internal_ignores() {
        let dir = tempfile::tempdir().unwrap();
        ensure_project_wf_volatile_dirs(dir.path()).unwrap();
        for subdir in [META_DIR, TMP_DIR] {
            let ignore = dir
                .path()
                .join(PROJECT_WF_DIR)
                .join(subdir)
                .join(GITIGNORE_FILE);
            assert_eq!(
                std::fs::read_to_string(&ignore).unwrap(),
                VOLATILE_GITIGNORE_CONTENT
            );
        }
        assert!(!dir.path().join(".gitignore").exists());
        // Second run is idempotent.
        ensure_project_wf_volatile_dirs(dir.path()).unwrap();
    }

    #[test]
    fn existing_custom_ignore_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let meta = dir.path().join(PROJECT_WF_DIR).join(META_DIR);
        std::fs::create_dir_all(&meta).unwrap();
        std::fs::write(meta.join(GITIGNORE_FILE), "custom\n").unwrap();
        ensure_project_wf_volatile_dirs(dir.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(meta.join(GITIGNORE_FILE)).unwrap(),
            "custom\n"
        );
        assert_eq!(
            std::fs::read_to_string(
                dir.path()
                    .join(PROJECT_WF_DIR)
                    .join(TMP_DIR)
                    .join(GITIGNORE_FILE)
            )
            .unwrap(),
            VOLATILE_GITIGNORE_CONTENT
        );
    }

    #[test]
    fn example_files_are_recognized_by_name() {
        use std::path::Path;
        assert!(is_example_path(Path::new(
            "llm-auth/api-key-provider.auth.example.toml"
        )));
        assert!(is_example_path(Path::new(
            "workflows/code.review.example.toml"
        )));
        assert!(!is_example_path(Path::new("llm-auth/custom.auth.toml")));
        assert!(!is_example_path(Path::new("index.json")));
    }
}
