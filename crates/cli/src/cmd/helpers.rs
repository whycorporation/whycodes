//! Shared CLI helpers used by command bodies and tests.
use crate::Cli;
use colored::*;
#[cfg(test)]
use std::collections::VecDeque;
use std::path::PathBuf;
#[cfg(test)]
use std::sync::Mutex;
use whycodes_agent::agent::Agent;
use whycodes_agent::events::{TurnEvent, TurnOpts, new_cancel_flag};
use whycodes_config::Config;
use whycodes_core::types::{AgentInfo, AgentMode, ModelConfig, PermissionSet};
use whycodes_protocol::{CiEvent, OutputFormat, ResultMeta};

/// Serializes tests that mutate process-global env (`WHYCODES_HOME`, …).
/// Shared across `tests.rs`, `slop_tests`, and `mod_tests` so two IsolatedHome
/// guards cannot race on the same `config.toml`.
#[cfg(test)]
pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Point `WHYCODES_HOME` at a temp dir until dropped.
///
/// Clippy `await_holding_lock` does not fire on a field of this type, so
/// `#[tokio::test]` bodies can keep the env isolation for the whole await.
#[cfg(test)]
pub(crate) struct IsolatedHome {
    _guard: std::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    prev: Option<std::ffi::OsString>,
    prev_lane: Option<std::ffi::OsString>,
}

#[cfg(test)]
impl IsolatedHome {
    pub(crate) fn new() -> Self {
        let guard = lock_env();
        let dir = tempfile::tempdir().expect("tempdir");
        let prev = std::env::var_os("WHYCODES_HOME");
        let prev_lane = std::env::var_os("WHYCODES_CREDENTIAL_LANE");
        unsafe { std::env::set_var("WHYCODES_HOME", dir.path()) };
        unsafe { std::env::set_var("WHYCODES_CREDENTIAL_LANE", "interactive") };
        Self {
            _guard: guard,
            _dir: dir,
            prev,
            prev_lane,
        }
    }

    pub(crate) fn dir(&self) -> &std::path::Path {
        self._dir.path()
    }
}

#[cfg(test)]
impl Drop for IsolatedHome {
    fn drop(&mut self) {
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var("WHYCODES_HOME", v),
                None => std::env::remove_var("WHYCODES_HOME"),
            }
            match &self.prev_lane {
                Some(v) => std::env::set_var("WHYCODES_CREDENTIAL_LANE", v),
                None => std::env::remove_var("WHYCODES_CREDENTIAL_LANE"),
            }
        }
    }
}

pub(crate) fn cmd_completions(shell: clap_complete::Shell) -> anyhow::Result<()> {
    use std::io::Write;
    let script = completion_script(shell);
    Ok(std::io::stdout().write_all(&script)?)
}

/// The completion script for `shell`, built in memory with each dynamic
/// value list read once. The bash, zsh and fish generators write thousands
/// of small pieces (one system call per line on a line-buffered stdout) and
/// ask for the global flags' values once per subcommand; together that was
/// about 400 ms for bash on Windows, paid on every shell start that
/// evaluates the script.
pub(crate) fn completion_script(shell: clap_complete::Shell) -> Vec<u8> {
    use clap::CommandFactory;
    let mut script = Vec::new();
    super::complete::with_value_cache(|| {
        clap_complete::generate(shell, &mut Cli::command(), "whycodes", &mut script);
    });
    script
}

// ────────────────────────────────────────────────────────────────────────
// Resolve helpers
// ────────────────────────────────────────────────────────────────────────

pub(crate) fn resolve_provider(cli: &Cli, config: &Config) -> String {
    cli.provider
        .clone()
        .or_else(|| {
            config
                .default_model
                .as_ref()
                .map(|m| m.provider_id.clone())
                .filter(|id| !id.is_empty())
        })
        .or_else(|| config.providers.keys().next().cloned())
        .unwrap_or_else(|| whycodes_config::DEFAULT_PROVIDER.to_string())
}

pub(crate) fn resolve_model(cli: &Cli, config: &Config) -> String {
    cli.model.clone().unwrap_or_else(|| {
        config
            .default_model
            .as_ref()
            .map(|m| m.model_id.clone())
            .unwrap_or_else(|| whycodes_config::DEFAULT_MODEL_ID.to_string())
    })
}

pub(crate) fn resolve_agent(cli: &Cli, config: &Config) -> String {
    cli.agent_flag
        .clone()
        .unwrap_or_else(|| config.default_agent.clone())
}

/// The prompt argument that means "read the prompt from standard input"
/// (`git diff | whycodes generate -`).
pub(crate) const STDIN_PROMPT: &str = "-";

/// Everything on standard input, for [`stdin_prompts`].
pub(crate) fn read_stdin() -> std::io::Result<String> {
    std::io::read_to_string(std::io::stdin())
}

/// `prompts` with a [`STDIN_PROMPT`] entry replaced by what `read` returns.
/// Standard input is read once, and only when a prompt asks for it.
pub(crate) fn stdin_prompts(
    prompts: &[String],
    read: impl FnOnce() -> std::io::Result<String>,
) -> anyhow::Result<Vec<String>> {
    let wanted = prompts.iter().filter(|p| *p == STDIN_PROMPT).count();
    if wanted == 0 {
        return Ok(prompts.to_vec());
    }
    if wanted > 1 {
        anyhow::bail!("`-` reads the prompt from stdin and can be given once");
    }
    let text = read().map_err(|e| anyhow::anyhow!("reading the prompt from stdin: {e}"))?;
    let text = text.trim();
    if text.is_empty() {
        anyhow::bail!("`-` reads the prompt from stdin, but stdin was empty");
    }
    let fill = |p: &String| {
        if p == STDIN_PROMPT {
            text.to_string()
        } else {
            p.clone()
        }
    };
    Ok(prompts.iter().map(fill).collect())
}

