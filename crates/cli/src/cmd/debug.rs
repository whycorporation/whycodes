//! Debug dump and post-TUI exit.
use super::helpers::*;
use crate::{Cli, Commands, PKG_VERSION, VERSION_LONG};
use colored::*;
use serde::Serialize;
use whycodes_config::Config;
use whycodes_protocol::OutputFormat;

const DEBUG_ENV_VARS: &[&str] = &[
    "WHYCODES_PROVIDER",
    "WHYCODES_MODEL",
    "WHYCODES_LOG_LEVEL",
    "WHYCODES_LOG_FILE",
    "RUST_LOG",
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "DEEPSEEK_API_KEY",
    "GOOGLE_API_KEY",
    "XAI_API_KEY",
];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DebugDump {
    version: String,
    git_hash: String,
    config_path: Option<String>,
    config_exists: bool,
    data_dir: Option<String>,
    jsonl_log: Option<String>,
    crash_dir: Option<String>,
    debug_log: Option<String>,
    cwd: Option<String>,
    home: Option<String>,
    rustc: Option<String>,
    git: Option<String>,
    env: Vec<DebugEnv>,
    oauth: Vec<DebugOauth>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DebugEnv {
    name: String,
    set: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DebugOauth {
    provider: String,
    method: String,
    expiry: String,
}

fn collect_debug() -> DebugDump {
    // `default_path` / `data_dir` wrap infallible path helpers (`Ok(...)`).
    let config_path = Config::default_path().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let config_exists = config_path.exists();
    let data_dir = Config::data_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let dirs = whycodes_core::logging::LogDirs::from_data_dir(&data_dir);
    let jsonl_log = Some(dirs.unified_jsonl().display().to_string());
    let crash_dir = Some(dirs.crash.display().to_string());
    let debug_log = Some(dirs.debug.join("latest.log").display().to_string());
    let env = DEBUG_ENV_VARS
        .iter()
        .map(|name| DebugEnv {
            name: (*name).to_string(),
            set: std::env::var(name).is_ok(),
        })
        .collect();
    let oauth = match whycodes_auth::TokenStore::new(&data_dir).list() {
        Ok(entries) => entries
            .into_iter()
            .map(|(provider, auth)| DebugOauth {
                provider,
                method: auth.method.clone(),
                expiry: super::auth::auth_expiry_label(&auth),
            })
            .collect(),
        Err(err) => {
            tracing::debug!(error = %err, "debug dump: oauth store unread");
            Vec::new()
        }
    };
    // Each `--version` is a process start (rustc goes through the rustup
    // proxy): run the two side by side instead of one after the other.
    let (rustc, git) = std::thread::scope(|scope| {
        let rustc = scope.spawn(|| cmd_version("rustc"));
        let git = cmd_version("git");
        (rustc.join().unwrap_or_default(), git)
    });
    DebugDump {
        version: PKG_VERSION.to_string(),
        git_hash: env!("WHYCODES_GIT_HASH").to_string(),
        config_path: Some(config_path.display().to_string()),
        config_exists,
        data_dir: Some(data_dir.display().to_string()),
        jsonl_log,
        crash_dir,
        debug_log,
        cwd: std::env::current_dir()
            .ok()
            .map(|p| p.display().to_string()),
        home: std::env::var("HOME").ok(),
        rustc,
        git,
        env,
        oauth,
    }
}

pub(crate) fn cmd_version(bin: &str) -> Option<String> {
    std::process::Command::new(bin)
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Built-in tools whose registration is a second name for another tool.
/// The pair is only reported as an alias when both definitions match, so a
/// drifted alias shows up as its own catalog entry instead of hiding.
const TOOL_ALIASES: &[(&str, &str)] = &[("shell", "bash"), ("todo", "todowrite")];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolCatalogEntry {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) parameters: serde_json::Value,
    /// `core` is advertised on every request; `deferred` needs `tool_search`
    /// or `session.tool_profile = "full"`.
    pub(crate) profile: &'static str,
    /// Primary name when this entry is a registered alias.
    pub(crate) alias_of: Option<String>,
    /// Long guide body (`read agent://tools/<name>`), when one exists.
    pub(crate) guide: Option<String>,
}

/// Snapshot of every built-in tool, sorted by name. The source for
/// `docs/tools/catalog.json` (`scripts/gen_tool_docs.py`); MCP and plugin
/// tools are per-install and not included.
pub(crate) fn collect_tool_catalog() -> Vec<ToolCatalogEntry> {
    let executor = whycodes_tools::ToolExecutor::new();
    let ctx = whycodes_core::tool::ToolContext::new(".");
    let defs: Vec<_> = executor
        .tool_names()
        .into_iter()
        .filter_map(|name| executor.get(&name).map(|t| t.definition()))
        .collect();
    defs.iter()
        .map(|def| {
            let alias_of = TOOL_ALIASES
                .iter()
                .find(|(alias, _)| *alias == def.name)
                .map(|(_, primary)| (*primary).to_string())
                .filter(|primary| {
                    defs.iter().any(|d| {
                        &d.name == primary
                            && d.description == def.description
                            && d.parameters == def.parameters
                    })
                });
            ToolCatalogEntry {
                name: def.name.clone(),
                description: def.description.clone(),
                parameters: def.parameters.clone(),
                profile: if whycodes_tools::ToolProfile::Core.includes(&def.name) {
                    "core"
                } else {
                    "deferred"
                },
                alias_of,
                guide: tool_guide_body(&def.name, &ctx),
            }
        })
        .collect()
}

/// The long guide without its `# agent://tools/<name>` heading.
fn tool_guide_body(name: &str, ctx: &whycodes_core::tool::ToolContext) -> Option<String> {
    let path = format!("agent://tools/{name}");
    let result = whycodes_tools::file::internal::read_internal(&path, ctx)?;
    if result.is_error {
        return None;
    }
    let body = result
        .content
        .split_once(
            "

",
        )
        .map_or(result.content.as_str(), |(_, rest)| rest);
    Some(body.trim().to_string())
}

fn print_tool_catalog(json: bool) -> anyhow::Result<()> {
    let catalog = collect_tool_catalog();
    if json {
        println!("{}", serde_json::to_string_pretty(&catalog)?);
        return Ok(());
    }
    for entry in &catalog {
        println!("{}", tool_catalog_line(entry));
    }
    Ok(())
}

fn tool_catalog_line(entry: &ToolCatalogEntry) -> String {
    let tag = match &entry.alias_of {
        Some(primary) => format!("alias of {primary}"),
        None => entry.profile.to_string(),
    };
    format!(
        "{:<20} {:<16} {}",
        entry.name,
        tag,
        entry.description.lines().next().unwrap_or_default()
    )
}

pub(crate) async fn cmd_debug(json: bool, tools: bool) -> anyhow::Result<()> {
    if tools {
        return print_tool_catalog(json);
    }
    if json {
        let dump = collect_debug();
        println!("{}", serde_json::to_string_pretty(&dump)?);
        return Ok(());
    }

    println!("{}", debug_header_line());
    println!("  Version:     {}", VERSION_LONG.cyan());

    // Config path. `default_path` wraps an infallible helper.
    let p = Config::default_path().unwrap_or_else(|_| std::path::PathBuf::from("."));
    println!(
        "{}",
        debug_config_line(&p.display().to_string(), p.exists())
    );

    // Data directory + log paths. `data_dir` is the same.
    let p = Config::data_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    println!(
        "{}",
        debug_data_dir_line(&p.display().to_string(), p.exists())
    );
    let dirs = whycodes_core::logging::LogDirs::from_data_dir(&p);
    println!(
        "{}",
        debug_jsonl_line(
            &dirs.unified_jsonl().display().to_string(),
            dirs.unified_jsonl().exists()
        )
    );
    println!(
        "{}",
        debug_crash_dir_line(&dirs.crash.display().to_string())
    );
    println!(
        "{}",
        debug_log_line(&dirs.debug.join("latest.log").display().to_string())
    );

    // Current directory
    println!(
        "{}",
        debug_cwd_line(
            &std::env::current_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."))
                .display()
                .to_string()
        )
    );

    // Home directory
    if let Ok(home) = std::env::var("HOME") {
        println!("{}", debug_home_line(&home));
    }

    // Rust toolchain
    if let Some(ver) = cmd_version("rustc") {
        println!("{}", debug_tool_line("Rust", &ver));
    }

    // Git info
    if let Some(ver) = cmd_version("git") {
        println!("{}", debug_tool_line("Git", &ver));
    }

    // Relevant environment variables. Secrets are masked; `--json` only
    // reports whether the name is set (never the value).
    println!("  Environment:");
    for var in DEBUG_ENV_VARS {
        match std::env::var(var) {
            Ok(val) => println!("{}", debug_env_set_line(var, &mask_secret(&val))),
            Err(_unset) => println!("{}", debug_env_unset_line(var)),
        }
    }

    // OAuth subscription logins — method + expiry only, never token material.
    println!("  OAuth (auth.json):");
    let dir = Config::data_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let store = whycodes_auth::TokenStore::new(&dir);
    match store.list() {
        Ok(entries) if entries.is_empty() => {
            println!("{}", debug_oauth_empty_line());
        }
        Ok(entries) => {
            for (name, auth) in entries {
                println!(
                    "{}",
                    debug_oauth_entry_line(
                        &name,
                        &auth.method,
                        &super::auth::auth_expiry_label(&auth)
                    )
                );
            }
        }
        Err(e) => println!("{}", debug_oauth_store_error_line(&e.to_string())),
    }

    Ok(())
}

pub(crate) fn debug_header_line() -> String {
    format!("{} Debug Information:", "🔍".bold())
}

pub(crate) fn debug_exists_mark(exists: bool) -> String {
    if exists {
        "✓".green().to_string()
    } else {
        "✗ (not found)".red().to_string()
    }
}

pub(crate) fn debug_dir_exists_mark(exists: bool) -> String {
    if exists {
        "✓".green().to_string()
    } else {
        "✗".red().to_string()
    }
}

pub(crate) fn debug_jsonl_mark(exists: bool) -> String {
    if exists {
        "✓".green().to_string()
    } else {
        "·".dimmed().to_string()
    }
}

pub(crate) fn debug_config_line(path: &str, exists: bool) -> String {
    format!("  Config:      {path} {}", debug_exists_mark(exists))
}

pub(crate) fn debug_data_dir_line(path: &str, exists: bool) -> String {
    format!("  Data dir:    {path} {}", debug_dir_exists_mark(exists))
}

pub(crate) fn debug_jsonl_line(path: &str, exists: bool) -> String {
    format!("  JSONL log:   {path} {}", debug_jsonl_mark(exists))
}

pub(crate) fn debug_crash_dir_line(path: &str) -> String {
    format!("  Crash dir:   {path}")
}

pub(crate) fn debug_log_line(path: &str) -> String {
    format!("  Debug log:   {path} (or WHYCODES_LOG_FILE / --debug)")
}

pub(crate) fn debug_cwd_line(path: &str) -> String {
    format!("  CWD:         {path}")
}

pub(crate) fn debug_home_line(home: &str) -> String {
    format!("  HOME:        {home}")
}

pub(crate) fn debug_tool_line(label: &str, ver: &str) -> String {
    format!("  {label}:        {ver}")
}

pub(crate) fn debug_env_set_line(var: &str, masked: &str) -> String {
    format!("    {var} = {} (set)", masked.dimmed())
}

pub(crate) fn debug_env_unset_line(var: &str) -> String {
    format!("    {} = (not set)", var.dimmed())
}

pub(crate) fn debug_oauth_empty_line() -> String {
    "    (none — `whycodes auth login <provider>`)".into()
}

pub(crate) fn debug_oauth_entry_line(name: &str, method: &str, expiry: &str) -> String {
    format!("    {name:<15} {method} · {expiry}")
}

pub(crate) fn debug_oauth_store_error_line(err: &str) -> String {
    format!("    error reading store: {err}")
}

pub(crate) fn after_tui_upgrade_skip_line() -> &'static str {
    "whycodes: already on the latest release"
}

pub(crate) fn after_tui_upgrade_ok_line(current: &str, version: &str) -> String {
    format!("whycodes: updated {current} → {version} — restart to use it")
}

pub(crate) fn after_tui_upgrade_failed_line(err: &str) -> String {
    format!("whycodes: update failed: {err}")
}

/// Ask GitHub for a newer tag in the background. The TUI paints first; if a
/// release exists, the home screen offers a confirm (never a silent replace).
pub(crate) fn spawn_update_check(
    cli: &Cli,
    config: &Config,
) -> Option<tokio::sync::mpsc::UnboundedReceiver<whycodes_tui::UpdateOffer>> {
    spawn_update_check_if(should_auto_update(cli, config.general.auto_update))
}

/// Same GitHub check as [`spawn_update_check`], with the gate already decided.
///
/// The clap-free TUI fast path (`whycodes` / `whycodes -d .`) never builds a
/// `Cli`, so it cannot call [`spawn_update_check`]. Passing `false` is a no-op
/// so tests and `--no-auto-update` stay a single branch.
pub(crate) fn spawn_update_check_if(
    enabled: bool,
) -> Option<tokio::sync::mpsc::UnboundedReceiver<whycodes_tui::UpdateOffer>> {
    if !enabled {
        return None;
    }
    #[cfg(feature = "self-update")]
    {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            if std::env::var_os("WHYCODES_TEST_SKIP_UPGRADE").is_some() {
                return;
            }
            match crate::upgrade::check_latest().await {
                Ok(Some(rel)) => {
                    let offer = if rel.homebrew {
                        whycodes_tui::UpdateOffer::Homebrew(rel.version)
                    } else {
                        whycodes_tui::UpdateOffer::SelfInstall(rel.version)
                    };
                    if tx.send(offer).is_err() {
                        tracing::debug!("update offer dropped: tui already quit");
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::debug!("startup update check skipped: {e}");
                }
            }
        });
        Some(rx)
    }
    #[cfg(not(feature = "self-update"))]
    {
        None
    }
}

