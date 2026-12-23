//! Sidebar overflow showcase: renders the production `SidebarContent`
//! with a full synthetic snapshot at the production sidebar width (30
//! columns) in two viewport heights, and reports which sections survive.
//!
//! Production context: the shell draws every section row into one
//! bordered `Paragraph` (`context_sidebar.rs` `SidebarContent::render`),
//! fetched file history is capped server-side (`limit=100`) but git rows
//! and todos are unbounded, so at a 24-row terminal the tail sections
//! (section order: Files, Todos, Context, MCP, Git) are silently clipped
//! with no scroll offset and no "+N more" affordance.
//!
//! Synthetic data only, rendered offscreen with `TestBackend`; the
//! report prints the visible buffer text so the clipping is reviewable
//! in plain stdout.
//!
//! Run with:
//! ```sh
//! cargo run -p wf-cli-demo --example tui_sidebar_overflow_showcase
//! ```
//!
//! Verdict rule: a section whose header title is absent from the dump at
//! terminal height 24 (but present at 40) is confirmed silently clipped.

use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::Terminal;

use wf_tui::context_sidebar::{
    ContextSnapshot, FileLine, GitSection, McpLine, SidebarContent, SidebarSnapshot, TodoLine,
    TodoState,
};
use wf_tui::plugin::{SlotContent, SlotContext};
use wf_tui::reducer::UsageMeta;
use wf_tui::theme::Theme;

const SIDEBAR_WIDTH: u16 = 30;

/// Full synthetic snapshot: at every production cap and beyond.
fn full_snapshot() -> SidebarSnapshot {
    SidebarSnapshot {
        context: ContextSnapshot {
            usage: Some(UsageMeta {
                prompt_tokens: 12_000,
                completion_tokens: 3_500,
                cost: Some(0.42),
                reasoning_tokens: None,
                cache_read_tokens: Some(4_000),
                cache_write_tokens: None,
                total_tokens: None,
            }),
            context_window: Some(200_000),
            iteration: 7,
            message_count: 42,
            execution_id: Some("exec-synthetic-0001".to_string()),
            model: Some("demo-model".to_string()),
        },
        todos: (0..12)
            .map(|i| TodoLine {
                content: format!("todo item {i} with a reasonably long description"),
                state: if i % 3 == 0 {
                    TodoState::Completed
                } else if i % 3 == 1 {
                    TodoState::InProgress
                } else {
                    TodoState::Pending
                },
            })
            .collect(),
        files: (0..100)
            .map(|i| FileLine {
                path: format!("crates/module-{i:02}/src/file_{i}.rs"),
                status: String::new(),
            })
            .collect(),
        git: GitSection {
            branch: Some("main".to_string()),
            files: (0..40)
                .map(|i| FileLine {
                    path: format!("working-tree/path-{i:02}.rs"),
                    status: "M".to_string(),
                })
                .collect(),
        },
        mcp: (0..6)
            .map(|i| McpLine {
                name: format!("mcp-server-{i}"),
                status: format!(
                    "{} · {} tools",
                    if i % 2 == 0 { "enabled" } else { "disabled" },
                    3 + i
                ),
            })
            .collect(),
    }
}

/// Plain-text dump of a rendered buffer, one string per row.
fn dump_buffer(buf: &Buffer, width: u16, height: u16) -> Vec<String> {
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

fn render_at(snapshot: &SidebarSnapshot, width: u16, height: u16) -> Vec<String> {
    let theme = Theme::dark_default();
    let content = SidebarContent;
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| {
            let area = Rect::new(0, 0, width, height);
            let ctx = SlotContext::new(&theme, width, height, snapshot);
            content.render(frame, area, &ctx);
        })
        .expect("draw sidebar");
    dump_buffer(terminal.backend().buffer(), width, height)
}

fn report(snapshot: &SidebarSnapshot, height: u16) {
    let content = SidebarContent;
    let desired = content.desired_height(SIDEBAR_WIDTH, snapshot);
    let lines = render_at(snapshot, SIDEBAR_WIDTH, height);
    let joined = lines.join("\n");
    println!("--- viewport {SIDEBAR_WIDTH}x{height} (desired_height={desired})");
    for line in &lines {
        println!("  |{line}");
    }
    for (title, _) in snapshot.sections() {
        let visible = joined.contains(title);
        println!(
            "  section {title:<8} {}",
            if visible {
                "visible"
            } else {
                "MISSING (clipped)"
            }
        );
    }
    let has_more_hint = joined.contains("more") || joined.contains("+");
    println!(
        "  omission hint present: {}",
        if has_more_hint {
            "yes (check whether it is a real hint or data)"
        } else {
            "no"
        }
    );
}

fn main() {
    let snapshot = full_snapshot();
    println!(
        "sidebar overflow showcase: body_rows={} desired_height={}, production width={SIDEBAR_WIDTH}",
        snapshot.body_rows(),
        SidebarContent.desired_height(SIDEBAR_WIDTH, &snapshot),
    );
    for (title, rows) in snapshot.sections() {
        println!("  section {title}: {} rows", rows.len());
    }
    report(&snapshot, 24);
    report(&snapshot, 40);
}
