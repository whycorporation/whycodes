//! Interactive REPL and headless generate.
use super::helpers::*;
use crate::Cli;
use crate::args::*;
use colored::*;
use std::path::PathBuf;
use std::sync::Arc;
use whycodes_agent::agent::Agent;
use whycodes_agent::events::{TurnEvent, TurnOpts, new_cancel_flag};
use whycodes_agent::permission::{AutoApprovePrompter, AutoDenyPrompter};
use whycodes_config::{Config, HeadlessAskMode};
use whycodes_core::types::AgentInfo;
use whycodes_protocol::{CiEvent, OutputFormat, ResultMeta};

pub(crate) fn force_plain_mode(cli_plain: bool) -> bool {
    cli_plain || std::env::var_os("WHYCODES_PLAIN").is_some()
}

pub(crate) fn should_use_tui(force_plain: bool, stub_tui: bool, tui_available: bool) -> bool {
    should_use_tui_in(cfg!(test), force_plain, stub_tui, tui_available)
}

/// Tests only enter the TUI when `WHYCODES_TEST_TUI` is set (`stub_tui`).
/// Git Bash / Cursor still have a controlling console, so `tui_available()`
/// is true and would otherwise hang `cmd_run` on a live ratatui loop.
pub(crate) fn should_use_tui_in(
    for_test: bool,
    force_plain: bool,
    stub_tui: bool,
    tui_available: bool,
) -> bool {
    if force_plain {
        return false;
    }
    if for_test {
        return stub_tui;
    }
    stub_tui || tui_available
}

pub(crate) fn is_repl_interactive(prompt: Option<&str>, structured: bool) -> bool {
    prompt.is_none_or(str::is_empty) && !structured
}

pub(crate) fn resume_missing_label(want: &str) -> &str {
    if want == whycodes_tui::RESUME_LATEST {
        "none saved yet"
    } else {
        want
    }
}

pub(crate) fn session_token_label(
    usage_empty: bool,
    estimated: usize,
    input: u64,
    output: u64,
    total: u64,
) -> String {
    if usage_empty {
        format!("Tokens≈{estimated} (est)")
    } else {
        format!("Tokens: {input} in / {output} out / {total} total")
    }
}

pub(crate) fn session_cost_line(
    usage_empty: bool,
    estimated: usize,
    input: u64,
    output: u64,
    total: u64,
    credential: Option<&str>,
) -> String {
    let base = if usage_empty {
        format!("  session: ~{estimated} tokens (estimated)")
    } else {
        format!("  session: {input} in / {output} out · total {total}")
    };
    match super::session::stats_credential_line(credential) {
        Some(line) => format!("{base}\n{line}"),
        None => base,
    }
}

pub(crate) fn doctor_api_key_status(key_ok: bool, api_key_empty: bool) -> &'static str {
    if key_ok {
        if api_key_empty { "not required" } else { "set" }
    } else {
        "MISSING"
    }
}

pub(crate) enum ResumeSlash {
    List,
    Id(String),
}

pub(crate) fn resume_slash_want(cmd: &str, rest: &str) -> ResumeSlash {
    if !rest.is_empty() {
        ResumeSlash::Id(rest.to_string())
    } else if cmd == "/continue" {
        ResumeSlash::Id(whycodes_tui::RESUME_LATEST.to_string())
    } else {
        ResumeSlash::List
    }
}

pub(crate) enum ModelsSlash {
    ProviderModel(String, String),
    ModelOnly(String),
}

pub(crate) fn parse_models_slash(rest: &str) -> ModelsSlash {
    if let Some((p, m)) = rest.split_once('/') {
        ModelsSlash::ProviderModel(p.to_string(), m.to_string())
    } else {
        ModelsSlash::ModelOnly(rest.to_string())
    }
}

pub(crate) fn thinking_display_label(show_thinking: bool) -> String {
    if show_thinking {
        "ON".green().to_string()
    } else {
        "OFF".dimmed().to_string()
    }
}

pub(crate) enum EffortSlash {
    Show,
    Set(whycodes_llm::ReasoningEffort),
    Unknown,
}

pub(crate) fn parse_effort_slash(rest: &str) -> EffortSlash {
    if rest.is_empty() {
        EffortSlash::Show
    } else if let Some(parsed) = whycodes_llm::ReasoningEffort::parse(rest) {
        EffortSlash::Set(parsed)
    } else {
        EffortSlash::Unknown
    }
}

pub(crate) fn masked_api_key_prefix(api_key: &str) -> String {
    api_key.chars().take(8).collect()
}

pub(crate) fn unknown_slash_line(cmd: &str) -> String {
    format!("Unknown command: {cmd}. Type /help")
}

pub(crate) fn new_session_line(title: &str) -> String {
    format!("{} New session started ({})", "✓".green(), title.dimmed())
}

pub(crate) fn rename_usage_line(title: &str, source: impl std::fmt::Debug) -> String {
    format!(
        "Title: {} ({source:?}) — usage: /rename <name>",
        title.cyan()
    )
}

pub(crate) fn renamed_line(title: &str) -> String {
    format!("{} Renamed to '{}'", "✓".green(), title.cyan())
}

pub(crate) fn undid_turn_line(n: usize) -> String {
    format!("{} Undid last turn ({n} messages left).", "↩".cyan())
}

/// `/branch [name]` in the plain REPL: mark the current point.
pub(crate) fn repl_branch(session: &mut whycodes_session::session::Session, name: &str) -> String {
    match session.mark_branch(name) {
        Ok(name) => format!(
            "{} Branch marked: {} (/tree to switch)",
            "✓".green(),
            name.cyan()
        ),
        Err(e) => format!("/branch: {e}"),
    }
}

/// `/tree` prints the numbered tree; `/tree N` makes turn N the active leaf.
/// Returns the output and whether the active path changed.
pub(crate) fn repl_tree(
    session: &mut whycodes_session::session::Session,
    arg: &str,
) -> (String, bool) {
    let rows = session.tree_rows();
    if rows.is_empty() {
        return ("No turns yet.".to_string(), false);
    }
    let arg = arg.trim();
    if arg.is_empty() {
        let mut out = vec!["Conversation tree (● active leaf, /tree <n> to switch)".to_string()];
        for (i, r) in rows.iter().enumerate() {
            out.push(format!("{:>3}  {}", i + 1, r.line()));
        }
        return (out.join("\n"), false);
    }
    let Some(row) = arg
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|i| rows.get(i))
    else {
        return (format!("Usage: /tree [1-{}]", rows.len()), false);
    };
    repl_switch(session, row)
}

/// Make `row` the active leaf. A row from an older tree is refused.
pub(crate) fn repl_switch(
    session: &mut whycodes_session::session::Session,
    row: &whycodes_session::TreeRow,
) -> (String, bool) {
    match session.switch_branch(row.target) {
        Ok(true) => (format!("{} Switched to: {}", "✓".green(), row.label), true),
        Ok(false) => ("Already on that turn.".to_string(), false),
        Err(e) => (format!("/tree: {e}"), false),
    }
}

/// Save after `/branch` or a `/tree` switch.
fn persist_branch_change(session: &whycodes_session::session::Session) {
    if let Ok(db) = open_db() {
        note_branch_persist(session.save_to_db(&db));
    }
}

/// A REPL slash command that prints a list (`/models`, `/agent`, `/connect`)
/// says why when the list could not be produced.
pub(crate) fn note_slash_listing(result: anyhow::Result<()>) {
    if let Err(err) = result {
        eprintln!("{} {err}", "✗".red());
    }
}

/// A failed save is logged, not fatal: the tree is intact in memory and the
/// next turn's save retries.
pub(crate) fn note_branch_persist(result: whycodes_session::Result<()>) {
    if let Err(err) = result {
        tracing::warn!(error = %err, "failed to persist session branch");
    }
}

pub(crate) fn redid_turn_line(n: usize) -> String {
    format!("{} Redid turn ({n} messages).", "↪".cyan())
}

/// `/undo` / `/redo` moved the conversation but not the files.
pub(crate) fn files_note_line(note: &str) -> String {
    format!("{} {note}", "warning:".yellow())
}

fn print_files_note(note: Option<String>) {
    if let Some(note) = note {
        println!("{}", files_note_line(&note));
    }
}

pub(crate) fn compact_ok_line(
    messages_before: usize,
    messages_after: usize,
    tokens_before: usize,
    tokens_after: usize,
) -> String {
    format!(
        "{} Conversation compacted ({messages_before} → {messages_after} messages, ~{tokens_before} → ~{tokens_after} tok).",
        "✓".green()
    )
}

