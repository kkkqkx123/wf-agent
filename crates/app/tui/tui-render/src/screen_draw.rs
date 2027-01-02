//! Per-screen rendering implementations.
//!
//! Each `draw_*` function receives a pre-populated [`ScreenData`] and renders
//! it into a ratatui frame area. These are called from `Screens::draw`.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use ratatui::Frame;

use super::layout::split_management;
use tui_components::scrollbar;
use tui_components::transcript::HistoryLine;
use tui_core::screen_data::{
    catalog_counts, catalog_tab_label, screen_digit, short_id, CatalogKind, CatalogRow, ExecView,
    ScreenContext, ScreenData, ScreenKind, SearchRow, WorkflowView,
};
use tui_core::selectable_panel::SelectablePanel;
use tui_style::theme::{ColorRole, Theme};

const LOADING_TEXT: &str = "Loading...";
const EMPTY_TEXT: &str = "Empty - no records yet.";

fn titled_block<'a>(title: &'a str, role: ColorRole, theme: &Theme) -> Block<'a> {
    Block::default()
        .title(format!(" {title} "))
        .borders(Borders::ALL)
        .border_style(theme.style_for_role(role))
}

fn selected_style(selected: bool, theme: &Theme) -> Style {
    if selected {
        Style::default()
            .fg(Color::Black)
            .bg(theme
                .style_for_role(ColorRole::Accent)
                .fg
                .unwrap_or(Color::Cyan))
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg())
    }
}

fn render_rows(
    frame: &mut Frame,
    area: Rect,
    block: Block<'_>,
    rows: &[String],
    selected: usize,
    theme: &Theme,
) {
    if rows.is_empty() {
        let empty = Paragraph::new(EMPTY_TEXT).block(block);
        frame.render_widget(empty, area);
        return;
    }
    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(idx, text)| {
            ListItem::new(text.as_str()).style(selected_style(idx == selected, theme))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(selected.min(rows.len() - 1)));
    frame.render_stateful_widget(List::new(items).block(block), area, &mut state);
}

/// Theme role for a lifecycle status label; unknown statuses stay default.
fn status_role(status: &str) -> ColorRole {
    match status.to_lowercase().as_str() {
        "completed" | "enabled" | "added" | "success" => ColorRole::Add,
        "failed" | "error" => ColorRole::Error,
        "running" => ColorRole::Warning,
        "paused" | "staged" => ColorRole::Highlight,
        "cancelled" | "disabled" | "untracked" => ColorRole::Muted,
        "modified" => ColorRole::Warning,
        "deleted" | "removed" => ColorRole::Remove,
        _ => ColorRole::Default,
    }
}

/// Row list with per-row status coloring. `statuses` parallels `rows`;
/// a missing entry falls back to the default style. Selection keeps the
/// shared highlight so position stays unambiguous.
fn render_status_rows(
    frame: &mut Frame,
    area: Rect,
    block: Block<'_>,
    rows: &[String],
    statuses: &[String],
    selected: usize,
    theme: &Theme,
) {
    if rows.is_empty() {
        let empty = Paragraph::new(EMPTY_TEXT).block(block);
        frame.render_widget(empty, area);
        return;
    }
    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(idx, text)| {
            let style = if idx == selected {
                selected_style(true, theme)
            } else {
                let fg = statuses
                    .get(idx)
                    .map(|status| {
                        theme
                            .style_for_role(status_role(status))
                            .fg
                            .unwrap_or_else(|| theme.fg())
                    })
                    .unwrap_or_else(|| theme.fg());
                Style::default().fg(fg)
            };
            ListItem::new(text.as_str()).style(style)
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(selected.min(rows.len() - 1)));
    frame.render_stateful_widget(List::new(items).block(block), area, &mut state);
}

/// Suffix shared by list titles: row count, server truncation and the
/// active client-side filter.
fn list_suffix(count: usize, ctx: &ScreenContext) -> String {
    let mut out = format!("{count}");
    if ctx.has_more {
        out.push_str(" · more on server");
    }
    if !ctx.filter.trim().is_empty() {
        out.push_str(&format!(" · filter {:?}", ctx.filter));
    }
    out
}

/// Detail pane shared by the executions and workflow screens.
fn draw_detail_pane(
    frame: &mut Frame,
    area: Rect,
    title: String,
    lines: &[String],
    scroll: usize,
    theme: &Theme,
) {
    let block = titled_block(&title, ColorRole::Highlight, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    // Wrap first so long lines stay reachable by scrolling, then window
    // the wrapped rows with one row reserved for the "+N more" marker.
    // When the scrollbar gutter appears, re-wrap one column narrower so
    // no text column hides underneath it.
    let capacity = usize::from(inner.height.max(1));
    let wrap_at = |width: usize| -> Vec<String> {
        let mut wrapped: Vec<String> = Vec::new();
        for line in lines {
            wrapped.extend(tui_components::data_table::wrap_line(line, width));
        }
        if wrapped.is_empty() {
            wrapped.push(String::new());
        }
        wrapped
    };
    let mut wrapped = wrap_at(usize::from(inner.width.max(1)));
    let (content, gutter) =
        if scrollbar::visible_in(inner, wrapped.len(), capacity) && inner.width > 1 {
            let narrowed = wrap_at(usize::from(inner.width - 1));
            if scrollbar::should_show(narrowed.len(), capacity) {
                wrapped = narrowed;
                let (content, gutter) = scrollbar::split_content_gutter(inner);
                (content, Some(gutter))
            } else {
                (inner, None)
            }
        } else {
            (inner, None)
        };
    let top = scrollbar::clamp_top(scroll, wrapped.len(), capacity);
    let reserve = wrapped.len() > top + capacity;
    let window_rows = if reserve {
        capacity.saturating_sub(1)
    } else {
        capacity
    };
    let end = (top + window_rows).min(wrapped.len());
    let mut text_lines: Vec<String> = wrapped[top..end].to_vec();
    let below = wrapped.len() - end;
    if below > 0 {
        text_lines.push(format!("+{below} more (PgUp/PgDn scroll, Enter full)"));
    }
    let text = text_lines.join("\n");
    frame.render_widget(Paragraph::new(text), content);
    if let Some(gutter) = gutter {
        scrollbar::render(frame, gutter, wrapped.len(), capacity, top, theme);
    }
}

/// Split the body below the header into list and detail halves.
fn split_list_detail(area: Rect) -> (Rect, Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);
    (chunks[0], chunks[1])
}

/// Tab strip rendering for subview switching.
fn view_tabs(current: &str, labels: &[&str]) -> String {
    tui_components::tab_bar::format_tabs(current, labels)
}

pub fn draw_dashboard(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
) -> Option<Rect> {
    let lines: Vec<String> = match data {
        ScreenData::Dashboard(d) => {
            let mut out = vec![
                format!(
                    "Workflows    : {}\nExecutions   : {} ({} running)\nCheckpoints  : {}\nFile store   : {} loose objects, {:.1} MiB",
                    d.workflow_count,
                    d.execution_count,
                    d.running_count,
                    d.checkpoint_count,
                    d.store_objects,
                    d.store_bytes as f64 / (1024.0 * 1024.0),
                ),
                String::new(),
                "Screens (Enter open, more in sidebar):".to_string(),
            ];
            for (idx, kind) in ScreenKind::all().iter().enumerate() {
                let marker = if idx == selected { ">" } else { " " };
                let digit = screen_digit(*kind)
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "-".to_string());
                out.push(format!("{marker} [{digit}] {}", kind.title()));
            }
            out.push(String::new());
            out.push("Recent executions:".to_string());
            if d.recent.is_empty() {
                out.push(format!("  {EMPTY_TEXT}"));
            } else {
                for r in d.recent.iter().take(5) {
                    out.push(format!("  - {r}"));
                }
            }
            out
        }
        _ => vec![LOADING_TEXT.to_string()],
    };
    // Window the lines so the selected entry stays visible on short
    // terminals; the sidebar overlay always shows the full list.
    let capacity = usize::from(area.height.saturating_sub(2)).max(1);
    let start = if lines.len() <= capacity {
        0
    } else {
        let anchor = 4 + selected.min(ScreenKind::all().len().saturating_sub(1));
        anchor
            .saturating_sub(capacity - 1)
            .min(lines.len() - capacity)
    };
    let end = (start + capacity).min(lines.len());
    let inner = lines[start..end].join("\n");
    let block = titled_block(
        "Dashboard (q quit, 0-6 switch, ? help)",
        ColorRole::Accent,
        theme,
    );
    frame.render_widget(Paragraph::new(inner).block(block), area);
    None
}

