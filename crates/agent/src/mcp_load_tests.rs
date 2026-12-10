use super::*;

fn server(transport: McpTransportKind) -> McpServerConfig {
    McpServerConfig {
        transport: Some(transport),
        command: None,
        args: Vec::new(),
        env: None,
        cwd: None,
        url: None,
        headers_helper: None,
        headers: None,
    }
}

fn err_of(result: anyhow::Result<McpClient>) -> String {
    match result {
        Ok(_) => panic!("expected connect to fail"),
        Err(e) => e.to_string(),
    }
}

#[tokio::test]
async fn stdio_without_command_errors() {
    let err = err_of(connect_mcp_server(&server(McpTransportKind::Stdio)).await);
    assert!(err.contains("command"), "{err}");
}

#[tokio::test]
async fn remote_transports_require_url() {
    for kind in [
        McpTransportKind::Http,
        McpTransportKind::Sse,
        McpTransportKind::Auto,
    ] {
        let err = err_of(connect_mcp_server(&server(kind)).await);
        assert!(err.contains("url"), "{kind:?}: {err}");
    }
}

#[tokio::test]
async fn neither_command_nor_url_errors() {
    let s = McpServerConfig {
        transport: None,
        command: None,
        args: Vec::new(),
        env: None,
        cwd: None,
        url: None,
        headers_helper: None,
        headers: None,
    };
    let err = err_of(connect_mcp_server(&s).await);
    assert!(err.contains("command") || err.contains("url"), "{err}");
}

#[tokio::test]
async fn register_with_no_servers_returns_zero() {
    let mut executor = ToolExecutor::new();
    let config = Config::default();
    assert_eq!(config.mcp_servers.len(), 0);
    let (count, _servers, _failures) = register_mcp_tools(&mut executor, &config).await;
    assert_eq!(count, 0);
}

#[test]
fn resolved_transport_auto_for_url_only() {
    let s = McpServerConfig {
        transport: None,
        command: None,
        args: Vec::new(),
        env: None,
        cwd: None,
        url: Some("https://mcp.example.com".into()),
        headers_helper: None,
        headers: None,
    };
    assert_eq!(s.resolved_transport().unwrap(), McpTransportKind::Auto);
    assert!(s.is_remote());
}

#[tokio::test]
async fn register_failing_stdio_command_returns_zero() {
    let mut executor = ToolExecutor::new();
    let mut config = Config::default();
    config.mcp_servers.insert(
        "ghost".into(),
        McpServerConfig {
            transport: Some(McpTransportKind::Stdio),
            command: Some("whycodes-definitely-missing-mcp-binary".into()),
            args: Vec::new(),
            env: None,
            cwd: None,
            url: None,
            headers_helper: None,
            headers: None,
        },
    );
    let (count, _servers, _failures) = register_mcp_tools(&mut executor, &config).await;
    assert_eq!(count, 0);
}

#[tokio::test]
async fn connect_stdio_missing_binary_errors() {
    let s = McpServerConfig {
        transport: Some(McpTransportKind::Stdio),
        command: Some("whycodes-definitely-missing-mcp-binary".into()),
        args: vec!["--help".into()],
        env: None,
        cwd: None,
        url: None,
        headers_helper: None,
        headers: None,
    };
    let err = err_of(connect_mcp_server(&s).await);
    assert!(!err.is_empty(), "{err}");
}

#[tokio::test]
async fn register_failing_url_logs_url_detail() {
    let mut executor = ToolExecutor::new();
    let mut config = Config::default();
    config.mcp_servers.insert(
        "ghost-http".into(),
        McpServerConfig {
            transport: Some(McpTransportKind::Http),
            command: None,
            args: Vec::new(),
            env: None,
            cwd: None,
            url: Some("http://127.0.0.1:1".into()),
            headers_helper: None,
            headers: None,
        },
    );
    let (count, _servers, _failures) = register_mcp_tools(&mut executor, &config).await;
    assert_eq!(count, 0);
}

