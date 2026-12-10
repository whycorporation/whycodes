use super::*;
use crate::config::LspServerSpec;
use whycodes_core::tool::ToolContext;

#[test]
fn describes_itself() {
    let tool = LspTool::default();
    assert_eq!(tool.name(), "lsp");
    assert!(tool.description().contains("diagnostics"));
    let p = tool.parameters();
    assert_eq!(p["properties"]["action"]["enum"][0], "diagnostics");
    assert_eq!(p["properties"]["action"]["enum"][3], "references");
    assert!(p["required"].as_array().unwrap().contains(&json!("action")));
}

#[tokio::test]
async fn requires_file_path() {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    let result = tool.execute(json!({ "action": "diagnostics" }), &ctx).await;
    assert!(result.is_error);
    assert!(result.content.contains("file_path"));
    let missing_action = tool
        .execute(json!({ "file_path": "/tmp/x.whycodes_lsp_fake" }), &ctx)
        .await;
    assert!(missing_action.is_error);
    assert!(missing_action.content.contains("Unknown action"));
}

#[tokio::test]
async fn errors_when_the_extension_cannot_be_determined() {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(
            json!({ "action": "diagnostics", "file_path": "/tmp/README" }),
            &ctx,
        )
        .await;
    assert!(result.is_error);
    assert!(result.content.contains("file extension"));
}

#[tokio::test]
async fn reports_missing_language_server_for_unknown_extension() {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(
            json!({ "action": "diagnostics", "file_path": "/tmp/x.zzz" }),
            &ctx,
        )
        .await;
    assert!(result.is_error);
    assert!(
        result
            .content
            .contains("No language server configured for '.zzz'")
    );
}

async fn run(action: &str, path: &str) -> ToolResult {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    tool.execute(
        json!({
            "action": action,
            "file_path": path,
            "line": 1,
            "character": 1
        }),
        &ctx,
    )
    .await
}

#[tokio::test]
async fn unknown_action_is_an_error() {
    let result = run("nope", "/tmp/x.whycodes_lsp_fake").await;
    assert!(result.is_error);
    assert!(result.content.contains("Unknown action"));
}

#[tokio::test]
async fn start_failure_is_reported() {
    let result = run("diagnostics", "/tmp/x.whycodes_lsp_missing").await;
    assert!(result.is_error);
    assert!(
        result.content.contains("Failed to start")
            || result.content.contains("was not found on PATH")
    );
}

#[tokio::test]
async fn open_document_failure_is_reported() {
    let tool = LspTool::new();
    let client = crate::client::start_test_client("ok", false).await.unwrap();
    client.kill_for_test().await;
    tool.insert_client("whycodes_lsp_failopen", Arc::new(client))
        .await;
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(
            json!({ "action": "hover", "file_path": "/tmp/x.whycodes_lsp_failopen" }),
            &ctx,
        )
        .await;
    assert!(result.is_error);
    assert!(result.content.contains("Error opening document"));
}

#[tokio::test]
async fn diagnostics_hover_definition_and_references() {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    let path = "/tmp/x.whycodes_lsp_fake";
    let diags = tool
        .execute(json!({ "action": "diagnostics", "file_path": path }), &ctx)
        .await;
    assert!(!diags.is_error, "{}", diags.content);
    assert!(diags.content.contains("boom"));
    let cached = tool
        .execute(json!({ "action": "diagnostics", "file_path": path }), &ctx)
        .await;
    assert!(!cached.is_error);
    let hover = tool
        .execute(
            json!({ "action": "hover", "file_path": path, "line": 2, "character": 3 }),
            &ctx,
        )
        .await;
    assert_eq!(hover.content, "hello");
    let defn = tool
        .execute(
            json!({ "action": "definition", "file_path": path, "line": 1, "character": 1 }),
            &ctx,
        )
        .await;
    assert!(defn.content.contains("file:///tmp/a.rs"));
    let refs = tool
        .execute(
            json!({ "action": "references", "file_path": path, "line": 1, "character": 1 }),
            &ctx,
        )
        .await;
    assert!(refs.content.contains("file:///tmp/a.rs:1:1"));
}

