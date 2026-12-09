//! Connect, serve, and web commands.
use super::helpers::*;
use super::should_use_tui;
use crate::Cli;
use colored::*;
use std::path::PathBuf;
use whycodes_agent::agent::Agent;
use whycodes_config::Config;
use whycodes_core::types::{AgentInfo, AgentMode, PermissionSet};

pub(crate) async fn cmd_connect(
    cli: &Cli,
    addr: &str,
    session: Option<&str>,
) -> anyhow::Result<()> {
    use whycodes_tui::remote;

    let base = remote::normalize_base(addr);
    remote::set_token(connect_token(
        std::env::var("WHYCODES_SERVE_TOKEN").ok(),
        &resolve_dir(cli),
        &base,
    ));
    match remote::health(&base).await {
        Ok(h) => {
            println!(
                "{}",
                attach_health_line(
                    &base,
                    h.get("project").and_then(|p| p.as_str()).unwrap_or("?"),
                    h.get("uptime_secs").and_then(|u| u.as_u64()).unwrap_or(0),
                )
            );
        }
        Err(e) => {
            let mut msg = connect_unreachable_msg(&base, &e.to_string(), addr);
            let project_dir = resolve_dir(cli);
            if let Some(hint) = super::lockfile::connect_hint(&project_dir) {
                msg.push_str("\n\n");
                msg.push_str(&hint);
            }
            anyhow::bail!(msg);
        }
    }

    println!(
        "{}",
        "Note: the remote agent auto-approves tool prompts.".yellow()
    );

    let session_id = if let Some(id) = session.filter(|s| !s.is_empty()) {
        id.to_string()
    } else {
        remote::create_session(&base).await?
    };
    println!("{}", connect_session_line(&session_id));

    let project_dir = resolve_dir(cli);
    let mut config = Config::load_layered(&project_dir)
        .or_else(|_| Config::load_or_create())
        .unwrap_or_default();
    config.load_command_files(&project_dir);
    let provider = resolve_provider(cli, &config);
    let model = resolve_model(cli, &config);
    let agent_name = resolve_agent(cli, &config);
    let api_key = get_api_key(&provider, &config).await.unwrap_or_default();

    // Same gate as `cmd_run`: tests only enter TUI when `WHYCODES_TEST_TUI`
    // is set. Git Bash / Cursor have a console, so `tui_available()` is true
    // and would otherwise hang `connect` on a live ratatui loop.
    let stub_tui = cfg!(test) && std::env::var_os("WHYCODES_TEST_TUI").is_some();
    if !should_use_tui(false, stub_tui, whycodes_tui::tui_available()) {
        anyhow::bail!("connect needs a real TUI terminal (not --plain)");
    }

    whycodes_tui::run(whycodes_tui::TuiRunOptions {
        project_dir,
        provider,
        model,
        api_key,
        agent_name,
        max_turns: None,
        initial_prompt: None,
        config,
        resume_session_id: None,
        fork_session: false,
        remote: Some(whycodes_tui::RemoteAttach::new(base, session_id)),
        defer_config_load: false,
        provider_from_cli: true,
        model_from_cli: true,
        agent_from_cli: true,
        approval_mode_from_cli: None,
        update_rx: None,
        inject: Default::default(),
    })
    .await
    .map(|_| ())
}

/// `serve` — Warm multi-session API + local share server.
///
/// Config the daemon serves `project_dir` with: global, then the project's
/// `.whycodes/config.toml`, then `WHYCODES_*` overrides, plus markdown
/// commands. The daemon belongs to one project, so its settings apply.
#[cfg(feature = "server")]
pub(crate) fn serve_config(project_dir: &std::path::Path) -> anyhow::Result<Config> {
    let mut config = Config::load_layered(project_dir)?;
    config.load_command_files(project_dir);
    if let Some(notice) = super::trust::untrusted_notice(project_dir) {
        eprintln!("{notice}");
    }
    Ok(config)
}

