//! HTTP handlers for the warm local server.

use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, header},
    response::sse::{Event, KeepAlive, Sse},
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use whycodes_agent::Agent;
use whycodes_agent::events::{TurnEvent, TurnOpts};
use whycodes_session::session::Session;

use crate::AppState;
use crate::perm::{RUN, RunScope};

/// Write `session` to the database. `Ok(false)` for a memory-only
/// session: nothing is written, by request.
pub(crate) fn save_session(session: &Session) -> Result<bool, String> {
    if session.memory_only {
        return Ok(false);
    }
    let db = AppState::open_db().ok_or_else(|| "database unavailable".to_string())?;
    persist_save(&db, session).map(|()| true)
}

fn persist_save(db: &whycodes_storage::db::Database, session: &Session) -> Result<(), String> {
    persist_result(save_to_db_result(session.save_to_db(db)))
}

fn save_to_db_result(
    result: Result<(), whycodes_session::error::SessionError>,
) -> Result<(), String> {
    result.map_err(|e| e.to_string())
}

fn persist_result(result: Result<(), String>) -> Result<(), String> {
    result.map_err(|e| persist_error(&e))
}

fn persist_error(e: &dyn std::fmt::Display) -> String {
    e.to_string()
}

/// Log a failed save; `true` when the session was written.
pub(crate) fn warn_persist(context: &str, result: Result<bool, String>) -> bool {
    match result {
        Ok(written) => written,
        Err(e) => {
            tracing::warn!(error = %e, "{context}");
            false
        }
    }
}

/// Steps one run may take. The daemon's own limit is a ceiling: a request
/// can ask for fewer, not for more.
pub(crate) fn run_turn_limit(requested: Option<usize>, ceiling: Option<usize>) -> Option<usize> {
    let limit = match (requested, ceiling) {
        (Some(requested), Some(ceiling)) => Some(requested.min(ceiling)),
        (requested, ceiling) => requested.or(ceiling),
    };
    limit.map(|n| n.max(1))
}

/// The client's side of a run's events, holding at most `cap` of them.
///
/// The agent sends without waiting, so a client that stops reading would
/// let the queue grow for as long as the run lasts. When `cap` events are
/// waiting, the run is cancelled; what it still sends is delivered in order
/// as the client catches up, so the stream ends normally.
pub(crate) fn bounded_events(
    mut events: tokio::sync::mpsc::UnboundedReceiver<TurnEvent>,
    cap: usize,
    cancel: whycodes_agent::events::CancelFlag,
) -> tokio::sync::mpsc::Receiver<TurnEvent> {
    let (tx, out) = tokio::sync::mpsc::channel(cap);
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            let event = match tx.try_send(event) {
                Ok(()) => continue,
                Err(tokio::sync::mpsc::error::TrySendError::Full(event)) => event,
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => return,
            };
            tracing::warn!("serve: client is not reading its events; cancelling the run");
            whycodes_agent::events::request_cancel(&cancel);
            if tx.send(event).await.is_err() {
                return;
            }
        }
    });
    out
}

/// A slot for one more run, or 429 when [`crate::MAX_CONCURRENT_RUNS`] are
/// already in flight.
pub(crate) fn take_run_slot(
    state: &AppState,
) -> Result<tokio::sync::OwnedSemaphorePermit, StatusCode> {
    Arc::clone(&state.run_slots)
        .try_acquire_owned()
        .map_err(|_full| StatusCode::TOO_MANY_REQUESTS)
}

fn read_share_or(path: &std::path::Path, fallback: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|_| fallback.to_string())
}

/// Resolve share file directories: project .whycodes/shares + global data dir shares.
fn share_search_dirs() -> Vec<PathBuf> {
    share_search_dirs_from(
        std::env::current_dir().ok(),
        Some(whycodes_core::paths::data_dir()),
    )
}

fn share_search_dirs_from(cwd: Option<PathBuf>, data: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(cwd) = cwd {
        dirs.push(whycodes_core::project_dir(&cwd).join("shares"));
    }
    if let Some(data) = data {
        dirs.push(data.join("shares"));
    }
    dirs
}

fn find_share_file(id: &str, ext: &str) -> Option<PathBuf> {
    find_share_file_in(&share_search_dirs(), id, ext)
}