pub(crate) fn context_report_lines(
    message_count: usize,
    estimated: usize,
    compaction_threshold: usize,
    compaction_llm: &str,
    tool_profile: &str,
) -> Vec<String> {
    vec![
        "Context".bold().to_string(),
        format!("  messages: {message_count}"),
        format!("  estimate: ~{estimated} tok"),
        format!("  compact:  threshold={compaction_threshold} llm={compaction_llm}"),
        format!("  tools:    profile={tool_profile}"),
    ]
}

pub(crate) fn doctor_report_lines(
    provider: &str,
    model: &str,
    project: &str,
    api_key: &str,
    sandbox: &str,
    sandbox_network: bool,
    tool_profile: &str,
) -> Vec<String> {
    vec![
        "Doctor".bold().to_string(),
        format!("  provider: {provider}"),
        format!("  model:    {model}"),
        format!("  project:  {project}"),
        format!("  api_key:  {api_key}"),
        format!("  sandbox:  {sandbox} network={sandbox_network}"),
        format!("  tools:    profile={tool_profile}"),
    ]
}

pub(crate) fn resumed_line(title: &str, id: &str, n: usize) -> String {
    format!(
        "{} Resumed {} ({}) — {n} messages",
        "✓".green(),
        title.cyan(),
        id.chars().take(8).collect::<String>().dimmed()
    )
}

pub(crate) fn switched_model_line(provider: &str, model: &str) -> String {
    format!(
        "{} Switched model to {}/{}",
        "✓".green(),
        provider.cyan(),
        model.cyan()
    )
}

pub(crate) fn model_set_line(model: &str) -> String {
    format!("{} Model set to {}", "✓".green(), model.cyan())
}

pub(crate) fn effort_unknown_line(rest: &str) -> String {
    format!(
        "{} Unknown effort '{rest}' (low, medium, high, xhigh)",
        "✗".red()
    )
}

pub(crate) fn effort_no_levels_line() -> String {
    format!("{} This model has no reasoning-effort levels", "·".dimmed())
}

pub(crate) fn switched_agent_line(name: &str) -> String {
    format!("{} Switched to agent '{}'", "✓".green(), name.cyan())
}

pub(crate) fn api_key_loaded_line(provider: &str, prefix: &str) -> String {
    format!(
        "{} API key loaded for {} ({prefix}…)",
        "✓".green(),
        provider.cyan()
    )
}

pub(crate) fn connect_missing_key_lines(provider: &str, oauth: bool) -> Vec<String> {
    let mut lines = vec![
        "Add a provider:".into(),
        format!("  whycodes provider add {provider} --api-key <key>"),
        format!("  or set env {}", provider_env_var(provider)),
    ];
    if oauth {
        lines.push(format!(
            "  or log in with your subscription: whycodes auth login {provider}"
        ));
    }
    lines.push(String::new());
    lines.push(
        "Env vars: ANTHROPIC_API_KEY, OPENAI_API_KEY, XAI_API_KEY, GOOGLE_API_KEY, ...".into(),
    );
    lines
}

pub(crate) fn login_connected_label(connected: bool) -> String {
    if connected {
        "connected".green().to_string()
    } else {
        "not connected".dimmed().to_string()
    }
}

pub(crate) fn oauth_unavailable_line(arg: &str, list: &str) -> String {
    format!(
        "OAuth login is not available for `{arg}` — choose from: {list}",
        arg = arg.red()
    )
}

pub(crate) fn themes_set_hint(first: &str) -> String {
    format!("Set in config: [tui] theme = \"{first}\"")
}

pub(crate) fn tools_list_header(n: usize) -> String {
    format!("{} Available tools ({n}):", "🔧".bold())
}

pub(crate) fn remembered_line(id: &str, text: &str) -> String {
    format!(
        "{} Remembered {} — {text}",
        "✓".green(),
        id.chars().take(8).collect::<String>().cyan()
    )
}

pub(crate) fn repl_memory_status(enabled: bool, n: usize, path: impl std::fmt::Display) -> String {
    format!("Memory: enabled={enabled}  entries={n}  path={path}")
}

pub(crate) fn nothing_to_undo_line() -> String {
    format!("{} Nothing to undo.", "ℹ".cyan())
}

pub(crate) fn nothing_older_to_undo_line(depth: usize) -> String {
    format!(
        "{} Nothing older to undo (undo_depth = {depth}).",
        "ℹ".cyan()
    )
}

pub(crate) fn nothing_to_redo_line() -> String {
    format!("{} Nothing to redo.", "ℹ".cyan())
}

pub(crate) fn init_wrote_line(path: &str) -> String {
    format!(
        "{} Wrote project instructions: {}",
        "✓".green(),
        path.cyan()
    )
}

pub(crate) fn init_failed_line(err: &str) -> String {
    format!("{} /init failed: {}", "✗".red(), err)
}

pub(crate) fn session_exported_line(path: &str) -> String {
    format!("{} Session exported: {}", "✓".green(), path.cyan())
}

pub(crate) fn export_failed_line(err: &str) -> String {
    format!("{} Export failed: {}", "✗".red(), err)
}

pub(crate) fn skip_prompt_cache_line() -> String {
    format!(
        "{} Next turn will skip the provider prompt cache.",
        "✓".green()
    )
}

pub(crate) fn nothing_to_compact_line() -> String {
    format!("{} Nothing to compact.", "ℹ".cyan())
}

pub(crate) fn compacting_line() -> String {
    format!("{} Compacting conversation…", "…".dimmed())
}

pub(crate) fn bang_usage_line() -> &'static str {
    "Usage: ! <shell command>"
}

pub(crate) fn bang_echo_line(cmd: &str) -> String {
    format!("{} {}", "$".dimmed(), cmd.dimmed())
}

pub(crate) fn custom_command_line(name: &str) -> String {
    format!("{} /{} → prompt", "⚡".bold(), name.cyan())
}

pub(crate) fn git_unavailable_line(err: &str) -> String {
    format!("{} git unavailable: {}", "✗".red(), err)
}

pub(crate) fn git_status_failed_line(stderr: &str) -> String {
    format!("{} git status: {stderr}", "✗".red())
}

/// `--approval-mode` wins over `[general] approval_mode` and
/// `WHYCODES_APPROVAL_MODE` for this process only (nothing is saved).
pub(crate) fn apply_approval_mode_flag(cli: &Cli, config: &mut Config) {
    if let Some(mode) = cli.approval_mode {
        config.general.approval_mode = Some(mode);
    }
}

/// Reload layered config after a first-run import wrote `config.toml`.
/// A broken project file keeps the config already in hand and warns.
pub(crate) fn reload_config_after_import(
    config: &mut Config,
    project_dir: &std::path::Path,
    no_memory: bool,
    load: impl FnOnce(&std::path::Path) -> anyhow::Result<Config>,
) -> bool {
    match load(project_dir) {
        Ok(reloaded) => {
            *config = reloaded;
            if no_memory {
                config.memory.enabled = false;
            }
            config.load_command_files(project_dir);
            true
        }
        Err(e) => {
            eprintln!("{} reloading config after import: {e}", "warning:".yellow());
            false
        }
    }
}

pub(crate) fn map_tui_run_error(e: anyhow::Error) -> anyhow::Error {
    let msg = e.to_string();
    if msg.contains("No such device")
        || msg.contains("os error 6")
        || msg.contains("not a terminal")
    {
        anyhow::anyhow!(
            "{msg}\n\n\
             TUI needs a real terminal. Run in a terminal emulator, or:\n\
               whycodes --plain"
        )
    } else {
        e
    }
}

/// `WHYCODES_BENCH` paints one frame and returns. Tests pass a stand-in so
/// CI never opens a terminal.
pub(crate) fn finish_fast_tui_bench(
    paint: impl FnOnce() -> anyhow::Result<Option<whycodes_tui::TuiExit>>,
) -> anyhow::Result<()> {
    let exit = paint()
        .map_err(map_tui_run_error)?
        .unwrap_or(whycodes_tui::TuiExit::Quit);
    match exit {
        whycodes_tui::TuiExit::Quit => Ok(()),
        whycodes_tui::TuiExit::Upgrade => Ok(()),
    }
}

