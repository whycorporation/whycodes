//! Permission-prompt formatting and parallel-tool policy.
//!
//! Split out of `agent.rs` so the turn loop is not also a formatting crate.

use whycodes_core::types::ToolCall;

pub(crate) const SHELL_TOOLS: &[&str] = &["bash", "shell"];

/// Soft cap for permission prompt detail (TUI wraps; avoid megabyte dumps).
pub(crate) const PERMISSION_DETAIL_MAX: usize = 4_000;

/// Permission-dialog detail: the pending diff for `edit` / `write` when it
/// can be computed, else the formatted arguments.
pub(crate) fn permission_detail_for(tc: &ToolCall, working_dir: &str) -> String {
    let preview = match tc.name.as_str() {
        "edit" => whycodes_tools::file::edit::preview_edit(&tc.arguments, working_dir),
        "write" => whycodes_tools::file::write::preview_write(&tc.arguments, working_dir),
        _ => None,
    };
    match preview {
        Some(diff) => truncate_permission_detail(&diff),
        None => format_permission_detail(&tc.arguments),
    }
}

/// Human-readable tool arguments for the permission dialog (not compact JSON).
pub(crate) fn format_permission_detail(args: &serde_json::Value) -> String {
    let text = match args {
        serde_json::Value::Object(map) if map.is_empty() => "(no arguments)".to_string(),
        serde_json::Value::Object(map) => {
            // Single `command` field → show the shell string alone (most common).
            if map.len() == 1
                && let Some(cmd) = map.get("command").and_then(|v| v.as_str())
            {
                return truncate_permission_detail(cmd);
            }
            let mut lines = Vec::with_capacity(map.len());
            for (key, value) in map {
                match value {
                    serde_json::Value::String(s) => {
                        if s.contains('\n') || s.chars().count() > 72 {
                            lines.push(format!("{key}:"));
                            for line in s.lines() {
                                lines.push(format!("  {line}"));
                            }
                        } else {
                            lines.push(format!("{key}: {s}"));
                        }
                    }
                    serde_json::Value::Null => lines.push(format!("{key}: null")),
                    serde_json::Value::Bool(b) => lines.push(format!("{key}: {b}")),
                    serde_json::Value::Number(n) => lines.push(format!("{key}: {n}")),
                    other => {
                        let pretty = pretty_or_display(other);
                        if pretty.contains('\n') {
                            lines.push(format!("{key}:"));
                            for line in pretty.lines() {
                                lines.push(format!("  {line}"));
                            }
                        } else {
                            lines.push(format!("{key}: {pretty}"));
                        }
                    }
                }
            }
            lines.join("\n")
        }
        other => pretty_or_display(other),
    };
    truncate_permission_detail(&text)
}

fn pretty_or_display(value: &serde_json::Value) -> String {
    pretty_json_or(serde_json::to_string_pretty(value), value)
}

fn pretty_json_or(result: Result<String, serde_json::Error>, value: &serde_json::Value) -> String {
    result.unwrap_or_else(|_json| value.to_string())
}

pub(crate) fn format_shell_risk_detail(command: &str, reason: &str) -> String {
    let body = format!("Command:\n{command}\n\nRisk: {reason}");
    truncate_permission_detail(&body)
}

pub(crate) fn truncate_permission_detail(s: &str) -> String {
    if s.chars().count() <= PERMISSION_DETAIL_MAX {
        return s.to_string();
    }
    let kept: String = s.chars().take(PERMISSION_DETAIL_MAX).collect();
    format!("{kept}…")
}

/// Worktree names: short, no path separators / traversal.
pub(crate) fn is_safe_worktree_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    name.chars().all(worktree_name_char)
}

fn worktree_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// True when a file tool's `path` names something outside `working_dir`.
///
/// The path is resolved the way the tool will resolve it: joined to the
/// working directory, `.` and `..` folded, and symbolic links followed
/// through the nearest directory that exists (the file itself may not exist
/// yet). Looking only at the first component let `sub/../../x`, `./../x`
/// and, on Windows, a rooted path without a drive (`\Windows\win.ini`)
/// count as inside. `~` is the home directory to whoever reads the path.
pub(crate) fn path_outside_workspace(path: &str, working_dir: &str) -> bool {
    if path.starts_with('~') {
        return true;
    }
    let root = std::path::Path::new(working_dir);
    let target = real_path(&folded(&root.join(path)));
    !target.starts_with(real_path(root))
}

/// `path` with `.` dropped and each `..` taking the component before it.
fn folded(path: &std::path::Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => drop(out.pop()),
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// `path` with symbolic links resolved through its nearest existing
/// ancestor; the part that does not exist yet is kept as written. A path
/// with no ancestor that resolves comes back unchanged.
fn real_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(current) {
            return missing.iter().rev().fold(real, |dir, name| dir.join(name));
        }
        let (Some(parent), Some(name)) = (current.parent(), current.file_name()) else {
            return path.to_path_buf();
        };
        missing.push(name);
        current = parent;
    }
}

pub(crate) fn file_tool_path(tc: &ToolCall) -> Option<String> {
    let key = match tc.name.as_str() {
        "read" | "write" | "edit" | "glob" | "list" | "repomap" => "path",
        "apply_patch" => "path", // may also use multi-file; path optional
        "grep" | "ast_grep" | "ast_edit" => "path",
        _ => return None,
    };
    #[allow(clippy::question_mark)]
    let path = match tc.arguments.get(key).and_then(|v| v.as_str()) {
        Some(path) => path.trim().replace('\\', "/"),
        None => return None,
    };
    if path.is_empty() { None } else { Some(path) }
}

/// Every path a file tool call touches, normalised like [`file_tool_path`].
/// `apply_patch` writes each `+++` / `diff --git` header target, which wins
/// over its `path` (or stands in when `path` is absent).
pub(crate) fn file_tool_paths(tc: &ToolCall) -> Vec<String> {
    if tc.name == "apply_patch" {
        return whycodes_tools::apply_patch::patch_targets(&tc.arguments)
            .into_iter()
            .map(|p| p.replace('\\', "/"))
            .collect();
    }
    file_tool_path(tc).into_iter().collect()
}

/// Tools that must never fan out in parallel (side effects, races, or UI ask).
pub(crate) const SERIAL_TOOLS: &[&str] = &[
    "bash",
    "shell",
    "write",
    "edit",
    "apply_patch",
    "ast_edit",
    "git_commit",
    "todowrite",
    "todo",
    "task",
    "swarm",
    "bg",
    "schedule",
    "wait",
    "tool_search",
    "worktree",
    "plan",
    "browser",
    "question",
    "code_mode",
    "skill",
    "external_directory",
    "memory",
];

/// Whether this tool can safely run beside other tools in the same step.
///
/// Fan out independent reads; keep mutators and permission-gated tools serial.
pub(crate) fn is_parallel_safe_tool(
    name: &str,
    _permission: &whycodes_core::types::PermissionSet,
) -> bool {
    // Mutators/shell stay serial. Permission Ask is fine in parallel now that
    // the TUI queues permission dialogs (VecDeque), not a single slot.
    !SERIAL_TOOLS.contains(&name)
}

#[cfg(test)]
#[path = "tool_policy_tests.rs"]
mod tests;
