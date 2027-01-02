//! Session persistence, load, and status reports for the TUI event loop.
use super::*;

/// Best-effort session flush (success, error, or cancel) + structured log.
/// Continue in a fork of `session`: save the original, switch to a copy with
/// a new id (optional `title`), and save that too.
pub(super) fn fork_session_in_place(app: &mut TuiApp, session: &mut Session, title: &str) {
    persist_session_best_effort(session, "fork_source");
    let from: String = session.id.chars().take(8).collect();
    *session = session.fork();
    if !title.trim().is_empty() {
        session.set_title_manual(title.trim());
    }
    persist_session_best_effort(session, "fork");
    app.session_title = session.title.clone();
    app.session_id = session.id.clone();
    app.turn_usage = None;
    app.toasts.push(
        crate::toast::ToastKind::Success,
        format!("Forked → {} · original {from} unchanged", session.title),
    );
}

pub(super) fn persist_session_best_effort(session: &Session, reason: &str) {
    persist_session_outcome(
        session,
        reason,
        with_session_db(|db| session.save_to_db(db).map_err(|e| e.to_string())),
    );
}

fn persist_session_outcome(session: &Session, reason: &str, outcome: Option<Result<(), String>>) {
    match outcome {
        Some(Ok(())) => {
            whycodes_core::logging::emit_sid(
                "session",
                "info",
                "session.persist",
                Some(session.id.as_str()),
                Some(serde_json::json!({
                    "reason": reason,
                    "messages": session.messages.len(),
                })),
            );
        }
        Some(Err(e)) => {
            whycodes_core::logging::emit_sid(
                "session",
                "warn",
                "session.persist_failed",
                Some(session.id.as_str()),
                Some(serde_json::json!({
                    "reason": reason,
                    "error": e,
                })),
            );
            tracing::warn!(error = %e, reason, "failed to persist session");
        }
        None => {
            tracing::debug!(reason, "no database available for session persist");
        }
    }
}

fn doctor_key_label(key_ok: bool) -> &'static str {
    if key_ok {
        "set"
    } else {
        "MISSING — /connect or env"
    }
}

fn tool_result_chars(content: &whycodes_core::types::MessageContent) -> usize {
    use whycodes_core::types::{ContentBlock, MessageContent};
    match content {
        MessageContent::Text(t) => t.chars().count(),
        MessageContent::Blocks(b) => {
            b.iter()
                .map(|bl| match bl {
                    ContentBlock::Text { text }
                    | ContentBlock::ToolResult { content: text, .. } => text.chars().count(),
                    _ => 0,
                })
                .sum()
        }
    }
}

struct CachedSessionDb {
    path: std::path::PathBuf,
    db: whycodes_storage::db::Database,
}

fn session_db_slot() -> &'static std::sync::Mutex<Option<CachedSessionDb>> {
    use std::sync::{Mutex, OnceLock};
    static DB: OnceLock<Mutex<Option<CachedSessionDb>>> = OnceLock::new();
    DB.get_or_init(|| Mutex::new(None))
}

/// Process-lifetime SQLite handle for the TUI (avoids re-running migrations
/// and reopening the file on every turn persist). Reopens when the data-dir
/// path changes (`WHYCODES_HOME` in tests).
pub(super) fn with_session_db<T>(
    f: impl FnOnce(&whycodes_storage::db::Database) -> T,
) -> Option<T> {
    let data_dir = whycodes_config::Config::data_dir().ok()?;
    let db_path = data_dir.join("whycodes.db");
    let mut guard = session_db_slot().lock().ok()?;
    let stale = guard.as_ref().is_none_or(|c| c.path != db_path);
    if stale {
        *guard = open_db_quiet().map(|db| CachedSessionDb { path: db_path, db });
    }
    guard.as_ref().map(|c| f(&c.db))
}