/// A share id is a session id: letters, digits, `-` and `_`. Anything else
/// (`../auth.json`, an absolute path, markup) names no share.
fn is_share_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn find_share_file_in(dirs: &[PathBuf], id: &str, ext: &str) -> Option<PathBuf> {
    let id = id.trim_end_matches(".json").trim_end_matches(".md");
    if !is_share_id(id) {
        return None;
    }
    for dir in dirs {
        let p = dir.join(format!("{id}.{ext}"));
        // A share is a file written here, never a link: a cloned repository
        // could ship one pointing at any file this user can read.
        if std::fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink()) {
            return Some(p);
        }
    }
    None
}

pub(crate) fn system_prompt_for(
    agent: &Agent,
    project: &std::path::Path,
    provider: &str,
    model: &str,
) -> String {
    Agent::with_agents_md(&agent.system_prompt_for_route(provider, model), project)
}

/// Env → config api_key → OAuth store (mirrors CLI `get_api_key`).
pub(crate) async fn resolve_api_key(
    provider: &str,
    config: &whycodes_config::Config,
) -> Option<String> {
    let env_var = format!("{}_API_KEY", provider.to_uppercase());
    if let Ok(key) = std::env::var(&env_var)
        && !key.is_empty()
    {
        whycodes_llm::oauth_refresh::unregister(provider);
        return Some(key);
    }
    if let Some(pc) = config.get_provider(provider)
        && let Some(key) = &pc.api_key
        && !key.is_empty()
    {
        whycodes_llm::oauth_refresh::unregister(provider);
        return Some(key.clone());
    }
    if whycodes_auth::providers::supports_oauth(provider)
        && let Ok(data_dir) = whycodes_config::Config::data_dir()
        && let Some(token) = whycodes_auth::providers::access_token(provider, &data_dir).await
    {
        whycodes_llm::oauth_refresh::register(provider, data_dir);
        return Some(token);
    }
    None
}

pub fn default_provider_model(config: &whycodes_config::Config) -> (String, String) {
    if let Some(dm) = &config.default_model {
        return (dm.provider_id.clone(), dm.model_id.clone());
    }
    // First configured provider + a placeholder model id.
    if let Some((name, _)) = config.providers.iter().next() {
        return (name.clone(), "default".into());
    }
    (
        whycodes_config::DEFAULT_PROVIDER.into(),
        whycodes_config::DEFAULT_MODEL_ID.into(),
    )
}

pub async fn health(State(state): State<AppState>) -> Json<serde_json::Value> {
    let live = state.list_session_ids().len();
    Json(serde_json::json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "warm": {
            "mcp": state.mcp_warm,
            "mcp_failed": &*state.mcp_failed,
            "index": state.index_warm,
            "sessions_in_memory": live,
        },
        "project": state.project_dir.display().to_string(),
        "uptime_secs": state.started_at.elapsed().as_secs(),
        "max_turns": state.max_turns,
    }))
}

pub async fn list_tools(State(state): State<AppState>) -> Json<serde_json::Value> {
    // Prefer the warm agent's profile-aware catalog (core tools + activated).
    let tools: Vec<_> = whycodes_tools::executor::ToolExecutor::new()
        .get_definitions_profile(
            &state.agent.info.permission,
            whycodes_tools::ToolProfile::Core,
        )
        .iter()
        .map(|t| {
            serde_json::json!({
                "name": t.name,
                "description": t.description,
            })
        })
        .collect();
    Json(serde_json::json!({
        "tools": tools,
        "profile": "core",
        "note": "Catalog from warm process; MCP tools may be attached on the agent.",
    }))
}

pub async fn list_models(State(state): State<AppState>) -> Json<serde_json::Value> {
    let mut models: Vec<_> = state
        .config
        .models
        .values()
        .map(|m| {
            serde_json::json!({
                "id": m.model_id,
                "provider": m.provider_id,
            })
        })
        .collect();
    if models.is_empty()
        && let Some(dm) = &state.config.default_model
    {
        models.push(serde_json::json!({
            "id": dm.model_id,
            "provider": dm.provider_id,
            "default": true,
        }));
    }
    let providers: Vec<_> = state
        .config
        .providers
        .keys()
        .map(|k| serde_json::json!({ "id": k }))
        .collect();
    Json(serde_json::json!({ "models": models, "providers": providers }))
}

