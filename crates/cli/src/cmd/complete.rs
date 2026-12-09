//! Value completions for `--provider`, `--model`, `auth login`, session ids.
//!
//! Invoked from clap `possible_values` while generating scripts (`whycodes
//! completions`) and from shells that query clap. Must not create `$WHYCODES_HOME`,
//! rewrite `config.toml`, or start Tokio.

use clap::builder::{PossibleValue, TypedValueParser};
use std::ffi::OsStr;
use std::path::PathBuf;

const BUILTIN_PROVIDERS: &[&str] = &[
    "anthropic",
    "openai",
    "ollama",
    "google",
    "google-antigravity",
    "github-copilot",
    "groq",
    "deepseek",
    "xai",
    "openrouter",
];

#[derive(Clone, Debug, Default)]
pub(crate) struct ProviderValueParser;

#[derive(Clone, Debug, Default)]
pub(crate) struct ModelValueParser;

#[derive(Clone, Debug, Default)]
pub(crate) struct AuthProviderValueParser;

#[derive(Clone, Debug, Default)]
pub(crate) struct SessionIdValueParser;

thread_local! {
    /// Value lists already read while one completion script is generated;
    /// `None` outside [`with_value_cache`].
    static SCRIPT_VALUES: std::cell::RefCell<Option<std::collections::HashMap<&'static str, Vec<String>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `generate` with the value lists read at most once each. A script
/// generator asks every subcommand for the values of the global flags, and
/// each answer read config.toml or opened the session database again
/// (several hundred times for one bash script).
pub(crate) fn with_value_cache<T>(generate: impl FnOnce() -> T) -> T {
    SCRIPT_VALUES.with(|cache| *cache.borrow_mut() = Some(Default::default()));
    let out = generate();
    SCRIPT_VALUES.with(|cache| *cache.borrow_mut() = None);
    out
}

/// `read()`, or the list already read for `key` inside [`with_value_cache`].
fn once_per_script(key: &'static str, read: fn() -> Vec<String>) -> Vec<String> {
    let cached =
        SCRIPT_VALUES.with(|cache| cache.borrow().as_ref().and_then(|m| m.get(key).cloned()));
    if let Some(values) = cached {
        return values;
    }
    let values = read();
    SCRIPT_VALUES.with(|cache| {
        if let Some(map) = cache.borrow_mut().as_mut() {
            map.insert(key, values.clone());
        }
    });
    values
}

fn possible_values_from(ids: Vec<String>) -> Box<dyn Iterator<Item = PossibleValue> + 'static> {
    Box::new(ids.into_iter().map(PossibleValue::new))
}

impl TypedValueParser for ProviderValueParser {
    type Value = String;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &OsStr,
    ) -> Result<String, clap::Error> {
        clap::builder::StringValueParser::new().parse_ref(cmd, arg, value)
    }

    fn possible_values(&self) -> Option<Box<dyn Iterator<Item = PossibleValue> + '_>> {
        Some(possible_values_from(once_per_script(
            "provider_ids",
            provider_ids,
        )))
    }
}

impl TypedValueParser for ModelValueParser {
    type Value = String;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &OsStr,
    ) -> Result<String, clap::Error> {
        clap::builder::StringValueParser::new().parse_ref(cmd, arg, value)
    }

    fn possible_values(&self) -> Option<Box<dyn Iterator<Item = PossibleValue> + '_>> {
        Some(possible_values_from(once_per_script(
            "model_ids",
            model_ids,
        )))
    }
}

impl TypedValueParser for AuthProviderValueParser {
    type Value = String;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &OsStr,
    ) -> Result<String, clap::Error> {
        clap::builder::StringValueParser::new().parse_ref(cmd, arg, value)
    }

    fn possible_values(&self) -> Option<Box<dyn Iterator<Item = PossibleValue> + '_>> {
        Some(possible_values_from(once_per_script(
            "auth_provider_ids",
            auth_provider_ids,
        )))
    }
}

impl TypedValueParser for SessionIdValueParser {
    type Value = String;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &OsStr,
    ) -> Result<String, clap::Error> {
        clap::builder::StringValueParser::new().parse_ref(cmd, arg, value)
    }

    fn possible_values(&self) -> Option<Box<dyn Iterator<Item = PossibleValue> + '_>> {
        Some(possible_values_from(once_per_script(
            "session_id_prefixes",
            session_id_prefixes,
        )))
    }
}