/// Drop the cached handle so the next [`with_session_db`] opens `WHYCODES_HOME`.
#[cfg(test)]
pub(crate) fn reset_session_db_cache() {
    let mut guard = session_db_slot().lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

pub(super) fn open_db_quiet() -> Option<whycodes_storage::db::Database> {
    let data_dir = whycodes_config::Config::data_dir().ok()?;
    std::fs::create_dir_all(&data_dir).ok()?;
    let db_path = data_dir.join("whycodes.db");
    whycodes_storage::db::Database::open(&db_path.to_string_lossy()).ok()
}

pub(super) fn share_server_up(port: u16) -> bool {
    // Sync quick check via TCP connect (no reqwest dependency in tui path).
    // `SocketAddr::from` is infallible for a `u16` port — no parse/unwrap.
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(80)).is_ok()
}

pub(super) fn unshare_session(project_dir: &std::path::Path, id: &str) -> usize {
    let mut n = 0usize;
    let candidates = [
        whycodes_core::project_dir(project_dir).join("shares"),
        whycodes_config::Config::data_dir()
            .map(|d| d.join("shares"))
            .unwrap_or_default(),
    ];
    for dir in candidates {
        for ext in ["json", "md"] {
            let p = dir.join(format!("{id}.{ext}"));
            if p.exists() && std::fs::remove_file(&p).is_ok() {
                n += 1;
            }
        }
    }
    n
}

/// Every provider/model pair the config knows about, for the model picker.
pub(super) fn configured_models(config: &Config) -> Vec<(String, String)> {
    crate::app::catalog_models(config)
}

pub(super) fn parse_session_rfc3339(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::Utc))
}

/// Stored sessions, newest first, for the session picker.
///
/// A database that will not open is not worth interrupting the user for here —
/// the picker shows its empty state, and `whycodes session list` reports the
/// actual error.
///
/// While building the list, backfill placeholder titles (`New session - …`,
/// `project-ab`) from the first user message so the picker stays useful for
/// sessions created before auto-title or never refined.
/// Picker rows for sessions whose messages mention every word of `query`,
/// most recently updated first.
pub(super) fn search_session_entries(query: &str) -> Vec<crate::app::SessionEntry> {
    let hits = with_session_db(|d| whycodes_session::search_sessions(d, query, 50))
        .and_then(|r| {
            r.map_err(|e| tracing::warn!(error = %e, "session search failed"))
                .ok()
        })
        .unwrap_or_default();
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    let mut entries: Vec<_> = load_session_entries()
        .into_iter()
        .filter(|e| ids.contains(&e.id.as_str()))
        .collect();
    entries.sort_by_key(|e| ids.iter().position(|id| *id == e.id));
    entries
}

pub(super) fn load_session_entries() -> Vec<crate::app::SessionEntry> {
    let Some((rows, counts)) = session_list_rows(with_session_db(|d| {
        // Clone rows we need while the lock is held; do backfill with a second
        // borrow after we drop the map borrow (same connection).
        let rows = d.list_sessions().unwrap_or_default();
        let counts = d.message_counts_by_session().unwrap_or_default();
        (rows, counts)
    })) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for s in rows {
        let messages = counts.get(&s.id).copied().unwrap_or(0);
        let mut title = s.title;
        if messages > 0
            && whycodes_session::title::looks_like_default_title(
                &title,
                std::path::Path::new(&s.project_path),
            )
        {
            // Backfill under the shared handle so we do not re-open the DB.
            let upgraded = with_session_db(|d| {
                upgrade_loaded_title(
                    upgraded_title_from_load(
                        Session::load_from_db(d, &s.id).map_err(|e| e.to_string()),
                    ),
                    |loaded| loaded.save_to_db(d).map_err(|e| e.to_string()),
                )
            })
            .flatten();
            if let Some(t) = upgraded {
                title = t;
            }
        }
        out.push(crate::app::SessionEntry {
            messages,
            id: s.id,
            title,
            updated_at: parse_session_rfc3339(&s.updated_at),
            live: None,
        });
    }
    out
}