#[tokio::test]
async fn connect_http_sse_auto_with_bad_url_errors() {
    for kind in [
        McpTransportKind::Http,
        McpTransportKind::Sse,
        McpTransportKind::Auto,
    ] {
        let s = McpServerConfig {
            transport: Some(kind),
            command: None,
            args: Vec::new(),
            env: None,
            cwd: None,
            url: Some("http://127.0.0.1:1".into()),
            headers_helper: None,
            headers: Some(std::collections::HashMap::from([(
                "X-Test".into(),
                "1".into(),
            )])),
        };
        let err = err_of(connect_mcp_server(&s).await);
        assert!(!err.is_empty(), "{kind:?}: {err}");
    }
}

fn python() -> &'static str {
    python_from(&["python3", "python", "py"])
}

fn python_from(cmds: &[&'static str]) -> &'static str {
    python_from_with(
        cmds,
        command_on_path,
        python_bin(std::path::Path::new("/usr/bin/python3").exists()),
    )
}

fn python_from_with(
    cmds: &[&'static str],
    available: fn(&str) -> bool,
    fallback: &'static str,
) -> &'static str {
    for cmd in cmds {
        if available(cmd) {
            return cmd;
        }
    }
    fallback
}

fn python_bin(usr_bin_exists: bool) -> &'static str {
    if usr_bin_exists {
        "/usr/bin/python3"
    } else {
        "python3"
    }
}

fn command_on_path(cmd: &str) -> bool {
    command_on_path_with(
        cmd,
        std::env::var("PATH").ok().as_deref(),
        std::env::var("PATHEXT").ok().as_deref(),
        |p| p.is_file(),
    )
}

fn command_on_path_with(
    cmd: &str,
    path: Option<&str>,
    pathext: Option<&str>,
    is_file: impl Fn(&std::path::Path) -> bool,
) -> bool {
    let Some(path) = path else {
        return false;
    };
    let exts: Vec<String> = pathext
        .map(|v| {
            v.split(';')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    for dir in std::env::split_paths(path) {
        if exts.is_empty() {
            if is_file(&dir.join(cmd)) {
                return true;
            }
            continue;
        }
        // Windows CreateProcess only resolves PATHEXT (.exe/.cmd/…). An
        // extensionless Git-Bash `python3` shim is a regular file but is
        // not spawnable — skip it so `python` / `py` win.
        if let Some(ext) = std::path::Path::new(cmd).extension() {
            let dotted = format!(".{}", ext.to_string_lossy());
            if exts.iter().any(|e| e.eq_ignore_ascii_case(&dotted)) && is_file(&dir.join(cmd)) {
                return true;
            }
        }
        for ext in &exts {
            if is_file(&dir.join(format!("{cmd}{ext}"))) {
                return true;
            }
        }
    }
    false
}

fn write_stdio_script(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    let script = dir.join("server.py");
    std::fs::write(&script, body).unwrap();
    script
}

fn stdio_echo_script() -> String {
    r#"
import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":rid,"result":{
            "protocolVersion":"2025-03-26",
            "capabilities":{"tools":{}},
            "serverInfo":{"name":"mock-stdio","version":"0.0.1"}
        }})
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        send({"jsonrpc":"2.0","id":rid,"result":{"tools":[
            {"name":"echo","description":"e","inputSchema":{"type":"object"}},
            {"name":"bare","description":"bare","inputSchema":{"type":"object"}},
            {"name":"nullschema","inputSchema":None},
            {"name":"nodesc","inputSchema":{"type":"object","properties":{}}}
        ]}})
    elif method == "tools/call":
        args = (msg.get("params") or {}).get("arguments") or {}
        send({"jsonrpc":"2.0","id":rid,"result":{
            "content":[{"type":"text","text":"echo:" + str(args.get("text",""))}],
            "isError": False
        }})
    else:
        send({"jsonrpc":"2.0","id":rid,"result":{"ok":True}})
"#
    .to_string()
}