pub async fn list_sessions(State(state): State<AppState>) -> Json<serde_json::Value> {
    let mut sessions = Vec::new();

    // Warm in-memory first.
    let ids = state.list_session_ids();
    for id in &ids {
        push_live_api_session(&mut sessions, state.get_session(id)).await;
    }

    // Merge this project's SQLite rows not already live (same DB as TUI).
    push_db_api_sessions(&mut sessions, &ids, project_rows(&state));

    Json(serde_json::json!({ "sessions": sessions }))
}

/// The saved sessions of the daemon's project; `None` when the database
/// cannot be read. The database also holds every other project's sessions.
pub(crate) fn project_rows(state: &AppState) -> Option<Vec<whycodes_storage::models::SessionRow>> {
    let mut rows = AppState::open_db().and_then(|db| db.list_sessions().ok())?;
    rows.retain(|row| state.serves_project(std::path::Path::new(&row.project_path)));
    Some(rows)
}

async fn push_live_api_session(
    sessions: &mut Vec<serde_json::Value>,
    handle: Option<crate::SessionHandle>,
) {
    let Some(handle) = handle else {
        return;
    };
    let s = handle.lock().await;
    sessions.push(serde_json::json!({
        "id": s.id,
        "title": s.title,
        "project": s.project_path.display().to_string(),
        "messages": s.messages.len(),
        "updated_at": s.updated_at.to_rfc3339(),
        "source": "memory",
    }));
}

fn push_db_api_sessions(
    sessions: &mut Vec<serde_json::Value>,
    ids: &[String],
    rows: Option<Vec<whycodes_storage::models::SessionRow>>,
) {
    let Some(rows) = rows else {
        return;
    };
    for row in rows {
        if ids.iter().any(|i| i == &row.id) {
            continue;
        }
        sessions.push(serde_json::json!({
            "id": row.id,
            "title": row.title,
            "project": row.project_path,
            "updated_at": row.updated_at,
            "source": "db",
        }));
    }
}

#[derive(Deserialize)]
pub struct CreateSessionRequest {
    pub project: Option<String>,
    /// `false` keeps the session in the daemon's memory only, for its
    /// whole life. Default true: saved to SQLite now and after every turn.
    pub persist: Option<bool>,
}

pub async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Json<serde_json::Value> {
    let project = req
        .project
        .map(PathBuf::from)
        .unwrap_or_else(|| state.project_dir.clone());
    let (provider, model) = default_provider_model(&state.config);
    let prompt = system_prompt_for(&state.agent, &project, &provider, &model);
    let mut session = Session::new(project, prompt);
    session.memory_only = !req.persist.unwrap_or(true);
    let id = session.id.clone();
    let title = session.title.clone();
    // What was written, not what was asked for.
    let persisted = warn_persist(
        "serve: failed to persist new session",
        save_session(&session),
    );
    state.insert_session(session);
    Json(serde_json::json!({
        "session_id": id,
        "title": title,
        "persisted": persisted,
    }))
}

pub async fn get_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let handle = load_or_get_session(&state, &id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;
    let s = handle.lock().await;
    Ok(Json(serde_json::json!({
        "id": s.id,
        "title": s.title,
        "project": s.project_path.display().to_string(),
        "messages": s.messages.len(),
        "token_estimate": s.token_count(),
        "updated_at": s.updated_at.to_rfc3339(),
    })))
}

