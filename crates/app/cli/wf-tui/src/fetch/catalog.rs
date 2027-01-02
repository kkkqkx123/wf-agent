//! Catalog, settings, git and search-palette fetchers.

use wf_client::WfClient;

use crate::error::CliResult;
use crate::screens::{
    CatalogKind, CatalogRow, GitRow, ProfileRow, ScreenData, SearchRow, SettingsData,
};

use super::common::{items_of, load_local_settings, page_of, pretty_detail, text_of};

/// Fetch one page of global search hits for the search palette overlay.
pub async fn fetch_search_rows(
    client: &WfClient,
    query: &str,
) -> CliResult<(Vec<SearchRow>, usize, bool)> {
    let data: serde_json::Value = client
        .get_json(&format!(
            "/api/v1/search?q={query}&limit_per_type=20&limit=100"
        ))
        .await?;
    let rows = items_of(&data)
        .into_iter()
        .filter_map(|item| {
            Some(SearchRow {
                id: item.get("id")?.as_str()?.to_string(),
                kind: item
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                label: item
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                score: item.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0) as u32,
            })
        })
        .collect();
    let total = data.get("total").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let truncated = data
        .get("truncated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Ok((rows, total, truncated))
}

pub(super) async fn fetch_settings(client: &WfClient) -> CliResult<ScreenData> {
    let (profiles, default_profile) = tokio::join!(
        client.get_json::<serde_json::Value>("/api/v1/llm/profiles"),
        client.get_json::<serde_json::Value>("/api/v1/llm/profiles/default"),
    );
    let default_id = default_profile
        .ok()
        .and_then(|v| v.get("id").and_then(|id| id.as_str()).map(str::to_string))
        .unwrap_or_default();
    let theme = crate::theme::load_theme_cache()
        .map(|t| format!("{:?}", t.kind))
        .unwrap_or_else(|| "unknown (not probed)".to_string());
    let rows = items_of(&profiles.unwrap_or_default())
        .into_iter()
        .filter_map(|p| {
            Some(ProfileRow {
                id: p.get("id")?.as_str()?.to_string(),
                name: p
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                model: p
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                context_window: p
                    .get("context_window_size")
                    .and_then(|v| v.as_u64())
                    .and_then(|v| u32::try_from(v).ok()),
            })
        })
        .collect();
    // Merged plugin settings for the plugin section: server snapshot
    // first, then trusted global local plugins shadowing same keys. An
    // unreachable snapshot degrades to local-only instead of failing the
    // whole settings screen.
    let snapshot_settings = client
        .cli_snapshot()
        .await
        .map(|snapshot| {
            snapshot
                .settings
                .into_iter()
                .filter(|field| {
                    field.key.contains('.')
                        && !field.key.trim().is_empty()
                        && !field.key.chars().any(char::is_whitespace)
                        && (field.values.is_empty() || field.values.contains(&field.fallback))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let global_settings = wf_cli_shared::local_plugins::scan_local_plugins(
        wf_cli_shared::local_plugins::default_global_dir().as_deref(),
        None,
        None,
    )
    .settings
    .into_iter()
    .map(|field| wf_types::cli::CliSettingField {
        key: field.key,
        label: field.label,
        values: field.values,
        fallback: field.fallback,
    })
    .filter(|field| {
        field.key.contains('.')
            && !field.key.trim().is_empty()
            && !field.key.chars().any(char::is_whitespace)
            && (field.values.is_empty() || field.values.contains(&field.fallback))
    })
    .collect::<Vec<_>>();
    let mut plugin_settings = global_settings;
    for field in snapshot_settings {
        if !plugin_settings.iter().any(|kept| kept.key == field.key) {
            plugin_settings.push(field);
        }
    }
    Ok(ScreenData::Settings(Box::new(SettingsData {
        profiles: rows,
        default_profile: Some(default_id),
        theme,
        local: load_local_settings(),
        plugin_settings,
        plugin_values: std::collections::HashMap::new(),
    })))
}

/// Fetch the unified catalog: the former screens load in parallel and
/// merge into one row list. Each source degrades independently so a
/// single failing endpoint still renders the other groups. Trigger
/// definitions ride the templates source; per-execution trigger history
/// has no catalog source because a fire only means something inside its
/// own execution.
pub(super) async fn fetch_catalog(client: &WfClient) -> CliResult<(ScreenData, bool)> {
    // Page size requested per paged source; the catalog is read-only and
    // shows the newest window, with `has_more` flagging the truncation.
    const CATALOG_PAGE_LIMIT: u64 = 200;
    // Every source awaited below is counted, so the total-failure guard
    // stays in lockstep with the fetch set.
    const SOURCE_COUNT: u32 = 10;
    let tools_path = format!("/api/v1/tools?limit={CATALOG_PAGE_LIMIT}");
    let scripts_path = format!("/api/v1/scripts?limit={CATALOG_PAGE_LIMIT}");
    let events_path = format!("/api/v1/events?limit={CATALOG_PAGE_LIMIT}");
    let (templates, tools, skills, enabled_skills, scripts, events, workflow_drafts, agent_drafts, node_drafts, trigger_drafts) = tokio::join!(
        client.get_json::<serde_json::Value>("/api/v1/templates/library"),
        client.get_json::<serde_json::Value>(&tools_path),
        client.get_json::<serde_json::Value>("/api/v1/skills"),
        client.get_json::<serde_json::Value>("/api/v1/skills/enabled"),
        client.get_json::<serde_json::Value>(&scripts_path),
        client.get_json::<serde_json::Value>(&events_path),
        client.get_json::<Vec<wf_client::models::DraftSummaryDoc>>("/api/v1/workflows/drafts"),
        client.get_json::<Vec<wf_client::models::DraftSummaryDoc>>("/api/v1/agents/drafts"),
        client.get_json::<Vec<wf_client::models::DraftSummaryDoc>>("/api/v1/templates/node/drafts"),
        client.get_json::<Vec<wf_client::models::DraftSummaryDoc>>("/api/v1/templates/trigger/drafts"),
    );
    let mut rows: Vec<CatalogRow> = Vec::new();
    let mut has_more = false;
    let mut failures = 0u32;
    let mut first_err: Option<wf_client::ClientError> = None;
    let mut record_failure = |err: wf_client::ClientError| {
        failures += 1;
        if first_err.is_none() {
            first_err = Some(err);
        }
    };
    match templates {
        Ok(data) => {
            let (items, more) = page_of(&data);
            has_more |= more;
            rows.extend(items.into_iter().map(|item| {
                let id = text_of(&item, &["id"]);
                let name = text_of(&item, &["name", "title"]);
                let summary = text_of(&item, &["kind", "type", "category"]);
                CatalogRow {
                    kind: CatalogKind::Templates,
                    id: if id.is_empty() { name.clone() } else { id },
                    name,
                    status: String::new(),
                    summary,
                    detail: pretty_detail(&item),
                }
            }));
        }
        Err(err) => record_failure(err),
    }
    match tools {
        Ok(data) => {
            let (items, more) = page_of(&data);
            has_more |= more;
            rows.extend(items.into_iter().map(|item| {
                let id = text_of(&item, &["id", "name"]);
                let name = text_of(&item, &["name", "title", "display_name"]);
                let category = text_of(&item, &["tool_type", "kind"]);
                let state = match item.get("enabled").and_then(|v| v.as_bool()) {
                    Some(true) => "enabled".to_string(),
                    Some(false) => "disabled".to_string(),
                    None => text_of(&item, &["status"]),
                };
                CatalogRow {
                    kind: CatalogKind::Resources,
                    id: if id.is_empty() { name.clone() } else { id },
                    name,
                    status: join_status(["tool", category.as_str(), state.as_str()]),
                    summary: String::new(),
                    detail: pretty_detail(&item),
                }
            }));
        }
        Err(err) => record_failure(err),
    }
    let (enabled_names, enabled_skills_failed): (std::collections::HashSet<String>, bool) =
        match &enabled_skills {
            Ok(data) => (
                items_of(data)
                    .iter()
                    .filter_map(|item| {
                        item.get("name")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                    })
                    .collect(),
                false,
            ),
            Err(_) => (std::collections::HashSet::new(), true),
        };
    match skills {
        Ok(data) => {
            let (items, more) = page_of(&data);
            has_more |= more;
            rows.extend(items.into_iter().map(|item| {
                let name = text_of(&item, &["name", "title", "display_name"]);
                let id = text_of(&item, &["id"]);
                // Unknown beats a guessed enabled/disabled label: when the
                // enabled list could not be fetched every skill status is
                // unknown rather than falsely shown as disabled.
                let state = if enabled_skills_failed {
                    "unknown"
                } else if enabled_names.contains(&name) {
                    "enabled"
                } else {
                    "disabled"
                };
                CatalogRow {
                    kind: CatalogKind::Resources,
                    id: if id.is_empty() { name.clone() } else { id },
                    name,
                    status: join_status(["skill", state, ""]),
                    summary: String::new(),
                    detail: pretty_detail(&item),
                }
            }));
        }
        Err(err) => record_failure(err),
    }
    match scripts {
        Ok(data) => {
            let (items, more) = page_of(&data);
            has_more |= more;
            rows.extend(items.into_iter().map(|item| {
                let id = text_of(&item, &["id", "name"]);
                let name = text_of(&item, &["name", "title", "display_name"]);
                let language = text_of(&item, &["language"]);
                let state = match item.get("enabled").and_then(|v| v.as_bool()) {
                    Some(true) => "enabled".to_string(),
                    Some(false) => "disabled".to_string(),
                    None => String::new(),
                };
                CatalogRow {
                    kind: CatalogKind::Resources,
                    id: if id.is_empty() { name.clone() } else { id },
                    name,
                    status: join_status(["script", language.as_str(), state.as_str()]),
                    summary: String::new(),
                    detail: pretty_detail(&item),
                }
            }));
        }
        Err(err) => record_failure(err),
    }
    for (kind_label, result) in [
        ("workflow", workflow_drafts),
        ("agent", agent_drafts),
        ("node", node_drafts),
        ("trigger", trigger_drafts),
    ] {
        match result {
            Ok(items) => {
                rows.extend(items.into_iter().map(|summary| {
                    let status = serde_json::to_value(&summary.validation.status)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_string))
                        .unwrap_or_default();
                    let detail = serde_json::to_string_pretty(&summary)
                        .unwrap_or_else(|_| String::new());
                    CatalogRow {
                        kind: CatalogKind::Definitions,
                        id: format!("{kind_label}:{}", summary.id),
                        name: summary.name.clone(),
                        status,
                        summary: format!("{kind_label} draft"),
                        detail,
                    }
                }));
            }
            Err(err) => record_failure(err),
        }
    }
    match events {
        Ok(data) => {
            let (items, more) = page_of(&data);
            has_more |= more;
            rows.extend(items.into_iter().map(|item| {
                let id = text_of(&item, &["id"]);
                let kind = text_of(&item, &["event_type", "type", "kind"]);
                let summary = text_of(&item, &["message", "summary", "description"]);
                CatalogRow {
                    kind: CatalogKind::Events,
                    id,
                    name: kind,
                    status: String::new(),
                    summary,
                    detail: pretty_detail(&item),
                }
            }));
        }
        Err(err) => record_failure(err),
    }
    if enabled_skills_failed {
        failures += 1;
    }
    if rows.is_empty() && failures == SOURCE_COUNT {
        if let Some(err) = first_err {
            return Err(crate::error::CliError::from(err));
        }
    }
    Ok((ScreenData::Catalog(rows), has_more))
}

/// Join non-empty status segments with a middle dot.
fn join_status(parts: [&str; 3]) -> String {
    parts
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

pub(super) async fn fetch_git(client: &WfClient) -> CliResult<(ScreenData, bool)> {
    let data: serde_json::Value = client.get_json("/api/v1/git/files").await?;
    let (items, has_more) = page_of(&data);
    let rows = items
        .into_iter()
        .map(|item| {
            let path = text_of(&item, &["path", "file"]);
            let status = text_of(&item, &["status", "state"]);
            GitRow {
                path,
                status,
                detail: pretty_detail(&item),
            }
        })
        .collect();
    Ok((ScreenData::Git(rows), has_more))
}