pub(crate) fn resolve_dir(cli: &Cli) -> PathBuf {
    match &cli.dir {
        Some(d) if d != "." => PathBuf::from(d),
        _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    }
}

/// Resolve the credential for `provider`: env var → config `api_key` →
/// OAuth token store (`whycodes auth login`), refreshing the token when it
/// is near expiry. Env and config win so a stored subscription login never
/// overrides an explicit key.
pub(crate) async fn get_api_key(provider: &str, config: &Config) -> Option<String> {
    if let Some(key) = key_from_env_and_config(provider, config, |k| std::env::var(k).ok()) {
        whycodes_llm::oauth_refresh::unregister(provider);
        return Some(key);
    }
    // OAuth subscription login (`whycodes auth login <provider>`).
    if whycodes_auth::providers::supports_oauth(provider)
        && let Ok(data_dir) = Config::data_dir()
        && let Some(token) = whycodes_auth::providers::access_token(provider, &data_dir).await
    {
        // A 401 on this credential may trigger one forced refresh + retry.
        whycodes_llm::oauth_refresh::register(provider, data_dir);
        return Some(token);
    }
    None
}

pub(crate) fn key_from_env_and_config(
    provider: &str,
    config: &Config,
    env: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    if let Some(key) = credential_candidates(provider, config, &env)
        .into_iter()
        .next()
        .map(|c| c.secret)
    {
        return Some(key);
    }
    // openai: empty OPENAI_API_KEY still wins over a missing config key.
    if provider == "openai" {
        return env("OPENAI_API_KEY");
    }
    None
}

/// Named credentials for one provider, secrets never logged.
#[derive(Debug, Clone)]
pub(crate) struct NamedCredential {
    pub name: String,
    pub secret: String,
}

pub(crate) fn credential_candidates(
    provider: &str,
    config: &Config,
    env: impl Fn(&str) -> Option<String>,
) -> Vec<NamedCredential> {
    let ci = whycodes_core::types::process_is_ci_from(&env);
    credential_candidates_for_lane(provider, config, env, ci)
}

pub(crate) fn credential_candidates_for_lane(
    provider: &str,
    config: &Config,
    env: impl Fn(&str) -> Option<String>,
    ci: bool,
) -> Vec<NamedCredential> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let creds = config
        .get_provider(provider)
        .map(|p| p.credentials.clone())
        .unwrap_or_default();
    for name in creds.names_for_lane(ci) {
        let var = creds.env_var_for(&name, provider);
        if let Some(secret) = env(&var).filter(|k| !k.is_empty())
            && seen.insert(secret.clone())
        {
            out.push(NamedCredential {
                name: name.clone(),
                secret,
            });
        }
    }
    if let Some(pc) = config.get_provider(provider)
        && let Some(key) = &pc.api_key
        && !key.is_empty()
        && seen.insert(key.clone())
    {
        out.push(NamedCredential {
            name: "config".into(),
            secret: key.clone(),
        });
    }
    let env_var = provider_env_var(provider);
    if let Some(secret) = env(&env_var).filter(|k| !k.is_empty())
        && seen.insert(secret.clone())
    {
        out.insert(
            0,
            NamedCredential {
                name: "default".into(),
                secret,
            },
        );
    }
    if provider == "openai"
        && let Some(secret) = env("OPENAI_API_KEY").filter(|k| !k.is_empty())
        && seen.insert(secret.clone())
    {
        out.push(NamedCredential {
            name: "default".into(),
            secret,
        });
    }
    out
}

pub(crate) fn next_credential_after(
    provider: &str,
    config: &Config,
    current_secret: &str,
) -> Option<NamedCredential> {
    let cands = credential_candidates(provider, config, |k| std::env::var(k).ok());
    let idx = cands.iter().position(|c| c.secret == current_secret)?;
    cands.into_iter().nth(idx + 1)
}

/// Label the session with the named credential that produced `secret`.
pub(crate) fn apply_sticky_credential(
    agent: &Agent,
    provider: &str,
    config: &Config,
    secret: &str,
) {
    if secret.is_empty() {
        return;
    }
    if let Some(c) = credential_candidates(provider, config, |k| std::env::var(k).ok())
        .into_iter()
        .find(|c| c.secret == secret)
    {
        agent.set_sticky_credential(Some(c.name));
    }
    if let Some(next) = next_credential_after(provider, config, secret) {
        tracing::debug!(
            credential = %next.name,
            "next named credential available for failover"
        );
    }
}

pub(crate) fn missing_api_key_message_for(provider: &str, config: Option<&Config>) -> String {
    if !whycodes_llm::provider_requires_api_key(provider, config) {
        return format!(
            "Provider '{provider}' talks to a local host (loopback `base_url` / Ollama). No API key required."
        );
    }
    let oauth_hint = if whycodes_auth::providers::supports_oauth(provider) {
        format!(" Or log in with your subscription: `whycodes auth login {provider}`.")
    } else {
        String::new()
    };
    format!(
        "No API key for provider '{}'. Set {} env var.{}",
        provider,
        provider_env_var(provider),
        oauth_hint
    )
}

pub(crate) fn provider_env_var(provider: &str) -> String {
    format!("{}_API_KEY", provider.to_uppercase())
}

/// True when opening the database failed because there is nothing there yet,
/// as opposed to failing for a reason the user should hear about.
pub(crate) fn is_missing_database(error: &anyhow::Error) -> bool {
    error.chain().any(|e| {
        e.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    })
}