pub(super) fn memory_settings(config: &Config) -> whycodes_memory::MemorySettings {
    memory_settings_for(config, None)
}

pub(super) fn memory_settings_for(
    config: &Config,
    agent_bank: Option<String>,
) -> whycodes_memory::MemorySettings {
    let mut s = whycodes_agent::memory_settings_from_config(config);
    s.agent_bank = agent_bank;
    s
}

/// Best-effort code index when the TUI session starts (skips if already indexed).
/// A fresh build runs on a background thread so startup and the first turn
/// never block on the file walk + embedding; completion is logged, not toasted.
pub(super) fn maybe_session_auto_index(project_dir: &std::path::Path, config: &Config) {
    let data_dir = Config::data_dir().unwrap_or_else(|_| PathBuf::from("."));
    if whycodes_memory::maybe_auto_index_background(
        project_dir,
        &data_dir,
        &memory_settings(config),
    )
    .is_some()
    {
        tracing::info!("code auto-index started in background");
    }
}

pub(super) fn with_project_memory(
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

pub(super) fn refresh_session_memory(
    session: &mut Session,
    agent: &Agent,
    project_dir: &std::path::Path,
    config: &Config,
    query: Option<&str>,
) {
    // Trivial chit-chat ("selam", "hi"): recall adds nothing, and a rebuild
    // (AGENTS.md/skills disk walk + SQLite recall scans) would also invalidate
    // the provider prompt-cache prefix. Keep the hydrated prompt byte-stable;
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

pub(super) fn memory_service(
    project_dir: &std::path::Path,
    config: &Config,
) -> anyhow::Result<whycodes_memory::MemoryService> {
    let data_dir = Config::data_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    Ok(whycodes_memory::MemoryService::open(
        project_dir,
        data_dir,
        memory_settings(config),
    )?)
}

/// Shorten a UUID-style session id for status lines (`a1b2c3d4…`).
pub(super) fn short_session_id(id: &str) -> String {
    let take = id.chars().take(8).collect::<String>();
    if id.chars().count() > 8 {
        format!("{take}…")
    } else {
        take
    }
}

/// Load a session by exact id, unique prefix, or [`RESUME_LATEST`].
pub(super) fn try_load_session(want: &str) -> anyhow::Result<Option<Session>> {
    try_load_session_in(want, None)
}

/// [`try_load_session`], with "latest" and `-N` counted in `project` first.
pub(super) fn try_load_session_in(
    want: &str,
    project: Option<&std::path::Path>,
) -> anyhow::Result<Option<Session>> {
    let load = |db: &whycodes_storage::db::Database| resolve_and_load_session_in(db, want, project);
    loaded_session_or_unavailable(with_session_db(load))
}

fn loaded_session_or_unavailable(
    loaded: Option<anyhow::Result<Option<Session>>>,
) -> anyhow::Result<Option<Session>> {
    loaded.ok_or_else(|| anyhow::anyhow!("database unavailable"))?
}

fn session_list_rows<T>(rows: Option<T>) -> Option<T> {
    rows
}

fn save_backfilled_title(result: Result<(), String>) {
    if let Err(err) = result {
        tracing::warn!(error = %err, "failed to persist backfilled session title");
    }
}

fn upgraded_title_from_load(loaded: Result<Option<Session>, String>) -> Option<Session> {
    match loaded {
        Ok(Some(session)) => Some(session),
        Ok(None) => None,
        Err(_e) => None,
    }
}

fn upgrade_loaded_title(
    loaded: Option<Session>,
    save: impl FnOnce(&Session) -> Result<(), String>,
) -> Option<String> {
    let mut loaded = loaded?;
    if !loaded.maybe_upgrade_title_from_history() {
        return None;
    }
    save_backfilled_title(save(&loaded));
    Some(loaded.title)
}

/// `-N` as a zero-based offset into the sessions, newest first: `-1` is 0.
/// A session id never starts with `-`, so this cannot shadow one.
fn sessions_back(want: &str) -> Option<usize> {
    want.strip_prefix('-')?
        .parse::<usize>()
        .ok()?
        .checked_sub(1)
}

/// A project path as one comparable text: separators, a trailing slash, the
/// Windows verbatim prefix and (on Windows) letter case do not tell two
/// spellings of one directory apart.
fn project_key(path: &std::path::Path) -> String {
    let text = whycodes_core::paths::display_path(path).replace('\\', "/");
    let text = text.trim_end_matches('/').to_string();
    #[cfg(windows)]
    let text = text.to_lowercase();
    text
}

/// The sessions of `project` when it has any, else all of them.
fn in_project_first(
    rows: Vec<whycodes_storage::models::SessionRow>,
    project: Option<&std::path::Path>,
) -> Vec<whycodes_storage::models::SessionRow> {
    let Some(key) = project.map(project_key) else {
        return rows;
    };
    let mine =
        |row: &whycodes_storage::models::SessionRow| project_key(row.project_path.as_ref()) == key;
    let (here, elsewhere): (Vec<_>, Vec<_>) = rows.into_iter().partition(mine);
    if here.is_empty() { elsewhere } else { here }
}

/// Resolve `want` against the session table and load the full transcript.
///
/// - [`RESUME_LATEST`] → first row of `list_sessions` (ORDER BY updated_at DESC)
/// - `-N` → the Nth row of that list (`-1` is the latest, `-2` the one before)
/// - exact id match
/// - otherwise unique prefix (case-insensitive); ambiguous prefix → error
pub fn resolve_and_load_session(
    db: &whycodes_storage::db::Database,
    want: &str,
) -> anyhow::Result<Option<Session>> {
    resolve_and_load_session_in(db, want, None)
}

/// [`resolve_and_load_session`] for a session started in `project`:
/// "latest" and `-N` count that project's sessions when it has any, so
/// `--continue` resumes the conversation of the directory you are in and
/// not whichever session was touched last anywhere. A project without
/// sessions still falls back to all of them. Ids are looked up everywhere.
pub fn resolve_and_load_session_in(
    db: &whycodes_storage::db::Database,
    want: &str,
    project: Option<&std::path::Path>,
) -> anyhow::Result<Option<Session>> {
    let latest = want == RESUME_LATEST || want.eq_ignore_ascii_case("latest");
    if let Some(back) = latest.then_some(0).or_else(|| sessions_back(want)) {
        let list = in_project_first(db.list_sessions()?, project);
        let Some(row) = list.into_iter().nth(back) else {
            return Ok(None);
        };
        return Ok(Session::load_from_db(db, &row.id)?);
    }

    if let Some(s) = Session::load_from_db(db, want)? {
        return Ok(Some(s));
    }

    // Prefix match (handy for typing the first 8 chars from `/sessions`).
    let want_l = want.to_ascii_lowercase();
    let list = db.list_sessions()?;
    let matches: Vec<_> = list
        .into_iter()
        .filter(|s| s.id.to_ascii_lowercase().starts_with(&want_l))
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(Session::load_from_db(db, &matches[0].id)?),
        n => anyhow::bail!("ambiguous session id prefix '{want}' ({n} matches); use a longer id"),
    }
}

/// Session details for `/info`.
///
/// Reports the provider's own token counts when it gave any. The character
/// heuristic is shown only when it did not, and labelled as an estimate — the
/// two are not the same measurement and presenting them identically would
/// suggest they are.
/// Context window breakdown (`/context`).
pub(super) fn context_report(
    session: &Session,
    app: &TuiApp,
    config: &Config,
    agent: &whycodes_agent::Agent,
) -> String {
    use whycodes_core::types::Role;

    let mut lines = vec!["Context".to_string()];
    lines.push(format!(
        "  budget:    {} / {} ({}%)",
        format_token_count(app.context_used),
        format_token_count(app.max_context_tokens),
        app.context_percent()
    ));
    lines.push(format!(
        "  estimate:  ~{} tok (char heuristic)",
        session.token_count()
    ));
    lines.push(format!(
        "  compact:   threshold={} llm={}",
        config.session.compaction_threshold, config.session.compaction_llm
    ));

    let mut by_role = std::collections::BTreeMap::<&str, usize>::new();
    let mut tool_sizes: Vec<(usize, String)> = Vec::new();
    for (i, m) in session.messages.iter().enumerate() {
        let role = match m.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        *by_role.entry(role).or_default() += 1;
        if m.role == Role::Tool {
            let chars = tool_result_chars(&m.content);
            let label = m.name.clone().unwrap_or_else(|| format!("tool#{i}"));
            tool_sizes.push((chars, label));
        }
    }
    lines.push(format!("  messages:  {}", session.messages.len()));
    for (role, n) in by_role {
        lines.push(format!("    {role}: {n}"));
    }
    tool_sizes.sort_by_key(|e| std::cmp::Reverse(e.0));
    if !tool_sizes.is_empty() {
        lines.push("  largest tool results:".into());
        for (chars, label) in tool_sizes.into_iter().take(8) {
            lines.push(format!("    {label}: {chars} chars"));
        }
    }

    let profile = whycodes_tools::ToolProfile::parse(&config.session.tool_profile);
    let activated = agent.activated_tools_snapshot();
    lines.push(format!(
        "  tools:     profile={} activated={}",
        profile.as_str(),
        if activated.is_empty() {
            "(none)".into()
        } else {
            activated.join(",")
        }
    ));
    lines.push(format!("  memory:    enabled={}", config.memory.enabled));
    if let Some(cwd) = agent.cwd_override_path() {
        lines.push(format!("  cwd:       override {}", cwd.display()));
    } else {
        lines.push(format!("  cwd:       {}", session.project_path.display()));
    }
    lines.join("\n")
}

fn append_git_stat_block(
    out: &mut String,
    header: &str,
    result: std::io::Result<std::process::Output>,
    take: usize,
) {
    if let Ok(o) = result
        && o.status.success()
    {
        let s = String::from_utf8_lossy(&o.stdout);
        if !s.trim().is_empty() {
            out.push_str(header);
            for line in s.lines().take(take) {
                out.push_str(&format!("    {line}\n"));
            }
        }
    }
}

fn append_git_status(
    out: &mut String,
    status: std::io::Result<std::process::Output>,
) -> Result<(), ()> {
    match status {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout);
            if s.trim().is_empty() {
                out.push_str("  (clean working tree)\n");
            } else {
                out.push_str("  status:\n");
                for line in s.lines().take(80) {
                    out.push_str(&format!("    {line}\n"));
                }
            }
            Ok(())
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            out.push_str(&format!(
                "  git status failed: {}\n",
                err.trim().lines().next().unwrap_or("unknown")
            ));
            Err(())
        }
        Err(e) => {
            out.push_str(&format!("  git unavailable: {e}\n"));
            Err(())
        }
    }
}