fn stdio_list_error_script() -> String {
    r#"
import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    rid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":rid,"result":{
            "protocolVersion":"2025-03-26",
            "capabilities":{"tools":{}},
            "serverInfo":{"name":"mock-list-err","version":"0.0.1"}
        }})
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        send({"jsonrpc":"2.0","id":rid,"error":{"code":-32000,"message":"nope"}})
    else:
        send({"jsonrpc":"2.0","id":rid,"result":{"ok":True}})
"#
    .to_string()
}

fn stdio_config(dir: &std::path::Path, script: &std::path::Path) -> McpServerConfig {
    McpServerConfig {
        transport: Some(McpTransportKind::Stdio),
        command: Some(python().into()),
        args: vec!["-u".into(), script.to_string_lossy().into_owned()],
        env: None,
        cwd: Some(dir.to_string_lossy().into_owned()),
        url: None,
        headers_helper: None,
        headers: None,
    }
}

#[tokio::test]
async fn register_stdio_success_and_call_bridged_tool() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_stdio_script(dir.path(), &stdio_echo_script());
    let mut executor = ToolExecutor::new();
    let mut config = Config::default();
    config
        .mcp_servers
        .insert("ghost".into(), stdio_config(dir.path(), &script));
    let (count, _servers, _failures) = register_mcp_tools(&mut executor, &config).await;
    assert!(count >= 1, "expected at least one MCP tool, got {count}");
    assert!(executor.get("ghost_echo").is_some());
    assert!(executor.get("ghost_bare").is_some());
    assert!(
        executor.get("ghost_nullschema").is_some(),
        "null inputSchema should fall back to an empty object schema"
    );
    assert!(
        executor.get("ghost_nodesc").is_some(),
        "missing description should still register"
    );

    let ctx = whycodes_core::ToolContext::new(dir.path().to_string_lossy().into_owned());
    let call = whycodes_core::types::ToolCall {
        id: "t1".into(),
        name: "ghost_echo".into(),
        arguments: serde_json::json!({"text": "hi"}),
    };
    let result = executor
        .execute(&call, &ctx, &whycodes_core::types::PermissionSet::default())
        .await;
    assert!(!result.is_error, "{result:?}");
    assert!(
        result.content.contains("echo:") || result.content.contains("hi"),
        "{}",
        result.content
    );
}

#[test]
fn mcp_helpers_map_error_and_required_field() {
    assert_eq!(python_bin(true), "/usr/bin/python3");
    assert_eq!(python_bin(false), "python3");
    assert_eq!(
        python_from_with(&["python3", "python"], |_| false, "python3"),
        "python3"
    );
    assert_eq!(
        python_from_with(&["python3", "python"], |c| c == "python", "python3"),
        "python"
    );
    assert!(!command_on_path_with("python3", None, None, |_| true));
    assert!(command_on_path_with(
        "python3",
        Some("/usr/bin"),
        None,
        |p| p.file_name().and_then(|n| n.to_str()) == Some("python3"),
    ));
    assert!(!command_on_path_with(
        "python3",
        Some(r"C:\shim"),
        Some(".EXE;.CMD"),
        |p| p.file_name().and_then(|n| n.to_str()) == Some("python3"),
    ));
    assert!(command_on_path_with(
        "python",
        Some(r"C:\Python"),
        Some(".EXE;.CMD"),
        |p| p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("python.exe")),
    ));
    assert_eq!(mcp_call_error(Ok("ok".into())).expect("ok"), "ok");
    let err = mcp_call_error(Err(whycodes_mcp::McpError::msg("boom"))).unwrap_err();
    assert!(err.contains("boom"), "{err}");
    assert_eq!(
        required_mcp_field(Some("cmd"), "missing").expect("present"),
        "cmd"
    );
    let missing = required_mcp_field(None, "stdio MCP server missing `command`").unwrap_err();
    assert!(missing.to_string().contains("command"), "{missing}");
    assert_eq!(stdio_command(Some("cmd")), "cmd");
    assert_eq!(stdio_command(None), "");
}