/// Clap-free TUI entry for `whycodes` / `whycodes run -d <dir>`.
///
/// The first-frame harness is this argv. Building clap + a Tokio runtime
/// before paint was tens of ms on Windows (issue #85 follow-up).
pub(crate) fn cmd_run_fast_tui(project_dir: PathBuf) -> anyhow::Result<()> {
    if std::env::var_os("WHYCODES_BENCH").is_some_and(|v| !v.is_empty()) {
        return finish_fast_tui_bench(whycodes_tui::paint_first_frame_sync);
    }
    // The fast path skips clap/async_main, but must not skip the process
    // safeguards: SIGPIPE ignore (knowhow rule 3) and always-on JSONL
    // logging — without this every interactive `whycodes` / `whycodes -d .`
    // session wrote nothing to unified.jsonl, so `tui.*` / `turn.*`
    // diagnosis was blind. Env-only log level keeps config I/O off TTFF;
    // direct `emit` lines land regardless of the tracing filter.
    crate::ignore_sigpipe();
    let opts = whycodes_core::logging::InitOptions {
        data_dir: Config::data_dir().unwrap_or_else(|_| PathBuf::from(".")),
        log_level: std::env::var("WHYCODES_LOG_LEVEL").ok(),
        log_file: std::env::var_os("WHYCODES_LOG_FILE").map(PathBuf::from),
        debug: false,
        // TUI: keep stderr quiet while the alternate screen is active.
        with_stderr: false,
    };
    if let Err(e) = whycodes_core::logging::init(opts) {
        eprintln!("warning: failed to initialize logging: {e}");
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_io()
        .enable_time()
        .build()?;
    let exit = rt
        .block_on(async {
            // Must spawn inside this runtime: `tokio::spawn` in the update
            // check panics without one. Clap-free boot used to omit the
            // GitHub check, so the home-screen confirm never appeared.
            let update_rx =
                super::debug::spawn_update_check_if(super::debug::should_auto_update_fast_path());
            whycodes_tui::run(whycodes_tui::TuiRunOptions {
                project_dir,
                provider: whycodes_config::DEFAULT_PROVIDER.into(),
                model: whycodes_config::DEFAULT_MODEL_ID.into(),
                api_key: String::new(),
                agent_name: "build".into(),
                max_turns: None,
                initial_prompt: None,
                config: Config::default(),
                resume_session_id: None,
                fork_session: false,
                remote: None,
                defer_config_load: true,
                provider_from_cli: false,
                model_from_cli: false,
                agent_from_cli: false,
                approval_mode_from_cli: None,
                update_rx,
                inject: Default::default(),
            })
            .await
        })
        .map_err(map_tui_run_error)?;
    // TUI already printed the session summary; do not wait forever on MCP /
    // HTTP / index tasks still attached to this runtime.
    super::hang::shutdown_runtime(rt);
    match exit {
        whycodes_tui::TuiExit::Quit => Ok(()),
        whycodes_tui::TuiExit::Upgrade => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(super::debug::after_tui_exit(exit))
        }
    }
}