/// Env gates for the clap-free TUI fast path.
///
/// Extra flags (`--no-auto-update`, `--plain`, a prompt) skip
/// [`crate::early_tui_run_dir_from`], so this path never sees a CLI flag.
/// `CI` / `WHYCODES_NO_AUTO_UPDATE` / `WHYCODES_BENCH` still skip the check.
pub(crate) fn should_auto_update_fast_path() -> bool {
    std::env::var_os("WHYCODES_NO_AUTO_UPDATE").is_none()
        && std::env::var_os("CI").is_none()
        && !std::env::var_os("WHYCODES_BENCH").is_some_and(|v| !v.is_empty())
}

pub(crate) async fn after_tui_exit(exit: whycodes_tui::TuiExit) -> anyhow::Result<()> {
    match exit {
        whycodes_tui::TuiExit::Quit => Ok(()),
        whycodes_tui::TuiExit::Upgrade => {
            #[cfg(feature = "self-update")]
            {
                if std::env::var_os("WHYCODES_TEST_SKIP_UPGRADE").is_some() {
                    eprintln!("{}", after_tui_upgrade_skip_line());
                    return Ok(());
                }
                match crate::upgrade::run().await {
                    Ok(Some(version)) => {
                        eprintln!("{}", after_tui_upgrade_ok_line(PKG_VERSION, &version));
                    }
                    Ok(None) => {
                        eprintln!("{}", after_tui_upgrade_skip_line());
                    }
                    Err(e) => {
                        eprintln!("{}", after_tui_upgrade_failed_line(&format!("{e:#}")));
                    }
                }
            }
            Ok(())
        }
    }
}

pub(crate) fn should_auto_update(cli: &Cli, config_enabled: bool) -> bool {
    should_auto_update_with_env(
        cli,
        config_enabled,
        std::env::var_os("WHYCODES_NO_AUTO_UPDATE").is_some(),
        std::env::var_os("CI").is_some(),
        std::env::var_os("WHYCODES_BENCH").is_some_and(|v| !v.is_empty()),
    )
}

/// Same gates as [`should_auto_update`], with env flags passed in so unit
/// tests stay deterministic under GitHub Actions (`CI=true`) and first-frame
/// harness runs (`WHYCODES_BENCH`).
pub(crate) fn should_auto_update_with_env(
    cli: &Cli,
    config_enabled: bool,
    no_auto_update_env: bool,
    ci_env: bool,
    bench_env: bool,
) -> bool {
    if cli.no_auto_update || !config_enabled || no_auto_update_env || ci_env || bench_env {
        return false;
    }
    match &cli.command {
        None => true,
        Some(Commands::Run { format, .. }) => matches!(format, OutputFormat::Text),
        Some(_) => false,
    }
}

#[cfg(test)]
#[path = "debug_tests.rs"]
mod tests;