#[tokio::test]
async fn register_stdio_list_tools_error_skips_server() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_stdio_script(dir.path(), &stdio_list_error_script());
    let mut executor = ToolExecutor::new();
    let mut config = Config::default();
    config
        .mcp_servers
        .insert("ghost".into(), stdio_config(dir.path(), &script));
    let (count, _servers, _failures) = register_mcp_tools(&mut executor, &config).await;
    assert_eq!(count, 0);
    assert!(executor.get("ghost_echo").is_none());
}

#[tokio::test]
async fn a_server_that_never_answers_is_dropped_after_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let silent = write_stdio_script(dir.path(), "import time\ntime.sleep(60)\n");
    let echo_dir = tempfile::tempdir().unwrap();
    let echo = write_stdio_script(echo_dir.path(), &stdio_echo_script());
    let mut executor = ToolExecutor::new();
    let mut config = Config::default();
    config
        .mcp_servers
        .insert("silent".into(), stdio_config(dir.path(), &silent));
    config
        .mcp_servers
        .insert("ghost".into(), stdio_config(echo_dir.path(), &echo));
    let started = std::time::Instant::now();
    let (count, servers, failures) =
        register_mcp_tools_within(&mut executor, &config, Duration::from_secs(5)).await;
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(count >= 1, "the answering server still loads");
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].name, "ghost");
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].server, "silent");
    assert!(
        failures[0].error.contains("no answer within"),
        "{failures:?}"
    );
    assert!(
        failures[0].hint.contains("whycodes mcp remove silent"),
        "{failures:?}"
    );
    assert!(executor.get("ghost_echo").is_some());

    let err = start_server(
        &stdio_config(dir.path(), &silent),
        Duration::from_millis(300),
    )
    .await
    .err()
    .expect("times out")
    .to_string();
    assert!(err.contains("no answer within"), "{err}");
}

#[tokio::test]
async fn register_unresolved_transport_logs_err_detail() {
    let mut executor = ToolExecutor::new();
    let mut config = Config::default();
    config.mcp_servers.insert(
        "ghost-bad".into(),
        McpServerConfig {
            transport: None,
            command: None,
            args: Vec::new(),
            env: None,
            cwd: None,
            url: None,
            headers_helper: None,
            headers: None,
        },
    );
    let (count, _servers, _failures) = register_mcp_tools(&mut executor, &config).await;
    assert_eq!(count, 0);
}

#[test]
fn bridge_tool_name_keeps_valid_names_and_fixes_the_rest() {
    // Valid names are stable API: unchanged.
    assert_eq!(
        bridge_tool_name("github", "create_issue"),
        "github_create_issue"
    );
    assert_eq!(bridge_tool_name("fs-2", "read-file"), "fs-2_read-file");
    // Dots, slashes, spaces and non-ASCII are rejected by OpenAI-compatible APIs.
    assert_eq!(
        bridge_tool_name("acme.io", "repo/list"),
        "acme_io_repo_list"
    );
    assert_eq!(bridge_tool_name("my server", "çek"), "my_server__ek");

    let long = "x".repeat(80);
    let a = bridge_tool_name("srv", &format!("{long}_alpha"));
    let b = bridge_tool_name("srv", &format!("{long}_beta"));
    assert_eq!(a.len(), 64);
    assert_eq!(b.len(), 64);
    assert_ne!(a, b, "long siblings stay distinct");
    assert_eq!(
        a,
        bridge_tool_name("srv", &format!("{long}_alpha")),
        "stable"
    );
    assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    assert_eq!(
        bridge_tool_name("s", &"y".repeat(62)).len(),
        64,
        "64 fits as is"
    );
}