pub fn draw_workflow(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::Workflow(rows) => rows
            .iter()
            .map(|r| {
                let desc = r.description.clone().unwrap_or_default();
                format!("{} · {} nodes · {}", r.name, r.node_count, desc)
            })
            .collect(),
        _ => Vec::new(),
    };

    let tabs = view_tabs(
        ctx.workflow_view.label(),
        &WorkflowView::ALL
            .iter()
            .map(|v| v.label())
            .collect::<Vec<_>>(),
    );
    let header_text =
        format!("[ ] views: {tabs}\n/ find · X clear · d delete · Enter detail · Esc back");
    let (header_area, body_area) = split_management(area, 4);
    let header = Paragraph::new(header_text).block(titled_block("Views", ColorRole::Add, theme));
    frame.render_widget(header, header_area);

    let (list_area, detail_area) = split_list_detail(body_area);
    let title = format!("Workflows ({})", list_suffix(rows.len(), ctx));
    let block = titled_block(&title, ColorRole::Add, theme);
    render_rows(frame, list_area, block, &rows, selected, theme);

    let detail = match ctx.workflow_view {
        WorkflowView::Summary => match data {
            ScreenData::Workflow(rows) => rows
                .get(selected.min(rows.len().saturating_sub(1)))
                .map(|r| {
                    tui_components::property_list::format_properties(&[
                        ("id".to_string(), r.id.clone()),
                        ("name".to_string(), r.name.clone()),
                        (
                            "description".to_string(),
                            r.description.as_deref().unwrap_or("-").to_string(),
                        ),
                        ("nodes".to_string(), r.node_count.to_string()),
                    ])
                })
                .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
            _ => vec![LOADING_TEXT.to_string()],
        },
        WorkflowView::Nodes | WorkflowView::Runs => {
            if ctx.detail_lines.is_empty() {
                vec!["Loading detail...".to_string()]
            } else {
                ctx.detail_lines.to_vec()
            }
        }
    };
    draw_detail_pane(
        frame,
        detail_area,
        format!("{} (Enter full)", ctx.workflow_view.label()),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

pub fn draw_executions(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::Executions(rows) => rows
            .iter()
            .map(|r| {
                format!(
                    "{} · {} · iter {} · {} tools · {}",
                    short_id(&r.id),
                    r.status,
                    r.iteration,
                    r.tool_calls,
                    r.started
                )
            })
            .collect(),
        _ => Vec::new(),
    };
    let statuses: Vec<String> = match data {
        ScreenData::Executions(rows) => rows.iter().map(|r| r.status.clone()).collect(),
        _ => Vec::new(),
    };

    let tabs = view_tabs(
        ctx.exec_view.label(),
        &ExecView::ALL.iter().map(|v| v.label()).collect::<Vec<_>>(),
    );
    let header_text =
        format!("f status · / find · X clear · Enter open session\n[ ] views: {tabs}");
    let (header_area, body_area) = split_management(area, 4);
    let header =
        Paragraph::new(header_text).block(titled_block("Filter", ColorRole::Warning, theme));
    frame.render_widget(header, header_area);

    let (list_area, detail_area) = split_list_detail(body_area);
    let title = format!("Executions ({})", list_suffix(rows.len(), ctx));
    let block = titled_block(&title, ColorRole::Warning, theme);
    render_status_rows(frame, list_area, block, &rows, &statuses, selected, theme);

    let detail = match ctx.exec_view {
        ExecView::Overview => match data {
            ScreenData::Executions(rows) => rows
                .get(selected.min(rows.len().saturating_sub(1)))
                .map(|r| {
                    tui_components::property_list::format_properties(&[
                        ("id".to_string(), r.id.clone()),
                        ("status".to_string(), r.status.clone()),
                        ("iteration".to_string(), r.iteration.to_string()),
                        ("tool calls".to_string(), r.tool_calls.to_string()),
                        ("started".to_string(), r.started.clone()),
                    ])
                })
                .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
            _ => vec![LOADING_TEXT.to_string()],
        },
        ExecView::Messages | ExecView::Tools | ExecView::Timeline | ExecView::Variables => {
            if ctx.detail_lines.is_empty() {
                vec!["Loading detail...".to_string()]
            } else {
                ctx.detail_lines.to_vec()
            }
        }
    };
    draw_detail_pane(
        frame,
        detail_area,
        format!("{} (Enter full)", ctx.exec_view.label()),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

pub fn draw_insights(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    theme: &Theme,
) -> Option<Rect> {
    let text = match data {
        ScreenData::Insights(d) => {
            let mut out = String::new();
            for table in &d.tables {
                out.push_str(&tui_components::data_table::format_table_within(
                    &table.rows,
                    area.width.saturating_sub(2) as usize,
                ));
                out.push('\n');
            }
            out
        }
        _ => LOADING_TEXT.to_string(),
    };
    let block = titled_block("Insights (Esc back)", ColorRole::Highlight, theme);
    frame.render_widget(Paragraph::new(text).block(block), area);
    None
}

pub fn draw_checkpoints(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::Checkpoints(rows) => rows
            .iter()
            .map(|r| {
                format!(
                    "{} · {} · {} · {} · {} · {}",
                    short_id(&r.id),
                    r.entity,
                    r.entity_type,
                    r.checkpoint_type,
                    r.status,
                    r.timestamp
                )
            })
            .collect(),
        _ => Vec::new(),
    };
    let statuses: Vec<String> = match data {
        ScreenData::Checkpoints(rows) => rows.iter().map(|r| r.status.clone()).collect(),
        _ => Vec::new(),
    };
    let title = format!(
        "Checkpoints ({}) (r refresh, R restore, U undo-input, c create, G purge, Enter detail, t chain, d delete, Esc back)",
        list_suffix(rows.len(), ctx)
    );
    let block = titled_block(&title, ColorRole::Highlight, theme);
    let (list_area, detail_area) = split_list_detail(area);
    render_status_rows(frame, list_area, block, &rows, &statuses, selected, theme);

    let detail = match data {
        ScreenData::Checkpoints(rows) => rows
            .get(selected.min(rows.len().saturating_sub(1)))
            .map(|row| {
                tui_components::property_list::format_properties(&[
                    ("id".to_string(), row.id.clone()),
                    ("entity".to_string(), row.entity.clone()),
                    ("entity type".to_string(), row.entity_type.clone()),
                    ("checkpoint type".to_string(), row.checkpoint_type.clone()),
                    ("status".to_string(), row.status.clone()),
                    ("timestamp".to_string(), row.timestamp.clone()),
                    ("tags".to_string(), row.tags.join(", ")),
                ])
            })
            .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
        _ => vec![LOADING_TEXT.to_string()],
    };
    draw_detail_pane(
        frame,
        detail_area,
        "Detail (Enter full)".to_string(),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

pub fn draw_catalog(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: &[CatalogRow] = match data {
        ScreenData::Catalog(rows) => rows,
        _ => &[],
    };
    let counts = catalog_counts(rows);
    let labels: Vec<String> = std::iter::once(format!("All ({})", rows.len()))
        .chain(
            counts
                .iter()
                .map(|(kind, count)| format!("{} ({count})", kind.label())),
        )
        .collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let tabs = view_tabs(catalog_tab_label(ctx.catalog_tab), &label_refs);
    let header_text = format!(
        "tabs: {tabs}\nTab / [ ] switch tab - / find - X clear - r refresh - Enter detail - Esc back"
    );
    let (header_area, body_area) = split_management(area, 4);
    let header = Paragraph::new(header_text).block(titled_block("Catalog", ColorRole::Add, theme));
    frame.render_widget(header, header_area);

    let (list_area, detail_area) = split_list_detail(body_area);
    let list_rows: Vec<String> = rows
        .iter()
        .map(|row| {
            let qualifier = row.qualifier();
            let qualifier = if qualifier.is_empty() { "-" } else { qualifier };
            format!(
                "{} · {} · {} · {}",
                row.kind.label(),
                row.name,
                qualifier,
                short_id(&row.id)
            )
        })
        .collect();
    let statuses: Vec<String> = rows
        .iter()
        .map(|row| match row.kind {
            CatalogKind::Resources | CatalogKind::Definitions => row.status.clone(),
            CatalogKind::Templates | CatalogKind::Events => String::new(),
        })
        .collect();
    let title = format!(
        "Catalog [{}] ({})",
        catalog_tab_label(ctx.catalog_tab),
        list_suffix(list_rows.len(), ctx)
    );
    let block = titled_block(&title, ColorRole::Add, theme);
    render_status_rows(
        frame, list_area, block, &list_rows, &statuses, selected, theme,
    );

    let detail = match data {
        ScreenData::Catalog(rows) => rows
            .get(selected.min(rows.len().saturating_sub(1)))
            .map(|row| {
                let mut props = vec![
                    ("id".to_string(), row.id.clone()),
                    ("kind".to_string(), row.kind.label().to_string()),
                    ("name".to_string(), row.name.clone()),
                ];
                if !row.status.is_empty() {
                    props.push(("status".to_string(), row.status.clone()));
                }
                if !row.summary.is_empty() {
                    let key = match row.kind {
                        CatalogKind::Templates | CatalogKind::Definitions => "kind",
                        _ => "summary",
                    };
                    props.push((key.to_string(), row.summary.clone()));
                }
                let mut out = tui_components::property_list::format_properties(&props);
                if !row.detail.trim().is_empty() {
                    out.push(String::new());
                    out.extend(row.detail.lines().map(str::to_string));
                }
                out
            })
            .unwrap_or_else(|| {
                if !ctx.filter.trim().is_empty() {
                    vec![format!("No matches for {:?} (X clear).", ctx.filter)]
                } else {
                    vec![EMPTY_TEXT.to_string()]
                }
            }),
        _ => vec![LOADING_TEXT.to_string()],
    };
    draw_detail_pane(
        frame,
        detail_area,
        "Detail (Enter full)".to_string(),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

pub fn draw_file_workspace(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::FileWorkspace(rows) => rows
            .iter()
            .map(|r| format!("{} · {} · {}", r.change_type, r.path, r.actor))
            .collect(),
        _ => Vec::new(),
    };
    let title = format!(
        "File workspace ({}) (r refresh, Enter diff, t timeline, Y sync, s submit, m merge, M main, R revert, u undo, ^r redo, g gc, i reindex, Esc back)",
        list_suffix(rows.len(), ctx)
    );
    let (list_area, detail_area) = split_list_detail(area);
    let block = titled_block(&title, ColorRole::Highlight, theme);
    render_rows(frame, list_area, block, &rows, selected, theme);

    let detail = match data {
        ScreenData::FileWorkspace(rows) => rows
            .get(selected.min(rows.len().saturating_sub(1)))
            .map(|row| {
                tui_components::property_list::format_properties(&[
                    ("path".to_string(), row.path.clone()),
                    ("actor".to_string(), row.actor.clone()),
                    ("change".to_string(), row.change_type.clone()),
                ])
                .into_iter()
                .chain(std::iter::once(String::new()))
                .chain(row.detail.lines().map(str::to_string))
                .collect()
            })
            .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
        _ => vec![LOADING_TEXT.to_string()],
    };
    draw_detail_pane(
        frame,
        detail_area,
        "Diff (Enter full)".to_string(),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

pub fn draw_file_approvals(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::FileApprovals(rows) => rows
            .iter()
            .map(|r| format!("{} file(s) · {} · {}", r.files, r.actor, r.submitted))
            .collect(),
        _ => Vec::new(),
    };
    let statuses: Vec<String> = match data {
        ScreenData::FileApprovals(rows) => rows.iter().map(|r| r.status.clone()).collect(),
        _ => Vec::new(),
    };
    let title = format!(
        "Approvals ({}) (r refresh, y approve, n reject, Enter detail, Esc back)",
        list_suffix(rows.len(), ctx)
    );
    let (list_area, detail_area) = split_list_detail(area);
    let block = titled_block(&title, ColorRole::Highlight, theme);
    render_status_rows(frame, list_area, block, &rows, &statuses, selected, theme);

    let detail = match data {
        ScreenData::FileApprovals(rows) => rows
            .get(selected.min(rows.len().saturating_sub(1)))
            .map(|row| row.detail.lines().map(str::to_string).collect())
            .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
        _ => vec![LOADING_TEXT.to_string()],
    };
    draw_detail_pane(
        frame,
        detail_area,
        "Detail (Enter full)".to_string(),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

pub fn draw_conflicts(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::Conflicts(rows) => rows
            .iter()
            .map(|r| {
                let regions = if r.binary {
                    "binary".to_string()
                } else {
                    format!("{} region(s)", r.regions)
                };
                format!("{} · {} · {}", r.path, regions, r.partition)
            })
            .collect(),
        _ => Vec::new(),
    };
    let statuses: Vec<String> = match data {
        ScreenData::Conflicts(rows) => rows
            .iter()
            .map(|r| {
                let mut tags: Vec<String> = Vec::new();
                if r.binary {
                    tags.push("binary".to_string());
                }
                if !r.snapshot_id.is_empty() {
                    tags.push(short_commit(&r.snapshot_id));
                }
                tags.join(" ")
            })
            .collect(),
        _ => Vec::new(),
    };
    let title = format!(
        "Conflicts ({}) (r refresh, o accept ours, t accept theirs, Enter detail, Esc back)",
        list_suffix(rows.len(), ctx)
    );
    let (list_area, detail_area) = split_list_detail(area);
    let block = titled_block(&title, ColorRole::Highlight, theme);
    render_status_rows(frame, list_area, block, &rows, &statuses, selected, theme);

    let detail = match data {
        ScreenData::Conflicts(rows) => rows
            .get(selected.min(rows.len().saturating_sub(1)))
            .map(|row| row.detail.lines().map(str::to_string).collect())
            .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
        _ => vec![LOADING_TEXT.to_string()],
    };
    draw_detail_pane(
        frame,
        detail_area,
        "Detail (Enter full)".to_string(),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

/// Shorten a commit id for a row status badge.
fn short_commit(id: &str) -> String {
    id.chars().take(8).collect()
}

pub fn draw_git(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::Git(rows) => rows
            .iter()
            .map(|r| format!("{} · {}", r.status, r.path))
            .collect(),
        _ => Vec::new(),
    };
    let statuses: Vec<String> = match data {
        ScreenData::Git(rows) => rows.iter().map(|r| r.status.clone()).collect(),
        _ => Vec::new(),
    };
    let title = format!(
        "Git status (read-only) ({}) (r refresh, Enter detail, Esc back)",
        list_suffix(rows.len(), ctx)
    );
    let (list_area, detail_area) = split_list_detail(area);
    let block = titled_block(&title, ColorRole::Highlight, theme);
    render_status_rows(frame, list_area, block, &rows, &statuses, selected, theme);

    let detail = match data {
        ScreenData::Git(rows) => rows
            .get(selected.min(rows.len().saturating_sub(1)))
            .map(|row| {
                if row.detail.trim().is_empty() {
                    vec![
                        format!("path: {}", row.path),
                        format!("status: {}", row.status),
                    ]
                } else {
                    row.detail.lines().map(str::to_string).collect()
                }
            })
            .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
        _ => vec![LOADING_TEXT.to_string()],
    };
    draw_detail_pane(
        frame,
        detail_area,
        "Detail (Enter full)".to_string(),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

/// Version timeline of one workspace file, opened from the Files screen.
/// The name row marks renames (`← from`) so the rename chain reads top-down.
pub fn draw_file_timeline(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::FileTimeline(d) => d
            .rows
            .iter()
            .map(|r| {
                let rename = r
                    .moved_from
                    .as_deref()
                    .map(|from| format!(" ← {from}"))
                    .unwrap_or_default();
                format!(
                    "{} · {} · {} ({}){rename}",
                    r.timestamp, r.snapshot, r.path, r.source
                )
            })
            .collect(),
        _ => Vec::new(),
    };
    let original = match data {
        ScreenData::FileTimeline(d) if !d.original_path.is_empty() => d.original_path.as_str(),
        _ => "(no file selected)",
    };
    let title = format!(
        "Timeline {original} ({}) (r refresh, Enter detail, Esc back)",
        list_suffix(rows.len(), ctx)
    );
    let (list_area, detail_area) = split_list_detail(area);
    let block = titled_block(&title, ColorRole::Highlight, theme);
    render_rows(frame, list_area, block, &rows, selected, theme);

    let detail = match data {
        ScreenData::FileTimeline(d) => d
            .rows
            .get(selected.min(d.rows.len().saturating_sub(1)))
            .map(|row| row.detail.lines().map(str::to_string).collect())
            .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
        _ => vec![LOADING_TEXT.to_string()],
    };
    draw_detail_pane(
        frame,
        detail_area,
        "Version (Enter full)".to_string(),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

/// Git sync of the file-checkpoint store, opened from the Files screen.
/// Three fixed sections (reconcile point, external update, sync defaults)
/// render from the cached fetch; writes run through the shell actions.
pub fn draw_file_sync(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::FileSync(d) => d
            .rows
            .iter()
            .map(|r| format!("{} · {}", r.title, r.summary))
            .collect(),
        _ => Vec::new(),
    };
    let title = format!(
        "Sync ({}) (r refresh, e export, p import, b rebase, Enter detail, Esc back)",
        list_suffix(rows.len(), ctx)
    );
    let (list_area, detail_area) = split_list_detail(area);
    let block = titled_block(&title, ColorRole::Highlight, theme);
    render_rows(frame, list_area, block, &rows, selected, theme);

    let detail = match data {
        ScreenData::FileSync(d) => d
            .rows
            .get(selected.min(d.rows.len().saturating_sub(1)))
            .map(|row| row.detail.lines().map(str::to_string).collect())
            .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
        _ => vec![LOADING_TEXT.to_string()],
    };
    draw_detail_pane(
        frame,
        detail_area,
        "Section (Enter full)".to_string(),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

/// Staged edit sessions (edit groups), read-only.
pub fn draw_edit_sessions(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    selected: usize,
    theme: &Theme,
    ctx: &ScreenContext,
) -> Option<Rect> {
    let rows: Vec<String> = match data {
        ScreenData::EditSessions(rows) => rows
            .iter()
            .map(|r| {
                let label = if r.label.is_empty() {
                    "-"
                } else {
                    r.label.as_str()
                };
                format!("{} · {label} · {}", short_id(&r.id), r.created_at)
            })
            .collect(),
        _ => Vec::new(),
    };
    let title = format!(
        "Edit sessions ({}) (r refresh, b begin, X rollback, Enter detail, Esc back)",
        list_suffix(rows.len(), ctx)
    );
    let (list_area, detail_area) = split_list_detail(area);
    let block = titled_block(&title, ColorRole::Highlight, theme);
    render_rows(frame, list_area, block, &rows, selected, theme);

    let detail = match data {
        ScreenData::EditSessions(rows) => rows
            .get(selected.min(rows.len().saturating_sub(1)))
            .map(|row| row.detail.lines().map(str::to_string).collect())
            .unwrap_or_else(|| vec![EMPTY_TEXT.to_string()]),
        _ => vec![LOADING_TEXT.to_string()],
    };
    draw_detail_pane(
        frame,
        detail_area,
        "Session (Enter full)".to_string(),
        &detail,
        ctx.detail_scroll,
        theme,
    );
    Some(detail_area)
}

pub fn draw_settings(
    frame: &mut Frame,
    area: Rect,
    data: &ScreenData,
    scroll: usize,
    theme: &Theme,
) -> Option<Rect> {
    let lines: Vec<String> = match data {
        ScreenData::Settings(d) => {
            let mut out = vec![
                format!("Theme: {}", d.theme),
                String::new(),
                "LLM profiles (m to change default):".to_string(),
            ];
            if d.profiles.is_empty() {
                out.push("  (none configured)".to_string());
            }
            for p in &d.profiles {
                let marker = if d.default_profile.as_deref() == Some(p.id.as_str()) {
                    " *"
                } else {
                    ""
                };
                out.push(format!("  {} · {} · {}{}", p.id, p.name, p.model, marker));
            }
            out.push(String::new());
            out.push(format!("Local config ({}):", d.local.config_path));
            out.push(format!(
                "  [o] {}",
                tui_components::property_list::format_toggle(
                    "mouse capture",
                    d.local.mouse_capture
                )
            ));
            out.push(format!(
                "  [s] {} (instant)",
                tui_components::property_list::format_toggle(
                    "session scrollbar",
                    d.local.session_scrollbar
                )
            ));
            out.push(format!(
                "  [b] {} (instant)",
                tui_components::property_list::format_toggle("sidebar", d.local.sidebar)
            ));
            out.push(format!("  [c] copy_target: {}", d.local.copy_target));
            out.push(format!(
                "  [t] double-esc: {} (instant, empty-composer double-Esc)",
                d.local.double_escape
            ));
            out.push(format!(
                "  [e] {} · [l] level {}",
                tui_components::property_list::format_toggle(
                    "tool output",
                    d.local.tool_output_enabled
                ),
                d.local.tool_output_level
            ));
            out.push(format!(
                "  [+/-] preview: {} lines · {} chars",
                d.local.preview_max_lines, d.local.preview_max_chars
            ));
            out.push(format!(
                "  appearance theme: {} · motion performance: {}",
                d.local.appearance_theme, d.local.motion_performance
            ));
            out.push(format!(
                "  notifications: {}",
                d.local
                    .notification_enabled
                    .map(|v| if v { "on" } else { "off" })
                    .unwrap_or("auto")
            ));
            out.push(String::new());
            out.push("Plugin settings:".to_string());
            if d.plugin_settings.is_empty() {
                out.push("  (no plugin settings registered)".to_string());
            } else {
                for (plugin, rows) in tui_core::screen_data::group_plugin_settings(
                    &d.plugin_settings,
                    &d.plugin_values,
                ) {
                    out.push(format!("  [{plugin}]"));
                    for row in rows {
                        let shape = if row.constrained { "select" } else { "text" };
                        out.push(format!(
                            "    {} · {} = {} ({shape})",
                            row.key, row.label, row.value
                        ));
                    }
                }
            }
            out.push(String::new());
            out.push(
                "Local changes save to the config file; restart applies them (session_scrollbar / sidebar instant)."
                    .to_string(),
            );
            out
        }
        _ => vec![LOADING_TEXT.to_string()],
    };
    let capacity = usize::from(area.height.saturating_sub(2)).max(1);
    let max_scroll = lines.len().saturating_sub(capacity);
    let scroll = scroll.min(max_scroll);
    let end = (scroll + capacity).min(lines.len());
    let text = lines[scroll..end].join("\n");
    let block = titled_block(
        "Settings (j/k scroll, o/c/e/l/s/t local keys, +/- preview, m model, Esc back)",
        ColorRole::Default,
        theme,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if scrollbar::visible_in(inner, lines.len(), capacity) {
        let (content, gutter) = scrollbar::split_content_gutter(inner);
        frame.render_widget(Paragraph::new(text), content);
        scrollbar::render(frame, gutter, lines.len(), capacity, scroll, theme);
    } else {
        frame.render_widget(Paragraph::new(text), inner);
    }
    None
}

/// Snapshot of the search-palette state, keeping the draw entry point to
/// four arguments.
pub struct SearchPaletteView<'a> {
    pub input: &'a str,
    pub query: &'a str,
    pub results: &'a [SearchRow],
    pub truncated: bool,
    pub running: bool,
    pub selected: usize,
    pub error: Option<&'a str>,
}

/// One session row for the session list browser.
pub struct SessionListRow<'a> {
    pub title: &'a str,
    pub session_id: &'a str,
    pub streaming: bool,
    pub pinned: bool,
    pub active: bool,
}

/// Snapshot of the session list browser: live tabs plus the read-only
/// recent-sessions pane. Exactly one pane is visible; `show_recent`
/// selects it.
pub struct SessionListView<'a> {
    pub tabs: &'a [SessionListRow<'a>],
    pub tab_selected: usize,
    pub show_recent: bool,
    pub recent_rows: &'a [String],
    pub recent_selected: usize,
    pub recent_filter: &'a str,
    /// Whether the recent pane hides untitled sessions.
    pub recent_named_only: bool,
    /// Session id armed for deletion (two-step confirm), if any.
    pub recent_pending: Option<&'a str>,
}

/// Session list browser overlay: centered floating list of open tabs with
/// pin/streaming markers, plus a recent-sessions pane. Tabs keys: j/k
/// move, Enter switch, d close, p pin, x prune, Tab recent. Recent keys:
/// j/k move, Enter continue (switch or open with history), typing filters
/// over id/title/status (`"phrase"` matches exactly), Ctrl+D deletes in
/// two steps, Ctrl+R renames to filter, Ctrl+N toggles named-only, Tab tabs.
/// Esc cancels an armed delete first, then clears the filter, then closes.
pub fn draw_session_list(frame: &mut Frame, area: Rect, view: &SessionListView, theme: &Theme) {
    let popup = tui_components::modal::centered_rect(70, 60, area);
    frame.render_widget(Clear, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(popup);
    let hint = if view.show_recent {
        Paragraph::new(
            "↑/↓ move · Enter continue · Ctrl+D delete (x2) · Ctrl+R rename · Ctrl+N named · Tab tabs · Esc close",
        )
    } else {
        Paragraph::new("Enter switch · d close · p pin · x prune · Tab recent · Esc close")
    }
    .block(titled_block("Sessions", ColorRole::Accent, theme));
    frame.render_widget(hint, chunks[0]);
    if view.show_recent {
        let items: Vec<ListItem> = view
            .recent_rows
            .iter()
            .enumerate()
            .map(|(idx, text)| {
                ListItem::new(text.as_str())
                    .style(selected_style(idx == view.recent_selected, theme))
            })
            .collect();
        let mut state = ListState::default();
        if !view.recent_rows.is_empty() {
            state.select(Some(view.recent_selected.min(view.recent_rows.len() - 1)));
        }
        let list =
            List::new(items).block(titled_block("Recent sessions", ColorRole::Accent, theme));
        frame.render_stateful_widget(list, chunks[1], &mut state);
        let status = if let Some(pending) = view.recent_pending {
            format!(
                "confirm delete {}: Ctrl+D again (Esc cancels) · Tab for open tabs",
                short_id(pending)
            )
        } else if view.recent_named_only && view.recent_rows.is_empty() {
            "no named sessions — Ctrl+N for all · Tab for open tabs".to_string()
        } else if !view.recent_filter.is_empty() && view.recent_rows.is_empty() {
            format!("no match for '{}' · Tab for open tabs", view.recent_filter)
        } else if view.recent_filter.is_empty() && view.recent_rows.is_empty() {
            "no recent sessions yet — send a turn first · Tab for open tabs".to_string()
        } else if view.recent_named_only {
            format!(
                "named only ({} shown) · Ctrl+N for all · Tab for open tabs",
                view.recent_rows.len()
            )
        } else if view.recent_filter.is_empty() {
            format!("({}) recent · Tab for open tabs", view.recent_rows.len())
        } else {
            format!("filter: {} · Tab for open tabs", view.recent_filter)
        };
        frame.render_widget(Paragraph::new(status), chunks[2]);
        return;
    }
    let items: Vec<ListItem> = view
        .tabs
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            let pin = if row.pinned { "◆" } else { " " };
            let stream = if row.streaming { " …" } else { "" };
            let current = if row.active { " ●" } else { "" };
            let text = format!(
                "{} {} {} {}{}{}",
                idx + 1,
                pin,
                row.title,
                short_id(row.session_id),
                stream,
                current,
            );
            ListItem::new(text).style(selected_style(idx == view.tab_selected, theme))
        })
        .collect();
    let mut state = ListState::default();
    if !view.tabs.is_empty() {
        state.select(Some(view.tab_selected.min(view.tabs.len() - 1)));
    }
    let list = List::new(items).block(titled_block("Open tabs", ColorRole::Accent, theme));
    frame.render_stateful_widget(list, chunks[1], &mut state);
    frame.render_widget(Paragraph::new("Tab for recent sessions"), chunks[2]);
}

/// Search palette overlay: centered floating input plus result list.
/// Hit layout published by one palette overlay frame: the inner list
/// area, the list scroll offset after painting, and per displayed row the
/// item index it stands for (`None` for status rows that never activate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteHitLayout {
    pub list_area: Rect,
    pub offset: usize,
    pub targets: Vec<Option<usize>>,
}

impl PaletteHitLayout {
    /// Item index under an absolute terminal cell, if the cell lands on an
    /// actionable row of this layout.
    pub fn item_at(&self, col: u16, row: u16) -> Option<usize> {
        if col < self.list_area.x || col >= self.list_area.x.saturating_add(self.list_area.width) {
            return None;
        }
        if row < self.list_area.y || row >= self.list_area.y.saturating_add(self.list_area.height) {
            return None;
        }
        let rel = row.saturating_sub(self.list_area.y) as usize;
        self.targets
            .get(self.offset.saturating_add(rel))
            .copied()
            .flatten()
    }
}

/// Inner list area of a bordered popup list chunk: one cell of border on
/// every side. Empty areas yield an empty rectangle so no click lands.
fn palette_list_area(chunk: Rect) -> Rect {
    if chunk.width < 3 || chunk.height < 3 {
        return Rect::new(chunk.x, chunk.y, 0, 0);
    }
    Rect::new(
        chunk.x.saturating_add(1),
        chunk.y.saturating_add(1),
        chunk.width.saturating_sub(2),
        chunk.height.saturating_sub(2),
    )
}

pub fn draw_search_palette(
    frame: &mut Frame,
    area: Rect,
    palette: &SearchPaletteView<'_>,
    theme: &Theme,
) -> PaletteHitLayout {
    use ratatui::layout::{Constraint, Direction, Layout};
    let popup = tui_components::modal::centered_rect(70, 60, area);
    frame.render_widget(Clear, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(3)])
        .split(popup);
    let input_block = titled_block("Search (Enter run, Esc close)", ColorRole::Accent, theme);
    frame.render_widget(
        Paragraph::new(format!("> {}", palette.input)).block(input_block),
        chunks[0],
    );
    let mut rows: Vec<String> = Vec::new();
    let mut targets: Vec<Option<usize>> = Vec::new();
    if palette.running {
        rows.push("Searching...".to_string());
        targets.push(None);
    } else if let Some(message) = palette.error {
        rows.push(format!("error: {message}"));
        targets.push(None);
    } else {
        if palette.results.is_empty() && !palette.query.is_empty() {
            rows.push(format!("No results for \"{}\"", palette.query));
            targets.push(None);
        }
        for (index, row) in palette.results.iter().enumerate() {
            rows.push(format!(
                "[{}] {} · {} (score {})",
                row.kind,
                row.label,
                short_id(&row.id),
                row.score
            ));
            targets.push(Some(index));
        }
        if palette.truncated {
            rows.push("(results truncated)".to_string());
            targets.push(None);
        }
        if rows.is_empty() {
            rows.push("Type a query and press Enter to search.".to_string());
            targets.push(None);
        }
    }
    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(idx, text)| {
            ListItem::new(text.as_str()).style(selected_style(idx == palette.selected, theme))
        })
        .collect();
    let mut state = ListState::default();
    if !rows.is_empty() {
        state.select(Some(palette.selected.min(rows.len() - 1)));
    }
    let list = List::new(items).block(titled_block("Results", ColorRole::Accent, theme));
    frame.render_stateful_widget(list, chunks[1], &mut state);
    PaletteHitLayout {
        list_area: palette_list_area(chunks[1]),
        offset: state.offset(),
        targets,
    }
}

/// Snapshot of the shell command palette: the typed filter plus the
/// preformatted command rows. The shell builds rows from the command
/// registry so this draw entry point stays a pure list renderer.
pub struct CommandPaletteView<'a> {
    pub input: &'a str,
    pub rows: &'a [String],
    pub selected: usize,
}

/// Command palette overlay: centered floating input plus command list.
/// The overlay never touches the session composer: it paints over the
/// current screen and closes back to the untouched draft.
pub fn draw_command_palette(
    frame: &mut Frame,
    area: Rect,
    palette: &CommandPaletteView<'_>,
    theme: &Theme,
) -> PaletteHitLayout {
    use ratatui::layout::{Constraint, Direction, Layout};
    let popup = tui_components::modal::centered_rect(70, 60, area);
    frame.render_widget(Clear, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(3)])
        .split(popup);
    let input_block = titled_block("Commands (Enter run, Esc close)", ColorRole::Accent, theme);
    frame.render_widget(
        Paragraph::new(format!("> {}", palette.input)).block(input_block),
        chunks[0],
    );
    let mut rows: Vec<String> = palette.rows.to_vec();
    let mut targets: Vec<Option<usize>> = (0..rows.len()).map(Some).collect();
    if rows.is_empty() {
        rows.push("No matching command.".to_string());
        targets.push(None);
    }
    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(idx, text)| {
            ListItem::new(text.as_str()).style(selected_style(idx == palette.selected, theme))
        })
        .collect();
    let mut state = ListState::default();
    if !rows.is_empty() {
        state.select(Some(palette.selected.min(rows.len() - 1)));
    }
    let list = List::new(items).block(titled_block("Commands", ColorRole::Accent, theme));
    frame.render_stateful_widget(list, chunks[1], &mut state);
    PaletteHitLayout {
        list_area: palette_list_area(chunks[1]),
        offset: state.offset(),
        targets,
    }
}

/// Session tree placeholder overlay: centered floating panel naming the
/// session the tree belongs to, shown while the tree model loads or when
/// the fetch failed (`note` carries the loading/error text).
pub fn draw_session_tree_placeholder(
    frame: &mut Frame,
    area: Rect,
    session_id: Option<&str>,
    note: &str,
    theme: &Theme,
) {
    let popup = tui_components::modal::centered_rect(70, 40, area);
    frame.render_widget(Clear, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(3)])
        .split(popup);
    let hint = Paragraph::new("Session tree · Esc close").block(titled_block(
        "Session tree",
        ColorRole::Accent,
        theme,
    ));
    frame.render_widget(hint, chunks[0]);
    let body = match session_id {
        Some(id) => format!("Session {}\n\n{note}", short_id(id)),
        None => "No active session.".to_string(),
    };
    let panel = Paragraph::new(body).block(titled_block("Tree", ColorRole::Accent, theme));
    frame.render_widget(panel, chunks[1]);
}

