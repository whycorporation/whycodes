use super::*;

#[test]
fn unknown_transport_is_rejected_by_parser_path() {
    assert!(parse_mcp_transport(Some("bogus")).is_err());
}

#[test]
fn mcp_transport_and_header_helpers() {
    assert!(parse_mcp_transport(None).unwrap().is_none());
    assert!(matches!(
        parse_mcp_transport(Some("stdio")).unwrap(),
        Some(whycodes_config::McpTransportKind::Stdio)
    ));
    assert!(matches!(
        parse_mcp_transport(Some("local")).unwrap(),
        Some(whycodes_config::McpTransportKind::Stdio)
    ));
    assert!(matches!(
        parse_mcp_transport(Some("http")).unwrap(),
        Some(whycodes_config::McpTransportKind::Http)
    ));
    assert!(matches!(
        parse_mcp_transport(Some("streamable-http")).unwrap(),
        Some(whycodes_config::McpTransportKind::Http)
    ));
    assert!(matches!(
        parse_mcp_transport(Some("remote")).unwrap(),
        Some(whycodes_config::McpTransportKind::Http)
    ));
    assert!(matches!(
        parse_mcp_transport(Some("sse")).unwrap(),
        Some(whycodes_config::McpTransportKind::Sse)
    ));
    assert!(matches!(
        parse_mcp_transport(Some("auto")).unwrap(),
        Some(whycodes_config::McpTransportKind::Auto)
    ));

    assert!(parse_mcp_headers(&[]).unwrap().is_none());
    let map = parse_mcp_headers(&["Auth: Bearer x".into(), "X-A: 1".into()]).unwrap();
    let map = map.expect("headers");
    assert_eq!(map.get("Auth").map(String::as_str), Some("Bearer x"));
    assert_eq!(map.get("X-A").map(String::as_str), Some("1"));
    assert!(parse_mcp_headers(&["no-colon".into()]).is_err());
}

#[test]
fn mcp_printer_helpers() {
    assert!(mcp_remote_line("fs", "http", "https://x").contains("https://x"));
    assert!(mcp_stdio_line("fs", "npx", &[]).contains("npx"));
    assert!(mcp_stdio_line("fs", "npx", &["-y".into(), "pkg".into()]).contains("pkg"));
    assert!(mcp_saved_remote_line("fs", "https://x").contains("remote"));
    assert!(mcp_saved_stdio_line("fs", "npx", "-y pkg").contains("stdio"));
    assert!(mcp_removed_line("fs").contains("removed"));
    assert!(mcp_not_found_line("fs").contains("not found"));
    assert!(missing_mcp_endpoint(None, None));
    assert!(!missing_mcp_endpoint(Some("https://x"), None));
    assert!(!missing_mcp_endpoint(None, Some("npx")));
    let empty = mcp_empty_lines();
    assert!(empty.iter().any(|l| l.contains("No MCP servers")));
    assert!(
        empty
            .iter()
            .any(|l| l.contains("streamable") || l.contains("--url"))
    );
    assert!(mcp_configured_header().contains("Configured"));
}