pub(crate) async fn cmd_run(
    cli: &Cli,
    prompt: Option<&str>,
    max_turns: Option<usize>,
    format: OutputFormat,
    approve_tools: bool,
) -> anyhow::Result<()> {
    // Structured output is headless-only; needs a prompt.
    if format.is_structured() {
        let Some(prompt) = prompt.filter(|p| !p.is_empty()) else {
            anyhow::bail!(
                "--format {format} requires a non-empty prompt \
                 (e.g. `whycodes run \"…\" --format {format}` or `whycodes generate \"…\" --format {format}`)"
            );
        };
        let prompt_owned = prompt.to_string();
        return self::cmd_generate(
            cli,
            std::slice::from_ref(&prompt_owned),
            max_turns,
            1,
            format,
            approve_tools,
            None,
        )
        .await;
    }

    let project_dir_early = resolve_dir(cli);
    // Full-screen TUI unless --plain / WHYCODES_PLAIN. Decide *before*
    // layered TOML so the first-frame clock is not waiting on config I/O.
    let force_plain = force_plain_mode(cli.plain);
    let stub_tui = cfg!(test) && std::env::var_os("WHYCODES_TEST_TUI").is_some();
    let use_tui = should_use_tui(force_plain, stub_tui, whycodes_tui::tui_available());
    let project_dir = project_dir_early.clone();

    let mut config;
    let provider;
    let model;
    let agent_name;
    if use_tui {
        // Empty config until after first paint. CLI flags still win via
        // `resolve_*`; `load_layered` runs after `record_draw` (issue #85).
        config = Config::default();
        if cli.no_memory {
            config.memory.enabled = false;
        }
        apply_approval_mode_flag(cli, &mut config);
        provider = resolve_provider(cli, &config);
        model = resolve_model(cli, &config);
        agent_name = resolve_agent(cli, &config);
    } else {
        config = Config::load_layered(&project_dir_early)
            .or_else(|_| Config::load_or_create())
            .unwrap_or_default();
        if cli.no_memory {
            config.memory.enabled = false;
        }
        apply_approval_mode_flag(cli, &mut config);
        provider = resolve_provider(cli, &config);
        model = resolve_model(cli, &config);
        agent_name = resolve_agent(cli, &config);
        config.load_command_files(&project_dir);
    }
    let interactive = is_repl_interactive(prompt, format.is_structured());
    // TUI owns first-run import as a home-screen confirm (same chrome as
    // the update offer). `--plain` REPL still asks on stdin before the loop.
    match super::import::maybe_first_run_import(interactive && !use_tui) {
        Ok(true) => {
            reload_config_after_import(&mut config, &project_dir_early, cli.no_memory, |dir| {
                Config::load_layered(dir).map_err(|e| anyhow::anyhow!("{e}"))
            });
            apply_approval_mode_flag(cli, &mut config);
        }
        Ok(false) => {}
        Err(e) => {
            eprintln!("{} first-run import: {e}", "warning:".yellow());
        }
    }
    if !use_tui && !force_plain {
        use std::io::IsTerminal;
        eprintln!(
            "whycodes: no interactive terminal \
             (stdin_tty={} stdout_tty={} controlling console unavailable).\n\
             Falling back to plain mode. Use a real terminal, or pass --plain.",
            std::io::stdin().is_terminal(),
            std::io::stdout().is_terminal(),
        );
    }
    let resume_want = resolve_resume_want(cli);
    // `--max-turns` is a headless cap. Interactive TUI/REPL
    // runs until end-of-turn, cancel, or doom-loop.
    let max_turns = crate::ignore_max_turns_interactive(max_turns);

    // TUI first paint is latency-sensitive; a blocking `auth.json` / token
    // read before `whycodes_tui::run` adds File I/O to TTFF. Defer key fetch
    // until after the first frame — interactive mode already treats a missing
    // key as OK until the first LLM turn (same pattern as MCP/auto-index).
    let mut api_key = if use_tui {
        String::new()
    } else {
        get_api_key(&provider, &config).await.unwrap_or_default()
    };

    if use_tui {
        let update_rx = super::debug::spawn_update_check(cli, &config);
        let exit = whycodes_tui::run(whycodes_tui::TuiRunOptions {
            project_dir,
            provider,
            model,
            api_key,
            agent_name,
            max_turns,
            initial_prompt: prompt.map(|s| s.to_string()),
            config,
            resume_session_id: resume_want,
            fork_session: cli.fork_session,
            remote: None,
            defer_config_load: true,
            provider_from_cli: cli.provider.is_some(),
            model_from_cli: cli.model.is_some(),
            agent_from_cli: cli.agent_flag.is_some(),
            approval_mode_from_cli: cli.approval_mode,
            update_rx,
            inject: Default::default(),
        })
        .await
        .map_err(map_tui_run_error)?;
        return super::debug::after_tui_exit(exit).await;
    }

    let agent_info = {
        let mut info = agent_info_for(cli, &config);
        info.permission = config.effective_permission(&info.permission);
        info
    };
    // Wall clock for the exit summary (process open → quit).
    let session_started = std::time::Instant::now();

    let mut agent_name = agent_name;
    config.general.project_path = Some(project_dir.clone());
    let file_index = whycodes_index::WorkspaceIndex::start(
        whycodes_index::WorkspaceIndex::project_roots(&project_dir),
    );
    let mut agent = Agent::new(agent_info)
        .with_config(&config)
        .with_file_index(file_index)
        .with_mcp(&config)
        .await;
    agent.set_route(&provider, &model);
    apply_sticky_credential(&agent, &provider, &config, &api_key);
    maybe_inject_test_llm(&mut agent, &provider);
    let system_prompt = with_project_memory(
        &Agent::with_agents_md(
            &agent.system_prompt_for_route(&provider, &model),
            &project_dir,
        ),
        &project_dir,
        &config,
        None,
    );
    let mut session = whycodes_session::session::Session::new(project_dir.clone(), system_prompt);
    maybe_session_auto_index(&project_dir, &config);
    let mut history = whycodes_session::SessionHistory::with_depth(config.session.undo_depth);
    let mut provider = provider;
    let mut model = model;
    let mut show_thinking = false;

    // Plain-mode resume (same flags as TUI).
    if let Some(ref want) = resume_want {
        match resume_session_into(&mut session, want, cli.fork_session) {
            Ok(true) => {
                println!(
                    "{} Resumed session {} ({}) — {} messages",
                    "✓".green(),
                    session.title.cyan(),
                    session.id.chars().take(8).collect::<String>().dimmed(),
                    session.messages.len()
                );
            }
            Ok(false) => {
                eprintln!(
                    "{} No session to resume ({}).",
                    "ℹ".yellow(),
                    resume_missing_label(want)
                );
            }
            Err(e) => eprintln!("{} Resume failed: {e}", "✗".red()),
        }
    }

    println!(
        "{} {}",
        "WhyCodes".cyan().bold(),
        format!(
            "[agent={}, provider={}, model={}]",
            agent_name, provider, model
        )
        .dimmed()
    );
    println!(
        "{} {}",
        "Project:".dimmed(),
        project_dir.display().to_string().dimmed()
    );
    if api_key.is_empty() && whycodes_llm::provider_requires_api_key(&provider, Some(&config)) {
        println!(
            "{} No API key for '{}'. Set {} or run /connect. UI is ready.",
            "ℹ".yellow(),
            provider.cyan(),
            provider_env_var(&provider).cyan()
        );
    }
    println!();

    if let Some(prompt) = prompt {
        if prompt.is_empty() {
            eprintln!("{}", "Error: empty prompt".red());
            return Ok(());
        }
        if api_key.is_empty() && whycodes_llm::provider_requires_api_key(&provider, Some(&config)) {
            eprintln!(
                "{} No API key for '{}'. Set {} then retry.",
                "Error:".red().bold(),
                provider,
                provider_env_var(&provider)
            );
            return Ok(());
        }
        let expanded = expand_user_input(prompt, &project_dir);
        refresh_session_memory(&mut session, &agent, &project_dir, &config, Some(&expanded));
        session.add_user_message(&expanded);
        if config.session.auto_title {
            // Prefer first user message (resume of placeholder-titled sessions).
            let seed = session
                .first_user_text()
                .unwrap_or_else(|| expanded.clone());
            // bool: whether the title changed (not a Result).
            session.apply_heuristic_title(&seed);
        }
        let (run_provider, run_model) = whycodes_agent::resolve_turn_model(
            &provider,
            &model,
            &expanded,
            config.session.model_fast.as_deref(),
        );
        match agent
            .run_turn(&mut session, &run_provider, &run_model, &api_key, max_turns)
            .await
        {
            Ok(response) => {
                if config.session.auto_title {
                    agent
                        .maybe_refine_title(
                            &mut session,
                            &provider,
                            &model,
                            &api_key,
                            config.session.title_model.as_deref(),
                        )
                        .await;
                }
                if !response.is_empty() {
                    println!("\n{}", response);
                }
                // Retain is spawned inside Agent::run_turn (async; best-effort).
                persist_session(&session);
            }
            Err(e) => {
                eprintln!("{} {}", "Error:".red().bold(), e);
                persist_session(&session);
                return Err(anyhow::anyhow!("{}", e));
            }
        }
        let model_label = format!("{provider}/{model}");
        print!(
            "{}",
            session.format_exit_summary(session_started.elapsed(), &model_label, "whycodes")
        );
        return Ok(());
    }

    println!(
        "{}",
        "Interactive mode. Type /help for commands, /agent build|plan to switch. /exit to quit."
            .dimmed()
    );
    loop {
        use std::io::Write;
        let _ = std::io::stdout().flush();

        let mut input = String::new();
        match read_repl_line(&mut input) {
            Ok(0) => break,
            Err(_eof_or_closed) => break,
            Ok(_) => {}
        }
        let input = input.trim().to_string();
        if input.is_empty() {
            continue;
        }

        // !command runs bash and injects output into the conversation
        if let Some(cmd) = input.strip_prefix('!') {
            let cmd = cmd.trim();
            if cmd.is_empty() {
                println!("{}", bang_usage_line());
                continue;
            }
            println!("{}", bang_echo_line(cmd));
            let output = run_shell_capture(cmd, &project_dir);
            println!("{}", output);
            session.add_user_message(&format!(
                "I ran the shell command `{}` and got:\n```\n{}\n```",
                cmd, output
            ));
            continue;
        }

        if input.starts_with('/') {
            let (cmd, rest) = split_slash_command(&input);
            // Custom markdown / config commands (`/commands`)
            if let Some(name) = cmd.strip_prefix('/')
                && let Some(custom) = config.commands.get(name)
            {
                let rendered = custom.render(rest);
                if !ensure_api_key(&mut api_key, &provider, &config).await {
                    continue;
                }
                apply_sticky_credential(&agent, &provider, &config, &api_key);
                println!("{}", custom_command_line(name));
                // The undo stash runs while memory rebuilds; wait before the
                // turn so it records the tree ahead of any edit.
                let stash = history.push_before_turn(&session.messages, &project_dir);
                refresh_session_memory(
                    &mut session,
                    &agent,
                    &project_dir,
                    &config,
                    Some(&rendered),
                );
                stash.wait();
                session.add_user_message(&rendered);
                match agent
                    .run_turn(&mut session, &provider, &model, &api_key, max_turns)
                    .await
                {
                    Ok(response) => {
                        if !response.is_empty() {
                            println!("\n{}", response);
                        }
                        println!();
                    }
                    Err(e) => eprintln!("{} {}", "Error:".red().bold(), e),
                }
                continue;
            }
            match cmd {
                "/exit" | "/quit" | "/q" => break,
                "/help" | "/h" => {
                    print_slash_help();
                    continue;
                }
                "/new" | "/clear" => {
                    history.clear();
                    session = whycodes_session::session::Session::new(
                        project_dir.clone(),
                        with_project_memory(
                            &Agent::with_agents_md(
                                &agent.system_prompt_for_route(&provider, &model),
                                &project_dir,
                            ),
                            &project_dir,
                            &config,
                            None,
                        ),
                    );
                    println!("{}", new_session_line(&session.title));
                    continue;
                }
                "/rename" => {
                    if rest.is_empty() {
                        println!(
                            "{}",
                            rename_usage_line(&session.title, session.title_source)
                        );
                    } else {
                        session.set_title_manual(rest);
                        if let Ok(db) = open_db()
                            && let Err(err) = db.update_title(&session.id, &session.title)
                        {
                            tracing::warn!(error = %err, "failed to persist session title");
                        }
                        println!("{}", renamed_line(&session.title));
                    }
                    continue;
                }
                "/info" | "/details" => {
                    let i = session.info();
                    // The provider's own counts when it reported any; the
                    // character heuristic only otherwise, and labelled as an
                    // estimate. They are different measurements and printing
                    // them the same way would suggest they are not.
                    let tokens = session_token_label(
                        session.usage.is_empty(),
                        session.token_count(),
                        session.usage.input_tokens,
                        session.usage.output_tokens,
                        session.usage.total(),
                    );
                    println!("Title: {} ({:?})", i.title.cyan(), session.title_source);
                    println!(
                        "ID: {} | Messages: {} | {} | Agent: {} | {}/{}",
                        i.id, i.message_count, tokens, agent_name, provider, model
                    );
                    if let Some(read) = session.usage.cache_read_input_tokens {
                        println!(
                            "  Cache: {} read | {} written",
                            read,
                            session.usage.cache_creation_input_tokens.unwrap_or(0)
                        );
                    }
                    println!("  Edits: {}", session.edit_stats.label());
                    println!(
                        "  Created: {} | Project: {}",
                        i.created_at.format("%Y-%m-%d %H:%M:%S"),
                        project_dir.display()
                    );
                    continue;
                }
                "/init" => {
                    match run_init_agents_md(&project_dir, &agent, &provider, &model, &api_key)
                        .await
                    {
                        Ok(path) => println!("{}", init_wrote_line(&path)),
                        Err(e) => eprintln!("{}", init_failed_line(&e.to_string())),
                    }
                    // Reload system prompt with new AGENTS.md + memory
                    session.set_system_prompt(&with_project_memory(
                        &Agent::with_agents_md(
                            &agent.system_prompt_for_route(&provider, &model),
                            &project_dir,
                        ),
                        &project_dir,
                        &config,
                        None,
                    ));
                    continue;
                }
                "/undo" => {
                    if let Some(undone) = history.undo(&session.messages, &project_dir) {
                        session.set_messages(undone.messages);
                        println!("{}", undid_turn_line(session.messages.len()));
                        print_files_note(undone.files_note);
                    } else if let Some(depth) = history.exhausted_depth() {
                        println!("{}", nothing_older_to_undo_line(depth));
                    } else if session.undo_last_turn() > 0 {
                        println!("{}", undid_turn_line(session.messages.len()));
                    } else {
                        println!("{}", nothing_to_undo_line());
                    }
                    continue;
                }
                "/redo" => {
                    if let Some(redone) = history.redo(&session.messages, &project_dir) {
                        session.set_messages(redone.messages);
                        println!("{}", redid_turn_line(session.messages.len()));
                        print_files_note(redone.files_note);
                    } else {
                        println!("{}", nothing_to_redo_line());
                    }
                    continue;
                }
                "/branch" => {
                    println!("{}", repl_branch(&mut session, rest));
                    persist_branch_change(&session);
                    continue;
                }
                "/tree" => {
                    let (out, switched) = repl_tree(&mut session, rest);
                    println!("{out}");
                    if switched {
                        // Undo snapshots belong to the old path.
                        history = whycodes_session::SessionHistory::new();
                        persist_branch_change(&session);
                    }
                    continue;
                }
                "/share" | "/export" => {
                    match session.export_share() {
                        Ok(path) => println!("{}", session_exported_line(&path)),
                        Err(e) => eprintln!("{}", export_failed_line(&e.to_string())),
                    }
                    continue;
                }
                "/fresh" => {
                    agent.skip_prompt_cache_next();
                    println!("{}", skip_prompt_cache_line());
                    continue;
                }
                "/btw" => {
                    let q = rest.trim();
                    if q.is_empty() {
                        println!("Usage: /btw <question>");
                        continue;
                    }
                    if !ensure_api_key(&mut api_key, &provider, &config).await {
                        continue;
                    }
                    apply_sticky_credential(&agent, &provider, &config, &api_key);
                    match agent
                        .run_side_turn(&session, &provider, &model, &api_key, q)
                        .await
                    {
                        Ok(answer) => println!("{answer}"),
                        Err(e) => eprintln!("{} {e}", "✗".red()),
                    }
                    continue;
                }
                "/compact" | "/summarize" => {
                    if session.messages.is_empty() {
                        println!("{}", nothing_to_compact_line());
                        continue;
                    }
                    let note = rest.trim();
                    println!("{}", compacting_line());
                    let outcome = agent
                        .compact_session(
                            &mut session,
                            &provider,
                            &model,
                            &api_key,
                            if note.is_empty() { None } else { Some(note) },
                        )
                        .await;
                    println!(
                        "{}",
                        compact_ok_line(
                            outcome.messages_before,
                            outcome.messages_after,
                            outcome.tokens_before,
                            outcome.tokens_after,
                        )
                    );
                    if let Some(last) = session.messages.last()
                        && let Some(text) = last.content.as_text()
                        && whycodes_session::is_compact_summary_text(text)
                    {
                        println!("{}", whycodes_session::compact_summary_display_text(text));
                    }
                    continue;
                }
                "/diff" => {
                    let status = std::process::Command::new("git")
                        .args(["status", "--short", "--branch"])
                        .current_dir(&project_dir)
                        .output();
                    match status {
                        Ok(o) if o.status.success() => {
                            println!("{}", "Diff".bold());
                            print!("{}", String::from_utf8_lossy(&o.stdout));
                            if let Ok(d) = std::process::Command::new("git")
                                .args(["diff", "--stat", "HEAD"])
                                .current_dir(&project_dir)
                                .output()
                            {
                                let s = String::from_utf8_lossy(&d.stdout);
                                if !s.trim().is_empty() {
                                    println!("{}", s);
                                }
                            }
                        }
                        Ok(o) => eprintln!(
                            "{}",
                            git_status_failed_line(String::from_utf8_lossy(&o.stderr).trim())
                        ),
                        Err(e) => eprintln!("{}", git_unavailable_line(&e.to_string())),
                    }
                    continue;
                }
                "/slop" => {
                    let base = if rest.is_empty() { None } else { Some(rest) };
                    print!("{}", slop_report_text(&project_dir, base, &config));
                    continue;
                }
                "/cost" | "/usage" => {
                    let u = &session.usage;
                    println!("{}", "Cost / usage".bold());
                    println!(
                        "{}",
                        session_cost_line(
                            u.is_empty(),
                            session.token_count(),
                            u.input_tokens,
                            u.output_tokens,
                            u.total(),
                            agent.sticky_credential().as_deref(),
                        )
                    );
                    continue;
                }
                "/stats" => {
                    let todos = whycodes_core::todo::load_todos(&project_dir, Some(&session.id));
                    println!(
                        "{}",
                        whycodes_session::stats_report(&session, &todos, chrono::Utc::now())
                    );
                    continue;
                }
                "/context" => {
                    for line in context_report_lines(
                        session.messages.len(),
                        session.token_count(),
                        config.session.compaction_threshold,
                        &config.session.compaction_llm,
                        &config.session.tool_profile,
                    ) {
                        println!("{line}");
                    }
                    continue;
                }
                "/doctor" => {
                    let key_ok = !api_key.is_empty()
                        || !whycodes_llm::provider_requires_api_key(&provider, Some(&config));
                    for line in doctor_report_lines(
                        &provider,
                        &model,
                        &project_dir.display().to_string(),
                        doctor_api_key_status(key_ok, api_key.is_empty()),
                        &config.security.sandbox,
                        config.security.sandbox_network,
                        &config.session.tool_profile,
                    ) {
                        println!("{line}");
                    }
                    continue;
                }
                "/sessions" => {
                    if let Err(err) = super::session::cmd_session(&SessionCmd::List).await {
                        eprintln!("{} {}", "✗".red(), err);
                    }
                    continue;
                }
                "/resume" | "/continue" => {
                    let want = match resume_slash_want(cmd, rest) {
                        ResumeSlash::Id(id) => id,
                        ResumeSlash::List => {
                            // /resume with no id → list, same as /sessions
                            if let Err(err) = super::session::cmd_session(&SessionCmd::List).await {
                                eprintln!("{} {}", "✗".red(), err);
                            }
                            println!("{}", "Tip: /resume <id> or /continue (latest)".dimmed());
                            continue;
                        }
                    };
                    match resume_session_into(&mut session, &want, false) {
                        Ok(true) => {
                            history.clear();
                            println!(
                                "{}",
                                resumed_line(&session.title, &session.id, session.messages.len())
                            );
                        }
                        Ok(false) => {
                            eprintln!("{} Session not found.", "✗".red());
                        }
                        Err(e) => eprintln!("{} Resume failed: {e}", "✗".red()),
                    }
                    continue;
                }
                "/models" => {
                    note_slash_listing(super::provider::cmd_model(&ModelCmd::List).await);
                    println!("Current: {}/{}", provider.cyan(), model.cyan());
                    if !rest.is_empty() {
                        match parse_models_slash(rest) {
                            ModelsSlash::ProviderModel(p, m) => {
                                whycodes_llm::oauth_refresh::unregister(&provider);
                                provider = p;
                                model = m;
                                api_key = get_api_key(&provider, &config).await.unwrap_or_default();
                                apply_sticky_credential(&agent, &provider, &config, &api_key);
                                agent.set_route(&provider, &model);
                                refresh_session_memory(
                                    &mut session,
                                    &agent,
                                    &project_dir,
                                    &config,
                                    None,
                                );
                                println!("{}", switched_model_line(&provider, &model));
                                maybe_inject_test_llm(&mut agent, &provider);
                            }
                            ModelsSlash::ModelOnly(m) => {
                                model = m;
                                agent.set_route(&provider, &model);
                                refresh_session_memory(
                                    &mut session,
                                    &agent,
                                    &project_dir,
                                    &config,
                                    None,
                                );
                                println!("{}", model_set_line(&model));
                            }
                        }
                    }
                    continue;
                }
                "/effort" => {
                    match parse_effort_slash(rest) {
                        EffortSlash::Show => {
                            let current = config
                                .session
                                .reasoning_effort
                                .as_deref()
                                .unwrap_or("medium (default)");
                            println!("Reasoning effort: {}", current.cyan());
                            println!("Set with /effort low|medium|high|xhigh");
                        }
                        EffortSlash::Set(parsed) => {
                            let resolved = whycodes_llm::ThinkingConfig::resolve_effort(
                                &provider,
                                &model,
                                Some(parsed.as_str()),
                            );
                            match resolved {
                                Some(level) => {
                                    let value = level.as_str().to_string();
                                    config.session.reasoning_effort = Some(value.clone());
                                    agent.set_reasoning_effort(Some(value.clone()));
                                    if let Err(e) = Config::update_global(&mut |global| {
                                        global.session.reasoning_effort = Some(value.clone());
                                    }) {
                                        eprintln!("{} Could not persist: {e}", "✗".red());
                                    }
                                    println!(
                                        "{} Reasoning effort → {}",
                                        "✓".green(),
                                        level.label().cyan()
                                    );
                                }
                                None => {
                                    println!("{}", effort_no_levels_line());
                                }
                            }
                        }
                        EffortSlash::Unknown => {
                            eprintln!("{}", effort_unknown_line(rest));
                        }
                    }
                    continue;
                }
                "/agent" | "/agents" => {
                    if rest.is_empty() {
                        note_slash_listing(super::provider::cmd_agent(None).await);
                        println!("Current agent: {}", agent_name.cyan());
                    } else {
                        match switch_agent(rest, &config, &project_dir, &provider, &model) {
                            Ok((name, new_agent, prompt)) => {
                                agent_name = name;
                                agent = new_agent;
                                maybe_inject_test_llm(&mut agent, &provider);
                                session.set_system_prompt(&prompt);
                                println!("{}", switched_agent_line(&agent_name));
                            }
                            Err(e) => eprintln!("{} {}", "✗".red(), e),
                        }
                    }
                    continue;
                }
                "/connect" => {
                    // Re-load config + env in case user set a key in another shell
                    if let Ok(cfg) = Config::load() {
                        config = cfg;
                    }
                    if let Some(k) = get_api_key(&provider, &config).await {
                        api_key = k;
                        apply_sticky_credential(&agent, &provider, &config, &api_key);
                        println!(
                            "{}",
                            api_key_loaded_line(&provider, &masked_api_key_prefix(&api_key))
                        );
                    } else {
                        for line in connect_missing_key_lines(
                            &provider,
                            whycodes_auth::providers::supports_oauth(&provider),
                        ) {
                            println!("{line}");
                        }
                        note_slash_listing(super::provider::cmd_provider(&ProviderCmd::List).await);
                    }
                    continue;
                }
                "/login" => {
                    let arg = rest.trim();
                    if arg.is_empty() {
                        println!("{}", "Subscription sign-in (OAuth):".bold());
                        if let Ok(dir) = Config::data_dir() {
                            let store = whycodes_auth::TokenStore::new(&dir);
                            for name in whycodes_auth::oauth_providers() {
                                let label = whycodes_auth::providers::spec_for(&name)
                                    .map(|s| s.label)
                                    .unwrap_or_else(|_| name.clone());
                                let status = login_connected_label(
                                    store.get(&name).ok().flatten().is_some(),
                                );
                                println!(
                                    "  {} {} — {}",
                                    format!("{name:<15}").cyan(),
                                    label,
                                    status
                                );
                            }
                        }
                        println!(
                            "\nSign in: {}  ·  CLI: {}",
                            "/login <provider>".cyan(),
                            "whycodes auth login <provider>".cyan()
                        );
                    } else if whycodes_auth::providers::supports_oauth(arg) {
                        if let Err(e) = super::auth::cmd_auth(
                            &project_dir,
                            &AuthCmd::Login {
                                provider: arg.to_string(),
                                no_browser: false,
                            },
                        )
                        .await
                        {
                            eprintln!("{} {e}", "sign-in failed:".red());
                        }
                        if arg == provider.as_str()
                            && let Some(k) = get_api_key(&provider, &config).await
                        {
                            api_key = k;
                            apply_sticky_credential(&agent, &provider, &config, &api_key);
                        }
                    } else {
                        println!("{}", oauth_unavailable_line(arg, &oauth_provider_list()));
                    }
                    continue;
                }
                "/thinking" => {
                    show_thinking = !show_thinking;
                    println!(
                        "Thinking display: {}",
                        thinking_display_label(show_thinking)
                    );
                    continue;
                }
                "/themes" => {
                    let names: Vec<&str> = whycodes_tui::theme::ThemeName::ALL
                        .iter()
                        .map(|t| t.name())
                        .collect();
                    println!("{} Themes (TUI), {}:", "🎨".bold(), names.len());
                    println!("  {}", names.join(", "));
                    println!("{}", themes_set_hint(names[0]));
                    continue;
                }
                "/tools" => {
                    let tools =
                        whycodes_tools::ToolExecutor::new().get_definitions(&agent.info.permission);
                    println!("{}", tools_list_header(tools.len()));
                    for t in tools.iter() {
                        println!("  {} — {}", t.name.cyan(), t.description);
                    }
                    continue;
                }
                "/remember" => {
                    if rest.is_empty() {
                        println!("Usage: /remember <text to store>");
                    } else {
                        match whycodes_memory::MemoryService::open(
                            &project_dir,
                            Config::data_dir().unwrap_or_else(|_| PathBuf::from(".")),
                            memory_settings(&config),
                        ) {
                            Ok(svc) => match svc.remember(rest, Some(&session.id)) {
                                Ok(id) => {
                                    println!("{}", remembered_line(&id, rest));
                                    // Asked for by hand: the next message sees it.
                                    refresh_session_memory(
                                        &mut session,
                                        &agent,
                                        &project_dir,
                                        &config,
                                        None,
                                    );
                                }
                                Err(e) => eprintln!("{} {e}", "✗".red()),
                            },
                            Err(e) => eprintln!("{} {e}", "✗".red()),
                        }
                    }
                    continue;
                }
                "/memory" => {
                    match whycodes_memory::MemoryService::open(
                        &project_dir,
                        Config::data_dir().unwrap_or_else(|_| PathBuf::from(".")),
                        memory_settings(&config),
                    ) {
                        Ok(svc) => {
                            let n = svc.list(1000).map(|r| r.len()).unwrap_or(0);
                            println!(
                                "{}",
                                repl_memory_status(
                                    config.memory.enabled,
                                    n,
                                    svc.memory_md_path().display()
                                )
                            );
                            println!("  project_key={}", svc.project_key.dimmed());
                            println!("  CLI: whycodes memory list|search|add|delete|clear");
                            if let Ok(rows) = svc.list(10) {
                                for r in rows {
                                    println!(
                                        "  · {}  {}",
                                        r.id.chars().take(8).collect::<String>().dimmed(),
                                        r.text
                                    );
                                }
                            }
                        }
                        Err(e) => eprintln!("{} {e}", "✗".red()),
                    }
                    continue;
                }
                other => {
                    println!("{}", unknown_slash_line(other));
                    continue;
                }
            }
        }

        // Expand @file references
        let expanded = expand_user_input(&input, &project_dir);

        if !ensure_api_key(&mut api_key, &provider, &config).await {
            continue;
        }
        apply_sticky_credential(&agent, &provider, &config, &api_key);

        // The undo stash runs while memory rebuilds; wait before the turn so
        // it records the tree ahead of any edit.
        let stash = history.push_before_turn(&session.messages, &project_dir);
        refresh_session_memory(&mut session, &agent, &project_dir, &config, Some(&expanded));
        stash.wait();
        session.add_user_message(&expanded);
        if config.session.auto_title {
            let seed = session
                .first_user_text()
                .unwrap_or_else(|| expanded.clone());
            // bool: whether the title changed (not a Result).
            session.apply_heuristic_title(&seed);
        }
        match agent
            .run_turn(&mut session, &provider, &model, &api_key, max_turns)
            .await
        {
            Ok(response) => {
                if config.session.auto_title {
                    agent
                        .maybe_refine_title(
                            &mut session,
                            &provider,
                            &model,
                            &api_key,
                            config.session.title_model.as_deref(),
                        )
                        .await;
                }
                if !response.is_empty() {
                    println!("\n{}", response);
                }
                // Retain is spawned inside Agent::run_turn (async; best-effort).
                println!();
                // Persist session best-effort (success)
                if let Ok(db) = open_db() {
                    if let Err(err) = session.save_to_db(&db) {
                        tracing::warn!(error = %err, "failed to persist session");
                    } else {
                        whycodes_core::logging::emit_sid(
                            "session",
                            "info",
                            "session.persist",
                            Some(session.id.as_str()),
                            Some(serde_json::json!({
                                "reason": "ok",
                                "messages": session.messages.len(),
                                "title": session.title,
                            })),
                        );
                    }
                }
            }
            Err(e) => {
                eprintln!("{} {}", "Error:".red().bold(), e);
                whycodes_core::logging::emit_sid(
                    "cli",
                    "error",
                    "turn.error",
                    Some(session.id.as_str()),
                    Some(serde_json::json!({ "error": e.to_string() })),
                );
                // Persist even on error so a crash mid-debug still has history.
                persist_session(&session);
            }
        }
    }
    // Final flush + exit summary (same shape as the TUI exit path).
    persist_session(&session);
    let model_label = format!("{provider}/{model}");
    print!(
        "{}",
        session.format_exit_summary(session_started.elapsed(), &model_label, "whycodes")
    );
    Ok(())
}