/// Snapshot of the loaded session tree browser for drawing.
pub struct SessionTreeView<'a> {
    pub session_id: &'a str,
    pub rows: &'a [String],
    pub selected: usize,
    pub status: &'a str,
    pub restore_prompt: bool,
}

/// Session tree browser overlay: centered floating list of one session's
/// messages with checkpoint section markers. Keys: j/k move, PgUp/PgDn
/// page, Home/End jump, Enter/y copy row, 1/2/3 filter, f cycle filter,
/// Left/Right fold section, typing searches, Esc clears search then closes.
pub fn draw_session_tree(frame: &mut Frame, area: Rect, view: &SessionTreeView, theme: &Theme) {
    let popup = tui_components::modal::centered_rect(80, 80, area);
    frame.render_widget(Clear, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(popup);
    let title = format!("Session tree {}", short_id(view.session_id));
    let hint_text = if view.restore_prompt {
        "restore scope: 1 history · 2 workspace · 3 both · Esc cancel".to_string()
    } else {
        "↑/↓ move · PgUp/PgDn · Enter restore · Ctrl+Y copy · Ctrl+B mark · Ctrl+D/T/A/R filter · Ctrl+O cycle · Ctrl+E expand · Ctrl+G collapse · ←/→ fold · type to search · Esc close".to_string()
    };
    let hint = Paragraph::new(hint_text).block(titled_block(&title, ColorRole::Accent, theme));
    frame.render_widget(hint, chunks[0]);
    if view.rows.is_empty() {
        let empty = Paragraph::new("No entries match (change filter or clear search).")
            .block(titled_block("Tree", ColorRole::Accent, theme));
        frame.render_widget(empty, chunks[1]);
    } else {
        let items: Vec<ListItem> = view
            .rows
            .iter()
            .enumerate()
            .map(|(idx, text)| {
                ListItem::new(text.as_str()).style(selected_style(idx == view.selected, theme))
            })
            .collect();
        let mut state = ListState::default();
        state.select(Some(view.selected.min(view.rows.len() - 1)));
        let list = List::new(items).block(titled_block("Tree", ColorRole::Accent, theme));
        frame.render_stateful_widget(list, chunks[1], &mut state);
    }
    frame.render_widget(Paragraph::new(view.status), chunks[2]);
}

/// Navigation overlay: screen list taking 30% of the width. Moved here from the
/// application shell so management drawing lives in the screen module; the
/// shell only decides when the overlay is active.
pub fn draw_sidebar_overlay(
    frame: &mut Frame,
    area: Rect,
    entries: &[ScreenKind],
    selected: usize,
) {
    use ratatui::widgets::Clear;
    let sidebar_width = (f32::from(area.width) * 0.3) as u16;
    let sidebar_area = Rect {
        x: area.x,
        y: area.y,
        width: sidebar_width,
        height: area.height.saturating_sub(1),
    };
    frame.render_widget(Clear, sidebar_area);
    let block = Block::default()
        .title(" Navigation ")
        .borders(Borders::ALL)
        .style(Style::default().fg(Color::Cyan));
    let screens: Vec<String> = entries
        .iter()
        .map(|kind| match screen_digit(*kind) {
            Some(digit) => format!("{digit}. {}", kind.title()),
            None => format!("· {}", kind.title()),
        })
        .collect();
    let items: Vec<ListItem> = screens
        .iter()
        .map(|name| ListItem::new(name.as_str()))
        .collect();
    let mut state = ListState::default();
    state.select(Some(selected.min(screens.len().saturating_sub(1))));
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default().fg(Color::Black).bg(Color::Cyan));
    frame.render_stateful_widget(list, sidebar_area, &mut state);
}