#[tokio::test]
async fn cmd_mcp_list_add_remove_roundtrip() {
    let _home = crate::cmd::helpers::IsolatedHome::new();
    cmd_mcp(&McpCmd::List).await.unwrap();
    let err = cmd_mcp(&McpCmd::Add {
        name: "fs".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: None,
        transport: None,
        headers: vec![],
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("command") || err.to_string().contains("url"));
    let err = cmd_mcp(&McpCmd::Add {
        name: "fs".into(),
        command: Some("npx".into()),
        command_args: Vec::new(),
        args: None,
        url: Some("https://example.test/mcp".into()),
        transport: None,
        headers: vec![],
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("not both"));

    cmd_mcp(&McpCmd::Add {
        name: "fs".into(),
        command: Some("npx".into()),
        command_args: Vec::new(),
        args: Some("-y pkg".into()),
        url: None,
        transport: Some("stdio".into()),
        headers: vec![],
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::Add {
        name: "remote".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: Some("https://example.test/mcp".into()),
        transport: Some("http".into()),
        headers: vec!["Authorization: Bearer x".into()],
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::List).await.unwrap();
    cmd_mcp(&McpCmd::Remove {
        name: "missing".into(),
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::Remove { name: "fs".into() })
        .await
        .unwrap();
    cmd_mcp(&McpCmd::Remove {
        name: "remote".into(),
    })
    .await
    .unwrap();
}

/// Linux lets a process delete its own cwd. `mcp serve` then falls back to
/// `.` instead of panicking. Windows refuses to remove the cwd, so this arm
/// is host-only (the coverage job is Linux).
#[cfg(unix)]
#[test]
fn mcp_serve_cwd_uses_dot_when_cwd_is_gone() {
    let prev = std::env::current_dir().expect("cwd");
    let dir = tempfile::tempdir().expect("tempdir");
    let gone = dir.path().join("missing-cwd");
    std::fs::create_dir(&gone).unwrap();
    std::env::set_current_dir(&gone).unwrap();
    std::fs::remove_dir(&gone).unwrap();
    let cwd = mcp_serve_cwd();
    if let Err(err) = std::env::set_current_dir(&prev) {
        panic!("restore cwd: {err}");
    }
    assert_eq!(cwd, ".");
}

#[tokio::test]
async fn mcp_login_and_logout() {
    let home = crate::cmd::helpers::IsolatedHome::new();
    let err = cmd_mcp(&McpCmd::Login {
        name: "nope".into(),
    })
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("no MCP server named 'nope'"),
        "{err}"
    );

    cmd_mcp(&McpCmd::Add {
        name: "local".into(),
        command: Some("node".into()),
        command_args: Vec::new(),
        args: None,
        url: None,
        transport: None,
        headers: vec![],
    })
    .await
    .unwrap();
    let err = cmd_mcp(&McpCmd::Login {
        name: "local".into(),
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("local (stdio) server"), "{err}");

    // Port 0 cannot be connected to: discovery finds no authorization server.
    cmd_mcp(&McpCmd::Add {
        name: "remote".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: Some("http://127.0.0.1:0/mcp".into()),
        transport: Some("http".into()),
        headers: vec![],
    })
    .await
    .unwrap();
    let config = Config::load_or_create().unwrap();
    assert_eq!(
        mcp_login_url(&config, "remote").unwrap(),
        "http://127.0.0.1:0/mcp"
    );
    let err = cmd_mcp(&McpCmd::Login {
        name: "remote".into(),
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("authorization server"), "{err}");

    cmd_mcp(&McpCmd::Logout {
        name: "remote".into(),
    })
    .await
    .unwrap();
    let store = home.dir().join("mcp");
    std::fs::create_dir_all(&store).unwrap();
    let file = store.join("auth.json");
    std::fs::write(
        &file,
        r#"{"providers":{"mcp:remote":{"method":"oauth","token":{"access_token":"t"}}}}"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    cmd_mcp(&McpCmd::Logout {
        name: "remote".into(),
    })
    .await
    .unwrap();
    assert!(
        !std::fs::read_to_string(&file)
            .unwrap()
            .contains("mcp:remote")
    );

    assert!(mcp_login_start_line("x").contains("browser"));
    assert!(mcp_login_done_line("x").contains("Signed in"));
    assert!(mcp_logout_line("x", true).contains("Removed"));
    assert!(mcp_logout_line("x", false).contains("No OAuth token"));
}

#[tokio::test]
async fn cmd_mcp_add_keeps_dash_args_and_refuses_a_bare_package_runner() {
    let _home = crate::cmd::helpers::IsolatedHome::new();
    let add = |command_args: Vec<String>| McpCmd::Add {
        name: "git".into(),
        command: Some("npx".into()),
        command_args,
        args: None,
        url: None,
        transport: None,
        headers: vec![],
    };
    let err = cmd_mcp(&add(Vec::new())).await.unwrap_err();
    assert!(err.to_string().contains("needs the package"), "{err}");

    cmd_mcp(&add(vec!["-y".into(), "@scope/server git".into()]))
        .await
        .unwrap();
    let saved = whycodes_config::Config::load_global_raw().unwrap();
    assert_eq!(saved.mcp_servers["git"].args, ["-y", "@scope/server git"]);
}

#[test]
fn args_keep_quoted_parts_together() {
    assert_eq!(
        split_args(r#"-y "C:\My Tools\server.js"  --name 'two words' plain"#),
        [
            "-y",
            r"C:\My Tools\server.js",
            "--name",
            "two words",
            "plain"
        ]
    );
    assert_eq!(split_args(r#"empty "" end"#), ["empty", "", "end"]);
    assert_eq!(split_args("   "), Vec::<String>::new());
    assert_eq!(
        split_args(r#"open "unclosed rest"#),
        ["open", "unclosed rest"]
    );
}

#[test]
fn tool_lines_show_the_bound_name_and_arguments() {
    let tool = |schema: serde_json::Value, description: Option<&str>| whycodes_mcp::McpTool {
        name: "search".into(),
        description: description.map(str::to_string),
        input_schema: schema,
    };
    let schema = serde_json::json!({
        "type": "object",
        "properties": {"query": {}, "limit": {}},
        "required": ["query"],
    });
    let line = mcp_tool_line("docs", &tool(schema, Some("Find pages\nSecond line")));
    assert!(line.contains("docs_search("), "{line}");
    assert!(line.contains("query") && line.contains("limit?"), "{line}");
    assert!(!line.contains("query?"), "{line}");
    assert!(line.ends_with("Find pages"), "{line}");
    // No schema and no description: just the name, no trailing spaces.
    let bare = mcp_tool_line("docs", &tool(serde_json::Value::Null, None));
    assert_eq!(bare, "  docs_search()");
}

#[test]
fn probe_lines_cover_tools_and_failures() {
    use whycodes_agent::mcp_load::{McpFailure, McpProbe};
    let listed = McpProbe {
        server: "docs".into(),
        outcome: Ok(vec![whycodes_mcp::McpTool {
            name: "search".into(),
            description: None,
            input_schema: serde_json::json!({}),
        }]),
    };
    let lines = mcp_probe_lines(&listed);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("docs") && lines[0].contains("1 tools"));
    let failure = |hint: &str| McpProbe {
        server: "stuck".into(),
        outcome: Err(McpFailure {
            server: "stuck".into(),
            error: "no answer within 60 s".into(),
            hint: hint.into(),
        }),
    };
    let lines = mcp_probe_lines(&failure("run it by hand"));
    assert!(lines[0].contains("no answer within 60 s"), "{lines:?}");
    assert_eq!(lines[1], "  run it by hand");
    assert_eq!(mcp_probe_lines(&failure("")).len(), 1);
}

#[tokio::test]
async fn cmd_mcp_tools_reports_missing_and_failing_servers() {
    let _home = crate::cmd::helpers::IsolatedHome::new();
    // Nothing configured: the same lines as `mcp list`, and no error.
    cmd_mcp(&McpCmd::Tools { name: None }).await.unwrap();
    let err = cmd_mcp(&McpCmd::Tools {
        name: Some("nope".into()),
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("not found"), "{err}");

    cmd_mcp(&McpCmd::Add {
        name: "absent".into(),
        command: Some("whycodes-no-such-mcp-binary".into()),
        command_args: Vec::new(),
        args: None,
        url: None,
        transport: None,
        headers: vec![],
    })
    .await
    .unwrap();
    for name in [None, Some("absent".to_string())] {
        let err = cmd_mcp(&McpCmd::Tools { name }).await.unwrap_err();
        assert!(
            err.to_string().contains("1 MCP server(s) did not connect"),
            "{err}"
        );
    }
}

#[test]
fn long_tool_descriptions_are_cut_and_failures_read_as_name_then_error() {
    let long = "x".repeat(250);
    let tool = whycodes_mcp::McpTool {
        name: "search".into(),
        description: Some(format!("{long}\nsecond line")),
        input_schema: serde_json::json!({}),
    };
    let line = mcp_tool_line("docs", &tool);
    assert!(line.ends_with('…'), "{line}");
    let about = line.rsplit("  ").next().unwrap();
    assert_eq!(about.chars().count(), 100, "{about}");
    // A description that fits is shown whole.
    assert_eq!(short_line("fits"), "fits");

    let failed = whycodes_agent::mcp_load::McpProbe {
        server: "stuck".into(),
        outcome: Err(whycodes_agent::mcp_load::McpFailure {
            server: "stuck".into(),
            error: "no answer".into(),
            hint: String::new(),
        }),
    };
    let line = mcp_probe_lines(&failed).remove(0);
    let plain: String = line
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .collect();
    assert!(
        plain.contains("stuck") && plain.contains(": ") && plain.contains("no answer"),
        "{plain}"
    );
}
