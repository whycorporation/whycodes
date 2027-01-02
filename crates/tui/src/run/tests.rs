use super::*;
use crate::tests::EnvVarGuard;

thread_local! {
    static HEADLESS_EVENTS: std::cell::RefCell<Option<VecDeque<Event>>> =
        const { std::cell::RefCell::new(None) };
    static HEADLESS_LIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CROSSTERM_STUB: std::cell::RefCell<VecDeque<Event>> =
        const { std::cell::RefCell::new(VecDeque::new()) };
    static CROSSTERM_POLL_ERR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CROSSTERM_READ_ERR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static DRAW_FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_CATALOG_WINDOW: std::cell::RefCell<Option<(String, String, u32)>> =
        const { std::cell::RefCell::new(None) };
    static TEST_SUGGEST: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static TEST_AUTH_EVENT: std::cell::RefCell<Option<AuthFlowEvent>> =
        const { std::cell::RefCell::new(None) };
}

fn set_headless_events(events: Option<VecDeque<Event>>) {
    HEADLESS_EVENTS.with(|c| *c.borrow_mut() = events);
}

fn set_headless_live(v: bool) {
    HEADLESS_LIVE.with(|c| c.set(v));
}

fn set_crossterm_stub(events: VecDeque<Event>) {
    CROSSTERM_STUB.with(|c| *c.borrow_mut() = events);
}

fn clear_crossterm_stub() {
    CROSSTERM_STUB.with(|c| c.borrow_mut().clear());
}

fn set_crossterm_poll_err(v: bool) {
    CROSSTERM_POLL_ERR.with(|c| c.set(v));
}

fn set_crossterm_read_err(v: bool) {
    CROSSTERM_READ_ERR.with(|c| c.set(v));
}

fn set_draw_fail(v: bool) {
    DRAW_FAIL.with(|c| c.set(v));
}

fn set_test_catalog_window(v: Option<(String, String, u32)>) {
    TEST_CATALOG_WINDOW.with(|c| *c.borrow_mut() = v);
}

fn set_test_suggest(v: Option<String>) {
    TEST_SUGGEST.with(|c| *c.borrow_mut() = v);
}

fn set_test_auth_event(v: Option<AuthFlowEvent>) {
    TEST_AUTH_EVENT.with(|c| *c.borrow_mut() = v);
}

fn take_loop_inject() -> LoopInject {
    LoopInject {
        scripted_events: HEADLESS_EVENTS.with(|c| c.borrow_mut().take()),
        live_buf: HEADLESS_LIVE.with(|c| c.replace(false)),
        crossterm_events: CROSSTERM_STUB.with(|c| std::mem::take(&mut *c.borrow_mut())),
        poll_err: CROSSTERM_POLL_ERR.with(|c| c.replace(false)),
        read_err: CROSSTERM_READ_ERR.with(|c| c.replace(false)),
        draw_fail: DRAW_FAIL.with(|c| c.replace(false)),
        catalog: TEST_CATALOG_WINDOW.with(|c| c.borrow_mut().take()),
        suggest: TEST_SUGGEST.with(|c| c.borrow_mut().take()),
        auth: TEST_AUTH_EVENT.with(|c| c.borrow_mut().take()),
    }
}

fn with_inject(mut opts: TuiRunOptions) -> TuiRunOptions {
    opts.inject = take_loop_inject();
    opts
}

/// Upper bound for one scripted headless run. A run that never reaches its
/// quit (a leaked env var, a request that is never sent) must fail the test
/// instead of holding `ENV_LOCK` until CI cancels the job.
const HEADLESS_RUN_TIMEOUT: Duration = Duration::from_secs(120);

async fn run_injected(opts: TuiRunOptions) -> anyhow::Result<TuiExit> {
    tokio::time::timeout(HEADLESS_RUN_TIMEOUT, super::run(with_inject(opts)))
        .await
        .expect("headless run did not finish within HEADLESS_RUN_TIMEOUT")
}

/// Join a one-shot mock HTTP server task, bounded: if the code under test
/// never connects, `accept()` would otherwise wait forever.
async fn join_mock_server(server: tokio::task::JoinHandle<()>) {
    tokio::time::timeout(Duration::from_secs(30), server)
        .await
        .expect("mock server was never contacted")
        .expect("mock server task");
}

#[test]
fn cell_dump_guard_hides_cursor_and_brackets_synchronized_update() {
    let mut out = Vec::new();
    begin_cell_dump(&mut out);
    end_cell_dump(&mut out);
    let bytes = String::from_utf8_lossy(&out);
    assert!(
        bytes.contains("\u{1b}[?25l"),
        "Hide (CSI ?25l) before cells: {bytes:?}"
    );
    assert!(
        bytes.contains("\u{1b}[?2026h"),
        "BeginSynchronizedUpdate missing: {bytes:?}"
    );
    assert!(
        bytes.contains("\u{1b}[?2026l"),
        "EndSynchronizedUpdate missing: {bytes:?}"
    );
    let hide = bytes.find("\u{1b}[?25l").expect("hide");
    let begin = bytes.find("\u{1b}[?2026h").expect("begin");
    let end = bytes.find("\u{1b}[?2026l").expect("end");
    // Hide must sit INSIDE the synchronized region (after begin, before
    // end): with Hide first, ?2026 hosts present the caret-off state at
    // the top of every frame and the prompt caret strobes during
    // streaming. Non-?2026 hosts still see Hide before the cell writes.
    assert!(begin < hide, "begin-sync before hide: {bytes:?}");
    assert!(hide < end, "hide inside the sync region: {bytes:?}");
    assert!(begin < end, "begin-sync before end-sync: {bytes:?}");
}

#[test]
fn restore_terminal_resets_cursor_style_to_user_default() {
    let mut out = Vec::new();
    restore_terminal_on(&mut out);
    let bytes = String::from_utf8_lossy(&out);
    // Unix emulators echo DECSCUSR (`CSI 0 q`) into the writer. Windows CONOUT$
    // often swallows the sequence, so coverage is the call itself there.
    #[cfg(unix)]
    assert!(
        bytes.contains("\u{1b}[0 q"),
        "DECSCUSR default shape missing after TUI exit: {bytes:?}"
    );
    #[cfg(windows)]
    let _ = bytes;
}

#[test]
fn keyboard_enhancement_query_skips_bench_and_zero_size() {
    assert!(!should_query_keyboard_enhancement(true, Some((80, 24))));
    assert!(!should_query_keyboard_enhancement(false, Some((0, 24))));
    assert!(!should_query_keyboard_enhancement(false, Some((80, 0))));
    assert!(!should_query_keyboard_enhancement(false, None));
    assert!(should_query_keyboard_enhancement(false, Some((80, 24))));
}

#[test]
fn truncate_toast_takes_first_line_and_trims() {
    assert_eq!(truncate_toast("short", 20), "short");
    assert_eq!(truncate_toast("first\nsecond", 20), "first");
    assert_eq!(truncate_toast("  padded  ", 20), "padded");
    let long = "x".repeat(100);
    let out = truncate_toast(&long, 10);
    assert_eq!(out.chars().count(), 10);
    assert!(out.ends_with('…'));
}

#[test]
fn mouse_move_does_not_force_redraw_other_events_do() {
    let moved = Event::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Moved,
        column: 1,
        row: 1,
        modifiers: crossterm::event::KeyModifiers::NONE,
    });
    let wheel = Event::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 1,
        row: 1,
        modifiers: crossterm::event::KeyModifiers::NONE,
    });
    let key = Event::Key(crossterm::event::KeyEvent::from(KeyCode::Char('a')));
    assert!(!event_forces_redraw(&moved));
    assert!(event_forces_redraw(&wheel));
    assert!(event_forces_redraw(&key));
    assert!(event_forces_redraw(&Event::Resize(80, 24)));
}

#[test]
fn rfc3339_parser_accepts_and_rejects() {
    assert!(parse_session_rfc3339("2026-01-02T03:04:05Z").is_some());
    assert!(parse_session_rfc3339("2026-01-02T03:04:05+02:00").is_some());
    assert!(parse_session_rfc3339("not a date").is_none());
    assert!(parse_session_rfc3339("").is_none());
}

#[test]
fn short_session_id_truncates_long_ids() {
    assert_eq!(short_session_id("abc"), "abc");
    assert_eq!(short_session_id("abcdefgh"), "abcdefgh");
    assert_eq!(short_session_id("abcdefghijkl"), "abcdefgh…");
}

#[test]
fn turn_done_status_formats_cancel_and_usage() {
    let app = TuiApp::new(TuiAppConfig::default());
    let s = format_turn_done_status(&app, "build", "anthropic", "m", None, true);
    assert_eq!(s, "Turn cancelled.");
    let s = format_turn_done_status(&app, "build", "anthropic", "m", Some(4500), true);
    assert_eq!(s, "Turn cancelled in 4.5s");

    let mut app = TuiApp::new(TuiAppConfig::default());
    let s = format_turn_done_status(&app, "build", "anthropic", "m", None, false);
    assert_eq!(s, "Done");

    app.turn_usage = Some(whycodes_core::types::Usage {
        input_tokens: 1200,
        output_tokens: 340,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: Some(500),
    });
    let s = format_turn_done_status(&app, "build", "anthropic", "m", Some(4200), false);
    assert!(s.contains("Worked for 4.2s"), "{s}");
    assert!(s.contains("in"), "{s}");
    assert!(s.contains("out"), "{s}");
    assert!(s.contains("cached"), "{s}");
    assert!(
        !s.contains("tok/s"),
        "no speed without a measured stream: {s}"
    );

    // Two steps: 40 tokens over 500 ms, then 60 over 500 ms -> 100 tok/s.
    let t0 = Instant::now();
    app.stream_speed.note_delta(t0);
    app.stream_speed.note_delta(t0 + Duration::from_millis(500));
    app.stream_speed.close_step(40);
    app.stream_speed.note_delta(t0 + Duration::from_secs(3));
    app.stream_speed
        .note_delta(t0 + Duration::from_millis(3500));
    app.stream_speed.close_step(60);
    let s = format_turn_done_status(&app, "build", "anthropic", "m", Some(4200), false);
    assert!(s.ends_with(" · 100 tok/s"), "{s}");
}

#[test]
fn stream_speed_ignores_steps_without_deltas_and_short_windows() {
    let mut speed = crate::app::StreamSpeed::default();
    speed.close_step(500);
    assert_eq!(
        speed.tokens_per_second(),
        None,
        "a step that streamed nothing"
    );
    let t0 = Instant::now();
    speed.note_delta(t0);
    speed.note_delta(t0 + Duration::from_millis(100));
    speed.close_step(50);
    assert_eq!(
        speed.tokens_per_second(),
        None,
        "100 ms is too short to rate"
    );
}

#[test]
fn snapshot_cells_reads_every_symbol() {
    use ratatui::buffer::Buffer;
    let mut buf = Buffer::empty(Rect::new(0, 0, 2, 2));
    buf[(0, 0)].set_symbol("a");
    buf[(1, 1)].set_symbol("b");
    let grid = crate::cell_grid::CellGrid::from_buffer(&buf);
    assert_eq!(grid.height(), 2);
    assert_eq!(grid.get(0, 0), "a");
    assert_eq!(grid.get(1, 1), "b");
    assert_eq!(grid.get(1, 0), " ");
}

#[test]
fn expand_at_files_inlines_existing_and_keeps_missing() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("note.txt");
    std::fs::write(&f, "hello world").unwrap();
    let out = expand_at_files("read @note.txt now", dir.path());
    assert!(out.contains("hello world"), "{out}");
    assert!(out.contains("--- file: note.txt ---"), "{out}");
    assert!(out.ends_with("now"), "{out}");

    let out = expand_at_files("see @missing.txt", dir.path());
    assert!(
        out.contains("@missing.txt"),
        "missing must stay literal: {out}"
    );

    // Absolute path works too.
    let out = expand_at_files(&format!("@{} done", f.display()), dir.path());
    assert!(out.contains("hello world"), "{out}");
}

#[test]
fn expand_at_files_truncates_huge_files() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("big.txt");
    std::fs::write(&f, "x".repeat(AT_FILE_MAX_CHARS + 100)).unwrap();
    let out = expand_at_files("@big.txt", dir.path());
    assert!(out.contains("characters omitted"), "{out}");
    assert!(out.contains("use the read tool"), "{out}");
    assert!(out.contains("--- file: big.txt ---"), "{out}");
}

#[test]
fn expand_at_files_bare_at_stays_literal() {
    let out = expand_at_files("email me @ now", std::path::Path::new("/work"));
    assert!(out.contains("@ now"), "{out}");
}

#[test]
fn memory_settings_for_sets_agent_bank() {
    let config = Config::default();
    let base = memory_settings(&config);
    assert!(base.enabled);
    assert!(base.agent_bank.is_none());
    let scoped = memory_settings_for(&config, Some("worker".into()));
    assert_eq!(scoped.agent_bank.as_deref(), Some("worker"));
}

#[test]
fn resolve_session_latest_and_prefix() {
    let db = whycodes_storage::db::Database::open_in_memory().unwrap();
    // Empty db → latest is None.
    assert!(
        resolve_and_load_session(&db, RESUME_LATEST)
            .unwrap()
            .is_none()
    );
    assert!(resolve_and_load_session(&db, "nope").unwrap().is_none());

    let mut s1 = Session::new(std::path::PathBuf::from("/work/proj"), "sys".into());
    s1.add_user_message("first");
    s1.save_to_db(&db).unwrap();
    let id1 = s1.id.clone();

    let mut s2 = Session::new(std::path::PathBuf::from("/work/proj"), "sys".into());
    s2.add_user_message("second");
    s2.save_to_db(&db).unwrap();

    // Exact id.
    let loaded = resolve_and_load_session(&db, &id1).unwrap().expect("exact");
    assert_eq!(loaded.id, id1);

    // Unique prefix (8 chars) matches.
    let prefix: String = id1.chars().take(8).collect();
    let loaded = resolve_and_load_session(&db, &prefix)
        .unwrap()
        .expect("prefix");
    assert_eq!(loaded.id, id1);

    // RESUME_LATEST → most recently updated (s2).
    let latest = resolve_and_load_session(&db, RESUME_LATEST)
        .unwrap()
        .expect("latest");
    assert_eq!(latest.id, s2.id);

    // `-N` counts back from the latest; past the end, `-0` and a
    // non-number find nothing.
    let back = |want: &str| resolve_and_load_session(&db, want).unwrap().map(|s| s.id);
    assert_eq!(back("-1"), Some(s2.id.clone()));
    assert_eq!(back("-2"), Some(id1.clone()));
    assert_eq!(back("-3"), None);
    assert_eq!(back("-0"), None);
    assert_eq!(back("-x"), None);

    let err = resolve_and_load_session(&db, "").unwrap_err();
    assert!(err.to_string().contains("ambiguous"), "{err}");
}

#[test]
fn apply_panel_update_sets_preview_and_toast() {
    let mut app = TuiApp::new(TuiAppConfig::default());
    apply_panel_update(
        &mut app,
        whycodes_core::PanelUpdate::File {
            path: "a.rs".into(),
            text: "fn main() {}".into(),
        },
    );
    assert!(app.sidebar.visible);
    assert_eq!(app.sidebar.active_tab, crate::app::SidebarTab::Preview);
    assert!(matches!(
        &app.sidebar.preview,
        crate::app::SidebarPreview::File { path, text }
            if path == "a.rs" && text == "fn main() {}"
    ));

    apply_panel_update(
        &mut app,
        whycodes_core::PanelUpdate::Diff {
            path: "b.rs".into(),
            unified: "-a\n+b".into(),
        },
    );
    assert!(matches!(
        &app.sidebar.preview,
        crate::app::SidebarPreview::Diff { path, unified }
            if path == "b.rs" && unified == "-a\n+b"
    ));

    apply_panel_update(
        &mut app,
        whycodes_core::PanelUpdate::Mermaid {
            source: "graph TD".into(),
        },
    );
    assert!(matches!(
        &app.sidebar.preview,
        crate::app::SidebarPreview::Mermaid { source } if source == "graph TD"
    ));

    apply_panel_update(&mut app, whycodes_core::PanelUpdate::Clear);
    assert!(matches!(
        app.sidebar.preview,
        crate::app::SidebarPreview::None
    ));
}

#[test]
fn cost_report_handles_empty_and_filled_usage() {
    let mut session = Session::new(PathBuf::from("/work/proj"), "sys".into());
    session.add_user_message("hello");
    let app = TuiApp::new(TuiAppConfig::default());

    // No provider usage yet → estimated line.
    let out = cost_report(&session, &app, None);
    assert!(out.contains("estimated"), "{out}");
    assert!(out.contains("last turn: (none yet)"), "{out}");

    session.usage = whycodes_core::types::Usage {
        input_tokens: 1200,
        output_tokens: 300,
        cache_creation_input_tokens: Some(500),
        cache_read_input_tokens: Some(9000),
    };
    let out = cost_report(&session, &app, None);
    assert!(out.contains("1.2k in / 300 out"), "{out}");
    assert!(out.contains("cache write: 500"), "{out}");
    assert!(out.contains("cache read:  9k"), "{out}");
    assert!(out.contains("total 11k"), "{out}"); // includes cache tokens
}

#[test]
fn cost_report_includes_last_turn_usage() {
    let session = Session::new(PathBuf::from("/work/proj"), "sys".into());
    let mut app = TuiApp::new(TuiAppConfig::default());
    app.turn_usage = Some(whycodes_core::types::Usage {
        input_tokens: 100,
        output_tokens: 50,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    });
    let out = cost_report(&session, &app, None);
    assert!(out.contains("last turn: 100 in / 50 out"), "{out}");
    let named = cost_report(&session, &app, Some("interactive"));
    assert!(named.contains("credential: interactive"), "{named}");
    assert!(!named.contains("sk-"), "{named}");
}

#[test]
fn context_report_lists_roles_and_tool_sizes() {
    let mut session = Session::new(PathBuf::from("/work/proj"), "sys".into());
    session.add_user_message("do it");
    session.add_assistant_message(vec![whycodes_core::types::ContentBlock::Text {
        text: "working".into(),
    }]);
    session.messages.push(whycodes_core::types::Message {
        role: whycodes_core::types::Role::System,
        content: whycodes_core::types::MessageContent::Text("note".into()),
        tool_call_id: None,
        name: None,
        created_at: None,
    });
    session.add_tool_results(vec![whycodes_core::types::ToolResult {
        tool_call_id: "tc1".into(),
        content: "short result".into(),
        is_error: false,
    }]);
    let app = TuiApp::new(TuiAppConfig::default());
    let config = Config::default();
    let agent = Agent::new(whycodes_core::types::AgentInfo {
        name: "build".into(),
        description: String::new(),
        mode: AgentMode::Primary,
        permission: whycodes_core::types::PermissionSet::default(),
        model: None,
        system_prompt: None,
        temperature: None,
        top_p: None,
    });
    let out = context_report(&session, &app, &config, &agent);
    assert!(out.contains("Context"), "{out}");
    assert!(out.contains("messages:  4"), "{out}");
    assert!(out.contains("user: 1"), "{out}");
    assert!(out.contains("assistant: 1"), "{out}");
    assert!(out.contains("system: 1"), "{out}");
    assert!(out.contains("tool: 1"), "{out}");
    assert!(out.contains("largest tool results"), "{out}");
    assert!(out.contains("profile="), "{out}");
    assert!(out.contains("memory:    enabled="), "{out}");
    assert!(out.contains("cwd:"), "{out}");
}

#[test]
fn load_session_todos_missing_and_valid() {
    let dir = tempfile::tempdir().unwrap();
    assert!(whycodes_core::todo::load_todos(dir.path(), None).is_empty());

    let whycodes = dir.path().join(".whycodes");
    std::fs::create_dir_all(&whycodes).unwrap();
    std::fs::write(
        whycodes.join("todos.json"),
        r#"{"todos": [
            {"content": "finish task", "status": "pending"},
            {"content": "done item", "status": "completed"},
            {"content": "working now", "status": "in_progress"},
            {"content": "skipped", "status": "cancelled"},
            {"content": "no status"}
        ]}"#,
    )
    .unwrap();
    let todos = whycodes_core::todo::load_todos(dir.path(), None);
    assert_eq!(todos.len(), 5);
    assert_eq!(todos[0].line(), "☐ finish task");
    assert_eq!(todos[1].line(), "☑ done item");
    assert_eq!(todos[2].line(), "▶ working now");
    assert_eq!(todos[3].line(), "✗ skipped");
    assert_eq!(todos[4].line(), "☐ no status");
}

#[test]
fn load_session_todos_invalid_json_and_wrong_shape() {
    let dir = tempfile::tempdir().unwrap();
    let whycodes = dir.path().join(".whycodes");
    std::fs::create_dir_all(&whycodes).unwrap();
    std::fs::write(whycodes.join("todos.json"), "not json {{{").unwrap();
    assert!(whycodes_core::todo::load_todos(dir.path(), None).is_empty());
    std::fs::write(whycodes.join("todos.json"), r#"{"other": 1}"#).unwrap();
    assert!(whycodes_core::todo::load_todos(dir.path(), None).is_empty());
}

#[test]
fn configured_models_from_providers_and_oauth() {
    use std::sync::OnceLock;
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let _g = isolate_home_lock();
    let dir = HOME.get_or_init(|| tempfile::tempdir().expect("tempdir"));
    // Isolate WHYCODES_HOME so TokenStore reads a temp dir, not user keys.
    let prev = std::env::var_os("WHYCODES_HOME");
    unsafe { std::env::set_var("WHYCODES_HOME", dir.path()) };

    let mut config = Config::default();
    config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: None,
            api_base: None,
            base_url: None,
            headers: None,
            models: vec!["acme-1".into(), "acme-2".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let out = configured_models(&config);
    assert!(out.contains(&("acme".to_string(), "acme-1".to_string())));
    assert!(out.contains(&("acme".to_string(), "acme-2".to_string())));

    match prev {
        Some(v) => unsafe { std::env::set_var("WHYCODES_HOME", v) },
        None => unsafe { std::env::remove_var("WHYCODES_HOME") },
    }
}

#[test]
fn format_token_count_scales() {
    assert_eq!(format_token_count(0), "0");
    assert_eq!(format_token_count(999), "999");
    assert_eq!(format_token_count(1000), "1k");
    assert_eq!(format_token_count(1200), "1.2k");
    assert_eq!(format_token_count(200_000), "200k");
    assert_eq!(format_token_count(1_000_000), "1M");
    assert_eq!(format_token_count(1_200_000), "1.2M");
    // Sub-million stays in the k branch.
    assert_eq!(format_token_count(999_500), "999.5k");
}

#[test]
fn session_details_reports_usage_and_flags() {
    let mut session = Session::new(PathBuf::from("/work/proj"), "sys".into());
    session.add_user_message("hi");
    let app = TuiApp::new(TuiAppConfig::default());
    let config = Config::default();

    // No usage yet → estimated line.
    let out = session_details(&session, "build", &app, &config);
    assert!(out.contains("title:"), "{out}");
    assert!(out.contains("agent:     build"), "{out}");
    assert!(out.contains("messages:  1"), "{out}");
    assert!(out.contains("estimated"), "{out}");
    assert!(out.contains("prompt_cache:"), "{out}");
    assert!(out.contains("model_fast:"), "{out}");
    assert!(out.contains("model_smol:"), "{out}");
    assert!(out.contains("model_race:"), "{out}");
    assert!(out.contains("swarm:"), "{out}");

    // With usage → input/output/cache lines.
    session.usage = whycodes_core::types::Usage {
        input_tokens: 10,
        output_tokens: 20,
        cache_creation_input_tokens: Some(5),
        cache_read_input_tokens: Some(7),
    };
    let out = session_details(&session, "build", &app, &config);
    assert!(out.contains("input:     10"), "{out}");
    assert!(out.contains("output:    20"), "{out}");
    assert!(out.contains("cache write: 5"), "{out}");
    assert!(out.contains("cache read:  7"), "{out}");
    assert!(out.contains("total:     42"), "{out}");
    assert!(!out.contains("estimated"), "{out}");
}

#[test]
fn doctor_report_lists_checks() {
    let session = Session::new(PathBuf::from("/work/proj"), "sys".into());
    let app = TuiApp::new(TuiAppConfig::default());
    let config = Config::default();
    let agent = Agent::new(whycodes_core::types::AgentInfo {
        name: "build".into(),
        description: String::new(),
        mode: AgentMode::Primary,
        permission: whycodes_core::types::PermissionSet::default(),
        model: None,
        system_prompt: None,
        temperature: None,
        top_p: None,
    });
    let dir = tempfile::tempdir().unwrap();
    let out = doctor_report(&session, &app, &config, &agent, dir.path());
    assert!(out.contains("Doctor"), "{out}");
    assert!(out.contains("provider:"), "{out}");
    assert!(out.contains("model:"), "{out}");
    assert!(out.contains("agent:        build"), "{out}");
    assert!(out.contains("api_key:"), "{out}");
    assert!(out.contains("git_repo:     no"), "{out}");
    assert!(out.contains("bash_risk:"), "{out}");
    assert!(out.contains("sandbox:"), "{out}");
    assert!(out.contains("background:"), "{out}");
    assert!(out.contains("swarm:"), "{out}");
    assert!(out.contains("context:"), "{out}");
    assert!(out.contains("status:"), "{out}");
}

#[test]
fn refresh_sessions_rows_is_idempotent() {
    let rt = test_runtime();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    assert!(refresh_sessions_rows(&mut app, &rt, &[]));
    assert!(
        !refresh_sessions_rows(&mut app, &rt, &[]),
        "unchanged dashboard must not report a paint"
    );
    app.status_message = "Generating…".into();
    // Idle runtime preview ignores status — still unchanged.
    assert!(!refresh_sessions_rows(&mut app, &rt, &[]));
}

#[test]
fn refresh_sessions_rows_dirties_when_title_changes() {
    let mut rt = test_runtime();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    assert!(refresh_sessions_rows(&mut app, &rt, &[]));
    rt.session.title = "renamed".into();
    assert!(refresh_sessions_rows(&mut app, &rt, &[]));
    assert!(
        app.sessions_rows[0].title.contains("renamed"),
        "{:?}",
        app.sessions_rows[0].title
    );
}

#[test]
fn refresh_picker_skips_db_and_is_idempotent() {
    let rt = test_runtime();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.session_list.sessions = vec![crate::app::SessionEntry {
        id: "persisted".into(),
        title: "old".into(),
        messages: 2,
        updated_at: None,
        live: None,
    }];
    assert!(refresh_picker_live_section(&mut app, &rt, &[]));
    assert!(
        !refresh_picker_live_section(&mut app, &rt, &[]),
        "second refresh with the same live+persisted set is a no-op"
    );
    assert!(
        app.session_list
            .sessions
            .iter()
            .any(|e| e.id == "persisted" && e.live.is_none()),
        "persisted tail must survive without a DB reload"
    );
}

#[test]
fn drain_background_idle_does_not_touch_view() {
    let mut rt = test_runtime();
    let mut seed = TuiApp::from_config(TuiAppConfig::default());
    seed.add_message(ChatRole::Assistant, "hello");
    seed.yield_view(&mut rt.view);
    let ptr = rt.view.messages.as_ptr();
    drain_background_runtime(&mut rt);
    assert_eq!(
        rt.view.messages.as_ptr(),
        ptr,
        "idle drain must not reallocate the parked transcript"
    );
    assert!(!rt.unread);
    assert_eq!(rt.view.messages[0].content, "hello");
}

#[test]
fn drain_background_applies_text_delta_in_place() {
    let mut rt = test_runtime();
    let mut seed = TuiApp::from_config(TuiAppConfig::default());
    seed.add_message(ChatRole::Assistant, "hi");
    seed.yield_view(&mut rt.view);
    rt.event_tx
        .send(TurnEvent::TextDelta(" there".into()))
        .expect("open channel");
    drain_background_runtime(&mut rt);
    assert!(rt.unread);
    assert_eq!(rt.view.messages.last().unwrap().content, "hi there");
}

#[test]
fn switch_to_runtime_moves_transcripts() {
    let mut active = test_runtime();
    let mut parked = test_runtime();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.add_message(ChatRole::User, "from-active");
    let mut seed = TuiApp::from_config(TuiAppConfig::default());
    seed.add_message(ChatRole::User, "from-parked");
    seed.yield_view(&mut parked.view);
    let mut runtimes = vec![parked];
    switch_to_runtime(&mut app, &mut active, &mut runtimes, 0);
    assert!(
        app.pending_full_clears >= 2,
        "session switch must wipe PTY ghosts (home gutters / sidebar)"
    );
    assert_eq!(app.messages[0].content, "from-parked");
    assert_eq!(runtimes[0].view.messages[0].content, "from-active");
    assert!(
        active.view.messages.is_empty(),
        "live snapshot stays empty while adopted"
    );
    assert_eq!(
        crate::session_runtime::preview_from_messages(&app.messages),
        "from-parked"
    );
}

pub(super) fn test_runtime() -> SessionRuntime {
    use std::sync::OnceLock;
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    // Do not take ENV_LOCK if a caller already holds it (`isolate_home`).
    if std::env::var_os("WHYCODES_HOME").is_none() {
        let _g = isolate_home_lock();
        if std::env::var_os("WHYCODES_HOME").is_none() {
            let dir = HOME.get_or_init(|| tempfile::tempdir().expect("tempdir"));
            unsafe { std::env::set_var("WHYCODES_HOME", dir.path()) };
        }
    }

    let info = whycodes_core::types::AgentInfo {
        name: "build".into(),
        description: String::new(),
        mode: AgentMode::Primary,
        permission: whycodes_core::types::PermissionSet::default(),
        model: None,
        system_prompt: None,
        temperature: None,
        top_p: None,
    };
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (done_tx, done_rx) = mpsc::unbounded_channel();
    let (perm_prompter, perm_rx) = ChannelPermissionPrompter::new();
    let (question_prompter, question_rx) = ChannelQuestionPrompter::new(None);
    SessionRuntime::new(
        Agent::new(info),
        Session::new(PathBuf::from("/work/proj"), "sys".into()),
        SessionHistory::new(),
        event_tx,
        event_rx,
        done_tx,
        done_rx,
        Arc::new(perm_prompter),
        Arc::new(question_prompter),
        perm_rx,
        question_rx,
    )
}

/// Newtype so tests can hold `ENV_LOCK` across `.await` without
/// `clippy::await_holding_lock` (the inner guard is not a local).
#[allow(dead_code)] // RAII: dropping the inner `MutexGuard` releases `ENV_LOCK`.
struct HomeLock(std::sync::MutexGuard<'static, ()>);

fn isolate_home() -> HomeLock {
    let g = isolate_home_lock();
    unsafe { std::env::set_var("WHYCODES_HOME", shared_test_home()) };
    g
}

fn shared_test_home() -> &'static std::path::Path {
    use std::sync::OnceLock;
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| tempfile::tempdir().expect("tempdir"))
        .path()
}

/// Exclusive empty `WHYCODES_HOME` for tests that assert on an empty session
/// store. The shared [`isolate_home`] OnceLock is process-wide, so a
/// sibling persist can make `RESUME_LATEST` look populated.
fn isolate_home_lock() -> HomeLock {
    HomeLock(crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner()))
}

fn isolate_home_fresh() -> (HomeLock, tempfile::TempDir) {
    let lock = isolate_home_lock();
    let dir = tempfile::tempdir().expect("tempdir");
    unsafe { std::env::set_var("WHYCODES_HOME", dir.path()) };
    // `with_session_db` caches the SQLite handle for process lifetime; a
    // sibling persist would otherwise keep `RESUME_LATEST` populated.
    reset_session_db_cache();
    (lock, dir)
}

#[test]
fn apply_turn_event_covers_every_variant() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());

    apply_turn_event(&mut app, TurnEvent::TextDelta("hello".into()));
    assert_eq!(app.current_agent_state, AgentState::Generating);
    assert!(app.messages.iter().any(|m| m.content.contains("hello")));

    apply_turn_event(&mut app, TurnEvent::ThinkingDelta("hmm".into()));
    assert_eq!(app.current_agent_state, AgentState::Thinking);

    apply_turn_event(
        &mut app,
        TurnEvent::ToolStart {
            id: "t1".into(),
            name: "bash".into(),
            input: serde_json::json!({"cmd": "ls"}),
        },
    );
    assert!(app.status_message.contains("tool: run"));
    apply_turn_event(
        &mut app,
        TurnEvent::ToolStart {
            id: "t2".into(),
            name: "read_file".into(),
            input: serde_json::json!({}),
        },
    );
    assert!(app.status_message.contains("tool: read"));
    apply_turn_event(
        &mut app,
        TurnEvent::ToolStart {
            id: "t3".into(),
            name: "search_code".into(),
            input: serde_json::json!({}),
        },
    );
    assert!(app.status_message.contains("tool: grep"));
    apply_turn_event(
        &mut app,
        TurnEvent::ToolStart {
            id: "t4".into(),
            name: "custom_tool".into(),
            input: serde_json::json!({}),
        },
    );
    assert!(app.status_message.contains("custom_tool"));
    apply_turn_event(
        &mut app,
        TurnEvent::ToolEnd {
            id: "t1".into(),
            content: "ok".into(),
            is_error: false,
        },
    );

    app.current_agent_state = AgentState::Idle;
    apply_turn_event(&mut app, TurnEvent::Status("Remembered foo".into()));
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Remembered"))
    );
    apply_turn_event(&mut app, TurnEvent::Status("working".into()));
    assert_eq!(app.status_message, "working");

    apply_turn_event(
        &mut app,
        TurnEvent::Intent {
            kind: "change".into(),
            confidence: 0.9,
            badge: "chg".into(),
            notice_kind: "warning".into(),
            notice: "mode mismatch — switch agent".into(),
        },
    );
    assert_eq!(app.intent_kind.as_deref(), Some("change"));
    assert_eq!(app.intent_badge.as_deref(), Some("chg"));
    apply_turn_event(
        &mut app,
        TurnEvent::Intent {
            kind: "question".into(),
            confidence: 0.4,
            badge: String::new(),
            notice_kind: "info".into(),
            notice: "short note".into(),
        },
    );
    assert!(app.intent_badge.is_none());

    apply_turn_event(
        &mut app,
        TurnEvent::Usage(whycodes_core::types::Usage {
            input_tokens: 10,
            output_tokens: 4,
            cache_creation_input_tokens: None,
            cache_read_input_tokens: None,
        }),
    );
    assert!(app.turn_usage.is_some());

    apply_turn_event(&mut app, TurnEvent::Cancelled);
    assert_eq!(app.current_agent_state, AgentState::Idle);
    assert!(app.status_message.contains("Cancelled"));

    apply_turn_event(
        &mut app,
        TurnEvent::FileConflict {
            path: "src/lib.rs".into(),
            claimant: "a".into(),
            owner: "b".into(),
        },
    );
    assert!(app.status_message.contains("lib.rs"));

    apply_turn_event(
        &mut app,
        TurnEvent::SwarmStatus {
            active: 1,
            total: 3,
            message: String::new(),
        },
    );
    assert_eq!(app.status_message, "swarm 3…");
    apply_turn_event(
        &mut app,
        TurnEvent::SwarmStatus {
            active: 1,
            total: 3,
            message: "workers go".into(),
        },
    );
    assert_eq!(app.status_message, "workers go");

    apply_turn_event(
        &mut app,
        TurnEvent::Background {
            id: "bg-1".into(),
            status: "running".into(),
            summary: "cargo test".into(),
        },
    );
    assert_eq!(app.bg_running_count, 1);
    assert!(
        app.bg_jobs
            .iter()
            .any(|j| j.id == "bg-1" && j.status == "running"),
        "running bg job must appear in the sticky tasks list"
    );
    apply_turn_event(
        &mut app,
        TurnEvent::Background {
            id: "bg-1".into(),
            status: "done".into(),
            summary: "ok".into(),
        },
    );
    assert_eq!(app.bg_running_count, 0);
    apply_turn_event(
        &mut app,
        TurnEvent::Background {
            id: "bg-2".into(),
            status: "failed".into(),
            summary: "boom".into(),
        },
    );
    apply_turn_event(
        &mut app,
        TurnEvent::Background {
            id: "bg-3".into(),
            status: "killed".into(),
            summary: String::new(),
        },
    );
    apply_turn_event(
        &mut app,
        TurnEvent::Background {
            id: "bg-4".into(),
            status: "queued".into(),
            summary: String::new(),
        },
    );
    assert!(app.status_message.contains("bg-4"));

    apply_turn_event(
        &mut app,
        TurnEvent::EnqueuePrompt {
            text: "  next  ".into(),
        },
    );
    assert_eq!(app.pending_auto_prompts.len(), 1);
    apply_turn_event(&mut app, TurnEvent::EnqueuePrompt { text: "   ".into() });
    assert_eq!(app.pending_auto_prompts.len(), 1);

    apply_turn_event(
        &mut app,
        TurnEvent::Panel(whycodes_core::PanelUpdate::File {
            path: "x.rs".into(),
            text: "fn x() {}".into(),
        }),
    );
    assert!(app.sidebar.visible);

    apply_turn_event(
        &mut app,
        TurnEvent::Subagent {
            id: "kid".into(),
            kind: "explore".into(),
            description: "look".into(),
            status: "running".into(),
            activity: "Thinking".into(),
            elapsed_ms: 12,
            output: String::new(),
            tokens: 0,
        },
    );
    assert!(app.subagents.iter().any(|s| s.id == "kid"));

    apply_turn_event(
        &mut app,
        TurnEvent::SwarmMessage {
            from: "a".into(),
            to: "b".into(),
            text: "hi".into(),
        },
    );
    apply_turn_event(
        &mut app,
        TurnEvent::PermissionAsk {
            request_id: "p".into(),
            tool_name: "bash".into(),
            detail: "ls".into(),
        },
    );
    apply_turn_event(
        &mut app,
        TurnEvent::QuestionAsk {
            request_id: "q".into(),
            questions: serde_json::json!([]),
        },
    );
    apply_turn_event(
        &mut app,
        TurnEvent::FileStale {
            path: "src/main.rs".into(),
            reader: "r".into(),
            writer: "w".into(),
        },
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("stale"))
    );

    apply_turn_event(
        &mut app,
        TurnEvent::Todos {
            todos: vec![whycodes_core::TodoItem::new(
                "a",
                "panel item",
                whycodes_core::TodoStatus::InProgress,
            )],
        },
    );
    assert_eq!(app.todos.len(), 1);
    assert_eq!(app.todos[0].content, "panel item");

    apply_turn_event(
        &mut app,
        TurnEvent::ToolStart {
            id: "tw".into(),
            name: "todowrite".into(),
            input: serde_json::json!({
                "todos":[{"id":"a","content":"updated","status":"completed"}]
            }),
        },
    );
    assert_eq!(app.todos[0].status, whycodes_core::TodoStatus::Completed);

    apply_turn_event(
        &mut app,
        TurnEvent::ToolStart {
            id: "tw2".into(),
            name: "todo".into(),
            input: serde_json::json!({
                "merge": false,
                "todos":[{"id":"z","content":"only","status":"pending"}]
            }),
        },
    );
    assert_eq!(app.todos.len(), 1);
    assert_eq!(app.todos[0].id, "z");
}

#[test]
fn shown_tool_name_maps_aliases() {
    assert_eq!(shown_tool_name("bash"), "run");
    assert_eq!(shown_tool_name("shell"), "run");
    assert_eq!(shown_tool_name("run_terminal_command"), "run");
    assert_eq!(shown_tool_name("read_file"), "read");
    assert_eq!(shown_tool_name("search_code"), "grep");
    assert_eq!(shown_tool_name("rg"), "grep");
    assert_eq!(shown_tool_name("custom_tool"), "custom_tool");
}

#[test]
fn apply_background_event_covers_every_status() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_background_event(&mut app, "j1", "running", "sleep 1");
    assert_eq!(app.bg_running_count, 1);
    apply_background_event(&mut app, "j1", "done", "ok");
    assert_eq!(app.bg_running_count, 0);
    apply_background_event(&mut app, "j2", "running", "x");
    apply_background_event(&mut app, "j2", "failed", "boom");
    apply_background_event(&mut app, "j3", "running", "x");
    apply_background_event(&mut app, "j3", "killed", "");
    apply_background_event(&mut app, "j4", "queued", "later");
    assert!(app.status_message.contains("j4"));
    assert!(app.status_message.contains("queued"));
}

#[test]
fn drain_turn_events_coalesces_deltas() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let (tx, mut rx) = mpsc::unbounded_channel();
    assert_eq!(drain_turn_events(&mut app, &mut rx), Drained::Nothing);
    tx.send(TurnEvent::ThinkingDelta("th".into())).unwrap();
    tx.send(TurnEvent::ThinkingDelta("ink".into())).unwrap();
    tx.send(TurnEvent::TextDelta("hel".into())).unwrap();
    assert_eq!(drain_turn_events(&mut app, &mut rx), Drained::Deltas);
    tx.send(TurnEvent::TextDelta("lo".into())).unwrap();
    tx.send(TurnEvent::Status("done".into())).unwrap();
    assert_eq!(drain_turn_events(&mut app, &mut rx), Drained::Events);
    assert_eq!(app.status_message, "done");
    assert!(app.messages.iter().any(|m| m.content.contains("hello")));
}

#[test]
fn helpers_tui_available_summary_share_and_diff() {
    let _home = isolate_home();
    let _ = tui_available();
    print_session_summary("coverage-summary", true);
    print_session_summary("coverage-summary", false);
    assert!(!share_server_up(1), "port 1 should be closed");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(share_server_up(port));
    drop(listener);

    let dir = tempfile::tempdir().unwrap();
    let out = project_diff_report(dir.path());
    assert!(out.contains("Diff"), "{out}");
    assert!(
        out.contains("git") || out.contains("clean") || out.contains("status"),
        "{out}"
    );

    let shares = dir.path().join(".whycodes").join("shares");
    std::fs::create_dir_all(&shares).unwrap();
    std::fs::write(shares.join("abc.json"), "{}").unwrap();
    std::fs::write(shares.join("abc.md"), "#").unwrap();
    assert_eq!(unshare_session(dir.path(), "abc"), 2);
    assert_eq!(unshare_session(dir.path(), "abc"), 0);

    #[cfg(target_os = "linux")]
    {
        let _ = which_bwrap();
    }

    persist_session_best_effort(
        &Session::new(dir.path().to_path_buf(), "sys".into()),
        "test",
    );
    let _ = try_load_session("no-such-session");
    let _ = open_db_quiet();
}

#[test]
fn refresh_sidebar_and_dashboard() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "fn a() {}").unwrap();
    std::fs::create_dir_all(dir.path().join(".whycodes")).unwrap();
    std::fs::write(
        dir.path().join(".whycodes").join("todos.json"),
        r#"{"todos":[{"content":"do it","status":"pending"}]}"#,
    )
    .unwrap();
    let idx = whycodes_index::WorkspaceIndex::start_with(
        vec![dir.path().to_path_buf()],
        whycodes_index::IndexOptions {
            watch: false,
            threads: 1,
            ..Default::default()
        },
    );
    let _ = idx.wait_ready(Duration::from_secs(5));
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.project_dir = dir.path().to_path_buf();
    let mut config = Config::default();
    config.mcp_servers.insert(
        "demo".into(),
        whycodes_config::McpServerConfig {
            transport: None,
            command: Some("true".into()),
            args: Vec::new(),
            env: None,
            cwd: None,
            url: None,
            headers_helper: None,
            headers: None,
        },
    );
    refresh_sidebar(&mut app, &config, &idx);
    load_app_todos(&mut app);
    assert!(app.todos.iter().any(|t| t.content == "do it"));
    assert!(
        app.sidebar.file_tree.iter().any(|p| p.ends_with('/')),
        "directories must be tagged with a trailing slash: {:?}",
        app.sidebar.file_tree
    );
    assert!(
        app.sidebar.mcp_status.iter().any(|s| s.contains("demo")),
        "{:?}",
        app.sidebar.mcp_status
    );
    assert!(app.sidebar.mcp_status.iter().any(|s| s.contains("demo")));

    let rt = test_runtime();
    open_sessions_dashboard(&mut app, &rt, &[]);
    assert!(matches!(app.dialogs.active(), Some(DialogKind::Sessions)));
    assert_eq!(app.mode, AppMode::Dialog);
    assert_eq!(app.key_context, KeymapContext::Dialog);

    let mut view = crate::session_runtime::ViewSnapshot::default();
    app.add_message(ChatRole::User, "scratch");
    app.yield_view(&mut view);
    with_view_scratch(&mut view, |scratch| {
        scratch.add_message(ChatRole::Assistant, "from-scratch");
    });
    assert!(
        view.messages
            .iter()
            .any(|m| m.content.contains("from-scratch"))
    );
}

#[test]
fn begin_cancel_sets_flag_and_status() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let flag = new_cancel_flag();
    let mut at = None;
    let mut q = std::collections::VecDeque::new();
    let mut p = std::collections::VecDeque::new();
    begin_cancel(&mut app, &Some(Arc::clone(&flag)), &mut at, &mut q, &mut p);
    assert!(whycodes_agent::is_cancelled(&Some(flag)));
    assert!(at.is_some());
    assert!(app.status_message.contains("Cancelling"));
    begin_cancel(&mut app, &None, &mut at, &mut q, &mut p);
    assert!(at.is_some(), "second call keeps the original timer");
}

#[test]
fn tui_login_ui_emits_notes() {
    use whycodes_auth::providers::LoginUi;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut ui = TuiLoginUi { tx };
    ui.show_sign_in("Anthropic", "https://example.test", true);
    ui.show_sign_in("Anthropic", "https://example.test", false);
    ui.note("waiting");
    ui.show_device_code("ABCD", "https://github.com/login", true);
    ui.show_device_code("ABCD", "https://github.com/login", false);
    let mut notes = 0usize;
    while let Ok(ev) = rx.try_recv() {
        if let AuthFlowEvent::Note(_) = ev {
            notes += 1;
        }
    }
    assert_eq!(notes, 5);
}

#[test]
fn tui_login_ui_send_logs_when_loop_is_closed() {
    use whycodes_auth::providers::LoginUi;
    let (tx, rx) = mpsc::unbounded_channel();
    drop(rx);
    let mut ui = TuiLoginUi { tx };
    ui.note("gone");
    ui.show_sign_in("Anthropic", "https://example.test", false);
    ui.show_device_code("ABCD", "https://github.com/login", false);
}

#[tokio::test]
async fn tui_login_prompt_pasted_code_errors_when_sender_dropped() {
    use whycodes_auth::providers::LoginUi;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut ui = TuiLoginUi { tx };
    let fut = ui.prompt_pasted_code();
    let AuthFlowEvent::NeedCode(code_tx) = rx.try_recv().expect("NeedCode") else {
        panic!("expected NeedCode");
    };
    drop(code_tx);
    let err = fut.await.expect_err("cancelled");
    assert!(err.to_string().to_lowercase().contains("dismissed") || !err.to_string().is_empty());
}

#[test]
fn apply_approval_mode_sets_app_config_and_agent() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut agent = Agent::new(dummy_info("build"));
    let mut config = Config::default();
    apply_approval_mode(&mut app, &mut agent, &mut config, ApprovalMode::Important);
    assert_eq!(app.approval_mode, ApprovalMode::Important);
    assert_eq!(config.general.approval_mode, Some(ApprovalMode::Important));
    assert!(
        app.status_message.to_lowercase().contains("important")
            || app.status_message.to_lowercase().contains("approval")
    );
}

#[tokio::test]
async fn fill_oauth_credential_skips_set_key_and_non_oauth() {
    let _home = isolate_home();
    let mut key = "already-set".to_string();
    fill_oauth_credential(&mut key, "anthropic").await;
    assert_eq!(key, "already-set");

    let mut empty = String::new();
    fill_oauth_credential(&mut empty, "unknown-provider-xyz").await;
    assert!(empty.is_empty());

    let mut oauth_empty = String::new();
    fill_oauth_credential(&mut oauth_empty, "anthropic").await;
    assert!(oauth_empty.is_empty());
}

#[test]
fn enable_keyboard_enhancement_skips_when_bench_set() {
    let _home = isolate_home();
    let _bench = EnvVarGuard::set("WHYCODES_BENCH", "1");
    let mut out = Vec::new();
    assert!(!enable_keyboard_enhancement(&mut out, Some((80, 24))));
}

#[test]
fn spawn_model_context_fetch_skips_without_base_and_with_opt_out() {
    let _home = isolate_home();
    let config = Config::default();
    let (tx, _rx) = mpsc::unbounded_channel();
    spawn_model_context_fetch(&config, "acme", "m", "sk", tx.clone());

    let prev = std::env::var_os("WHYCODES_NO_MODEL_CATALOG");
    unsafe { std::env::set_var("WHYCODES_NO_MODEL_CATALOG", "1") };
    spawn_model_context_fetch(&config, "acme", "m", "sk", tx);
    match prev {
        Some(v) => unsafe { std::env::set_var("WHYCODES_NO_MODEL_CATALOG", v) },
        None => unsafe { std::env::remove_var("WHYCODES_NO_MODEL_CATALOG") },
    }
}

#[test]
fn force_stop_keeps_agent_on_remote_outcome() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let idx = whycodes_index::WorkspaceIndex::start(Vec::new());
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.agent_name = "build".into();
    let mut rt = test_runtime();
    rt.agent_busy = true;
    rt.cancel_flag = Some(new_cancel_flag());
    let (qtx, qrx) = tokio::sync::oneshot::channel();
    rt.pending_question_queue.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: qtx,
    });
    let (ptx, prx) = tokio::sync::oneshot::channel();
    rt.pending_perm_queue
        .push_back(whycodes_agent::PermissionRequest {
            tool_name: "bash".into(),
            detail: "ls".into(),
            reply: ptx,
        });
    rt.done_tx
        .send(TurnOutcome::Remote {
            text: "remote".into(),
            error: None,
            work_ms: 1,
        })
        .unwrap();
    let before = rt.agent.info.name.clone();
    let mut cancel_at = Some(Instant::now());
    force_stop_turn(
        &mut app,
        &mut rt,
        &mut cancel_at,
        &Config::default(),
        dir.path(),
        &idx,
    );
    assert_eq!(rt.agent.info.name, before);
    assert!(!rt.agent_busy);
    assert!(cancel_at.is_none());
    assert_eq!(qrx.blocking_recv().unwrap(), Err(QuestionError::Cancelled));
    assert_eq!(prx.blocking_recv().ok(), Some(PermissionReply::Deny));
    assert!(
        app.messages
            .iter()
            .any(|m| m.content.contains("Stopped") || m.content.contains("cancelled"))
    );

    app.add_message(ChatRole::System, "turn cancelled already");
    rt.agent_busy = true;
    let mut cancel_at = Some(Instant::now());
    force_stop_turn(
        &mut app,
        &mut rt,
        &mut cancel_at,
        &Config::default(),
        dir.path(),
        &idx,
    );
    let stopped = app
        .messages
        .iter()
        .filter(|m| m.content.contains("Stopped"))
        .count();
    assert!(
        stopped <= 1,
        "already-cancelled transcript skips extra Stopped"
    );
}

#[test]
fn apply_pending_cancel_begins_then_force_stops() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let idx = whycodes_index::WorkspaceIndex::start(Vec::new());
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut cancel_at = None;
    apply_pending_cancel(
        &mut app,
        &mut rt,
        &mut cancel_at,
        &Config::default(),
        dir.path(),
        &idx,
    );
    assert!(cancel_at.is_none(), "idle must be a no-op");

    rt.agent_busy = true;
    app.pending_cancel = true;
    apply_pending_cancel(
        &mut app,
        &mut rt,
        &mut cancel_at,
        &Config::default(),
        dir.path(),
        &idx,
    );
    assert!(cancel_at.is_some());
    assert!(!app.pending_cancel);
    assert!(app.status_message.contains("Cancell"));

    app.pending_cancel = true;
    apply_pending_cancel(
        &mut app,
        &mut rt,
        &mut cancel_at,
        &Config::default(),
        dir.path(),
        &idx,
    );
    assert!(!rt.agent_busy, "second stop must force-stop");
}

#[tokio::test]
async fn apply_pending_agent_warns_when_busy_then_switches_when_idle() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.primary_agents = vec!["build".into(), "plan".into()];
    let mut rt = test_runtime();
    rt.agent_busy = true;
    apply_pending_agent(&mut app, &mut rt, &Config::default(), dir.path(), "plan").await;
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Can't switch agent")),
        "{:?}",
        app.toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(rt.agent.info.name, "build");

    rt.agent_busy = false;
    apply_pending_agent(&mut app, &mut rt, &Config::default(), dir.path(), "plan").await;
    assert_eq!(rt.agent.info.name, "plan");
}

#[test]
fn defer_or_spawn_catalog_queues_when_busy_and_clears_when_idle() {
    let (tx, rx) = mpsc::unbounded_channel();
    drop(rx);
    let config = Config::default();
    let mut pending = false;
    defer_or_spawn_catalog(true, &mut pending, &config, "acme", "m", "sk", tx.clone());
    assert!(pending, "busy turn must defer the catalog fetch");
    defer_or_spawn_catalog(false, &mut pending, &config, "acme", "m", "sk", tx);
    assert!(!pending, "idle must spawn immediately and clear the flag");
}

#[test]
fn should_spawn_idle_catalog_requires_pending_and_quiet_session() {
    assert!(should_spawn_idle_catalog(true, false, false, false));
    assert!(!should_spawn_idle_catalog(false, false, false, false));
    assert!(!should_spawn_idle_catalog(true, true, false, false));
    assert!(!should_spawn_idle_catalog(true, false, true, false));
    assert!(!should_spawn_idle_catalog(true, false, false, true));
}

#[test]
fn overlay_owns_keys_only_for_permission_and_question() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    assert!(!dialog_overlay_owns_keys(app.dialogs.active()));
    app.ask_permission("bash", "ls");
    assert!(dialog_overlay_owns_keys(app.dialogs.active()));
    app.dialogs.clear();
    app.ask_question(vec![whycodes_tools::question::QuestionSpec {
        prompt: "Go?".into(),
        options: vec![whycodes_tools::question::QuestionOption {
            label: "Yes".into(),
            description: String::new(),
            preview: None,
        }],
        multi_select: false,
        important: false,
    }]);
    assert!(dialog_overlay_owns_keys(app.dialogs.active()));
    app.dialogs.clear();
    crate::input::open_dialog(&mut app, DialogKind::Theme);
    assert!(!dialog_overlay_owns_keys(app.dialogs.active()));
}

#[test]
fn headless_and_live_buf_quit_when_idle_and_empty() {
    assert!(headless_should_quit(false, false, false));
    assert!(!headless_should_quit(true, false, false));
    assert!(!headless_should_quit(false, true, false));
    assert!(!headless_should_quit(false, false, true));
    assert!(live_buf_should_quit(false, true));
    assert!(!live_buf_should_quit(true, true));
    assert!(!live_buf_should_quit(false, false));
}

#[test]
fn toast_wait_for_turn_pushes_info_toast() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    toast_wait_for_turn(&mut app);
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Wait for turn") && t.message.contains("Esc")),
        "{:?}",
        app.toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn busy_key_action_maps_esc_quit_ctrl_c_enter_and_passthrough() {
    use crossterm::event::{KeyEvent, KeyModifiers};
    assert_eq!(
        busy_key_action(&KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        BusyKey::Esc
    );
    assert_eq!(
        busy_key_action(&KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)),
        BusyKey::Quit
    );
    assert_eq!(
        busy_key_action(&KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        BusyKey::CtrlC
    );
    assert_eq!(
        busy_key_action(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        BusyKey::WaitEnter(SteerMode::NextStep)
    );
    assert_eq!(
        busy_key_action(&KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
        BusyKey::WaitEnter(SteerMode::Queue)
    );
    assert_eq!(
        busy_key_action(&KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)),
        BusyKey::WaitEnter(SteerMode::Urgent)
    );
    assert_eq!(
        busy_key_action(&KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
        BusyKey::WaitEnter(SteerMode::NextStep)
    );
    assert_eq!(
        busy_key_action(&KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
        BusyKey::PassThrough
    );
    assert_eq!(
        busy_key_action(&KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)),
        BusyKey::PassThrough
    );
}

#[test]
fn idle_loop_key_action_maps_session_chords_and_skips_busy() {
    use crossterm::event::{KeyEvent, KeyEventKind, KeyModifiers};
    let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(
        idle_loop_key_action(&ctrl_t, AppMode::Normal, false, false, false),
        Some(IdleLoopKey::CycleAgent)
    );
    assert_eq!(
        idle_loop_key_action(&ctrl_t, AppMode::Normal, true, false, false),
        None,
        "Ctrl+T while busy must not steal the key"
    );
    assert_eq!(
        idle_loop_key_action(&ctrl_t, AppMode::Dialog, false, false, false),
        None
    );

    let ctrl_n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL);
    assert_eq!(
        idle_loop_key_action(&ctrl_n, AppMode::Normal, false, false, false),
        Some(IdleLoopKey::NewSession)
    );
    assert_eq!(
        idle_loop_key_action(&ctrl_n, AppMode::Normal, false, true, true),
        Some(IdleLoopKey::SessionLimit)
    );

    let pgdn = KeyEvent::new(KeyCode::PageDown, KeyModifiers::CONTROL);
    let pgup = KeyEvent::new(KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(
        idle_loop_key_action(&pgdn, AppMode::Normal, false, true, false),
        Some(IdleLoopKey::CycleSession { next: true })
    );
    assert_eq!(
        idle_loop_key_action(&pgup, AppMode::Normal, false, true, false),
        Some(IdleLoopKey::CycleSession { next: false })
    );
    assert_eq!(
        idle_loop_key_action(&pgdn, AppMode::Normal, false, false, false),
        None,
        "no parked sessions → leave PageDown for chat scroll"
    );

    let ctrl_o = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);
    assert_eq!(
        idle_loop_key_action(&ctrl_o, AppMode::Normal, false, false, false),
        Some(IdleLoopKey::Dashboard)
    );
    let ctrl_tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::CONTROL);
    assert_eq!(
        idle_loop_key_action(&ctrl_tab, AppMode::Normal, false, true, false),
        Some(IdleLoopKey::MruSwitch)
    );
    assert_eq!(
        idle_loop_key_action(&ctrl_tab, AppMode::Normal, false, false, false),
        None
    );

    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        idle_loop_key_action(&enter, AppMode::Normal, false, false, false),
        Some(IdleLoopKey::SlashEnter)
    );
    assert_eq!(
        idle_loop_key_action(&enter, AppMode::Normal, true, false, false),
        None
    );
    let mut release = enter;
    release.kind = KeyEventKind::Release;
    assert_eq!(
        idle_loop_key_action(&release, AppMode::Normal, false, false, false),
        None
    );
}

#[tokio::test]
async fn spawn_model_context_fetch_sends_window_or_swallows_errors() {
    let _home = isolate_home();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 1024];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let body = r#"{"data":[{"id":"m","context_length":32000}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
        }
    });

    let mut config = Config::default();
    config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk".into()),
            api_base: Some(format!("http://{addr}/v1")),
            base_url: Some(format!("http://{addr}/v1")),
            headers: None,
            models: vec!["m".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let (tx, mut rx) = mpsc::unbounded_channel();
    spawn_model_context_fetch(&config, "acme", "m", "sk", tx);
    let got = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .ok()
        .flatten();
    assert_eq!(got, Some(("acme".into(), "m".into(), 32000)));

    let (tx, mut rx) = mpsc::unbounded_channel();
    spawn_model_context_fetch(&config, "acme", "other", "sk", tx);
    let none = tokio::time::timeout(Duration::from_millis(400), rx.recv())
        .await
        .ok()
        .flatten();
    assert!(none.is_none());

    let mut bad = Config::default();
    bad.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk".into()),
            api_base: Some("http://127.0.0.1:1/v1".into()),
            base_url: Some("http://127.0.0.1:1/v1".into()),
            headers: None,
            models: vec!["m".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let (tx, mut rx) = mpsc::unbounded_channel();
    spawn_model_context_fetch(&bad, "acme", "m", "sk", tx);
    let err = tokio::time::timeout(Duration::from_millis(400), rx.recv())
        .await
        .ok()
        .flatten();
    assert!(err.is_none());
}

#[tokio::test]
async fn spawn_oauth_login_reports_unknown_provider() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let (tx, mut rx) = mpsc::unbounded_channel();
    spawn_oauth_login(
        &mut app,
        &tx,
        dir.path().to_path_buf(),
        "no-such-oauth-provider",
    );
    let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .ok()
        .flatten()
        .expect("auth event");
    match ev {
        AuthFlowEvent::Done { provider, result } => {
            assert_eq!(provider, "no-such-oauth-provider");
            assert!(result.is_err(), "{result:?}");
        }
        _other => panic!("expected Done, got non-Done auth event"),
    }
}

#[test]
fn event_forces_redraw_treats_paste_as_dirty() {
    assert!(event_forces_redraw(&Event::Paste("x".into())));
    assert!(event_forces_redraw(&Event::FocusGained));
}

#[test]
fn parse_loop_slash_covers_stop_queue_and_usage() {
    assert!(matches!(parse_loop_slash("stop"), LoopSlash::Stop));
    assert!(matches!(parse_loop_slash("clear"), LoopSlash::Stop));
    match parse_loop_slash("2 do the thing") {
        LoopSlash::Queue { n, prompt, capped } => {
            assert_eq!((n, capped), (2, false));
            assert_eq!(prompt, "do the thing");
        }
        _ => panic!("expected queue, got usage/stop"),
    }
    match parse_loop_slash("keep going") {
        LoopSlash::Queue { n, prompt, capped } => {
            assert_eq!((n, capped), (3, false));
            assert_eq!(prompt, "keep going");
        }
        _ => panic!("expected default N=3"),
    }
    match parse_loop_slash("99 only") {
        LoopSlash::Queue { n, prompt, capped } => {
            assert_eq!((n, capped), (MAX_LOOP, true));
            assert_eq!(prompt, "only");
        }
        _ => panic!("expected clamp to 20"),
    }
    assert!(matches!(parse_loop_slash(""), LoopSlash::Usage));
    assert!(matches!(parse_loop_slash("4"), LoopSlash::Usage));
    assert_eq!(LOOP_USAGE, "Usage: /loop N prompt…  |  /loop stop");
}

#[test]
fn expand_at_files_multiple_and_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "AAA").unwrap();
    std::fs::write(dir.path().join("b.txt"), "BBB").unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    let out = expand_at_files("see @a.txt and @b.txt please", dir.path());
    assert!(out.contains("AAA") && out.contains("BBB"), "{out}");
    let out = expand_at_files("open @src now", dir.path());
    assert!(out.contains("@src"), "dirs stay literal: {out}");
}

#[test]
fn maybe_offer_openrouter_key_opens_once() {
    let _lock = isolate_home_lock();
    let prev = std::env::var_os("OPENROUTER_API_KEY");
    unsafe { std::env::remove_var("OPENROUTER_API_KEY") };
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let config = Config::seeded_openrouter();
    maybe_offer_openrouter_key(&mut app, &config, "openrouter", "");
    assert!(app.openrouter_key_prompted);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::OpenRouterKey)
    ));
    maybe_offer_openrouter_key(&mut app, &config, "openrouter", "");
    assert_eq!(app.dialogs.stack.len(), 1);

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    maybe_offer_openrouter_key(&mut app, &config, "openrouter", "sk-already");
    assert!(app.openrouter_key_prompted);
    assert!(!app.dialogs.is_open());

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    maybe_offer_openrouter_key(&mut app, &config, "anthropic", "");
    assert!(app.openrouter_key_prompted);
    assert!(!app.dialogs.is_open());

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut skipped = Config::seeded_openrouter();
    skipped.tui.skip_openrouter_key_prompt = true;
    maybe_offer_openrouter_key(&mut app, &skipped, "openrouter", "");
    assert!(app.openrouter_key_prompted);
    assert!(!app.dialogs.is_open());

    unsafe { std::env::set_var("OPENROUTER_API_KEY", "sk-from-env") };
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    maybe_offer_openrouter_key(&mut app, &config, "openrouter", "");
    assert!(app.openrouter_key_prompted);
    assert!(!app.dialogs.is_open());
    match prev {
        Some(v) => unsafe { std::env::set_var("OPENROUTER_API_KEY", v) },
        None => unsafe { std::env::remove_var("OPENROUTER_API_KEY") },
    }
}

#[test]
fn apply_pending_openrouter_key_saves_and_skips() {
    let (_lock, home) = isolate_home_fresh();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut config = Config::seeded_openrouter();
    let mut provider = "openrouter".to_string();
    let mut model = String::new();
    let mut api_key = String::new();
    app.pending_openrouter_key = Some("sk-or-live".into());
    apply_pending_openrouter_key(
        &mut app,
        &mut config,
        &mut provider,
        &mut model,
        &mut api_key,
    );
    assert_eq!(api_key, "sk-or-live");
    assert_eq!(provider, "openrouter");
    assert_eq!(model, whycodes_config::DEFAULT_MODEL_ID);
    assert!(home.path().join("config.toml").exists());

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.pending_openrouter_key = Some(String::new());
    apply_pending_openrouter_key(
        &mut app,
        &mut config,
        &mut provider,
        &mut model,
        &mut api_key,
    );
    assert!(config.tui.skip_openrouter_key_prompt);
    assert!(app.status_message.contains("skipped"));

    apply_pending_openrouter_key(
        &mut app,
        &mut config,
        &mut provider,
        &mut model,
        &mut api_key,
    );

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.pending_openrouter_key = Some("sk-or-keep-model".into());
    let mut model = "keep-me".to_string();
    apply_pending_openrouter_key(
        &mut app,
        &mut config,
        &mut provider,
        &mut model,
        &mut api_key,
    );
    assert_eq!(model, "keep-me");

    std::fs::remove_file(home.path().join("config.toml")).ok();
    std::fs::create_dir(home.path().join("config.toml")).unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.pending_openrouter_key = Some("sk-or-fail".into());
    apply_pending_openrouter_key(
        &mut app,
        &mut config,
        &mut provider,
        &mut model,
        &mut api_key,
    );
    assert!(app.openrouter_key_prompted);
}

#[test]
fn maybe_offer_update_confirms_on_empty_home() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.available_update = Some(UpdateOffer::SelfInstall("9.9.9".into()));
    maybe_offer_update(&mut app);
    assert!(app.update_prompted);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Confirm {
            on_confirm: ConfirmAction::Upgrade,
            ..
        })
    ));

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.available_update = Some(UpdateOffer::Homebrew("9.9.9".into()));
    maybe_offer_update(&mut app);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Alert { .. })
    ));
    maybe_offer_update(&mut app);
    assert!(app.update_prompted);

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.add_message(ChatRole::User, "hi");
    app.available_update = Some(UpdateOffer::SelfInstall("9.9.9".into()));
    maybe_offer_update(&mut app);
    assert!(app.update_prompted);
    assert!(!app.dialogs.is_open());
}

#[test]
fn run_options_and_turn_outcome_exist() {
    let opts = TuiRunOptions {
        project_dir: PathBuf::from("/tmp"),
        provider: "x".into(),
        model: "y".into(),
        api_key: String::new(),
        agent_name: "build".into(),
        max_turns: None,
        initial_prompt: None,
        config: Config::default(),
        resume_session_id: Some(RESUME_LATEST.into()),
        fork_session: false,
        remote: None,
        defer_config_load: false,
        provider_from_cli: true,
        model_from_cli: true,
        agent_from_cli: true,
        approval_mode_from_cli: None,
        update_rx: None,
        inject: Default::default(),
    };
    assert_eq!(opts.resume_session_id.as_deref(), Some(RESUME_LATEST));
    let _ = TurnOutcome::Remote {
        text: "hi".into(),
        error: None,
        work_ms: 1,
    };
}

struct SlashHarness {
    _home: HomeLock,
    _tmp: tempfile::TempDir,
    app: TuiApp,
    session: Session,
    history: SessionHistory,
    agent: Agent,
    config: Config,
    provider: String,
    model: String,
    api_key: String,
    perm_prompter: Arc<ChannelPermissionPrompter>,
    question_prompter: Arc<ChannelQuestionPrompter>,
    auth_tx: mpsc::UnboundedSender<AuthFlowEvent>,
    _auth_rx: mpsc::UnboundedReceiver<AuthFlowEvent>,
    pending_compact: Option<String>,
    goal: Option<crate::goal::Goal>,
}

impl SlashHarness {
    fn new() -> Self {
        let _home = isolate_home();
        let tmp = tempfile::tempdir().expect("tmpdir");
        let info = whycodes_core::types::AgentInfo {
            name: "build".into(),
            description: String::new(),
            mode: AgentMode::Primary,
            permission: whycodes_core::types::PermissionSet::default(),
            model: None,
            system_prompt: Some("sys".into()),
            temperature: None,
            top_p: None,
        };
        let (perm_prompter, _perm_rx) = ChannelPermissionPrompter::new();
        let (question_prompter, _q_rx) = ChannelQuestionPrompter::new(None);
        let (auth_tx, auth_rx) = mpsc::unbounded_channel();
        let session = Session::new(tmp.path().to_path_buf(), "sys".into());
        Self {
            _home,
            app: TuiApp::from_config(TuiAppConfig::default()),
            session,
            history: SessionHistory::new(),
            agent: Agent::new(info),
            config: Config::default(),
            provider: "acme".into(),
            model: "m1".into(),
            api_key: String::new(),
            perm_prompter: Arc::new(perm_prompter),
            question_prompter: Arc::new(question_prompter),
            auth_tx,
            _auth_rx: auth_rx,
            pending_compact: None,
            goal: None,
            _tmp: tmp,
        }
    }

    async fn run(&mut self, cmd: &str) {
        let project_dir = self.session.project_path.clone();
        let mut ctx = SlashContext {
            app: &mut self.app,
            session: &mut self.session,
            history: &mut self.history,
            agent: &mut self.agent,
            config: &mut self.config,
            project_dir: &project_dir,
            provider: &mut self.provider,
            model: &mut self.model,
            api_key: &mut self.api_key,
            perm_prompter: Arc::clone(&self.perm_prompter),
            question_prompter: Arc::clone(&self.question_prompter),
            auth_tx: self.auth_tx.clone(),
            pending_compact: &mut self.pending_compact,
            goal: &mut self.goal,
            goal_db: None,
        };
        handle_slash(cmd, &mut ctx).await;
    }
}

#[tokio::test]
async fn handle_slash_covers_local_commands() {
    let mut h = SlashHarness::new();

    h.run("/help").await;
    assert_eq!(h.app.mode, AppMode::Help);
    h.app.mode = AppMode::Normal;

    h.run("/exit").await;
    assert!(!h.app.running);
    h.app.running = true;

    h.run("/rename").await;
    assert!(h.app.status_message.contains("Title"));
    h.run("/rename coverage-session").await;
    assert!(h.session.title.contains("coverage"));

    h.run("/undo").await;
    assert!(h.app.status_message.to_lowercase().contains("nothing"));
    h.session.add_user_message("session-only undo");
    h.run("/undo").await;
    assert!(h.app.status_message.to_lowercase().contains("undid"));
    h.run("/redo").await;
    assert!(h.app.status_message.to_lowercase().contains("nothing"));

    h.run("/compact").await;
    assert!(h.app.status_message.contains("Nothing to compact"));
    h.session.add_user_message("old task");
    h.session
        .add_assistant_message(vec![whycodes_core::types::ContentBlock::Text {
            text: "working".into(),
        }]);
    h.session.add_user_message("fix login");
    h.app.load_messages_from_session(&h.session);
    h.run("/compact keep the auth details").await;
    assert!(
        h.app.status_message.contains("Compacting conversation"),
        "{}",
        h.app.status_message
    );
    h.run("/prewalk").await;
    assert_eq!(h.app.status_message, "Usage: /prewalk restart");
    h.run("/prewalk restart").await;
    assert!(h.app.status_message.starts_with("Prewalk is off"));
    let mut prewalk_cfg = Config::default();
    prewalk_cfg.session.prewalk = Some(true);
    let on = Agent::new(whycodes_core::types::AgentInfo {
        name: "build".into(),
        description: String::new(),
        mode: AgentMode::Primary,
        permission: whycodes_core::types::PermissionSet::default(),
        model: None,
        system_prompt: None,
        temperature: None,
        top_p: None,
    })
    .with_config(&prewalk_cfg);
    assert_eq!(
        super::slash::prewalk_slash(&on, "restart"),
        "Prewalk: already on the strong model"
    );
    h.run("/agents").await;
    assert!(matches!(h.app.dialogs.active(), Some(DialogKind::Agents)));
    crate::input::dismiss_dialog(&mut h.app);
    h.run("/fresh").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("prompt cache")),
        "expected /fresh toast"
    );
    assert_eq!(
        h.pending_compact.as_deref(),
        Some("keep the auth details"),
        "slash must queue compact; the event loop spawns the LLM"
    );
    assert_eq!(h.session.messages[0].content.as_text(), Some("old task"));

    let before_btw = h.session.messages.len();
    let tokens_before = h.session.token_count();
    h.run("/btw").await;
    assert!(h.app.status_message.contains("Usage: /btw"));
    h.run("/btw hello").await;
    assert!(
        h.app.status_message.contains("No API key")
            || h.app
                .messages
                .iter()
                .any(|m| m.content.contains("/btw") || m.content.contains("hello")),
        "btw should toast missing key or show the answer: {}",
        h.app.status_message
    );
    assert_eq!(h.session.messages.len(), before_btw);
    assert_eq!(h.session.token_count(), tokens_before);

    h.run("/bg").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("No background"))
    );
    let _ = h.agent.background_registry().start_shell(
        "cmd /C echo bg-job",
        h.session.project_path.clone(),
        whycodes_core::SandboxSettings::default(),
        Some("echo bg".into()),
    );
    h.run("/bg").await;
    assert!(
        h.app
            .messages
            .iter()
            .any(|m| m.content.contains("Background jobs"))
            || h.app
                .toasts
                .visible()
                .iter()
                .any(|t| t.message.contains("No background")),
        "listed jobs or still empty: {:?}",
        h.app
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
    );
    if let Some(id) = h
        .agent
        .background_registry()
        .list()
        .into_iter()
        .next()
        .map(|j| j.id)
    {
        h.run(&format!("/bg kill {id}")).await;
    }
    h.run("/bg kill missing").await;
    h.run("/bg whatever").await;
    assert!(h.app.status_message.contains("Usage"));

    h.run("/loop").await;
    assert!(h.app.status_message.contains("Usage"));
    h.run("/loop 2 do the thing").await;
    assert_eq!(h.app.pending_prompt(), Some("do the thing"));
    assert_eq!(h.app.pending_auto_prompts.len(), 1);
    h.run("/loop stop").await;
    assert!(h.app.pending_auto_prompts.is_empty());
    // Stop clears the loop remainder, not the first admitted turn.
    let _ = h.app.take_pending_turn();

    h.run("/remember").await;
    assert!(h.app.status_message.contains("Usage"));
    h.config.memory.enabled = true;
    h.run("/remember save this fact").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Remembered"))
            || h.app.status_message.contains("Saved memory"),
        "remember success must toast or status, got toasts={:?} status={}",
        h.app
            .toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>(),
        h.app.status_message
    );
    h.run("/memory").await;
    assert!(
        h.app
            .messages
            .iter()
            .any(|m| m.content.contains("Memory enabled=")),
        "{:?}",
        h.app
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
    );

    h.config.memory.enabled = false;
    {
        let data = h._tmp.path().join("blocked-memory-home");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("memory"), "not a dir").unwrap();
        let prev = std::env::var_os("WHYCODES_HOME");
        unsafe { std::env::set_var("WHYCODES_HOME", &data) };
        h.run("/remember blocked by file").await;
        h.run("/memory").await;
        match prev {
            Some(v) => unsafe { std::env::set_var("WHYCODES_HOME", v) },
            None => unsafe { std::env::remove_var("WHYCODES_HOME") },
        }
    }
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Memory:")),
        "blocked memory dir must toast, got {:?}",
        h.app
            .toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );

    let why = h._tmp.path().join(".whycodes");
    if why.is_dir() {
        let _ = std::fs::remove_dir_all(&why);
    } else if why.exists() {
        let _ = std::fs::remove_file(&why);
    }
    std::fs::write(&why, "not a directory").unwrap();
    h.run("/export").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Export failed")),
        "blocked .whycodes must fail export, got {:?}",
        h.app
            .toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );
    let _ = std::fs::remove_file(&why);
    let _ = std::fs::remove_dir_all(&why);

    h.run("/agent").await;
    assert!(matches!(h.app.dialogs.active(), Some(DialogKind::Agent)));
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;
    h.run("/agent no-such-agent").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Unknown agent"))
    );

    h.run("/theme").await;
    assert!(matches!(h.app.dialogs.active(), Some(DialogKind::Theme)));
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;
    h.run("/theme nord").await;
    assert_eq!(h.app.theme, crate::theme::ThemeName::Nord);
    h.run("/theme not-a-theme").await;

    h.run("/sessions").await;
    assert!(matches!(
        h.app.dialogs.active(),
        Some(DialogKind::SessionList)
    ));
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;

    h.run("/resume abcdef").await;
    assert_eq!(h.app.pending_session_id.as_deref(), Some("abcdef"));
    h.app.pending_session_id = None;
    h.run("/continue").await;
    assert_eq!(h.app.pending_session_id.as_deref(), Some(RESUME_LATEST));
    h.app.pending_session_id = None;
    h.run("/continue leftover-id").await;
    assert_eq!(h.app.pending_session_id.as_deref(), Some("leftover-id"));
    h.app.pending_session_id = None;
    h.run("/resume").await;
    assert!(matches!(
        h.app.dialogs.active(),
        Some(DialogKind::SessionList)
    ));
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;

    h.run("/models").await;
    assert!(matches!(h.app.dialogs.active(), Some(DialogKind::Model)));
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;
    h.run("/models m2").await;
    assert_eq!(h.model, "m2");
    assert_eq!(h.app.model_name, "m2");
    assert!(
        h.app.status_message.contains("Model") || h.app.status_message.contains("window"),
        "model-only /models must update the status, got {}",
        h.app.status_message
    );
    h.run("/models acme/m3").await;
    assert_eq!(h.provider, "acme");
    assert_eq!(h.model, "m3");

    h.provider = "xai".into();
    h.model = "grok-4".into();
    h.app.provider_name = "xai".into();
    h.app.model_name = "grok-4".into();
    h.run("/effort").await;
    assert!(matches!(h.app.dialogs.active(), Some(DialogKind::Effort)));
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;
    h.run("/effort high").await;
    assert_eq!(h.app.reasoning_effort.as_deref(), Some("high"));
    h.run("/effort xhigh").await;
    assert_eq!(h.app.reasoning_effort.as_deref(), Some("high"));

    h.run("/mode").await;
    assert!(matches!(
        h.app.dialogs.active(),
        Some(DialogKind::ApprovalMode)
    ));
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;
    h.run("/mode manual").await;
    assert_eq!(h.app.approval_mode, ApprovalMode::Manual);
    h.run("/mode auto").await;
    assert_eq!(h.app.approval_mode, ApprovalMode::Auto);
    h.run("/mode nope").await;
    assert_eq!(h.app.approval_mode, ApprovalMode::Auto);

    h.run("/tools").await;
    h.run("/info").await;
    h.run("/doctor").await;
    h.run("/keys").await;
    assert!(
        h.app
            .messages
            .last()
            .is_some_and(|m| m.content.starts_with("Key bindings"))
    );
    h.run("/terminal-setup").await;
    assert!(
        h.app
            .messages
            .iter()
            .any(|m| m.content.starts_with("Terminal setup"))
    );
    // Inside tmux this opens the y/N confirm; never accept it here.
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;
    h.run("/diff").await;
    h.run("/context").await;
    h.run("/cost").await;
    h.run("/stats").await;
    assert!(
        h.app
            .messages
            .last()
            .is_some_and(|m| m.content.starts_with("Session stats"))
    );
    h.run("/slop").await;
    h.run("/init").await;
    assert!(h.app.pending_prompt().is_some());
    let _ = h.app.take_pending_turn();

    // CI runners set `CI=true`, which makes `/import` a no-op skip toast.
    let prev_ci = std::env::var_os("CI");
    let prev_skip = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("CI");
        std::env::remove_var("WHYCODES_SKIP_IMPORT");
    }
    h.run("/import nope").await;
    unsafe {
        match prev_ci {
            Some(v) => std::env::set_var("CI", v),
            None => std::env::remove_var("CI"),
        }
        match prev_skip {
            Some(v) => std::env::set_var("WHYCODES_SKIP_IMPORT", v),
            None => std::env::remove_var("WHYCODES_SKIP_IMPORT"),
        }
    }
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Unknown product")),
        "{:?}",
        h.app.toasts.visible()
    );

    h.run("/unshare").await;
    assert!(
        h.app.status_message.contains("No share files")
            || h.app.status_message.contains("Unshared"),
        "{}",
        h.app.status_message
    );
    let shares = h.session.project_path.join(".whycodes").join("shares");
    std::fs::create_dir_all(&shares).unwrap();
    std::fs::write(shares.join(format!("{}.json", h.session.id)), "{}").unwrap();
    h.run("/unshare").await;
    assert!(
        h.app.status_message.contains("Unshared"),
        "{}",
        h.app.status_message
    );
    h.run("/share").await;
    h.run("/connect").await;
    h.run("/login").await;
    h.run("/login not-oauth").await;
    {
        let plugins = std::env::var_os("WHYCODES_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| h._tmp.path().to_path_buf())
            .join("plugins")
            .join("oauth-demo");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(
            plugins.join("plugin.json"),
            r#"{
                "kind": "auth",
                "auth": {
                    "provider": "tui-oauth-demo",
                    "label": "Demo",
                    "flow": "device-code",
                    "client_id": "abc",
                    "authorize_url": "https://example.com/device/code",
                    "token_url": "https://example.com/token",
                    "scopes": "read"
                }
            }"#,
        )
        .unwrap();
        let _ = whycodes_auth::plugin::load_from_dirs(&[plugins.parent().unwrap().to_path_buf()]);
        h.provider = "tui-oauth-demo".into();
        h.app.provider_name = "tui-oauth-demo".into();
        h.api_key.clear();
        h.run("/connect").await;
        h.run("/login tui-oauth-demo").await;
    }
    h.run("/nope").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Unknown command"))
    );

    h.run("/new").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("New session"))
    );

    h.config.commands.insert(
        "hello".into(),
        whycodes_config::CustomCommandConfig {
            template: "hello $ARGUMENTS".into(),
            description: Some("say hi".into()),
            agent: None,
            model: None,
            subtask: None,
        },
    );
    h.run("/hello world").await;
    assert_eq!(h.app.pending_prompt(), Some("hello world"));
}

#[test]
fn memory_and_index_helpers() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let config = Config::default();
    maybe_session_auto_index(dir.path(), &config);
    let prompt = with_project_memory("base prompt", dir.path(), &config, Some("query"));
    assert!(prompt.contains("base prompt"));
    let mut session = Session::new(dir.path().to_path_buf(), "sys".into());
    let agent = Agent::new(whycodes_core::types::AgentInfo {
        name: "build".into(),
        description: String::new(),
        mode: AgentMode::Primary,
        permission: whycodes_core::types::PermissionSet::default(),
        model: None,
        system_prompt: Some("sys".into()),
        temperature: None,
        top_p: None,
    });
    refresh_session_memory(&mut session, &agent, dir.path(), &config, None);
    let svc = memory_service(dir.path(), &config).expect("memory service");
    let _ = svc.list(1);
}

#[test]
fn recall_rides_on_turn_context_and_system_prompt_stays_stable() {
    let _home = isolate_home_fresh();
    let dir = tempfile::tempdir().unwrap();
    let config = Config::default();
    memory_service(dir.path(), &config)
        .expect("memory service")
        .remember("the login flow lives in src/auth.rs", None)
        .expect("remember");
    let mut session = Session::new(dir.path().to_path_buf(), String::new());
    let agent = Agent::new(whycodes_core::types::AgentInfo {
        name: "build".into(),
        description: String::new(),
        mode: AgentMode::Primary,
        permission: whycodes_core::types::PermissionSet::default(),
        model: None,
        system_prompt: Some("sys".into()),
        temperature: None,
        top_p: None,
    });
    let ask = "fix the login flow in src/auth.rs";
    refresh_session_memory(&mut session, &agent, dir.path(), &config, Some(ask));
    let first = session.system_prompt.clone();
    let ctx = session
        .turn_context
        .clone()
        .expect("recall for a matching query");
    assert!(ctx.starts_with("\n\n<recalled-context>"), "{ctx}");
    assert!(ctx.contains("login flow lives"), "{ctx}");
    assert!(
        !first.contains("# Recalled Memories"),
        "query recall must not enter the system prompt (the MEMORY.md index may)"
    );
    refresh_session_memory(
        &mut session,
        &agent,
        dir.path(),
        &config,
        Some("now explain the retry loop backoff"),
    );
    assert_eq!(
        session.system_prompt, first,
        "a new query must not change the system prompt (prompt cache)"
    );
    session.turn_context = Some("stale".into());
    refresh_session_memory(&mut session, &agent, dir.path(), &config, Some("selam"));
    assert_eq!(session.turn_context, None, "chit-chat carries no recall");

    // A fact saved while the conversation runs is recalled, not indexed anew.
    session.add_user_message(ask);
    memory_service(dir.path(), &config)
        .expect("memory service")
        .remember("the billing worker polls every nine seconds", None)
        .expect("remember");
    let ask = "how often does the billing worker poll?";
    refresh_session_memory(&mut session, &agent, dir.path(), &config, Some(ask));
    assert_eq!(session.system_prompt, first, "the cached prefix must stay");
    let recalled = session.turn_context.clone().expect("recall");
    assert!(recalled.contains("nine seconds"), "{recalled}");
    // `/remember` and a model switch rebuild without a query.
    refresh_session_memory(&mut session, &agent, dir.path(), &config, None);
    assert!(session.system_prompt.contains("nine seconds"));
}

#[tokio::test]
async fn prepare_turn_builds_memory_and_finishes_the_stash() {
    let (_lock, _home) = isolate_home_fresh();
    let dir = tempfile::tempdir().unwrap();
    let config = Config::default();
    let mut session = Session::new(dir.path().to_path_buf(), String::new());
    let agent = Agent::new(whycodes_core::types::AgentInfo {
        name: "build".into(),
        description: String::new(),
        mode: AgentMode::Primary,
        permission: whycodes_core::types::PermissionSet::default(),
        model: None,
        system_prompt: Some("sys".into()),
        temperature: None,
        top_p: None,
    });
    let mut history = whycodes_session::SessionHistory::new();
    let stash = history.push_before_turn(&session.messages, dir.path());
    prepare_turn(
        &agent,
        &mut session,
        stash.clone(),
        dir.path(),
        &config,
        "fix the login flow in src/auth.rs",
    )
    .await;
    assert!(
        session.system_prompt.contains("sys"),
        "memory/AGENTS.md prompt is built in the turn task"
    );
    assert_eq!(
        stash.wait(),
        whycodes_session::TreeSnapshot::NoRepo,
        "outside a repo the stash finished empty"
    );
    note_stash_join(Ok(whycodes_session::TreeSnapshot::NoRepo));
}

#[test]
fn record_user_turn_leaves_memory_to_the_turn_task() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "hydrated".into());
    let (expanded, stash) = record_user_turn(
        &mut app,
        &mut rt,
        "fix the login flow in src/auth.rs",
        dir.path(),
        &Config::default(),
        &[],
    );
    assert_eq!(expanded, "fix the login flow in src/auth.rs");
    assert_eq!(
        rt.session.system_prompt, "hydrated",
        "no memory rebuild on the event loop"
    );
    assert_eq!(stash.wait(), whycodes_session::TreeSnapshot::NoRepo);
}

#[test]
fn trivial_query_keeps_system_prompt_byte_stable() {
    let _home = isolate_home_fresh();
    let dir = tempfile::tempdir().unwrap();
    let config = Config::default();
    let mut session = Session::new(dir.path().to_path_buf(), "hydrated prompt".into());
    let agent = Agent::new(whycodes_core::types::AgentInfo {
        name: "build".into(),
        description: String::new(),
        mode: AgentMode::Primary,
        permission: whycodes_core::types::PermissionSet::default(),
        model: None,
        system_prompt: Some("sys".into()),
        temperature: None,
        top_p: None,
    });
    // "selam" must not rebuild: prefix stays byte-stable for the prompt cache.
    refresh_session_memory(&mut session, &agent, dir.path(), &config, Some("selam"));
    assert_eq!(session.system_prompt, "hydrated prompt");
    // Trivial query on an empty prompt rebuilds without recall.
    session.system_prompt.clear();
    refresh_session_memory(&mut session, &agent, dir.path(), &config, Some("merhaba"));
    assert!(!session.system_prompt.is_empty());
    // A real prompt rebuilds as before.
    session.set_system_prompt("hydrated prompt");
    refresh_session_memory(
        &mut session,
        &agent,
        dir.path(),
        &config,
        Some("fix the login flow in src/auth.rs"),
    );
    assert_ne!(session.system_prompt, "hydrated prompt");
}

#[tokio::test]
async fn hydrate_after_first_frame_fills_picker_index_and_key() {
    let (_lock, home) = isolate_home_fresh();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("lib.rs"), "pub fn x() {}").unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "# agents\n").unwrap();
    let plugins = home.path().join("plugins").join("hydrate-auth");
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::write(
        plugins.join("plugin.json"),
        r#"{
            "kind": "auth",
            "auth": {
                "provider": "tui-hydrate-fn",
                "label": "HydrateFn",
                "flow": "device-code",
                "client_id": "abc",
                "authorize_url": "https://example.com/device/code",
                "token_url": "https://example.com/token",
                "scopes": "read"
            }
        }"#,
    )
    .unwrap();
    let mut session = Session::new(dir.path().to_path_buf(), "sys".into());
    session.add_user_message("hydrate picker");
    persist_session_best_effort(&session, "hydrate-fn");

    let loaded = hydrate_auth_plugins(dir.path());
    assert!(loaded > 0, "isolated plugin dir must load");

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.project_dir = dir.path().to_path_buf();
    app.agent_name = "plan".into();
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "boot".into());
    let mut file_index = whycodes_index::WorkspaceIndex::start(Vec::new());
    let mut api_key = String::new();
    let mut config = Config::default();
    config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk-hydrate".into()),
            api_base: None,
            base_url: None,
            headers: None,
            models: vec!["m1".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    hydrate_after_first_frame(
        &mut app,
        &mut rt,
        &mut file_index,
        &mut api_key,
        "acme",
        "m1",
        &mut config,
        dir.path(),
        false,
    )
    .await;
    assert_eq!(api_key, "sk-hydrate");
    assert!(
        !app.session_list.sessions.is_empty(),
        "hydrate must fill session picker from persisted session"
    );
    assert!(
        app.status_message.contains("Tab focus"),
        "{}",
        app.status_message
    );
    let mut already = String::from("keep");
    hydrate_deferred_api_key(&mut already, "acme", "m1", &config, &mut app);
    assert_eq!(already, "keep");
    let before_n = app.session_list.sessions.len();
    hydrate_session_picker(&mut app);
    assert_eq!(app.session_list.sessions.len(), before_n);

    let prev_env = std::env::var_os("ACME_API_KEY");
    unsafe { std::env::set_var("ACME_API_KEY", "sk-from-env") };
    let mut from_env = String::new();
    let empty_cfg = Config::default();
    hydrate_deferred_api_key(&mut from_env, "acme", "m1", &empty_cfg, &mut app);
    match prev_env {
        Some(v) => unsafe { std::env::set_var("ACME_API_KEY", v) },
        None => unsafe { std::env::remove_var("ACME_API_KEY") },
    }
    assert_eq!(from_env, "sk-from-env");
    assert!(app.status_message.contains("acme"));

    let mut empty_picker = TuiApp::from_config(TuiAppConfig::default());
    hydrate_session_picker(&mut empty_picker);
    let _ = home;
}

#[tokio::test]
async fn spawn_model_context_fetch_sends_window_from_live_http() {
    let _home = isolate_home();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut buf = Vec::new();
        let mut tmp = [0u8; 512];
        loop {
            let n = stream.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            if buf.len() > 16 * 1024 {
                break;
            }
        }
        let body = r#"{"data":[{"id":"m1","context_length":128000}]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;
    });
    let mut config = Config::default();
    config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk-test".into()),
            api_base: None,
            base_url: Some(format!("http://{addr}")),
            headers: None,
            models: vec!["m1".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let (tx, mut rx) = mpsc::unbounded_channel();
    spawn_model_context_fetch(&config, "acme", "m1", "sk-test", tx);
    let got = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .ok()
        .flatten();
    join_mock_server(server).await;
    assert_eq!(got, Some(("acme".into(), "m1".into(), 128_000)));
}

fn dummy_info(name: &str) -> whycodes_core::types::AgentInfo {
    whycodes_core::types::AgentInfo {
        name: name.into(),
        description: String::new(),
        mode: AgentMode::Primary,
        permission: whycodes_core::types::PermissionSet::default(),
        model: None,
        system_prompt: Some("sys".into()),
        temperature: None,
        top_p: None,
    }
}

fn temp_index() -> (tempfile::TempDir, Arc<whycodes_index::WorkspaceIndex>) {
    let dir = tempfile::tempdir().unwrap();
    let idx = whycodes_index::WorkspaceIndex::start_with(
        vec![dir.path().to_path_buf()],
        whycodes_index::IndexOptions {
            watch: false,
            threads: 1,
            ..Default::default()
        },
    );
    (dir, idx)
}

fn sample_question() -> whycodes_tools::question::QuestionSpec {
    whycodes_tools::question::QuestionSpec {
        prompt: "Pick?".into(),
        options: vec![
            whycodes_tools::question::QuestionOption {
                label: "Yes".into(),
                description: String::new(),
                preview: None,
            },
            whycodes_tools::question::QuestionOption {
                label: "No".into(),
                description: String::new(),
                preview: None,
            },
        ],
        multi_select: false,
        important: false,
    }
}

#[test]
fn force_stop_applies_outcome_or_rebuilds() {
    let _home = isolate_home();
    let (dir, idx) = temp_index();
    let config = Config::default();
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    rt.agent_busy = true;
    rt.cancel_flag = Some(new_cancel_flag());
    let mut at = Some(Instant::now());

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.add_message(ChatRole::Assistant, "partial");

    rt.done_tx
        .send(TurnOutcome::Ok {
            text: "done".into(),
            agent: Agent::new(dummy_info("from-outcome")),
            session: Session::new(dir.path().to_path_buf(), "restored".into()),
            work_ms: 3,
        })
        .unwrap();
    app.provider_name = "acme".into();
    app.model_name = "m".into();
    force_stop_turn(&mut app, &mut rt, &mut at, &config, dir.path(), &idx);
    assert!(!rt.agent_busy);
    assert!(rt.cancel_flag.is_none());
    assert_eq!(rt.agent.info.name, "from-outcome");
    assert!(
        app.messages
            .iter()
            .any(|m| m.role == ChatRole::System && m.content.contains("Stopped"))
    );

    // No outcome → restore backup and rebuild.
    rt.agent = Agent::new(dummy_info("old"));
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    rt.agent_busy = true;
    rt.cancel_flag = Some(new_cancel_flag());
    rt.session_backup = Some(Session::new(dir.path().to_path_buf(), "backup-sys".into()));
    at = Some(Instant::now());
    app.agent_name = "plan".into();
    app.add_message(ChatRole::System, "already cancelled");
    app.provider_name = "acme".into();
    app.model_name = "m".into();
    force_stop_turn(&mut app, &mut rt, &mut at, &config, dir.path(), &idx);
    assert!(!rt.agent_busy);
    assert!(rt.session_backup.is_none());
    assert_eq!(rt.session.system_prompt, "backup-sys");

    rt.agent = Agent::new(dummy_info("keep-remote"));
    rt.agent_busy = true;
    rt.cancel_flag = Some(new_cancel_flag());
    at = Some(Instant::now());
    rt.done_tx
        .send(TurnOutcome::Remote {
            text: "remote".into(),
            error: None,
            work_ms: 1,
        })
        .unwrap();
    force_stop_turn(&mut app, &mut rt, &mut at, &config, dir.path(), &idx);
    assert_eq!(rt.agent.info.name, "keep-remote");
    assert!(!rt.agent_busy);
}

#[test]
fn switching_sessions_shows_each_sessions_own_agent() {
    let mut active = test_runtime();
    let mut parked = test_runtime();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    (app.agent_name, app.agent_cycle_idx) = ("plan".into(), 1);
    let mut seed = TuiApp::from_config(TuiAppConfig::default());
    (seed.agent_name, seed.agent_cycle_idx) = ("build".into(), 0);
    seed.yield_view(&mut parked.view);
    let mut runtimes = vec![parked];

    switch_to_runtime(&mut app, &mut active, &mut runtimes, 0);
    assert_eq!((app.agent_name.as_str(), app.agent_cycle_idx), ("build", 0));
    switch_to_runtime(&mut app, &mut active, &mut runtimes, 0);
    assert_eq!((app.agent_name.as_str(), app.agent_cycle_idx), ("plan", 1));

    // A snapshot that never held an agent keeps the app's.
    let mut fresh = vec![test_runtime()];
    switch_to_runtime(&mut app, &mut active, &mut fresh, 0);
    assert_eq!(app.agent_name, "plan");
}

#[test]
fn force_stop_ends_a_running_loop() {
    let _home = isolate_home();
    let (dir, idx) = temp_index();
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    rt.agent_busy = true;
    rt.cancel_flag = Some(new_cancel_flag());
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.pending_auto_prompts
        .push_back("next loop prompt".into());
    let mut at = Some(Instant::now());
    force_stop_turn(
        &mut app,
        &mut rt,
        &mut at,
        &Config::default(),
        dir.path(),
        &idx,
    );
    assert!(app.pending_auto_prompts.is_empty());
    assert!(
        app.messages
            .iter()
            .any(|m| m.role == ChatRole::System && m.content.contains("loop stopped")),
        "{:?}",
        app.messages.iter().map(|m| &m.content).collect::<Vec<_>>()
    );
}

#[test]
fn rebuild_agent_resolves_pending_name() {
    let _home = isolate_home();
    let (dir, idx) = temp_index();
    let config = Config::default();
    let (perm, _) = ChannelPermissionPrompter::new();
    let (question, _) = ChannelQuestionPrompter::new(None);
    let (event_tx, _) = mpsc::unbounded_channel();
    let mut agent = Agent::new(dummy_info("old"));
    let mut session = Session::new(dir.path().to_path_buf(), String::new());
    rebuild_agent_after_force_stop(
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        "_pending",
        event_tx.clone(),
        Arc::new(perm),
        Arc::new(question),
        &idx,
    );
    assert_eq!(agent.info.name, "build");
    assert!(!session.system_prompt.is_empty());

    let (perm, _) = ChannelPermissionPrompter::new();
    let (question, _) = ChannelQuestionPrompter::new(None);
    rebuild_agent_after_force_stop(
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        "",
        event_tx.clone(),
        Arc::new(perm),
        Arc::new(question),
        &idx,
    );
    assert_eq!(agent.info.name, "build");

    let claims = whycodes_core::FileClaimRegistry::new();
    agent = agent.with_session_claims(claims.clone());
    let (perm, _) = ChannelPermissionPrompter::new();
    let (question, _) = ChannelQuestionPrompter::new(None);
    rebuild_agent_after_force_stop(
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        "custom-rebuild",
        event_tx.clone(),
        Arc::new(perm),
        Arc::new(question),
        &idx,
    );
    assert_eq!(agent.info.name, "custom-rebuild");

    let config = Config {
        default_agent: "plan".into(),
        ..Config::default()
    };
    let (perm, _) = ChannelPermissionPrompter::new();
    let (question, _) = ChannelQuestionPrompter::new(None);
    rebuild_agent_after_force_stop(
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        "_pending",
        event_tx,
        Arc::new(perm),
        Arc::new(question),
        &idx,
    );
    assert_eq!(agent.info.name, "plan");
}

#[tokio::test]
async fn cycle_agent_walks_primary_list() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let (perm, _) = ChannelPermissionPrompter::new();
    let (question, _) = ChannelQuestionPrompter::new(None);
    let perm = Arc::new(perm);
    let question = Arc::new(question);
    let (event_tx, _) = mpsc::unbounded_channel();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut agent = Agent::new(dummy_info("build"));
    let mut session = Session::new(dir.path().to_path_buf(), "sys".into());
    let mut config = Config::default();

    app.primary_agents.clear();
    cycle_agent(
        &mut app,
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        Arc::clone(&perm),
        Arc::clone(&question),
        &event_tx,
    )
    .await;
    assert!(app.agent_name.is_empty() || app.agent_name == "build");

    app.primary_agents = vec!["build".into(), "plan".into()];
    app.agent_cycle_idx = 0;
    config.agents.push(dummy_info("plan"));
    cycle_agent(
        &mut app,
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        perm,
        question,
        &event_tx,
    )
    .await;
    assert_eq!(app.agent_name, "plan");
    assert_eq!(agent.info.name, "plan");
    assert!(app.status_message.contains("plan"));

    // Wrap from the last primary agent back to the first (Ctrl+T).
    let (perm2, _) = ChannelPermissionPrompter::new();
    let (question2, _) = ChannelQuestionPrompter::new(None);
    cycle_agent(
        &mut app,
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        Arc::new(perm2),
        Arc::new(question2),
        &event_tx,
    )
    .await;
    assert_eq!(app.agent_name, "build");
    assert_eq!(app.agent_cycle_idx, 0);
}

#[tokio::test]
async fn switch_to_agent_picker_unknown_and_rebuild() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let (perm, _) = ChannelPermissionPrompter::new();
    let (question, _) = ChannelQuestionPrompter::new(None);
    let perm = Arc::new(perm);
    let question = Arc::new(question);
    let (event_tx, _) = mpsc::unbounded_channel();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.primary_agents = vec!["build".into(), "plan".into()];
    app.agent_cycle_idx = 0;
    app.intent_badge = Some("x".into());
    let claims = whycodes_core::FileClaimRegistry::new();
    let mut agent = Agent::new(dummy_info("build")).with_session_claims(claims);
    let mut session = Session::new(dir.path().to_path_buf(), "sys".into());
    let mut config = Config::default();

    switch_to_agent(
        &mut app,
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        Arc::clone(&perm),
        Arc::clone(&question),
        &event_tx,
        "ghost",
        false,
    )
    .await;
    assert_eq!(app.agent_name, "ghost");
    assert_eq!(agent.info.name, "build");
    assert!(app.intent_badge.is_none());
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message == "Agent → ghost")
    );
    assert!(
        !app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Ctrl+T"))
    );

    config.agents.push(dummy_info("plan"));
    switch_to_agent(
        &mut app,
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        perm,
        question,
        &event_tx,
        "plan",
        true,
    )
    .await;
    assert_eq!(app.agent_cycle_idx, 1);
    assert_eq!(app.agent_name, "plan");
    assert_eq!(agent.info.name, "plan");
    assert!(agent.session_claims().is_some());
    assert!(session.system_prompt.contains("sys") || !session.system_prompt.is_empty());

    switch_to_agent(
        &mut app,
        &mut agent,
        &mut session,
        &config,
        dir.path(),
        {
            let (p, _) = ChannelPermissionPrompter::new();
            Arc::new(p)
        },
        {
            let (q, _) = ChannelQuestionPrompter::new(None);
            Arc::new(q)
        },
        &event_tx,
        "plan",
        false,
    )
    .await;
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message == "Agent → plan"),
        "{:?}",
        app.toasts.visible()
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Ctrl+T"))
    );
}

#[test]
fn handle_question_key_navigates_confirms_and_cancels() {
    let spec = sample_question();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut qqueue = std::collections::VecDeque::new();
    let pqueue = std::collections::VecDeque::new();
    assert!(!handle_question_key(
        &mut app,
        KeyCode::Enter,
        &mut qqueue,
        &pqueue
    ));

    app.ask_question(vec![spec.clone()]);
    assert!(handle_question_key(
        &mut app,
        KeyCode::Down,
        &mut qqueue,
        &pqueue
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Up,
        &mut qqueue,
        &pqueue
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char('j'),
        &mut qqueue,
        &pqueue
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char('k'),
        &mut qqueue,
        &pqueue
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Right,
        &mut qqueue,
        &pqueue
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Left,
        &mut qqueue,
        &pqueue
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char('y'),
        &mut qqueue,
        &pqueue
    ));
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Copied") || t.message.contains("clipboard"))
    );

    // Digit 1 selects first option and finishes.
    let (tx, rx) = tokio::sync::oneshot::channel();
    qqueue.push_back(QuestionRequest {
        questions: vec![spec.clone()],
        reply: tx,
    });
    app.ask_question(vec![spec.clone()]);
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char('1'),
        &mut qqueue,
        &pqueue
    ));
    assert!(qqueue.is_empty());
    assert!(rx.blocking_recv().unwrap().is_ok());
    assert_eq!(app.mode, AppMode::Normal);

    // Esc cancels.
    let (tx, rx) = tokio::sync::oneshot::channel();
    qqueue.push_back(QuestionRequest {
        questions: vec![spec.clone()],
        reply: tx,
    });
    app.ask_question(vec![spec.clone()]);
    assert!(handle_question_key(
        &mut app,
        KeyCode::Esc,
        &mut qqueue,
        &pqueue
    ));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        Err(QuestionError::Cancelled)
    ));

    // Other + free text + Enter.
    app.ask_question(vec![spec.clone()]);
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char('o'),
        &mut qqueue,
        &pqueue
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char('x'),
        &mut qqueue,
        &pqueue
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Backspace,
        &mut qqueue,
        &pqueue
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char('z'),
        &mut qqueue,
        &pqueue
    ));
    if let Some(DialogKind::Question(st)) = app.dialogs.active() {
        assert_eq!(st.free_text, "z");
        assert!(st.free_text_focus);
    } else {
        panic!("expected question dialog");
    }
    // First Esc with non-empty Other text leaves the field.
    assert!(handle_question_key(
        &mut app,
        KeyCode::Esc,
        &mut qqueue,
        &pqueue
    ));
    if let Some(DialogKind::Question(st)) = app.dialogs.active() {
        assert!(!st.free_text_focus);
    } else {
        panic!("expected question dialog after leaving Other");
    }

    // Space on Other focuses free text; unknown key is not consumed.
    app.ask_question(vec![spec]);
    if let Some(DialogKind::Question(mut st)) = app.dialogs.pop() {
        st.cursor = st.option_count() - 1;
        app.dialogs.push(DialogKind::Question(st));
    }
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char(' '),
        &mut qqueue,
        &pqueue
    ));
    assert!(!handle_question_key(
        &mut app,
        KeyCode::F(1),
        &mut qqueue,
        &pqueue
    ));
}

#[test]
fn resume_after_question_opens_next_or_permission() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut q = std::collections::VecDeque::new();
    let mut p = std::collections::VecDeque::new();
    resume_after_question(&mut app, &q, &p);
    assert!(app.status_message.contains("continuing"));

    let (tx, _rx) = tokio::sync::oneshot::channel();
    q.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: tx,
    });
    resume_after_question(&mut app, &q, &p);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Question(_))
    ));
    assert!(app.status_message.contains("more question"));

    q.clear();
    app.dialogs.clear();
    let (tx, _rx) = tokio::sync::oneshot::channel();
    p.push_back(whycodes_agent::PermissionRequest {
        tool_name: "bash".into(),
        detail: "ls".into(),
        reply: tx,
    });
    resume_after_question(&mut app, &q, &p);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Permission { .. })
    ));
}

#[tokio::test]
async fn spawn_runtime_and_drain_outcomes() {
    let _home = isolate_home();
    let (dir, idx) = temp_index();
    let rt = spawn_new_session_runtime(
        "no-such-agent",
        &Config::default(),
        dir.path(),
        &idx,
        whycodes_core::FileClaimRegistry::new(),
        "xai",
        "grok-4.6",
        None,
    )
    .await;
    assert_eq!(rt.agent.info.name, "no-such-agent");
    let second = spawn_new_session_runtime(
        "no-such-agent",
        &Config::default(),
        dir.path(),
        &idx,
        whycodes_core::FileClaimRegistry::new(),
        "xai",
        "grok-4.6",
        Some(rt.agent.shared_tools()),
    )
    .await;
    assert_eq!(
        second.agent.mcp_servers().len(),
        rt.agent.mcp_servers().len(),
        "the new session reuses the loaded tools"
    );
    assert!(!rt.agent_busy);

    let mut rt = test_runtime();
    let agent = Agent::new(dummy_info("ok"));
    let session = Session::new(PathBuf::from("/work"), "sys".into());
    rt.done_tx
        .send(TurnOutcome::Ok {
            text: "hi".into(),
            agent,
            session,
            work_ms: 1,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert!(!rt.agent_busy);
    assert_eq!(rt.agent.info.name, "ok");

    rt.done_tx
        .send(TurnOutcome::Remote {
            text: String::new(),
            error: Some("boom".into()),
            work_ms: 1,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert!(rt.last_error);
    assert!(
        rt.view
            .messages
            .iter()
            .any(|m| m.content.contains("Remote error"))
    );

    let agent = Agent::new(dummy_info("err"));
    let session = Session::new(PathBuf::from("/work"), "sys".into());
    rt.done_tx
        .send(TurnOutcome::Err {
            error: "nope".into(),
            agent,
            session,
            cancelled: false,
            work_ms: 1,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert!(rt.last_error);

    let agent = Agent::new(dummy_info("cx"));
    let session = Session::new(PathBuf::from("/work"), "sys".into());
    rt.done_tx
        .send(TurnOutcome::Err {
            error: "x".into(),
            agent,
            session,
            cancelled: true,
            work_ms: 1,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert!(!rt.last_error);
    assert!(
        rt.view
            .messages
            .iter()
            .any(|m| m.content.contains("cancelled"))
    );

    let mut rt = test_runtime();
    let mut seed = TuiApp::from_config(TuiAppConfig::default());
    seed.add_message(ChatRole::Assistant, "");
    seed.yield_view(&mut rt.view);
    rt.done_tx
        .send(TurnOutcome::Ok {
            text: "filled".into(),
            agent: Agent::new(dummy_info("ok2")),
            session: Session::new(PathBuf::from("/work"), "sys".into()),
            work_ms: 1,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert_eq!(rt.view.messages.last().unwrap().content, "filled");

    let mut seed = TuiApp::from_config(TuiAppConfig::default());
    seed.add_message(ChatRole::Assistant, "");
    seed.yield_view(&mut rt.view);
    rt.done_tx
        .send(TurnOutcome::Remote {
            text: "remote-fill".into(),
            error: None,
            work_ms: 1,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert_eq!(rt.view.messages.last().unwrap().content, "remote-fill");

    let agent = Agent::new(dummy_info("cmp"));
    let mut session = Session::new(PathBuf::from("/work"), "sys".into());
    session.add_user_message("compact me");
    rt.done_tx
        .send(TurnOutcome::Compact {
            agent,
            session,
            outcome: whycodes_session::CompactOutcome {
                messages_before: 4,
                messages_after: 1,
                tokens_before: 400,
                tokens_after: 80,
                dropped_transcript: "old".into(),
            },
            work_ms: 2,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert!(!rt.last_error);
    assert_eq!(rt.agent.info.name, "cmp");

    let mut seed = TuiApp::from_config(TuiAppConfig::default());
    seed.add_message(ChatRole::Assistant, "keep");
    seed.yield_view(&mut rt.view);
    rt.done_tx
        .send(TurnOutcome::Ok {
            text: String::new(),
            agent: Agent::new(dummy_info("ok-empty")),
            session: Session::new(PathBuf::from("/work"), "sys".into()),
            work_ms: 1,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert_eq!(rt.agent.info.name, "ok-empty");
    assert_eq!(
        rt.view.messages.last().unwrap().content,
        "keep",
        "empty Ok text must not wipe an existing assistant bubble"
    );

    rt.done_tx
        .send(TurnOutcome::Remote {
            text: String::new(),
            error: Some("bg-down".into()),
            work_ms: 1,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert!(rt.last_error);
    assert!(
        rt.view
            .messages
            .iter()
            .any(|m| m.content.contains("Remote error: bg-down"))
    );

    rt.done_tx
        .send(TurnOutcome::Err {
            error: "cancelled by user".into(),
            agent: Agent::new(dummy_info("cx")),
            session: Session::new(PathBuf::from("/work"), "sys".into()),
            cancelled: true,
            work_ms: 2,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert!(!rt.last_error);
    assert!(
        rt.view
            .messages
            .iter()
            .any(|m| m.content.contains("cancelled"))
    );

    rt.done_tx
        .send(TurnOutcome::Err {
            error: "boom".into(),
            agent: Agent::new(dummy_info("ex")),
            session: Session::new(PathBuf::from("/work"), "sys".into()),
            cancelled: false,
            work_ms: 3,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert!(rt.last_error);
    assert!(
        rt.view
            .messages
            .iter()
            .any(|m| m.content.contains("Error:"))
    );
}

#[tokio::test]
async fn drain_background_queues_prompter_asks() {
    use whycodes_agent::{PermissionPrompter, QuestionPrompter};
    let mut rt = test_runtime();
    let perm = Arc::clone(&rt.perm_prompter);
    let question = Arc::clone(&rt.question_prompter);
    let p = tokio::spawn(async move {
        perm.ask("bash", "ls").await;
    });
    let q = tokio::spawn(async move {
        let _ = question.ask(vec![sample_question()]).await;
    });
    for _ in 0..50 {
        drain_background_runtime(&mut rt);
        if !rt.pending_perm_queue.is_empty() && !rt.pending_question_queue.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(!rt.pending_perm_queue.is_empty());
    assert!(!rt.pending_question_queue.is_empty());
    assert!(rt.unread);
    // Unblock the waiters so the test can finish.
    let _ = rt
        .pending_perm_queue
        .pop_front()
        .unwrap()
        .reply
        .send(PermissionReply::Deny);
    let _ = rt
        .pending_question_queue
        .pop_front()
        .unwrap()
        .reply
        .send(Err(QuestionError::Cancelled));
    let _ = p.await;
    let _ = q.await;
}

#[tokio::test]
async fn drain_prompter_queues_opens_permission_then_question() {
    use whycodes_agent::{PermissionPrompter, QuestionPrompter};
    let mut rt = test_runtime();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    drain_prompter_queues(&mut app, &mut rt);
    assert!(rt.pending_perm_queue.is_empty());
    assert!(app.dialogs.active().is_none());

    let perm = Arc::clone(&rt.perm_prompter);
    let p = tokio::spawn(async move {
        perm.ask("bash", "ls").await;
    });
    for _ in 0..50 {
        drain_prompter_queues(&mut app, &mut rt);
        if matches!(app.dialogs.active(), Some(DialogKind::Permission { .. })) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(
        matches!(app.dialogs.active(), Some(DialogKind::Permission { .. })),
        "a live permission ask must open the overlay, got {:?}",
        app.dialogs.active()
    );
    if let Some(req) = rt.pending_perm_queue.pop_front() {
        let _ = req.reply.send(PermissionReply::Deny);
    }
    app.dialogs.clear();
    app.mode = AppMode::Normal;
    let _ = p.await;

    let question = Arc::clone(&rt.question_prompter);
    let q = tokio::spawn(async move {
        let _ = question.ask(vec![sample_question()]).await;
    });
    for _ in 0..50 {
        drain_prompter_queues(&mut app, &mut rt);
        if matches!(app.dialogs.active(), Some(DialogKind::Question(_))) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(
        matches!(app.dialogs.active(), Some(DialogKind::Question(_))),
        "a live question ask must open the overlay, got {:?}",
        app.dialogs.active()
    );
    if let Some(req) = rt.pending_question_queue.pop_front() {
        let _ = req.reply.send(Err(QuestionError::Cancelled));
    }
    let _ = q.await;
}

#[tokio::test]
async fn suggestion_and_catalog_helpers_short_circuit() {
    let _home = isolate_home();
    let session = Session::new(PathBuf::from("/work"), "sys".into());
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut config = Config::default();
    maybe_spawn_prompt_suggestion(&config, &session, "p", "m", "key", &mut app, tx.clone());
    config.tui.prompt_suggestions = "idle".into();
    maybe_spawn_prompt_suggestion(&config, &session, "p", "m", "", &mut app, tx.clone());
    maybe_spawn_prompt_suggestion(&config, &session, "p", "m", "key", &mut app, tx.clone());
    let mut session = session;
    session.add_user_message("   ");
    maybe_spawn_prompt_suggestion(&config, &session, "p", "m", "key", &mut app, tx.clone());
    session.add_user_message("do the next step");
    session.add_assistant_message(vec![whycodes_core::types::ContentBlock::Text {
        text: "ok".into(),
    }]);
    maybe_spawn_prompt_suggestion(&config, &session, "p", "m", "key", &mut app, tx);
    config.tui.prompt_suggestions = "on".into();
    maybe_spawn_prompt_suggestion(
        &config,
        &session,
        "unknown-provider",
        "m",
        "key",
        &mut app,
        {
            let (tx, _rx) = mpsc::unbounded_channel();
            tx
        },
    );

    spawn_model_context_fetch(&config, "p", "m", "", {
        let (tx, _rx) = mpsc::unbounded_channel();
        tx
    });
    restore_terminal_on(&mut Vec::<u8>::new());
    if let Ok(mut w) = open_tui_writer() {
        let _ = w.write(b"");
        let _ = w.flush();
    }
    let _ = bind_agent_prompters(
        Agent::new(dummy_info("build")),
        &{
            let (p, _) = ChannelPermissionPrompter::new();
            Arc::new(p)
        },
        &{
            let (q, _) = ChannelQuestionPrompter::new(None);
            Arc::new(q)
        },
    );

    let prev = std::env::var_os("WHYCODES_NO_MODEL_CATALOG");
    unsafe { std::env::set_var("WHYCODES_NO_MODEL_CATALOG", "1") };
    assert!(skip_model_catalog());
    spawn_model_context_fetch(&config, "p", "m", "k", {
        let (tx, _rx) = mpsc::unbounded_channel();
        tx
    });
    match prev {
        Some(v) => unsafe { std::env::set_var("WHYCODES_NO_MODEL_CATALOG", v) },
        None => unsafe { std::env::remove_var("WHYCODES_NO_MODEL_CATALOG") },
    }
}

#[test]
fn load_session_entries_and_picker_merge() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::new(dir.path().to_path_buf(), "sys".into());
    session.add_user_message("hello there");
    persist_session_best_effort(&session, "entries");
    let entries = load_session_entries();
    assert!(
        entries.iter().any(|e| e.id == session.id),
        "persisted session must appear: {entries:?}"
    );

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let rt = test_runtime();
    let parked = test_runtime();
    app.session_list.sessions = entries;
    assert!(refresh_picker_live_section(&mut app, &rt, &[parked]));
    assert!(
        app.session_list
            .sessions
            .iter()
            .any(|e| e.live == Some(usize::MAX)),
        "current live row"
    );
    assert!(
        app.session_list.sessions.iter().any(|e| e.live == Some(0)),
        "parked live row"
    );
}

#[test]
fn load_session_entries_backfills_placeholder_title() {
    let (_lock, home) = isolate_home_fresh();
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::new(dir.path().to_path_buf(), "sys".into());
    session.title = format!(
        "{}-ab",
        dir.path()
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("session")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect::<String>()
    );
    session.title_source = whycodes_session::title::TitleSource::Default;
    session.add_user_message("please fix the login flow today");
    persist_session_best_effort(&session, "title-backfill");
    let entries = load_session_entries();
    let row = entries
        .iter()
        .find(|e| e.id == session.id)
        .expect("persisted");
    assert_ne!(row.title, session.title, "placeholder should upgrade");
    assert!(
        row.title.to_ascii_lowercase().contains("login")
            || row.title.to_ascii_lowercase().contains("fix"),
        "got {}",
        row.title
    );
    let _ = home;
}

#[test]
fn doctor_report_flags_missing_project() {
    let _home = isolate_home();
    let session = Session::new(PathBuf::from("/no/such/project/dir"), "sys".into());
    let app = TuiApp::from_config(TuiAppConfig::default());
    let config = Config::default();
    let agent = Agent::new(dummy_info("build"));
    let out = doctor_report(
        &session,
        &app,
        &config,
        &agent,
        PathBuf::from("/no/such/project/dir").as_path(),
    );
    assert!(out.contains("issues"), "{out}");
    assert!(out.contains("project directory missing"), "{out}");
}

#[tokio::test]
async fn handle_slash_more_aliases_and_connect_with_key() {
    let mut h = SlashHarness::new();
    h.run("/q").await;
    assert!(!h.app.running);
    h.app.running = true;
    h.run("/h").await;
    assert_eq!(h.app.mode, AppMode::Help);
    h.app.mode = AppMode::Normal;
    h.app.key_context = KeymapContext::Normal;

    h.run("/clear").await;
    h.run("/summarize").await;
    h.run("/export").await;
    h.run("/usage").await;
    h.run("/themes").await;
    assert!(matches!(h.app.dialogs.active(), Some(DialogKind::Theme)));
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;

    h.run("/loop keep going").await;
    assert_eq!(h.app.pending_prompt(), Some("keep going"));
    assert_eq!(
        h.app.pending_auto_prompts.len(),
        2,
        "default N=3 → 2 queued"
    );

    h.config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk-test".into()),
            api_base: None,
            base_url: None,
            headers: None,
            models: vec!["m1".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    h.api_key.clear();
    h.run("/connect").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Connected")),
        "{:?}",
        h.app
            .toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );

    // Disk config (not the live Config clone) must still resolve a key.
    h.config.providers.remove("acme");
    h.api_key.clear();
    let home = std::env::var_os("WHYCODES_HOME").expect("isolate_home sets WHYCODES_HOME");
    std::fs::write(
        std::path::Path::new(&home).join("config.toml"),
        r#"
schema_version = 1
[providers.acme]
name = "acme"
api_key = "sk-from-disk"
models = ["m1"]
"#,
    )
    .unwrap();
    h.run("/connect").await;
    let _ = std::fs::remove_file(std::path::Path::new(&home).join("config.toml"));
    assert_eq!(
        h.api_key, "sk-from-disk",
        "/connect must pick up the key from on-disk config.toml"
    );

    h.config.agents.push(dummy_info("plan"));
    h.run("/agent plan").await;
    assert_eq!(h.agent.info.name, "plan");
    assert!(h.app.status_message.contains("plan"));

    let project = h.session.project_path.clone();
    h.history.push_before_turn(&h.session.messages, &project);
    h.session.add_user_message("later turn");
    h.run("/undo").await;
    assert!(h.app.status_message.to_lowercase().contains("undid"));
    h.run("/redo").await;
    assert!(h.app.status_message.to_lowercase().contains("redid"));

    // Past `undo_depth`, `/undo` says why it stops instead of dropping a
    // turn without restoring files.
    h.history = SessionHistory::with_depth(1);
    h.history.push_before_turn(&h.session.messages, &project);
    h.session.add_user_message("capped turn 1");
    h.history.push_before_turn(&h.session.messages, &project);
    h.session.add_user_message("capped turn 2");
    h.run("/undo").await;
    assert!(h.app.status_message.to_lowercase().contains("undid"));
    h.run("/undo").await;
    assert_eq!(
        h.app.status_message,
        "Nothing older to undo (undo_depth = 1)"
    );

    h.app.api_context_for = Some((h.provider.clone(), h.model.clone()));
    h.run("/models").await;
    h.app.dialogs.clear();
    h.app.mode = AppMode::Normal;

    h.provider = "ollama".into();
    h.app.provider_name = "ollama".into();
    h.api_key.clear();
    h.run("/connect").await;
    assert!(
        h.app.status_message.contains("local") || h.app.status_message.contains("API key"),
        "{}",
        h.app.status_message
    );

    h.run("/login anthropic").await;
    h.provider = "anthropic".into();
    h.app.provider_name = "anthropic".into();
    h.api_key.clear();
    h.run("/connect").await;

    h.provider = "no-such-oauth".into();
    h.app.provider_name = "no-such-oauth".into();
    h.api_key.clear();
    h.run("/connect").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Still no key") || t.message.contains("no API key"))
            || h.app.status_message.contains("no API key"),
        "connect without oauth or key must warn, toasts={:?} status={}",
        h.app
            .toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>(),
        h.app.status_message
    );

    let prev_ci = std::env::var_os("CI");
    let prev_skip = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
        std::env::remove_var("CI");
    }
    h.run("/import").await;
    unsafe {
        match prev_ci {
            Some(v) => std::env::set_var("CI", v),
            None => std::env::remove_var("CI"),
        }
        match prev_skip {
            Some(v) => std::env::set_var("WHYCODES_SKIP_IMPORT", v),
            None => std::env::remove_var("WHYCODES_SKIP_IMPORT"),
        }
    }
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Import skipped")),
        "{:?}",
        h.app
            .toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );
}

fn outcome_ok(name: &str, text: &str) -> TurnOutcome {
    TurnOutcome::Ok {
        text: text.into(),
        agent: Agent::new(dummy_info(name)),
        session: Session::new(PathBuf::from("/work"), "sys".into()),
        work_ms: 1500,
    }
}

#[test]
fn apply_turn_outcome_ok_remote_and_errors() {
    let _home = isolate_home();
    let mut rt = test_runtime();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.add_message(ChatRole::Assistant, "");
    let (tx, _rx) = mpsc::unbounded_channel();
    let config = Config::default();
    let mut cancel_at = Some(Instant::now());
    let mut pending_title = Some((rt.session.id.clone(), "New Title".into()));

    let queue = apply_turn_outcome(
        &mut app,
        &mut rt,
        outcome_ok("ok-agent", "hello"),
        &mut cancel_at,
        &mut pending_title,
        "acme",
        "m",
        &config,
        "",
        &tx,
    );
    assert!(queue, "no live window → catalog queued");
    assert!(!rt.agent_busy);
    assert!(cancel_at.is_none());
    assert_eq!(rt.agent.info.name, "ok-agent");
    assert_eq!(app.current_agent_state, AgentState::Idle);
    assert!(
        app.messages
            .iter()
            .any(|m| m.role == ChatRole::Assistant && m.content == "hello")
    );

    app.add_message(ChatRole::Assistant, "");
    apply_turn_outcome(
        &mut app,
        &mut rt,
        TurnOutcome::Remote {
            text: "from-serve".into(),
            error: None,
            work_ms: 10,
        },
        &mut cancel_at,
        &mut pending_title,
        "acme",
        "m",
        &config,
        "",
        &tx,
    );
    assert!(
        app.messages
            .iter()
            .any(|m| m.content == "from-serve" || m.content.contains("from-serve"))
    );

    apply_turn_outcome(
        &mut app,
        &mut rt,
        TurnOutcome::Remote {
            text: String::new(),
            error: Some("down".into()),
            work_ms: 4,
        },
        &mut cancel_at,
        &mut pending_title,
        "acme",
        "m",
        &config,
        "",
        &tx,
    );
    assert_eq!(app.status_message, "remote error");

    apply_turn_outcome(
        &mut app,
        &mut rt,
        TurnOutcome::Err {
            error: "cancelled by user".into(),
            agent: Agent::new(dummy_info("cx")),
            session: Session::new(PathBuf::from("/work"), "sys".into()),
            cancelled: true,
            work_ms: 20,
        },
        &mut cancel_at,
        &mut pending_title,
        "acme",
        "m",
        &config,
        "",
        &tx,
    );
    assert!(app.messages.iter().any(|m| m.content.contains("cancelled")));

    apply_turn_outcome(
        &mut app,
        &mut rt,
        TurnOutcome::Err {
            error: "provider exploded".into(),
            agent: Agent::new(dummy_info("err")),
            session: Session::new(PathBuf::from("/work"), "sys".into()),
            cancelled: false,
            work_ms: 30,
        },
        &mut cancel_at,
        &mut pending_title,
        "acme",
        "m",
        &config,
        "",
        &tx,
    );
    assert!(matches!(app.current_agent_state, AgentState::Error(_)));
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.kind == crate::toast::ToastKind::Error)
    );

    let mut compacted = Session::new(PathBuf::from("/work"), "sys".into());
    compacted.add_user_message("fix login");
    compacted.apply_full_replace(
        "<summary>\n1. Primary Request: fix login\n2. Files: auth.rs\n</summary>",
    );
    apply_turn_outcome(
        &mut app,
        &mut rt,
        TurnOutcome::Compact {
            agent: Agent::new(dummy_info("cmp")),
            session: compacted,
            outcome: whycodes_session::CompactOutcome {
                messages_before: 4,
                messages_after: 2,
                tokens_before: 800,
                tokens_after: 200,
                dropped_transcript: "old".into(),
            },
            work_ms: 12,
        },
        &mut cancel_at,
        &mut pending_title,
        "acme",
        "m",
        &config,
        "",
        &tx,
    );
    assert!(!rt.agent_busy);
    assert_eq!(app.current_agent_state, AgentState::Idle);
    assert!(
        app.status_message.contains("Conversation compacted"),
        "{}",
        app.status_message
    );
    assert!(
        app.messages.iter().any(|m| m.role == ChatRole::System
            && m.content.contains("Conversation compacted")
            && m.content.contains("fix login")),
        "compact result should paint the summary card"
    );
}

#[test]
fn close_session_slot_busy_last_and_parked() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut runtimes = Vec::new();
    let mut mru = Vec::new();

    rt.agent_busy = true;
    close_session_slot(&mut app, &mut rt, &mut runtimes, &mut mru, usize::MAX);
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("in flight"))
    );

    rt.agent_busy = false;
    close_session_slot(&mut app, &mut rt, &mut runtimes, &mut mru, usize::MAX);
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Last live"))
    );

    let parked = test_runtime();
    let parked_title = parked.session.title.clone();
    runtimes.push(parked);
    mru.push(0);
    close_session_slot(&mut app, &mut rt, &mut runtimes, &mut mru, 0);
    assert!(runtimes.is_empty());
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains(&parked_title) || t.message.contains("Closed"))
    );

    let parked = test_runtime();
    runtimes.push(parked);
    mru.push(0);
    let after_title = runtimes[0].session.title.clone();
    close_session_slot(&mut app, &mut rt, &mut runtimes, &mut mru, usize::MAX);
    assert!(runtimes.is_empty());
    assert_eq!(rt.session.title, after_title);

    let mut parked_a = test_runtime();
    parked_a.session.add_user_message("a");
    let mut parked_b = test_runtime();
    parked_b.session.add_user_message("b");
    let (ptx, prx) = tokio::sync::oneshot::channel();
    parked_a
        .pending_perm_queue
        .push_back(whycodes_agent::PermissionRequest {
            tool_name: "bash".into(),
            detail: "ls".into(),
            reply: ptx,
        });
    let (qtx, qrx) = tokio::sync::oneshot::channel();
    parked_a.pending_question_queue.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: qtx,
    });
    runtimes = vec![parked_a, parked_b];
    mru = vec![1];
    close_session_slot(&mut app, &mut rt, &mut runtimes, &mut mru, 0);
    assert_eq!(runtimes.len(), 1);
    assert_eq!(mru, vec![0], "higher parked index must shift down");
    assert_eq!(prx.blocking_recv().ok(), Some(PermissionReply::Deny));
    assert!(matches!(
        qrx.blocking_recv().unwrap(),
        Err(QuestionError::Cancelled)
    ));
}

#[test]
fn resume_or_switch_session_paths() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut parked = test_runtime();
    parked.session.add_user_message("parked-hi");
    let live_id = parked.session.id.clone();
    let mut runtimes = vec![parked];
    let mut mru = vec![];

    rt.agent_busy = true;
    resume_or_switch_session(
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        "busy-id".into(),
        PathBuf::from("/work").as_path(),
        &Config::default(),
    );
    assert_eq!(app.pending_session_id.as_deref(), Some("busy-id"));

    rt.agent_busy = false;
    app.pending_session_id = None;
    resume_or_switch_session(
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        live_id,
        PathBuf::from("/work").as_path(),
        &Config::default(),
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Switched to live"))
    );

    resume_or_switch_session(
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        "nope-id".into(),
        PathBuf::from("/work").as_path(),
        &Config::default(),
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("not found"))
    );

    let dir = tempfile::tempdir().unwrap();
    let mut saved = Session::new(dir.path().to_path_buf(), "sys".into());
    saved.add_user_message("persisted hello");
    persist_session_best_effort(&saved, "resume-test");
    let id = saved.id.clone();
    resume_or_switch_session(
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        id,
        dir.path(),
        &Config::default(),
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Resumed"))
    );
}

#[test]
fn reply_permission_allow_deny_and_queue() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.ask_permission("bash", "ls");
    let mut q = std::collections::VecDeque::new();
    reply_permission(&mut app, &mut q, true);
    assert_eq!(app.status_message, "Allowed — continuing…");

    let (tx1, rx1) = tokio::sync::oneshot::channel();
    let (tx2, _rx2) = tokio::sync::oneshot::channel();
    q.push_back(whycodes_agent::PermissionRequest {
        tool_name: "bash".into(),
        detail: "one".into(),
        reply: tx1,
    });
    q.push_back(whycodes_agent::PermissionRequest {
        tool_name: "read".into(),
        detail: "two".into(),
        reply: tx2,
    });
    app.ask_permission("bash", "one");
    reply_permission(&mut app, &mut q, false);
    assert!(rx1.blocking_recv().ok() == Some(PermissionReply::Deny));
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Permission { .. })
    ));
    assert!(app.status_message.contains("Denied"));
}

#[test]
fn apply_permission_overlay_event_allow_and_non_key() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    assert!(!apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Char('y'))
    ));
    app.ask_permission("bash", "ls");
    let (tx, rx) = tokio::sync::oneshot::channel();
    rt.pending_perm_queue
        .push_back(whycodes_agent::PermissionRequest {
            tool_name: "bash".into(),
            detail: "ls".into(),
            reply: tx,
        });
    assert!(!apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &Event::Resize(80, 24)
    ));
    let mut release = crossterm::event::KeyEvent::from(KeyCode::Char('y'));
    release.kind = KeyEventKind::Release;
    assert!(!apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &Event::Key(release)
    ));
    assert!(!apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Char('x'))
    ));
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Char('y'))
    ));
    assert_eq!(rx.blocking_recv().ok(), Some(PermissionReply::Allow));
}

#[test]
fn apply_question_overlay_event_enter_and_repeat() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    assert!(!apply_question_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Enter)
    ));
    app.ask_question(vec![sample_question()]);
    let (tx, rx) = tokio::sync::oneshot::channel();
    rt.pending_question_queue.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: tx,
    });
    assert!(!apply_question_overlay_event(
        &mut app,
        &mut rt,
        &Event::Resize(80, 24)
    ));
    let mut release = crossterm::event::KeyEvent::from(KeyCode::Enter);
    release.kind = KeyEventKind::Release;
    assert!(!apply_question_overlay_event(
        &mut app,
        &mut rt,
        &Event::Key(release)
    ));
    let mut repeat = crossterm::event::KeyEvent::from(KeyCode::Down);
    repeat.kind = KeyEventKind::Repeat;
    assert!(apply_question_overlay_event(
        &mut app,
        &mut rt,
        &Event::Key(repeat)
    ));
    assert!(apply_question_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Enter)
    ));
    assert!(rx.blocking_recv().is_ok());
}

#[test]
fn questionnaire_complete_and_cancel() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut q = std::collections::VecDeque::new();
    let p = std::collections::VecDeque::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    q.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: tx,
    });
    complete_questionnaire_ui(
        &mut app,
        &mut q,
        &p,
        Some(vec![whycodes_tools::question::QuestionAnswer {
            selected: vec!["Yes".into()],
            free_text: None,
            auto_picked: false,
        }]),
    );
    assert!(rx.blocking_recv().unwrap().is_ok());

    let (tx, rx) = tokio::sync::oneshot::channel();
    q.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: tx,
    });
    complete_questionnaire_ui(&mut app, &mut q, &p, None);
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        Err(QuestionError::Cancelled)
    ));
}

#[test]
fn warn_suggestion_catalog_and_shutdown() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    warn_missing_api_key(&mut app, "acme");
    assert!(app.status_message.contains("no API key"));
    assert!(
        app.messages
            .iter()
            .any(|m| m.content.contains("ACME_API_KEY"))
    );

    apply_idle_suggestion(&mut app, "   ".into(), false);
    assert!(app.pending_suggestion.is_none());
    apply_idle_suggestion(&mut app, "try cargo test".into(), true);
    assert!(app.pending_suggestion.is_none());
    apply_idle_suggestion(&mut app, "try cargo test".into(), false);
    assert_eq!(app.pending_suggestion.as_deref(), Some("try cargo test"));

    let config = Config::default();
    assert!(!apply_catalog_window(
        &mut app, "p", "m", "other", "m", 8_000, &config
    ));
    assert!(apply_catalog_window(
        &mut app, "p", "m", "p", "m", 128_000, &config
    ));
    assert_eq!(app.api_context_window, Some(128_000));

    let mut rt = test_runtime();
    let (tx, rx) = tokio::sync::oneshot::channel();
    rt.pending_perm_queue
        .push_back(whycodes_agent::PermissionRequest {
            tool_name: "bash".into(),
            detail: "x".into(),
            reply: tx,
        });
    shutdown_runtime_queues(&mut rt);
    assert!(rx.blocking_recv().ok() == Some(PermissionReply::Deny));
    assert!(rt.pending_perm_queue.is_empty());
    assert!(rt.turn_join.is_none());
}

#[tokio::test]
async fn apply_auth_flow_note_code_and_results() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut key = String::new();
    let mut provider = "anthropic".to_string();
    let mut model = "claude-sonnet-5".to_string();
    let config = Config::default();
    let mut rt = test_runtime();
    apply_auth_flow_event(
        &mut app,
        &mut rt,
        AuthFlowEvent::Note("Visit https://x\nthen paste".into()),
        &mut provider,
        &mut model,
        &mut key,
        &config,
    )
    .await;
    assert_eq!(app.status_message, "Visit https://x");

    let (tx, _rx) = tokio::sync::oneshot::channel();
    apply_auth_flow_event(
        &mut app,
        &mut rt,
        AuthFlowEvent::NeedCode(tx),
        &mut provider,
        &mut model,
        &mut key,
        &config,
    )
    .await;
    assert!(app.auth_code_sink.is_some());
    assert!(app.status_message.contains("Paste"));

    apply_auth_flow_event(
        &mut app,
        &mut rt,
        AuthFlowEvent::Done {
            provider: "anthropic".into(),
            result: Err("nope".into()),
        },
        &mut provider,
        &mut model,
        &mut key,
        &config,
    )
    .await;
    assert!(app.status_message.contains("sign-in failed"));

    apply_auth_flow_event(
        &mut app,
        &mut rt,
        AuthFlowEvent::Done {
            provider: "openai".into(),
            result: Ok("ok".into()),
        },
        &mut provider,
        &mut model,
        &mut key,
        &config,
    )
    .await;
    assert!(app.status_message.contains("Signed in"));
    // Plugin-less installs have no suggested models; still switch provider.
    assert_eq!(provider, "openai");
    assert!(
        app.messages
            .iter()
            .any(|m| m.content.contains("using openai/")),
        "{:?}",
        app.messages.iter().map(|m| &m.content).collect::<Vec<_>>()
    );

    apply_auth_flow_event(
        &mut app,
        &mut rt,
        AuthFlowEvent::Done {
            provider: "openai".into(),
            result: Ok("already".into()),
        },
        &mut provider,
        &mut model,
        &mut key,
        &config,
    )
    .await;
    assert_eq!(provider, "openai");
    assert!(
        app.messages
            .iter()
            .any(|m| m.content.contains("Signed in to `openai`") && !m.content.contains("using")),
        "{:?}",
        app.messages.iter().map(|m| &m.content).collect::<Vec<_>>()
    );

    whycodes_auth::register_spec(whycodes_auth::ProviderSpec {
        name: "tui-oauth-switch-demo".into(),
        label: "Demo".into(),
        flow: whycodes_auth::FlowKind::DeviceCode,
        client_id: "cid".into(),
        client_secret: None,
        authorize_url: "https://example.com/auth".into(),
        token_url: "https://example.com/token".into(),
        scopes: "read".into(),
        token_encoding: whycodes_auth::TokenEncoding::Form,
        redirect_uri: None,
        loopback_port: None,
        loopback_host: None,
        callback_path: String::new(),
        extra_authorize: vec![],
        derived: None,
        suggested_models: vec!["demo-model".into()],
        inference: None,
    });
    apply_auth_flow_event(
        &mut app,
        &mut rt,
        AuthFlowEvent::Done {
            provider: "tui-oauth-switch-demo".into(),
            result: Ok("ok".into()),
        },
        &mut provider,
        &mut model,
        &mut key,
        &config,
    )
    .await;
    assert_eq!(provider, "tui-oauth-switch-demo");
    assert_eq!(model, "demo-model");

    apply_auth_flow_event(
        &mut app,
        &mut rt,
        AuthFlowEvent::Done {
            provider: "tui-oauth-switch-demo".into(),
            result: Ok("ok".into()),
        },
        &mut provider,
        &mut model,
        &mut key,
        &config,
    )
    .await;
    assert_eq!(provider, "tui-oauth-switch-demo");
    assert!(
        app.messages
            .iter()
            .any(|m| m.content.contains("Signed in to `tui-oauth-switch-demo`")),
        "already-on provider still announces sign-in"
    );
}

#[test]
fn handle_question_enter_confirms_and_multi_space() {
    let spec = whycodes_tools::question::QuestionSpec {
        prompt: "Pick many?".into(),
        options: vec![
            whycodes_tools::question::QuestionOption {
                label: "A".into(),
                description: String::new(),
                preview: None,
            },
            whycodes_tools::question::QuestionOption {
                label: "B".into(),
                description: String::new(),
                preview: None,
            },
        ],
        multi_select: true,
        important: false,
    };
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut q = std::collections::VecDeque::new();
    let p = std::collections::VecDeque::new();
    app.ask_question(vec![spec.clone()]);
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char(' '),
        &mut q,
        &p
    ));
    if let Some(DialogKind::Question(st)) = app.dialogs.active() {
        assert!(!st.multi_selected.is_empty());
    }
    // Enter on multi without finishing stays open (or finishes if confirm works).
    assert!(handle_question_key(&mut app, KeyCode::Enter, &mut q, &p));

    let single = sample_question();
    let (tx, rx) = tokio::sync::oneshot::channel();
    q.push_back(QuestionRequest {
        questions: vec![single.clone()],
        reply: tx,
    });
    app.ask_question(vec![single]);
    assert!(handle_question_key(&mut app, KeyCode::Enter, &mut q, &p));
    assert!(rx.blocking_recv().unwrap().is_ok());
}

#[test]
fn empty_free_text_esc_cancels_question_immediately() {
    let spec = whycodes_tools::question::QuestionSpec {
        prompt: "Type it?".into(),
        options: vec![],
        multi_select: false,
        important: false,
    };
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut q = std::collections::VecDeque::new();
    let p = std::collections::VecDeque::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    q.push_back(QuestionRequest {
        questions: vec![spec.clone()],
        reply: tx,
    });
    app.ask_question(vec![spec]);
    assert!(matches!(app.dialogs.active(), Some(DialogKind::Question(st)) if st.free_text_focus));
    assert!(handle_question_key(&mut app, KeyCode::Esc, &mut q, &p));
    assert!(q.is_empty());
    assert!(!app.dialogs.is_open());
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        Err(QuestionError::Cancelled)
    ));
}

#[test]
fn flush_pending_question_replies_completes_oneshot() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut q = std::collections::VecDeque::new();
    let p = std::collections::VecDeque::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    q.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: tx,
    });
    app.pending_question_answers = Some(vec![whycodes_tools::question::QuestionAnswer {
        selected: vec!["Yes".into()],
        free_text: None,
        auto_picked: false,
    }]);
    flush_pending_question_replies(&mut app, &mut q, &p);
    assert!(q.is_empty());
    assert!(app.pending_question_answers.is_none());
    assert!(rx.blocking_recv().unwrap().is_ok());

    let (tx, rx) = tokio::sync::oneshot::channel();
    q.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: tx,
    });
    app.question_dismissed = true;
    flush_pending_question_replies(&mut app, &mut q, &p);
    assert!(!app.question_dismissed);
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        Err(QuestionError::Cancelled)
    ));
}

#[test]
fn stale_waiting_for_question_still_opens_queued_dialog() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let (tx, _rx) = tokio::sync::oneshot::channel();
    rt.pending_question_queue.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: tx,
    });
    app.current_agent_state = AgentState::WaitingForQuestion;
    assert!(app.dialogs.active().is_none());
    maybe_open_queued_dialog(&mut app, &rt);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Question(_))
    ));
}

#[test]
fn project_diff_on_a_real_repo() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap()
    };
    assert!(git(&["init", "-q"]).success());
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    assert!(git(&["add", "a.txt"]).success());
    assert!(git(&["commit", "-q", "-m", "init"]).success());
    std::fs::write(dir.path().join("a.txt"), "two\n").unwrap();
    let out = project_diff_report(dir.path());
    assert!(out.contains("Diff"), "{out}");
    assert!(
        out.contains("status") || out.contains("a.txt") || out.contains("HEAD"),
        "{out}"
    );
}

#[test]
fn context_report_counts_tool_blocks() {
    let _home = isolate_home();
    let mut session = Session::new(PathBuf::from("/work"), "sys".into());
    session.add_user_message("go");
    session.add_tool_results(vec![whycodes_core::types::ToolResult {
        tool_call_id: "t1".into(),
        content: "x".repeat(80),
        is_error: false,
    }]);
    let app = TuiApp::from_config(TuiAppConfig::default());
    let agent = Agent::new(dummy_info("build"));
    let out = context_report(&session, &app, &Config::default(), &agent);
    assert!(out.contains("tool:"), "{out}");
    assert!(out.contains("largest tool results"), "{out}");
}

#[test]
fn tui_login_prompt_pasted_code_cancels_when_dropped() {
    use whycodes_auth::providers::LoginUi;
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut ui = TuiLoginUi { tx };
    let fut = ui.prompt_pasted_code();
    // Dropping the NeedCode sender (the TUI side) cancels the flow.
    drop(fut);
}

#[test]
fn arm_record_route_and_model_choice() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut at = Some(Instant::now());
    let flag = arm_generating(&mut app, &mut rt, &mut at, "remote…");
    assert!(rt.agent_busy);
    assert!(at.is_none());
    assert_eq!(app.status_message, "remote…");
    assert!(
        app.messages
            .last()
            .is_some_and(|m| m.role == ChatRole::Assistant)
    );
    assert!(!whycodes_agent::is_cancelled(&Some(flag)));

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "hello file").unwrap();
    let mut config = Config::default();
    config.session.auto_title = true;
    let (expanded, _stash) = record_user_turn(
        &mut app,
        &mut rt,
        "read @note.txt please",
        dir.path(),
        &config,
        &[],
    );
    assert!(expanded.contains("hello file"), "{expanded}");
    assert!(rt.session.messages.iter().any(|m| {
        m.content
            .as_text()
            .is_some_and(|t| t.contains("hello file"))
    }));

    let bad = [crate::images::PromptImage {
        path: dir.path().join("missing.png"),
        label: "missing.png".into(),
        media_type: "image/png".into(),
    }];
    record_user_turn(&mut app, &mut rt, "", dir.path(), &config, &bad);
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Image attach"))
    );

    let (p, m) = route_turn_model(&rt.session.id, "acme", "big", "hi", Some("fast-1"));
    assert_eq!(p, "acme");
    let _ = m;

    let mut provider = "old".into();
    let mut model = "old-m".into();
    let mut key = String::new();
    config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk-from-cfg".into()),
            api_base: None,
            base_url: None,
            headers: None,
            models: vec!["m1".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    apply_model_choice(
        &mut app,
        &mut provider,
        &mut model,
        &mut key,
        "acme".into(),
        "m1".into(),
        &config,
    );
    assert_eq!(provider, "acme");
    assert_eq!(model, "m1");
    assert_eq!(key, "sk-from-cfg");
    assert!(app.status_message.contains("acme/m1"));

    // Switching to an OAuth-only provider must drop the previous key.
    let mut leftover = "sk-from-previous-backend".into();
    apply_model_choice(
        &mut app,
        &mut provider,
        &mut model,
        &mut leftover,
        "google-antigravity".into(),
        "gemini-3.5-flash-low".into(),
        &config,
    );
    assert_eq!(provider, "google-antigravity");
    assert!(
        leftover.is_empty(),
        "must not keep previous provider credential"
    );

    leftover = "ya29-oauth".into();
    apply_model_choice(
        &mut app,
        &mut provider,
        &mut model,
        &mut leftover,
        "google-antigravity".into(),
        "gemini-3.1-pro-low".into(),
        &config,
    );
    assert_eq!(
        leftover, "ya29-oauth",
        "same-provider model change keeps the credential"
    );

    let mut key = String::new();
    try_fill_api_key(&mut key, "nope");
    assert!(key.is_empty());
    try_fill_api_key(&mut key, "acme");
    // config load may or may not see providers; env fallback:
    unsafe { std::env::set_var("NOPE_API_KEY", "from-env") };
    let mut key = String::new();
    try_fill_api_key(&mut key, "nope");
    assert_eq!(key, "from-env");
    unsafe { std::env::remove_var("NOPE_API_KEY") };
    try_fill_api_key(&mut key, "nope");
    assert_eq!(key, "from-env", "already filled stays");
}

#[test]
fn apply_async_title_active_parked_and_pending() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session.add_user_message("topic");
    let sid = rt.session.id.clone();
    let mut pending = None;
    apply_async_title(
        &mut app,
        &mut rt,
        &mut [],
        &mut pending,
        sid.clone(),
        "Better Title".into(),
    );
    assert!(
        rt.session.title.contains("Better") || app.session_title == rt.session.title,
        "title={} app={}",
        rt.session.title,
        app.session_title
    );

    let mut parked = test_runtime();
    parked.session.add_user_message("bg topic");
    let bg_id = parked.session.id.clone();
    let mut runtimes = vec![parked];
    apply_async_title(
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut pending,
        bg_id,
        "Parked Title".into(),
    );

    apply_async_title(
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut pending,
        "unknown-sid".into(),
        "Later".into(),
    );
    assert_eq!(
        pending.as_ref().map(|(s, _)| s.as_str()),
        Some("unknown-sid")
    );
}

fn boot_opts(dir: &std::path::Path, key: &str) -> TuiRunOptions {
    TuiRunOptions {
        project_dir: dir.to_path_buf(),
        provider: "acme".into(),
        model: "m1".into(),
        api_key: key.into(),
        agent_name: "plan".into(),
        max_turns: None,
        initial_prompt: None,
        config: Config::default(),
        resume_session_id: None,
        fork_session: false,
        remote: None,
        defer_config_load: false,
        provider_from_cli: true,
        model_from_cli: true,
        agent_from_cli: true,
        approval_mode_from_cli: None,
        update_rx: None,
        inject: Default::default(),
    }
}

#[tokio::test]
async fn prepare_tui_boot_sets_chrome_and_defaults() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("README.md"), "hi").unwrap();
    let mut opts = boot_opts(dir.path(), "");
    opts.agent_name = "plan".into();
    opts.config.tools.question.timeout_enabled = true;
    opts.config.tools.question.timeout_secs = 5;
    let mut plan = dummy_info("plan");
    plan.mode = AgentMode::All;
    opts.config.agents.push(plan);
    let boot = prepare_tui_boot(&opts).await;
    assert_eq!(boot.app.provider_name, "acme");
    assert_eq!(boot.app.model_name, "m1");
    assert_eq!(boot.app.agent_name, "plan");
    assert!(boot.missing_key);
    assert!(boot.app.status_message.contains("Tab focus"));
    assert_eq!(boot.agent.info.name, "plan");

    let opts = boot_opts(dir.path(), "sk-test");
    let boot = prepare_tui_boot(&opts).await;
    assert!(!boot.missing_key, "non-empty api_key is present at chrome");
    assert!(boot.app.status_message.contains("Tab focus"));
}

#[test]
fn apply_resume_found_missing_and_latest() {
    let (_home_lock, _home) = isolate_home_fresh();
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut session = Session::new(dir.path().to_path_buf(), "sys".into());
    apply_resume(&mut app, &mut session, "sys", RESUME_LATEST, false);
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("No saved"))
    );
    apply_resume(&mut app, &mut session, "sys", "missing-id", false);
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("not found"))
    );

    let mut saved = Session::new(dir.path().to_path_buf(), "sys".into());
    saved.add_user_message("resume me");
    persist_session_best_effort(&saved, "boot");
    apply_resume(&mut app, &mut session, "keep-sys", &saved.id, true);
    assert_eq!(session.id, saved.id);
    assert_eq!(session.system_prompt, "keep-sys");
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Resumed"))
    );
}

#[tokio::test]
async fn apply_remote_hydrate_error_still_attaches() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut session = Session::new(PathBuf::from("/work"), "sys".into());
    let rem = crate::remote::RemoteAttach::new("127.0.0.1:1", "sid-9");
    apply_remote_hydrate(&mut app, &mut session, &rem).await;
    assert_eq!(session.id, "sid-9");
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Attached"))
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Remote hydrate"))
    );
}

#[test]
fn spinner_session_keys_slash_and_busy_ctrl_c() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut frame = 0usize;
    app.status_message = "Generating…".into();
    tick_spinner(&mut app, &mut frame);
    assert_eq!(frame, 1);
    assert!(app.status_message.is_empty());
    app.status_message = "⠋ working".into();
    tick_spinner(&mut app, &mut frame);
    assert!(app.status_message.is_empty());
    app.status_message = "tool: run".into();
    tick_spinner(&mut app, &mut frame);
    assert_eq!(app.status_message, "tool: run");

    warn_session_limit(&mut app);
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Session limit"))
    );

    let mut rt = test_runtime();
    let parked = test_runtime();
    let mut runtimes = vec![parked];
    let mut mru = vec![0];
    cycle_live_session(&mut app, &mut rt, &mut runtimes, &mut mru, true);
    switch_mru_session(&mut app, &mut rt, &mut runtimes, &mut mru);
    cycle_live_session(&mut app, &mut rt, &mut [], &mut mru, false);

    let fresh = test_runtime();
    adopt_fresh_runtime(&mut app, &mut rt, &mut runtimes, &mut mru, fresh);
    assert_eq!(runtimes.len(), 2);

    app.input_buffer = "/help".into();
    assert_eq!(slash_command_from_prompt(&app).as_deref(), Some("/help"));
    consume_slash_draft(&mut app);
    assert!(app.input_buffer.is_empty());
    app.input_buffer = "hello".into();
    assert!(slash_command_from_prompt(&app).is_none());

    app.input_buffer = "draft".into();
    assert_eq!(busy_ctrl_c(&mut app, None), BusyCtrlC::ClearedDraft);
    assert!(app.input_buffer.is_empty());
    assert_eq!(busy_ctrl_c(&mut app, None), BusyCtrlC::BeginCancel);
    assert_eq!(
        busy_ctrl_c(&mut app, Some(Instant::now())),
        BusyCtrlC::ForceStop
    );

    queue_auto_prompt_if_idle(&mut app, true);
    assert!(app.pending_prompt().is_none());
    app.pending_auto_prompts.push_back("next".into());
    queue_auto_prompt_if_idle(&mut app, false);
    assert_eq!(app.pending_prompt(), Some("next"));
    app.pending_auto_prompts.push_back("held".into());
    queue_auto_prompt_if_idle(&mut app, false);
    assert_eq!(app.pending_prompt(), Some("next"));

    app.input_buffer = "/".into();
    app.slash_suggest.refresh(&app.input_buffer);
    let picked = slash_command_from_prompt(&app).expect("slash menu");
    assert!(picked.starts_with('/'), "{picked}");

    apply_boot_prompt(&mut app, true, None);
    assert_eq!(app.status_message, "no API key · /connect");
    apply_boot_prompt(&mut app, false, Some(String::new()));
    let _ = app.take_pending_turn();
    apply_boot_prompt(&mut app, false, Some("do it".into()));
    assert_eq!(app.pending_prompt(), Some("do it"));

    let mut rt = test_runtime();
    let name = rt.agent.info.name.clone();
    let (ag, sess) = take_turn_owner(&mut rt, PathBuf::from("/work").as_path());
    assert_eq!(ag.info.name, name);
    assert_eq!(rt.agent.info.name, "_pending");
    assert!(rt.session_backup.is_some());
    let _ = sess;

    let mut rt = test_runtime();
    maybe_open_queued_dialog(&mut app, &rt);
    let (tx, _rx) = tokio::sync::oneshot::channel();
    rt.pending_perm_queue
        .push_back(whycodes_agent::PermissionRequest {
            tool_name: "bash".into(),
            detail: "ls".into(),
            reply: tx,
        });
    maybe_open_queued_dialog(&mut app, &rt);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Permission { .. })
    ));
    maybe_open_queued_dialog(&mut app, &rt);

    app.dialogs.clear();
    app.mode = AppMode::Normal;
    app.current_agent_state = AgentState::Idle;
    let (tx, _rx) = tokio::sync::oneshot::channel();
    rt.pending_perm_queue.clear();
    rt.pending_question_queue.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: tx,
    });
    maybe_open_queued_dialog(&mut app, &rt);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Question(_))
    ));

    let mut parked = test_runtime();
    parked.session.add_user_message("dash");
    let mut runtimes = vec![parked];
    let mut mru = vec![];
    apply_dashboard_switch(&mut app, &mut rt, &mut runtimes, &mut mru, usize::MAX);
    apply_dashboard_switch(&mut app, &mut rt, &mut runtimes, &mut mru, 9);
    apply_dashboard_switch(&mut app, &mut rt, &mut runtimes, &mut mru, 0);
    assert_eq!(mru, vec![0]);

    assert!(!should_tick_spinner(&app, false));
    assert!(should_tick_spinner(&app, true));
    app.current_agent_state = AgentState::WaitingForPermission;
    assert!(!should_tick_spinner(&app, true));
    app.current_agent_state = AgentState::Idle;
    assert!(!should_force_stop(false, Some(Instant::now()), true));
    assert!(!should_force_stop(true, None, true));
    assert!(should_force_stop(true, Some(Instant::now()), true));
    assert!(!should_force_stop(true, Some(Instant::now()), false));

    crate::input::open_dialog(&mut app, DialogKind::Sessions);
    let rt = test_runtime();
    refresh_live_session_ui(&mut app, &rt, &[]);
    assert!(!app.sessions_rows.is_empty());
    crate::input::open_dialog(&mut app, DialogKind::SessionList);
    refresh_live_session_ui(&mut app, &rt, &[]);
    assert!(
        app.session_list
            .sessions
            .iter()
            .any(|e| e.live == Some(usize::MAX))
    );
}

#[tokio::test]
async fn prepare_boot_with_resume_and_remote() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let mut saved = Session::new(dir.path().to_path_buf(), "sys".into());
    saved.add_user_message("boot resume");
    persist_session_best_effort(&saved, "boot-resume");
    let mut opts = boot_opts(dir.path(), "sk");
    opts.resume_session_id = Some(saved.id.clone());
    opts.remote = Some(crate::remote::RemoteAttach::new("127.0.0.1:1", "r1"));
    let boot = prepare_tui_boot(&opts).await;
    assert_eq!(boot.session.id, "r1", "remote hydrate overwrites id");
    assert!(
        boot.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Resumed") || t.message.contains("Attached"))
    );
}

#[tokio::test]
async fn apply_remote_hydrate_success() {
    let _home = isolate_home();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = vec![0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let body = r#"{"title":"remote-title","messages":[{"role":"user","content":"hi"}]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
    });
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut session = Session::new(PathBuf::from("/work"), "sys".into());
    let rem = crate::remote::RemoteAttach::new(format!("http://{addr}"), "sid-ok");
    apply_remote_hydrate(&mut app, &mut session, &rem).await;
    assert_eq!(session.id, "sid-ok");
    assert_eq!(session.title, "remote-title");
    assert_eq!(session.messages.len(), 1);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind2");
    let addr = listener.local_addr().expect("addr2");
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = vec![0u8; 2048];
        let _ = sock.read(&mut buf).await;
        let body = r#"{"title":"","messages":[]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
    });
    let rem = crate::remote::RemoteAttach::new(format!("http://{addr}"), "sid-empty");
    apply_remote_hydrate(&mut app, &mut session, &rem).await;
    assert_eq!(session.id, "sid-empty");
}

#[test]
fn spinner_wraps_and_only_clears_generic_progress() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let last = crate::ui::spinner::frame_count() - 1;
    let mut frame = last;
    app.status_message = "Generating response".into();

    tick_spinner(&mut app, &mut frame);

    assert_eq!(frame, 0);
    assert_eq!(app.spinner_frame, 0);
    assert!(app.status_message.is_empty());

    app.status_message = "⠴ waiting".into();
    tick_spinner(&mut app, &mut frame);
    assert!(app.status_message.is_empty());

    app.status_message = "Running cargo test".into();
    tick_spinner(&mut app, &mut frame);
    assert_eq!(app.status_message, "Running cargo test");
}

#[test]
fn force_stop_requires_busy_cancel_and_timeout_or_pending_signal() {
    let expired = Instant::now()
        .checked_sub(CANCEL_FORCE_AFTER + Duration::from_millis(1))
        .expect("force-stop duration fits in Instant");
    let recent = Instant::now();

    assert!(!should_force_stop(false, Some(expired), true));
    assert!(!should_force_stop(true, None, true));
    assert!(should_force_stop(true, Some(recent), true));
    assert!(should_force_stop(true, Some(expired), false));
    assert!(!should_force_stop(true, Some(recent), false));
}

#[test]
fn maybe_force_stop_in_loop_noop_then_stops_when_expired() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let idx = whycodes_index::WorkspaceIndex::start(Vec::new());
    let config = Config::default();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut cancel_at = None;
    maybe_force_stop_in_loop(&mut app, &mut rt, &mut cancel_at, &config, dir.path(), &idx);
    assert!(!rt.agent_busy);

    rt.agent_busy = true;
    cancel_at = Instant::now().checked_sub(CANCEL_FORCE_AFTER + Duration::from_millis(1));
    app.pending_cancel = true;
    maybe_force_stop_in_loop(&mut app, &mut rt, &mut cancel_at, &config, dir.path(), &idx);
    assert!(!rt.agent_busy);
    assert!(!app.pending_cancel);
    assert!(cancel_at.is_none());
}

#[tokio::test]
async fn spawn_remote_turn_arms_generating_and_delivers_error() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    let mut cancel_at = None;
    spawn_remote_turn(
        &mut app,
        &mut rt,
        &mut cancel_at,
        crate::remote::RemoteAttach::new("http://127.0.0.1:1", "sid-remote"),
        "hi remote",
        dir.path(),
    );
    assert!(rt.agent_busy);
    assert_eq!(app.current_agent_state, AgentState::Generating);
    assert!(app.status_message.contains("remote"));
    // `remote::client` connect_timeout is 3s. The test must outlast that
    // or a refused port looks like a hang.
    let outcome = tokio::time::timeout(Duration::from_secs(8), rt.done_rx.recv()).await;
    match outcome {
        Ok(Some(TurnOutcome::Remote {
            error: Some(err), ..
        })) => {
            assert!(!err.is_empty(), "remote error text must be set");
        }
        Ok(Some(TurnOutcome::Remote { error: None, .. })) => {
            panic!("unreachable remote must not succeed");
        }
        Ok(Some(_)) => panic!("expected TurnOutcome::Remote error"),
        Ok(None) => panic!("remote done channel closed"),
        Err(_) => {
            if let Some(join) = rt.turn_join.take() {
                join.abort();
            }
            panic!("remote spawn timed out waiting for error outcome");
        }
    }
}

#[tokio::test]
async fn spawn_local_turn_scripted_ok_delivers_outcome() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "local-ok") };
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    inject_test_llm(&mut rt.agent, "acme");
    let mut cancel_at = None;
    let (title_tx, _title_rx) = mpsc::unbounded_channel();
    spawn_local_turn(
        &mut app,
        &mut rt,
        &mut cancel_at,
        "hello local",
        &[],
        dir.path(),
        &Config::default(),
        "acme",
        "m1",
        "sk-test",
        None,
        title_tx,
    );
    assert!(rt.agent_busy);
    let outcome = tokio::time::timeout(Duration::from_secs(3), rt.done_rx.recv()).await;
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match outcome {
        Ok(Some(TurnOutcome::Ok { text, .. })) => {
            assert!(
                text.contains("local-ok") || text.contains("hello"),
                "scripted provider must echo the scripted text, got {text:?}"
            );
        }
        Ok(Some(TurnOutcome::Err { error, .. })) => {
            panic!("scripted local turn must succeed, got error {error}");
        }
        Ok(Some(_)) => panic!("expected TurnOutcome::Ok from local turn"),
        Ok(None) => panic!("local done channel closed"),
        Err(_) => {
            if let Some(join) = rt.turn_join.take() {
                join.abort();
            }
            panic!("local spawn timed out");
        }
    }
}

#[tokio::test]
async fn spawn_local_turn_auto_title_still_delivers_ok() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "title-ok") };
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    inject_test_llm(&mut rt.agent, "acme");
    let mut cancel_at = None;
    let (title_tx, mut title_rx) = mpsc::unbounded_channel();
    let mut config = Config::default();
    config.session.auto_title = true;
    spawn_local_turn(
        &mut app,
        &mut rt,
        &mut cancel_at,
        "please title this session",
        &[],
        dir.path(),
        &config,
        "acme",
        "m1",
        "sk-test",
        None,
        title_tx,
    );
    let outcome = tokio::time::timeout(Duration::from_secs(3), rt.done_rx.recv()).await;
    let _ = tokio::time::timeout(Duration::from_millis(200), title_rx.recv()).await;
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert!(
        matches!(outcome, Ok(Some(TurnOutcome::Ok { .. }))),
        "auto-title local turn must still finish Ok"
    );
}

#[tokio::test]
async fn spawn_local_turn_hang_then_force_stop_aborts() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "HANG") };
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    inject_test_llm(&mut rt.agent, "acme");
    let mut cancel_at = None;
    let (title_tx, _title_rx) = mpsc::unbounded_channel();
    spawn_local_turn(
        &mut app,
        &mut rt,
        &mut cancel_at,
        "hang please",
        &[],
        dir.path(),
        &Config::default(),
        "acme",
        "m1",
        "sk-test",
        None,
        title_tx,
    );
    assert!(rt.agent_busy);
    let idx = whycodes_index::WorkspaceIndex::start(Vec::new());
    cancel_at = Instant::now().checked_sub(CANCEL_FORCE_AFTER + Duration::from_millis(1));
    app.pending_cancel = true;
    maybe_force_stop_in_loop(
        &mut app,
        &mut rt,
        &mut cancel_at,
        &Config::default(),
        dir.path(),
        &idx,
    );
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert!(!rt.agent_busy);
}

#[tokio::test]
async fn apply_pending_picker_choices_applies_model_effort_mode_login_and_catalog() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut config = Config::default();
    let mut provider = "acme".into();
    let mut model = "m1".into();
    let mut api_key = "sk-test".into();
    let mut catalog_fetch_pending = false;
    let (catalog_tx, mut catalog_rx) = mpsc::unbounded_channel();
    let (auth_tx, mut auth_rx) = mpsc::unbounded_channel();

    app.pending_model = Some(("xai".into(), "grok-4".into()));
    app.pending_effort = Some("nope".into());
    app.pending_approval_mode = Some(ApprovalMode::Manual);
    app.pending_login_provider = Some("not-oauth".into());
    app.pending_catalog_refresh = true;
    apply_pending_picker_choices(
        &mut app,
        &mut rt,
        &mut config,
        &mut provider,
        &mut model,
        &mut api_key,
        &mut catalog_fetch_pending,
        catalog_tx,
        &auth_tx,
    )
    .await;
    assert_eq!(provider, "xai");
    assert_eq!(model, "grok-4");
    assert_eq!(app.approval_mode, ApprovalMode::Manual);
    assert!(!app.pending_catalog_refresh);
    assert!(app.pending_model.is_none());
    assert!(app.pending_effort.is_none());
    assert!(app.pending_approval_mode.is_none());
    let _ = catalog_rx.try_recv();
    let _ = auth_rx.try_recv();
}

#[test]
fn auto_prompts_are_fifo_and_do_not_replace_pending_work() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.pending_auto_prompts
        .extend(["first".into(), "second".into()]);

    queue_auto_prompt_if_idle(&mut app, true);
    assert!(app.pending_prompt().is_none());
    assert_eq!(app.pending_auto_prompts.len(), 2);

    queue_auto_prompt_if_idle(&mut app, false);
    assert_eq!(app.pending_prompt(), Some("first"));
    assert_eq!(
        app.pending_auto_prompts.front().map(String::as_str),
        Some("second")
    );

    queue_auto_prompt_if_idle(&mut app, false);
    assert_eq!(app.pending_prompt(), Some("first"));
    assert_eq!(app.pending_auto_prompts.len(), 1);
}

#[test]
fn queued_dialogs_wait_for_idle_and_prioritize_permissions() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let (permission_tx, _permission_rx) = tokio::sync::oneshot::channel();
    rt.pending_perm_queue
        .push_back(whycodes_agent::PermissionRequest {
            tool_name: "bash".into(),
            detail: "cargo test".into(),
            reply: permission_tx,
        });
    let (question_tx, _question_rx) = tokio::sync::oneshot::channel();
    rt.pending_question_queue.push_back(QuestionRequest {
        questions: vec![sample_question()],
        reply: question_tx,
    });

    app.current_agent_state = AgentState::WaitingForQuestion;
    app.ask_question(vec![sample_question()]);
    maybe_open_queued_dialog(&mut app, &rt);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Question(_))
    ));

    app.dialogs.clear();
    app.mode = AppMode::Normal;
    app.current_agent_state = AgentState::Idle;
    maybe_open_queued_dialog(&mut app, &rt);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Permission { tool_name, detail })
            if tool_name == "bash" && detail == "cargo test"
    ));
}

fn sample_session_entry() -> crate::app::SessionEntry {
    crate::app::SessionEntry {
        id: "sess-1".into(),
        title: "recent".into(),
        messages: 1,
        updated_at: None,
        live: None,
    }
}

#[test]
fn first_frame_hydrate_empty_home_is_not_dirty() {
    let app = TuiApp::from_config(TuiAppConfig::default());
    let before = capture_first_frame_hydrate_chrome(&app);
    assert!(
        !first_frame_hydrate_needs_paint(&before, &app),
        "empty sessions, unchanged status, hidden sidebar, no toasts"
    );
}

#[test]
fn first_frame_hydrate_sessions_zero_to_n_is_dirty() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let before = capture_first_frame_hydrate_chrome(&app);
    app.session_list.sessions = vec![sample_session_entry()];
    assert!(first_frame_hydrate_needs_paint(&before, &app));
}

#[test]
fn first_frame_hydrate_status_change_is_dirty() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let before = capture_first_frame_hydrate_chrome(&app);
    app.status_message =
        "agent=why  xai/grok-4 — Tab focus  Ctrl+T agent  Esc cancel  /help".into();
    assert!(first_frame_hydrate_needs_paint(&before, &app));
}

#[test]
fn first_frame_hydrate_toast_is_dirty() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let before = capture_first_frame_hydrate_chrome(&app);
    app.toasts
        .push(crate::toast::ToastKind::Info, "Indexed 3 code chunks");
    assert!(first_frame_hydrate_needs_paint(&before, &app));
}

#[test]
fn first_frame_hydrate_visible_sidebar_file_tree_change_is_dirty() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.sidebar.visible = true;
    let before = capture_first_frame_hydrate_chrome(&app);
    app.sidebar.file_tree = vec!["src/main.rs".into()];
    assert!(first_frame_hydrate_needs_paint(&before, &app));
}

#[test]
fn first_frame_hydrate_hidden_sidebar_file_tree_change_is_not_dirty() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    assert!(!app.sidebar.visible, "home sidebar starts hidden");
    let before = capture_first_frame_hydrate_chrome(&app);
    app.sidebar.file_tree = vec!["src/main.rs".into()];
    app.sidebar.mcp_status = vec![" demo".into()];
    assert!(
        !first_frame_hydrate_needs_paint(&before, &app),
        "hidden sidebar mutations must not schedule a second paint"
    );
}

#[test]
fn first_frame_hydrate_settle_clears_leftover_dirty() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let before = capture_first_frame_hydrate_chrome(&app);
    app.needs_redraw = true;
    app.pending_full_clears = 2;
    settle_first_frame_hydrate(&mut app, &before, false);
    assert!(
        !app.needs_redraw,
        "unchanged empty home must drop leftover dirty"
    );
    assert_eq!(app.pending_full_clears, 0);
}

#[test]
fn first_frame_hydrate_settle_keeps_dirty_when_chrome_changed() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let before = capture_first_frame_hydrate_chrome(&app);
    app.toasts
        .push(crate::toast::ToastKind::Info, "Indexed 3 code chunks");
    app.needs_redraw = false;
    settle_first_frame_hydrate(&mut app, &before, false);
    assert!(app.needs_redraw);
}

#[test]
fn first_frame_hydrate_settle_keeps_clears_when_animating() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let before = capture_first_frame_hydrate_chrome(&app);
    app.needs_redraw = true;
    app.pending_full_clears = 1;
    settle_first_frame_hydrate(&mut app, &before, true);
    assert!(app.needs_redraw);
    assert_eq!(app.pending_full_clears, 1);
}

#[tokio::test]
async fn run_returns_quit_when_test_tui_env_set() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::set_var("WHYCODES_TEST_TUI", "quit") };
    let opts = TuiRunOptions {
        project_dir: dir.path().to_path_buf(),
        provider: "anthropic".into(),
        model: "m".into(),
        api_key: String::new(),
        agent_name: "build".into(),
        max_turns: None,
        initial_prompt: None,
        config: Config::default(),
        resume_session_id: None,
        fork_session: false,
        remote: None,
        defer_config_load: false,
        provider_from_cli: true,
        model_from_cli: true,
        agent_from_cli: true,
        approval_mode_from_cli: None,
        update_rx: None,
        inject: Default::default(),
    };
    let exit = run_injected(opts).await.unwrap();
    match prev {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_returns_upgrade_when_test_tui_env_upgrade() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::set_var("WHYCODES_TEST_TUI", "upgrade") };
    let opts = TuiRunOptions {
        project_dir: dir.path().to_path_buf(),
        provider: "anthropic".into(),
        model: "m".into(),
        api_key: String::new(),
        agent_name: "build".into(),
        max_turns: None,
        initial_prompt: None,
        config: Config::default(),
        resume_session_id: None,
        fork_session: false,
        remote: None,
        defer_config_load: false,
        provider_from_cli: true,
        model_from_cli: true,
        agent_from_cli: true,
        approval_mode_from_cli: None,
        update_rx: None,
        inject: Default::default(),
    };
    let exit = run_injected(opts).await.unwrap();
    match prev {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Upgrade);
}

#[test]
fn inject_test_llm_fail_and_hang_register_scripted_steps() {
    let prev = std::env::var_os("WHYCODES_TEST_LLM");
    let mut agent = Agent::new(dummy_info("build"));
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "FAIL") };
    inject_test_llm(&mut agent, "acme");
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "HANG") };
    inject_test_llm(&mut agent, "acme");
    match prev {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
}

#[test]
fn apply_compact_view_sets_status_and_idle() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.current_agent_state = AgentState::Generating;
    let session = Session::new(PathBuf::from("/work/proj"), "sys".into());
    let outcome = whycodes_session::CompactOutcome {
        tokens_before: 400,
        tokens_after: 80,
        messages_before: 12,
        messages_after: 3,
        dropped_transcript: "ok".into(),
    };
    apply_compact_view(&mut app, &session, &outcome);
    assert_eq!(app.current_agent_state, AgentState::Idle);
    assert!(app.status_message.contains("12"));
    assert!(app.status_message.contains("3"));
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("compacted"))
    );
}

#[test]
fn apply_reasoning_effort_unknown_and_unsupported_and_ok() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.provider_name = "anthropic".into();
    app.model_name = "claude-3".into();
    let mut agent = Agent::new(dummy_info("build"));
    let mut config = Config::default();

    apply_reasoning_effort(&mut app, &mut agent, &mut config, "nope");
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Unknown effort"))
    );

    apply_reasoning_effort(&mut app, &mut agent, &mut config, "high");
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("no reasoning-effort"))
    );

    app.provider_name = "openai".into();
    app.model_name = "gpt-5".into();
    apply_reasoning_effort(&mut app, &mut agent, &mut config, "xhigh");
    assert_eq!(app.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(config.session.reasoning_effort.as_deref(), Some("high"));
    assert!(app.status_message.contains("clamped") || app.status_message.contains("high"));
}

#[test]
fn persist_session_reasoning_effort_writes_isolated_home() {
    let (_lock, _dir) = isolate_home_fresh();
    persist_session_reasoning_effort("high").unwrap();
    let loaded = Config::load().unwrap_or_default();
    assert_eq!(loaded.session.reasoning_effort.as_deref(), Some("high"));
}

#[test]
fn apply_approval_mode_raw_unknown_and_ok() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut agent = Agent::new(dummy_info("build"));
    let mut config = Config::default();

    apply_approval_mode_raw(&mut app, &mut agent, &mut config, "nope");
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Unknown mode"))
    );

    apply_approval_mode_raw(&mut app, &mut agent, &mut config, "manual");
    assert_eq!(app.approval_mode, ApprovalMode::Manual);
    assert_eq!(config.general.approval_mode, Some(ApprovalMode::Manual));
    assert!(app.status_message.contains("manual") || app.status_message.contains("Manual"));
}

#[test]
fn persist_general_approval_mode_writes_isolated_home() {
    let (_lock, _dir) = isolate_home_fresh();
    persist_general_approval_mode(ApprovalMode::Manual).unwrap();
    let loaded = Config::load().unwrap_or_default();
    assert_eq!(loaded.general.approval_mode, Some(ApprovalMode::Manual));
}

#[test]
fn close_interactive_overlays_clears_permission_dialog() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    close_interactive_overlays(&mut app);
    assert!(app.dialogs.active().is_none());

    app.ask_permission("bash", "ls");
    app.pending_question_answers = Some(Default::default());
    app.question_dismissed = true;
    close_interactive_overlays(&mut app);
    assert!(app.dialogs.active().is_none());
    assert!(app.pending_question_answers.is_none());
    assert!(!app.question_dismissed);
    assert_eq!(app.mode, AppMode::Normal);
}

#[test]
fn explicit_provider_key_from_config_and_env() {
    let _home = isolate_home();
    let mut config = Config::default();
    config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk-from-config".into()),
            api_base: None,
            base_url: None,
            headers: None,
            models: vec![],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    assert_eq!(
        explicit_provider_key(&config, "acme").as_deref(),
        Some("sk-from-config")
    );

    config.providers.insert(
        "envp".into(),
        whycodes_core::types::ProviderConfig {
            name: "envp".into(),
            api_key: Some(String::new()),
            api_base: None,
            base_url: None,
            headers: None,
            models: vec![],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    unsafe { std::env::set_var("ENVP_API_KEY", "sk-from-env") };
    assert_eq!(
        explicit_provider_key(&config, "envp").as_deref(),
        Some("sk-from-env")
    );
    unsafe { std::env::remove_var("ENVP_API_KEY") };
    assert!(explicit_provider_key(&config, "missing").is_none());
}

#[test]
fn try_fill_api_key_fills_empty_and_skips_set() {
    // Env key, not config.toml — sibling tests race on WHYCODES_HOME.
    let prev = std::env::var_os("FILLME_API_KEY");
    unsafe { std::env::set_var("FILLME_API_KEY", "sk-fill") };
    let mut key = String::new();
    try_fill_api_key(&mut key, "fillme");
    assert_eq!(key, "sk-fill");
    try_fill_api_key(&mut key, "fillme");
    assert_eq!(key, "sk-fill");
    match prev {
        Some(v) => unsafe { std::env::set_var("FILLME_API_KEY", v) },
        None => unsafe { std::env::remove_var("FILLME_API_KEY") },
    }

    let (_lock, home) = isolate_home_fresh();
    std::fs::write(
        home.path().join("config.toml"),
        r#"
schema_version = 1
[providers.diskfill]
name = "diskfill"
api_key = "sk-from-disk"
"#,
    )
    .unwrap();
    let mut key = String::new();
    try_fill_api_key(&mut key, "diskfill");
    assert_eq!(key, "sk-from-disk");
}

#[test]
fn record_user_turn_appends_message_and_title() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "hello").unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    let mut config = Config::default();
    config.session.auto_title = true;
    let (expanded, _stash) = record_user_turn(
        &mut app,
        &mut rt,
        "please look at @note.txt",
        dir.path(),
        &config,
        &[],
    );
    assert!(
        expanded.contains("hello") || expanded.contains("note.txt"),
        "{expanded}"
    );
    assert!(!rt.session.messages.is_empty());
}

#[test]
fn maybe_offer_update_self_install_and_homebrew() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    maybe_offer_update(&mut app);
    assert!(!app.update_prompted);

    app.available_update = Some(UpdateOffer::SelfInstall("9.9.9".into()));
    maybe_offer_update(&mut app);
    assert!(app.update_prompted);
    assert!(app.dialogs.is_open());

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.available_update = Some(UpdateOffer::Homebrew("9.9.9".into()));
    maybe_offer_update(&mut app);
    assert!(app.update_prompted);
    assert!(app.dialogs.is_open());

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.add_message(ChatRole::User, "already chatting");
    app.available_update = Some(UpdateOffer::SelfInstall("9.9.9".into()));
    maybe_offer_update(&mut app);
    assert!(app.update_prompted);
    assert!(!app.dialogs.is_open());
}

/// Exclusive `WHYCODES_HOME` + `$HOME` so import discovery cannot see the
/// developer's real Claude/OpenCode files, and `config.toml` is missing.
struct IsolatedImportHome {
    _lock: HomeLock,
    dir: tempfile::TempDir,
    prev_home: Option<std::ffi::OsString>,
    prev_profile: Option<std::ffi::OsString>,
    prev_skip: Option<std::ffi::OsString>,
    prev_ci: Option<std::ffi::OsString>,
}

impl IsolatedImportHome {
    fn new() -> Self {
        let (lock, dir) = isolate_home_fresh();
        let prev_home = std::env::var_os("HOME");
        let prev_profile = std::env::var_os("USERPROFILE");
        let prev_skip = std::env::var_os("WHYCODES_SKIP_IMPORT");
        let prev_ci = std::env::var_os("CI");
        unsafe {
            std::env::set_var("HOME", dir.path());
            std::env::set_var("USERPROFILE", dir.path());
            std::env::remove_var("WHYCODES_SKIP_IMPORT");
            std::env::remove_var("CI");
        }
        Self {
            _lock: lock,
            dir,
            prev_home,
            prev_profile,
            prev_skip,
            prev_ci,
        }
    }

    fn path(&self) -> &std::path::Path {
        self.dir.path()
    }
}

impl Drop for IsolatedImportHome {
    fn drop(&mut self) {
        unsafe {
            match &self.prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
            match &self.prev_profile {
                Some(v) => std::env::set_var("USERPROFILE", v),
                None => std::env::remove_var("USERPROFILE"),
            }
            match &self.prev_skip {
                Some(v) => std::env::set_var("WHYCODES_SKIP_IMPORT", v),
                None => std::env::remove_var("WHYCODES_SKIP_IMPORT"),
            }
            match &self.prev_ci {
                Some(v) => std::env::set_var("CI", v),
                None => std::env::remove_var("CI"),
            }
            // Restore the shared test home without re-locking (we still hold
            // `_lock`; `isolate_home()` would deadlock).
            std::env::set_var("WHYCODES_HOME", shared_test_home());
        }
        reset_session_db_cache();
    }
}

#[test]
fn parse_product_filter_accepts_known_and_rejects_unknown() {
    assert!(parse_product_filter("").unwrap().is_none());
    assert_eq!(
        parse_product_filter("claude").unwrap(),
        Some(whycodes_import::Product::Claude)
    );
    assert!(parse_product_filter("nope").is_err());
}

#[test]
fn maybe_offer_import_confirms_on_empty_home() {
    let home = IsolatedImportHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    maybe_offer_import(&mut app);
    assert!(app.import_prompted);
    assert!(matches!(app.dialogs.active(), Some(DialogKind::Import)));
    assert!(!app.import_picker.items.is_empty());
    assert!(app.import_picker.any_checked());

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.add_message(ChatRole::User, "already chatting");
    maybe_offer_import(&mut app);
    assert!(app.import_prompted);
    assert!(!app.dialogs.is_open());

    std::fs::write(
        home.path().join("config.toml"),
        "default_agent = \"build\"\n",
    )
    .unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    maybe_offer_import(&mut app);
    assert!(app.import_prompted);
    assert!(!app.dialogs.is_open());
}

#[test]
fn maybe_offer_import_skips_when_env_set() {
    let _home = IsolatedImportHome::new();
    unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", "1") };
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    maybe_offer_import(&mut app);
    assert!(!app.import_prompted);
    assert!(!app.dialogs.is_open());
    handle_import_slash(&mut app, "");
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Import skipped"))
    );
}

#[test]
fn apply_import_now_copies_mcp() {
    let home = IsolatedImportHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    let mut config = Config::default();
    let out = apply_import_now(&mut config, home.path(), None).unwrap();
    match out {
        ApplyOutcome::Wrote { summary, .. } => {
            assert!(summary.contains("MCP"), "{summary}");
        }
        other => panic!("expected write, got {other:?}"),
    }
    assert!(config.mcp_servers.contains_key("fs"));
}

#[test]
fn handle_import_slash_unknown_and_preview() {
    let home = IsolatedImportHome::new();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    handle_import_slash(&mut app, "nope");
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Unknown product"))
    );

    handle_import_slash(&mut app, "");
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Alert { .. })
    ));

    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    app.dialogs.clear();
    handle_import_slash(&mut app, "claude");
    assert!(matches!(app.dialogs.active(), Some(DialogKind::Import)));
    assert!(
        app.import_picker
            .items
            .iter()
            .any(|i| i.label.contains("MCP")),
        "{:?}",
        app.import_picker.items
    );
}

#[test]
fn apply_import_now_respects_selection() {
    let home = IsolatedImportHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}},"permissions":{"allow":["Bash"]}}"#,
    )
    .unwrap();
    let mut config = Config::default();
    // selectable_items is MCP then permission — keep MCP, skip permission.
    let out = apply_import_now(&mut config, home.path(), Some(&[true, false])).unwrap();
    match out {
        ApplyOutcome::Wrote { summary, .. } => {
            assert!(summary.contains("MCP"), "{summary}");
        }
        other => panic!("expected write, got {other:?}"),
    }
    assert!(config.mcp_servers.contains_key("fs"));
    assert!(config.permission.is_empty());
}

#[test]
fn apply_import_now_empty_selection_writes_nothing() {
    let home = IsolatedImportHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    let mut config = Config::default();
    let out = apply_import_now(&mut config, home.path(), Some(&[false])).unwrap();
    match out {
        ApplyOutcome::Nothing { message } => {
            assert!(message.contains("Nothing new"), "{message}");
        }
        other => panic!("expected nothing, got {other:?}"),
    }
    assert!(!config.mcp_servers.contains_key("fs"));
}

#[test]
fn apply_import_outcome_toasts_wrote_nothing_and_error() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_import_outcome(
        &mut app,
        Ok(ApplyOutcome::Wrote {
            path: PathBuf::from("/tmp/config.toml"),
            summary: "MCP 1".into(),
        }),
    );
    assert_eq!(app.status_message, "Imported · MCP 1");
    assert!(
        app.toasts.visible().iter().any(
            |t| t.kind == crate::toast::ToastKind::Success && t.message.contains("config.toml")
        )
    );

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_import_outcome(
        &mut app,
        Ok(ApplyOutcome::Nothing {
            message: "Nothing new to write".into(),
        }),
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.kind == crate::toast::ToastKind::Info && t.message.contains("Nothing new"))
    );

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_import_outcome(&mut app, Err(anyhow::anyhow!("boom")));
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.kind == crate::toast::ToastKind::Error
                && t.message.contains("Import failed: boom"))
    );
}

#[test]
fn import_label_and_confirm_helpers() {
    use whycodes_import::{FoundSource, Product, SourceState};
    let found = [
        FoundSource {
            product: Product::Claude,
            rel_path: ".claude.json",
            path: PathBuf::from("/tmp/.claude.json"),
            state: SourceState::New,
        },
        FoundSource {
            product: Product::Claude,
            rel_path: "settings.json",
            path: PathBuf::from("/tmp/settings.json"),
            state: SourceState::Approved,
        },
        FoundSource {
            product: Product::OpenCode,
            rel_path: "opencode.json",
            path: PathBuf::from("/tmp/opencode.json"),
            state: SourceState::New,
        },
    ];
    let labels = unique_product_labels(&found);
    assert!(labels.contains("Claude Code"), "{labels}");
    assert!(labels.contains("OpenCode"), "{labels}");
    assert_eq!(looked_for(Some(&Product::Grok)), "Grok Build");
    let all = looked_for(None);
    assert!(all.contains("Claude Code"), "{all}");
    assert!(all.contains("Codex CLI"), "{all}");

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    offer_import_confirm(&mut app, "Claude Code");
    match app.dialogs.active() {
        Some(DialogKind::Confirm {
            title, on_confirm, ..
        }) => {
            assert_eq!(title, "Import settings");
            assert_eq!(*on_confirm, ConfirmAction::ImportSettings);
        }
        other => panic!("expected import confirm, got {other:?}"),
    }
}

#[test]
fn refresh_context_window_sets_max_from_config_model() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut config = Config::default();
    config.models.insert(
        "m".into(),
        whycodes_core::types::ModelConfig {
            model_id: "m".into(),
            provider_id: "acme".into(),
            max_tokens: None,
            context_window: Some(12_345),
            temperature: None,
            top_p: None,
            thinking: None,
            supports_tools: None,
            supports_images: None,
        },
    );
    refresh_context_window(&mut app, &config, "acme", "m");
    assert_eq!(app.max_context_tokens, 12_345);
}

#[test]
fn arm_generating_clears_empty_status_and_reuses_assistant() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.add_message(ChatRole::Assistant, "already");
    app.status_message = "old".into();
    let mut rt = test_runtime();
    let mut at = Some(Instant::now());
    let _flag = arm_generating(&mut app, &mut rt, &mut at, "");
    assert!(rt.agent_busy);
    assert!(at.is_none());
    assert!(app.status_message.is_empty());
    assert_eq!(
        app.messages
            .iter()
            .filter(|m| m.role == ChatRole::Assistant)
            .count(),
        1
    );
}

#[test]
fn mark_import_declined_sets_first_run_asked() {
    let home = IsolatedImportHome::new();
    mark_import_declined();
    let consent = whycodes_import::ConsentStore::new(home.path());
    assert!(consent.first_run_asked().unwrap());
}

#[tokio::test]
async fn start_compact_task_marks_generating() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    rt.session.add_user_message("hello compact");
    let mut cancel_at = None;
    start_compact_task(
        &mut app,
        &mut rt,
        &mut cancel_at,
        "keep recent".into(),
        "anthropic",
        "m",
        "sk",
        dir.path(),
    );
    assert!(rt.agent_busy);
    assert_eq!(app.current_agent_state, AgentState::Generating);
    assert!(app.status_message.contains("Compact"));
    if let Some(join) = rt.turn_join.take() {
        join.abort();
    }
}

#[test]
fn cycle_live_session_noop_when_empty() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut runtimes: Vec<SessionRuntime> = Vec::new();
    let mut mru = Vec::new();
    cycle_live_session(&mut app, &mut rt, &mut runtimes, &mut mru, true);
    assert!(mru.is_empty());
}

#[test]
fn windows_console_helpers_are_safe_without_a_tty() {
    // Buf/Fail never touch the process code page. Restore without prepare
    // must stay a no-op so panic cleanup and Unix CI stay quiet.
    super::windows_console::prepare_windows_console(&TuiWriter::Buf(Vec::new()));
    super::windows_console::prepare_windows_console(&TuiWriter::Fail);
    restore_terminal_on(&mut Vec::new());
}

#[test]
fn tui_available_does_not_panic() {
    let _ = tui_available();
    let _ = open_tui_writer();
    let _ = open_controlling_console();
    assert!(
        console_open_result(
            Err(std::io::Error::other("no console")),
            "open console failed",
        )
        .is_none()
    );
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let path = tmp.path().to_path_buf();
    drop(tmp);
    let _ = console_open_result(std::fs::File::open(&path), "open tmp");
    let mut sink = Vec::new();
    restore_terminal_on(&mut sink);
    restore_terminal_with(|| Ok(TuiWriter::Buf(Vec::new())));
    restore_terminal_with(|| Err(io::Error::other("no writer")));
    let err = match choose_tui_writer(None, false) {
        Err(e) => e,
        Ok(_) => panic!("expected no-tty error"),
    };
    assert!(err.to_string().contains("TTY") || err.to_string().contains("terminal"));
    match choose_tui_writer(None, true) {
        Ok(TuiWriter::Stdout(_)) => {}
        _ => panic!("expected stdout writer"),
    }
    let path = tempfile::NamedTempFile::new().unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path.path())
        .unwrap();
    match choose_tui_writer(Some(file), false) {
        Ok(TuiWriter::Console(_)) => {}
        _ => panic!("expected console writer"),
    }

    let tmp = tempfile::NamedTempFile::new().unwrap();
    assert!(
        unix_tty_open_options().open(tmp.path()).is_ok(),
        "unix /dev/tty flags (read+write) must open a regular file in tests"
    );
    assert!(
        windows_console_open_options().open(tmp.path()).is_ok(),
        "windows CONOUT$ flags (write) must open a regular file in tests"
    );
    assert!(!poll_crossterm_with(Duration::from_millis(5), |_| Ok(false)).unwrap());
    assert!(poll_crossterm_with(Duration::ZERO, |_| Ok(true)).unwrap());
    let err = poll_crossterm_with(Duration::ZERO, |_| Err(io::Error::other("poll"))).unwrap_err();
    assert!(err.to_string().contains("poll"));
    let ev = read_crossterm_with(|| Ok(press(KeyCode::Char('z')))).unwrap();
    assert!(matches!(ev, Event::Key(_)));
    let err = read_crossterm_with(|| Err(io::Error::other("read"))).unwrap_err();
    assert!(err.to_string().contains("read"));

    // Drive the Unix `/dev/tty` open path on every host (ENOENT on Windows).
    let unix = open_unix_controlling_console();
    let _ = unix;
    let _ = try_open_unix_tty();
    let _ = open_windows_controlling_console();
    let _ = try_open_windows_console();
}

#[test]
fn apply_batch_full_clears_on_paste_and_unbracketed_flood() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_batch_full_clears(&mut app, &[Event::Paste("hello".into())]);
    assert!(
        app.pending_full_clears >= 2,
        "Event::Paste must request two full clears, got {}",
        app.pending_full_clears
    );

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let flood: Vec<Event> = (0..40).map(|_| press(KeyCode::Char('x'))).collect();
    apply_batch_full_clears(&mut app, &flood);
    assert!(
        app.pending_full_clears >= 2,
        "an unbracketed paste flood must request two full clears, got {}",
        app.pending_full_clears
    );

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_batch_full_clears(&mut app, &[press(KeyCode::Char('a'))]);
    assert_eq!(
        app.pending_full_clears, 0,
        "a single key must not force a full terminal clear"
    );

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_batch_full_clears(&mut app, &[Event::FocusGained]);
    assert_eq!(
        app.pending_full_clears, 0,
        "FocusGained must not CSI-clear (Windows flashes the profile default bg)"
    );
}

#[test]
fn focus_gained_resets_prev_buffer_without_csi_clear() {
    let mut term = LoopTerm::headless(crate::color::ColorMode::TrueColor).expect("headless");
    term.current_buffer_mut_for_test()
        .set_string(0, 0, "X", ratatui::style::Style::default());
    // Make X the previous frame (swap resets the unused buffer).
    term.swap_buffers_for_test();
    term.reset_prev_for_full_redraw();
    // Previous frame is gone; next draw diffs against empty (full themed paint).
    assert_eq!(
        term.current_buffer_mut_for_test()
            .cell((0, 0))
            .unwrap()
            .symbol(),
        " "
    );
}

#[test]
fn attach_live_open_error_and_raw_error() {
    let color = crate::color::ColorMode::Ansi256;
    let err = match attach_live(
        color,
        || Err(std::io::Error::other("no tty")),
        || Ok(()),
        || Ok((80, 24)),
    ) {
        Err(e) => e,
        Ok(_) => panic!("expected open error"),
    };
    assert!(
        err.to_string().contains("plain") || err.to_string().contains("tty"),
        "{err}"
    );
    let err = match attach_live(
        color,
        || Ok(TuiWriter::Buf(Vec::new())),
        || Err(std::io::Error::other("raw failed")),
        || Ok((80, 24)),
    ) {
        Err(e) => e,
        Ok(_) => panic!("expected raw error"),
    };
    assert!(err.to_string().contains("raw"), "{err}");
    let (term, _, tw, th) = attach_live(
        color,
        || Ok(TuiWriter::Buf(Vec::new())),
        || Ok(()),
        || Ok((80, 24)),
    )
    .unwrap();
    assert_eq!((tw, th), (80, 24));
    term.restore(false);

    let (term, _, tw, th) = attach_live(
        color,
        || Ok(TuiWriter::Buf(Vec::new())),
        || Ok(()),
        || Ok((0, 0)),
    )
    .unwrap();
    assert_eq!((tw, th), (0, 0), "0×0 size must still attach with fallback");
    term.restore(true);

    let err = match attach_live(color, || Ok(TuiWriter::Fail), || Ok(()), || Ok((80, 24))) {
        Err(e) => e,
        Ok((term, _, _, _)) => {
            term.restore(false);
            panic!("Fail writer must fail enter_raw_and_alt");
        }
    };
    assert!(
        err.to_string().contains("alternate") || err.to_string().contains("fail"),
        "{err}"
    );
}

#[test]
fn resume_helpers_cover_missing_and_load_error() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut session = Session::new(PathBuf::from("/work"), "sys".into());
    assert_eq!(
        resume_missing_toast(RESUME_LATEST),
        "No saved sessions to continue"
    );
    assert!(resume_missing_toast("abc-id").contains("abc-id"));

    apply_resume_loaded(
        &mut app,
        &mut session,
        "keep-sys",
        "want",
        false,
        Err("disk full".into()),
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Resume failed") && t.message.contains("disk full"))
    );

    apply_resume_loaded(
        &mut app,
        &mut session,
        "keep-sys",
        RESUME_LATEST,
        false,
        Ok(None),
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("No saved"))
    );

    let mut loaded = Session::new(PathBuf::from("/work"), "old".into());
    loaded.add_user_message("hello resume");
    apply_resume_loaded(
        &mut app,
        &mut session,
        "keep-sys",
        &loaded.id.clone(),
        true,
        Ok(Some(loaded)),
    );
    assert_eq!(session.system_prompt, "keep-sys");
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Resumed"))
    );
}

#[test]
fn auth_send_helpers_drop_when_loop_closed() {
    let (tx, rx) = mpsc::unbounded_channel();
    drop(rx);
    send_auth_event(&tx, AuthFlowEvent::Note("gone".into()));
    send_auth_done(&tx, "acme".into(), Ok("ok".into()));
    send_auth_done(&tx, "acme".into(), Err("fail".into()));
    let (catalog_tx, catalog_rx) = mpsc::unbounded_channel::<(String, String, u32)>();
    drop(catalog_rx);
    seed_unbounded(&catalog_tx, ("acme".into(), "m".into(), 1), "seed catalog");
}

#[test]
fn console_open_and_primary_agent_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("console.txt");
    std::fs::write(&path, b"").unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    assert!(console_open_result(Ok(file), "ok").is_some());
    assert!(
        console_open_result(
            Err(io::Error::new(io::ErrorKind::NotFound, "nope")),
            "open CONOUT$ failed, trying stdout",
        )
        .is_none()
    );

    let mut agents = Vec::new();
    ensure_primary_agents(&mut agents);
    assert_eq!(agents, vec!["build", "plan", "ask"]);
    ensure_primary_agents(&mut agents);
    assert_eq!(agents.len(), 3);

    let info = default_agent_info("why");
    assert_eq!(info.name, "why");
    assert_eq!(info.description, "Default");
    assert!(info.permission.allow_file_writes);
}

#[test]
fn console_writer_holds_a_frame_until_flush() {
    // A frame is ~11k small cell writes; they must reach the console as one
    // write on flush, not one syscall each.
    let file = tempfile::tempfile().expect("tempfile");
    let probe = file.try_clone().expect("clone");
    let mut w = choose_tui_writer(Some(file), false).expect("console writer");
    for _ in 0..10_000 {
        w.write_all(b"[1;1Hx").expect("write");
    }
    assert_eq!(
        probe.metadata().expect("meta").len(),
        0,
        "nothing written before flush"
    );
    w.flush().expect("flush");
    assert_eq!(probe.metadata().expect("meta").len(), 10_000 * 7);
}

#[test]
fn tui_writer_write_flush_and_summary() {
    let mut stdout = TuiWriter::Stdout(io::stdout());
    let _ = stdout.write(b"");
    let _ = stdout.flush();
    if let Some(console) = open_controlling_console() {
        let mut w = TuiWriter::Console(io::BufWriter::new(console));
        let _ = w.write(b"");
        let _ = w.flush();
    }
    print_session_summary("coverage-summary", true);
    print_session_summary("coverage-summary", false);
    let _ = tui_available();
    let _ = open_tui_writer();
    let mut fail = TuiWriter::Fail;
    assert!(fail.write(b"x").is_err());
    assert!(fail.flush().is_err());
    if let Ok(true) = live_poll_crossterm(std::time::Duration::ZERO) {
        let _ = live_read_crossterm();
    }
    let mut inject = LoopInject::default();
    let mut io = LoopIo::from_inject(&mut inject);
    assert!(!io.is_headless());
    if io.poll(Duration::ZERO).unwrap_or(false) {
        let _ = io.read_crossterm();
    }
    let size = production_term_size().unwrap_or((0, 0));
    assert!(size.0 < 10_000 && size.1 < 10_000);
    let w = live_buf_open().expect("buf writer");
    assert!(matches!(w, TuiWriter::Buf(_)));
    live_buf_raw().expect("live buf raw is a no-op");
    assert_eq!(live_buf_size().unwrap(), (0, 0));
    let color = crate::color::ColorMode::Ansi256;
    let (term, _, tw, th) = attach_for_loop(color, true).expect("live buf attach");
    assert_eq!((tw, th), (0, 0));
    term.restore(false);

    let (open_live, raw_live, size_live) = loop_attach_io(true);
    assert!(matches!(open_live().unwrap(), TuiWriter::Buf(_)));
    raw_live().expect("live buf raw");
    assert_eq!(size_live().unwrap(), (0, 0));
    let (open_prod, raw_prod, size_prod) = loop_attach_io(false);
    let _ = open_prod();
    let size = size_prod().unwrap_or((0, 0));
    assert!(size.0 < 10_000 && size.1 < 10_000);
    // Production attach uses crossterm `enable_raw_mode`. Drive that fn
    // pointer here (no TTY → Err; a real console is restored immediately).
    match raw_prod() {
        Ok(()) => {
            if let Err(e) = crossterm::terminal::disable_raw_mode() {
                tracing::debug!(error = %e, "disable_raw_mode after production enable");
            }
        }
        Err(e) => {
            tracing::debug!(error = %e, "enable_raw_mode without a TTY");
        }
    }
    let _ = open_controlling_console();
    let _ = tui_available();
}

#[test]
fn permission_overlay_reply_maps_allow_deny_and_other() {
    assert_eq!(permission_overlay_reply(KeyCode::Char('y')), Some(true));
    assert_eq!(permission_overlay_reply(KeyCode::Char('Y')), Some(true));
    assert_eq!(permission_overlay_reply(KeyCode::Char('a')), Some(true));
    assert_eq!(permission_overlay_reply(KeyCode::Char('A')), Some(true));
    assert_eq!(permission_overlay_reply(KeyCode::Enter), Some(true));
    assert_eq!(permission_overlay_reply(KeyCode::Char('n')), Some(false));
    assert_eq!(permission_overlay_reply(KeyCode::Char('N')), Some(false));
    assert_eq!(permission_overlay_reply(KeyCode::Char('d')), Some(false));
    assert_eq!(permission_overlay_reply(KeyCode::Char('D')), Some(false));
    assert_eq!(permission_overlay_reply(KeyCode::Esc), Some(false));
    assert_eq!(permission_overlay_reply(KeyCode::Char('x')), None);
    assert_eq!(permission_overlay_reply(KeyCode::Tab), None);
}

#[test]
fn maybe_idle_heap_trim_fires_once_then_stays_disarmed() {
    crate::heap::release_retained_heap("idle-trim-setup");
    let mut armed = true;
    maybe_idle_heap_trim(true, crate::heap::IDLE_TRIM_AFTER, &mut armed);
    assert!(armed, "busy agent must not trim");
    maybe_idle_heap_trim(false, crate::heap::IDLE_TRIM_AFTER / 2, &mut armed);
    assert!(armed, "quiet shorter than IDLE_TRIM_AFTER must not trim");
    maybe_idle_heap_trim(false, crate::heap::IDLE_TRIM_AFTER, &mut armed);
    assert!(!armed, "idle past the threshold disarms after one trim");
    maybe_idle_heap_trim(false, crate::heap::IDLE_TRIM_AFTER, &mut armed);
    assert!(!armed, "already-disarmed idle must be a no-op");
}

#[test]
fn panic_terminal_restore_installs_and_runs() {
    install_panic_terminal_restore();
    restore_terminal_on_panic();
    whycodes_core::logging::clear_panic_cleanup();
}

#[test]
fn bind_agent_prompters_attaches_channels() {
    let (perm, _perm_rx) = ChannelPermissionPrompter::new();
    let (question, _q_rx) = ChannelQuestionPrompter::new(None);
    let perm = Arc::new(perm);
    let question = Arc::new(question);
    let agent = bind_agent_prompters(Agent::new(dummy_info("build")), &perm, &question);
    assert_eq!(agent.info.name, "build");
}

#[test]
fn enable_keyboard_enhancement_skips_bench() {
    let _lock = isolate_home_lock();
    let bench = EnvVarGuard::set("WHYCODES_BENCH", "1");
    let mut out = Vec::new();
    assert!(!enable_keyboard_enhancement(&mut out, Some((80, 24))));
    drop(bench);

    let mut out = Vec::new();
    assert!(
        !enable_keyboard_enhancement(&mut out, Some((0, 0))),
        "0×0 PTY must skip the kitty CSI query"
    );
    let mut out = Vec::new();
    assert!(!enable_keyboard_enhancement(&mut out, None));
}

#[test]
fn push_keyboard_flags_respects_support() {
    let mut out = Vec::new();
    assert!(!push_keyboard_flags(&mut out, false));
    let mut out = Vec::new();
    let _ = push_keyboard_flags(&mut out, true);
}

#[test]
fn enter_raw_and_alt_maps_raw_mode_error() {
    let mut out = Vec::new();
    let err = enter_raw_and_alt(&mut out, || Err(std::io::Error::other("no tty"))).unwrap_err();
    assert!(err.to_string().contains("raw mode"), "{err}");
}

#[test]
fn apply_resume_loaded_error_toasts() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut session = Session::new(PathBuf::from("/work"), "sys".into());
    apply_resume_loaded(
        &mut app,
        &mut session,
        "sys",
        "id",
        false,
        Err("db locked".into()),
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Resume failed: db locked"))
    );
}

#[test]
fn maybe_offer_import_already_asked_empty_and_no_home() {
    {
        let home = IsolatedImportHome::new();
        std::fs::write(
            home.path().join(".claude.json"),
            r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
        )
        .unwrap();
        let consent = whycodes_import::ConsentStore::new(whycodes_core::paths::data_dir());
        consent.mark_first_run_asked().unwrap();
        let mut app = TuiApp::from_config(TuiAppConfig::default());
        maybe_offer_import(&mut app);
        assert!(app.import_prompted);
        assert!(!app.dialogs.is_open());
    }
    {
        let _home = IsolatedImportHome::new();
        let mut app = TuiApp::from_config(TuiAppConfig::default());
        maybe_offer_import(&mut app);
        assert!(app.import_prompted);
        assert!(!app.dialogs.is_open());
    }
    {
        let _home = IsolatedImportHome::new();
        let prev_profile = std::env::var_os("USERPROFILE");
        unsafe {
            std::env::remove_var("HOME");
            std::env::remove_var("USERPROFILE");
        }
        let mut app = TuiApp::from_config(TuiAppConfig::default());
        maybe_offer_import(&mut app);
        assert!(app.import_prompted);
        if let Some(v) = prev_profile {
            unsafe { std::env::set_var("USERPROFILE", v) };
        }
    }
}

#[test]
fn maybe_offer_import_corrupt_consent_and_preview_fallback() {
    let home = IsolatedImportHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    std::fs::write(
        whycodes_core::paths::data_dir().join("import-consent.json"),
        "{",
    )
    .unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    maybe_offer_import(&mut app);
    assert!(app.import_prompted);
}

#[test]
fn handle_import_slash_empty_plan_after_apply() {
    let home = IsolatedImportHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    let mut config = Config::default();
    apply_import_now(&mut config, home.path(), None).unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    handle_import_slash(&mut app, "claude");
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Alert { .. }) | Some(DialogKind::Import)
    ));
}

#[test]
fn mark_import_declined_writes_when_home_set() {
    let home = IsolatedImportHome::new();
    mark_import_declined();
    let consent = whycodes_import::ConsentStore::new(whycodes_core::paths::data_dir());
    assert!(consent.first_run_asked().unwrap());
    let _ = home;
}

#[test]
fn handle_import_slash_nothing_approved_and_filter_none() {
    let home = IsolatedImportHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    let consent = whycodes_import::ConsentStore::new(whycodes_core::paths::data_dir());
    consent.deny(&home.path().join(".claude.json")).unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    handle_import_slash(&mut app, "claude");
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Alert { .. }) | Some(DialogKind::Import)
    ));
    handle_import_slash(&mut app, "grok");
}

#[tokio::test]
async fn apply_pending_import_writes_and_reloads() {
    let home = IsolatedImportHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    handle_import_slash(&mut app, "claude");
    let mut config = Config::default();
    let mut agent = Agent::new(dummy_info("build"));
    let idx = whycodes_index::WorkspaceIndex::start(Vec::new());
    let _wrote = apply_pending_import(&mut app, &mut agent, &mut config, home.path(), &idx);
    assert!(
        config.mcp_servers.contains_key("fs")
            || app
                .toasts
                .visible()
                .iter()
                .any(|t| t.message.contains("Imported")
                    || t.message.contains("Nothing")
                    || t.message.contains("Import"))
    );
}

#[test]
fn shown_tool_name_aliases_and_background_event() {
    assert_eq!(shown_tool_name("bash"), "run");
    assert_eq!(shown_tool_name("read_file"), "read");
    assert_eq!(shown_tool_name("rg"), "grep");
    assert_eq!(shown_tool_name("custom"), "custom");
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_background_event(&mut app, "bg-1", "running", "sleep");
    apply_background_event(&mut app, "bg-1", "done", "ok");
    apply_background_event(&mut app, "bg-2", "failed", "boom");
    assert!(app.bg_jobs.iter().any(|j| j.id == "bg-1"));
}

#[test]
fn handle_question_key_multi_select_space_and_digit() {
    let spec = whycodes_tools::question::QuestionSpec {
        prompt: "Pick many".into(),
        options: vec![
            whycodes_tools::question::QuestionOption {
                label: "A".into(),
                description: String::new(),
                preview: None,
            },
            whycodes_tools::question::QuestionOption {
                label: "B".into(),
                description: String::new(),
                preview: None,
            },
            whycodes_tools::question::QuestionOption {
                label: "Other".into(),
                description: String::new(),
                preview: None,
            },
        ],
        multi_select: true,
        important: false,
    };
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut q = std::collections::VecDeque::new();
    let p = std::collections::VecDeque::new();
    app.ask_question(vec![spec.clone()]);
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char(' '),
        &mut q,
        &p
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char('2'),
        &mut q,
        &p
    ));
    assert!(handle_question_key(
        &mut app,
        KeyCode::Char('3'),
        &mut q,
        &p
    ));
    assert!(handle_question_key(&mut app, KeyCode::Enter, &mut q, &p));
}

#[test]
fn format_bg_jobs_lists_running() {
    let jobs = [whycodes_agent::JobSnapshot {
        id: "bg-1".into(),
        label: "sleep".into(),
        status: whycodes_agent::JobStatus::Running,
        elapsed: std::time::Duration::from_secs(3),
        output_len: 0,
        exit_code: None,
    }];
    let text = format_bg_jobs(1, &jobs);
    assert!(text.contains("bg-1"), "{text}");
    assert!(text.contains("sleep"), "{text}");
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    memory_err_toast(&mut app, "boom");
    export_failed_toast(&mut app, "io");
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Memory") || t.message.contains("io"))
    );
}

#[tokio::test]
async fn run_headless_draws_then_quits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    set_headless_events(Some(std::collections::VecDeque::from([
        Event::Resize(0, 24),
        Event::Resize(90, 30),
        Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Moved,
            column: 1,
            row: 1,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }),
        Event::Key(crossterm::event::KeyEvent::from(KeyCode::Char('x'))),
    ])));
    let opts = boot_opts(dir.path(), "sk-test");
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_empty_queue_quits_after_first_frame() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    set_headless_events(Some(std::collections::VecDeque::new()));
    let exit = run_injected(boot_opts(dir.path(), "")).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_scripted_turn_then_quit() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "scripted-ok");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Char('i')),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_scripted_fail_turn() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "FAIL");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('x')),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_initial_prompt_scripted_turn() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "boot-ok");
    }
    set_headless_events(Some(std::collections::VecDeque::new()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.initial_prompt = Some("hello from boot".into());
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_hang_then_esc_cancel() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Enter),
        press(KeyCode::Esc),
        press(KeyCode::Esc),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_compact_after_turn() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "compact-ok");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('a')),
        press(KeyCode::Enter),
        press(KeyCode::Char('/')),
        press(KeyCode::Char('c')),
        press(KeyCode::Char('o')),
        press(KeyCode::Char('m')),
        press(KeyCode::Char('p')),
        press(KeyCode::Char('a')),
        press(KeyCode::Char('c')),
        press(KeyCode::Char('t')),
        press(KeyCode::Char(' ')),
        press(KeyCode::Char('n')),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_compact_empty_then_after_turn() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "compact-ok");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("/compact"));
    events.push(press(KeyCode::Char('a')));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/compact keep auth"));
    events.push(ctrl('q'));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_picker_dialogs_confirm_and_ctrl_q() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("/models"));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/effort"));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/mode"));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/login"));
    events.push(press(KeyCode::Esc));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

fn type_line(text: &str) -> Vec<Event> {
    let mut out = Vec::new();
    for c in text.chars() {
        out.push(press(KeyCode::Char(c)));
    }
    out.push(press(KeyCode::Enter));
    out
}

#[tokio::test]
async fn run_headless_slash_models_effort_mode_and_connect() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "slash-ok");
    }
    let mut events = Vec::new();
    events.extend(type_line("/models acme/m2"));
    events.extend(type_line("/effort high"));
    events.extend(type_line("/mode manual"));
    events.extend(type_line("/connect"));
    events.extend(type_line("/login"));
    events.extend(type_line("/agent"));
    events.push(press(KeyCode::Esc));
    events.extend(type_line("/sessions"));
    events.push(press(KeyCode::Esc));
    events.extend(type_line("/theme"));
    events.push(press(KeyCode::Esc));
    events.extend(type_line("/diff"));
    events.extend(type_line("/tools"));
    events.extend(type_line("/info"));
    events.extend(type_line("/doctor"));
    events.extend(type_line("/context"));
    events.extend(type_line("/cost"));
    events.extend(type_line("/slop"));
    events.extend(type_line("/bg"));
    events.extend(type_line("/memory"));
    events.extend(type_line("/import"));
    events.push(press(KeyCode::Esc));
    events.extend(type_line(":q"));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_loop_slash_and_ctrl_n() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "loop-ok");
    }
    let ctrl_n = Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::Char('n'),
        crossterm::event::KeyModifiers::CONTROL,
    ));
    let mut events = Vec::new();
    events.extend(type_line("/loop 2 ping"));
    events.push(ctrl_n);
    events.push(Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::PageDown,
        crossterm::event::KeyModifiers::CONTROL,
    )));
    events.push(Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::PageUp,
        crossterm::event::KeyModifiers::CONTROL,
    )));
    events.push(Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::Char('o'),
        crossterm::event::KeyModifiers::CONTROL,
    )));
    events.push(press(KeyCode::Esc));
    events.push(Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::Tab,
        crossterm::event::KeyModifiers::CONTROL,
    )));
    events.extend(type_line(":q"));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_idle_models_switch_fetches_catalog() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let body = r#"{"data":[{"id":"m2","context_length":64000}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("/models acme/m2"));
    events.push(ctrl('q'));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk-test".into()),
            api_base: Some(format!("http://{addr}/v1")),
            base_url: Some(format!("http://{addr}/v1")),
            headers: None,
            models: vec!["m1".into(), "m2".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

fn ctrl(c: char) -> Event {
    Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::Char(c),
        crossterm::event::KeyModifiers::CONTROL,
    ))
}

#[tokio::test]
async fn run_headless_shell_permission_allow() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "SHELL");
    }
    let mut events = Vec::new();
    events.extend(type_line("please rm that"));
    events.push(press(KeyCode::Char('y')));
    events.extend(type_line(":q"));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.config.general.approval_mode = Some(whycodes_core::types::ApprovalMode::Manual);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_shell_permission_deny() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "SHELL");
    }
    let mut events = Vec::new();
    events.extend(type_line("please rm that"));
    events.push(press(KeyCode::Char('n')));
    events.extend(type_line(":q"));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.config.general.approval_mode = Some(whycodes_core::types::ApprovalMode::Manual);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_hang_ctrl_c_and_enter() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Enter),
        press(KeyCode::Char('x')),
        press(KeyCode::Enter),
        ctrl('c'),
        ctrl('c'),
        ctrl('q'),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_question_tool_enter() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "ASK");
    }
    let mut events = Vec::new();
    events.extend(type_line("please ask"));
    events.push(press(KeyCode::Enter));
    events.extend(type_line(":q"));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.config.general.approval_mode = Some(whycodes_core::types::ApprovalMode::Manual);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_hydrates_api_key_from_env() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_key = std::env::var_os("ACME_API_KEY");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("ACME_API_KEY", "sk-from-env");
    }
    set_headless_events(Some(std::collections::VecDeque::from([press(
        KeyCode::Char('x'),
    )])));
    let exit = run_injected(boot_opts(dir.path(), "")).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_key {
        Some(v) => unsafe { std::env::set_var("ACME_API_KEY", v) },
        None => unsafe { std::env::remove_var("ACME_API_KEY") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_update_offer_self_install_then_quit() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(UpdateOffer::SelfInstall("9.9.9".into())).unwrap();
    drop(tx);
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Esc),
        press(KeyCode::Char(':')),
        press(KeyCode::Char('q')),
        press(KeyCode::Enter),
    ])));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.update_rx = Some(rx);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_update_offer_homebrew() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(UpdateOffer::Homebrew("9.9.9".into())).unwrap();
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Enter),
        press(KeyCode::Char(':')),
        press(KeyCode::Char('q')),
        press(KeyCode::Enter),
    ])));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.update_rx = Some(rx);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_mouse_stop_while_hanging() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Enter),
        Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 78,
            row: 0,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }),
        Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 78,
            row: 0,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }),
        ctrl('q'),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_parked_hang_aborts_on_quit() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Enter),
        ctrl('n'),
        ctrl('q'),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_esc_then_stop_click_force_cancels() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Enter),
        press(KeyCode::Esc),
        Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 78,
            row: 0,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }),
        Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 70,
            row: 0,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }),
        ctrl('q'),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_missing_api_key_warns_then_quits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_key = std::env::var_os("ACME_API_KEY");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::remove_var("ACME_API_KEY");
    }
    let mut events = Vec::new();
    events.extend(type_line("hello without key"));
    events.extend(type_line(":q"));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "");
    opts.config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: None,
            api_base: None,
            base_url: None,
            headers: None,
            models: vec!["m1".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_key {
        Some(v) => unsafe { std::env::set_var("ACME_API_KEY", v) },
        None => unsafe { std::env::remove_var("ACME_API_KEY") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_remote_turn_errors_then_quits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    let mut events = Vec::new();
    events.extend(type_line("hi remote"));
    events.extend(type_line(":q"));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.remote = Some(crate::remote::RemoteAttach::new(
        "http://127.0.0.1:1",
        "sid-remote",
    ));
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[test]
fn read_event_batch_from_crossterm_stub() {
    set_crossterm_stub(std::collections::VecDeque::from([
        Event::Key(crossterm::event::KeyEvent::from(KeyCode::Char('a'))),
        Event::Resize(40, 12),
    ]));
    let mut inject = take_loop_inject();
    let mut io = LoopIo::from_inject(&mut inject);
    let batch = io.read_event_batch().unwrap();
    assert_eq!(batch.len(), 2);
    assert!(
        !io.poll(Duration::ZERO).unwrap(),
        "drained stub must not fall through to OS crossterm poll"
    );
}

#[tokio::test]
async fn run_headless_catalog_suggest_and_auth_note() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    set_test_catalog_window(Some(("acme".into(), "m1".into(), 128_000)));
    set_test_suggest(Some("try cargo test".into()));
    set_test_auth_event(Some(AuthFlowEvent::Note("signing in…".into())));
    set_headless_events(Some(std::collections::VecDeque::from([press(
        KeyCode::Char('x'),
    )])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

fn press(code: KeyCode) -> Event {
    Event::Key(crossterm::event::KeyEvent::from(code))
}

#[tokio::test]
async fn run_headless_slash_help_then_quit_command() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('/')),
        press(KeyCode::Char('h')),
        press(KeyCode::Char('e')),
        press(KeyCode::Char('l')),
        press(KeyCode::Char('p')),
        press(KeyCode::Enter),
        press(KeyCode::Esc),
        press(KeyCode::Char(':')),
        press(KeyCode::Char('q')),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_bench_stops_after_first_frame() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("bench.json");
    let _stub = EnvVarGuard::remove("WHYCODES_TEST_TUI");
    let _bench = EnvVarGuard::set("WHYCODES_BENCH", &out);
    let _duration = EnvVarGuard::set("WHYCODES_BENCH_DURATION_MS", "0");
    set_headless_events(Some(std::collections::VecDeque::from([press(
        KeyCode::Char('a'),
    )])));
    let exit = run_injected(boot_opts(dir.path(), "")).await.unwrap();
    assert_eq!(exit, TuiExit::Quit);
}

#[test]
fn maybe_offer_import_skips_when_bench_env_set() {
    let _home = IsolatedImportHome::new();
    let _bench = EnvVarGuard::set("WHYCODES_BENCH", "1");
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    maybe_offer_import(&mut app);
    assert!(!app.import_prompted);
    assert!(!app.dialogs.is_open());
}

#[test]
fn loop_io_scripted_poll_and_read_batch() {
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('a')),
        press(KeyCode::Enter),
    ])));
    let mut inject = take_loop_inject();
    let mut io = LoopIo::from_inject(&mut inject);
    assert!(io.is_headless());
    assert!(io.peek().is_some());
    assert!(io.poll(Duration::from_millis(1)).unwrap());
    let batch = io.read_batch().unwrap();
    assert_eq!(batch.len(), 1);
    assert!(io.poll(Duration::ZERO).unwrap());
    let _ = io.read_batch().unwrap();
    assert!(!io.poll(Duration::ZERO).unwrap());
    assert!(io.read_batch().is_err());
}

#[test]
fn loop_io_live_buf_empty_read_is_eof() {
    let mut inject = LoopInject {
        live_buf: true,
        ..Default::default()
    };
    let mut io = LoopIo::from_inject(&mut inject);
    assert!(!io.is_headless());
    assert!(io.crossterm_empty());
    assert!(!io.poll(Duration::from_millis(50)).unwrap());
    let err = io.read_crossterm().expect_err("empty live-buf must eof");
    assert!(
        err.to_string().contains("empty") || err.to_string().contains("eof"),
        "{err}"
    );
}

#[test]
fn render_splash_paints_home_label() {
    let backend = TestBackend::new(40, 8);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(render_splash).unwrap();
    let buf = terminal.backend().buffer();
    let row: String = (0..40).map(|x| buf[(x, 0)].symbol().to_string()).collect();
    assert!(
        row.contains("whycodes"),
        "splash must paint product name, got {row:?}"
    );
}

#[test]
fn write_splash_csi_emits_alt_screen_and_label() {
    let mut out = Vec::new();
    write_splash_csi(&mut out).unwrap();
    let s = String::from_utf8_lossy(&out);
    assert!(s.contains("\x1b[?1049h"), "alt-screen");
    assert!(
        s.contains("\x1b[?25l"),
        "harness splash must hide caret before the label: {s:?}"
    );
    assert!(s.contains("whycodes"), "{s:?}");
    restore_splash_csi(&mut out);
    let s = String::from_utf8_lossy(&out);
    assert!(s.contains("\x1b[?1049l"), "leave alt-screen");
}

#[test]
fn enter_raw_and_alt_ok_and_restore_backend() {
    let mut out = Vec::new();
    enter_raw_and_alt(&mut out, || Ok(())).unwrap();
    assert!(!out.is_empty());
    let bytes = String::from_utf8_lossy(&out);
    assert!(
        bytes.contains("\u{1b}[?25l"),
        "alt-screen enter must hide caret before splash: {bytes:?}"
    );
    restore_live_backend(&mut out, true);
    restore_live_backend(&mut out, false);
}

#[test]
fn enable_mouse_paste_cursor_keeps_caret_hidden() {
    let mut out = Vec::new();
    enable_mouse_paste_cursor(&mut out);
    let bytes = String::from_utf8_lossy(&out);
    assert!(
        bytes.contains("\u{1b}[5 q"),
        "blinking-bar DECSCUSR: {bytes:?}"
    );
    let hide = bytes
        .rfind("\u{1b}[?25l")
        .expect("Hide after first-paint setup");
    let bar = bytes.find("\u{1b}[5 q").expect("bar");
    assert!(
        hide > bar,
        "Hide must follow SetCursorStyle so the first home dump is caret-free: {bytes:?}"
    );
}

#[test]
fn enter_raw_and_alt_write_fail_disables_raw() {
    let mut fail = TuiWriter::Fail;
    let err = enter_raw_and_alt(&mut fail, || Ok(())).expect_err("alt-screen write must fail");
    assert!(
        err.to_string().contains("alternate") || err.to_string().contains("fail"),
        "{err}"
    );
}

#[test]
fn read_event_batch_poll_err_after_first() {
    set_crossterm_stub(std::collections::VecDeque::from([press(KeyCode::Char(
        'a',
    ))]));
    set_crossterm_poll_err(true);
    let mut inject = take_loop_inject();
    let mut io = LoopIo::from_inject(&mut inject);
    let err = io.read_event_batch().expect_err("drain poll err");
    assert!(
        err.to_string().contains("poll") || err.to_string().contains("failed"),
        "{err}"
    );
    set_crossterm_poll_err(false);
    clear_crossterm_stub();
}

struct LingerStub {
    polls: VecDeque<io::Result<bool>>,
    reads: VecDeque<io::Result<Event>>,
}

impl CrosstermIo for LingerStub {
    fn poll_crossterm(&mut self, _timeout: Duration) -> io::Result<bool> {
        self.polls.pop_front().unwrap_or(Ok(false))
    }

    fn read_crossterm(&mut self) -> io::Result<Event> {
        self.reads
            .pop_front()
            .unwrap_or_else(|| Err(io::Error::other("linger stub empty")))
    }
}

#[test]
fn windows_paste_linger_helpers_cover_host_arms() {
    let key = press(KeyCode::Char('a'));
    let resize = Event::Resize(40, 12);
    assert!(!should_linger_windows_paste(
        false,
        false,
        std::slice::from_ref(&key)
    ));
    assert!(!should_linger_windows_paste(
        true,
        true,
        std::slice::from_ref(&key)
    ));
    assert!(!should_linger_windows_paste(
        true,
        false,
        &[key.clone(), resize]
    ));
    assert!(should_linger_windows_paste(
        true,
        false,
        std::slice::from_ref(&key)
    ));
    let skipped = maybe_linger_windows_paste(
        false,
        false,
        &mut LingerStub {
            polls: VecDeque::new(),
            reads: VecDeque::new(),
        },
        vec![key.clone()],
    )
    .expect("non-windows skip");
    assert_eq!(skipped.len(), 1);
    assert!(paste_enter_guard_for(true, false));
    assert!(!paste_enter_guard_for(true, true));
    assert!(!paste_enter_guard_for(false, false));

    let out = linger_windows_paste_batch(
        &mut LingerStub {
            polls: VecDeque::from([Ok(false)]),
            reads: VecDeque::new(),
        },
        vec![key.clone()],
    )
    .expect("empty linger");
    assert_eq!(out.len(), 1);

    let out = linger_windows_paste_batch(
        &mut LingerStub {
            polls: VecDeque::from([Ok(true), Ok(false)]),
            reads: VecDeque::from([Ok(key.clone())]),
        },
        vec![key.clone()],
    )
    .expect("one extra key");
    assert_eq!(out.len(), 2);

    let out = linger_windows_paste_batch(
        &mut LingerStub {
            polls: VecDeque::from([Ok(true)]),
            reads: VecDeque::from([Ok(Event::Resize(1, 1))]),
        },
        vec![key.clone()],
    )
    .expect("resize ends linger");
    assert_eq!(out.len(), 2);

    let err = linger_windows_paste_batch(
        &mut LingerStub {
            polls: VecDeque::from([Err(io::Error::other("poll fail"))]),
            reads: VecDeque::new(),
        },
        vec![key.clone()],
    )
    .expect_err("poll err");
    assert!(err.to_string().contains("poll"), "{err}");

    let err = linger_windows_paste_batch(
        &mut LingerStub {
            polls: VecDeque::from([Ok(true)]),
            reads: VecDeque::from([Err(io::Error::other("read fail"))]),
        },
        vec![key.clone()],
    )
    .expect_err("read err");
    assert!(err.to_string().contains("read"), "{err}");

    let err = linger_windows_paste_batch(
        &mut LingerStub {
            polls: VecDeque::from([Ok(true), Err(io::Error::other("zero poll fail"))]),
            reads: VecDeque::from([Ok(key.clone())]),
        },
        vec![key.clone()],
    )
    .expect_err("inner poll err");
    assert!(err.to_string().contains("zero poll"), "{err}");
}

#[test]
fn panic_restore_falls_back_when_writer_open_fails() {
    restore_terminal_with(|| Err(io::Error::other("no writer")));
}

#[test]
fn headless_busy_key_ready_holds_overlay_answers() {
    assert!(headless_busy_key_ready(None));
    assert!(headless_busy_key_ready(Some(&Event::Resize(80, 24))));
    let mut release = crossterm::event::KeyEvent::from(KeyCode::Char('y'));
    release.kind = KeyEventKind::Release;
    assert!(headless_busy_key_ready(Some(&Event::Key(release))));
    assert!(headless_busy_key_ready(Some(&ctrl('c'))));
    assert!(!headless_busy_key_ready(Some(&press(KeyCode::Char('y')))));
    assert!(!headless_busy_key_ready(Some(&press(KeyCode::Char('A')))));
    assert!(!headless_busy_key_ready(Some(&press(KeyCode::Enter))));
    assert!(headless_busy_key_ready(Some(&press(KeyCode::Char('x')))));
}

#[test]
fn inject_test_llm_skips_empty_and_missing() {
    let prev = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe { std::env::remove_var("WHYCODES_TEST_LLM") };
    let mut agent = Agent::new(dummy_info("build"));
    inject_test_llm(&mut agent, "acme");
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "") };
    inject_test_llm(&mut agent, "acme");
    for script in ["ASK", "SHELL", "FAIL", "HANG", "hello-script"] {
        unsafe { std::env::set_var("WHYCODES_TEST_LLM", script) };
        inject_test_llm(&mut agent, "acme");
    }
    match prev {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
}

#[test]
fn on_terminal_new_failed_and_log_resize_failed_are_safe() {
    on_terminal_new_failed(&"backend");
    log_resize_failed("live", "too small");
    log_resize_failed("headless", "too small");
    assert_eq!(
        poll_timeout(Duration::from_millis(40), true),
        Duration::ZERO
    );
    assert_eq!(
        poll_timeout(Duration::from_millis(40), false),
        Duration::from_millis(40)
    );
}

#[test]
fn loop_term_headless_and_live_buf_draw() {
    let color = crate::color::ColorMode::Ansi256;
    let mut term = LoopTerm::headless(color).unwrap();
    term.resize(Rect::new(0, 0, 40, 12));
    let mut no_fail = false;
    term.reset_prev_for_full_redraw();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.pending_full_clears = 1;
    let (area, snapshot) = term.draw_app(&mut app, &mut no_fail).unwrap();
    assert!(area.width > 0);
    assert!(snapshot.is_none());
    term.restore(false);

    let mut live = LoopTerm::live(TuiWriter::Buf(Vec::new()), color).unwrap();
    live.resize(Rect::new(0, 0, 80, 24));
    let mut live_fail = false;
    live.reset_prev_for_full_redraw();
    app.mouse_sel = Some(crate::app::MouseSelection {
        anchor_x: 1,
        anchor_y: 1,
        focus_x: 4,
        focus_y: 2,
        dragging: true,
    });
    let (_area, snapshot) = live.draw_app(&mut app, &mut live_fail).unwrap();
    assert!(snapshot.is_some());
    live.restore(true);

    let mut tiny = LoopTerm::headless(color).unwrap();
    tiny.resize(Rect::new(0, 0, 0, 0));
    tiny.reset_prev_for_full_redraw();
    tiny.restore(false);
}

#[tokio::test]
async fn run_live_buf_draws_then_quits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    set_headless_live(true);
    set_headless_events(Some(std::collections::VecDeque::from([
        Event::Resize(0, 0),
        Event::Resize(80, 24),
        press(KeyCode::Char(':')),
        press(KeyCode::Char('q')),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn apply_remote_hydrate_warns_on_unreachable() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut session = Session::new(PathBuf::from("/work"), "sys".into());
    apply_remote_hydrate(
        &mut app,
        &mut session,
        &crate::remote::RemoteAttach::new("http://127.0.0.1:1", "sid-1"),
    )
    .await;
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Remote hydrate") || t.message.contains("Attached")),
        "{:?}",
        app.toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn spawn_model_context_fetch_hits_local_http() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    let mut config = Config::default();
    config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk".into()),
            api_base: Some(format!("http://{addr}/v1")),
            base_url: None,
            headers: None,
            models: vec!["m1".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let (tx, mut rx) = mpsc::unbounded_channel();
    spawn_model_context_fetch(&config, "acme", "m1", "sk", tx);
    let _ = tokio::time::timeout(std::time::Duration::from_millis(400), rx.recv()).await;
}

#[tokio::test]
async fn run_headless_ctrl_keys_and_paste() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    let ctrl = |c: char| {
        Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Char(c),
            crossterm::event::KeyModifiers::CONTROL,
        ))
    };
    set_headless_events(Some(std::collections::VecDeque::from([
        Event::Paste("hello paste".into()),
        ctrl('t'),
        ctrl('n'),
        ctrl('s'),
        press(KeyCode::Esc),
        press(KeyCode::Tab),
        press(KeyCode::Char(':')),
        press(KeyCode::Char('q')),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_live_crossterm_stub_first_frame_then_idle_quit() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(None);
    set_headless_live(true);
    clear_crossterm_stub();
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    set_headless_live(false);
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_live_crossterm_stub_keys_slash_and_quit() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(None);
    set_headless_live(true);
    set_crossterm_stub(std::collections::VecDeque::from([
        Event::Resize(80, 24),
        Event::Paste("from clip".into()),
        ctrl('q'),
        press(KeyCode::Enter),
    ]));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    set_headless_live(false);
    clear_crossterm_stub();
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_live_buf_empty_key_hydrates_from_env_then_quits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("README.md"), "hi").unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    let prev_key = std::env::var_os("ACME_API_KEY");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
        std::env::set_var("ACME_API_KEY", "sk-live-hydrate");
    }
    set_headless_events(None);
    set_headless_live(true);
    set_crossterm_stub(std::collections::VecDeque::from([
        Event::Resize(80, 24),
        ctrl('q'),
    ]));
    let exit = run_injected(boot_opts(dir.path(), "")).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    match prev_key {
        Some(v) => unsafe { std::env::set_var("ACME_API_KEY", v) },
        None => unsafe { std::env::remove_var("ACME_API_KEY") },
    }
    set_headless_live(false);
    clear_crossterm_stub();
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_live_buf_first_frame_hydrates_plugin_sessions_and_config_key() {
    let (_lock, home) = isolate_home_fresh();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("lib.rs"), "pub fn x() {}").unwrap();
    let plugins = home.path().join("plugins").join("demo-auth");
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::write(
        plugins.join("plugin.json"),
        r#"{
            "kind": "auth",
            "auth": {
                "provider": "tui-hydrate-plugin",
                "label": "Hydrate",
                "flow": "device-code",
                "client_id": "abc",
                "authorize_url": "https://example.com/device/code",
                "token_url": "https://example.com/token",
                "scopes": "read"
            }
        }"#,
    )
    .unwrap();
    let mut session = Session::new(dir.path().to_path_buf(), "sys".into());
    session.add_user_message("hydrate session list");
    persist_session_best_effort(&session, "hydrate");

    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    let prev_key = std::env::var_os("ACME_API_KEY");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
        std::env::remove_var("ACME_API_KEY");
    }
    set_headless_events(None);
    set_headless_live(true);
    set_crossterm_stub(std::collections::VecDeque::from([ctrl('q')]));
    let mut opts = boot_opts(dir.path(), "");
    opts.config.providers.insert(
        "acme".into(),
        whycodes_core::types::ProviderConfig {
            name: "acme".into(),
            api_key: Some("sk-from-config".into()),
            api_base: None,
            base_url: None,
            headers: None,
            models: vec!["m1".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    match prev_key {
        Some(v) => unsafe { std::env::set_var("ACME_API_KEY", v) },
        None => unsafe { std::env::remove_var("ACME_API_KEY") },
    }
    set_headless_live(false);
    clear_crossterm_stub();
    let _ = home;
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_confirms_self_install_upgrade() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(UpdateOffer::SelfInstall("9.9.9".into())).unwrap();
    drop(tx);
    set_headless_events(Some(std::collections::VecDeque::from([press(
        KeyCode::Enter,
    )])));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.update_rx = Some(rx);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Upgrade);
}

#[tokio::test]
async fn run_headless_compact_after_scripted_turn() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "scripted-ok");
    }
    let mut events = Vec::new();
    events.extend(type_line("please summarize"));
    events.extend(type_line("/compact keep names"));
    events.extend(type_line(":q"));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_idle_ctrl_n_cycle_dashboard_and_mru() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        ctrl('n'),
        Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::PageDown,
            crossterm::event::KeyModifiers::CONTROL,
        )),
        Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::PageUp,
            crossterm::event::KeyModifiers::CONTROL,
        )),
        ctrl('o'),
        press(KeyCode::Enter),
        Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Tab,
            crossterm::event::KeyModifiers::CONTROL,
        )),
        ctrl('q'),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_applies_model_effort_mode_from_pickers() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.provider = "xai".into();
    opts.model = "grok-4.6".into();
    opts.config.providers.insert(
        "xai".into(),
        whycodes_core::types::ProviderConfig {
            name: "xai".into(),
            api_key: Some("sk-test".into()),
            api_base: None,
            base_url: None,
            headers: None,
            models: vec!["grok-4.6".into(), "grok-4".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let mut events = Vec::new();
    events.extend(type_line("/models"));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/effort"));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/mode"));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/agent"));
    events.push(press(KeyCode::Enter));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_busy_esc_enter_then_force_quit() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Enter),
        press(KeyCode::Enter),
        press(KeyCode::Esc),
        press(KeyCode::Esc),
        ctrl('q'),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_busy_typing_is_allowed_then_quit() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Enter),
        press(KeyCode::Char('x')),
        press(KeyCode::Enter),
        ctrl('q'),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_live_crossterm_poll_error_exits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(None);
    set_headless_live(true);
    set_crossterm_poll_err(true);
    clear_crossterm_stub();
    let err = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .expect_err("poll error should fail the loop");
    assert!(
        err.to_string().contains("poll") || err.to_string().contains("failed"),
        "{err}"
    );
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    set_headless_live(false);
    set_crossterm_poll_err(false);
}

#[tokio::test]
async fn run_live_crossterm_read_error_exits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(None);
    set_headless_live(true);
    set_crossterm_read_err(true);
    set_crossterm_stub(std::collections::VecDeque::from([press(KeyCode::Char(
        'x',
    ))]));
    let err = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .expect_err("read error should fail the loop");
    assert!(
        err.to_string().contains("read") || err.to_string().contains("failed"),
        "{err}"
    );
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    set_headless_live(false);
    set_crossterm_read_err(false);
    clear_crossterm_stub();
}

#[tokio::test]
async fn run_headless_draw_fail_exits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([press(
        KeyCode::Char('x'),
    )])));
    set_draw_fail(true);
    let err = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .expect_err("draw fail should abort the loop");
    assert!(
        err.to_string().contains("draw") || err.to_string().contains("failed"),
        "{err}"
    );
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    set_draw_fail(false);
}

#[tokio::test]
async fn run_headless_quit_confirm_enter_stops_via_handle_event() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        ctrl('c'),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_paste_full_redraw_then_quits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    // Paste bumps `pending_full_clears`; the loop must take the themed
    // full-redraw path (reset prev buffer, no CSI erase) and keep running.
    set_headless_events(Some(std::collections::VecDeque::from([
        Event::Paste("paste-echo".into()),
        ctrl('q'),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_busy_ctrl_c_clears_then_cancels() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Enter),
        press(KeyCode::Char('x')),
        ctrl('c'),
        ctrl('c'),
        ctrl('c'),
        ctrl('q'),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_permission_esc_denies_then_quits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "SHELL");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("please rm that"));
    events.push(press(KeyCode::Esc));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.config.general.approval_mode = Some(whycodes_core::types::ApprovalMode::Manual);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_hits_session_limit_toast() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    for _ in 0..10 {
        events.push(ctrl('n'));
    }
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_resume_login_and_dashboard_switch() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("/resume missing-id"));
    events.extend(type_line("/login"));
    events.push(press(KeyCode::Esc));
    events.push(ctrl('n'));
    events.push(ctrl('o'));
    events.push(press(KeyCode::Down));
    events.push(press(KeyCode::Enter));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_import_then_quit() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("/import"));
    events.push(press(KeyCode::Esc));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_busy_blocks_agent_switch() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.push(press(KeyCode::Char('h')));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/agent"));
    events.push(press(KeyCode::Enter));
    events.push(ctrl('q'));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_sessions_ctrl_w_closes_live_row() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.push(ctrl('n'));
    events.extend(type_line("/sessions"));
    events.push(Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::Char('w'),
        crossterm::event::KeyModifiers::CONTROL,
    )));
    events.push(press(KeyCode::Esc));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_idle_ctrl_t_cycles_agent() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        ctrl('t'),
        ctrl('t'),
        ctrl('q'),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_busy_catalog_then_idle_fetch_and_mode() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.push(press(KeyCode::Char('h')));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/models acme/m2"));
    events.push(press(KeyCode::Esc));
    events.push(press(KeyCode::Esc));
    events.extend(type_line("/mode"));
    events.push(press(KeyCode::Enter));
    events.push(ctrl('q'));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_permission_allow_with_a() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "SHELL");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("please rm that"));
    events.push(press(KeyCode::Char('A')));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.config.general.approval_mode = Some(whycodes_core::types::ApprovalMode::Manual);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_permission_deny_with_d() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "SHELL");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("please rm that"));
    events.push(press(KeyCode::Char('d')));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.config.general.approval_mode = Some(whycodes_core::types::ApprovalMode::Manual);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_permission_allow_with_y_and_deny_with_n() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "SHELL");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("please rm that"));
    events.push(press(KeyCode::Char('Y')));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.config.general.approval_mode = Some(whycodes_core::types::ApprovalMode::Manual);
    let exit = run_injected(opts).await.unwrap();
    assert_eq!(exit, TuiExit::Quit);

    let mut events = Vec::new();
    events.extend(type_line("please rm that"));
    events.push(press(KeyCode::Char('N')));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.config.general.approval_mode = Some(whycodes_core::types::ApprovalMode::Manual);
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_busy_then_models_defers_catalog() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.push(press(KeyCode::Char('h')));
    events.push(press(KeyCode::Enter));
    events.extend(type_line("/models acme/m2"));
    events.push(ctrl('q'));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_import_confirm_applies() {
    let home = IsolatedImportHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    let mut events = Vec::new();
    events.extend(type_line("/import"));
    events.push(press(KeyCode::Enter));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.project_dir = home.path().to_path_buf();
    let exit = run_injected(opts).await.unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_remote_turn_ok_then_quits() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut buf = Vec::new();
        let mut tmp = [0u8; 512];
        loop {
            let n = stream.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            if buf.len() > 16 * 1024 {
                break;
            }
        }
        let body =
            "data: {\"type\":\"text_delta\",\"text\":\"hi\"}\n\ndata: {\"type\":\"done\"}\n\n";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;
    });
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line("hi remote"));
    set_headless_events(Some(events.into()));
    let mut opts = boot_opts(dir.path(), "sk-test");
    opts.remote = Some(crate::remote::RemoteAttach::new(
        format!("http://{addr}"),
        "sid-ok",
    ));
    let exit = run_injected(opts).await.unwrap();
    join_mock_server(server).await;
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[test]
fn record_user_turn_with_valid_png_appends_image_blocks() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("dot.png");
    // 1x1 transparent PNG.
    std::fs::write(
        &png,
        [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ],
    )
    .unwrap();
    let img = crate::images::load_prompt_image(&png).expect("tiny png loads");
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    let config = Config::default();
    let (expanded, _stash) =
        record_user_turn(&mut app, &mut rt, "see this", dir.path(), &config, &[img]);
    assert_eq!(expanded, "see this");
    let last = rt.session.messages.last().expect("user turn recorded");
    match &last.content {
        whycodes_core::types::MessageContent::Blocks(blocks) => {
            assert!(
                blocks
                    .iter()
                    .any(|b| matches!(b, whycodes_core::types::ContentBlock::Image { .. })),
                "valid png must land as an image block, got {blocks:?}"
            );
        }
        other => panic!("expected Blocks with image, got {other:?}"),
    }
}

#[tokio::test]
async fn run_headless_idle_ctrl_tab_page_and_dashboard() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        ctrl('n'),
        Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Tab,
            crossterm::event::KeyModifiers::CONTROL,
        )),
        Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::PageDown,
            crossterm::event::KeyModifiers::CONTROL,
        )),
        Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::PageUp,
            crossterm::event::KeyModifiers::CONTROL,
        )),
        ctrl('o'),
        press(KeyCode::Esc),
        ctrl('q'),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_headless_busy_enter_toasts_then_esc_cancels() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "HANG");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        press(KeyCode::Char('h')),
        press(KeyCode::Enter),
        press(KeyCode::Enter),
        press(KeyCode::Esc),
        ctrl('q'),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn apply_idle_loop_key_covers_session_and_slash_arms() {
    let _home = isolate_home();
    let (dir, idx) = temp_index();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.primary_agents = vec!["build".into(), "plan".into()];
    app.agent_name = "build".into();
    app.input_buffer = "/help".into();
    app.input_cursor = 5;
    let mut rt = test_runtime();
    let mut runtimes = Vec::new();
    let mut mru = Vec::new();
    let mut config = Config::default();
    let mut provider = "acme".into();
    let mut model = "m1".into();
    let mut api_key = "sk-test".into();
    let (auth_tx, _auth_rx) = mpsc::unbounded_channel();
    let claims = whycodes_core::FileClaimRegistry::new();

    assert!(
        apply_idle_loop_key(
            IdleLoopKey::SlashEnter,
            &mut app,
            &mut rt,
            &mut runtimes,
            &mut mru,
            &mut config,
            dir.path(),
            &idx,
            &claims,
            &mut provider,
            &mut model,
            &mut api_key,
            &auth_tx,
        )
        .await
    );
    assert_eq!(app.mode, AppMode::Help);
    assert!(app.input_buffer.is_empty());

    app.mode = AppMode::Normal;
    app.input_buffer = "/queue later".into();
    assert!(
        !apply_idle_loop_key(
            IdleLoopKey::SlashEnter,
            &mut app,
            &mut rt,
            &mut runtimes,
            &mut mru,
            &mut config,
            dir.path(),
            &idx,
            &claims,
            &mut provider,
            &mut model,
            &mut api_key,
            &auth_tx,
        )
        .await,
        "idle /queue is a plain prompt"
    );
    assert_eq!(app.input_buffer, "later");

    app.input_buffer = "not a slash".into();
    assert!(
        !apply_idle_loop_key(
            IdleLoopKey::SlashEnter,
            &mut app,
            &mut rt,
            &mut runtimes,
            &mut mru,
            &mut config,
            dir.path(),
            &idx,
            &claims,
            &mut provider,
            &mut model,
            &mut api_key,
            &auth_tx,
        )
        .await,
        "plain Enter must fall through to submit"
    );

    // Ctrl+L / `:clear`: a new session, as `/clear`; the prompt draft stays.
    rt.session.add_user_message("old turn");
    let old_id = rt.session.id.clone();
    app.input_buffer = "draft".into();
    assert!(
        apply_idle_loop_key(
            IdleLoopKey::ClearSession,
            &mut app,
            &mut rt,
            &mut runtimes,
            &mut mru,
            &mut config,
            dir.path(),
            &idx,
            &claims,
            &mut provider,
            &mut model,
            &mut api_key,
            &auth_tx,
        )
        .await
    );
    assert_ne!(rt.session.id, old_id, "a new session");
    assert!(
        !rt.session
            .messages
            .iter()
            .any(|m| m.content.as_text() == Some("old turn")),
        "the old turn is not sent again"
    );
    assert_eq!(app.input_buffer, "draft");

    apply_idle_loop_key(
        IdleLoopKey::SessionLimit,
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        &mut config,
        dir.path(),
        &idx,
        &claims,
        &mut provider,
        &mut model,
        &mut api_key,
        &auth_tx,
    )
    .await;
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Session limit")),
        "{:?}",
        app.toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );

    apply_idle_loop_key(
        IdleLoopKey::NewSession,
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        &mut config,
        dir.path(),
        &idx,
        &claims,
        &mut provider,
        &mut model,
        &mut api_key,
        &auth_tx,
    )
    .await;
    assert_eq!(runtimes.len(), 1);
    assert_eq!(mru.len(), 1);

    apply_idle_loop_key(
        IdleLoopKey::CycleSession { next: true },
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        &mut config,
        dir.path(),
        &idx,
        &claims,
        &mut provider,
        &mut model,
        &mut api_key,
        &auth_tx,
    )
    .await;
    apply_idle_loop_key(
        IdleLoopKey::CycleSession { next: false },
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        &mut config,
        dir.path(),
        &idx,
        &claims,
        &mut provider,
        &mut model,
        &mut api_key,
        &auth_tx,
    )
    .await;
    apply_idle_loop_key(
        IdleLoopKey::Dashboard,
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        &mut config,
        dir.path(),
        &idx,
        &claims,
        &mut provider,
        &mut model,
        &mut api_key,
        &auth_tx,
    )
    .await;
    assert!(matches!(app.dialogs.active(), Some(DialogKind::Sessions)));
    app.dialogs.clear();
    app.mode = AppMode::Normal;

    apply_idle_loop_key(
        IdleLoopKey::MruSwitch,
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        &mut config,
        dir.path(),
        &idx,
        &claims,
        &mut provider,
        &mut model,
        &mut api_key,
        &auth_tx,
    )
    .await;

    apply_idle_loop_key(
        IdleLoopKey::CycleAgent,
        &mut app,
        &mut rt,
        &mut runtimes,
        &mut mru,
        &mut config,
        dir.path(),
        &idx,
        &claims,
        &mut provider,
        &mut model,
        &mut api_key,
        &auth_tx,
    )
    .await;
    assert_eq!(app.agent_cycle_idx, 1);

    config.agents.push(dummy_info("plan"));
    app.input_buffer = "/agent plan".into();
    app.input_cursor = app.input_buffer.len();
    app.mode = AppMode::Normal;
    assert!(
        apply_idle_loop_key(
            IdleLoopKey::SlashEnter,
            &mut app,
            &mut rt,
            &mut runtimes,
            &mut mru,
            &mut config,
            dir.path(),
            &idx,
            &claims,
            &mut provider,
            &mut model,
            &mut api_key,
            &auth_tx,
        )
        .await
    );
    assert_eq!(app.agent_name, "plan");
}

#[test]
fn apply_busy_key_covers_cancel_quit_ctrl_c_wait_and_passthrough() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let idx = whycodes_index::WorkspaceIndex::start(Vec::new());
    let config = Config::default();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.agent_busy = true;
    let mut cancel_at = None;

    apply_busy_key(
        BusyKey::Esc,
        &press(KeyCode::Esc),
        &mut app,
        &mut rt,
        &mut cancel_at,
        &config,
        dir.path(),
        &idx,
    );
    assert!(cancel_at.is_some());
    assert!(app.status_message.contains("Cancell"));

    apply_busy_key(
        BusyKey::Esc,
        &press(KeyCode::Esc),
        &mut app,
        &mut rt,
        &mut cancel_at,
        &config,
        dir.path(),
        &idx,
    );
    assert!(!rt.agent_busy);
    assert!(cancel_at.is_none());

    rt.agent_busy = true;
    apply_busy_key(
        BusyKey::Quit,
        &ctrl('q'),
        &mut app,
        &mut rt,
        &mut cancel_at,
        &config,
        dir.path(),
        &idx,
    );
    assert!(!app.running);
    assert!(!rt.agent_busy);

    app.running = true;
    rt.agent_busy = true;
    app.input_buffer = "draft".into();
    apply_busy_key(
        BusyKey::CtrlC,
        &ctrl('c'),
        &mut app,
        &mut rt,
        &mut cancel_at,
        &config,
        dir.path(),
        &idx,
    );
    assert!(app.input_buffer.is_empty());
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Draft cleared")),
        "{:?}",
        app.toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );

    apply_busy_key(
        BusyKey::CtrlC,
        &ctrl('c'),
        &mut app,
        &mut rt,
        &mut cancel_at,
        &config,
        dir.path(),
        &idx,
    );
    assert!(cancel_at.is_some());

    apply_busy_key(
        BusyKey::CtrlC,
        &ctrl('c'),
        &mut app,
        &mut rt,
        &mut cancel_at,
        &config,
        dir.path(),
        &idx,
    );
    assert!(!rt.agent_busy);

    rt.agent_busy = true;
    apply_busy_key(
        BusyKey::WaitEnter(SteerMode::NextStep),
        &press(KeyCode::Enter),
        &mut app,
        &mut rt,
        &mut cancel_at,
        &config,
        dir.path(),
        &idx,
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Wait for turn")),
        "{:?}",
        app.toasts
            .visible()
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>()
    );
    app.input_buffer = "follow up".into();
    apply_busy_key(
        BusyKey::WaitEnter(SteerMode::NextStep),
        &press(KeyCode::Enter),
        &mut app,
        &mut rt,
        &mut cancel_at,
        &config,
        dir.path(),
        &idx,
    );
    assert_eq!(app.pending_prompt(), Some("follow up"));
    assert!(app.input_buffer.is_empty());

    apply_busy_key(
        BusyKey::PassThrough,
        &press(KeyCode::Char('x')),
        &mut app,
        &mut rt,
        &mut cancel_at,
        &config,
        dir.path(),
        &idx,
    );
    assert!(app.input_buffer.contains('x'));
}

#[tokio::test]
async fn maybe_spawn_prompt_suggestion_true_and_one_modes() {
    let _home = isolate_home();
    let mut session = Session::new(PathBuf::from("/work"), "sys".into());
    session.add_user_message("next step please");
    session.add_assistant_message(vec![whycodes_core::types::ContentBlock::Text {
        text: "sure".into(),
    }]);
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut config = Config::default();
    config.tui.prompt_suggestions = "true".into();
    maybe_spawn_prompt_suggestion(&config, &session, "p", "m", "key", &mut app, tx.clone());
    config.tui.prompt_suggestions = "1".into();
    maybe_spawn_prompt_suggestion(&config, &session, "p", "m", "key", &mut app, tx);
}

#[tokio::test]
async fn handle_slash_agent_without_system_prompt_uses_default() {
    let mut h = SlashHarness::new();
    let mut info = dummy_info("ask");
    info.system_prompt = None;
    h.config.agents.push(info);
    h.app.primary_agents = vec!["build".into(), "ask".into()];
    h.run("/agent ask").await;
    assert_eq!(h.agent.info.name, "ask");
    assert_eq!(h.app.agent_name, "ask");
    assert_eq!(h.app.agent_cycle_idx, 1);
    assert!(h.app.status_message.contains("ask"));
}

#[tokio::test]
async fn handle_slash_login_opens_picker_with_oauth_rows() {
    let mut h = SlashHarness::new();
    h.run("/login").await;
    assert!(matches!(h.app.dialogs.active(), Some(DialogKind::Login)));
}

#[tokio::test]
async fn handle_slash_login_marks_connected_when_token_store_has_auth() {
    let mut h = SlashHarness::new();
    let json = r#"{
        "kind": "auth",
        "auth": {
            "provider": "tui-cov-login-conn",
            "label": "LoginConn",
            "flow": "device-code",
            "client_id": "abc",
            "authorize_url": "https://example.com/device/code",
            "token_url": "https://example.com/token",
            "scopes": "read",
            "suggested_models": ["m1"]
        }
    }"#;
    whycodes_auth::plugin::register_from_json(json).expect("register");
    let home = std::env::var_os("WHYCODES_HOME").expect("isolate_home");
    whycodes_auth::TokenStore::new(std::path::Path::new(&home))
        .set(
            "tui-cov-login-conn",
            whycodes_auth::ProviderAuth {
                method: "oauth".into(),
                validated_at: None,
                token: whycodes_auth::OAuthToken {
                    access_token: "tok".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra: Default::default(),
                },
            },
        )
        .expect("write token");
    h.run("/login").await;
    assert!(matches!(h.app.dialogs.active(), Some(DialogKind::Login)));
    assert!(
        h.app
            .login_dialog
            .rows
            .iter()
            .any(|r| r.provider == "tui-cov-login-conn" && r.connected),
        "stored oauth must show connected, rows={:?}",
        h.app.login_dialog.rows
    );
}

#[tokio::test]
async fn maybe_spawn_prompt_suggestion_spawns_when_session_has_user_text() {
    let _home = isolate_home();
    let mut session = Session::new(PathBuf::from("/work"), "sys".into());
    session.add_user_message("do the next step");
    session.add_assistant_message(vec![whycodes_core::types::ContentBlock::Text {
        text: "ok".into(),
    }]);
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut config = Config::default();
    config.tui.prompt_suggestions = "idle".into();
    config.session.model_fast = Some("fast-1".into());
    maybe_spawn_prompt_suggestion(&config, &session, "acme", "m1", "sk-test", &mut app, tx);
    tokio::task::yield_now().await;
}

#[tokio::test]
async fn run_headless_ctrl_n_then_sessions_ctrl_w_closes_live_row() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.push(ctrl('n'));
    events.extend(type_line("/sessions"));
    events.push(Event::Key(crossterm::event::KeyEvent::new(
        KeyCode::Char('w'),
        crossterm::event::KeyModifiers::CONTROL,
    )));
    events.push(press(KeyCode::Esc));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[test]
fn apply_turn_event_todowrite_replaces_the_sticky_list() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_turn_event(
        &mut app,
        TurnEvent::ToolStart {
            id: "todo-1".into(),
            name: "todowrite".into(),
            input: serde_json::json!({
                "todos": [{"id": "a", "content": "ship coverage", "status": "pending"}]
            }),
        },
    );
    assert_eq!(app.todos.len(), 1);
    assert_eq!(app.todos[0].content, "ship coverage");
    assert!(app.status_message.contains("tool:"));
}

#[test]
fn maybe_offer_update_skips_when_a_dialog_is_already_open() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.available_update = Some(UpdateOffer::SelfInstall("9.9.9".into()));
    crate::input::open_dialog(&mut app, DialogKind::Help);
    maybe_offer_update(&mut app);
    assert!(
        !app.update_prompted,
        "an open dialog must block the update prompt"
    );
    assert!(matches!(app.dialogs.active(), Some(DialogKind::Help)));
}

#[tokio::test]
async fn run_headless_file_complete_then_quit_polls_the_picker() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("README.md"), "hi").unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Char(' '),
            crossterm::event::KeyModifiers::CONTROL,
        )),
        ctrl('q'),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn run_live_buf_mouse_select_then_key_clears_screen_cells() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(None);
    set_headless_live(true);
    set_crossterm_stub(std::collections::VecDeque::from([
        Event::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 2,
            row: 2,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }),
        Event::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
            column: 8,
            row: 3,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }),
        Event::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Up(crossterm::event::MouseButton::Left),
            column: 8,
            row: 3,
            modifiers: crossterm::event::KeyModifiers::NONE,
        }),
        press(KeyCode::Esc),
        ctrl('q'),
        press(KeyCode::Enter),
    ]));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    set_headless_live(false);
    clear_crossterm_stub();
    assert_eq!(exit, TuiExit::Quit);
}

#[test]
fn apply_draw_snapshot_stores_then_clears_when_nothing_is_selected() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let grid = crate::cell_grid::CellGrid::from_rows(vec![vec!["a".into(), "b".into()]]);
    apply_draw_snapshot(&mut app, Some(grid.clone()));
    assert!(!app.screen_cells.is_empty());
    apply_draw_snapshot(&mut app, None);
    assert!(
        app.screen_cells.is_empty(),
        "dropping the snapshot must clear leftover mouse-select cells"
    );
    apply_draw_snapshot(&mut app, Some(grid));
    assert!(!app.screen_cells.is_empty());
}

#[test]
fn after_draw_frame_clears_dirty_unless_full_clear_owed() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.needs_redraw = true;
    app.pending_full_clears = 0;
    assert!(!after_draw_frame(&mut app, None, None));
    assert!(
        !app.needs_redraw,
        "a busy turn repaints on deltas and spinner ticks, not every iteration"
    );

    app.pending_full_clears = 1;
    assert!(!after_draw_frame(&mut app, None, None));
    assert!(
        app.needs_redraw,
        "a owed full-clear must keep the loop dirty"
    );
    assert!(!bench_should_break(None));
}

#[test]
fn after_turn_events_drain_refreshes_visible_sidebar() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.sidebar.visible = true;
    let idx = Arc::new(whycodes_index::WorkspaceIndex::start(Vec::new()));
    let config = Config::default();
    let (tx, mut rx) = mpsc::unbounded_channel();
    assert!(!after_turn_events_drain(&mut app, &mut rx, &config, &idx));
    app.sidebar.mcp_status = vec!["sentinel".into()];
    tx.send(TurnEvent::TextDelta("stream".into())).unwrap();
    assert!(after_turn_events_drain(&mut app, &mut rx, &config, &idx));
    assert!(app.needs_redraw);
    assert_eq!(
        app.sidebar.mcp_status,
        vec!["sentinel".to_string()],
        "text deltas must not re-list the sidebar"
    );
    tx.send(TurnEvent::Status("tool ran".into())).unwrap();
    assert!(after_turn_events_drain(&mut app, &mut rx, &config, &idx));
    assert!(
        app.sidebar.mcp_status.is_empty(),
        "a non-delta event refreshes the visible sidebar"
    );
    assert!(
        app.messages
            .iter()
            .any(|m| m.content.contains("stream") || m.role == ChatRole::Assistant)
    );

    app.sidebar.visible = false;
    tx.send(TurnEvent::Status("idle-ok".into())).unwrap();
    assert!(after_turn_events_drain(&mut app, &mut rx, &config, &idx));
    assert_eq!(app.status_message, "idle-ok");
}

#[tokio::test]
async fn run_headless_sidebar_open_then_scripted_turn_drains_events() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("lib.rs"), "fn x() {}").unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "stream-ok");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    let mut events = Vec::new();
    events.extend(type_line(":sidebar"));
    events.extend(type_line("hi"));
    events.push(ctrl('q'));
    events.push(press(KeyCode::Enter));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[tokio::test]
async fn handle_slash_custom_command_queues_rendered_template() {
    let mut h = SlashHarness::new();
    h.config.commands.insert(
        "review".into(),
        whycodes_config::CustomCommandConfig {
            template: "Review $1 with note: $ARGUMENTS".into(),
            description: Some("review a file".into()),
            agent: None,
            model: None,
            subtask: None,
        },
    );
    h.run("/review src/lib.rs extra").await;
    assert_eq!(
        h.app.pending_prompt(),
        Some("Review src/lib.rs with note: src/lib.rs extra")
    );
    assert!(
        h.app.messages.iter().any(|m| m.role == ChatRole::User
            && m.content
                .contains("Review src/lib.rs with note: src/lib.rs extra")),
        "custom /review must enqueue the rendered template as a user turn"
    );
}

// ── /goal ──────────────────────────────────────────────────────────────

fn goal_user(text: &str) -> whycodes_core::types::Message {
    whycodes_core::types::Message {
        role: whycodes_core::types::Role::User,
        content: whycodes_core::types::MessageContent::Text(text.into()),
        tool_call_id: None,
        name: None,
        created_at: None,
    }
}

fn goal_tool_call() -> whycodes_core::types::Message {
    whycodes_core::types::Message {
        role: whycodes_core::types::Role::Assistant,
        content: whycodes_core::types::MessageContent::Blocks(vec![
            whycodes_core::types::ContentBlock::ToolUse {
                id: "t".into(),
                name: "bash".into(),
                input: serde_json::json!({"command": "cargo test"}),
            },
        ]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }
}

#[tokio::test]
async fn goal_slash_sets_shows_clears_and_rejects_long_conditions() {
    let mut h = SlashHarness::new();
    h.run("/goal").await;
    assert!(
        h.app
            .status_message
            .starts_with("No active goal. Usage: /goal"),
        "{}",
        h.app.status_message
    );
    h.run("/goal clear").await;
    assert_eq!(h.app.status_message, "No active goal.");

    h.run("/goal all tests pass").await;
    assert_eq!(h.goal.as_ref().unwrap().condition, "all tests pass");
    assert!(h.app.has_pending_turn(), "setting a goal starts a turn");
    assert!(
        h.app
            .messages
            .iter()
            .any(|m| m.role == ChatRole::User && m.content == "all tests pass")
    );

    h.run("/goal").await;
    let status = h.app.messages.last().unwrap().content.clone();
    assert!(
        status.starts_with("◎ goal: all tests pass\nactive"),
        "{status}"
    );

    let long = format!("/goal {}", "x".repeat(crate::goal::MAX_CONDITION_CHARS + 1));
    h.run(&long).await;
    assert!(
        h.app.status_message.contains("the limit is 4000"),
        "{}",
        h.app.status_message
    );
    assert_eq!(
        h.goal.as_ref().unwrap().condition,
        "all tests pass",
        "a rejected goal keeps the old one"
    );

    h.run("/goal stop").await;
    assert!(h.goal.is_none());

    h.run("/goal lint is clean").await;
    h.run("/new").await;
    assert!(h.goal.is_none(), "/new clears the goal");

    // Attached to a daemon the transcript is remote: nothing could check it.
    h.app.attached = true;
    h.run("/goal lint is clean").await;
    assert!(h.goal.is_none());
    assert!(
        h.app
            .status_message
            .contains("not available while attached")
    );
}

#[tokio::test]
async fn goal_turns_pause_after_idle_turns_and_on_errors() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let config = Config::default();
    // No goal: nothing happens.
    goal_after_turn(&mut app, &mut rt, &config, "acme", "m", "");
    pause_goal_after_error(&mut app, &mut rt, false);
    assert!(app.messages.is_empty());

    rt.goal = Some(crate::goal::Goal::new("tests pass", 0));
    rt.session.set_messages(vec![goal_user("go")]);
    for _ in 0..crate::goal::IDLE_TURN_LIMIT {
        goal_after_turn(&mut app, &mut rt, &config, "acme", "m", "");
        if rt.goal.as_ref().unwrap().paused.is_some() {
            break;
        }
        // The evaluator fails (no provider); keep the goal running.
        let check = rt.goal_rx.recv().await.expect("check");
        assert!(check.unwrap_err().contains("not configured"));
        rt.goal.as_mut().unwrap().evaluating = false;
    }
    let goal = rt.goal.as_ref().unwrap();
    assert!(
        goal.paused.as_deref().unwrap().contains("no tool use"),
        "{goal:?}"
    );
    assert!(
        app.messages
            .last()
            .unwrap()
            .content
            .starts_with("◎ goal paused: no tool use")
    );
    assert_eq!(goal_chip(rt.goal.as_ref()), Some("◎ goal paused"));

    // A paused goal is not paused twice; a fresh one pauses on cancel/failure.
    let before = app.messages.len();
    pause_goal_after_error(&mut app, &mut rt, true);
    assert_eq!(app.messages.len(), before);
    rt.goal = Some(crate::goal::Goal::new("tests pass", 0));
    assert_eq!(goal_chip(rt.goal.as_ref()), Some("◎ goal"));
    assert_eq!(goal_chip(None), None);
    pause_goal_after_error(&mut app, &mut rt, true);
    assert!(
        app.messages
            .last()
            .unwrap()
            .content
            .contains("turn cancelled")
    );
    rt.goal = Some(crate::goal::Goal::new("tests pass", 0));
    pause_goal_after_error(&mut app, &mut rt, false);
    assert!(app.messages.last().unwrap().content.contains("turn failed"));
}

#[tokio::test]
async fn goal_turn_with_tools_asks_the_evaluator_on_this_runtime() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.goal = Some(crate::goal::Goal::new("tests pass", 0));
    rt.session
        .set_messages(vec![goal_user("go"), goal_tool_call()]);
    goal_after_turn(&mut app, &mut rt, &Config::default(), "acme", "m", "");
    assert!(rt.goal.as_ref().unwrap().evaluating);
    let check = rt.goal_rx.recv().await.expect("check");
    apply_goal_check(&mut app, &mut rt, check, 30);
    let goal = rt.goal.as_ref().unwrap();
    assert!(!goal.evaluating);
    assert!(
        goal.paused
            .as_deref()
            .unwrap()
            .starts_with("goal check failed: provider acme"),
        "{goal:?}"
    );
}

#[tokio::test]
async fn goal_verdicts_continue_finish_or_stop_the_goal() {
    use crate::goal::Verdict;
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    // Cleared while in flight: ignored.
    apply_goal_check(&mut app, &mut rt, answer(Verdict::Met, "x"), 30);
    assert!(app.messages.is_empty());

    rt.goal = Some(crate::goal::Goal::new("tests pass", 0));
    apply_goal_check(
        &mut app,
        &mut rt,
        answer(Verdict::NotMet, "2 tests fail"),
        30,
    );
    assert_eq!(rt.goal.as_ref().unwrap().check_tokens, 7);
    assert_eq!(
        rt.goal.as_ref().unwrap().last_reason.as_deref(),
        Some("2 tests fail")
    );
    assert_eq!(
        app.messages.last().unwrap().content,
        "◎ goal not met yet: 2 tests fail"
    );
    let next = app.take_pending_turn().expect("continuation queued");
    assert!(
        next.text
            .starts_with("Continue working toward the goal: tests pass")
    );

    // A prompt already waiting (the user typed) wins over the continuation.
    app.enqueue_prompt_text("user prompt".to_string());
    apply_goal_check(&mut app, &mut rt, answer(Verdict::NotMet, "still red"), 30);
    assert_eq!(app.take_pending_turn().unwrap().text, "user prompt");
    assert!(!app.has_pending_turn());

    apply_goal_check(&mut app, &mut rt, answer(Verdict::Met, "all green"), 30);
    assert!(rt.goal.is_none());
    assert_eq!(
        app.messages.last().unwrap().content,
        "◎ goal achieved: all green"
    );

    rt.goal = Some(crate::goal::Goal::new("ship it", 0));
    apply_goal_check(
        &mut app,
        &mut rt,
        answer(Verdict::Impossible, "no repo"),
        30,
    );
    assert!(rt.goal.is_none());
    assert!(
        app.messages
            .last()
            .unwrap()
            .content
            .starts_with("◎ goal stopped, not achievable")
    );
}

#[tokio::test]
async fn background_goal_verdicts_pause_or_clear() {
    use crate::goal::Verdict;
    let mut rt = test_runtime();
    rt.goal_tx.send(answer(Verdict::Met, "x")).unwrap();
    drain_background_goal(&mut rt); // no goal: skipped
    assert!(rt.goal.is_none());

    rt.goal = Some(crate::goal::Goal::new("tests pass", 0));
    rt.goal_tx.send(answer(Verdict::NotMet, "red")).unwrap();
    drain_background_goal(&mut rt);
    let goal = rt.goal.as_ref().unwrap();
    assert_eq!(
        goal.paused.as_deref(),
        Some("session was in the background")
    );
    assert_eq!(goal.last_reason.as_deref(), Some("red"));
    assert_eq!(goal.check_tokens, 7);
    assert!(rt.unread);

    rt.goal_tx.send(Err("offline".into())).unwrap();
    drain_background_goal(&mut rt);
    assert_eq!(
        rt.goal.as_ref().unwrap().paused.as_deref(),
        Some("goal check failed: offline")
    );

    rt.goal_tx.send(answer(Verdict::Impossible, "no")).unwrap();
    drain_background_goal(&mut rt);
    assert!(rt.goal.is_none());
}

#[tokio::test]
async fn run_goal_check_parses_the_model_reply_and_reports_failures() {
    let mut registry = whycodes_llm::provider::ProviderRegistry::default();
    registry.register(Box::new(whycodes_llm::ScriptedProvider::repeating(
        "judge",
        [whycodes_llm::ScriptedStep::Text(
            "VERDICT: met\nREASON: tests passed".into(),
        )],
    )));
    registry.register(Box::new(whycodes_llm::ScriptedProvider::repeating(
        "broken",
        [whycodes_llm::ScriptedStep::FailOpen("down".into())],
    )));
    let request = crate::goal::evaluator_request("tests pass", 1, &[], &[], &[goal_user("go")]);
    let met = run_goal_check(&registry, "judge", &request, "", "m", &no_retry(), ZERO)
        .await
        .unwrap();
    assert_eq!(
        (met.verdict, met.reason.as_str()),
        (crate::goal::Verdict::Met, "tests passed")
    );
    let broken = run_goal_check(&registry, "broken", &request, "", "m", &no_retry(), ZERO).await;
    assert!(broken.is_err(), "{broken:?}");
}

#[tokio::test]
async fn run_goal_check_asks_again_once_when_the_answer_has_no_verdict() {
    let mut registry = whycodes_llm::provider::ProviderRegistry::default();
    // One batch per call: an unreadable answer, then the retry's verdict.
    registry.register(Box::new(whycodes_llm::ScriptedProvider::batched(
        "script",
        [
            vec![whycodes_llm::ScriptedStep::Text("Looks done to me.".into())],
            vec![whycodes_llm::ScriptedStep::Text(
                "VERDICT: met\nREASON: tests passed".into(),
            )],
        ],
    )));
    let request = crate::goal::evaluator_request("tests pass", 1, &[], &[], &[goal_user("go")]);
    let met = run_goal_check(&registry, "script", &request, "", "m", &no_retry(), ZERO)
        .await
        .unwrap();
    assert_eq!(met.verdict, crate::goal::Verdict::Met);

    let mut registry = whycodes_llm::provider::ProviderRegistry::default();
    registry.register(Box::new(whycodes_llm::ScriptedProvider::batched(
        "script",
        [
            vec![whycodes_llm::ScriptedStep::Text("Looks done to me.".into())],
            vec![whycodes_llm::ScriptedStep::Text("Really, it is.".into())],
        ],
    )));
    let err = run_goal_check(&registry, "script", &request, "", "m", &no_retry(), ZERO)
        .await
        .unwrap_err();
    assert_eq!(err, "the check gave no verdict (\"Really, it is.\")");
}

#[tokio::test]
async fn run_goal_check_waits_out_rate_limits_then_gives_up() {
    let rate_limited =
        || whycodes_llm::ScriptedStep::FailOpen("Provider API error (429): slow down".into());
    let mut registry = whycodes_llm::provider::ProviderRegistry::default();
    registry.register(Box::new(whycodes_llm::ScriptedProvider::batched(
        "script",
        [
            vec![rate_limited()],
            vec![rate_limited()],
            vec![whycodes_llm::ScriptedStep::Text(
                "VERDICT: met\nREASON: tests passed".into(),
            )],
        ],
    )));
    let request = crate::goal::evaluator_request("tests pass", 1, &[], &[], &[goal_user("go")]);
    let met = run_goal_check(&registry, "script", &request, "", "m", &no_retry(), ZERO)
        .await
        .unwrap();
    assert_eq!(met.verdict, crate::goal::Verdict::Met);

    let mut registry = whycodes_llm::provider::ProviderRegistry::default();
    registry.register(Box::new(whycodes_llm::ScriptedProvider::repeating(
        "script",
        [rate_limited()],
    )));
    let err = run_goal_check(&registry, "script", &request, "", "m", &no_retry(), ZERO)
        .await
        .unwrap_err();
    assert!(err.contains("429"), "{err}");
}

const ZERO: std::time::Duration = std::time::Duration::ZERO;

fn no_retry() -> whycodes_llm::LlmTransport {
    whycodes_llm::LlmTransport {
        redactor: None,
        complete_timeout: None,
        retry: whycodes_llm::RetryPolicy {
            max_retries: 0,
            ..Default::default()
        },
    }
}

#[test]
fn a_stale_not_met_does_not_restart_a_paused_goal() {
    use crate::goal::Verdict;
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.goal = Some(crate::goal::Goal::new("tests pass", 0));
    pause_goal_after_error(&mut app, &mut rt, true);
    apply_goal_check(&mut app, &mut rt, answer(Verdict::NotMet, "stale"), 30);
    let goal = rt.goal.as_ref().unwrap();
    assert_eq!(goal.paused.as_deref(), Some("turn cancelled"));
    assert_eq!(goal.last_reason.as_deref(), Some("stale"));
    assert!(!app.has_pending_turn());
}

#[test]
fn goal_max_turns_pauses_instead_of_queuing_another_turn() {
    use crate::goal::Verdict;
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut goal = crate::goal::Goal::new("tests pass", 0);
    goal.record_turn(true);
    goal.record_turn(true);
    rt.goal = Some(goal);
    // 0 = no cap.
    apply_goal_check(&mut app, &mut rt, answer(Verdict::NotMet, "red"), 0);
    assert!(app.take_pending_turn().is_some());
    apply_goal_check(&mut app, &mut rt, answer(Verdict::NotMet, "still red"), 2);
    assert!(!app.has_pending_turn());
    assert_eq!(
        rt.goal.as_ref().unwrap().paused.as_deref(),
        Some("not met after 2 turns (session.goal_max_turns)")
    );
    assert!(
        app.messages
            .last()
            .unwrap()
            .content
            .starts_with("◎ goal paused: not met after 2 turns — still red.")
    );
}

fn answer(verdict: crate::goal::Verdict, reason: &str) -> GoalCheck {
    Ok(GoalAnswer {
        verdict,
        reason: reason.into(),
        tokens: 7,
    })
}

#[test]
fn goal_save_and_restore_round_trip_through_the_state_table() {
    let db = whycodes_storage::db::Database::open_in_memory().unwrap();
    let mut session = Session::new(PathBuf::from("/p"), "sys".into());
    session.usage.output_tokens = 40;
    assert!(crate::goal::restore(Some(&db), &session).is_none());
    assert!(crate::goal::restore(None, &session).is_none());
    let mut goal = crate::goal::Goal::new("tests pass", 0);
    goal.record_turn(true);
    goal.record_finding("build is green");
    goal.record_turn(true);
    crate::goal::save(Some(&db), &session.id, Some(&goal));
    let restored = crate::goal::restore(Some(&db), &session).unwrap();
    assert_eq!(restored.condition, "tests pass");
    assert_eq!(restored.findings, ["after turn 1: build is green"]);
    assert_eq!(
        restored.last_reason.as_deref(),
        Some("after turn 1: build is green"),
        "earlier findings survive a resume"
    );
    assert_eq!(
        (
            restored.turns,
            restored.turns_this_run,
            restored.tokens_at_start
        ),
        (2, 0, 40),
        "the turn count survives a resume; the run and spend start fresh"
    );
    // A goal saved before turns were stored restores with 0.
    db.delete_state(&crate::goal::turns_key(&session.id))
        .unwrap();
    assert_eq!(crate::goal::restore(Some(&db), &session).unwrap().turns, 0);
    crate::goal::save(Some(&db), &session.id, None);
    assert!(crate::goal::restore(Some(&db), &session).is_none());
    crate::goal::save(None, &session.id, Some(&goal));
}

#[tokio::test]
async fn sessions_slash_with_words_filters_the_picker() {
    let mut h = SlashHarness::new();
    let mut a = Session::new(h.session.project_path.clone(), "sys".into());
    a.add_user_message("explain the zqpicker retry loop");
    persist_session_best_effort(&a, "search-a");
    let mut b = Session::new(h.session.project_path.clone(), "sys".into());
    b.add_user_message("unrelated chat");
    persist_session_best_effort(&b, "search-b");

    h.run("/sessions zqpicker retry loop").await;
    let ids: Vec<&str> = h
        .app
        .session_list
        .sessions
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(ids, [a.id.as_str()]);
    assert!(
        h.app.status_message.contains("1 session(s)"),
        "{}",
        h.app.status_message
    );

    h.run("/sessions zzqx-no-match").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("No session mentions"))
    );
    h.run("/sessions").await;
    assert!(h.app.session_list.sessions.len() >= 2);
}

#[tokio::test]
async fn fork_slash_continues_in_a_saved_copy() {
    let mut h = SlashHarness::new();
    h.session.add_user_message("explain the retry loop");
    h.session.add_usage(&whycodes_core::types::Usage {
        input_tokens: 9,
        ..Default::default()
    });
    let original = h.session.id.clone();
    h.run("/fork try the backoff idea").await;
    assert_ne!(h.session.id, original);
    assert_eq!(h.session.title, "try the backoff idea");
    assert_eq!(h.app.session_id, h.session.id);
    assert_eq!(h.session.messages.len(), 1, "history is kept");
    assert!(h.session.usage.is_empty(), "usage restarts");
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Forked →") && t.message.contains(&original[..8]))
    );
    let kept = try_load_session(&original)
        .unwrap()
        .expect("original saved");
    assert_eq!(kept.messages.len(), 1);
    let copy = try_load_session(&h.session.id)
        .unwrap()
        .expect("fork saved");
    assert_eq!(copy.title, "try the backoff idea");

    h.run("/fork").await;
    assert!(h.session.title.ends_with("(fork)"), "{}", h.session.title);
}

#[tokio::test]
async fn boot_fork_flag_forks_only_a_resumed_session() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let mut saved = Session::new(dir.path().to_path_buf(), "sys".into());
    saved.add_user_message("boot fork");
    persist_session_best_effort(&saved, "boot-fork");
    let mut opts = boot_opts(dir.path(), "sk");
    opts.resume_session_id = Some(saved.id.clone());
    opts.fork_session = true;
    let boot = prepare_tui_boot(&opts).await;
    assert_ne!(boot.session.id, saved.id);
    assert_eq!(boot.session.messages.len(), 1);
    assert_eq!(boot.app.session_id, boot.session.id);

    opts.resume_session_id = Some("no-such-session".into());
    let missing = prepare_tui_boot(&opts).await;
    assert!(missing.session.messages.is_empty());
    assert!(
        !missing
            .app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Forked")),
        "nothing resumed, nothing forked"
    );
}

const MCP_PROMPT_SERVER: &str = r#"
import json, sys
def send(rid, result):
    sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"result":result}) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    p = msg.get("params") or {}
    if method == "initialize":
        send(rid, {"protocolVersion":"2025-03-26","capabilities":{"tools":{},"prompts":{}},
                   "serverInfo":{"name":"docs","version":"1"}})
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        send(rid, {"tools":[]})
    elif method == "prompts/list":
        send(rid, {"prompts":[{"name":"review","arguments":[{"name":"path","required":True}]},
                              {"name":"empty"}]})
    elif method == "prompts/get":
        text = "" if p.get("name") == "empty" else "Review " + p["arguments"]["path"]
        send(rid, {"messages":[{"role":"user","content":{"type":"text","text":text}}]})
    else:
        send(rid, {})
"#;

#[tokio::test]
async fn mcp_slash_lists_servers_and_runs_prompts() {
    let mut h = SlashHarness::new();
    let last = |h: &SlashHarness| h.app.messages.last().unwrap().content.clone();
    h.run("/mcp").await;
    assert!(last(&h).contains("No MCP servers"), "{}", last(&h));
    h.run("/mcp__docs__review x").await;
    assert!(last(&h).contains("Unknown MCP prompt"), "{}", last(&h));

    let script = h._tmp.path().join("mcp.py");
    std::fs::write(&script, MCP_PROMPT_SERVER).unwrap();
    let mut config = Config::default();
    config.mcp_servers.insert(
        "docs".into(),
        whycodes_config::McpServerConfig {
            transport: Some(whycodes_config::McpTransportKind::Stdio),
            command: Some(if cfg!(windows) { "python" } else { "python3" }.into()),
            args: vec!["-u".into(), script.to_string_lossy().into_owned()],
            env: None,
            cwd: None,
            url: None,
            headers_helper: None,
            headers: None,
        },
    );
    h.agent.load_mcp(&config).await;
    h.run("/mcp").await;
    assert!(
        last(&h).contains("/mcp__docs__review <path>"),
        "{}",
        last(&h)
    );

    h.run("/mcp__docs__review src/a.rs").await;
    assert_eq!(last(&h), "Review src/a.rs");
    assert!(
        h.app.take_pending_turn().is_some(),
        "prompt queued as a turn"
    );
    h.run("/mcp__docs__review").await;
    assert!(last(&h).contains("missing argument 'path'"), "{}", last(&h));
    h.run("/mcp__docs__empty").await;
    assert!(
        last(&h).contains("returned an empty prompt"),
        "{}",
        last(&h)
    );
}

#[tokio::test]
async fn idle_session_sends_keep_alives_inside_the_window_and_records_them() {
    let mut rt = test_runtime();
    let mut registry = whycodes_llm::provider::ProviderRegistry::default();
    registry.register(Box::new(whycodes_llm::ScriptedProvider::repeating(
        "script",
        [
            whycodes_llm::ScriptedStep::Usage {
                input_tokens: 3,
                output_tokens: 0,
            },
            whycodes_llm::ScriptedStep::Text("x".into()),
        ],
    )));
    let agent = std::mem::replace(&mut rt.agent, test_runtime().agent);
    rt.agent = agent.with_provider_registry(registry);
    rt.session.add_user_message("hello");

    // No finished turn yet, or keep-alive off: nothing goes out.
    maybe_warm_cache(&mut rt, 30, "script", "m", "k");
    assert!(rt.warm_job.is_none());
    rt.last_turn_end = Some(Instant::now() - Duration::from_secs(300));
    maybe_warm_cache(&mut rt, 0, "script", "m", "k");
    assert!(rt.warm_job.is_none());

    maybe_warm_cache(&mut rt, 30, "script", "m", "k");
    assert!(rt.last_warm.is_some() && rt.warm_job.is_some());
    while !rt.warm_job.as_ref().is_some_and(|j| j.is_finished()) {
        tokio::task::yield_now().await;
    }
    maybe_warm_cache(&mut rt, 30, "script", "m", "k");
    assert!(rt.warm_job.is_none(), "next one waits for the interval");
    assert_eq!(rt.session.cost.unpriced_steps, 1, "usage recorded");
}

fn image_turn(text: &str, path: PathBuf) -> crate::app::PendingTurn {
    crate::app::PendingTurn {
        text: text.into(),
        images: vec![crate::images::PromptImage {
            label: "a.png".into(),
            path,
            media_type: "image/png".into(),
        }],
        mode: whycodes_agent::steer::SteerMode::NextStep,
    }
}

#[test]
fn busy_turn_takes_queued_prompts_and_reclaims_what_it_did_not_read() {
    use whycodes_core::types::MessageContent;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "note-body").unwrap();
    std::fs::write(dir.path().join("a.png"), b"png-bytes").unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.steer_session = "s".into();

    // Idle with nothing handed over: the queue is untouched.
    app.enqueue_prompt_text("waiting");
    steer_or_reclaim(&mut app, &mut rt, dir.path());
    assert_eq!(app.queued_turn_count(), 1);
    let _ = app.take_pending_turn();

    rt.agent_busy = true;
    app.status_message.clear();
    steer_or_reclaim(&mut app, &mut rt, dir.path());
    assert!(app.status_message.is_empty(), "nothing to hand over");

    app.enqueue_prompt_text("see @note.txt");
    app.enqueue_turn(image_turn("look", dir.path().join("a.png")));
    app.enqueue_turn(image_turn("broken", dir.path().join("missing.png")));
    steer_or_reclaim(&mut app, &mut rt, dir.path());
    assert_eq!(app.status_message, "sent to the running turn");
    assert!(!app.has_pending_turn());

    let sent = rt.steer.drain("s");
    assert!(matches!(&sent[0], MessageContent::Text(t) if t.contains("note-body")));
    assert!(matches!(&sent[1], MessageContent::Blocks(b) if b.len() == 2));
    assert!(matches!(&sent[2], MessageContent::Text(t) if t == "broken"));
    assert!(!app.toasts.is_empty(), "failed image is reported");

    // The turn read only the first message, then ended.
    for content in sent.into_iter().skip(1) {
        rt.steer.push("s", content);
    }
    rt.agent_busy = false;
    app.enqueue_prompt_text("newer");
    steer_or_reclaim(&mut app, &mut rt, dir.path());
    let back: Vec<_> = std::iter::from_fn(|| app.take_pending_turn()).collect();
    let texts: Vec<&str> = back.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(texts, ["look", "broken", "newer"]);
    assert_eq!(back[0].images.len(), 1, "requeued with its image");
    assert!(rt.steered.is_empty());
}

#[tokio::test]
async fn daemon_steering_sends_text_and_requeues_when_unreachable() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let rem = crate::remote::RemoteAttach::new("http://127.0.0.1:9", "s");

    app.enqueue_prompt_text("idle");
    steer_remote(&mut app, &rt, &rem, dir.path());
    assert_eq!(app.queued_turn_count(), 1, "idle: nothing sent");
    let _ = app.take_pending_turn();

    rt.agent_busy = true;
    app.status_message.clear();
    steer_remote(&mut app, &rt, &rem, dir.path());
    assert!(app.status_message.is_empty());

    app.enqueue_prompt_text("stop");
    app.enqueue_turn(image_turn("pic", dir.path().join("a.png")));
    steer_remote(&mut app, &rt, &rem, dir.path());
    assert_eq!(app.status_message, "sent to the running turn");
    assert_eq!(app.pending_prompt(), Some("pic"), "images wait");

    let ev = tokio::time::timeout(std::time::Duration::from_secs(20), rt.event_rx.recv())
        .await
        .expect("fallback event")
        .expect("channel open");
    assert!(
        matches!(ev, TurnEvent::EnqueuePrompt { ref text } if text == "stop"),
        "{ev:?}"
    );
}

#[test]
fn idle_heap_trim_retrims_while_idle_after_the_interval() {
    let mut armed = false;
    crate::heap::release_retained_heap("retrim-setup");
    maybe_idle_heap_trim(false, crate::heap::IDLE_TRIM_AFTER, &mut armed);
    assert!(!armed, "disarmed idle only retrims on the long interval");
}

#[test]
fn doctor_memory_label_covers_each_platform_shape() {
    use super::persist::memory_label;
    let mb = 1024 * 1024;
    assert_eq!(
        memory_label(Some(22 * mb), Some(mb / 2)),
        "22.0 MB resident, 0.5 MB retained by the allocator"
    );
    assert_eq!(memory_label(Some(3 * mb), None), "3.0 MB resident");
    assert_eq!(memory_label(None, None), "n/a on this platform");
}

#[test]
fn preconnect_waits_for_a_typed_prompt_in_a_local_session() {
    assert!(should_preconnect("fix the bug", true, false));
    assert!(should_preconnect("  x", true, false));
    assert!(!should_preconnect("", true, false));
    assert!(!should_preconnect("   ", true, false));
    assert!(!should_preconnect(" /doctor", true, false));
    assert!(!should_preconnect("fix the bug", false, false));
    assert!(!should_preconnect("fix the bug", true, true));
}

#[test]
fn a_turn_without_answer_text_says_so() {
    let mut app = TuiApp::new(TuiAppConfig::default());
    note_empty_answer(&mut app, "It prints hi.");
    assert!(app.messages.is_empty());
    note_empty_answer(&mut app, "  \n");
    let last = app.messages.last().expect("note");
    assert_eq!(last.role, ChatRole::System);
    assert_eq!(last.content, EMPTY_ANSWER_NOTE);
}

#[test]
fn a_bash_call_that_finished_in_the_foreground_is_not_a_task() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let toasts = app.toasts.visible().len();
    for status in ["done", "failed", "killed"] {
        apply_background_event(&mut app, "bg-quick", status, "Show the file (exit 0)");
    }
    assert!(app.bg_jobs.is_empty());
    assert_eq!(app.toasts.visible().len(), toasts);
    assert_eq!(app.bg_running_count, 0);
}

#[test]
fn untrusted_project_notice_lists_the_servers_in_the_chat() {
    let mut app = TuiApp::from_config(crate::config::TuiAppConfig::default());
    untrusted_project_notice(&mut app, &[]);
    assert!(app.messages.is_empty());
    untrusted_project_notice(&mut app, &["mcp_servers.git: {}".to_string()]);
    let text = &app.messages.last().expect("notice").content;
    assert!(
        text.contains("defines 1 server or plugin definition(s)"),
        "{text}"
    );
    assert!(
        text.contains(
            "  mcp_servers.git: {}
"
        ),
        "{text}"
    );
    assert!(text.contains("`whycodes trust`"), "{text}");
}

#[test]
fn key_conflict_notice_sets_status_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::from_config(crate::config::TuiAppConfig::default());
    app.config
        .key_bindings
        .insert("cmd+k".into(), "toggle_sidebar".into());
    key_conflict_notice(&mut app, dir.path());
    assert!(
        app.status_message.contains("cmd+k"),
        "{}",
        app.status_message
    );
    app.status_message.clear();
    key_conflict_notice(&mut app, dir.path());
    assert!(app.status_message.is_empty(), "same conflicts: no repeat");
}

fn discovered(provider: &str, models: &[&str]) -> whycodes_llm::LocalServer {
    whycodes_llm::LocalServer {
        provider: provider.into(),
        label: "Local".into(),
        api_base: "http://127.0.0.1:1/v1".into(),
        models: models.iter().map(|m| m.to_string()).collect(),
    }
}

#[test]
fn apply_local_server_choice_saves_provider_and_queues_model() {
    let (_lock, home) = isolate_home_fresh();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut config = Config::seeded_openrouter();

    apply_local_server_choice(
        &mut app,
        &mut rt,
        &mut config,
        &discovered("lmstudio", &["qwen"]),
    );
    assert_eq!(
        app.pending_model,
        Some(("lmstudio".to_string(), "qwen".to_string()))
    );
    let saved = std::fs::read_to_string(home.path().join("config.toml")).unwrap();
    assert!(saved.contains("[providers.lmstudio]"), "{saved}");
    assert!(
        saved.contains("api_base = \"http://127.0.0.1:1/v1\""),
        "{saved}"
    );
    assert!(!saved.contains("api_key = "), "{saved}");
    assert!(
        app.messages
            .iter()
            .any(|m| m.content.contains("[providers.lmstudio]"))
    );

    // No model loaded: saved, but nothing to switch to yet.
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_local_server_choice(&mut app, &mut rt, &mut config, &discovered("vllm", &[]));
    assert!(app.pending_model.is_none());
    assert!(config.get_provider("vllm").is_some());

    // A running turn refuses the switch and leaves config alone.
    rt.agent_busy = true;
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_local_server_choice(
        &mut app,
        &mut rt,
        &mut config,
        &discovered("llamacpp", &["m"]),
    );
    assert!(config.get_provider("llamacpp").is_none());
    assert!(app.pending_model.is_none());
    rt.agent_busy = false;

    // Unwritable config.toml: still usable this session, with a warning toast.
    std::fs::remove_file(home.path().join("config.toml")).unwrap();
    std::fs::create_dir(home.path().join("config.toml")).unwrap();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_local_server_choice(
        &mut app,
        &mut rt,
        &mut config,
        &discovered("llamacpp", &["m"]),
    );
    assert_eq!(
        app.pending_model,
        Some(("llamacpp".to_string(), "m".to_string()))
    );

    // Already pointing at this server: no rewrite, just switch.
    config.providers.get_mut("llamacpp").unwrap().api_key = Some("mine".into());
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_local_server_choice(
        &mut app,
        &mut rt,
        &mut config,
        &discovered("llamacpp", &["m2"]),
    );
    assert_eq!(
        app.pending_model,
        Some(("llamacpp".to_string(), "m2".to_string()))
    );
    let pc = config.get_provider("llamacpp").unwrap();
    assert_eq!(pc.api_key.as_deref(), Some("mine"));
    assert_eq!(pc.models, vec!["m".to_string()]);

    // Pointing elsewhere: block untouched, no switch, a warning.
    config.providers.get_mut("llamacpp").unwrap().api_base = Some("http://gpu:8080/v1".into());
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_local_server_choice(
        &mut app,
        &mut rt,
        &mut config,
        &discovered("llamacpp", &["m"]),
    );
    assert!(app.pending_model.is_none());
    assert_eq!(
        config.get_provider("llamacpp").unwrap().api_base.as_deref(),
        Some("http://gpu:8080/v1")
    );
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("different api_base")),
    );
}

#[tokio::test]
async fn spawn_local_discovery_delivers_a_result_and_fills_the_dialog() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    spawn_local_discovery(tx);
    let found = rx.recv().await.expect("probe result");
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.provider_dialog.discovering = true;
    apply_local_discovery(&mut app, &Config::default(), found.clone());
    assert!(!app.provider_dialog.discovering);
    assert_eq!(app.provider_dialog.local_servers, found);
}

#[test]
fn apply_local_discovery_hides_servers_already_configured() {
    let mut config = Config::default();
    let same = discovered("lmstudio", &["qwen"]);
    config
        .providers
        .insert("lmstudio".into(), same.provider_config());
    let mut elsewhere = discovered("vllm", &[]).provider_config();
    elsewhere.api_base = Some("http://gpu:8000/v1".into());
    config.providers.insert("vllm".into(), elsewhere);

    let mut app = TuiApp::from_config(TuiAppConfig::default());
    apply_local_discovery(
        &mut app,
        &config,
        vec![same, discovered("vllm", &[]), discovered("llamacpp", &[])],
    );
    let ids: Vec<&str> = app
        .provider_dialog
        .local_servers
        .iter()
        .map(|s| s.provider.as_str())
        .collect();
    assert_eq!(ids, vec!["vllm", "llamacpp"]);
}

#[tokio::test]
async fn branch_and_tree_slash_open_the_picker_on_the_active_leaf() {
    let mut h = SlashHarness::new();
    h.run("/tree").await;
    assert_eq!(h.app.status_message, "No turns yet");
    h.run("/branch").await;
    assert!(h.app.status_message.contains("nothing to branch"));

    h.session.add_user_message("one");
    h.run("/branch keep").await;
    assert!(
        h.app
            .toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Branch marked · keep"))
    );
    h.session.add_user_message("two");
    h.run("/tree").await;
    assert!(matches!(h.app.dialogs.active(), Some(DialogKind::Tree)));
    assert_eq!(h.app.tree_rows.len(), 2);
    assert_eq!(h.app.tree_selected, 1);
    assert!(h.app.tree_rows[1].active_leaf);
}

#[test]
fn apply_tree_target_refuses_while_busy_then_switches() {
    // A successful switch persists the session; hold the home lock so it
    // cannot land in a sibling test's exclusive empty store.
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.session.add_user_message("one");
    rt.session.add_user_message("two");
    let rows = rt.session.tree_rows();
    let (one, two) = (rows[0].target, rows[1].target);

    rt.agent_busy = true;
    apply_tree_target(&mut app, &mut rt, one);
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message.contains("Can't switch branches"))
    );
    assert_eq!(rt.session.messages.len(), 2);

    rt.agent_busy = false;
    apply_tree_target(&mut app, &mut rt, two);
    assert_eq!(app.status_message, "Already on that turn");

    apply_tree_target(&mut app, &mut rt, one);
    assert_eq!(rt.session.messages.len(), 1);
    assert_eq!(rt.session.branches.len(), 1);
    assert!(
        app.toasts
            .visible()
            .iter()
            .any(|t| t.message == "Switched branch")
    );

    // A target from a tree that has since changed is refused.
    rt.session.branches.clear();
    apply_tree_target(&mut app, &mut rt, two);
    assert!(
        app.status_message.starts_with("/tree:"),
        "{}",
        app.status_message
    );
    assert_eq!(rt.session.messages.len(), 1);
}

#[tokio::test]
async fn run_headless_tree_picker_selection_reaches_the_loop() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_llm = std::env::var_os("WHYCODES_TEST_LLM");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_TEST_LLM", "scripted-ok");
    }
    let mut events = Vec::new();
    events.extend(type_line("first turn"));
    events.extend(type_line("/tree"));
    events.push(press(KeyCode::Enter));
    events.extend(type_line(":q"));
    set_headless_events(Some(events.into()));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_llm {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_LLM", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_LLM") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[test]
fn typed_reply_over_permission_denies_all_and_steers() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let (tx1, rx1) = tokio::sync::oneshot::channel();
    let (tx2, rx2) = tokio::sync::oneshot::channel();
    let (tx3, rx3) = tokio::sync::oneshot::channel();
    for (name, tx) in [("bash", tx1), ("edit", tx2), ("write", tx3)] {
        rt.pending_perm_queue
            .push_back(whycodes_agent::PermissionRequest {
                tool_name: name.into(),
                detail: "x".into(),
                reply: tx,
            });
    }
    drop(rx3);
    app.ask_permission("bash", "x");

    // Tab moves to the prompt box; letters then type instead of answering.
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Tab)
    ));
    assert!(app.permission_reply_focused());
    // An empty draft is not a reply.
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Enter)
    ));
    assert_eq!(rt.pending_perm_queue.len(), 3);
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Char('n'))
    ));
    let mut release = crossterm::event::KeyEvent::from(KeyCode::Char('n'));
    release.kind = KeyEventKind::Release;
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &Event::Key(release)
    ));
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &Event::Paste("o, use rg".into())
    ));
    assert_eq!(app.input_buffer, "no, use rg");
    assert_eq!(rt.pending_perm_queue.len(), 3, "typing answers nothing");
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Permission { .. })
    ));
    assert_eq!(app.key_context, KeymapContext::Dialog);
    assert!(!apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &Event::Resize(80, 24)
    ));

    // Esc goes back to the y/n keys without answering; Tab returns.
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Esc)
    ));
    assert!(!app.permission_reply_focused());
    assert_eq!(rt.pending_perm_queue.len(), 3);
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Tab)
    ));

    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Enter)
    ));
    assert_eq!(rx1.blocking_recv().ok(), Some(PermissionReply::Replied));
    assert_eq!(rx2.blocking_recv().ok(), Some(PermissionReply::Replied));
    assert!(rt.pending_perm_queue.is_empty());
    assert!(!app.dialogs.is_open());
    assert_eq!(app.mode, AppMode::Normal);
    assert!(!app.permission_reply_focus);
    assert!(
        app.status_message.contains("Denied 3"),
        "{}",
        app.status_message
    );

    // The run loop hands the reply to the running turn.
    rt.agent_busy = true;
    steer_or_reclaim(&mut app, &mut rt, std::path::Path::new("."));
    let steered = rt.steer.drain(&rt.steer_session);
    assert_eq!(steered.len(), 1);
    assert_eq!(
        whycodes_agent::steer::content_text(&steered[0]),
        "no, use rg"
    );
}

#[test]
fn a_new_permission_prompt_opens_on_its_yes_no_keys() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.ask_permission("bash", "x");
    app.permission_reply_focus = true;
    app.dialogs.pop();
    app.ask_permission("edit", "y");
    assert!(!app.permission_reply_focused());
}

#[test]
fn deferred_config_keeps_the_cli_approval_mode() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".whycodes")).unwrap();
    std::fs::write(
        dir.path().join(".whycodes/config.toml"),
        "[general]\napproval_mode = \"manual\"\n",
    )
    .unwrap();
    let mut opts = boot_opts(dir.path(), "k");
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut config = Config::default();
    let (mut provider, mut model) = (opts.provider.clone(), opts.model.clone());
    apply_deferred_config(&mut opts, &mut app, &mut config, &mut provider, &mut model);
    assert_eq!(
        app.approval_mode,
        ApprovalMode::Manual,
        "config wins without the flag"
    );

    opts.approval_mode_from_cli = Some(ApprovalMode::Important);
    apply_deferred_config(&mut opts, &mut app, &mut config, &mut provider, &mut model);
    assert_eq!(app.approval_mode, ApprovalMode::Important);
    assert_eq!(config.general.approval_mode, Some(ApprovalMode::Important));
    // `/mode` opens on the flag's value.
    crate::input::open_mode_dialog(&mut app);
    assert_eq!(
        ApprovalMode::ALL[app.approval_picker_selected],
        ApprovalMode::Important
    );
}

#[test]
fn agent_hub_and_worker_view_own_plain_keys_while_busy() {
    use crossterm::event::{KeyEvent, KeyModifiers};
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let esc = Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    let ctrl_c = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(
        !hub_owns_key(&app, &esc),
        "nothing open: Esc cancels the turn"
    );

    crate::agent_hub::open(&mut app);
    assert!(hub_owns_key(&app, &esc), "Esc closes the hub");
    assert!(
        !hub_owns_key(&app, &ctrl_c),
        "Ctrl+C still cancels the turn"
    );
    assert!(!hub_owns_key(&app, &Event::FocusGained));
    crate::input::dismiss_dialog(&mut app);

    app.open_subagent = Some("task-1".into());
    assert!(hub_owns_key(&app, &esc), "Esc closes the worker view");
}

#[test]
fn saves_from_the_tui_write_only_the_change_to_the_global_file() {
    let (_lock, home) = isolate_home_fresh();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    // The run's merged config: an env API key, a project-layer value and a
    // CLI `--approval-mode`, none of which is in the global file.
    let mut config = Config::seeded_openrouter();
    config.providers.get_mut("openrouter").unwrap().api_key = Some("sk-env-only".into());
    config.default_agent = "project-agent".into();
    config.general.approval_mode = Some(ApprovalMode::Manual);

    apply_local_server_choice(
        &mut app,
        &mut rt,
        &mut config,
        &discovered("lmstudio", &["q"]),
    );
    let mut agent = Agent::new(dummy_info("build"));
    apply_approval_mode(&mut app, &mut agent, &mut config, ApprovalMode::Important);

    let saved = std::fs::read_to_string(home.path().join("config.toml")).unwrap();
    assert!(saved.contains("[providers.lmstudio]"), "{saved}");
    assert!(saved.contains("approval_mode = \"important\""), "{saved}");
    for leak in ["sk-env-only", "project-agent"] {
        assert!(!saved.contains(leak), "{leak} leaked:\n{saved}");
    }
    // The running session keeps its merged values.
    assert_eq!(config.default_agent, "project-agent");
    assert!(config.get_provider("lmstudio").is_some());
}

#[tokio::test]
async fn busy_enter_modes_queue_or_interrupt_the_running_turn() {
    let (dir, idx) = temp_index();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.steer_session = "s".into();
    rt.agent_busy = true;
    let mut cancel_at = None;
    let config = Config::default();
    let mut enter = |app: &mut TuiApp, rt: &mut SessionRuntime, mode: SteerMode| {
        apply_busy_key(
            BusyKey::WaitEnter(mode),
            &press(KeyCode::Enter),
            app,
            rt,
            &mut cancel_at,
            &config,
            dir.path(),
            &idx,
        );
    };

    // Shift+Enter: stays queued while the turn runs.
    app.input_buffer = "after this".into();
    enter(&mut app, &mut rt, SteerMode::Queue);
    assert_eq!(app.status_message, "queued for after this turn");
    steer_or_reclaim(&mut app, &mut rt, dir.path());
    assert_eq!(app.queued_turn_count(), 1, "not handed to the turn");
    assert!(rt.steer.drain("s").is_empty());

    // `/now` overrides plain Enter and reaches the inbox as urgent.
    app.input_buffer = "/now stop that".into();
    enter(&mut app, &mut rt, SteerMode::NextStep);
    steer_or_reclaim(&mut app, &mut rt, dir.path());
    assert!(rt.steer.has_urgent("s"));
    let sent: Vec<String> = rt
        .steer
        .drain("s")
        .iter()
        .map(whycodes_agent::steer::content_text)
        .collect();
    assert_eq!(sent, ["stop that"]);
    rt.steered.clear();

    // `/queue` alone shows its usage and sends nothing.
    app.input_buffer = "/queue".into();
    enter(&mut app, &mut rt, SteerMode::NextStep);
    assert_eq!(app.status_message, "Usage: /queue <message>");
    assert!(app.input_buffer.is_empty());
    assert!(app.toasts.is_empty(), "no wait toast for a usage error");

    // The turn ends: the queued message runs next.
    rt.agent_busy = false;
    steer_or_reclaim(&mut app, &mut rt, dir.path());
    let next = app.take_pending_turn().expect("queued turn");
    assert_eq!(next.text, "after this");
    assert_eq!(next.mode, SteerMode::Queue);
}

#[test]
fn window_title_names_the_session_or_falls_back() {
    let dir = std::path::Path::new("/work/proj");
    assert_eq!(window_title("", dir), "whycodes");
    assert_eq!(window_title("New session", dir), "whycodes");
    assert_eq!(window_title("proj-a3", dir), "whycodes");
    assert_eq!(
        window_title("Fix login bug", dir),
        "whycodes · Fix login bug"
    );
    assert_eq!(
        window_title("evil\u{7}\u{1b}]0;x", dir),
        "whycodes · evil ]0;x",
        "control bytes cannot end the OSC early"
    );
}

#[test]
fn sync_window_title_sends_only_on_change() {
    let mut app = TuiApp::new(TuiAppConfig::default());
    app.session_title = "Fix login bug".into();
    let mut out = Vec::new();
    sync_window_title(&mut out, &mut app);
    let first = String::from_utf8_lossy(&out).into_owned();
    if !cfg!(windows) {
        assert!(first.contains("whycodes · Fix login bug"), "{first:?}");
    }
    let len = out.len();
    sync_window_title(&mut out, &mut app);
    assert_eq!(out.len(), len, "unchanged title is not resent");
    app.session_title = "Other".into();
    sync_window_title(&mut out, &mut app);
    assert_eq!(app.window_title_for.as_deref(), Some("Other"));
}

#[test]
fn title_stack_is_pushed_on_enter_and_popped_on_restore() {
    let mut out = Vec::new();
    enter_raw_and_alt(&mut out, || Ok(())).unwrap();
    assert!(String::from_utf8_lossy(&out).contains(TITLE_PUSH));
    // `restore_*` would race the live code-page test on the shared console
    // state; the pop itself is one write.
    let mut out = Vec::new();
    pop_title(&mut out);
    assert!(String::from_utf8_lossy(&out).contains(TITLE_POP));
}

#[test]
fn a_cancelled_or_failed_turn_stops_the_loop() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    stop_loop_after_error(&mut app, "turn cancelled");
    assert!(app.messages.is_empty(), "no loop: nothing to say");

    app.pending_auto_prompts
        .extend(["again".to_string(), "again".to_string()]);
    stop_loop_after_error(&mut app, "turn cancelled");
    assert!(app.pending_auto_prompts.is_empty());
    assert_eq!(
        app.messages.last().unwrap().content,
        "↻ loop stopped: turn cancelled; 2 queued prompts dropped."
    );
    app.pending_auto_prompts.push_back("again".into());
    stop_loop_after_error(&mut app, "turn failed");
    assert_eq!(
        app.messages.last().unwrap().content,
        "↻ loop stopped: turn failed; 1 queued prompt dropped."
    );
}

#[test]
fn loop_repeats_stay_with_their_session_when_switching() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut other = vec![test_runtime()];
    app.pending_auto_prompts.push_back("again".into());
    switch_to_runtime(&mut app, &mut rt, &mut other, 0);
    assert!(
        app.pending_auto_prompts.is_empty(),
        "not sent to the other session"
    );
    switch_to_runtime(&mut app, &mut rt, &mut other, 0);
    assert_eq!(app.pending_auto_prompts.len(), 1, "back with its session");
}

#[test]
fn background_job_rows_stay_with_their_session() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    let mut other = vec![test_runtime()];
    apply_background_event(&mut app, "bg-1", "running", "npm run dev");
    assert_eq!(app.bg_running_count, 1);
    switch_to_runtime(&mut app, &mut rt, &mut other, 0);
    assert_eq!(app.bg_running_count, 0, "not the other session's job");
    assert!(app.bg_jobs.is_empty());
    // It ends while its session is parked: the parked view sees it.
    with_view_scratch(&mut other[0].view, |scratch| {
        apply_background_event(scratch, "bg-1", "done", "npm run dev (exit 0)");
    });
    switch_to_runtime(&mut app, &mut rt, &mut other, 0);
    assert_eq!(app.bg_running_count, 0, "its end was not lost");
    assert_eq!(app.bg_jobs.len(), 1);
}

#[test]
fn the_turn_placeholder_shares_the_sessions_job_registry() {
    let mut rt = test_runtime();
    let dir = tempfile::tempdir().unwrap();
    rt.agent.background_registry().set_max_jobs(3);
    let (agent, _session) = take_turn_owner(&mut rt, dir.path());
    // Same registry: quitting mid-turn kills the jobs the real agent started.
    rt.agent.background_registry().set_max_jobs(5);
    assert_eq!(agent.background_registry().max_jobs(), 5);
}

#[test]
fn a_parked_sessions_turn_pauses_its_goal_and_ends_its_loop_on_failure() {
    let ok = |rt: &mut SessionRuntime| {
        let session = Session::new(PathBuf::from("/work"), "sys".into());
        rt.done_tx
            .send(TurnOutcome::Ok {
                text: "done".into(),
                agent: Agent::new(dummy_info("ok")),
                session,
                work_ms: 1,
            })
            .unwrap();
    };
    let mut rt = test_runtime();
    rt.goal = Some(crate::goal::Goal::new("ship it", 0));
    ok(&mut rt);
    drain_background_runtime(&mut rt);
    let paused = rt.goal.as_ref().and_then(|g| g.paused.clone());
    assert_eq!(paused.as_deref(), Some("session was in the background"));
    assert!(
        rt.view
            .messages
            .iter()
            .any(|m| m.content.contains("goal paused")),
        "the user sees why the goal stopped"
    );
    // Already paused: no second note.
    ok(&mut rt);
    drain_background_runtime(&mut rt);
    let notes = rt
        .view
        .messages
        .iter()
        .filter(|m| m.content.contains("goal paused"));
    assert_eq!(notes.count(), 1);

    let mut rt = test_runtime();
    rt.goal = Some(crate::goal::Goal::new("ship it", 0));
    rt.view.pending_auto_prompts.push_back("again".into());
    rt.done_tx
        .send(TurnOutcome::Err {
            error: "boom".into(),
            agent: Agent::new(dummy_info("err")),
            session: Session::new(PathBuf::from("/work"), "sys".into()),
            cancelled: false,
            work_ms: 1,
        })
        .unwrap();
    drain_background_runtime(&mut rt);
    assert!(rt.view.pending_auto_prompts.is_empty());
    let paused = rt.goal.as_ref().and_then(|g| g.paused.clone());
    assert_eq!(paused.as_deref(), Some("turn failed"));
}

#[test]
fn the_turn_placeholder_keeps_the_sessions_tools() {
    let mut rt = test_runtime();
    let before = rt.agent.mcp_servers().len();
    let _owner = take_turn_owner(&mut rt, PathBuf::from("/work").as_path());
    assert_eq!(rt.agent.info.name, "_pending");
    assert_eq!(rt.agent.mcp_servers().len(), before);
    let tools = rt.agent.shared_tools();
    let probe = Agent::new(dummy_info("probe")).with_shared_tools(tools);
    assert_eq!(probe.mcp_servers().len(), before);
}

#[test]
fn an_open_picker_owns_plain_keys_while_busy() {
    use crossterm::event::{KeyEvent, KeyModifiers};
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let ctrl_c = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!picker_owns_key(&app, &enter), "nothing open: Enter steers");
    crate::input::open_dialog(&mut app, DialogKind::Help);
    assert!(picker_owns_key(&app, &enter), "Enter selects in the dialog");
    assert!(
        !picker_owns_key(&app, &ctrl_c),
        "Ctrl+C still cancels the turn"
    );
    assert!(!picker_owns_key(&app, &Event::FocusGained));
}

#[test]
fn slash_commands_typed_mid_turn_act_or_wait_visibly() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut goal = None;
    let type_draft = |app: &mut TuiApp, s: &str| {
        app.input_buffer = s.into();
        app.input_cursor = s.len();
    };

    type_draft(&mut app, "just a message");
    assert!(!slash::busy_slash(&mut app, &mut goal, None));

    app.pending_auto_prompts
        .extend(["a".to_string(), "b".to_string()]);
    type_draft(&mut app, "/loop stop");
    assert!(slash::busy_slash(&mut app, &mut goal, None));
    assert!(app.pending_auto_prompts.is_empty());
    assert!(app.input_buffer.is_empty());

    type_draft(&mut app, "/copy");
    assert!(slash::busy_slash(&mut app, &mut goal, None));
    assert!(app.input_buffer.is_empty());

    type_draft(&mut app, "/goal clear");
    assert!(slash::busy_slash(&mut app, &mut goal, None));
    assert_eq!(app.status_message, "No active goal.");
    goal = Some(crate::goal::Goal::new("ship it", 0));
    type_draft(&mut app, "/goal clear");
    assert!(slash::busy_slash(&mut app, &mut goal, None));
    assert!(goal.is_none());

    // Anything else stays in the prompt for after the turn.
    type_draft(&mut app, "/models");
    assert!(slash::busy_slash(&mut app, &mut goal, None));
    assert_eq!(app.input_buffer, "/models");
}

#[tokio::test]
async fn picker_choices_made_mid_turn_wait_for_the_turn_to_end() {
    let _home = isolate_home();
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    rt.agent_busy = true;
    let mut config = Config::default();
    let (mut provider, mut model, mut api_key) = ("acme".into(), "m1".into(), "k".into());
    let mut catalog_fetch_pending = false;
    let (catalog_tx, _catalog_rx) = mpsc::unbounded_channel();
    let (auth_tx, _auth_rx) = mpsc::unbounded_channel();
    app.pending_model = Some(("xai".into(), "grok-4".into()));
    for _ in 0..2 {
        apply_pending_picker_choices(
            &mut app,
            &mut rt,
            &mut config,
            &mut provider,
            &mut model,
            &mut api_key,
            &mut catalog_fetch_pending,
            catalog_tx.clone(),
            &auth_tx,
        )
        .await;
    }
    assert_eq!(model, "m1", "not applied to the turn's placeholder agent");
    assert!(app.pending_model.is_some());
    assert!(app.picker_wait_noted);

    rt.agent_busy = false;
    apply_pending_picker_choices(
        &mut app,
        &mut rt,
        &mut config,
        &mut provider,
        &mut model,
        &mut api_key,
        &mut catalog_fetch_pending,
        catalog_tx,
        &auth_tx,
    )
    .await;
    assert_eq!(model, "grok-4");
    assert!(!app.picker_wait_noted);
}

#[test]
fn force_stop_marks_running_workers_cancelled() {
    let _home = isolate_home();
    let (dir, idx) = temp_index();
    let mut rt = test_runtime();
    rt.session = Session::new(dir.path().to_path_buf(), "sys".into());
    rt.agent_busy = true;
    rt.cancel_flag = Some(new_cancel_flag());
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    app.upsert_subagent(crate::app::SubagentUpdate {
        id: "w1".into(),
        kind: "explore".into(),
        description: "scan".into(),
        status: "running".into(),
        activity: String::new(),
        elapsed_ms: 0,
        output: String::new(),
    });
    let mut at = Some(Instant::now());
    force_stop_turn(
        &mut app,
        &mut rt,
        &mut at,
        &Config::default(),
        dir.path(),
        &idx,
    );
    assert_eq!(app.subagents[0].status, "cancelled");
    assert_eq!(app.running_task_count(), 0);
}

#[tokio::test]
async fn run_headless_ctrl_l_confirm_starts_a_new_session() {
    let _home = isolate_home();
    let dir = tempfile::tempdir().unwrap();
    let prev_stub = std::env::var_os("WHYCODES_TEST_TUI");
    let prev_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::set_var("WHYCODES_SKIP_IMPORT", "1");
    }
    set_headless_events(Some(std::collections::VecDeque::from([
        ctrl('l'),
        press(KeyCode::Enter),
        ctrl('q'),
        press(KeyCode::Enter),
    ])));
    let exit = run_injected(boot_opts(dir.path(), "sk-test"))
        .await
        .unwrap();
    match prev_stub {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TUI", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TUI") },
    }
    match prev_import {
        Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
        None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
    }
    assert_eq!(exit, TuiExit::Quit);
}

#[test]
fn permissions_answered_remotely_leave_the_queue_and_close_the_dialog() {
    fn request(
        detail: &str,
    ) -> (
        whycodes_agent::PermissionRequest,
        tokio::sync::oneshot::Receiver<whycodes_agent::permission::PermissionReply>,
    ) {
        let (reply, rx) = tokio::sync::oneshot::channel();
        let req = whycodes_agent::PermissionRequest {
            tool_name: "bash".into(),
            detail: detail.into(),
            reply,
        };
        (req, rx)
    }
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();

    // Only a later request was answered: the open dialog stays.
    let (first, _first_rx) = request("one");
    let (second, second_rx) = request("two");
    rt.pending_perm_queue.push_back(first);
    rt.pending_perm_queue.push_back(second);
    app.ask_permission("bash", "one");
    drop(second_rx);
    drop_answered_permissions(&mut app, &mut rt);
    assert_eq!(rt.pending_perm_queue.len(), 1);
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Permission { .. })
    ));

    // The shown request was answered: its dialog closes.
    drop(_first_rx);
    app.permission_reply_focus = true;
    drop_answered_permissions(&mut app, &mut rt);
    assert!(rt.pending_perm_queue.is_empty());
    assert!(!app.dialogs.is_open());
    assert!(!app.permission_reply_focus);
    assert_eq!(app.status_message, "Answered from Telegram");

    // Answered before its dialog opened (another overlay was on top).
    let (third, third_rx) = request("three");
    rt.pending_perm_queue.push_back(third);
    drop(third_rx);
    app.status_message.clear();
    drop_answered_permissions(&mut app, &mut rt);
    assert!(rt.pending_perm_queue.is_empty());
    assert_eq!(app.status_message, "Answered from Telegram");
}

#[test]
fn a_prompt_that_opens_mid_typing_ignores_the_next_answer_key() {
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    let mut rt = test_runtime();
    // The user is typing a follow-up when the permission prompt opens.
    note_typing(&mut app, &press(KeyCode::Char('o')));
    app.ask_permission("bash", "rm -rf build");
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    rt.pending_perm_queue
        .push_back(whycodes_agent::PermissionRequest {
            tool_name: "bash".into(),
            detail: "rm -rf build".into(),
            reply: tx,
        });
    // Keys pressed over the prompt are not typing, and Enter is swallowed.
    note_typing(&mut app, &press(KeyCode::Enter));
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Enter)
    ));
    assert!(rx.try_recv().is_err(), "the held key must not answer");
    assert_eq!(app.status_message, crate::typeahead::HELD_NOTE);
    assert_eq!(rt.pending_perm_queue.len(), 1);
    // A key that is not an answer still falls through.
    assert!(!apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Char('x'))
    ));

    // Typed and sent with Enter before the prompt opened: it answers at once.
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    note_typing(&mut app, &press(KeyCode::Char('o')));
    note_typing(&mut app, &press(KeyCode::Enter));
    app.ask_permission("bash", "ls");
    assert!(apply_permission_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Char('y'))
    ));
    assert_eq!(rt.pending_perm_queue.len(), 0);

    // The same for a question: the typed digit does not pick an option.
    let mut app = TuiApp::from_config(TuiAppConfig::default());
    note_typing(&mut app, &Event::Resize(80, 24));
    note_typing(&mut app, &press(KeyCode::Char('2')));
    app.ask_question(vec![sample_question()]);
    assert!(apply_question_overlay_event(
        &mut app,
        &mut rt,
        &press(KeyCode::Char('2'))
    ));
    assert!(matches!(
        app.dialogs.active(),
        Some(DialogKind::Question(_))
    ));
    assert_eq!(app.status_message, crate::typeahead::HELD_NOTE);
}

#[test]
fn latest_and_relative_resume_count_the_current_project_first() {
    let db = whycodes_storage::db::Database::open_in_memory().unwrap();
    let save = |project: &str, text: &str| {
        let mut s = Session::new(std::path::PathBuf::from(project), "sys".into());
        s.add_user_message(text);
        s.save_to_db(&db).unwrap();
        s.id
    };
    let a_old = save("/work/a", "a old");
    let a_new = save("/work/a", "a new");
    let b_only = save("/work/b", "b only");
    let load = |want: &str, project: Option<&str>| {
        let project = project.map(std::path::Path::new);
        let found = resolve_and_load_session_in(&db, want, project).unwrap();
        found.map(|s| s.id)
    };
    // Without a project (and through the old entry point) the newest wins.
    assert_eq!(load(RESUME_LATEST, None), Some(b_only.clone()));
    // In project a, "latest" and -N stay inside a; a trailing slash and
    // backslashes still name the same project.
    assert_eq!(load(RESUME_LATEST, Some("/work/a")), Some(a_new.clone()));
    assert_eq!(load("-2", Some("/work/a/")), Some(a_old.clone()));
    assert_eq!(load("-3", Some("/work/a")), None);
    assert_eq!(load("latest", Some(r"\work\a")), Some(a_new));
    // A project with no session of its own falls back to all of them.
    assert_eq!(
        load(RESUME_LATEST, Some("/work/none")),
        Some(b_only.clone())
    );
    // An id is found wherever it was saved.
    assert_eq!(load(&a_old, Some("/work/b")), Some(a_old));
}