pub(crate) async fn run_init_agents_md(
    project_dir: &std::path::Path,
    agent: &Agent,
    provider: &str,
    model: &str,
    api_key: &str,
) -> anyhow::Result<String> {
    let agents_path = project_dir.join("AGENTS.md");
    let existing = std::fs::read_to_string(&agents_path).unwrap_or_default();

    // Quick project snapshot for the prompt
    let mut snapshot = String::new();
    if let Ok(entries) = std::fs::read_dir(project_dir) {
        let mut names: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        snapshot.push_str("Top-level entries:\n");
        for n in names.iter().take(40) {
            snapshot.push_str(&format!("- {}\n", n));
        }
    }
    for marker in [
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "go.mod",
        "README.md",
    ] {
        let p = project_dir.join(marker);
        if let Ok(c) = std::fs::read_to_string(&p) {
            let preview: String = c.chars().take(2000).collect();
            snapshot.push_str(&format!("\n## {}\n```\n{}\n```\n", marker, preview));
        }
    }

    let prompt = format!(
        "Create or update an AGENTS.md file for this project. \
         AGENTS.md gives coding agents project-specific instructions \
         (build/test commands, conventions, architecture notes).\n\n\
         Project path: {}\n\n{}\n\n\
         Existing AGENTS.md (may be empty):\n```\n{}\n```\n\n\
         Write a complete AGENTS.md in Markdown. Output ONLY the file contents, no fence.",
        project_dir.display(),
        snapshot,
        existing
    );

    let mut tmp = whycodes_session::session::Session::new(
        project_dir.to_path_buf(),
        "You write clear AGENTS.md project instruction files.".to_string(),
    );
    tmp.add_user_message(&prompt);
    let content = agent
        .run_turn(&mut tmp, provider, model, api_key, Some(5))
        .await
        .map_err(|e| anyhow::anyhow!("{}", e))?;

    let content = strip_agents_fence(&content);

    if content.is_empty() {
        anyhow::bail!("Model returned empty AGENTS.md");
    }

    std::fs::write(&agents_path, format!("{}\n", content))?;
    Ok(agents_path.display().to_string())
}