/// Git status + short diff for the project (`/diff`).
pub(super) fn project_diff_report(project_dir: &std::path::Path) -> String {
    let mut out = String::from("Diff\n");
    let status = std::process::Command::new("git")
        .args(["status", "--short", "--branch"])
        .current_dir(project_dir)
        .output();
    if append_git_status(&mut out, status).is_err() {
        return out;
    }

    let diff = std::process::Command::new("git")
        .args(["diff", "--stat", "HEAD"])
        .current_dir(project_dir)
        .output();
    append_git_stat_block(&mut out, "  unstaged/staged vs HEAD:\n", diff, 60);

    let staged = std::process::Command::new("git")
        .args(["diff", "--stat", "--cached"])
        .current_dir(project_dir)
        .output();
    append_git_stat_block(&mut out, "  staged only:\n", staged, 40);

    out
}

/// ΔLOC / verbosity / erosion on the working-tree diff (`whycodes slop`).
pub(super) fn project_slop_report(
    project_dir: &std::path::Path,
    rest: &str,
    config: &Config,
) -> String {
    let base = rest.trim();
    let base = if base.is_empty() { None } else { Some(base) };
    let t = whycodes_slop::Thresholds::from_parts(
        config.slop.verbosity,
        config.slop.erosion,
        config.slop.delta_loc,
        config.slop.block_verbosity,
        config.slop.block_erosion,
        config.slop.block_delta_loc,
        config.slop.hotspots,
    );
    match whycodes_slop::analyze(project_dir, base, &t) {
        Ok(report) => whycodes_slop::format_report(&report),
        Err(e) => format!("Slop\n  error  {e}\n"),
    }
}