#[tokio::test]
async fn empty_lsp_results_are_described() {
    let path = "/tmp/x.whycodes_lsp_empty";
    let diags = run("diagnostics", path).await;
    assert_eq!(diags.content, "No diagnostics found.");
    let hover = run("hover", path).await;
    assert!(hover.content.contains("No hover information"));
    let defn = run("definition", path).await;
    assert_eq!(defn.content, "No definition found.");
    let refs = run("references", path).await;
    assert_eq!(refs.content, "No references found.");
    let ty = run("type_definition", path).await;
    assert_eq!(ty.content, "No type definition found.");
    let impls = run("implementation", path).await;
    assert_eq!(impls.content, "No implementation found.");
    let symbols = run("symbols", path).await;
    assert_eq!(symbols.content, "No symbols found.");
}

#[tokio::test]
async fn action_errors_are_reported() {
    let path = "/tmp/x.whycodes_lsp_err";
    for action in [
        "diagnostics",
        "hover",
        "definition",
        "references",
        "type_definition",
        "implementation",
        "symbols",
    ] {
        let result = run(action, path).await;
        assert!(result.is_error, "{action}: {}", result.content);
        assert!(result.content.contains("Error"), "{action}");
    }
}

#[tokio::test]
async fn missing_line_defaults_to_zero() {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(
            json!({ "action": "hover", "file_path": "/tmp/x.whycodes_lsp_fake" }),
            &ctx,
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(result.content, "hello");
}

#[tokio::test]
async fn opening_a_dead_client_is_an_error() {
    let tool = LspTool::new();
    let client = crate::client::start_test_client("ok", false).await.unwrap();
    client.kill_for_test().await;
    tool.insert_client("whycodes_lsp_fake", Arc::new(client))
        .await;
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(
            json!({ "action": "hover", "file_path": "/tmp/x.whycodes_lsp_fake" }),
            &ctx,
        )
        .await;
    assert!(result.is_error);
    assert!(result.content.contains("Error opening document"));
}

#[tokio::test]
async fn type_definition_implementation_and_symbols() {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    let path = "/tmp/x.whycodes_lsp_fake";
    let ty = tool
        .execute(
            json!({ "action": "type_definition", "file_path": path, "line": 1, "character": 1 }),
            &ctx,
        )
        .await;
    assert!(!ty.is_error, "{}", ty.content);
    assert!(ty.content.contains("file:///tmp/a.rs"));
    let impls = tool
        .execute(
            json!({ "action": "implementation", "file_path": path, "line": 1, "character": 1 }),
            &ctx,
        )
        .await;
    assert!(!impls.is_error, "{}", impls.content);
    let symbols = tool
        .execute(json!({ "action": "symbols", "file_path": path }), &ctx)
        .await;
    assert!(!symbols.is_error, "{}", symbols.content);
    assert!(symbols.content.contains("main"));
}

#[tokio::test]
async fn workspace_symbols_without_file_uses_a_cached_client() {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    let path = "/tmp/x.whycodes_lsp_fake";
    let primed = tool
        .execute(json!({ "action": "diagnostics", "file_path": path }), &ctx)
        .await;
    assert!(!primed.is_error, "{}", primed.content);
    let symbols = tool
        .execute(json!({ "action": "symbols", "query": "main" }), &ctx)
        .await;
    assert!(!symbols.is_error, "{}", symbols.content);
    assert!(symbols.content.contains("main"));
}

#[tokio::test]
async fn workspace_symbols_without_file_starts_rust_when_available() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\n").unwrap();
    let python = crate::client::test_python();
    let py = crate::client::FAKE_LSP_PY;
    let settings = LspSettings {
        idle_timeout_ms: None,
        edit_diagnostics_ms: None,
        servers: std::collections::HashMap::from([(
            "rs-fake".into(),
            LspServerSpec {
                command: Some(python.into()),
                args: vec!["-c".into(), py.into(), "ok".into()],
                file_types: vec![".rs".into()],
                language_id: Some("rust".into()),
                ..LspServerSpec::default()
            },
        )]),
    };
    let tool = LspTool::with_settings(settings);
    let ctx = ToolContext::new(dir.path().to_str().unwrap());
    let result = tool
        .execute(json!({ "action": "symbols", "query": "main" }), &ctx)
        .await;
    assert!(!result.is_error, "{}", result.content);
    assert!(result.content.contains("main"));
}

