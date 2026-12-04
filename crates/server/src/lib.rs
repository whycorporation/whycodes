//! Local warm API server (`whycodes serve`).
//!
//! Keeps a fully configured [`Agent`] (MCP, plugins, workspace index, config)
//! alive across HTTP clients so reconnects skip cold startup. Sessions are
//! held in-process and optionally persisted to the same SQLite DB as the TUI.

pub mod heap;
mod keep_warm;
pub mod perm;
pub mod routes;
pub mod v1;

use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;
use whycodes_agent::agent::Agent;
use whycodes_agent::events::CancelFlag;
use whycodes_config::Config;
use whycodes_session::session::Session;

/// One live session handle (async mutex so concurrent chats serialize per id).
pub type SessionHandle = Arc<AsyncMutex<Session>>;

/// Shared state for the warm daemon.
#[derive(Clone)]
pub struct AppState {
    pub agent: Arc<Agent>,
    pub config: Arc<Config>,
    /// Project root used for new sessions and the workspace file index.
    pub project_dir: PathBuf,
    /// In-process session map (warm across requests).
    pub sessions: Arc<std::sync::Mutex<HashMap<String, SessionHandle>>>,
    /// Max agent steps per run (`None` = unlimited). A request may ask for
    /// fewer. `serve` sets it from [`max_turns_from`].
    pub max_turns: Option<usize>,
    /// One permit per run in flight ([`MAX_CONCURRENT_RUNS`]); a request
    /// that finds none is refused instead of queued.
    pub run_slots: Arc<tokio::sync::Semaphore>,
    /// True when MCP / plugins were loaded at startup.
    pub mcp_warm: bool,
    /// Configured MCP servers that did not connect at startup.
    pub mcp_failed: Arc<[String]>,
    /// True when a workspace file index was started.
    pub index_warm: bool,
    /// When the server process started (for `/api/health` uptime).
    pub started_at: std::time::Instant,
    /// Per-session cancel flags for in-flight `/v1` runs.
    pub cancel_flags: Arc<std::sync::Mutex<HashMap<String, CancelFlag>>>,
    /// Permission asks for `/v1` (and auto-approve wrapper for `/api`).
    pub perm: Arc<perm::PermHub>,
    /// Per-session (provider, model) override from `POST /v1/sessions/:id/model`.
    pub session_route: Arc<std::sync::Mutex<HashMap<String, (String, String)>>>,
    /// Bearer token every `/api` and `/v1` request must carry. Loopback is
    /// not a boundary: any web page the user opens can reach 127.0.0.1, and
    /// these routes run tools. Empty refuses every request.
    pub auth_token: Arc<str>,
}

impl AppState {
    pub fn insert_session(&self, session: Session) -> SessionHandle {
        let id = session.id.clone();
        let handle = Arc::new(AsyncMutex::new(session));
        if let Ok(mut map) = self.sessions.lock() {
            map.insert(id, Arc::clone(&handle));
        }
        handle
    }

    /// Keep `session` unless a request loaded the same id first; either way
    /// return the one handle every request shares. Two requests that both
    /// missed the map (after idle eviction) each loaded a copy, and the
    /// second insert replaced the first: a turn running on the replaced
    /// copy then saved over the other's messages.
    pub fn adopt_session(&self, session: Session) -> SessionHandle {
        let Ok(mut map) = self.sessions.lock() else {
            return Arc::new(AsyncMutex::new(session));
        };
        let id = session.id.clone();
        Arc::clone(
            map.entry(id)
                .or_insert_with(|| Arc::new(AsyncMutex::new(session))),
        )
    }

    pub fn get_session(&self, id: &str) -> Option<SessionHandle> {
        self.sessions.lock().ok()?.get(id).cloned()
    }

    /// Drop sessions untouched for `idle` from memory, saving each first; the
    /// next request loads them again from the database. Skips a session that
    /// a request, turn or keep-alive still holds, an empty one, and one that
    /// could not be saved. Returns how many were dropped.
    pub fn evict_idle_sessions(&self, idle: std::time::Duration) -> usize {
        let Ok(mut map) = self.sessions.lock() else {
            return 0;
        };
        let before = map.len();
        map.retain(|_, handle| !evictable(handle, idle));
        before - map.len()
    }

    /// Whether `path` is this daemon's project or a directory inside it.
    /// The daemon serves one project: its token lives in that project's
    /// `serve.lock`, so it must not hand out the sessions of another one.
    pub fn serves_project(&self, path: &std::path::Path) -> bool {
        real_path(path).starts_with(real_path(&self.project_dir))
    }

