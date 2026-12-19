use std::collections::HashMap;
use std::path::PathBuf;

use wf_types::TodoItem;

/// Volatile per-run input rendered as the tail user message. Stays out of
/// the system header so the cacheable prefix keeps its byte stability.
#[derive(Debug, Clone, Default)]
pub struct UserInput {
    pub current_time: Option<String>,
    pub todos: Vec<TodoItem>,
    pub pinned: Vec<PathBuf>,
    pub tree: Option<String>,
    pub custom_data: Option<HashMap<String, String>>,
}

/// Current time text for the tail user block. Minute precision keeps the
/// tail fresher than a cached date while churning less than per-second time.
pub fn current_time_text() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M %z").to_string()
}

/// Render the tail user block. Plain sections without angle-bracket wrappers
/// keep this visually distinct from the system header format.
pub fn build_user_context(input: &UserInput) -> String {
    let mut sections: Vec<String> = Vec::new();

    if let Some(ref current_time) = input.current_time {
        if !current_time.trim().is_empty() {
            sections.push(format!("Current time: {}", current_time.trim()));
        }
    }

    if !input.todos.is_empty() {
        let mut todo_lines: Vec<String> = Vec::new();
        todo_lines.push("TODO list:".into());
        for item in &input.todos {
            let status = match item.status {
                wf_types::TodoStatus::Pending => "[ ]",
                wf_types::TodoStatus::InProgress => "[~]",
                wf_types::TodoStatus::Completed => "[x]",
                wf_types::TodoStatus::Cancelled => "[-]",
            };
            todo_lines.push(format!("  {} {}", status, item.content));
        }
        sections.push(todo_lines.join("\n"));
    }

    if !input.pinned.is_empty() {
        let mut pinned_lines: Vec<String> = Vec::new();
        pinned_lines.push("Pinned files:".into());
        for path in &input.pinned {
            pinned_lines.push(format!("  - {}", path.display()));
        }
        sections.push(pinned_lines.join("\n"));
    }

    if let Some(ref tree) = input.tree {
        sections.push(format!("Workspace structure:\n{}", tree));
    }

    if let Some(ref custom) = input.custom_data {
        let mut entries: Vec<(&String, &String)> = custom.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        for (key, value) in entries {
            sections.push(format!("{}: {}", key, value));
        }
    }

    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_user_context_empty() {
        let input = UserInput::default();
        let ctx = build_user_context(&input);
        assert_eq!(ctx, "");
    }

    #[test]
    fn test_user_context_with_time() {
        let input = UserInput {
            current_time: Some("2026-01-01 10:00 +0000".into()),
            ..Default::default()
        };
        let ctx = build_user_context(&input);
        assert!(ctx.contains("Current time:"));
        assert!(!ctx.contains("current_time"));
    }

    #[test]
    fn test_user_context_with_todos() {
        let input = UserInput {
            todos: vec![
                TodoItem {
                    id: "1".into(),
                    content: "Task one".into(),
                    status: wf_types::TodoStatus::Pending,
                    priority: None,
                    created_at: None,
                    updated_at: None,
                    metadata: None,
                },
                TodoItem {
                    id: "2".into(),
                    content: "Task two".into(),
                    status: wf_types::TodoStatus::Completed,
                    priority: None,
                    created_at: None,
                    updated_at: None,
                    metadata: None,
                },
            ],
            ..Default::default()
        };
        let ctx = build_user_context(&input);
        assert!(ctx.contains("TODO list:"));
        assert!(ctx.contains("[ ] Task one"));
        assert!(ctx.contains("[x] Task two"));
    }

    #[test]
    fn test_user_context_with_pinned() {
        let input = UserInput {
            pinned: vec![PathBuf::from("/home/user/project/src/main.rs")],
            ..Default::default()
        };
        let ctx = build_user_context(&input);
        assert!(ctx.contains("Pinned files:"));
        assert!(ctx.contains("main.rs"));
    }

    #[test]
    fn test_user_context_with_tree() {
        let input = UserInput {
            tree: Some("src/\n  main.rs\n  lib.rs".into()),
            ..Default::default()
        };
        let ctx = build_user_context(&input);
        assert!(ctx.contains("Workspace structure:"));
        assert!(ctx.contains("main.rs"));
    }

    #[test]
    fn test_user_context_with_custom_data() {
        let input = UserInput {
            custom_data: Some(HashMap::from([("project".into(), "wf-agent".into())])),
            ..Default::default()
        };
        let ctx = build_user_context(&input);
        assert!(ctx.contains("project: wf-agent"));
    }
}