#[test]
fn primary_ext_falls_back_to_empty() {
    let spec = LspServerSpec::default();
    assert_eq!(crate::tool::primary_ext_for_test(&spec), "");
}

#[tokio::test]
async fn workspace_symbols_without_client_reports_missing_rust_server() {
    let dir = tempfile::tempdir().unwrap();
    let tool = LspTool::new();
    let ctx = ToolContext::new(dir.path().to_str().unwrap());
    let result = tool
        .execute(json!({ "action": "symbols", "query": "main" }), &ctx)
        .await;
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("Language server")
            || result.content.contains("needs a project marker")
            || result.content.contains("was not found on PATH"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn overlay_can_disable_a_builtin_and_set_idle_timeout() {
    let mut overlay = LspSettings {
        idle_timeout_ms: Some(1),
        edit_diagnostics_ms: None,
        ..LspSettings::default()
    };
    overlay.servers.insert(
        "whycodes-lsp-fake".into(),
        LspServerSpec {
            disabled: Some(true),
            ..LspServerSpec::default()
        },
    );
    let tool = LspTool::with_overlay(&overlay);
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(
            json!({ "action": "diagnostics", "file_path": "/tmp/x.whycodes_lsp_fake" }),
            &ctx,
        )
        .await;
    assert!(result.is_error);
    assert!(
        result
            .content
            .contains("No language server configured for '.whycodes_lsp_fake'")
    );
}

#[tokio::test]
async fn idle_timeout_evicts_cached_clients() {
    let overlay = LspSettings {
        idle_timeout_ms: Some(1),
        edit_diagnostics_ms: None,
        ..LspSettings::default()
    };
    let tool = LspTool::with_overlay(&overlay);
    let client = crate::client::start_test_client("ok", false).await.unwrap();
    tool.insert_client("whycodes_lsp_fake", Arc::new(client))
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(
            json!({ "action": "hover", "file_path": "/tmp/x.whycodes_lsp_fake", "line": 1 }),
            &ctx,
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
}

#[tokio::test]
async fn missing_root_marker_message_names_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let tool = LspTool::new();
    let ctx = ToolContext::new(dir.path().to_str().unwrap());
    let path = dir.path().join("x.rs");
    let result = tool
        .execute(
            json!({ "action": "diagnostics", "file_path": path.to_str().unwrap() }),
            &ctx,
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.content.contains("rust-analyzer")
            && (result.content.contains("needs a project marker")
                || result.content.contains("was not found on PATH")),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn cached_client_is_reused_without_respawn() {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    let path = "/tmp/x.whycodes_lsp_fake";
    let first = tool
        .execute(
            json!({ "action": "hover", "file_path": path, "line": 1 }),
            &ctx,
        )
        .await;
    assert!(!first.is_error, "{}", first.content);
    let second = tool
        .execute(
            json!({ "action": "hover", "file_path": path, "line": 1 }),
            &ctx,
        )
        .await;
    assert_eq!(second.content, "hello");
}

#[tokio::test]
async fn workspace_symbols_error_from_dead_cached_client() {
    let tool = LspTool::new();
    let client = crate::client::start_test_client("ok", false).await.unwrap();
    client.kill_for_test().await;
    tool.insert_client("whycodes_lsp_fake", Arc::new(client))
        .await;
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(json!({ "action": "symbols", "query": "main" }), &ctx)
        .await;
    assert!(result.is_error, "{}", result.content);
    assert!(result.content.contains("Error getting symbols"));
}

#[tokio::test]
async fn start_resolved_falls_back_to_extension_language_id() {
    let dir = tempfile::tempdir().unwrap();
    let python = crate::client::test_python();
    let py = crate::client::FAKE_LSP_PY;
    let settings = LspSettings {
        idle_timeout_ms: None,
        edit_diagnostics_ms: None,
        servers: std::collections::HashMap::from([(
            "noid".into(),
            LspServerSpec {
                command: Some(python.into()),
                args: vec!["-c".into(), py.into(), "ok".into()],
                file_types: vec![".whycodes_lsp_noid".into()],
                language_id: None,
                ..LspServerSpec::default()
            },
        )]),
    };
    let tool = LspTool::with_settings(settings);
    let ctx = ToolContext::new(dir.path().to_str().unwrap());
    let path = dir.path().join("x.whycodes_lsp_noid");
    let result = tool
        .execute(
            json!({ "action": "hover", "file_path": path.to_str().unwrap(), "line": 1 }),
            &ctx,
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(result.content, "hello");
}

#[tokio::test]
async fn zero_idle_timeout_does_not_evict() {
    let overlay = LspSettings {
        idle_timeout_ms: Some(0),
        edit_diagnostics_ms: None,
        ..LspSettings::default()
    };
    let tool = LspTool::with_overlay(&overlay);
    let ctx = ToolContext::new("/tmp");
    let path = "/tmp/x.whycodes_lsp_fake";
    let first = tool
        .execute(
            json!({ "action": "hover", "file_path": path, "line": 1 }),
            &ctx,
        )
        .await;
    assert!(!first.is_error, "{}", first.content);
    let second = tool
        .execute(
            json!({ "action": "hover", "file_path": path, "line": 1 }),
            &ctx,
        )
        .await;
    assert_eq!(second.content, "hello");
}

#[tokio::test]
async fn missing_binary_message_when_markers_match() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\n").unwrap();
    // The host may have rust-analyzer installed; name a binary no host has.
    let mut overlay = LspSettings::default();
    overlay.servers.insert(
        "rust-analyzer".into(),
        LspServerSpec {
            command: Some("whycodes-no-such-rust-analyzer".into()),
            ..LspServerSpec::default()
        },
    );
    let tool = LspTool::with_overlay(&overlay);
    let ctx = ToolContext::new(dir.path().to_str().unwrap());
    let path = dir.path().join("x.rs");
    let result = tool
        .execute(
            json!({ "action": "diagnostics", "file_path": path.to_str().unwrap() }),
            &ctx,
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.content.contains("rust-analyzer")
            || result.content.contains("Failed to start")
            || result.content.contains("was not found on PATH"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn workspace_symbols_null_result_is_described() {
    let tool = LspTool::new();
    let client = crate::client::start_test_client("no_result", false)
        .await
        .unwrap();
    tool.insert_client("whycodes_lsp_fake", Arc::new(client))
        .await;
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(json!({ "action": "symbols", "query": "main" }), &ctx)
        .await;
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(result.content, "No symbols found.");
}

#[tokio::test]
async fn zero_line_and_character_saturate_to_origin() {
    let tool = LspTool::new();
    let ctx = ToolContext::new("/tmp");
    let result = tool
        .execute(
            json!({
                "action": "hover",
                "file_path": "/tmp/x.whycodes_lsp_fake",
                "line": 0,
                "character": 0
            }),
            &ctx,
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(result.content, "hello");
}

fn ok_result() -> ToolResult {
    ToolResult {
        tool_call_id: String::new(),
        content: "Edited a.wcpub".into(),
        is_error: false,
    }
}

fn quick_settings(ms: u64) -> LspSettings {
    LspSettings {
        edit_diagnostics_ms: Some(ms),
        ..LspSettings::builtins()
    }
}

#[tokio::test]
async fn write_result_gets_fresh_diagnostics_appended() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.wcpub"), "fn a() {}").unwrap();
    let tool = LspTool::with_settings(quick_settings(5_000));
    let client = crate::client::start_test_client("publish_on_change", true)
        .await
        .unwrap();
    tool.insert_client("wcpub", Arc::new(client)).await;
    let root = dir.path().to_string_lossy().to_string();

    let mut first = ok_result();
    tool.annotate_write_result(Some("a.wcpub"), &root, &mut first)
        .await;
    assert!(
        first
            .content
            .ends_with("\n\nLSP diagnostics after this change:\n  L1:1 error: v1"),
        "{}",
        first.content
    );

    // Second write is a didChange: the newer version must be reported.
    let mut second = ok_result();
    tool.annotate_write_result(Some("a.wcpub"), &root, &mut second)
        .await;
    assert!(second.content.contains("error: v2"), "{}", second.content);
}

#[tokio::test]
async fn write_result_is_left_alone_when_nothing_applies() {
    let tool = LspTool::with_settings(quick_settings(50));
    let root = std::env::temp_dir().to_string_lossy().to_string();
    let check = |r: &ToolResult| assert_eq!(r.content, "Edited a.wcpub");

    // Error results, missing or empty paths.
    let mut err = ToolResult {
        is_error: true,
        ..ok_result()
    };
    tool.annotate_write_result(Some("a.wcpub"), &root, &mut err)
        .await;
    assert_eq!(err.content, "Edited a.wcpub");
    for path in [None, Some("")] {
        let mut r = ok_result();
        tool.annotate_write_result(path, &root, &mut r).await;
        check(&r);
    }

    // No extension, and an extension with no server.
    for path in ["Makefile", "x.zzz_no_server"] {
        let mut r = ok_result();
        tool.annotate_write_result(Some(path), &root, &mut r).await;
        check(&r);
    }

    // Disabled by config.
    let off = LspTool::with_settings(quick_settings(0));
    let mut r = ok_result();
    off.annotate_write_result(Some("a.wcpub"), &root, &mut r)
        .await;
    check(&r);

    // Dead client: sync fails.
    let dead = crate::client::start_test_client("ok", false).await.unwrap();
    dead.kill_for_test().await;
    tool.insert_client("wcdead", Arc::new(dead)).await;
    let mut r = ok_result();
    tool.annotate_write_result(Some("a.wcdead"), &root, &mut r)
        .await;
    check(&r);

    // Quiet server: no publish within the budget.
    let quiet = crate::client::start_test_client("ok", true).await.unwrap();
    tool.insert_client("wcquiet", Arc::new(quiet)).await;
    let mut r = ok_result();
    tool.annotate_write_result(Some("a.wcquiet"), &root, &mut r)
        .await;
    check(&r);
}

fn diag_at(
    line: u32,
    severity: Option<crate::types::DiagnosticSeverity>,
    msg: &str,
) -> crate::types::Diagnostic {
    let p = Position { line, character: 2 };
    crate::types::Diagnostic {
        range: crate::types::Range {
            start: p.clone(),
            end: p,
        },
        severity,
        message: msg.into(),
        source: None,
        code: None,
    }
}

#[test]
fn write_diagnostics_show_errors_first_and_cap_the_list() {
    use crate::types::DiagnosticSeverity as Sev;
    assert_eq!(format_write_diagnostics_for_test(&[]), None);
    let quiet = [
        diag_at(0, Some(Sev::Hint), "h"),
        diag_at(1, Some(Sev::Information), "i"),
        diag_at(2, None, "n"),
    ];
    assert_eq!(format_write_diagnostics_for_test(&quiet), None);

    let mixed = [
        diag_at(4, Some(Sev::Warning), "unused"),
        diag_at(9, Some(Sev::Error), "mismatched types\nexpected u8"),
        diag_at(1, Some(Sev::Error), "unknown name"),
    ];
    assert_eq!(
        format_write_diagnostics_for_test(&mixed).unwrap(),
        "LSP diagnostics after this change:\n  L2:3 error: unknown name\n  L10:3 error: mismatched types\n  L5:3 warning: unused"
    );

    let many: Vec<_> = (0..13).map(|i| diag_at(i, Some(Sev::Error), "e")).collect();
    let text = format_write_diagnostics_for_test(&many).unwrap();
    assert_eq!(text.lines().count(), 12);
    assert!(text.ends_with("\n  (+3 more)"));
}

/// The start-failure message must not depend on what the host has
/// installed: run a real program that is not a language server.
#[tokio::test]
async fn a_program_that_is_not_a_language_server_fails_to_start() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\n").unwrap();
    // This test binary with `--list` prints its tests and exits.
    let program = std::env::current_exe().unwrap();
    let mut overlay = LspSettings::default();
    overlay.servers.insert(
        "rust-analyzer".into(),
        LspServerSpec {
            command: Some(program.to_string_lossy().into_owned()),
            args: vec!["--list".into()],
            ..LspServerSpec::default()
        },
    );
    let tool = LspTool::with_overlay(&overlay);
    let ctx = ToolContext::new(dir.path().to_str().unwrap());
    let path = dir.path().join("x.rs");
    let result = tool
        .execute(
            json!({ "action": "diagnostics", "file_path": path.to_str().unwrap() }),
            &ctx,
        )
        .await;
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("Failed to start"),
        "{}",
        result.content
    );
}