/// Transcript history overlay: full-screen history view. Moved here from the
/// application shell for the same reason as above.
/// Scrollback window and paging state the history overlay paints.
///
/// The overlay owns the data and the cursor; the renderer only reports back
/// how the laid-out window clamped the viewport offset.
pub struct HistoryOverlayView<'a> {
    /// Session the scrollback belongs to, while one is open.
    pub session_id: Option<&'a str>,
    /// Loaded scrollback, oldest page first.
    pub lines: &'a [HistoryLine],
    /// Display rows the viewport sits above the tail. Clamped in place to the
    /// laid-out window, so the flag the draw returns tells the key handler
    /// whether the viewport has reached the oldest loaded row.
    pub scroll: usize,
    /// Older messages exist behind the loaded window.
    pub has_more: bool,
    /// A page fetch is in flight.
    pub loading: bool,
    /// Why loading stopped, when a fetch failed.
    pub error: Option<&'a str>,
    /// Optional reflow cache shared with the overlay owner; when set,
    /// rows are reused across frames until the loaded lines change.
    pub reflow_cache: Option<&'a mut HistoryReflowCache>,
}

/// Per-width reflow cache for the history overlay, keyed by a content
/// fingerprint of the loaded lines. The overlay reflows its whole
/// scrollback on every frame otherwise (measured at multiple ms/frame
/// for thousand-line windows); a fingerprint change drops the cache.
#[derive(Debug, Default)]
pub struct HistoryReflowCache {
    fingerprint: u64,
    by_width: std::collections::HashMap<u16, Vec<Line<'static>>>,
    logical: Option<(u64, std::sync::Arc<str>)>,
}