/// Map CLI `--continue` / `--resume` onto a session lookup key.
///
/// `--resume` wins when both are set. Returns `None` when neither flag is used.
pub(crate) fn resolve_resume_want(cli: &Cli) -> Option<String> {
    if let Some(id) = cli
        .resume
        .as_ref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return Some(id.to_string());
    }
    if cli.continue_session {
        return Some(whycodes_tui::RESUME_LATEST.to_string());
    }
    None
}

/// Load `want` into `session`, preserving the current system prompt. With
/// `fork`, continue in a saved copy under a new id (the original is untouched).
///
/// Returns `Ok(true)` when a session was loaded, `Ok(false)` when none matched.
pub(crate) fn resume_session_into(
    session: &mut whycodes_session::session::Session,
    want: &str,
    fork: bool,
) -> anyhow::Result<bool> {
    let db = open_db()?;
    let here = session.project_path.clone();
    let found = whycodes_tui::resolve_and_load_session_in(&db, want, Some(&here));
    let Some(loaded) = found.map_err(|e| anyhow::anyhow!("{e}"))? else {
        return Ok(false);
    };
    let system_prompt = session.system_prompt.clone();
    *session = loaded;
    session.system_prompt = system_prompt;
    // Legacy `New session - …` / placeholder titles: name from first user msg.
    if session.maybe_upgrade_title_from_history() {
        note_backfill_persist(session.save_to_db(&db));
    }
    if fork {
        *session = session.fork();
        session.save_to_db(&db)?;
    }
    Ok(true)
}

/// Persist a title upgraded from history. A write failure is logged, not fatal:
/// the in-memory title is already updated and the next save can retry.
pub(crate) fn note_backfill_persist(result: Result<(), impl std::fmt::Display>) {
    if let Err(err) = result {
        tracing::warn!(error = %err, "failed to persist backfilled session title");
    }
}

/// Save the session after a turn. A failure is logged, not fatal: the history
/// is intact in memory and the next save retries.
pub(crate) fn persist_session(session: &whycodes_session::session::Session) {
    note_session_persist(open_db().and_then(|db| Ok(session.save_to_db(&db)?)));
}

pub(crate) fn note_session_persist(result: anyhow::Result<()>) {
    if let Err(err) = result {
        tracing::warn!(error = %err, "failed to persist session");
    }
}

/// Write one CI event line to stdout. A failed write means the reader went
/// away; the turn's result still decides the exit code, so log it and go on.
pub(crate) fn emit_ci(event: CiEvent) {
    note_ci_emit(event.emit_stdout());
}

pub(crate) fn note_ci_emit(result: std::io::Result<()>) {
    if let Err(err) = result {
        tracing::debug!(error = %err, "failed to write CI event to stdout");
    }
}

pub(crate) fn open_db() -> anyhow::Result<whycodes_storage::db::Database> {
    let data_dir = Config::data_dir().unwrap_or_else(|_| PathBuf::from("."));
    std::fs::create_dir_all(&data_dir)?;
    let db_path = data_dir.join("whycodes.db");
    whycodes_storage::db::Database::open(&db_path.to_string_lossy())
        .map_err(|e| anyhow::anyhow!("Failed to open database: {}", e))
}

pub(crate) fn agent_info_for(cli: &Cli, config: &Config) -> AgentInfo {
    let agent_name = resolve_agent(cli, config);
    let provider = resolve_provider(cli, config);
    let model = resolve_model(cli, config);

    config
        .get_agent(&agent_name)
        .cloned()
        .unwrap_or_else(|| AgentInfo {
            name: "build".to_string(),
            description: "Default build agent".to_string(),
            mode: AgentMode::Primary,
            permission: PermissionSet {
                allowed_tools: None,
                denied_tools: None,
                allow_file_writes: true,
                allow_network: true,
                allow_shell: true,
                allowed_paths: None,
                rules: Default::default(),
            },
            model: Some(ModelConfig {
                model_id: model,
                provider_id: provider,
                max_tokens: None,
                context_window: None,
                temperature: None,
                top_p: None,
                thinking: None,
                supports_tools: Some(true),
                supports_images: None,
            }),
            system_prompt: None,
            temperature: None,
            top_p: None,
        })
}

// ────────────────────────────────────────────────────────────────────────
// Command implementations
// ────────────────────────────────────────────────────────────────────────

/// Refresh API key from env/config/OAuth store; print how to connect if
/// still missing. Returns false if no key is available (caller should not
/// call the LLM).
pub(crate) async fn ensure_api_key(api_key: &mut String, provider: &str, config: &Config) -> bool {
    if !api_key.is_empty() {
        return true;
    }
    if let Some(k) = get_api_key(provider, config).await {
        *api_key = k;
        return true;
    }
    if !whycodes_llm::provider_requires_api_key(provider, Some(config)) {
        return true;
    }
    let env = provider_env_var(provider);
    let oauth_hint = if whycodes_auth::providers::supports_oauth(provider) {
        format!("\n  → whycodes auth login {provider}  (subscription)")
    } else {
        String::new()
    };
    eprintln!(
        "{}\n  {}\n  {}{}\n  {}",
        format!("Setup needed · no API key for `{provider}`")
            .yellow()
            .bold(),
        format!("→ export {env}=…").dimmed(),
        format!("→ whycodes provider add {provider} --api-key <key>").dimmed(),
        oauth_hint.dimmed(),
        "Then /connect and try again.".dimmed(),
    );
    false
}