/// Longest `generate` waits after its turns for local memory work to finish.
const GENERATE_MEMORY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// `generate` — Non-interactive code generation (supports `--format` for CI).
pub(crate) async fn cmd_generate(
    cli: &Cli,
    prompts: &[String],
    max_turns: Option<usize>,
    jobs: usize,
    format: OutputFormat,
    approve_tools: bool,
    atif: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    let result = generate_prompts(cli, prompts, max_turns, jobs, format, approve_tools, atif).await;
    // Post-turn memory work runs on spawned tasks; returning drops the runtime
    // and would cancel it halfway.
    whycodes_agent::memory_retain::finish_post_turn_retain(GENERATE_MEMORY_WAIT).await;
    result
}

async fn generate_prompts(
    cli: &Cli,
    prompts: &[String],
    max_turns: Option<usize>,
    jobs: usize,
    format: OutputFormat,
    approve_tools: bool,
    atif: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    if let Some(flag) = resume_flag_used(cli) {
        return emit_headless_setup_error(format, &generate_resume_message(flag));
    }
    if atif.is_some() && should_fan_out(prompts) {
        return emit_headless_setup_error(
            format,
            "--atif-trajectory records one run; give one prompt, not several",
        );
    }
    let project_dir = resolve_dir(cli);
    let mut config = Config::load_layered(&project_dir)
        .or_else(|_| Config::load_or_create())
        .unwrap_or_default();
    if cli.no_memory {
        config.memory.enabled = false;
    }
    apply_approval_mode_flag(cli, &mut config);
    // One-shot runs keep the local memory pass but skip the extra model call
    // that extracts facts: it would add a paid request and seconds per run.
    config.memory.retain_llm = false;
    config.load_command_files(&project_dir);
    let provider = resolve_provider(cli, &config);
    let model = resolve_model(cli, &config);
    let agent_name = resolve_agent(cli, &config);

    let api_key = match get_api_key(&provider, &config).await {
        Some(k) => k,
        None if !whycodes_llm::provider_requires_api_key(&provider, Some(&config)) => String::new(),
        None => {
            return emit_headless_setup_error(
                format,
                &missing_api_key_message_for(&provider, Some(&config)),
            );
        }
    };

    if all_prompts_empty(prompts) {
        return emit_headless_setup_error(format, "empty prompt");
    }

    // S5: parallel fan-out. Each prompt gets its own Agent + Session; a
    // semaphore caps concurrency at `jobs`. Per-prompt failures never abort
    // siblings; the process exits non-zero if any prompt failed.
    if should_fan_out(prompts) {
        let mut agent_info = agent_info_for(cli, &config);
        agent_info.permission = config.effective_permission(&agent_info.permission);
        if format.is_structured() {
            hide_question_tool(&mut agent_info);
        }
        return run_generate_parallel(
            prompts,
            &config,
            agent_info,
            &provider,
            &model,
            &agent_name,
            &api_key,
            max_turns,
            time_limit_flag(cli),
            jobs.max(1),
            format,
            &project_dir,
            approve_tools,
        )
        .await;
    }

    let prompt = &prompts[0];

    let mut agent_info = agent_info_for(cli, &config);
    agent_info.permission = config.effective_permission(&agent_info.permission);
    if format.is_structured() {
        hide_question_tool(&mut agent_info);
    }
    let expanded = expand_user_input(prompt, &project_dir);

    // Structured CI formats cannot prompt on stdin. Default is fail-closed
    // (`ask` → deny, stamp `denied:headless`). `--approve-tools` or
    // `session.headless_ask = "allow"` restores auto-approve. Catastrophic
    // shell risk still hard-blocks regardless.
    let file_index = whycodes_index::WorkspaceIndex::start(
        whycodes_index::WorkspaceIndex::project_roots(&project_dir),
    );
    let mut agent = Agent::new(agent_info)
        .with_config(&config)
        .with_file_index(file_index)
        .with_mcp(&config)
        .await;
    agent.set_route(&provider, &model);
    agent.background_registry().keep_jobs_on_exit();
    apply_sticky_credential(&agent, &provider, &config, &api_key);
    maybe_inject_test_llm(&mut agent, &provider);
    agent.set_time_limit(time_limit_flag(cli));
    let system_prompt = with_project_memory(
        &Agent::with_agents_md(
            &agent.system_prompt_for_route(&provider, &model),
            &project_dir,
        ),
        &project_dir,
        &config,
        Some(&expanded),
    );
    let system_prompt = if format.is_structured() {
        agent = apply_structured_permission_policy(agent, &config, approve_tools);
        with_non_interactive_note(system_prompt)
    } else {
        system_prompt
    };

    let mut session = whycodes_session::session::Session::new(project_dir.clone(), system_prompt);

    if format == OutputFormat::Text {
        println!(
            "{} Generating with {}/{}...",
            "⚡".bold(),
            provider.dimmed(),
            model.dimmed()
        );
    }

    session.add_user_message(&expanded);

    let result = run_headless_turn(
        &agent,
        &mut session,
        &provider,
        &model,
        &api_key,
        &agent_name,
        max_turns,
        format,
        atif,
    )
    .await;
    report_kept_jobs(&agent);
    result
}