pub async fn get_session_messages(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let handle = load_or_get_session(&state, &id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;
    let s = handle.lock().await;
    Ok(Json(serde_json::json!({
        "id": s.id,
        "title": s.title,
        "project": s.project_path.display().to_string(),
        "messages": s.messages,
    })))
}

/// Load from memory, else SQLite into the warm map.
pub(crate) async fn load_or_get_session(
    state: &AppState,
    id: &str,
) -> Option<crate::SessionHandle> {
    if let Some(h) = state.get_session(id) {
        return Some(h);
    }
    let db = AppState::open_db()?;
    let session = Session::load_from_db(&db, id).ok().flatten()?;
    // Another project's session is not this daemon's to serve.
    if !state.serves_project(&session.project_path) {
        return None;
    }
    Some(state.adopt_session(session))
}

#[derive(Deserialize)]
pub struct ChatRequest {
    pub message: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub max_turns: Option<usize>,
}

pub async fn chat(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(req): Json<ChatRequest>,
) -> Result<Response, StatusCode> {
    if req.message.trim().is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let handle = load_or_get_session(&state, &session_id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;

    let (def_provider, def_model) = default_provider_model(&state.config);
    let provider = req.provider.unwrap_or(def_provider);
    let model = req.model.unwrap_or(def_model);
    let api_key = match req.api_key.filter(|k| !k.is_empty()) {
        Some(k) => k,
        None => resolve_api_key(&provider, &state.config)
            .await
            .unwrap_or_default(),
    };

    let keep = KeepAlive::new()
        .interval(Duration::from_secs(15))
        .text("ping");

    if api_key.is_empty() && whycodes_llm::provider_requires_api_key(&provider, Some(&state.config))
    {
        let msg = format!(
            "No API key for provider `{provider}`. Set {}_API_KEY, config, or `whycodes auth login`.",
            provider.to_uppercase()
        );
        let stream = async_stream::stream! {
            let payload = serde_json::json!({
                "type": "error",
                "message": msg,
            });
            yield Ok::<_, Infallible>(Event::default().data(payload.to_string()));
            yield Ok(Event::default().data(
                serde_json::json!({"type": "done"}).to_string()
            ));
        };
        return Ok(Sse::new(stream).keep_alive(keep).into_response());
    }

    let max_turns = run_turn_limit(req.max_turns, state.max_turns);
    let slot = take_run_slot(&state)?;
    let agent = Arc::clone(&state.agent);
    let warm_minutes = state.config.session.cache_warm_minutes;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<TurnEvent>();
    // Only a client that stops reading sets this.
    let cancel = whycodes_agent::events::new_cancel_flag();
    let mut rx = bounded_events(rx, crate::EVENT_QUEUE_CAP, Arc::clone(&cancel));
    let steer_id = session_id.clone();
    let scope = RunScope {
        session_id: session_id.clone(),
        auto_approve: true,
        hub: Arc::clone(&state.perm),
    };

    // Run the agent turn on a task so the SSE stream can forward events.
    let chat_task = tokio::spawn(async move {
        let _slot = slot;
        let result = RUN
            .scope(scope, async {
                let mut session = handle.lock().await;
                session.add_user_message(&req.message);
                agent
                    .run_turn_with_events(
                        &mut session,
                        TurnOpts {
                            provider_name: &provider,
                            model: &model,
                            api_key: &api_key,
                            max_turns,
                            events: Some(tx.clone()),
                            cancel: Some(cancel),
                        },
                    )
                    .await
            })
            .await;
        // Persist after the turn (best-effort).
        warn_persist(
            "serve: failed to save session after chat",
            save_session(&*handle.lock().await),
        );
        crate::heap::after_turn();
        let route = (provider.clone(), model.clone(), api_key.clone());
        crate::keep_warm::spawn(Arc::clone(&agent), Arc::clone(&handle), route, warm_minutes);
        replay_unread_steering(&agent, &steer_id, &tx);
        match result {
            Ok(text) => {
                emit_status(&tx, &format!("done:{}chars", text.len()));
                emit_status(&tx, "__whycodes_done__");
            }
            Err(e) => {
                emit_status(&tx, &format!("error:{e}"));
                emit_status(&tx, "__whycodes_done__");
            }
        }
    });

    let stream = async_stream::stream! {
        while let Some(ev) = rx.recv().await {
            if let TurnEvent::Status(ref s) = ev
                && s == "__whycodes_done__"
            {
                break;
            }
            if let Some(payload) = turn_event_json(&ev) {
                yield Ok::<_, Infallible>(Event::default().data(payload.to_string()));
            }
        }
        // Ensure the worker finishes (avoids detach on client drop mid-flight).
        let _ = chat_task.await;
        yield Ok(Event::default().data(
            serde_json::json!({"type": "done"}).to_string()
        ));
    };

    Ok(Sse::new(stream).keep_alive(keep).into_response())
}

pub(crate) fn emit_status(tx: &tokio::sync::mpsc::UnboundedSender<TurnEvent>, status: &str) {
    send_event(tx, TurnEvent::Status(status.to_string()));
}

fn send_event(tx: &tokio::sync::mpsc::UnboundedSender<TurnEvent>, event: TurnEvent) {
    if let Err(e) = tx.send(event) {
        tracing::debug!(error = %e, "serve: chat event channel closed");
    }
}

/// Steering messages a finished turn never read go back to the client, which
/// queues them as its next prompts.
fn replay_unread_steering(
    agent: &Agent,
    session_id: &str,
    tx: &tokio::sync::mpsc::UnboundedSender<TurnEvent>,
) {
    for content in agent.steer_inbox().drain(session_id) {
        let text = whycodes_agent::steer::content_text(&content);
        send_event(tx, TurnEvent::EnqueuePrompt { text });
    }
}

#[derive(Deserialize)]
pub struct SteerRequest {
    pub message: String,
    /// `next_step` (default), `queue` or `urgent`.
    #[serde(default)]
    pub mode: whycodes_agent::steer::SteerMode,
}

/// Queue a message for the turn running on `session_id`; the agent reads it
/// at its next step (`mode` changes when). Text only.
pub async fn steer(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(req): Json<SteerRequest>,
) -> StatusCode {
    if req.message.trim().is_empty() {
        return StatusCode::BAD_REQUEST;
    }
    let content = whycodes_core::types::MessageContent::Text(req.message);
    state
        .agent
        .steer_inbox()
        .push_mode(&session_id, req.mode, content);
    StatusCode::ACCEPTED
}

fn turn_event_json(ev: &TurnEvent) -> Option<serde_json::Value> {
    Some(match ev {
        TurnEvent::TextDelta(text) => {
            serde_json::json!({"type": "text_delta", "text": text})
        }
        TurnEvent::ThinkingDelta(text) => {
            serde_json::json!({"type": "thinking_delta", "text": text})
        }
        TurnEvent::ToolStart { id, name, input } => {
            serde_json::json!({
                "type": "tool_start",
                "id": id,
                "name": name,
                "input": input,
            })
        }
        TurnEvent::ToolEnd {
            id,
            content,
            is_error,
        } => {
            serde_json::json!({
                "type": "tool_end",
                "id": id,
                "content": content,
                "is_error": is_error,
            })
        }
        TurnEvent::Usage(u) => {
            serde_json::json!({
                "type": "usage",
                "input_tokens": u.input_tokens,
                "output_tokens": u.output_tokens,
                "cache_read_input_tokens": u.cache_read_input_tokens,
                "cache_creation_input_tokens": u.cache_creation_input_tokens,
            })
        }
        TurnEvent::Status(s) if s.starts_with("done:") || s.starts_with("error:") => {
            let msg = s.strip_prefix("error:")?;
            serde_json::json!({"type": "error", "message": msg})
        }
        TurnEvent::Status(s) => {
            serde_json::json!({"type": "status", "message": s})
        }
        TurnEvent::Cancelled => {
            serde_json::json!({"type": "cancelled"})
        }
        TurnEvent::Intent {
            kind,
            confidence,
            badge,
            notice_kind,
            notice,
        } => {
            serde_json::json!({
                "type": "intent",
                "kind": kind,
                "confidence": confidence,
                "badge": badge,
                "notice_kind": notice_kind,
                "notice": notice,
            })
        }
        TurnEvent::FileConflict {
            path,
            claimant,
            owner,
        } => {
            serde_json::json!({
                "type": "file_conflict",
                "path": path,
                "claimant": claimant,
                "owner": owner,
            })
        }
        TurnEvent::SwarmStatus {
            active,
            total,
            message,
        } => {
            serde_json::json!({
                "type": "swarm_status",
                "active": active,
                "total": total,
                "message": message,
            })
        }
        TurnEvent::Background {
            id,
            status,
            summary,
        } => {
            serde_json::json!({
                "type": "background",
                "id": id,
                "status": status,
                "summary": summary,
            })
        }
        TurnEvent::EnqueuePrompt { text } => {
            serde_json::json!({
                "type": "enqueue_prompt",
                "text": text,
            })
        }
        TurnEvent::DraftDiscarded { text, thinking } => {
            serde_json::json!({
                "type": "draft_discarded",
                "text": text,
                "thinking": thinking,
            })
        }
        TurnEvent::SwarmMessage { from, to, text } => {
            serde_json::json!({
                "type": "swarm_message",
                "from": from,
                "to": to,
                "text": text,
            })
        }
        TurnEvent::FileStale {
            path,
            reader,
            writer,
        } => {
            serde_json::json!({
                "type": "file_stale",
                "path": path,
                "reader": reader,
                "writer": writer,
            })
        }
        TurnEvent::PermissionAsk {
            request_id,
            tool_name,
            detail,
        } => {
            serde_json::json!({
                "type": "permission_request",
                "request_id": request_id,
                "tool_name": tool_name,
                "detail": detail,
            })
        }
        TurnEvent::QuestionAsk {
            request_id,
            questions,
        } => {
            serde_json::json!({
                "type": "question_request",
                "request_id": request_id,
                "questions": questions,
            })
        }
        TurnEvent::Subagent {
            id,
            kind,
            description,
            status,
            activity,
            elapsed_ms,
            ..
        } => {
            serde_json::json!({
                "type": "subagent",
                "id": id,
                "kind": kind,
                "description": description,
                "status": status,
                "activity": activity,
                "elapsed_ms": elapsed_ms,
            })
        }
        TurnEvent::Todos { todos } => {
            serde_json::json!({
                "type": "todos",
                "count": todos.len(),
                "done": whycodes_core::todo::terminal_count(todos),
            })
        }
        TurnEvent::Panel(update) => match update {
            whycodes_core::PanelUpdate::Clear => {
                serde_json::json!({"type": "panel", "action": "clear"})
            }
            whycodes_core::PanelUpdate::File { path, .. } => {
                serde_json::json!({"type": "panel", "action": "file", "path": path})
            }
            whycodes_core::PanelUpdate::Diff { path, .. } => {
                serde_json::json!({"type": "panel", "action": "diff", "path": path})
            }
            whycodes_core::PanelUpdate::Mermaid { .. } => {
                serde_json::json!({"type": "panel", "action": "mermaid"})
            }
        },
    })
}

// ── share routes (unchanged behaviour) ──────────────────────────────────────

pub async fn list_shares() -> Json<serde_json::Value> {
    let mut shares = Vec::new();
    for dir in share_search_dirs() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) == Some("json")
                    && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                {
                    shares.push(serde_json::json!({
                        "id": stem,
                        "json": format!("/s/{stem}.json"),
                        "md": format!("/s/{stem}.md"),
                        "view": format!("/s/{stem}"),
                        "path": path.display().to_string(),
                    }));
                }
            }
        }
    }
    Json(serde_json::json!({ "shares": shares }))
}