pub(crate) fn print_slash_help() {
    println!("{}", "Slash commands (OpenCode-compatible):".bold());
    println!("  /help, /h              — Show this help");
    println!("  /exit, /quit, /q       — Exit");
    println!("  /new, /clear           — Start a new session");
    println!("  /rename <name>         — Set session title (locks auto-title)");
    println!("  /init                  — Create/update AGENTS.md for this project");
    println!("  /undo                  — Undo last message + file changes (git)");
    println!("  /redo                  — Redo previously undone turn");
    println!("  /branch [name]         — Mark this point of the conversation as a branch");
    println!("  /tree [n]              — Show the conversation tree; switch to turn n");
    println!("  /share, /export        — Export session JSON");
    println!("  /compact [context]     — Compact conversation (LLM summary)");
    println!("  /summarize             — Alias for /compact");
    println!("  /fresh                 — Skip provider prompt cache on the next turn");
    println!("  /btw <question>        — Side question (not written to session history)");
    println!("  /diff                  — Git status + diff --stat");
    println!("  /context               — Context window breakdown");
    println!("  /review                — AI review of git changes");
    println!("  /security-review       — Security-focused review");
    println!("  /commit                — Draft a git commit");
    println!("  /cost, /usage          — Session token usage");
    println!("  /stats                 — Requests by model, tool calls, subagents, todos");
    println!("  /slop                  — ΔLOC / verbosity / erosion vs git base");
    println!("  /doctor                — Environment diagnostics");
    println!("  /remember <text>       — Save a durable project memory");
    println!("  /memory                — Show memory path and entry count");
    println!("  /sessions              — List saved sessions");
    println!("  /resume [id]           — Resume a session (list if no id)");
    println!("  /continue              — Resume the most recent session");
    println!("  /models [provider/id]  — List or switch models");
    println!("  /effort [low|medium|high|xhigh] — Reasoning effort");
    println!("  /agent [name]          — List or switch agents (build|plan|…)");
    println!("  /connect               — Provider setup help");
    println!("  /login [provider]      — Subscription sign-in (list if none)");
    println!("  /thinking              — Toggle thinking display");
    println!("  /themes                — Theme info");
    println!("  /tools                 — List tools for current agent");
    println!("  /info, /details        — Session info");
    println!();
    println!("{}", "Also:".bold());
    println!("  !cmd                   — Run shell command, add output to chat");
    println!("  @path/to/file          — Include file contents in your message");
    println!("  Custom commands        — .whycodes/commands/*.md or config [commands]");
    println!("  whycodes memory …       — list|search|add|delete|clear|path");
    println!("  whycodes --no-memory    — disable memory for this process");
    println!("  whycodes --plain        — readline REPL instead of TUI");
}

pub(crate) fn split_slash_command(input: &str) -> (&str, &str) {
    let s = input.trim();
    match s.find(char::is_whitespace) {
        Some(i) => (&s[..i], s[i..].trim()),
        None => (s, ""),
    }
}

/// Settings bag for `whycodes-memory` from config (config does not depend on memory).
pub(crate) fn memory_settings(config: &Config) -> whycodes_memory::MemorySettings {
    memory_settings_for(config, None)
}

pub(crate) fn memory_settings_for(
    config: &Config,
    agent_bank: Option<String>,
) -> whycodes_memory::MemorySettings {
    let mut s = whycodes_agent::memory_settings_from_config(config);
    s.agent_bank = agent_bank;
    s
}

/// Best-effort code index on session start (skips if already indexed).
/// A fresh build runs on a background thread so the first turn never waits.
pub(crate) fn maybe_session_auto_index(project_dir: &std::path::Path, config: &Config) {
    let data_dir = Config::data_dir().unwrap_or_else(|_| PathBuf::from("."));
    if whycodes_memory::maybe_auto_index_background(
        project_dir,
        &data_dir,
        &memory_settings(config),
    )
    .is_some()
    {
        println!("{} Indexing code in the background…", "📇".dimmed());
    }
}

pub(crate) fn with_project_memory(
    system_prompt: &str,
    project_dir: &std::path::Path,
    config: &Config,
    query: Option<&str>,
) -> String {
    let data_dir = Config::data_dir().unwrap_or_else(|_| PathBuf::from("."));
    whycodes_memory::apply_memory_prompt(
        system_prompt,
        project_dir,
        &data_dir,
        &memory_settings(config),
        query,
    )
}

/// Rebuild system prompt with AGENTS.md + memory recall for the current query.
pub(crate) fn refresh_session_memory(
    session: &mut whycodes_session::session::Session,
    agent: &Agent,
    project_dir: &std::path::Path,
    config: &Config,
    query: Option<&str>,
) {
    // Trivial chit-chat ("selam", "hi"): recall adds nothing, and a rebuild
    // (AGENTS.md/skills disk walk + SQLite recall scans) would also invalidate
    // the provider prompt-cache prefix. Keep the existing prompt byte-stable;
    // rebuild only if the session has no prompt yet, without the query.
    let query = match query {
        Some(q) if whycodes_agent::is_trivial_title_seed(q) => {
            // No recall either: last turn's must not ride on this message.
            session.turn_context = None;
            if !session.system_prompt.is_empty() {
                return;
            }
            None
        }
        other => other,
    };
    let (provider, model) = agent.route();
    let base = Agent::with_agents_md(&agent.system_prompt_for_route(provider, model), project_dir);
    // Only message-independent text (instructions, AGENTS.md, the MEMORY.md
    // index) goes in the system prompt, so it is byte-stable across turns and
    // the provider keeps the whole history cached. Recall rides on the user
    // message instead.
    let prompt = with_project_memory(&base, project_dir, config, None);
    // A turn of a running conversation keeps the notes index it started with;
    // recall still finds a fact saved since. A model switch (no query) loses
    // the cached prefix anyway.
    let mid_conversation = query.is_some() && !session.messages.is_empty();
    if !(mid_conversation && whycodes_memory::only_index_changed(&session.system_prompt, &prompt)) {
        session.set_system_prompt(&prompt);
    }
    session.turn_context = turn_recall(project_dir, config, query, &session.id);
}