fn remote(headers: Option<HashMap<String, String>>) -> McpServerConfig {
    McpServerConfig {
        transport: Some(McpTransportKind::Http),
        command: None,
        args: vec![],
        env: None,
        cwd: None,
        url: Some("https://mcp.example.com/mcp".into()),
        headers_helper: None,
        headers,
    }
}

#[tokio::test]
async fn oauth_bearer_is_added_to_remote_servers_only() {
    let dir = tempfile::tempdir().unwrap();
    // No stored token: nothing added.
    let plain = with_oauth_header("docs", remote(None), dir.path()).await;
    assert!(plain.headers.unwrap().is_empty());

    let store = dir.path().join("mcp");
    std::fs::create_dir_all(&store).unwrap();
    let file = store.join("auth.json");
    std::fs::write(
        &file,
        r#"{"providers":{"mcp:docs":{"method":"oauth","token":{"access_token":"tok"}}}}"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let authed = with_oauth_header("docs", remote(None), dir.path()).await;
    assert_eq!(authed.headers.unwrap()["Authorization"], "Bearer tok");

    let own = HashMap::from([("authorization".to_string(), "Bearer mine".to_string())]);
    let kept = with_oauth_header("docs", remote(Some(own)), dir.path()).await;
    assert_eq!(kept.headers.unwrap()["authorization"], "Bearer mine");

    let local = with_oauth_header("docs", server(McpTransportKind::Stdio), dir.path()).await;
    assert!(local.headers.is_none());
}

#[test]
fn unauthorized_connects_suggest_login() {
    assert_eq!(
        connect_hint(
            "docs",
            "MCP HTTP error 401 Unauthorized for method 'initialize'"
        ),
        "run `whycodes mcp login docs`"
    );
    assert_eq!(connect_hint("docs", "connection refused"), "");
    let spawn = connect_hint(
        "git",
        r#"failed to spawn MCP server "npx": program not found"#,
    );
    assert!(spawn.contains("full path"), "{spawn}");
    let silent = connect_hint("git", "no answer within 60 s");
    assert!(silent.contains("whycodes mcp remove git"), "{silent}");
}

#[tokio::test]
async fn a_package_runner_without_a_package_fails_at_once() {
    let mut bare = server(McpTransportKind::Stdio);
    bare.command = Some("npx".into());
    bare.args = Vec::new();
    let err = connect_mcp_server(&bare).await.err().expect("refused");
    assert!(err.to_string().contains("needs the package"), "{err}");
}

#[tokio::test]
async fn a_slow_server_joins_in_a_second_stage_instead_of_holding_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let silent = write_stdio_script(dir.path(), "import time\ntime.sleep(60)\n");
    let echo_dir = tempfile::tempdir().unwrap();
    let echo = write_stdio_script(echo_dir.path(), &stdio_echo_script());
    let mut config = Config::default();
    config
        .mcp_servers
        .insert("silent".into(), stdio_config(dir.path(), &silent));
    config
        .mcp_servers
        .insert("ghost".into(), stdio_config(echo_dir.path(), &echo));
    let info = config.get_agent("build").cloned().unwrap();
    let mut agent = crate::Agent::new(info);
    let started = std::time::Instant::now();
    let first = agent
        .begin_mcp_load_staged(&config, Duration::from_secs(6), Duration::from_secs(3))
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "did not wait for the slow one"
    );
    assert!(first.failures().is_empty(), "{:?}", first.failures());
    agent.finish_mcp_load(first.clone());
    assert!(
        agent
            .tool_executor_defs_readonly()
            .iter()
            .any(|d| d.name == "ghost_echo"),
        "fast tools are in"
    );
    let names = |a: &crate::Agent| {
        a.mcp_servers()
            .iter()
            .map(|s| s.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&agent), ["ghost"]);

    let later = first
        .take_later()
        .expect("the slow server is still connecting");
    assert!(first.take_later().is_none(), "handed out once");
    let complete = later.await;
    assert_eq!(complete.failures().len(), 1);
    assert_eq!(complete.failures()[0].server, "silent");
    agent.finish_mcp_load(complete);
    assert!(
        agent
            .tool_executor_defs_readonly()
            .iter()
            .any(|d| d.name == "ghost_echo"),
        "kept in the full load"
    );

    // Everything done inside the window: one stage.
    let mut quick = Config::default();
    quick
        .mcp_servers
        .insert("ghost".into(), stdio_config(echo_dir.path(), &echo));
    let only = agent
        .begin_mcp_load_staged(&quick, Duration::from_secs(10), Duration::from_secs(10))
        .await;
    assert!(only.take_later().is_none());
}

