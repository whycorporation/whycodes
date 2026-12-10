use super::*;
use crate::args::Cli;
use clap::Parser;
use std::collections::HashMap;
use whycodes_config::Config;
use whycodes_core::types::{ProviderConfig, ProviderCredentials};

#[test]
fn empty_openai_env_still_wins_over_missing_config() {
    let cfg = Config::default();
    assert_eq!(
        key_from_env_and_config("openai", &cfg, |k| {
            (k == "OPENAI_API_KEY").then(String::new)
        })
        .as_deref(),
        Some("")
    );
    assert_eq!(key_from_env_and_config("openai", &cfg, |_| None), None);
    assert_eq!(
        key_from_env_and_config("anthropic", &cfg, |k| {
            (k == "ANTHROPIC_API_KEY").then(String::new)
        }),
        None
    );
}

#[test]
fn credential_candidates_and_next_after() {
    let mut cfg = Config::default();
    cfg.providers.insert(
        "openai".into(),
        ProviderConfig {
            name: "openai".into(),
            api_key: Some("cfg-key".into()),
            api_base: None,
            base_url: None,
            headers: None,
            models: vec![],
            tool_arguments: None,
            extra: Default::default(),
            credentials: ProviderCredentials {
                order: vec!["interactive".into(), "ci".into()],
                reserve: 0.1,
                env: HashMap::from([
                    ("interactive".into(), "OPENAI_API_KEY".into()),
                    ("ci".into(), "OPENAI_CI_API_KEY".into()),
                ]),
            },
        },
    );
    let lookup = |k: &str| match k {
        "OPENAI_API_KEY" => Some("sk-live".into()),
        "OPENAI_CI_API_KEY" => Some("sk-ci".into()),
        _ => None,
    };
    let cands = credential_candidates_for_lane("openai", &cfg, lookup, false);
    assert_eq!(cands.len(), 3, "{cands:?}");
    assert_eq!(cands[0].name, "interactive");
    assert_eq!(cands[0].secret, "sk-live");
    assert_eq!(cands[1].name, "ci");
    assert_eq!(cands[1].secret, "sk-ci");
    assert_eq!(cands[2].name, "config");
    assert_eq!(cands[2].secret, "cfg-key");
    let ci_first = credential_candidates_for_lane("openai", &cfg, lookup, true);
    assert_eq!(ci_first[0].name, "ci");
    assert_eq!(ci_first[1].name, "interactive");

    let _home = IsolatedHome::new();
    assert_eq!(
        key_from_env_and_config("openai", &cfg, lookup).as_deref(),
        Some("sk-live")
    );
    let prev_live = std::env::var_os("OPENAI_API_KEY");
    let prev_ci = std::env::var_os("OPENAI_CI_API_KEY");
    let prev_lane = std::env::var_os("WHYCODES_CREDENTIAL_LANE");
    unsafe {
        std::env::set_var("OPENAI_API_KEY", "sk-live");
        std::env::set_var("OPENAI_CI_API_KEY", "sk-ci");
        std::env::set_var("WHYCODES_CREDENTIAL_LANE", "interactive");
    }
    let next = next_credential_after("openai", &cfg, "sk-live").expect("ci follows interactive");
    assert_eq!(next.name, "ci");
    assert_eq!(next.secret, "sk-ci");
    assert!(next_credential_after("openai", &cfg, "sk-ci").is_some());
    assert!(next_credential_after("openai", &cfg, "missing").is_none());
    let agent = Agent::new(whycodes_core::types::AgentInfo {
        name: "build".into(),
        description: String::new(),
        mode: whycodes_core::types::AgentMode::Primary,
        permission: Default::default(),
        model: None,
        system_prompt: None,
        temperature: None,
        top_p: None,
    });
    apply_sticky_credential(&agent, "openai", &cfg, "sk-live");
    assert_eq!(agent.sticky_credential().as_deref(), Some("interactive"));
    apply_sticky_credential(&agent, "openai", &cfg, "");
    assert_eq!(agent.sticky_credential().as_deref(), Some("interactive"));
    unsafe {
        match prev_live {
            Some(v) => std::env::set_var("OPENAI_API_KEY", v),
            None => std::env::remove_var("OPENAI_API_KEY"),
        }
        match prev_ci {
            Some(v) => std::env::set_var("OPENAI_CI_API_KEY", v),
            None => std::env::remove_var("OPENAI_CI_API_KEY"),
        }
        match prev_lane {
            Some(v) => std::env::set_var("WHYCODES_CREDENTIAL_LANE", v),
            None => std::env::remove_var("WHYCODES_CREDENTIAL_LANE"),
        }
    }
}

