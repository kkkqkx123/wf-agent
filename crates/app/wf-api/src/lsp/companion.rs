//! Companion-server pairing helpers.
//!
//! A companion declaration lets one language server delegate part
//! of its work to another (the canonical case: a Vue server asking
//! a plugin-loaded TypeScript server to execute tsserver commands
//! via `tsserver/request` notifications). This module owns the
//! pure pieces — package location, plugin option templating, peer
//! version gating and the delegated-request wire shape — while the
//! manager owns session lookup and process lifetime.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use wf_lsp::servers::{CompanionConfig, PeerRequirement, ServerConfig};

/// Placeholder inside companion initialization-option templates
/// standing for the source server's npm package directory.
pub const SERVER_PACKAGE_PLACEHOLDER: &str = "${server:package}";

/// Bounded manifest read for version probing (1 MiB, BOM tolerated).
fn read_manifest(path: &Path) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > (1 << 20) {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    serde_json::from_str(text).ok()
}

fn is_package_dir(dir: &Path) -> bool {
    dir.join("package.json").is_file()
}

/// Locate the npm package directory of `package` for the program at
/// `program`, in the order: realpath ancestors, beside the program,
/// the `.bin` sibling layout, the project installation, then the
/// global prefix layout. `root` is the project root used for the
/// project-local candidate.
#[must_use]
pub fn resolve_server_package(program: &Path, package: &str, root: &Path) -> Option<PathBuf> {
    let nested = Path::new("node_modules").join(package);
    let linked = std::fs::canonicalize(program).ok().and_then(|real| {
        real.ancestors()
            .find(|dir| dir.ends_with(package))
            .map(Path::to_path_buf)
    });
    let beside = program.parent().map(|bin| bin.join(&nested));
    let dot_bin = program.parent().and_then(|bin| {
        (bin.file_name().map(|name| name == ".bin").unwrap_or(false))
            .then(|| bin.parent().map(|modules| modules.join(package)))
            .flatten()
    });
    let in_project = root.join(&nested);
    let prefix = program
        .parent()
        .and_then(|bin| bin.parent())
        .map(|parent| parent.join("lib").join(&nested));
    [linked, beside, dot_bin, Some(in_project), prefix]
        .into_iter()
        .flatten()
        .find(|dir| is_package_dir(dir))
}

/// Fill `${server:package}` whole-string placeholders in a template
/// with the native package directory. Arrays keep their shape;
/// object keys are never rewritten.
#[must_use]
pub fn fill_server_package(template: &Value, package_dir: &Path) -> Value {
    match template {
        Value::String(text) if text == SERVER_PACKAGE_PLACEHOLDER => {
            json!(package_dir.to_string_lossy().into_owned())
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| fill_server_package(item, package_dir))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), fill_server_package(value, package_dir)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Merge plugin-provided initialization options over a target
/// entry's own options: objects merge recursively, same-key arrays
/// concatenate (existing entries first, so user plugins stay
/// ahead of companion plugins), everything else is replaced by
/// the overlay.
#[must_use]
pub fn merge_plugin_options(base: Option<Value>, overlay: Value) -> Value {
    match (base, overlay) {
        (Some(Value::Object(mut base_map)), Value::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                let merged = match base_map.remove(&key) {
                    Some(existing) => merge_plugin_options(Some(existing), value),
                    None => value,
                };
                base_map.insert(key, merged);
            }
            Value::Object(base_map)
        }
        (Some(Value::Array(mut base_items)), Value::Array(overlay_items)) => {
            base_items.extend(overlay_items);
            Value::Array(base_items)
        }
        (_, overlay) => overlay,
    }
}

/// Whether the JSON value at a dotted path is a non-empty string.
fn has_custom_path(options: Option<&Value>, path: &str) -> bool {
    let Some(mut current) = options else {
        return false;
    };
    for part in path.split('.') {
        match current.get(part) {
            Some(next) => current = next,
            None => return false,
        }
    }
    current.as_str().is_some_and(|text| !text.trim().is_empty())
}

/// Leading `major.minor` of a version or range string such as
/// `"4.7.4"`, `">=5.0.0"` or `"^5.0"`.
fn parse_major_minor(text: &str) -> Option<(u32, u32)> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let rest = &text[start..];
    let major_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let major: u32 = rest[..major_end].parse().ok()?;
    let minor_text = &rest[major_end..];
    let minor_digits: String = minor_text
        .strip_prefix('.')
        .unwrap_or("")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let minor: u32 = if minor_digits.is_empty() {
        0
    } else {
        minor_digits.parse().ok()?
    };
    Some((major, minor))
}