/// `generate --time-limit`, when given.
pub(crate) fn time_limit_flag(cli: &Cli) -> Option<std::time::Duration> {
    match &cli.command {
        Some(Commands::Generate { time_limit, .. }) => {
            time_limit.map(std::time::Duration::from_secs)
        }
        _ => None,
    }
}

/// Name the background jobs a one-shot run leaves running (stderr, so the
/// structured formats keep stdout to themselves).
fn report_kept_jobs(agent: &Agent) {
    if let Some(notice) = agent.background_registry().kept_jobs_notice() {
        eprintln!("{notice}");
    }
}

/// The first of `--continue` / `--resume` / `--fork` set on the command line.
pub(crate) fn resume_flag_used(cli: &Cli) -> Option<&'static str> {
    if cli.continue_session {
        Some("--continue")
    } else if cli.resume.is_some() {
        Some("--resume")
    } else if cli.fork_session {
        Some("--fork")
    } else {
        None
    }
}

/// `generate` runs one unsaved session, so it cannot pick up a saved one.
/// Saying so beats running a fresh session the caller thinks is continued.
pub(crate) fn generate_resume_message(flag: &str) -> String {
    format!(
        "`generate` runs a new session that is not saved, so {flag} does not apply; \
         continue a saved session with `whycodes --plain {flag}` or in the TUI"
    )
}

pub(crate) fn all_prompts_empty(prompts: &[String]) -> bool {
    prompts.iter().all(|p| p.is_empty())
}

pub(crate) fn should_fan_out(prompts: &[String]) -> bool {
    prompts.len() > 1
}

/// Structured json / stream-json: fail-closed on permission `ask` unless
/// `--approve-tools` or `session.headless_ask = "allow"`.
pub(crate) fn structured_ask_is_fail_closed(config: &Config, approve_tools: bool) -> bool {
    if approve_tools {
        return false;
    }
    !matches!(config.session.headless_ask, Some(HeadlessAskMode::Allow))
}