#[test]
fn resolve_dir_falls_back_to_cwd() {
    let cli = Cli::try_parse_from(["whycodes"]).unwrap();
    let dir = resolve_dir(&cli);
    assert!(dir.is_absolute() || dir.as_os_str() == ".");
    let cfg = Config::default();
    assert!(!resolve_provider(&cli, &cfg).is_empty());
    assert!(!resolve_model(&cli, &cfg).is_empty());
    assert!(!resolve_agent(&cli, &cfg).is_empty());
}

#[test]
fn turn_event_to_ci_covers_remaining_arms() {
    use whycodes_core::types::Usage;
    assert!(matches!(
        turn_event_to_ci(TurnEvent::TextDelta("x".into())),
        Some(CiEvent::TextDelta { .. })
    ));
    assert!(matches!(
        turn_event_to_ci(TurnEvent::ThinkingDelta("t".into())),
        Some(CiEvent::ThinkingDelta { .. })
    ));
    assert!(matches!(
        turn_event_to_ci(TurnEvent::ToolStart {
            id: "1".into(),
            name: "read".into(),
            input: serde_json::json!({}),
        }),
        Some(CiEvent::ToolStart { .. })
    ));
    assert!(matches!(
        turn_event_to_ci(TurnEvent::ToolEnd {
            id: "1".into(),
            content: "ok".into(),
            is_error: false,
        }),
        Some(CiEvent::ToolEnd { .. })
    ));
    assert!(matches!(
        turn_event_to_ci(TurnEvent::Usage(Usage::default())),
        Some(CiEvent::Usage { .. })
    ));
    assert!(matches!(
        turn_event_to_ci(TurnEvent::Status("s".into())),
        Some(CiEvent::Status { .. })
    ));
    let intent = turn_event_to_ci(TurnEvent::Intent {
        kind: "change".into(),
        confidence: 0.9,
        badge: "C".into(),
        notice_kind: "info".into(),
        notice: "n".into(),
    })
    .unwrap();
    if let CiEvent::Status { message } = intent {
        assert!(message.contains("intent:change"), "{message}");
        assert!(message.contains("badge=C"), "{message}");
    } else {
        panic!("{intent:?}");
    }
    assert!(matches!(
        turn_event_to_ci(TurnEvent::Cancelled),
        Some(CiEvent::Cancelled)
    ));
    let conflict = turn_event_to_ci(TurnEvent::FileConflict {
        path: "a.rs".into(),
        claimant: "w1".into(),
        owner: "w2".into(),
    })
    .unwrap();
    if let CiEvent::Status { message } = conflict {
        assert!(message.contains("file_conflict"), "{message}");
    }
    let swarm = turn_event_to_ci(TurnEvent::SwarmStatus {
        active: 1,
        total: 2,
        message: String::new(),
    })
    .unwrap();
    if let CiEvent::Status { message } = swarm {
        assert!(message.contains("swarm active=1"), "{message}");
    }
    let swarm_msg = turn_event_to_ci(TurnEvent::SwarmStatus {
        active: 1,
        total: 2,
        message: "custom".into(),
    })
    .unwrap();
    if let CiEvent::Status { message } = swarm_msg {
        assert_eq!(message, "custom");
    }
    let bg = turn_event_to_ci(TurnEvent::Background {
        id: "j1".into(),
        status: "running".into(),
        summary: "echo".into(),
    })
    .unwrap();
    if let CiEvent::Status { message } = bg {
        assert!(message.contains("bg j1"), "{message}");
    }
    assert!(matches!(
        turn_event_to_ci(TurnEvent::EnqueuePrompt {
            text: "next".into()
        }),
        Some(CiEvent::Status { .. })
    ));
    assert!(matches!(
        turn_event_to_ci(TurnEvent::SwarmMessage {
            from: "a".into(),
            to: "b".into(),
            text: "hi".into(),
        }),
        Some(CiEvent::Status { .. })
    ));
    assert!(matches!(
        turn_event_to_ci(TurnEvent::FileStale {
            path: "x".into(),
            reader: "r".into(),
            writer: "w".into(),
        }),
        Some(CiEvent::Status { .. })
    ));
    assert!(matches!(
        turn_event_to_ci(TurnEvent::PermissionAsk {
            request_id: "p".into(),
            tool_name: "bash".into(),
            detail: String::new(),
        }),
        Some(CiEvent::Status { .. })
    ));
    assert!(matches!(
        turn_event_to_ci(TurnEvent::QuestionAsk {
            request_id: "q".into(),
            questions: serde_json::json!([]),
        }),
        Some(CiEvent::Status { .. })
    ));
    for update in [
        whycodes_core::PanelUpdate::Clear,
        whycodes_core::PanelUpdate::File {
            path: "a.rs".into(),
            text: String::new(),
        },
        whycodes_core::PanelUpdate::Diff {
            path: "a.rs".into(),
            unified: String::new(),
        },
        whycodes_core::PanelUpdate::Mermaid {
            source: String::new(),
        },
    ] {
        assert!(matches!(
            turn_event_to_ci(TurnEvent::Panel(update)),
            Some(CiEvent::Status { .. })
        ));
    }
    assert!(matches!(
        turn_event_to_ci(TurnEvent::Subagent {
            id: "s".into(),
            kind: "explore".into(),
            description: "d".into(),
            status: "done".into(),
            activity: String::new(),
            elapsed_ms: 0,
            output: String::new(),
            tokens: 0,
        }),
        Some(CiEvent::Status { .. })
    ));
    let todos = turn_event_to_ci(TurnEvent::Todos { todos: vec![] }).unwrap();
    if let CiEvent::Status { message } = todos {
        assert!(message.contains("todos"), "{message}");
    }
}