impl HistoryReflowCache {
    fn rows_for(
        &mut self,
        fingerprint: u64,
        width: u16,
        make: impl FnOnce() -> Vec<Line<'static>>,
    ) -> &Vec<Line<'static>> {
        if self.fingerprint != fingerprint {
            self.fingerprint = fingerprint;
            self.by_width.clear();
        }
        self.by_width.entry(width).or_insert_with(make)
    }

    fn logical_for(
        &mut self,
        fingerprint: u64,
        make: impl FnOnce() -> std::sync::Arc<str>,
    ) -> std::sync::Arc<str> {
        match &self.logical {
            Some((cached, text)) if *cached == fingerprint => text.clone(),
            _ => {
                let text = make();
                self.logical = Some((fingerprint, text.clone()));
                text
            }
        }
    }
}

pub struct HistoryOverlayLayout {
    /// The viewport rests on the oldest loaded row.
    pub at_top: bool,
    /// Badge hit rectangle, when the badge is painted.
    pub badge: Option<Rect>,
    /// Text rectangle the rows landed in.
    pub content: Rect,
    /// Wrapped row index painted at the top of `content`.
    pub top_row: usize,
}

/// Draw the history overlay over `area`, tail anchored: the viewport reads
/// from the bottom up and only the rows inside the window are painted.
/// Returns the paging state, badge rectangle and content geometry the shell
/// uses for mouse selection.
pub fn draw_transcript_overlay(
    frame: &mut Frame,
    area: Rect,
    view: &mut HistoryOverlayView<'_>,
    panel: Option<&mut SelectablePanel>,
    theme: &Theme,
) -> HistoryOverlayLayout {
    use ratatui::widgets::Clear;
    frame.render_widget(Clear, area);
    let overlay_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: area.height.saturating_sub(1),
    };
    // Flush transcript: no frame block, so text starts at column 0 and uses
    // the full terminal width like the live chat stream.
    let inner = overlay_area;
    let capacity = usize::from(inner.height.max(1));

    // Reflow every loaded line to the window width and carry its role color
    // into the spans, so the roles the loader assigns stay readable here.
    let reflow = |width: u16| -> Vec<Line<'static>> {
        let mut rows: Vec<Line<'static>> = Vec::with_capacity(view.lines.len());
        for source in view.lines {
            let role_style = theme.style_for_role(source.role.to_color_role());
            for mut row in source.display_lines(width) {
                for span in &mut row.spans {
                    span.style = role_style.patch(span.style);
                }
                rows.push(row);
            }
        }
        rows
    };
    // Content fingerprint for the reflow cache: a cheap xor-fold over
    // per-line identities, far cheaper than reflowing every row.
    let fingerprint = view
        .lines
        .iter()
        .fold(view.lines.len() as u64, |acc, line| {
            acc.wrapping_mul(0x100000001b3) ^ line.identity()
        });
    let rows_at = |cache: Option<&mut HistoryReflowCache>, width: u16| -> Vec<Line<'static>> {
        match cache {
            Some(cache) => cache.rows_for(fingerprint, width, || reflow(width)).clone(),
            None => reflow(width),
        }
    };
    let mut cache = view.reflow_cache.take();
    let rows = rows_at(cache.as_deref_mut(), inner.width.max(1));
    // Reserve the gutter only when the bar will actually show; reflow again
    // at the narrowed width so no text column is lost underneath it.
    let (content, gutter, rows) =
        if scrollbar::visible_in(inner, rows.len(), capacity) && inner.width > 1 {
            let narrowed = rows_at(cache.as_deref_mut(), inner.width - 1);
            if scrollbar::should_show(narrowed.len(), capacity) {
                let (content, gutter) = scrollbar::split_content_gutter(inner);
                (content, Some(gutter), narrowed)
            } else {
                (inner, None, rows)
            }
        } else {
            (inner, None, rows)
        };

    let max_scroll = rows.len().saturating_sub(capacity);
    view.scroll = view.scroll.min(max_scroll);
    let at_top = view.scroll >= max_scroll;
    let end = rows.len().saturating_sub(view.scroll);
    let start = end.saturating_sub(capacity);
    let top = scrollbar::clamp_top(start, rows.len(), capacity);
    frame.render_widget(Paragraph::new(rows[start..end].to_vec()), content);
    if let Some(gutter) = gutter {
        scrollbar::render(frame, gutter, rows.len(), capacity, top, theme);
    }
    if let Some(panel) = panel {
        let overlay_lines = view.lines;
        let logical_text: std::sync::Arc<str> = match cache.as_deref_mut() {
            Some(cache) => cache.logical_for(fingerprint, || {
                let joined = overlay_lines
                    .iter()
                    .flat_map(|line| line.logical_plain_lines())
                    .collect::<Vec<_>>()
                    .join("\n");
                std::sync::Arc::from(joined.as_str())
            }),
            None => {
                let joined = overlay_lines
                    .iter()
                    .flat_map(|line| line.logical_plain_lines())
                    .collect::<Vec<_>>()
                    .join("\n");
                std::sync::Arc::from(joined.as_str())
            }
        };
        panel.set_plain(logical_text, usize::from(content.width));
        let style = Style::default().add_modifier(Modifier::REVERSED);
        let buf = frame.buffer_mut();
        let right = content.x.saturating_add(content.width);
        for (row, from, to) in panel.highlight_cells(content, start as u16) {
            if row < content.y || row >= content.y.saturating_add(content.height) {
                continue;
            }
            let end = to.min(right);
            if from >= end {
                continue;
            }
            buf.set_style(Rect::new(from, row, end - from, 1), style);
        }
    }
    let badge = paint_overlay_jump_badge(frame, content, view.scroll, theme);

    if area.height > 0 {
        let status_area = Rect {
            x: area.x,
            y: area.y + area.height - 1,
            width: area.width,
            height: 1,
        };
        frame.render_widget(
            Paragraph::new(history_status(view, at_top))
                .style(theme.style_for_role(ColorRole::Muted)),
            status_area,
        );
    }
    HistoryOverlayLayout {
        at_top,
        badge,
        content,
        top_row: start,
    }
}