/// Memory recall for this turn's user message; `None` without a query.
/// `session_id`'s own turns are already in context and are not recalled.
fn turn_recall(
    project_dir: &std::path::Path,
    config: &Config,
    query: Option<&str>,
    session_id: &str,
) -> Option<String> {
    let data_dir = Config::data_dir().unwrap_or_else(|_| PathBuf::from("."));
    whycodes_memory::recall_turn_context(
        project_dir,
        &data_dir,
        &memory_settings(config),
        query?,
        Some(session_id),
    )
}

pub(crate) fn open_memory_service(
    cli: &Cli,
    config: &Config,
) -> anyhow::Result<whycodes_memory::MemoryService> {
    let project_dir = resolve_dir(cli);
    let data_dir = Config::data_dir().unwrap_or_else(|_| PathBuf::from("."));
    Ok(whycodes_memory::MemoryService::open(
        project_dir,
        data_dir,
        memory_settings(config),
    )?)
}
pub(crate) fn switch_agent(
    name: &str,
    config: &Config,
    project_dir: &std::path::Path,
    provider: &str,
    model: &str,
) -> anyhow::Result<(String, Agent, String)> {
    let name = name.trim();
    let info = config.get_agent(name).cloned().ok_or_else(|| {
        anyhow::anyhow!(
            "Unknown agent '{}'. Try: build, plan, explore, general, scout",
            name
        )
    })?;
    install_redactor(config);
    let mut agent = Agent::new(info).with_config(config);
    agent.set_route(provider, model);
    let prompt = with_project_memory(
        &Agent::with_agents_md(&agent.system_prompt_for_route(provider, model), project_dir),
        project_dir,
        config,
        None,
    );
    Ok((name.to_string(), agent, prompt))
}

/// When `WHYCODES_TEST_LLM` is set (unit tests only), replace the agent's
/// provider registry with a repeating [`whycodes_llm::ScriptedProvider`]
/// registered under `provider` so REPL / generate turns never hit the network.
pub(crate) fn maybe_inject_test_llm(_agent: &mut Agent, _provider: &str) {
    #[cfg(test)]
    {
        let Ok(text) = std::env::var("WHYCODES_TEST_LLM") else {
            return;
        };
        if text.is_empty() {
            return;
        }
        // Do not invent a provider. A leaked `WHYCODES_TEST_LLM` from a
        // parallel llvm-cov / `--bin whycodes` test used to register
        // `script` as a working backend, so unknown-provider turns
        // returned success and Coverage aborted on `assert!(failed)`.
        if !_agent.has_provider(_provider) {
            return;
        }
        let step = if text == "FAIL" {
            whycodes_llm::ScriptedStep::FailOpen("scripted-fail".into())
        } else {
            whycodes_llm::ScriptedStep::Text(text)
        };
        let mut registry = whycodes_llm::ProviderRegistry::new();
        registry.register(Box::new(whycodes_llm::ScriptedProvider::repeating(
            _provider.to_string(),
            [step],
        )));
        _agent.set_provider_registry(registry);
    }
}

#[cfg(test)]
pub(crate) static TEST_REPL_LINES: Mutex<Option<VecDeque<String>>> = Mutex::new(None);

/// One REPL line. Tests can queue lines via [`install_test_repl_lines`];
/// otherwise this is `stdin.read_line`. `Ok(0)` is EOF.
pub(crate) fn read_repl_line(buf: &mut String) -> std::io::Result<usize> {
    // Tests never read the terminal: without queued lines a prompt sees EOF
    // instead of waiting for whoever ran `cargo test` to type something.
    #[cfg(test)]
    {
        let mut guard = TEST_REPL_LINES.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut().and_then(|q| q.pop_front()) {
            Some(line) => {
                buf.push_str(&line);
                if !buf.ends_with('\n') {
                    buf.push('\n');
                }
                Ok(buf.len())
            }
            None => Ok(0),
        }
    }
    #[cfg(not(test))]
    std::io::stdin().read_line(buf)
}

#[cfg(test)]
pub(crate) fn install_test_repl_lines(lines: impl IntoIterator<Item = impl Into<String>>) {
    let q: VecDeque<String> = lines.into_iter().map(Into::into).collect();
    *TEST_REPL_LINES.lock().unwrap_or_else(|e| e.into_inner()) = Some(q);
}