    pub fn list_session_ids(&self) -> Vec<String> {
        self.sessions
            .lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Path to the shared whycodes SQLite file (same as CLI/TUI).
    pub fn db_path() -> PathBuf {
        whycodes_core::paths::data_dir().join("whycodes.db")
    }

    pub fn open_db() -> Option<whycodes_storage::db::Database> {
        whycodes_storage::db::Database::open(&Self::db_path().to_string_lossy()).ok()
    }

    pub fn register_cancel(&self, session_id: &str, flag: CancelFlag) {
        if let Ok(mut map) = self.cancel_flags.lock() {
            map.insert(session_id.to_string(), flag);
        }
    }

    pub fn take_cancel(&self, session_id: &str) -> Option<CancelFlag> {
        self.cancel_flags.lock().ok()?.remove(session_id)
    }

    pub fn request_cancel(&self, session_id: &str) -> bool {
        match self.cancel_flags.lock() {
            Ok(map) => {
                if let Some(flag) = map.get(session_id) {
                    whycodes_agent::events::request_cancel(flag);
                    true
                } else {
                    false
                }
            }
            Err(_poisoned) => false,
        }
    }
}

/// `path` with links resolved. The part that does not exist (a deleted
/// project, a folder not created yet) is kept as given under its nearest
/// existing ancestor, so it still compares against a resolved root.
fn real_path(path: &std::path::Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(real) = std::fs::canonicalize(ancestor) {
            return real.join(path.strip_prefix(ancestor).unwrap_or(path));
        }
    }
    path.to_path_buf()
}

/// Idle long enough, held by nobody else, non-empty, and saved just now.
/// A memory-only session is never saved, so it stays.
fn evictable(handle: &SessionHandle, idle: std::time::Duration) -> bool {
    let Ok(session) = handle.try_lock() else {
        return false;
    };
    let quiet = chrono::Utc::now() - session.updated_at;
    Arc::strong_count(handle) == 1
        && !session.messages.is_empty()
        && quiet.to_std().is_ok_and(|q| q >= idle)
        && routes::save_session(&session) == Ok(true)
}

/// How often the daemon looks for idle sessions to drop from memory.
pub const SESSION_EVICT_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
/// A session untouched this long leaves memory (it stays in the database).
pub const SESSION_IDLE_EVICT: std::time::Duration = std::time::Duration::from_secs(600);

/// Run [`AppState::evict_idle_sessions`] every `every` for the daemon's life.
pub fn spawn_session_eviction(
    state: AppState,
    every: std::time::Duration,
    idle: std::time::Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(every).await;
            heap::after_eviction(state.evict_idle_sessions(idle));
        }
    })
}

/// Steps one run may take unless [`MAX_TURNS_ENV`] says otherwise. A run
/// that needs more is almost always a loop, and each step is a paid request.
pub const DEFAULT_MAX_TURNS: usize = 200;

/// Env var for the daemon's step ceiling per run; `0` removes it.
pub const MAX_TURNS_ENV: &str = "WHYCODES_SERVE_MAX_TURNS";

/// The ceiling `serve` starts with: [`MAX_TURNS_ENV`] when it is a number
/// (`0` = unlimited), else [`DEFAULT_MAX_TURNS`].
pub fn max_turns_from(env: Option<String>) -> Option<usize> {
    match env.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(0) => None,
        Some(n) => Some(n),
        None => Some(DEFAULT_MAX_TURNS),
    }
}

/// Runs the daemon works on at once, queued ones included. Each holds a
/// session, an event queue and usually a provider stream.
pub const MAX_CONCURRENT_RUNS: usize = 16;

/// Events one run may have waiting for its client. Past this the client is
/// not reading, and the run is cancelled rather than buffered without end.
pub const EVENT_QUEUE_CAP: usize = 4096;

/// Env var that fixes the daemon's bearer token (scripts, SDK launches);
/// unset, `serve` makes a random one.
pub const AUTH_TOKEN_ENV: &str = "WHYCODES_SERVE_TOKEN";

/// The token `serve` requires: [`AUTH_TOKEN_ENV`] when set and non-blank,
/// else 64 random hex chars (two v4 UUIDs, 244 random bits).
pub fn auth_token_from(env: Option<String>) -> String {
    env.map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| {
            format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            )
        })
}