#[tokio::test]
async fn all_connects_waits_for_the_rest() {
    let rest: McpRest = Box::pin(async {
        let mut later = McpConnects::default();
        later.failures.push(McpFailure {
            server: "slow".into(),
            error: "no answer within 60 s".into(),
            hint: String::new(),
        });
        later
    });
    let all = all_connects(McpConnects::default(), Some(rest)).await;
    assert_eq!(all.failures.len(), 1);
    let none = all_connects(McpConnects::default(), None).await;
    assert!(none.failures.is_empty());
}

#[tokio::test]
async fn probe_lists_tools_and_reports_the_servers_that_fail() {
    let dir = tempfile::tempdir().unwrap();
    let echo = write_stdio_script(dir.path(), &stdio_echo_script());
    let mut missing = stdio_config(dir.path(), &echo);
    missing.command = Some("whycodes-no-such-mcp-binary".into());
    let mut config = Config::default();
    config
        .mcp_servers
        .insert("ghost".into(), stdio_config(dir.path(), &echo));
    config.mcp_servers.insert("absent".into(), missing);

    let probes = probe_mcp_servers(&config, Duration::from_secs(30)).await;
    let names: Vec<&str> = probes.iter().map(|p| p.server.as_str()).collect();
    assert_eq!(names, ["absent", "ghost"]);
    let failure = probes[0].outcome.as_ref().unwrap_err();
    assert_eq!(failure.server, "absent");
    assert!(!failure.error.is_empty());
    let tools = probes[1].outcome.as_ref().unwrap();
    assert!(tools.iter().any(|t| t.name == "echo"), "{tools:?}");
    assert_eq!(bound_tool_name("ghost", "echo"), "ghost_echo");
    assert!(
        probe_mcp_servers(&Config::default(), Duration::from_secs(1))
            .await
            .is_empty()
    );
}

#[test]
fn start_timeout_takes_seconds_in_range_from_the_environment() {
    let from = |v: &str| start_timeout_from(Some(v.to_string()));
    assert_eq!(start_timeout_from(None), SERVER_START_TIMEOUT);
    assert_eq!(from(" 5 "), Duration::from_secs(5));
    assert_eq!(from("600"), Duration::from_secs(600));
    for ignored in ["0", "601", "-3", "soon", ""] {
        assert_eq!(from(ignored), SERVER_START_TIMEOUT, "{ignored:?}");
    }
    assert_eq!(server_start_timeout(), SERVER_START_TIMEOUT);
}

/// Host-shell commands for the `headers_helper` tests: one that prints two
/// headers (the second from the server-name variable), and one that outlives
/// a short limit.
#[cfg(windows)]
const HELPER_PRINTS: &str = "echo X-Token: abc& echo AUTHORIZATION: Bearer %WHYCODES_MCP_SERVER%";
#[cfg(not(windows))]
const HELPER_PRINTS: &str =
    "echo 'X-Token: abc'; echo \"AUTHORIZATION: Bearer $WHYCODES_MCP_SERVER\"";
#[cfg(windows)]
const HELPER_SLOW: &str = "ping -n 6 127.0.0.1 >nul";
#[cfg(not(windows))]
const HELPER_SLOW: &str = "sleep 5";