#[test]
fn emit_headless_setup_error_formats() {
    assert!(emit_headless_setup_error(OutputFormat::Text, "nope").is_err());
    assert!(emit_headless_setup_error(OutputFormat::Json, "nope").is_err());
    assert!(emit_headless_setup_error(OutputFormat::StreamJson, "nope").is_err());
}

#[test]
fn strip_agents_fence_variants() {
    assert_eq!(strip_agents_fence("```markdown\nhi\n```"), "hi");
    assert_eq!(strip_agents_fence("```md\nhi\n```"), "hi");
    assert_eq!(strip_agents_fence("```\nhi\n```"), "hi");
    assert_eq!(strip_agents_fence("plain"), "plain");
}

#[test]
fn read_repl_line_queue_and_eof() {
    install_test_repl_lines(["hello"]);
    let mut buf = String::new();
    let n = read_repl_line(&mut buf).unwrap();
    assert!(n > 0);
    assert!(buf.contains("hello"));
    buf.clear();
    assert_eq!(read_repl_line(&mut buf).unwrap(), 0);
    clear_test_repl_lines();
    cmd_completions(clap_complete::Shell::Fish).unwrap();
    cmd_completions(clap_complete::Shell::Elvish).unwrap();
    cmd_completions(clap_complete::Shell::PowerShell).unwrap();
    let cfg = Config::default();
    assert!(!missing_api_key_message_for("groq", Some(&cfg)).is_empty());
    assert!(!oauth_provider_list().is_empty() || oauth_provider_list().contains("none"));
}