/// One line below the overlay: the session, where loading stopped and which
/// keys move the viewport.
fn history_status(view: &HistoryOverlayView<'_>, at_top: bool) -> String {
    let session = match view.session_id {
        Some(id) => format!("{id} · "),
        None => String::new(),
    };
    let state = if view.loading {
        "loading…".to_string()
    } else if let Some(error) = view.error {
        format!("error: {error}")
    } else if view.has_more && at_top {
        "PageUp loads earlier messages".to_string()
    } else if view.has_more {
        "earlier messages available".to_string()
    } else {
        "start of history".to_string()
    };
    if view.scroll > 0 {
        format!(
            "History · {session}{state} · PageUp/PageDown scroll · End for latest · Ctrl+T close"
        )
    } else {
        format!("History · {session}{state} · PageUp/PageDown scroll · Ctrl+T close")
    }
}

/// Hit rectangle for the overlay badge. Returns `None` when the badge does
/// not belong on screen.
pub fn overlay_badge_rect(content: Rect, scroll: usize) -> Option<Rect> {
    use unicode_width::UnicodeWidthStr;
    if scroll == 0 || content.width == 0 || content.height == 0 {
        return None;
    }
    let full = format!("↓ {scroll} more · End for latest");
    let short = format!("↓ {scroll} more");
    let text = pick_overlay_badge_text(&full, &short, content.width)?;
    let text_width = text.width() as u16;
    if text_width >= content.width {
        return None;
    }
    let x = content
        .x
        .saturating_add(content.width.saturating_sub(text_width).saturating_sub(1));
    let y = content.y.saturating_add(content.height.saturating_sub(1));
    Some(Rect::new(x, y, text_width, 1))
}