#[cfg(test)]
pub(crate) fn clear_test_repl_lines() {
    *TEST_REPL_LINES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Max chars inlined per `@file` (matches TUI; keeps prefill bounded).
pub(crate) const AT_FILE_MAX_CHARS: usize = 24_000;

/// Expand `@path` file references and return the full prompt text.
pub(crate) fn expand_user_input(input: &str, project_dir: &std::path::Path) -> String {
    let mut result = String::new();
    let mut rest = input;
    while let Some(at) = rest.find('@') {
        result.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        // path continues until whitespace or end
        let end = after
            .find(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .unwrap_or(after.len());
        let path_str = &after[..end];
        if path_str.is_empty() {
            result.push('@');
            rest = after;
            continue;
        }
        let path = if std::path::Path::new(path_str).is_absolute() {
            std::path::PathBuf::from(path_str)
        } else {
            project_dir.join(path_str)
        };
        match std::fs::read_to_string(&path) {
            Ok(content) => {
                let n = content.chars().count();
                let body = if n <= AT_FILE_MAX_CHARS {
                    content
                } else {
                    let mut t: String = content.chars().take(AT_FILE_MAX_CHARS).collect();
                    t.push_str(&format!(
                        "\n\n[... {} characters omitted from @{} — use the read tool for the rest]",
                        n - AT_FILE_MAX_CHARS,
                        path_str
                    ));
                    t
                };
                result.push_str(&format!(
                    "\n\n--- file: {path_str} ---\n{body}\n--- end file ---\n\n"
                ));
            }
            Err(_missing) => {
                // keep as plain text if file missing
                result.push('@');
                result.push_str(path_str);
            }
        }
        rest = &after[end..];
    }
    result.push_str(rest);
    result
}

pub(crate) fn run_shell_capture(cmd: &str, cwd: &std::path::Path) -> String {
    #[cfg(windows)]
    let output = std::process::Command::new("cmd")
        .args(["/C", cmd])
        .current_dir(cwd)
        .output();
    #[cfg(not(windows))]
    let output = std::process::Command::new("sh")
        .args(["-c", cmd])
        .current_dir(cwd)
        .output();

    match output {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).to_string();
            let err = String::from_utf8_lossy(&o.stderr);
            if !err.is_empty() {
                if !s.is_empty() {
                    s.push('\n');
                }
                s.push_str(&err);
            }
            if s.is_empty() {
                s = format!("(exit {})", o.status.code().unwrap_or(-1));
            }
            s
        }
        Err(e) => format!("Failed to run command: {}", e),
    }
}

/// `/init` — analyze project and write AGENTS.md.
/// Parse `--format` / `--output-format` CLI values.
pub(crate) fn parse_output_format(s: &str) -> Result<OutputFormat, String> {
    s.parse()
}

/// Setup failures before a turn starts (missing key, empty prompt, …).
pub(crate) fn emit_headless_setup_error(format: OutputFormat, message: &str) -> anyhow::Result<()> {
    match format {
        OutputFormat::Text => {
            eprintln!("{} {}", "Error:".red().bold(), message);
            Err(anyhow::anyhow!("{}", message))
        }
        OutputFormat::Json | OutputFormat::StreamJson => {
            emit_ci(CiEvent::Error {
                message: message.to_string(),
            });
            Err(anyhow::anyhow!("{}", message))
        }
    }
}

/// Forward turn events to `on_event` until the turn is over.
///
/// The drain must not wait for the channel to close: an agent without a
/// long-lived sink (headless) parks a clone of the turn sender in its
/// background-job listener, and `schedule` moves one into a delayed task, so
/// the channel can stay open for the life of the process (`generate` hung
/// after every turn that ran bash). [`finish_event_drain`] signals the end;
/// events already queued are still delivered, in order.
pub(crate) fn spawn_event_drain<F>(
    mut event_rx: tokio::sync::mpsc::UnboundedReceiver<TurnEvent>,
    mut on_event: F,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
)
where
    F: FnMut(TurnEvent) + Send + 'static,
{
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<()>();
    let drain = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                ev = event_rx.recv() => match ev {
                    Some(ev) => on_event(ev),
                    None => break,
                },
                _ = &mut done_rx => {
                    while let Ok(ev) = event_rx.try_recv() {
                        on_event(ev);
                    }
                    break;
                }
            }
        }
    });
    (done_tx, drain)
}

/// End a [`spawn_event_drain`] once the turn has returned.
pub(crate) async fn finish_event_drain(
    done: tokio::sync::oneshot::Sender<()>,
    drain: tokio::task::JoinHandle<()>,
) {
    if done.send(()).is_err() {
        tracing::debug!("event drain already finished");
    }
    if let Err(e) = drain.await {
        tracing::debug!(error = %e, "ci event drain skipped");
    }
}

/// Run one agent turn and write stdout according to `format`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_headless_turn(
    agent: &Agent,
    session: &mut whycodes_session::session::Session,
    provider: &str,
    model: &str,
    api_key: &str,
    agent_name: &str,
    max_turns: Option<usize>,
    format: OutputFormat,
    atif: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    let session_id = session.id.clone();
    let recorder = atif.map(|path| {
        let prompt = last_user_text(session);
        std::sync::Arc::new(std::sync::Mutex::new(super::atif::AtifRecorder::new(
            path,
            &session_id,
            model,
            &prompt,
        )))
    });
    let cwd = session.project_path.display().to_string();

    if format == OutputFormat::StreamJson {
        emit_ci(CiEvent::Init {
            session_id: session_id.clone(),
            provider: provider.to_string(),
            model: model.to_string(),
            agent: agent_name.to_string(),
            cwd,
        });
    }

    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel::<TurnEvent>();
    let cancel = new_cancel_flag();

    // Drain TurnEvents → CiEvent while the agent runs.
    let stream = format == OutputFormat::StreamJson;
    let drain_recorder = recorder.clone();
    let (drain_done, drain) = spawn_event_drain(event_rx, move |ev| {
        if let Some(rec) = &drain_recorder {
            lock_recorder(rec).on_event(&ev);
        }
        if !stream {
            return;
        }
        if let Some(ci) = turn_event_to_ci(ev)
            && let Err(e) = ci.emit_stdout()
        {
            tracing::debug!(error = %e, "ci event emit skipped");
        }
    });

    let turn_result = agent
        .run_turn_with_events(
            session,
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
    if let Some(rec) = &recorder {
        lock_recorder(rec).finish(turn_result.as_ref().err().map(|e| e.to_string()).as_deref());
    }

    let duration_ms = started.elapsed().as_millis() as u64;
    let meta = ResultMeta {
        session_id: session.id.clone(),
        provider: provider.to_string(),
        model: model.to_string(),
        agent: agent_name.to_string(),
        usage: session.usage.clone(),
        duration_ms,
        slop: format
            .is_structured()
            .then(|| slop_json_for(session.project_path.as_path(), None))
            .flatten(),
    };

    emit_turn_outcome(format, turn_result.map_err(|e| e.to_string()), meta)
        .map_err(|m| anyhow::anyhow!("{}", m))
}