/// Session + last-turn token usage (`/cost`).
pub(super) fn cost_report(session: &Session, app: &TuiApp, credential: Option<&str>) -> String {
    let mut lines = vec!["Cost / usage".to_string()];
    let u = &session.usage;
    if u.is_empty() {
        lines.push(format!(
            "  session:   ~{} tokens (estimated; provider has not reported usage yet)",
            session.token_count()
        ));
    } else {
        lines.push(format!(
            "  session:   {} in / {} out · total {}",
            format_token_count(u.input_tokens),
            format_token_count(u.output_tokens),
            format_token_count(u.total())
        ));
        if let Some(c) = u.cache_creation_input_tokens.filter(|n| *n > 0) {
            lines.push(format!("  cache write: {}", format_token_count(c)));
        }
        if let Some(r) = u.cache_read_input_tokens.filter(|n| *n > 0) {
            lines.push(format!("  cache read:  {}", format_token_count(r)));
        }
    }
    if let Some(ref turn) = app.turn_usage {
        lines.push(format!(
            "  last turn: {} in / {} out · total {}",
            format_token_count(turn.input_tokens),
            format_token_count(turn.output_tokens),
            format_token_count(turn.total())
        ));
    } else {
        lines.push("  last turn: (none yet)".into());
    }
    lines.push(format!(
        "  context:   {} / {} ({}%)",
        format_token_count(app.context_used),
        format_token_count(app.max_context_tokens),
        app.context_percent()
    ));
    if let Some(name) = credential.filter(|n| !n.is_empty()) {
        lines.push(format!("  credential: {name}"));
    }
    lines.push(cost_line(&session.cost));
    lines.join("\n")
}