fn load_config_readonly() -> whycodes_config::Config {
    load_config_at(whycodes_config::Config::default_path())
}

/// `default_path` only wraps `paths::config_file()` and does not fail today.
/// A missing path, an unreadable file, or bad TOML all fall back to defaults
/// so shell completion never errors.
fn load_config_at(
    path: std::result::Result<std::path::PathBuf, whycodes_core::Error>,
) -> whycodes_config::Config {
    let Ok(path) = path else {
        return whycodes_config::Config::default();
    };
    if !path.exists() {
        return whycodes_config::Config::default();
    }
    let Ok(content) = std::fs::read_to_string(&path) else {
        return whycodes_config::Config::default();
    };
    toml::from_str(&content).unwrap_or_default()
}

pub(crate) fn provider_ids() -> Vec<String> {
    let mut names: Vec<String> = BUILTIN_PROVIDERS.iter().map(|s| (*s).to_string()).collect();
    let cfg = load_config_readonly();
    for key in cfg.providers.keys() {
        if !names.iter().any(|n| n == key) {
            names.push(key.clone());
        }
    }
    names.sort();
    names.dedup();
    names
}

pub(crate) fn model_ids() -> Vec<String> {
    let cfg = load_config_readonly();
    let mut names: Vec<String> = Vec::new();
    for (alias, mc) in &cfg.models {
        names.push(alias.clone());
        if !mc.model_id.is_empty() {
            names.push(mc.model_id.clone());
        }
    }
    for pc in cfg.providers.values() {
        for m in &pc.models {
            if !m.is_empty() {
                names.push(m.clone());
            }
        }
    }
    if let Some(default) = cfg.default_model.as_ref()
        && !default.model_id.is_empty()
    {
        names.push(default.model_id.clone());
    }
    names.sort();
    names.dedup();
    names
}

pub(crate) fn auth_provider_ids() -> Vec<String> {
    // Read-only discovery: `load_from_dirs` skips missing folders.
    let mut dirs = Vec::new();
    if let Some(global) = whycodes_plugin::global_plugins_dir() {
        dirs.push(global);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if let Some(project) = whycodes_plugin::trusted_project(Some(&cwd)) {
        dirs.push(whycodes_plugin::project_plugins_dir(project));
    }
    let loaded = whycodes_auth::plugin::load_from_dirs(&dirs);
    if loaded > 0 {
        tracing::debug!(count = loaded, "completion: loaded auth plugins");
    }
    // Plugin names and the builtin fallback both read the process-wide
    // registry. Hold it so a parallel test cannot clear the map between
    // the empty check and the fallback. `oauth_providers` takes the same
    // mutex, so read the names from this guard instead of locking twice.
    let registry = whycodes_auth::lock_registry();
    let mut names: Vec<String> = registry.keys().cloned().collect();
    drop(registry);
    if names.is_empty() {
        names = provider_ids();
    }
    names.sort();
    names.dedup();
    // A parallel test can clear the process-wide auth registry after this
    // function already observed only a plugin name. Completions still need
    // the built-in providers when nothing is registered.
    if names
        .iter()
        .all(|n| !BUILTIN_PROVIDERS.contains(&n.as_str()))
    {
        names.extend(BUILTIN_PROVIDERS.iter().map(|s| (*s).to_string()));
        names.sort();
        names.dedup();
    }
    names
}

pub(crate) fn session_id_prefixes() -> Vec<String> {
    session_prefixes_in(whycodes_config::Config::data_dir())
}

/// `data_dir` only wraps `paths::data_dir()` and does not fail today. A
/// missing database, a read error, or a failed session query all yield no
/// completions instead of an error on the shell.
fn session_prefixes_in(
    data_dir: std::result::Result<std::path::PathBuf, whycodes_core::Error>,
) -> Vec<String> {
    let Ok(data_dir) = data_dir else {
        return Vec::new();
    };
    let db_path = data_dir.join("whycodes.db");
    let Ok(Some(db)) =
        whycodes_storage::db::Database::open_existing_readonly(&db_path.to_string_lossy())
    else {
        return Vec::new();
    };
    let Ok(sessions) = db.list_sessions() else {
        return Vec::new();
    };
    sessions
        .into_iter()
        .take(20)
        .map(|s| {
            if s.id.len() > 12 {
                s.id[..12].to_string()
            } else {
                s.id
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "complete_tests.rs"]
mod tests;