/// Loads config, MCP, plugins, and a workspace file index once so clients
/// reconnect without cold startup cost.
#[cfg(feature = "server")]
pub(crate) async fn cmd_serve(port: u16, no_takeover: bool) -> anyhow::Result<()> {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::Duration;
    use whycodes_agent::{PermissionPrompter, QuestionPrompter};
    let project_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (lock_guard, takeover) = super::lockfile::acquire_lock(&project_dir, port, no_takeover)?;
    if let Some(holder) = takeover {
        takeover_holder(&holder).await?;
    }
    println!("{}", serve_start_line(port));
    println!("  project: {}", project_dir.display());

    let config = serve_config(&project_dir)?;
    let agent_info = config
        .default_agent()
        .cloned()
        .unwrap_or_else(|| AgentInfo {
            name: "build".to_string(),
            description: "Default".to_string(),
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
            model: None,
            system_prompt: None,
            temperature: None,
            top_p: None,
        });

    let auth_token =
        whycodes_server::auth_token_from(std::env::var(whycodes_server::AUTH_TOKEN_ENV).ok());
    // Loopback only — this is a local warm daemon, not a public API.
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    for line in serve_endpoint_lines(port, &addr.to_string()) {
        println!("{line}");
    }

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
            let hint = super::lockfile::connect_hint(&project_dir)
                .unwrap_or_else(|| {
                    format!(
                        "port {port} is already in use (not a WhyCodes serve lock). Try another port or `whycodes connect`."
                    )
                });
            anyhow::bail!("{hint}");
        }
        Err(err) => return Err(err.into()),
    };
    if let Err(err) = super::lockfile::commit_lock(&lock_guard, port, &auth_token) {
        tracing::debug!(error = %err, "serve lock write after bind failed");
    }
    // Listen now, before the MCP servers are connected: a stuck one must not
    // keep the port closed. Health answers at once; the rest waits below.
    let started_at = std::time::Instant::now();
    let (ready_tx, ready) = tokio::sync::watch::channel(None);
    let boot = whycodes_server::create_boot_router(whycodes_server::Boot {
        ready,
        auth_token: auth_token.as_str().into(),
        project_dir: project_dir.clone(),
        started_at,
    });
    let server = tokio::spawn(async move { axum::serve(listener, boot).await });

    // Permissions: `/v1` can prompt the SDK client; `/api` chat wraps
    // auto-approve so TUI `connect` stays unattended.
    let perm = whycodes_server::perm::PermHub::new();
    let file_index = whycodes_index::WorkspaceIndex::start(vec![project_dir.clone()]);
    let mut question_prompter =
        whycodes_server::perm::ServeQuestionPrompter::new(Arc::clone(&perm));
    question_prompter.timeout = if config.tools.question.timeout_enabled {
        Some(Duration::from_secs(
            config.tools.question.timeout_secs.max(1),
        ))
    } else {
        None
    };
    question_prompter.notify = Some(whycodes_agent::notify::handle_from_config(&config.notify));
    let mut agent = Agent::new(agent_info)
        .with_config(&config)
        .with_permission_prompter(Arc::new(whycodes_server::perm::ServePrompter {
            hub: Arc::clone(&perm),
        }) as Arc<dyn PermissionPrompter>)
        .with_question_prompter(Arc::new(question_prompter) as Arc<dyn QuestionPrompter>)
        .with_file_index(file_index)
        .with_plugins(Some(&project_dir));
    // Only health answers until the servers are connected or timed out:
    // say what the daemon waits for, and which servers it starts without.
    if let Some(line) = mcp_wait_line(config.mcp_servers.len()) {
        eprintln!("{line}");
    }
    let loaded = agent.begin_mcp_load(&config).await;
    for line in mcp_failure_lines(loaded.failures()) {
        eprintln!("{line}");
    }
    let mcp_failed: Arc<[String]> = loaded
        .failures()
        .iter()
        .map(|failure| failure.server.clone())
        .collect();
    agent.finish_mcp_load(loaded);
    let (provider, model) = whycodes_server::routes::default_provider_model(&config);
    agent.set_route(&provider, &model);

    let state = whycodes_server::AppState {
        agent: Arc::new(agent),
        config: Arc::new(config),
        project_dir: project_dir.clone(),
        sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
        max_turns: whycodes_server::max_turns_from(
            std::env::var(whycodes_server::MAX_TURNS_ENV).ok(),
        ),
        run_slots: Arc::new(tokio::sync::Semaphore::new(
            whycodes_server::MAX_CONCURRENT_RUNS,
        )),
        mcp_warm: true,
        mcp_failed,
        index_warm: true,
        started_at,
        cancel_flags: Arc::new(std::sync::Mutex::new(HashMap::new())),
        perm,
        session_route: Arc::new(std::sync::Mutex::new(HashMap::new())),
        auth_token: auth_token.as_str().into(),
    };

    let _eviction = whycodes_server::spawn_session_eviction(
        state.clone(),
        whycodes_server::SESSION_EVICT_EVERY,
        whycodes_server::SESSION_IDLE_EVICT,
    );
    let router = whycodes_server::create_router(state);
    let _retention = whycodes_server::heap::spawn_retention_watchdog(
        whycodes_server::heap::RETENTION_CHECK_EVERY,
        whycodes_server::heap::RETENTION_TRIM_BYTES,
    );
    // Ready: requests that waited, and every later one, go to the full router.
    if let Err(e) = ready_tx.send(Some(router)) {
        tracing::debug!(error = %e, "serve: listener ended before the daemon was ready");
    }
    server.await??;
    drop(lock_guard);
    Ok(())
}

