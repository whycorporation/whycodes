//! Discover project instruction files already written for other coding agents.
//!
//! WhyCodes' native file is `AGENTS.md`. Sibling conventions (Claude, Gemini,
//! Copilot, Cursor, Cline, Windsurf) are loaded from the same project so a
//! checkout does not need a migration step.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Soft cap so a monorepo of instruction files cannot blow the system prompt.
const MAX_CONTEXT_BYTES: usize = 80_000;
/// Hard cap on how many files we concatenate.
const MAX_CONTEXT_FILES: usize = 24;

/// Append discovered project instruction files to `system_prompt`.
///
/// Returns `system_prompt` unchanged when nothing is found. Does not attach
/// runtime context — callers should pass the result through
/// [`crate::agent::Agent::with_runtime_context`].
pub fn append_project_instructions(system_prompt: &str, project_path: &Path) -> String {
    let files = discover(project_path);
    if files.is_empty() {
        return system_prompt.to_string();
    }
    let mut out = String::from(system_prompt);
    out.push_str("\n\n");
    out.push_str(&render(&files));
    out
}

/// One instruction file, labelled for the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextFile {
    pub label: String,
    pub content: String,
}

pub fn discover(project_path: &Path) -> Vec<ContextFile> {
    let mut out = Vec::new();
    let mut seen_content = BTreeSet::new();
    let mut seen_paths = BTreeSet::new();
    let mut bytes = 0usize;

    for dir in scan_dirs(project_path) {
        for path in candidates_in(&dir) {
            if !seen_paths.insert(path.clone()) {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let trimmed = rule_text(&path, raw.trim());
            if trimmed.is_empty() {
                continue;
            }
            if !seen_content.insert(trimmed.to_string()) {
                continue;
            }
            let add = trimmed.len();
            if bytes + add > MAX_CONTEXT_BYTES && !out.is_empty() {
                break;
            }
            let label = label_for(&path, project_path);
            bytes = bytes.saturating_add(add);
            out.push(ContextFile {
                label,
                content: trimmed.to_string(),
            });
            if out.len() >= MAX_CONTEXT_FILES {
                return out;
            }
        }
        if out.len() >= MAX_CONTEXT_FILES || bytes >= MAX_CONTEXT_BYTES {
            break;
        }
    }
    out
}

/// Byte cap for the nested instructions attached to one tool result.
const MAX_NESTED_BYTES: usize = 20_000;

/// Instruction files of the directories between `project_path` and `file`.
///
/// The system prompt only carries the project root's instructions (and its
/// ancestors up to the git root). A monorepo package often has its own
/// `AGENTS.md` the agent would never see. For a file below the project
/// root, this returns the instruction files of each directory from the
/// first level down to the file's own directory, skipping directories in
/// `seen` and recording the ones it visits. Outside the project: nothing.
pub fn nested_for(
    project_path: &Path,
    file: &Path,
    seen: &mut BTreeSet<PathBuf>,
) -> Vec<ContextFile> {
    let mut out = Vec::new();
    let mut bytes = 0usize;
    // `AGENTS.md` and `agents.md` are one file on case-insensitive disks.
    let mut contents = BTreeSet::new();
    for dir in nested_dirs(project_path, file) {
        if !seen.insert(dir.clone()) {
            continue;
        }
        for path in candidates_in(&dir) {
            let content = read_trimmed(&path);
            let fits = bytes + content.len() <= MAX_NESTED_BYTES;
            if !content.is_empty() && fits && contents.insert(content.clone()) {
                bytes += content.len();
                out.push(ContextFile {
                    label: label_for(&path, project_path),
                    content,
                });
            }
        }
    }
    out
}

/// Directories strictly below `project_path` that contain `file`, top down.
fn nested_dirs(project_path: &Path, file: &Path) -> Vec<PathBuf> {
    let rel = match file.parent().map(|dir| dir.strip_prefix(project_path)) {
        Some(Ok(rel)) => rel.to_path_buf(),
        _ => return Vec::new(),
    };
    let mut dirs = Vec::new();
    let mut cur = project_path.to_path_buf();
    for part in rel.components() {
        cur.push(part);
        dirs.push(cur.clone());
    }
    dirs
}

fn read_trimmed(path: &Path) -> String {
    std::fs::read_to_string(path)
        .map(|raw| rule_text(path, raw.trim()))
        .unwrap_or_default()
}

/// What a file in a rules directory adds to the prompt.
///
/// Rule files may open with a `---` header. A rule that always applies is
/// its body without the header. A rule scoped to some files (`alwaysApply:
/// false`, or `globs` / `applyTo` that do not match everything) is not
/// loaded: one line says what it covers, and the model reads the file when
/// it works on a match. Loading every scoped rule into every session spent
/// its tokens whether or not the session touched those files.
/// Files outside a rules directory are returned as they are.
fn rule_text(path: &Path, text: &str) -> String {
    let Some((header, body)) = in_rules_dir(path).then(|| split_header(text)).flatten() else {
        return text.to_string();
    };
    let scope = header_value(header, "globs").or_else(|| header_value(header, "applyTo"));
    let scoped = scope.is_some_and(|globs| !matches!(globs, "**" | "**/*" | "*"));
    let on_demand = match header_value(header, "alwaysApply") {
        Some(always) => always.eq_ignore_ascii_case("false"),
        None => scoped,
    };
    if !on_demand {
        return body.to_string();
    }
    let mut note = String::from("Not loaded: this rule applies to some files only.");
    if let Some(globs) = scope {
        note.push_str(&format!(" Files: {globs}."));
    }
    if let Some(about) = header_value(header, "description") {
        note.push_str(&format!(" About: {about}."));
    }
    note.push_str(" Read this file before working on what it covers.");
    note
}

/// Whether `path` sits directly in one of the rule directories of
/// [`whycodes_core::project_rule_dirs`].
fn in_rules_dir(path: &Path) -> bool {
    let dir = path.parent().and_then(Path::file_name);
    let dir = dir.and_then(|name| name.to_str()).unwrap_or_default();
    matches!(dir, "rules" | "instructions" | ".clinerules")
}

/// `(header, body)` of a text that opens with a `---` block.
fn split_header(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---")?;
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))?;
    let end = rest.find("\n---")?;
    Some((&rest[..end], rest[end + 4..].trim()))
}