/// Nobody answers in a structured run: drop `question` from the advertised
/// tools (an auto-picked answer only costs a round-trip and its schema is
/// the largest in the core set). A call that still arrives is auto-answered.
pub(crate) fn hide_question_tool(info: &mut AgentInfo) {
    info.permission
        .denied_tools
        .get_or_insert_with(Vec::new)
        .push("question".into());
}

/// Tell the model a structured run has no one to ask, so it decides and
/// finishes instead of stopping on a clarifying question, and drop the
/// built-in instructions that rely on one.
pub(crate) fn with_non_interactive_note(prompt: String) -> String {
    let prompt = Agent::without_interactive_parts(&prompt);
    format!(
        "{prompt}\n\n# Non-interactive run\nNo one can answer questions or approve a plan during this run. \
         Do not ask the user; make reasonable assumptions, complete the task, then report what you did."
    )
}

pub(crate) fn apply_structured_permission_policy(
    agent: Agent,
    config: &Config,
    approve_tools: bool,
) -> Agent {
    let fail_closed = structured_ask_is_fail_closed(config, approve_tools);
    let agent = if fail_closed {
        agent.with_permission_prompter(Arc::new(AutoDenyPrompter))
    } else {
        agent.with_permission_prompter(Arc::new(AutoApprovePrompter))
    };
    let mut agent = agent.with_question_prompter(Arc::new(whycodes_agent::AutoAnswerPrompter));
    agent.set_fail_closed_ask(fail_closed);
    agent
}

/// S5: run N prompts concurrently, each with its own Agent + Session.
///
/// A semaphore caps in-flight turns at `jobs`. Every prompt always gets a
/// final envelope: `Result` (ok or is_error) for json/stream-json, plain
/// text or an error line for text. One prompt's failure never aborts the
/// others; the process returns Err if any prompt failed.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_generate_parallel(
    prompts: &[String],
    config: &Config,
    agent_info: AgentInfo,
    provider: &str,
    model: &str,
    agent_name: &str,
    api_key: &str,
    max_turns: Option<usize>,
    time_limit: Option<std::time::Duration>,
    jobs: usize,
    format: OutputFormat,
    project_dir: &std::path::Path,
    approve_tools: bool,
) -> anyhow::Result<()> {
    let sem = Arc::new(tokio::sync::Semaphore::new(jobs));
    let structured = format.is_structured();
    let mut handles = Vec::new();

    for prompt in prompts {
        if prompt.is_empty() {
            continue;
        }
        let sem = Arc::clone(&sem);
        let config = config.clone();
        let agent_info = agent_info.clone();
        let provider = provider.to_string();
        let model = model.to_string();
        let agent_name = agent_name.to_string();
        let api_key = api_key.to_string();
        let prompt = prompt.clone();
        let project_dir = project_dir.to_path_buf();

        handles.push(tokio::spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return true;
            };
            run_one_parallel_turn(
                &prompt,
                &config,
                agent_info,
                &provider,
                &model,
                &agent_name,
                &api_key,
                max_turns,
                time_limit,
                format,
                &project_dir,
                structured,
                approve_tools,
            )
            .await
        }));
    }

    let mut outcomes = Vec::new();
    for h in handles {
        outcomes.push(match h.await {
            Ok(failed) => Ok(failed),
            Err(e) => Err(format!("worker panicked: {e}")),
        });
    }
    fold_parallel_joins(outcomes, structured)
}

pub(crate) fn fold_parallel_joins(
    outcomes: impl IntoIterator<Item = Result<bool, String>>,
    structured: bool,
) -> anyhow::Result<()> {
    let mut any_failed = false;
    for outcome in outcomes {
        match outcome {
            Ok(false) => {}
            Ok(true) => any_failed = true,
            Err(msg) => {
                any_failed = true;
                if structured {
                    emit_ci(CiEvent::Error { message: msg });
                } else {
                    eprintln!("{} {}", "Error:".red().bold(), msg);
                }
            }
        }
    }
    if any_failed {
        Err(anyhow::anyhow!("one or more prompts failed"))
    } else {
        Ok(())
    }
}

/// One prompt inside the parallel fan-out. Returns whether it failed.
/// Stdout writes are serialized inside (CiEvent locks stdout per line).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_one_parallel_turn(
    prompt: &str,
    config: &Config,
    agent_info: AgentInfo,
    provider: &str,
    model: &str,
    agent_name: &str,
    api_key: &str,
    max_turns: Option<usize>,
    time_limit: Option<std::time::Duration>,
    format: OutputFormat,
    project_dir: &std::path::Path,
    structured: bool,
    approve_tools: bool,
) -> bool {
    let started = std::time::Instant::now();

    let expanded = expand_user_input(prompt, project_dir);

    let file_index = whycodes_index::WorkspaceIndex::start(
        whycodes_index::WorkspaceIndex::project_roots(project_dir),
    );
    let mut agent = Agent::new(agent_info)
        .with_config(config)
        .with_file_index(file_index)
        .with_mcp(config)
        .await;
    agent.set_route(provider, model);
    agent.set_time_limit(time_limit);
    agent.background_registry().keep_jobs_on_exit();
    apply_sticky_credential(&agent, provider, config, api_key);
    maybe_inject_test_llm(&mut agent, provider);
    let system_prompt = with_project_memory(
        &Agent::with_agents_md(&agent.system_prompt_for_route(provider, model), project_dir),
        project_dir,
        config,
        Some(&expanded),
    );
    let system_prompt = if structured {
        agent = apply_structured_permission_policy(agent, config, approve_tools);
        with_non_interactive_note(system_prompt)
    } else {
        system_prompt
    };

    let mut session =
        whycodes_session::session::Session::new(project_dir.to_path_buf(), system_prompt);
    let session_id = session.id.clone();
    session.add_user_message(&expanded);

    let wrap = |ev: CiEvent| CiEvent::Session {
        session_id: session_id.clone(),
        event: Box::new(ev),
    };

    if format == OutputFormat::StreamJson {
        emit_ci(wrap(CiEvent::Init {
            session_id: session_id.clone(),
            provider: provider.to_string(),
            model: model.to_string(),
            agent: agent_name.to_string(),
            cwd: project_dir.display().to_string(),
        }));
    }

    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel::<TurnEvent>();
    let cancel = new_cancel_flag();
    let stream = format == OutputFormat::StreamJson;
    let sid = session_id.clone();
    let (drain_done, drain) = spawn_event_drain(event_rx, move |ev| {
        if !stream {
            return;
        }
        if let Some(ci) = turn_event_to_ci(ev) {
            emit_ci(CiEvent::Session {
                session_id: sid.clone(),
                event: Box::new(ci),
            });
        }
    });

    let turn_result = agent
        .run_turn_with_events(
            &mut session,
            TurnOpts {
                provider_name: provider,
                model,
                api_key,
                max_turns,
                events: Some(event_tx),
                cancel: Some(cancel),
            },
        )
        .await;
    finish_event_drain(drain_done, drain).await;
    report_kept_jobs(&agent);

    let meta = ResultMeta {
        session_id: session.id.clone(),
        provider: provider.to_string(),
        model: model.to_string(),
        agent: agent_name.to_string(),
        usage: session.usage.clone(),
        duration_ms: started.elapsed().as_millis() as u64,
        slop: format
            .is_structured()
            .then(|| slop_json_for(project_dir, Some(config)))
            .flatten(),
    };

    emit_parallel_outcome(format, turn_result.map_err(|e| e.to_string()), meta, &wrap)
}

pub(crate) fn emit_parallel_outcome(
    format: OutputFormat,
    result: Result<String, String>,
    meta: ResultMeta,
    wrap: &impl Fn(CiEvent) -> CiEvent,
) -> bool {
    match result {
        Ok(response) => {
            match format {
                OutputFormat::Text => {
                    if !response.is_empty() {
                        println!("{response}");
                    }
                }
                OutputFormat::Json => {
                    emit_ci(meta.ok(response));
                }
                OutputFormat::StreamJson => {
                    emit_ci(wrap(meta.ok(response)));
                }
            }
            false
        }
        Err(msg) => {
            log_cli_turn_error(&meta, &msg);
            match format {
                OutputFormat::Text => {
                    eprintln!("{} {}", "Error:".red().bold(), msg);
                }
                OutputFormat::Json => {
                    emit_ci(meta.err(&msg));
                }
                OutputFormat::StreamJson => {
                    if is_cancel_message(&msg) {
                        emit_ci(wrap(CiEvent::Cancelled));
                    } else {
                        emit_ci(wrap(CiEvent::Error {
                            message: msg.clone(),
                        }));
                    }
                    emit_ci(wrap(meta.err(&msg)));
                }
            }
            true
        }
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