/// The bearer token for the daemon at `base`: `WHYCODES_SERVE_TOKEN` when
/// set, else the token in this project's `serve.lock` if that lock is for
/// the same port (another port is another daemon).
pub(crate) fn connect_token(
    env: Option<String>,
    project_dir: &std::path::Path,
    base: &str,
) -> Option<String> {
    if let Some(token) = env.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
        return Some(token);
    }
    let lock = super::lockfile::read_lock(&super::lockfile::lock_path(project_dir))?;
    let port = base.rsplit(':').next()?.parse::<u16>().ok()?;
    (port == lock.port).then_some(lock.token).flatten()
}

#[cfg(feature = "server")]
pub(crate) async fn takeover_holder(holder: &super::lockfile::ServeLock) -> anyhow::Result<()> {
    use std::time::Duration;
    println!(
        "{} Taking over pid {} on port {}",
        "•".bold(),
        holder.pid,
        holder.port
    );
    if let Err(err) = super::lockfile::signal_term(holder.pid) {
        anyhow::bail!(
            "cannot signal pid {} ({err}). Treat as alive; not taking over.",
            holder.pid
        );
    }
    #[cfg(test)]
    let wait = Duration::from_millis(80);
    #[cfg(not(test))]
    let wait = Duration::from_secs(8);
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        if !matches!(
            super::lockfile::pid_alive(holder.pid),
            super::lockfile::PidProbe::Alive | super::lockfile::PidProbe::Denied
        ) {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            if let Err(err) = super::lockfile::signal_kill(holder.pid) {
                anyhow::bail!("takeover timed out signalling pid {}: {err}", holder.pid);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            if matches!(
                super::lockfile::pid_alive(holder.pid),
                super::lockfile::PidProbe::Alive | super::lockfile::PidProbe::Denied
            ) {
                anyhow::bail!(
                    "takeover timed out: pid {} still running after SIGKILL",
                    holder.pid
                );
            }
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

/// `web` — Open web UI
pub(crate) fn attach_health_line(base: &str, project: &str, uptime_secs: u64) -> String {
    format!(
        "{} Attached to {base} (project {project}, uptime {uptime_secs}s)",
        "•".bold()
    )
}

pub(crate) fn connect_unreachable_msg(base: &str, err: &str, addr: &str) -> String {
    format!(
        "cannot reach {base}: {err}\n\nStart the daemon first:\n  whycodes serve\nthen:\n  whycodes connect {addr}"
    )
}

pub(crate) fn connect_session_line(session_id: &str) -> String {
    format!("{} session {}", "•".bold(), session_id.cyan())
}

pub(crate) fn serve_start_line(port: u16) -> String {
    format!(
        "{} Starting WhyCodes warm server on http://localhost:{}",
        "•".bold(),
        port.to_string().cyan()
    )
}

/// What `serve` prints before it connects the configured MCP servers.
pub(crate) fn mcp_wait_line(servers: usize) -> Option<String> {
    let limit = whycodes_agent::mcp_load::server_start_timeout().as_secs();
    (servers > 0).then(|| {
        format!("Connecting {servers} MCP server(s); requests wait until then (up to {limit} s)...")
    })
}

/// One line per MCP server that did not connect.
pub(crate) fn mcp_failure_lines(failures: &[whycodes_agent::mcp_load::McpFailure]) -> Vec<String> {
    failures
        .iter()
        .map(|f| {
            let hint = if f.hint.is_empty() {
                String::new()
            } else {
                format!(" ({})", f.hint)
            };
            format!(
                "warning: MCP server `{}` did not connect: {}{hint}",
                f.server, f.error
            )
        })
        .collect()
}

pub(crate) fn serve_endpoint_lines(port: u16, addr: &str) -> Vec<String> {
    vec![
        "  Endpoints:".into(),
        "    GET  /v1/health              (protocol handshake)".into(),
        "    GET  /v1/sessions".into(),
        "    POST /v1/sessions".into(),
        "    GET  /v1/sessions/:id".into(),
        "    POST /v1/sessions/:id/run    (SSE v1 event stream)".into(),
        "    POST /v1/sessions/:id/cancel".into(),
        "    POST /v1/sessions/:id/permission".into(),
        "    POST /v1/sessions/:id/question".into(),
        "    GET  /v1/sessions/:id/messages".into(),
        "    GET  /v1/models".into(),
        "    POST /v1/sessions/:id/model".into(),
        "    POST /v1/sessions/:id/rename".into(),
        "    POST /v1/sessions/:id/rewind".into(),
        "    POST /v1/sessions/:id/compact".into(),
        "    GET  /api/health             (TUI attach, legacy)".into(),
        "    GET  /api/tools".into(),
        "    GET  /api/models".into(),
        "    GET  /api/sessions".into(),
        "    POST /api/session/new".into(),
        "    GET  /api/session/:id".into(),
        "    POST /api/session/:id/chat   (SSE, TUI attach)".into(),
        "    GET  /api/shares".into(),
        "    GET  /s/:id[.json|.md]".into(),
        String::new(),
        format!(
            "  Share tip: in TUI run {} then open {}",
            "/share".cyan(),
            format!("http://localhost:{port}/s/<session-id>").cyan()
        ),
        format!("  Bind: {addr} (loopback only). Ctrl+C to stop."),
        format!(
            "  Auth: /api and /v1 need `Authorization: Bearer <token>`; the token is in .whycodes/serve.lock (or set {}).",
            whycodes_server::AUTH_TOKEN_ENV
        ),
        String::new(),
    ]
}

pub(crate) fn web_stub_lines() -> Vec<String> {
    vec![
        format!("{} Web UI — not yet implemented.", "🌐".cyan()),
        "Start the server with: whycodes serve".into(),
        "Then open http://localhost:3030 in your browser.".into(),
    ]
}

pub(crate) async fn cmd_web() -> anyhow::Result<()> {
    for line in web_stub_lines() {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "serve_tests.rs"]
mod tests;
