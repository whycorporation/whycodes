//! Which projects may start programs from their own config.
//!
//! `<project>/.whycodes/config.toml` comes with a cloned repository. Its
//! `[mcp_servers]` and `[lsp.servers]` tables name programs to run and
//! endpoints to connect to, so they are left out of the layered config until
//! the user trusts the project (`whycodes trust`). The trust is recorded with
//! the exact definitions: a change to them asks again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::Config;

/// Set to `1` to trust every project config (CI, containers).
pub const TRUST_ENV: &str = "WHYCODES_TRUST_PROJECT";

const STORE_FILE: &str = "trusted-projects.json";

/// Project path → the program definitions the user trusted there.
type Store = BTreeMap<String, Vec<String>>;

/// The programs a project config defines, one `table.name: definition` line
/// each, sorted. Empty when it defines none.
pub fn project_programs(project: &Config) -> Vec<String> {
    let mcp = project
        .mcp_servers
        .iter()
        .map(|(name, server)| program_line("mcp_servers", name, server));
    let lsp = project
        .lsp
        .servers
        .iter()
        .map(|(name, server)| program_line("lsp.servers", name, server));
    let mut lines: Vec<String> = mcp.chain(lsp).collect();
    lines.sort();
    lines
}

fn program_line(table: &str, name: &str, server: &impl serde::Serialize) -> String {
    let definition = serde_json::to_value(server).unwrap_or_default();
    format!("{table}.{name}: {}", canonical(&definition))
}

/// JSON with object keys sorted, so a definition always reads the same.
pub(crate) fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let fields: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}: {}", Value::from(k.as_str()), canonical(&map[k])))
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(", "))
        }
        other => other.to_string(),
    }
}

/// The programs of `project_dir`'s config that are not trusted yet. Empty
/// when it defines none, or the user trusted exactly these.
pub fn untrusted_programs(project_dir: &Path) -> Vec<String> {
    match Config::load_project_layer(project_dir) {
        Some(project) => untrusted_in(&project, project_dir),
        None => Vec::new(),
    }
}

fn untrusted_in(project: &Config, project_dir: &Path) -> Vec<String> {
    let programs = project_programs(project);
    if programs.is_empty() || env_trusts() {
        return Vec::new();
    }
    if read_store().get(&store_key(project_dir)) == Some(&programs) {
        return Vec::new();
    }
    programs
}

/// Take the program tables off a project layer the user has not trusted.
pub(crate) fn drop_untrusted_programs(project: &mut Config, project_dir: &Path) {
    let untrusted = untrusted_in(project, project_dir);
    if untrusted.is_empty() {
        return;
    }
    project.mcp_servers.clear();
    project.lsp.servers.clear();
    // Built outside the macro: its arguments only run with a subscriber.
    let msg = format!(
        "Not starting {} program(s) defined by the project config at {}: run `whycodes trust` there to review and allow them.",
        untrusted.len(),
        project_dir.display()
    );
    tracing::warn!("{msg}");
}

/// Record the project's current program definitions as trusted and return
/// them. Empty (and nothing recorded) when the project defines none.
pub fn trust_project(project_dir: &Path) -> std::io::Result<Vec<String>> {
    let programs = Config::load_project_layer(project_dir)
        .map(|project| project_programs(&project))
        .unwrap_or_default();
    if programs.is_empty() {
        return Ok(programs);
    }
    let mut store = read_store();
    store.insert(store_key(project_dir), programs.clone());
    write_store(&store)?;
    Ok(programs)
}

/// Forget the trust given to `project_dir`. `false` when there was none.
pub fn revoke_project(project_dir: &Path) -> std::io::Result<bool> {
    let mut store = read_store();
    if store.remove(&store_key(project_dir)).is_none() {
        return Ok(false);
    }
    write_store(&store)?;
    Ok(true)
}

fn env_trusts() -> bool {
    std::env::var(TRUST_ENV).is_ok_and(|v| v == "1")
}

fn store_path() -> PathBuf {
    whycodes_core::paths::data_dir().join(STORE_FILE)
}

/// The project as the store names it: its real path when it resolves.
fn store_key(project_dir: &Path) -> String {
    let real = std::fs::canonicalize(project_dir);
    let path = real.as_deref().unwrap_or(project_dir);
    path.to_string_lossy().into_owned()
}

/// A missing or unreadable store trusts nothing.
fn read_store() -> Store {
    let text = std::fs::read_to_string(store_path()).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn write_store(store: &Store) -> std::io::Result<()> {
    let path = store_path();
    std::fs::create_dir_all(whycodes_core::paths::data_dir())?;
    std::fs::write(path, serde_json::to_string_pretty(store)?)
}