/// The prompt the session's last user message holds (the run's task).
fn last_user_text(session: &whycodes_session::session::Session) -> String {
    session
        .messages
        .iter()
        .rev()
        .find(|m| m.role == whycodes_core::types::Role::User)
        .and_then(|m| m.content.as_text())
        .unwrap_or_default()
        .to_string()
}

/// A recorder whose lock a panicking drain poisoned still holds what it had.
fn lock_recorder(
    rec: &std::sync::Mutex<super::atif::AtifRecorder>,
) -> std::sync::MutexGuard<'_, super::atif::AtifRecorder> {
    rec.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn emit_turn_outcome(
    format: OutputFormat,
    result: Result<String, String>,
    meta: ResultMeta,
) -> Result<(), String> {
    match result {
        Ok(response) => {
            match format {
                OutputFormat::Text => {
                    if !response.is_empty() {
                        println!("{response}");
                    }
                }
                OutputFormat::Json | OutputFormat::StreamJson => {
                    emit_ci(meta.ok(response));
                }
            }
            Ok(())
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
                        emit_ci(CiEvent::Cancelled);
                    } else {
                        emit_ci(CiEvent::Error {
                            message: msg.clone(),
                        });
                    }
                    emit_ci(meta.err(&msg));
                }
            }
            Err(msg)
        }
    }
}

pub(crate) fn is_cancel_message(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("cancel")
}

/// Slop object for a headless result event. `None` when the tree is clean or
/// not a git repo (so CI envelopes stay small on no-op turns).
pub(crate) fn slop_json_for(
    project_dir: &std::path::Path,
    config: Option<&Config>,
) -> Option<serde_json::Value> {
    let thresholds = match config {
        Some(c) => slop_thresholds(&c.slop),
        None => Config::load_layered(project_dir)
            .map(|c| slop_thresholds(&c.slop))
            .unwrap_or_else(|err| {
                tracing::debug!(error = %err, "slop: config load skipped");
                whycodes_slop::Thresholds::default()
            }),
    };
    match whycodes_slop::analyze(project_dir, None, &thresholds) {
        Ok(report) if report.files_changed > 0 || report.delta_loc != 0 => {
            match serde_json::to_value(&report) {
                Ok(v) => Some(v),
                Err(err) => {
                    tracing::debug!(error = %err, "slop: serialize skipped");
                    None
                }
            }
        }
        Ok(_) => None,
        Err(err) => {
            tracing::debug!(error = %err, "slop: analyze skipped");
            None
        }
    }
}

pub(crate) fn slop_thresholds(cfg: &whycodes_config::SlopConfig) -> whycodes_slop::Thresholds {
    whycodes_slop::Thresholds::from_parts(
        cfg.verbosity,
        cfg.erosion,
        cfg.delta_loc,
        cfg.block_verbosity,
        cfg.block_erosion,
        cfg.block_delta_loc,
        cfg.hotspots,
    )
}

pub(crate) fn slop_report_text(
    project_dir: &std::path::Path,
    base: Option<&str>,
    config: &Config,
) -> String {
    match whycodes_slop::analyze(project_dir, base, &slop_thresholds(&config.slop)) {
        Ok(report) => whycodes_slop::format_report(&report),
        Err(e) => format!("Slop\n  error  {e}\n"),
    }
}

pub(crate) fn log_cli_turn_error(meta: &ResultMeta, msg: &str) {
    whycodes_core::logging::emit_sid(
        "cli",
        "error",
        "turn.error",
        Some(meta.session_id.as_str()),
        Some(serde_json::json!({
            "error": msg,
            "provider": meta.provider,
            "model": meta.model,
        })),
    );
}

pub(crate) fn strip_agents_fence(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("```markdown")
        .trim_start_matches("```md")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim()
        .to_string()
}