#[test]
fn slop_helpers_cover_clean_error_and_text() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config::default();
    assert!(slop_json_for(dir.path(), Some(&cfg)).is_none());
    assert!(slop_json_for(dir.path(), None).is_none());
    let text = slop_report_text(dir.path(), None, &cfg);
    assert!(text.contains("Slop"), "{text}");
    assert!(text.contains("error"), "{text}");

    let t = slop_thresholds(&cfg.slop);
    assert!((t.verbosity - 0.25).abs() < f64::EPSILON);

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
    assert!(git(&["init", "-b", "main"]).success());
    let _ = git(&["config", "user.email", "t@t"]);
    let _ = git(&["config", "user.name", "t"]);
    std::fs::write(dir.path().join("a.rs"), "fn a() { 1 }\n").unwrap();
    assert!(git(&["add", "."]).success());
    assert!(git(&["commit", "-m", "init"]).success());
    assert!(slop_json_for(dir.path(), Some(&cfg)).is_none());
    std::fs::write(
        dir.path().join("a.rs"),
        "fn a() { if true { 1 } else { 0 } }\n",
    )
    .unwrap();
    let v = slop_json_for(dir.path(), Some(&cfg)).expect("dirty tree");
    assert_eq!(v["files_changed"], 1);
    let text = slop_report_text(dir.path(), Some("HEAD"), &cfg);
    assert!(text.contains("verdict"), "{text}");

    let gone = dir.path().join("does-not-exist-slop");
    assert!(slop_json_for(&gone, Some(&cfg)).is_none());
    let missing = slop_report_text(&gone, None, &cfg);
    assert!(missing.contains("error"), "{missing}");
}

#[tokio::test]
async fn event_drain_ends_on_signal_even_with_a_live_sender_clone() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<TurnEvent>();
    // A background-job listener keeps this clone for the life of the agent.
    let parked = tx.clone();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let (done, drain) = spawn_event_drain(rx, move |ev| {
        if let TurnEvent::Status(s) = ev {
            sink.lock().unwrap().push(s);
        }
    });
    tx.send(TurnEvent::Status("a".into())).unwrap();
    tx.send(TurnEvent::Status("b".into())).unwrap();
    drop(tx);
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        finish_event_drain(done, drain),
    )
    .await
    .expect("drain must not wait for every sender to drop");
    assert_eq!(
        *seen.lock().unwrap(),
        vec!["a".to_string(), "b".to_string()]
    );
    drop(parked);

    // A channel that closes on its own still ends the drain; the late
    // signal is then a no-op.
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<TurnEvent>();
    let (done, drain) = spawn_event_drain(rx, |_| {});
    drop(tx);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    finish_event_drain(done, drain).await;
}

#[test]
fn completion_scripts_name_the_binary_and_its_commands() {
    for shell in [
        clap_complete::Shell::Bash,
        clap_complete::Shell::Zsh,
        clap_complete::Shell::Fish,
        clap_complete::Shell::PowerShell,
    ] {
        let script = String::from_utf8(completion_script(shell)).unwrap();
        assert!(script.contains("whycodes"), "{shell}");
        assert!(script.contains("generate"), "{shell}");
    }
}

#[test]
fn a_dash_prompt_is_read_from_stdin_once() {
    let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let unread = || -> std::io::Result<String> { panic!("stdin must not be read") };

    // No `-`: the prompts pass through and stdin is left alone.
    let plain = stdin_prompts(&args(&["a", "b"]), unread).unwrap();
    assert_eq!(plain, args(&["a", "b"]));
    assert!(stdin_prompts(&[], unread).unwrap().is_empty());

    let filled = stdin_prompts(&args(&["a", "-"]), || Ok("  from stdin\n".into())).unwrap();
    assert_eq!(filled, args(&["a", "from stdin"]));

    let twice = stdin_prompts(&args(&["-", "-"]), unread).unwrap_err();
    assert!(twice.to_string().contains("given once"), "{twice}");
    let empty = stdin_prompts(&args(&["-"]), || Ok(" \n".into())).unwrap_err();
    assert!(empty.to_string().contains("stdin was empty"), "{empty}");
    let broken = stdin_prompts(&args(&["-"]), || Err(std::io::Error::other("closed"))).unwrap_err();
    assert!(broken.to_string().contains("closed"), "{broken}");
}