/// Dispatch share by extension embedded in `:id` (`uuid`, `uuid.json`, `uuid.md`).
pub async fn share_dispatch(Path(id): Path<String>) -> Response {
    if id.ends_with(".json") {
        return share_json(Path(id)).await;
    }
    if id.ends_with(".md") {
        return share_markdown(Path(id)).await;
    }
    share_view(Path(id)).await
}

pub async fn share_view(Path(id): Path<String>) -> Response {
    let id = id
        .trim_end_matches(".json")
        .trim_end_matches(".md")
        .to_string();
    let md = match find_share_file(&id, "md") {
        Some(p) => read_share_or(&p, "(empty)"),
        None => match find_share_file(&id, "json") {
            Some(p) => read_share_or(&p, "Share not found"),
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    Html(format!(
                        "<h1>Share not found</h1><p>id={}</p>",
                        html_escape(&id)
                    )),
                )
                    .into_response();
            }
        },
    };
    let escaped = html_escape(&md);
    let html = format!(
        r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>Share {id}</title>
<style>
body {{ font-family: system-ui, sans-serif; max-width: 52rem; margin: 2rem auto; padding: 0 1rem; }}
pre {{ white-space: pre-wrap; background: #f6f8fa; padding: 1rem; border-radius: 6px; }}
a {{ color: #0969da; }}
</style></head>
<body>
<p><a href="/s/{id}.md">markdown</a> · <a href="/s/{id}.json">json</a></p>
<pre>{escaped}</pre>
</body></html>"#
    );
    Html(html).into_response()
}

async fn share_json(Path(id): Path<String>) -> Response {
    let id = id.trim_end_matches(".json").to_string();
    match find_share_file(&id, "json") {
        Some(p) => match std::fs::read_to_string(p) {
            Ok(body) => (
                [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
                body,
            )
                .into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        },
        None => (StatusCode::NOT_FOUND, "Share not found").into_response(),
    }
}

async fn share_markdown(Path(id): Path<String>) -> Response {
    let id = id.trim_end_matches(".md").to_string();
    match find_share_file(&id, "md") {
        Some(p) => match std::fs::read_to_string(p) {
            Ok(body) => (
                [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
                body,
            )
                .into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        },
        None => (StatusCode::NOT_FOUND, "Share not found").into_response(),
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
#[path = "routes_tests.rs"]
mod tests;