/// The value of `key` in a header, without quotes; `None` when absent or empty.
fn header_value<'a>(header: &'a str, key: &str) -> Option<&'a str> {
    let line = header.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then_some(value)
    })?;
    let value = line.trim().trim_matches(['"', '\'']).trim();
    (!value.is_empty()).then_some(value)
}

/// Nested instructions as a block appended to the tool result that found them.
pub fn render_nested(files: &[ContextFile]) -> String {
    let mut out = String::from("\n\n<nested-instructions>");
    for file in files {
        out.push_str("\n# Instructions for this directory (");
        out.push_str(&file.label);
        out.push_str(")\n\n");
        out.push_str(&file.content);
        out.push('\n');
    }
    out.push_str("</nested-instructions>");
    out
}

fn render(files: &[ContextFile]) -> String {
    let mut out = String::new();
    for (i, file) in files.iter().enumerate() {
        if i == 0 {
            out.push_str("# Project Instructions (");
            out.push_str(&file.label);
            out.push_str(")\n\n");
        } else {
            out.push_str("\n# Additional instructions (");
            out.push_str(&file.label);
            out.push_str(")\n\n");
        }
        out.push_str(&file.content);
        out.push('\n');
    }
    out
}

fn scan_dirs(project_path: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![project_path.to_path_buf()];
    let Some(root) = git_root(project_path) else {
        return dirs;
    };
    let mut cur = project_path.to_path_buf();
    while cur != root {
        // `git_root` only returns an ancestor; jumping to `root` ends the walk
        // if a parent is ever missing (filesystem root).
        cur = parent_or(&root, cur.parent());
        dirs.push(cur.clone());
    }
    dirs
}

fn parent_or(root: &Path, parent: Option<&Path>) -> PathBuf {
    parent
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.to_path_buf())
}

fn git_root(start: &Path) -> Option<PathBuf> {
    let mut cur = start;
    loop {
        if cur.join(".git").exists() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
}

fn candidates_in(dir: &Path) -> Vec<PathBuf> {
    let mut paths = vec![
        dir.join("AGENTS.md"),
        dir.join("agents.md"),
        dir.join("CLAUDE.md"),
        dir.join("GEMINI.md"),
        dir.join("RULES.md"),
        dir.join(".cursorrules"),
        dir.join(".windsurfrules"),
        dir.join(".clinerules"),
        whycodes_core::project_dir(dir).join("AGENTS.md"),
        whycodes_core::project_dir(dir).join("RULES.md"),
        dir.join(".claude").join("CLAUDE.md"),
        dir.join(".gemini").join("GEMINI.md"),
        dir.join(".github").join("copilot-instructions.md"),
    ];
    for (rules_dir, ext) in whycodes_core::project_rule_dirs(dir) {
        push_glob_files(rules_dir, ext, &mut paths);
    }
    paths
}

fn push_glob_files(dir: PathBuf, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut extra: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        })
        .collect();
    extra.sort();
    out.extend(extra);
}

fn label_for(path: &Path, project_path: &Path) -> String {
    path.strip_prefix(project_path)
        .map(|rel| rel.display().to_string())
        .unwrap_or_else(|_| file_name_or_display(path))
        .replace('\\', "/")
}

fn file_name_or_display(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
#[path = "context_files_tests.rs"]
mod tests;