fn remote_with_helper(command: &str) -> McpServerConfig {
    let mut server = remote(Some(HashMap::from([
        ("authorization".to_string(), "Bearer stale".to_string()),
        ("X-Keep".to_string(), "1".to_string()),
    ])));
    server.headers_helper = Some(command.to_string());
    server
}

#[test]
fn helper_output_is_json_or_name_value_lines() {
    let json = parse_helper_headers(r#" {"Authorization": "Bearer t", "X-Org": "acme"} "#).unwrap();
    assert_eq!(json["Authorization"], "Bearer t");
    assert_eq!(json["X-Org"], "acme");
    let lines = parse_helper_headers("Authorization: Bearer a:b\n\n  X-Org :acme  \n").unwrap();
    assert_eq!(lines["Authorization"], "Bearer a:b");
    assert_eq!(lines["X-Org"], "acme");

    // Errors name the problem and never the output, which holds credentials.
    for (printed, problem) in [
        ("  \n", "printed no headers"),
        (r#"{"Authorization": 5}"#, "not an object of strings"),
        ("secret-token-without-a-name", "not `Name: value`"),
        (": secret-value", "not `Name: value`"),
    ] {
        let err = parse_helper_headers(printed).unwrap_err().to_string();
        assert!(err.contains(problem), "{printed:?}: {err}");
        assert!(!err.contains("secret"), "{err}");
    }
}

#[tokio::test]
async fn a_headers_helper_adds_and_replaces_headers_on_remote_servers() {
    // No helper, and a helper on a stdio server: nothing runs.
    let plain = with_helper_headers("docs", remote(None)).await.unwrap();
    assert!(plain.headers.is_none());
    let dir = tempfile::tempdir().unwrap();
    let mut stdio = stdio_config(dir.path(), &dir.path().join("server.py"));
    stdio.headers_helper = Some("exit 9".into());
    assert!(
        with_helper_headers("local", stdio)
            .await
            .unwrap()
            .headers
            .is_none()
    );

    let ready = with_helper_headers("docs", remote_with_helper(HELPER_PRINTS))
        .await
        .unwrap();
    let headers = ready.headers.unwrap();
    assert_eq!(headers["X-Token"], "abc");
    assert_eq!(headers["X-Keep"], "1");
    // The helper's value wins over the configured one, whatever the case.
    assert_eq!(headers["AUTHORIZATION"], "Bearer docs");
    assert!(!headers.contains_key("authorization"));

    let failed = with_helper_headers("docs", remote_with_helper("exit 3"))
        .await
        .unwrap_err()
        .to_string();
    assert!(failed.contains("headers_helper failed"), "{failed}");
    let limit = Duration::from_millis(300);
    let slow = with_helper_headers_within("docs", remote_with_helper(HELPER_SLOW), limit)
        .await
        .unwrap_err()
        .to_string();
    assert!(slow.contains("gave no answer within 0.3 s"), "{slow}");
}

#[tokio::test]
async fn a_failing_headers_helper_fails_that_server_with_a_hint() {
    let mut config = Config::default();
    config
        .mcp_servers
        .insert("broken".into(), remote_with_helper("exit 3"));
    // A helper that works: the connect goes on (and fails at this address).
    let mut unreachable = remote_with_helper(HELPER_PRINTS);
    unreachable.url = Some("http://127.0.0.1:1/mcp".into());
    config.mcp_servers.insert("unreachable".into(), unreachable);

    let probes = probe_mcp_servers(&config, Duration::from_secs(20)).await;
    let broken = probes[0].outcome.as_ref().unwrap_err();
    assert_eq!(broken.server, "broken");
    assert!(broken.error.contains("headers_helper failed"), "{broken:?}");
    assert!(broken.hint.contains("in a terminal"), "{broken:?}");
    let unreachable = probes[1].outcome.as_ref().unwrap_err();
    assert!(
        !unreachable.error.contains("headers_helper"),
        "{unreachable:?}"
    );
}