/// USD only from known prices; unpriced steps are reported, never guessed.
fn cost_line(cost: &whycodes_session::SessionCost) -> String {
    let usd = |v: f64| {
        if v < 1.0 {
            format!("${v:.4}")
        } else {
            format!("${v:.2}")
        }
    };
    match (cost.usd > 0.0, cost.unpriced_steps) {
        (true, 0) => format!("  cost:      ~{} this run (estimate)", usd(cost.usd)),
        (true, n) => format!(
            "  cost:      at least ~{} this run · {n} step(s) had no price",
            usd(cost.usd)
        ),
        (false, 0) => "  cost:      (none yet)".into(),
        (false, _) => {
            "  cost:      unknown — no price for this model (set [pricing.\"provider/model\"])"
                .into()
        }
    }
}

/// Environment check: keys, sandbox, git, tools, jobs.
/// This process's resident anonymous memory and how much of it the allocator
/// holds without using (given back on the next trim).
pub(super) fn memory_label(rss_anon: Option<u64>, retained: Option<u64>) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    match (rss_anon, retained) {
        (Some(rss), Some(kept)) => format!(
            "{:.1} MB resident, {:.1} MB retained by the allocator",
            rss as f64 / MB,
            kept as f64 / MB
        ),
        (Some(rss), None) => format!("{:.1} MB resident", rss as f64 / MB),
        (None, _) => "n/a on this platform".into(),
    }
}