/// Map an agent turn event onto a CI wire event (skips Cancelled mid-stream).
pub(crate) fn turn_event_to_ci(ev: TurnEvent) -> Option<CiEvent> {
    match ev {
        TurnEvent::TextDelta(text) => Some(CiEvent::TextDelta { text }),
        TurnEvent::ThinkingDelta(text) => Some(CiEvent::ThinkingDelta { text }),
        TurnEvent::ToolStart { id, name, input } => Some(CiEvent::ToolStart { id, name, input }),
        TurnEvent::ToolEnd {
            id,
            content,
            is_error,
        } => Some(CiEvent::ToolEnd {
            id,
            content,
            is_error,
        }),
        TurnEvent::Usage(u) => Some(CiEvent::Usage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cache_creation_input_tokens: u.cache_creation_input_tokens,
            cache_read_input_tokens: u.cache_read_input_tokens,
        }),
        TurnEvent::Status(message) => Some(CiEvent::Status { message }),
        TurnEvent::Intent {
            kind,
            confidence,
            badge,
            notice_kind,
            notice,
        } => {
            // Surface as status so CI consumers see intent without a schema break.
            let mut message = format!("intent:{kind} conf={confidence:.2}");
            if !badge.is_empty() {
                message.push_str(&format!(" badge={badge}"));
            }
            if !notice.is_empty() {
                message.push_str(&format!(" [{notice_kind}] {notice}"));
            }
            Some(CiEvent::Status { message })
        }
        TurnEvent::Cancelled => Some(CiEvent::Cancelled),
        // Surface swarm coordination as status lines (no CI schema break).
        TurnEvent::FileConflict {
            path,
            claimant,
            owner,
        } => Some(CiEvent::Status {
            message: format!("file_conflict path={path} claimant={claimant} owner={owner}"),
        }),
        TurnEvent::SwarmStatus {
            active,
            total,
            message,
        } => Some(CiEvent::Status {
            message: if message.is_empty() {
                format!("swarm active={active} total={total}")
            } else {
                message
            },
        }),
        TurnEvent::Background {
            id,
            status,
            summary,
        } => Some(CiEvent::Status {
            message: format!("bg {id} {status}: {summary}"),
        }),
        TurnEvent::EnqueuePrompt { text } => Some(CiEvent::Status {
            message: format!("enqueue_prompt: {text}"),
        }),
        // CI streams cannot take text back: say how much to drop instead.
        TurnEvent::DraftDiscarded { text, thinking } => Some(CiEvent::Status {
            message: format!(
                "draft_discarded text_chars={} thinking_chars={}",
                text.chars().count(),
                thinking.chars().count()
            ),
        }),
        TurnEvent::SwarmMessage { from, to, text } => Some(CiEvent::Status {
            message: format!("swarm_msg from={from} to={to}: {text}"),
        }),
        TurnEvent::FileStale {
            path,
            reader,
            writer,
        } => Some(CiEvent::Status {
            message: format!("file_stale path={path} reader={reader} writer={writer}"),
        }),
        TurnEvent::PermissionAsk {
            request_id,
            tool_name,
            ..
        } => Some(CiEvent::Status {
            message: format!("permission_request id={request_id} tool={tool_name}"),
        }),
        TurnEvent::QuestionAsk { request_id, .. } => Some(CiEvent::Status {
            message: format!("question_request id={request_id}"),
        }),
        TurnEvent::Panel(update) => Some(CiEvent::Status {
            message: match update {
                whycodes_core::PanelUpdate::Clear => "panel clear".into(),
                whycodes_core::PanelUpdate::File { path, .. } => format!("panel file={path}"),
                whycodes_core::PanelUpdate::Diff { path, .. } => format!("panel diff={path}"),
                whycodes_core::PanelUpdate::Mermaid { .. } => "panel mermaid".into(),
            },
        }),
        TurnEvent::Subagent {
            id,
            kind,
            description,
            status,
            ..
        } => Some(CiEvent::Status {
            message: format!("subagent {id} {status} ({kind}): {description}"),
        }),
        TurnEvent::Todos { todos } => {
            let done = whycodes_core::todo::terminal_count(&todos);
            Some(CiEvent::Status {
                message: format!("todos {done}/{}", todos.len()),
            })
        }
    }
}

/// `acp` — Agent Client Protocol stub (deferred until after product launch).
/// Real target: editor ↔ agent (JSON-RPC), not agent-to-agent. See docs/roadmap.md.
pub(crate) fn load_auth_plugins(cli: &Cli) {
    let mut dirs = Vec::new();
    if let Some(global) = whycodes_plugin::global_plugins_dir() {
        dirs.push(global);
    }
    let project = resolve_dir(cli);
    if let Some(project) = whycodes_plugin::trusted_project(Some(&project)) {
        dirs.push(whycodes_plugin::project_plugins_dir(project));
    }
    let n = whycodes_auth::plugin::load_from_dirs(&dirs);
    if n > 0 {
        tracing::info!(count = n, "loaded auth plugins");
    }
}

pub(crate) fn oauth_provider_list() -> String {
    let names = whycodes_auth::oauth_providers();
    if names.is_empty() {
        "none — install an auth plugin (plugin.json with kind \"auth\")".into()
    } else {
        names.join(", ")
    }
}
// ────────────────────────────────────────────────────────────────────────
// Utility helpers
// ────────────────────────────────────────────────────────────────────────

pub(crate) fn truncate_str(s: &str, max_len: usize) -> String {
    if s.len() <= max_len {
        s.to_string()
    } else {
        let mut truncated = s.chars().take(max_len - 3).collect::<String>();
        truncated.push_str("...");
        truncated
    }
}

/// First/last 4 bytes of a secret, floored/ceiled to char boundaries.
/// Byte slices (`&val[..4]`) panic when a multi-byte char straddles the cut.
pub(crate) fn mask_secret(val: &str) -> String {
    if val.len() <= 8 {
        return "***".to_string();
    }
    let start = val.floor_char_boundary(4);
    let end = val.ceil_char_boundary(val.len().saturating_sub(4));
    format!("{}...{}", &val[..start], &val[end..])
}

#[cfg(test)]
#[path = "helpers_tests.rs"]
mod tests;

/// Process-wide secret redaction for provider-bound text
/// (`[security] redact_secrets`, default on). Returns whether this call
/// installed it; a later call is a no-op, and `false` with the setting off.
pub(crate) fn install_redactor(config: &Config) -> bool {
    if !config.security.redact_secrets {
        return false;
    }
    let dir = whycodes_core::paths::data_dir();
    match whycodes_llm::Redactor::load_or_create_key(&dir) {
        Ok(key) => whycodes_llm::secrets::install(std::sync::Arc::new(
            whycodes_llm::Redactor::from_env(key),
        )),
        Err(err) => {
            tracing::warn!(error = %err, "secret redaction off: cannot create the key file");
            false
        }
    }
}