/// Project-installed version of `package` (monorepo hoisting
/// included: ancestors of `root` are searched upward).
fn project_peer_version(root: &Path, package: &str) -> Option<String> {
    let manifest = Path::new("node_modules").join(package).join("package.json");
    root.ancestors().find_map(|dir| {
        read_manifest(&dir.join(&manifest)).and_then(|value| {
            value
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
    })
}

/// When the project's peer package is older than the companion
/// requirement, return `(found, required)` formatted versions.
/// The requirement comes from the source package manifest's
/// `peerDependencies`, falling back to the declared minimum; a
/// custom user path (`unless`) skips the check entirely.
#[must_use]
pub fn incompatible_peer(
    root: &Path,
    package_dir: &Path,
    peer: &PeerRequirement,
    target_options: Option<&Value>,
) -> Option<(String, String)> {
    if let Some(unless) = &peer.unless {
        if has_custom_path(target_options, unless) {
            return None;
        }
    }
    let manifest = read_manifest(&package_dir.join("package.json"))?;
    let range = manifest
        .get("peerDependencies")
        .and_then(|deps| deps.get(&peer.package))
        .and_then(Value::as_str)
        .and_then(parse_major_minor);
    let required = range.or_else(|| parse_major_minor(&peer.minimum))?;
    let found_text = project_peer_version(root, &peer.package)?;
    let found = parse_major_minor(&found_text)?;
    (found < required).then(|| (found_text, format!("{}.{}", required.0, required.1)))
}

/// Whether `root/package.json` lists `package` in any dependency
/// section.
#[must_use]
pub fn depends_on(root: &Path, package: &str) -> bool {
    let Some(manifest) = read_manifest(&root.join("package.json")) else {
        return false;
    };
    ["dependencies", "devDependencies", "peerDependencies"]
        .iter()
        .filter_map(|field| manifest.get(*field).and_then(Value::as_object))
        .any(|deps| deps.contains_key(package))
}

/// Resolve the filled plugin options for pairing `source` (the
/// declaring entry) onto `target`. The error is a stable reason
/// code surfaced in session status: `missing`, `unusable`,
/// `package_missing` or `incompatible_peer`.
pub fn resolve_plugin_options(
    source: &ServerConfig,
    companion: &CompanionConfig,
    target: &ServerConfig,
    root: &Path,
) -> Result<Value, &'static str> {
    let program = wf_lsp::servers::resolve_command(&source.command, None).ok_or("missing")?;
    let package_name = companion
        .package
        .clone()
        .unwrap_or_else(|| source.id.clone());
    let Some(package_dir) = resolve_server_package(&program, &package_name, root) else {
        return Err("package_missing");
    };
    if let Some(peer) = &companion.peer {
        if incompatible_peer(
            root,
            &package_dir,
            peer,
            target.initialization_options.as_ref(),
        )
        .is_some()
        {
            return Err("incompatible_peer");
        }
    }
    Ok(fill_server_package(
        &companion.initialization_options,
        &package_dir,
    ))
}

/// One delegated tsserver command parsed from a `tsserver/request`
/// notification. `seq` is preserved verbatim (string or number);
/// `nested` marks the early shape that wraps the triple in an
/// extra array, and the reply must mirror it.
#[derive(Debug, Clone, PartialEq)]
pub struct TsserverRequest {
    pub seq: Value,
    pub command: String,
    pub args: Value,
    pub nested: bool,
}

/// Parse `tsserver/request` params: `[seq, command, args]` or the
/// nested `[[seq, command, args]]` early form. A missing third
/// element reads as `null`.
#[must_use]
pub fn parse_tsserver_request(params: &Value) -> Option<TsserverRequest> {
    let items = params.as_array()?;
    if items.len() == 1 {
        if let Some(inner) = parse_tsserver_request(&items[0]) {
            return Some(TsserverRequest {
                nested: true,
                ..inner
            });
        }
        return None;
    }
    let seq = items.first()?;
    if !(seq.is_string() || seq.is_number()) {
        return None;
    }
    let command = items.get(1)?.as_str()?.to_string();
    let args = items.get(2).cloned().unwrap_or(Value::Null);
    Some(TsserverRequest {
        seq: seq.clone(),
        command,
        args,
        nested: false,
    })
}

/// Build the `tsserver/response` notification params answering
/// `seq` with `body`, mirroring the request's nesting shape.
#[must_use]
pub fn tsserver_response_params(seq: &Value, body: &Value, nested: bool) -> Value {
    let pair = json!([seq, body]);
    if nested {
        json!([pair])
    } else {
        pair
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_replaces_only_whole_string_placeholder() {
        let template = json!({
            "plugins": [{"location": "${server:package}", "name": "x-${server:package}"}],
            "other": 1,
        });
        let filled = fill_server_package(&template, Path::new("/opt/pkg"));
        assert_eq!(filled["plugins"][0]["location"], "/opt/pkg");
        assert_eq!(filled["plugins"][0]["name"], "x-${server:package}");
        assert_eq!(filled["other"], 1);
    }

    #[test]
    fn merge_concatenates_plugin_arrays_and_overlay_wins_scalars() {
        let base = json!({"plugins": [{"name": "user"}], "flag": true});
        let overlay = json!({"plugins": [{"name": "companion"}], "flag": false, "extra": 2});
        let merged = merge_plugin_options(Some(base), overlay);
        assert_eq!(merged["plugins"][0]["name"], "user");
        assert_eq!(merged["plugins"][1]["name"], "companion");
        assert_eq!(merged["flag"], false);
        assert_eq!(merged["extra"], 2);
    }

    #[test]
    fn tsserver_request_parses_flat_and_nested_shapes() {
        let flat =
            parse_tsserver_request(&json!([7, "_vue:projectInfo", {"a": 1}])).expect("flat parses");
        assert_eq!(flat.seq, json!(7));
        assert_eq!(flat.command, "_vue:projectInfo");
        assert_eq!(flat.args, json!({"a": 1}));
        assert!(!flat.nested);
        let nested = parse_tsserver_request(&json!([["s", "cmd"]])).expect("nested parses");
        assert_eq!(nested.seq, json!("s"));
        assert_eq!(nested.args, Value::Null);
        assert!(nested.nested);
        assert_eq!(
            tsserver_response_params(&nested.seq, &json!("b"), true),
            json!([["s", "b"]])
        );
        assert!(parse_tsserver_request(&json!({"nope": true})).is_none());
        assert!(parse_tsserver_request(&json!([true, "cmd"])).is_none());
    }

    #[test]
    fn package_resolution_covers_dot_bin_layout() {
        let base = std::env::temp_dir().join(format!("wf-companion-pkg-{}", std::process::id()));
        let bin = base.join("project/node_modules/.bin");
        let pkg = base.join("project/node_modules/@vue/language-server");
        std::fs::create_dir_all(&bin).expect("bin dir");
        std::fs::create_dir_all(&pkg).expect("pkg dir");
        std::fs::write(pkg.join("package.json"), "{}").expect("manifest");
        std::fs::write(bin.join("vue-language-server"), "").expect("program stub");
        let found = resolve_server_package(
            &bin.join("vue-language-server"),
            "@vue/language-server",
            &base.join("project"),
        );
        assert_eq!(found, Some(pkg));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn peer_gate_rejects_old_project_typescript() {
        let base = std::env::temp_dir().join(format!("wf-companion-peer-{}", std::process::id()));
        let vue_pkg = base.join("vue-ls");
        let ts_pkg = base.join("node_modules/typescript");
        std::fs::create_dir_all(&vue_pkg).expect("vue pkg");
        std::fs::create_dir_all(&ts_pkg).expect("ts pkg");
        std::fs::write(
            vue_pkg.join("package.json"),
            r#"{"version":"3.4.4","peerDependencies":{"typescript":">=5.0.0"}}"#,
        )
        .expect("vue manifest");
        std::fs::write(ts_pkg.join("package.json"), r#"{"version":"4.7.4"}"#).expect("ts manifest");
        let peer = PeerRequirement {
            package: "typescript".to_string(),
            minimum: "5.0".to_string(),
            unless: Some("tsserver.path".to_string()),
        };
        assert_eq!(
            incompatible_peer(&base, &vue_pkg, &peer, None),
            Some(("4.7.4".to_string(), "5.0".to_string()))
        );
        let custom = json!({"tsserver": {"path": "/opt/ts5/tsserver.js"}});
        assert_eq!(
            incompatible_peer(&base, &vue_pkg, &peer, Some(&custom)),
            None
        );
        std::fs::write(ts_pkg.join("package.json"), r#"{"version":"5.9.3"}"#)
            .expect("ts manifest upgrade");
        assert_eq!(incompatible_peer(&base, &vue_pkg, &peer, None), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dependency_detection_reads_all_sections() {
        let base = std::env::temp_dir().join(format!("wf-companion-dep-{}", std::process::id()));
        std::fs::create_dir_all(&base).expect("dir");
        std::fs::write(
            base.join("package.json"),
            r#"{"devDependencies":{"vue":"^3.4.0"}}"#,
        )
        .expect("manifest");
        assert!(depends_on(&base, "vue"));
        assert!(!depends_on(&base, "react"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