/// Floating jump-to-latest badge over the last overlay content row.
/// Returns the hit rectangle when painted.
fn paint_overlay_jump_badge(
    frame: &mut Frame,
    inner: Rect,
    scroll: usize,
    theme: &Theme,
) -> Option<Rect> {
    let rect = overlay_badge_rect(inner, scroll)?;
    let full = format!("↓ {scroll} more · End for latest");
    let short = format!("↓ {scroll} more");
    let text = pick_overlay_badge_text(&full, &short, inner.width)?;
    let style = theme
        .style_for_role(ColorRole::Accent)
        .add_modifier(Modifier::BOLD);
    frame.buffer_mut().set_string(rect.x, rect.y, text, style);
    Some(rect)
}

/// Choose the full or compact overlay badge text for the available width.
fn pick_overlay_badge_text<'a>(full: &'a str, short: &'a str, width: u16) -> Option<&'a str> {
    use unicode_width::UnicodeWidthStr;
    if (full.width() as u16) < width {
        Some(full)
    } else if (short.width() as u16) < width {
        Some(short)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_badge_rect_anchors_bottom_right() {
        let content = Rect::new(0, 0, 40, 12);
        let rect = overlay_badge_rect(content, 5).expect("fits");
        assert_eq!(rect.height, 1);
        assert_eq!(rect.y, 11);
        assert!(rect.x + rect.width < content.x + content.width);
    }

    #[test]
    fn overlay_badge_rect_hides_at_tail_or_narrow() {
        let content = Rect::new(0, 0, 40, 12);
        assert!(overlay_badge_rect(content, 0).is_none());
        let narrow = Rect::new(0, 0, 3, 12);
        assert!(overlay_badge_rect(narrow, 5).is_none());
        let empty = Rect::new(0, 0, 0, 0);
        assert!(overlay_badge_rect(empty, 5).is_none());
    }

    fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn dashboard_snapshot_80x24_and_narrow() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let theme = Theme::dark_default();
        let data = ScreenData::Dashboard(tui_core::screen_data::DashboardData {
            workflow_count: 3,
            execution_count: 42,
            running_count: 1,
            checkpoint_count: 7,
            store_bytes: 2048,
            store_objects: 9,
            recent: vec!["alpha".to_string()],
        });
        for (w, h) in [(80u16, 24u16), (40, 12)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).expect("terminal");
            terminal
                .draw(|frame| {
                    let _ = draw_dashboard(frame, frame.area(), &data, 0, &theme);
                })
                .expect("draw");
            let buf = terminal.backend().buffer();
            let text = buffer_text(buf);
            assert!(text.contains("Workflows"), "dashboard at {w}x{h}:\n{text}");
            assert!(text.contains("42"), "execution count at {w}x{h}:\n{text}");
        }
    }

    #[test]
    fn executions_snapshot_80x24_and_narrow() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let theme = Theme::dark_default();
        let rows = vec![tui_core::screen_data::ExecRow {
            id: "exec-123456789".to_string(),
            status: "Running".to_string(),
            iteration: 4,
            tool_calls: 9,
            started: "2026-12-23 10:00".to_string(),
        }];
        let data = ScreenData::Executions(rows);
        for (w, h) in [(80u16, 24u16), (40, 12)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).expect("terminal");
            let ctx = ScreenContext {
                exec_view: ExecView::Overview,
                workflow_view: WorkflowView::Summary,
                catalog_tab: None,
                detail_lines: &[],
                detail_scroll: 0,
                has_more: false,
                filter: "",
            };
            let mut published = None;
            terminal
                .draw(|frame| {
                    published = draw_executions(frame, frame.area(), &data, 0, &theme, &ctx);
                })
                .expect("draw");
            let detail = published.expect("executions publishes its detail rect");
            assert!(
                detail.y > 0 && detail.height > 0 && detail.y + detail.height <= h,
                "detail rect inside the {w}x{h} frame: {detail:?}"
            );
            let buf = terminal.backend().buffer();
            let text = buffer_text(buf);
            assert!(text.contains("Running"), "executions at {w}x{h}:\n{text}");
        }
    }

    #[test]
    fn palette_hit_maps_rows_through_scroll_offset() {
        let layout = PaletteHitLayout {
            list_area: Rect::new(5, 5, 20, 3),
            offset: 2,
            targets: vec![Some(0), Some(1), None, Some(2), Some(3)],
        };
        assert_eq!(layout.item_at(6, 5), None);
        assert_eq!(layout.item_at(6, 6), Some(2));
        assert_eq!(layout.item_at(6, 7), Some(3));
        assert_eq!(layout.item_at(4, 5), None);
        assert_eq!(layout.item_at(25, 5), None);
        assert_eq!(layout.item_at(6, 4), None);
        assert_eq!(layout.item_at(6, 8), None);
    }

    #[test]
    fn palette_list_area_reserves_borders() {
        let chunk = Rect::new(0, 0, 20, 6);
        assert_eq!(palette_list_area(chunk), Rect::new(1, 1, 18, 4));
        let tiny = Rect::new(0, 0, 2, 6);
        assert_eq!(palette_list_area(tiny).width, 0);
    }
}