/// Whether `request` carries `Authorization: Bearer <token>` for `want`.
/// Constant time in the token length; an empty `want` matches nothing.
pub fn bearer_matches(request: &axum::http::HeaderMap, want: &str) -> bool {
    let Some(given) = request
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return false;
    };
    !want.is_empty()
        && given.len() == want.len()
        && given
            .bytes()
            .zip(want.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

async fn require_token(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if bearer_matches(request.headers(), &state.auth_token) {
        return next.run(request).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        "missing or wrong bearer token (see .whycodes/serve.lock or WHYCODES_SERVE_TOKEN)",
    )
        .into_response()
}

/// `/api` and `/v1` need [`AppState::auth_token`]; only the read-only
/// share pages (`/s/...`, opened in a browser) do not. No CORS layer: the
/// clients are the TUI and the SDKs, never a web page.
pub fn create_router(state: AppState) -> Router {
    let shares = Router::new().route("/s/{id}", get(routes::share_dispatch));
    Router::new()
        .route("/api/health", get(routes::health))
        .route("/api/tools", get(routes::list_tools))
        .route("/api/models", get(routes::list_models))
        .route("/api/sessions", get(routes::list_sessions))
        .route("/api/session/new", post(routes::create_session))
        .route("/api/session/{id}", get(routes::get_session))
        .route(
            "/api/session/{id}/messages",
            get(routes::get_session_messages),
        )
        .route("/api/session/{id}/chat", post(routes::chat))
        .route("/api/session/{id}/steer", post(routes::steer))
        .route("/v1/health", get(v1::health))
        .route(
            "/v1/sessions",
            get(v1::list_sessions).post(v1::create_session),
        )
        .route("/v1/sessions/{id}", get(v1::get_session))
        .route("/v1/sessions/{id}/run", post(v1::run))
        .route("/v1/sessions/{id}/cancel", post(v1::cancel))
        .route("/v1/sessions/{id}/permission", post(v1::permission))
        .route("/v1/sessions/{id}/question", post(v1::question))
        .route("/v1/sessions/{id}/messages", get(v1::history))
        .route("/v1/sessions/{id}/model", post(v1::set_model))
        .route("/v1/sessions/{id}/rename", post(v1::rename))
        .route("/v1/sessions/{id}/rewind", post(v1::rewind))
        .route("/v1/sessions/{id}/compact", post(v1::compact))
        .route("/v1/models", get(v1::list_models))
        .route("/api/shares", get(routes::list_shares))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_token))
        // Single param route: id may be bare, `foo.json`, or `foo.md`
        // (axum rejects overlapping `/s/{id}` + `/s/{id}.json`).
        .merge(shares)
        .with_state(state)
}

/// What the daemon can say about itself before it is ready.
#[derive(Clone)]
pub struct Boot {
    /// The full router, once [`create_router`] could be called.
    pub ready: tokio::sync::watch::Receiver<Option<Router>>,
    pub auth_token: Arc<str>,
    pub project_dir: PathBuf,
    pub started_at: std::time::Instant,
}

/// The router `serve` listens with from its first moment. A stuck MCP server
/// used to keep the port closed: nothing could tell a starting daemon from a
/// dead one. Health now answers at once (`ready: false`); every other
/// request waits for the full router and is then handled by it.
pub fn create_boot_router(boot: Boot) -> Router {
    Router::new().fallback(boot_dispatch).with_state(boot)
}

async fn boot_dispatch(State(boot): State<Boot>, request: Request) -> Response {
    let mut ready = boot.ready.clone();
    let starting = ready.borrow().is_none();
    if starting && let Some(health) = starting_health(&boot, &request) {
        return health;
    }
    let router = match ready.wait_for(Option::is_some).await {
        Ok(router) => router.clone(),
        // `serve` gave up before it was ready.
        Err(_closed) => None,
    };
    match router {
        Some(router) => tower::ServiceExt::oneshot(router, request)
            .await
            .into_response(),
        None => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// The health answer of a daemon that is still starting; `None` for any
/// other path. Needs the token like the real routes.
fn starting_health(boot: &Boot, request: &Request) -> Option<Response> {
    let path = request.uri().path();
    if path != "/v1/health" && path != "/api/health" {
        return None;
    }
    if !bearer_matches(request.headers(), &boot.auth_token) {
        return Some(StatusCode::UNAUTHORIZED.into_response());
    }
    let project = boot.project_dir.display().to_string();
    let uptime_secs = boot.started_at.elapsed().as_secs();
    if path == "/v1/health" {
        return Some(
            axum::Json(whycodes_protocol::sdk::Handshake {
                protocol: whycodes_protocol::sdk::PROTOCOL_MAJOR,
                version: env!("CARGO_PKG_VERSION").to_string(),
                healthy: true,
                project,
                uptime_secs,
                sessions_in_memory: 0,
                storage_ok: AppState::open_db().is_some(),
                ready: false,
                mcp_failed: Vec::new(),
            })
            .into_response(),
        );
    }
    Some(
        axum::Json(serde_json::json!({
            "status": "starting",
            "version": env!("CARGO_PKG_VERSION"),
            "warm": { "mcp": false, "index": false, "sessions_in_memory": 0 },
            "project": project,
            "uptime_secs": uptime_secs,
        }))
        .into_response(),
    )
}

#[cfg(test)]
mod http_tests;