pub(super) fn doctor_report(
    session: &Session,
    app: &TuiApp,
    config: &Config,
    agent: &whycodes_agent::Agent,
    project_dir: &std::path::Path,
) -> String {
    let mut lines = vec!["Doctor".to_string()];

    // ── Provider / model ──────────────────────────────────────────────
    let provider = app.provider_name.as_str();
    let model = app.model_name.as_str();
    lines.push(format!("  provider:     {provider}"));
    lines.push(format!("  model:        {model}"));
    lines.push(format!("  agent:        {}", agent.info.name));
    lines.push(format!("  tool_profile: {}", config.session.tool_profile));

    // API key present? (never print the key)
    let env_name = format!("{}_API_KEY", provider.to_uppercase());
    let key_ok = config
        .providers
        .get(provider)
        .and_then(|pc| pc.api_key.as_ref())
        .map(|k| !k.trim().is_empty())
        .unwrap_or(false)
        || std::env::var(&env_name)
            .map(|k| !k.trim().is_empty())
            .unwrap_or(false);
    lines.push(format!("  api_key:      {}", doctor_key_label(key_ok)));

    // ── Paths ─────────────────────────────────────────────────────────
    lines.push(format!("  project:      {}", project_dir.display()));
    lines.push(format!("  session_id:   {}", session.id));

    let git = std::process::Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(project_dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    lines.push(format!(
        "  git_repo:     {}",
        if git { "yes" } else { "no" }
    ));

    // ── Safety ────────────────────────────────────────────────────────
    lines.push(format!(
        "  bash_risk:    {}",
        config.security.bash_risk_threshold
    ));
    lines.push(format!(
        "  sandbox:      mode={} network={}",
        config.security.sandbox, config.security.sandbox_network
    ));
    #[cfg(target_os = "linux")]
    {
        let bwrap = std::path::Path::new("/usr/bin/bwrap").is_file() || which_bwrap();
        lines.push(format!(
            "  bwrap:        {}",
            if bwrap {
                "available"
            } else {
                "not found (host fallback)"
            }
        ));
    }
    #[cfg(target_os = "macos")]
    {
        let seatbelt = std::path::Path::new("/usr/bin/sandbox-exec").is_file();
        lines.push(format!(
            "  seatbelt:     {}",
            if seatbelt {
                "available"
            } else {
                "not found (host fallback)"
            }
        ));
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        lines.push("  bwrap:        n/a (non-Linux)".into());
    }

    // ── Memory ────────────────────────────────────────────────────────
    lines.push(format!(
        "  memory:       {}",
        memory_label(
            whycodes_core::process_memory::rss_anon_bytes(),
            whycodes_core::process_memory::retained_bytes(),
        )
    ));

    // ── Automation ────────────────────────────────────────────────────
    let bg = agent.background_registry();
    let running = bg.running_count();
    let total = bg.list().len();
    lines.push(format!(
        "  background:   {running} running / {total} known (max {})",
        config.automation.max_background_jobs
    ));
    lines.push(format!(
        "  swarm:        enabled={} worktrees={}",
        config.swarm.enabled, config.swarm.worktrees
    ));
    lines.push(format!(
        "  compaction:   threshold={}",
        config.session.compaction_threshold
    ));
    let installs = installs_on_path(&std::env::var_os("PATH").unwrap_or_default());
    lines.push(format!("  installs:     {}", installs_label(&installs)));
    lines.push(format!(
        "  context:      {} / {} ({}%)",
        format_token_count(app.context_used),
        format_token_count(app.max_context_tokens),
        app.context_percent()
    ));

    // ── Quick health summary ──────────────────────────────────────────
    let mut issues = Vec::new();
    if !key_ok {
        issues.push("API key missing for active provider");
    }
    if !project_dir.is_dir() {
        issues.push("project directory missing");
    }
    if installs.len() > 1 {
        issues.push("several whycodes installs on PATH");
    }
    if issues.is_empty() {
        lines.push("  status:       ok".into());
    } else {
        lines.push(format!("  status:       issues — {}", issues.join("; ")));
    }

    lines.join("\n")
}

/// Every `whycodes` executable on `path`, in lookup order, with links
/// resolved so one install reached through two directories counts once.
pub(super) fn installs_on_path(path: &std::ffi::OsStr) -> Vec<std::path::PathBuf> {
    let exe = format!("whycodes{}", std::env::consts::EXE_SUFFIX);
    let mut found: Vec<std::path::PathBuf> = Vec::new();
    for dir in std::env::split_paths(path) {
        let candidate = dir.join(&exe);
        if !candidate.is_file() {
            continue;
        }
        let real = std::fs::canonicalize(&candidate).unwrap_or(candidate);
        if !found.contains(&real) {
            found.push(real);
        }
    }
    found
}

/// `/doctor` line for [`installs_on_path`]: the count, and every path when
/// there is more than one (the first one is what a shell runs).
pub(super) fn installs_label(installs: &[std::path::PathBuf]) -> String {
    match installs {
        [] => "none on PATH".into(),
        [one] => one.display().to_string(),
        many => {
            let paths: Vec<String> = many.iter().map(|p| p.display().to_string()).collect();
            format!(
                "{} on PATH, the first one runs: {}",
                many.len(),
                paths.join(", ")
            )
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn which_bwrap() -> bool {
    std::process::Command::new("which")
        .arg("bwrap")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub(super) fn session_details(
    session: &Session,
    agent: &str,
    app: &TuiApp,
    config: &Config,
) -> String {
    let usage = &session.usage;
    let profile = whycodes_tools::ToolProfile::parse(&config.session.tool_profile);
    let mut out = format!(
        "Session\n  title:     {}\n  source:    {:?}\n  id:        {}\n  agent:     {agent}\n  messages:  {}\n  model:     {}/{}\n  context:   {} / {} ({}%)\n  tools:     profile={}\n  prompt_cache: {}\n",
        session.title,
        session.title_source,
        session.id,
        session.messages.len(),
        app.provider_name,
        app.model_name,
        format_token_count(app.context_used),
        format_token_count(app.max_context_tokens),
        app.context_percent(),
        profile.as_str(),
        config.session.prompt_cache,
    );
    if let Some(ref fast) = config.session.model_fast {
        out.push_str(&format!("  model_fast: {fast}\n"));
    } else {
        out.push_str("  model_fast: (auto small sibling on trivial chat)\n");
    }
    if let Some(ref smol) = config.session.model_smol {
        out.push_str(&format!("  model_smol: {smol}\n"));
    } else {
        out.push_str("  model_smol: (auto small sibling for task/swarm)\n");
    }
    if let Some(ref plan) = config.session.model_plan {
        out.push_str(&format!("  model_plan: {plan}\n"));
    }
    if !config.session.stream_rules.is_empty() {
        out.push_str(&format!(
            "  stream_rules: {}\n",
            config.session.stream_rules.len()
        ));
    }
    out.push_str(&format!(
        "  model_race: {} (after {}ms)\n  response_cache: {}\n",
        config.session.model_race, config.session.race_after_ms, config.session.response_cache
    ));
    out.push_str(&format!(
        "  swarm:     enabled={} max_agents={} worktrees={}\n",
        config.swarm.enabled, config.swarm.max_agents, config.swarm.worktrees
    ));
    out.push_str(&format!("  edits:     {}\n", session.edit_stats.label()));

    if usage.is_empty() {
        out.push_str(&format!(
            "  tokens:    ~{} (estimated; the provider has not reported usage yet)\n",
            session.token_count()
        ));
        return out;
    }

    out.push_str(&format!(
        "  input:     {}\n  output:    {}\n",
        usage.input_tokens, usage.output_tokens
    ));
    if let Some(created) = usage.cache_creation_input_tokens {
        out.push_str(&format!("  cache write: {created}\n"));
    }
    if let Some(read) = usage.cache_read_input_tokens {
        out.push_str(&format!("  cache read:  {read}\n"));
    }
    out.push_str(&format!("  total:     {}\n", usage.total()));
    out
}

#[cfg(test)]
#[path = "persist_tests.rs"]
mod tests;
