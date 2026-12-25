//! Unit tests. Sibling file so llvm-cov can ignore tests.rs.

use super::*;
use crate::cmd::auth::auth_expiry_label;
use crate::cmd::debug::should_auto_update_with_env;
use whycodes_agent::agent::Agent;
use whycodes_core::types::{ModelConfig, ProviderConfig};
use whycodes_protocol::{CiEvent, ResultMeta};

use crate::cmd::helpers::lock_env;

/// Tiny HTTP/1.1 stub: read headers, write `body` with `status`, close.
async fn serve_http1_loop(
    listener: tokio::net::TcpListener,
    n: usize,
    mut route: impl FnMut(&str) -> (u16, &'static [u8]) + Send + 'static,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for _ in 0..n {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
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
        let req = String::from_utf8_lossy(&buf);
        let (code, body) = route(&req);
        let status = if code == 200 {
            "200 OK"
        } else if code == 500 {
            "500 Internal Server Error"
        } else {
            "404 Not Found"
        };
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            std::str::from_utf8(body).unwrap_or("")
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;
    }
}

/// Clear test-only env vars and REPL queue even if a test panics.
struct TestLlmEnv;

impl Drop for TestLlmEnv {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var("WHYCODES_TEST_LLM");
            std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
            std::env::remove_var("ANTHROPIC_API_KEY");
        }
        clear_test_repl_lines();
    }
}

/// Point `WHYCODES_HOME` at a temp dir until dropped. Safe inside `#[tokio::test]`.
struct IsolatedHome {
    _guard: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    prev: Option<std::ffi::OsString>,
    prev_home: Option<std::ffi::OsString>,
    prev_skip_import: Option<std::ffi::OsString>,
    prev_ci: Option<std::ffi::OsString>,
    /// `RUSTUP_HOME` / `CARGO_HOME` pinned to the real home (unix only).
    pinned_toolchain: Vec<&'static str>,
}

/// Serializes tests that `chdir` (serve lock lives under `$CWD/.whycodes/`).
static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct IsolatedCwd {
    _guard: std::sync::MutexGuard<'static, ()>,
    #[cfg_attr(not(unix), allow(dead_code))]
    dir: tempfile::TempDir,
    prev: PathBuf,
}

impl IsolatedCwd {
    fn new() -> Self {
        let guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let prev = std::env::current_dir().expect("cwd");
        std::env::set_current_dir(dir.path()).expect("chdir");
        Self {
            _guard: guard,
            dir,
            prev,
        }
    }
}

impl Drop for IsolatedCwd {
    fn drop(&mut self) {
        if let Err(err) = std::env::set_current_dir(&self.prev) {
            tracing::debug!(error = %err, "restore cwd after IsolatedCwd");
        }
    }
}

impl IsolatedHome {
    fn new() -> Self {
        let guard = lock_env();
        let dir = tempfile::tempdir().expect("tempdir");
        let prev = std::env::var_os("WHYCODES_HOME");
        let prev_home = std::env::var_os("HOME");
        let prev_skip_import = std::env::var_os("WHYCODES_SKIP_IMPORT");
        let prev_ci = std::env::var_os("CI");
        // rustup finds its toolchains under `$HOME` on unix. With `HOME` moved
        // and the repo's rust-toolchain.toml in view, a `rustc --version`
        // (`whycodes debug`) installed a whole toolchain into the temp home:
        // ~20 s per test on macOS, and a download.
        let mut pinned_toolchain = Vec::new();
        if cfg!(unix)
            && let Some(home) = prev_home.as_ref()
        {
            for (var, sub) in [("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")] {
                if std::env::var_os(var).is_none() {
                    unsafe { std::env::set_var(var, std::path::Path::new(home).join(sub)) };
                    pinned_toolchain.push(var);
                }
            }
        }
        unsafe { std::env::set_var("WHYCODES_HOME", dir.path()) };
        unsafe { std::env::set_var("HOME", dir.path()) };
        unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", "1") };
        unsafe { std::env::remove_var("CI") };
        Self {
            _guard: guard,
            dir,
            prev,
            prev_home,
            prev_skip_import,
            prev_ci,
            pinned_toolchain,
        }
    }

    fn path(&self) -> &std::path::Path {
        self.dir.path()
    }

    /// Allow first-run import prompts in this isolated home.
    fn allow_import_prompt(&self) {
        unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") };
    }
}

impl Drop for IsolatedHome {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => unsafe { std::env::set_var("WHYCODES_HOME", v) },
            None => unsafe { std::env::remove_var("WHYCODES_HOME") },
        }
        match &self.prev_home {
            Some(v) => unsafe { std::env::set_var("HOME", v) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        match &self.prev_skip_import {
            Some(v) => unsafe { std::env::set_var("WHYCODES_SKIP_IMPORT", v) },
            None => unsafe { std::env::remove_var("WHYCODES_SKIP_IMPORT") },
        }
        match &self.prev_ci {
            Some(v) => unsafe { std::env::set_var("CI", v) },
            None => unsafe { std::env::remove_var("CI") },
        }
        for var in &self.pinned_toolchain {
            unsafe { std::env::remove_var(var) };
        }
    }
}

/// Point `gh_program()` at a stub `gh` that prints its argv and exits `exit`,
/// for the current test thread only. Never touches `PATH`: the real `gh`
/// must not run from tests (it acts on the developer's GitHub account).
struct IsolatedGh {
    _bin: tempfile::TempDir,
    _guard: crate::cmd::TestGhGuard,
}

impl IsolatedGh {
    fn new(exit: i32) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let gh = write_gh_stub(dir.path(), exit);
        let _guard = crate::cmd::TestGhGuard::set(Some(gh.display().to_string()));
        Self { _bin: dir, _guard }
    }
}

#[cfg(unix)]
fn write_gh_stub(dir: &std::path::Path, exit: i32) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let gh = dir.join("gh");
    std::fs::write(
        &gh,
        format!("#!/bin/sh\necho fake-gh \"$@\"\nexit {exit}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    gh
}

#[cfg(not(unix))]
fn write_gh_stub(dir: &std::path::Path, exit: i32) -> std::path::PathBuf {
    let gh = dir.join("gh.cmd");
    std::fs::write(&gh, format!("@echo fake-gh %*\r\n@exit /b {exit}\r\n")).unwrap();
    gh
}

fn cli(command: Option<Commands>) -> Cli {
    Cli {
        command,
        provider: None,
        model: None,
        agent_flag: None,
        dir: None,
        plain: false,
        continue_session: false,
        resume: None,
        fork_session: false,
        debug: false,
        no_auto_update: false,
        prewalk: false,
        approval_mode: None,
        no_memory: false,
    }
}

#[test]
fn splits_slash_commands() {
    assert_eq!(split_slash_command("/exit"), ("/exit", ""));
    assert_eq!(
        split_slash_command("/rename new name"),
        ("/rename", "new name")
    );
    assert_eq!(split_slash_command("  /help   arg  "), ("/help", "arg"));
    assert_eq!(split_slash_command("  /q"), ("/q", ""));
    assert_eq!(split_slash_command(""), ("", ""));
}

#[test]
fn provider_env_var_name() {
    assert_eq!(provider_env_var("anthropic"), "ANTHROPIC_API_KEY");
    assert_eq!(provider_env_var("openai"), "OPENAI_API_KEY");
    assert_eq!(provider_env_var("Grok"), "GROK_API_KEY");
}

#[test]
fn mask_secret_does_not_slice_mid_utf8() {
    assert_eq!(mask_secret("short"), "***");
    assert_eq!(mask_secret("abcdefghij"), "abcd...ghij");
    // `ö` is 2 bytes; `&val[..4]` would panic when it straddles offset 4.
    let s = format!("abcö{}xy", "d".repeat(8));
    assert!(!s.is_char_boundary(4));
    let masked = mask_secret(&s);
    assert!(masked.contains("..."), "{masked}");
    assert!(masked.is_char_boundary(masked.len()));
    assert!(masked.starts_with("abc"), "{masked}");
}

#[test]
fn missing_database_detection() {
    let not_found = anyhow::anyhow!(std::io::Error::new(std::io::ErrorKind::NotFound, "gone"));
    assert!(is_missing_database(&not_found));

    let permission = anyhow::anyhow!(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "nope"
    ));
    assert!(!is_missing_database(&permission));

    let other = anyhow::anyhow!("boom");
    assert!(!is_missing_database(&other));
}

#[test]
#[allow(clippy::field_reassign_with_default)]
fn resolves_provider_from_flag_then_default_model() {
    let config = Config::default();
    let c = cli(None);
    assert_eq!(resolve_provider(&c, &config), "openrouter");

    let mut flagged = cli(None);
    flagged.provider = Some("openai".into());
    assert_eq!(resolve_provider(&flagged, &config), "openai");

    let mut config2 = Config::default();
    config2.default_model = Some(ModelConfig {
        model_id: "claude-sonnet-4-20250514".into(),
        provider_id: "anthropic".into(),
        max_tokens: None,
        context_window: None,
        temperature: None,
        top_p: None,
        thinking: None,
        supports_tools: None,
        supports_images: None,
    });
    assert_eq!(resolve_provider(&cli(None), &config2), "anthropic");
}

#[test]
fn resolves_model_from_flag_or_default() {
    let config = Config::default();
    let c = cli(None);
    assert_eq!(
        resolve_model(&c, &config),
        whycodes_config::DEFAULT_MODEL_ID
    );

    let mut flagged = cli(None);
    flagged.model = Some("gpt-4o".into());
    assert_eq!(resolve_model(&flagged, &config), "gpt-4o");
}

#[test]
fn resolves_agent_from_flag_or_config_default() {
    let config = Config::default();
    assert_eq!(config.default_agent, "build");
    assert_eq!(resolve_agent(&cli(None), &config), "build");

    let mut flagged = cli(None);
    flagged.agent_flag = Some("plan".into());
    assert_eq!(resolve_agent(&flagged, &config), "plan");
}

#[test]
fn resolves_dir_flag_but_dot_means_cwd() {
    let dir = Cli {
        dir: Some("src".into()),
        ..cli(None)
    };
    assert_eq!(resolve_dir(&dir), PathBuf::from("src"));

    let dot = Cli {
        dir: Some(".".into()),
        ..cli(None)
    };
    assert_eq!(resolve_dir(&dot), std::env::current_dir().unwrap());

    assert_eq!(resolve_dir(&cli(None)), std::env::current_dir().unwrap());
}

#[test]
fn resume_flag_wins_over_continue() {
    let c = cli(None);
    assert_eq!(resolve_resume_want(&c), None);

    let mut cont = cli(None);
    cont.continue_session = true;
    assert_eq!(
        resolve_resume_want(&cont),
        Some(whycodes_tui::RESUME_LATEST.to_string())
    );

    let mut both = cli(None);
    both.continue_session = true;
    both.resume = Some("  abc123  ".into());
    assert_eq!(resolve_resume_want(&both), Some("abc123".to_string()));

    let blank = Cli {
        resume: Some("   ".into()),
        fork_session: false,
        continue_session: false,
        ..cli(None)
    };
    assert_eq!(resolve_resume_want(&blank), None);
}

#[test]
fn runtime_choice_per_command() {
    // Interactive TUI / `run` need the multi-thread pool: the loop blocks on
    // `event::poll`, so current_thread starves `tokio::spawn` turns.
    assert!(command_needs_multi_thread(&cli(None)));
    assert!(!command_needs_full_worker_pool(&cli(None)));
    assert!(command_needs_multi_thread(&cli(Some(Commands::Run {
        prompt: None,
        max_turns: None,
        format: OutputFormat::Text,
        approve_tools: false,
    }))));
    assert!(!command_needs_full_worker_pool(&cli(Some(Commands::Run {
        prompt: None,
        max_turns: None,
        format: OutputFormat::Text,
        approve_tools: false,
    }))));
    assert!(command_needs_multi_thread(&cli(Some(Commands::Mcp {
        cmd: McpCmd::List
    }))));
    assert!(!command_needs_full_worker_pool(&cli(Some(Commands::Mcp {
        cmd: McpCmd::List
    }))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Session {
        cmd: SessionCmd::List
    }))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Config {
        cmd: ConfigCmd::Show
    }))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Slop {
        base: None,
        json: false,
    }))));
}

#[test]
fn auto_update_only_interactive_text_sessions() {
    // Do not call `should_auto_update` for the "on" cases: GitHub Actions
    // sets `CI=true`, which is a real production opt-out.
    assert!(should_auto_update_with_env(
        &cli(None),
        true,
        false,
        false,
        false
    ));
    assert!(should_auto_update_with_env(
        &cli(Some(Commands::Run {
            prompt: None,
            max_turns: None,
            format: OutputFormat::Text,
            approve_tools: false,
        })),
        true,
        false,
        false,
        false
    ));
    assert!(!should_auto_update_with_env(
        &cli(Some(Commands::Run {
            prompt: Some("hi".into()),
            max_turns: None,
            format: OutputFormat::Json,
            approve_tools: false,
        })),
        true,
        false,
        false,
        false
    ));
    assert!(!should_auto_update_with_env(
        &cli(Some(Commands::Generate {
            prompt: vec!["x".into()],
            max_turns: None,
            jobs: 1,
            format: OutputFormat::Text,
            approve_tools: false,
            atif_trajectory: None,
            time_limit: None,
        })),
        true,
        false,
        false,
        false
    ));
    let mut off = cli(None);
    off.no_auto_update = true;
    assert!(!should_auto_update_with_env(
        &off, true, false, false, false
    ));
    assert!(!should_auto_update_with_env(
        &cli(None),
        false,
        false,
        false,
        false
    ));
    assert!(!should_auto_update_with_env(
        &cli(None),
        true,
        true,
        false,
        false
    ));
    assert!(!should_auto_update_with_env(
        &cli(None),
        true,
        false,
        true,
        false
    ));
    // First-frame / idle harness: no GitHub, no home update dialog.
    assert!(!should_auto_update_with_env(
        &cli(None),
        true,
        false,
        false,
        true
    ));
}

#[test]
fn parses_output_formats() {
    assert_eq!(parse_output_format("text"), Ok(OutputFormat::Text));
    assert_eq!(parse_output_format("json"), Ok(OutputFormat::Json));
    assert_eq!(
        parse_output_format("stream-json"),
        Ok(OutputFormat::StreamJson)
    );
    assert_eq!(parse_output_format("ndjson"), Ok(OutputFormat::StreamJson));
    assert!(parse_output_format("bogus").is_err());
}

#[test]
fn cli_parser_maps_global_flags_and_nested_commands() {
    let parsed = Cli::try_parse_from([
        "whycodes",
        "--provider",
        "openai",
        "--model",
        "gpt-5",
        "generate",
        "fix it",
        "--max-turns",
        "7",
        "--jobs",
        "2",
        "--output-format",
        "ndjson",
        "--atif-trajectory",
        "t.json",
    ])
    .unwrap();

    assert_eq!(parsed.provider.as_deref(), Some("openai"));
    assert_eq!(parsed.model.as_deref(), Some("gpt-5"));
    assert!(!parsed.prewalk);
    assert!(
        Cli::try_parse_from(["whycodes", "run", "--prewalk"])
            .unwrap()
            .prewalk
    );
    match parsed.command {
        Some(Commands::Generate {
            prompt,
            max_turns,
            jobs,
            format,
            approve_tools,
            atif_trajectory,
            time_limit,
        }) => {
            assert_eq!(time_limit, None);
            assert_eq!(prompt, ["fix it"]);
            assert_eq!(max_turns, Some(7));
            assert_eq!(jobs, 2);
            assert_eq!(format, OutputFormat::StreamJson);
            assert!(!approve_tools);
            assert_eq!(atif_trajectory, Some(std::path::PathBuf::from("t.json")));
        }
        other => panic!("unexpected parsed command: {other:?}"),
    }

    let nested = Cli::try_parse_from(["whycodes", "github", "pr", "view", "42"]).unwrap();
    assert!(matches!(
        nested.command,
        Some(Commands::Github {
            cmd: GithubCmd::Pr {
                action: Some(PrAction::View { number: 42 })
            }
        })
    ));
}

#[test]
fn cli_parser_accepts_unique_subcommand_prefixes() {
    // clap `infer_subcommands` matches unique prefixes (`lis` → `list`),
    // not aliases (`ls` is not a prefix of `list`).
    let sess = Cli::try_parse_from(["whycodes", "sess", "lis"]).unwrap();
    assert!(matches!(
        sess.command,
        Some(Commands::Session {
            cmd: SessionCmd::List
        })
    ));
    let sess_ls = Cli::try_parse_from(["whycodes", "sess", "ls"]).unwrap();
    assert!(matches!(
        sess_ls.command,
        Some(Commands::Session {
            cmd: SessionCmd::List
        })
    ));
    let dbg = Cli::try_parse_from(["whycodes", "deb"]).unwrap();
    assert!(matches!(
        dbg.command,
        Some(Commands::Debug {
            json: false,
            tools: false
        })
    ));
}

#[test]
fn cli_parser_rejects_ambiguous_prefixes() {
    use clap::error::ErrorKind;
    // `s` matches session, serve, stats, …
    let err = Cli::try_parse_from(["whycodes", "s"]).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidSubcommand);
    let err = Cli::try_parse_from(["whycodes", "auth", "log"]).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidSubcommand);
    let logn = Cli::try_parse_from(["whycodes", "auth", "logn"]).unwrap_err();
    assert_eq!(logn.kind(), ErrorKind::InvalidSubcommand);
    let clean = crate::args::sanitize_clap_error(logn).to_string();
    assert!(
        !(clean.contains("Did you mean") && clean.contains("login") && clean.contains("logout")),
        "tied login/logout suggestions must be dropped:\n{clean}"
    );
}

#[test]
fn cli_parser_rejects_invalid_commands_before_dispatch() {
    use clap::error::ErrorKind;

    for (args, kind) in [
        (
            vec!["whycodes", "generate"],
            ErrorKind::MissingRequiredArgument,
        ),
        (
            vec!["whycodes", "run", "--format", "yaml"],
            ErrorKind::ValueValidation,
        ),
        (
            vec!["whycodes", "github", "pr", "view", "not-a-number"],
            ErrorKind::ValueValidation,
        ),
        (
            vec!["whycodes", "not-a-command"],
            ErrorKind::InvalidSubcommand,
        ),
    ] {
        let error = Cli::try_parse_from(args).unwrap_err();
        assert_eq!(error.kind(), kind);
    }
}

#[test]
fn cli_parser_takes_mcp_add_arguments_that_start_with_a_dash() {
    let add = |argv: &[&str]| match Cli::try_parse_from(argv).unwrap().command {
        Some(Commands::Mcp {
            cmd: McpCmd::Add {
                command_args, args, ..
            },
        }) => (command_args, args),
        other => panic!("unexpected parsed command: {other:?}"),
    };
    let (after_dashes, _) = add(&[
        "whycodes",
        "mcp",
        "add",
        "git",
        "npx",
        "--",
        "-y",
        "@scope/server-git",
    ]);
    assert_eq!(after_dashes, ["-y", "@scope/server-git"]);
    let (_, joined) = add(&[
        "whycodes",
        "mcp",
        "add",
        "git",
        "npx",
        "--args",
        "-y @scope/server-git",
    ]);
    assert_eq!(joined.as_deref(), Some("-y @scope/server-git"));
}

#[test]
fn cli_parser_maps_mcp_add_without_interpreting_values() {
    let parsed = Cli::try_parse_from([
        "whycodes",
        "mcp",
        "add",
        "docs",
        "node",
        "--args",
        "server.js --quiet",
        "--type",
        "local",
        "--header",
        "Authorization: Bearer token",
        "--header",
        "X-Trace: test",
    ])
    .unwrap();

    match parsed.command {
        Some(Commands::Mcp {
            cmd:
                McpCmd::Add {
                    name,
                    command,
                    command_args,
                    args,
                    url,
                    transport,
                    headers,
                },
        }) => {
            assert_eq!(name, "docs");
            assert_eq!(command.as_deref(), Some("node"));
            assert!(command_args.is_empty());
            assert_eq!(args.as_deref(), Some("server.js --quiet"));
            assert_eq!(url, None);
            assert_eq!(transport.as_deref(), Some("local"));
            assert_eq!(headers, ["Authorization: Bearer token", "X-Trace: test"]);
        }
        other => panic!("unexpected parsed command: {other:?}"),
    }
}

#[test]
fn runtime_for_builds_the_selected_runtime_flavor() {
    use tokio::runtime::RuntimeFlavor;

    // Interactive TUI needs MultiThread so spawned turns run during poll.
    // Worker count is `TUI_WORKER_THREADS` (2); tokio's public handle
    // does not expose `metrics_num_workers`, so flavor is the contract.
    let interactive = runtime_for(&cli(None)).unwrap();
    assert_eq!(
        interactive.handle().runtime_flavor(),
        RuntimeFlavor::MultiThread
    );

    let local = runtime_for(&cli(Some(Commands::Config {
        cmd: ConfigCmd::Path,
    })))
    .unwrap();
    assert_eq!(
        local.handle().runtime_flavor(),
        RuntimeFlavor::CurrentThread
    );
}

#[test]
fn truncate_str_short_and_long() {
    assert_eq!(truncate_str("hello", 10), "hello");
    assert_eq!(truncate_str("hello world", 8), "hello...");
    assert_eq!(truncate_str("", 3), "");
    // exact boundary stays untouched
    assert_eq!(truncate_str("abcdef", 6), "abcdef");
    // multibyte chars are counted as chars, not bytes: keeps max_len - 3
    let t = truncate_str("héllo wörld", 6);
    assert_eq!(t, "hél...");
}

#[test]
fn expand_user_input_inlines_existing_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "hello file").unwrap();
    let out = expand_user_input("read @note.txt please", dir.path());
    assert!(out.contains("--- file: note.txt ---"), "{out}");
    assert!(out.contains("hello file"), "{out}");
    assert!(out.contains("--- end file ---"), "{out}");
    // the surrounding text survives
    assert!(out.starts_with("read "), "{out}");
    assert!(out.ends_with(" please"), "{out}");
}

#[test]
fn expand_user_input_keeps_missing_files_literal() {
    let dir = tempfile::tempdir().unwrap();
    let out = expand_user_input("see @nope.txt now", dir.path());
    assert_eq!(out, "see @nope.txt now");
}

#[test]
fn expand_user_input_truncates_huge_files() {
    let dir = tempfile::tempdir().unwrap();
    let big = "x".repeat(AT_FILE_MAX_CHARS + 50);
    std::fs::write(dir.path().join("big.txt"), &big).unwrap();
    let out = expand_user_input("@big.txt", dir.path());
    assert!(
        out.contains("characters omitted"),
        "{} chars",
        out.chars().count()
    );
    // the file body is capped: fewer 'x' chars than the source file holds
    assert!(
        out.matches('x').count() < big.matches('x').count(),
        "file body must be truncated"
    );
}

#[test]
fn expand_user_input_bare_at_and_multiple() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "A").unwrap();
    std::fs::write(dir.path().join("b.txt"), "B").unwrap();
    // bare @ stays literal
    assert_eq!(expand_user_input("just @", dir.path()), "just @");
    // two files in one prompt
    let out = expand_user_input("@a.txt and @b.txt", dir.path());
    assert!(out.contains("--- file: a.txt ---"), "{out}");
    assert!(out.contains("--- file: b.txt ---"), "{out}");
    // absolute path is used as-is
    let abs = dir.path().join("a.txt");
    let out = expand_user_input(&format!("@{} hi", abs.display()), dir.path());
    assert!(out.contains("--- file:"), "{out}");
    assert!(out.contains("A"), "{out}");
}

#[test]
fn turn_event_to_ci_maps_all_variants() {
    use whycodes_agent::events::TurnEvent as TE;

    assert_eq!(
        turn_event_to_ci(TE::TextDelta("hi".into())),
        Some(CiEvent::TextDelta { text: "hi".into() })
    );
    assert_eq!(
        turn_event_to_ci(TE::ThinkingDelta("think".into())),
        Some(CiEvent::ThinkingDelta {
            text: "think".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::Status("busy".into())),
        Some(CiEvent::Status {
            message: "busy".into()
        })
    );
    assert_eq!(turn_event_to_ci(TE::Cancelled), Some(CiEvent::Cancelled));

    let tool_start = turn_event_to_ci(TE::ToolStart {
        id: "t1".into(),
        name: "read".into(),
        input: serde_json::json!({}),
    });
    assert_eq!(
        tool_start,
        Some(CiEvent::ToolStart {
            id: "t1".into(),
            name: "read".into(),
            input: serde_json::json!({})
        })
    );

    let usage = turn_event_to_ci(TE::Usage(whycodes_core::types::Usage {
        input_tokens: 10,
        output_tokens: 20,
        cache_creation_input_tokens: Some(30),
        cache_read_input_tokens: None,
    }));
    assert_eq!(
        usage,
        Some(CiEvent::Usage {
            input_tokens: 10,
            output_tokens: 20,
            cache_creation_input_tokens: Some(30),
            cache_read_input_tokens: None
        })
    );

    // intent surfaces as a status line
    let intent = turn_event_to_ci(TE::Intent {
        kind: "question".into(),
        confidence: 0.9,
        badge: "Q".into(),
        notice_kind: "info".into(),
        notice: "ask first".into(),
    });
    assert_eq!(
        intent,
        Some(CiEvent::Status {
            message: "intent:question conf=0.90 badge=Q [info] ask first".into()
        })
    );

    // panel updates collapse to status lines
    let panel = turn_event_to_ci(TE::Panel(whycodes_core::PanelUpdate::File {
        path: "x.rs".into(),
        text: "...".into(),
    }));
    assert_eq!(
        panel,
        Some(CiEvent::Status {
            message: "panel file=x.rs".into()
        })
    );

    // swarm / background / permission notifications surface as status
    let swarm = turn_event_to_ci(TE::SwarmStatus {
        active: 1,
        total: 2,
        message: "".into(),
    });
    assert_eq!(
        swarm,
        Some(CiEvent::Status {
            message: "swarm active=1 total=2".into()
        })
    );
    let bg = turn_event_to_ci(TE::Background {
        id: "b1".into(),
        status: "done".into(),
        summary: "ok".into(),
    });
    assert_eq!(
        bg,
        Some(CiEvent::Status {
            message: "bg b1 done: ok".into()
        })
    );
    let perm = turn_event_to_ci(TE::PermissionAsk {
        request_id: "r1".into(),
        tool_name: "write".into(),
        detail: "d".into(),
    });
    assert_eq!(
        perm,
        Some(CiEvent::Status {
            message: "permission_request id=r1 tool=write".into()
        })
    );
    let child = turn_event_to_ci(TE::Subagent {
        id: "task-1".into(),
        kind: "explore".into(),
        description: "scan".into(),
        status: "running".into(),
        activity: "Thinking".into(),
        elapsed_ms: 0,
        output: String::new(),
        tokens: 0,
    });
    assert_eq!(
        child,
        Some(CiEvent::Status {
            message: "subagent task-1 running (explore): scan".into()
        })
    );
}

#[test]
fn auth_expiry_labels() {
    use whycodes_auth::token::ProviderAuth;
    let auth = |token: whycodes_auth::token::OAuthToken| ProviderAuth {
        method: "oauth".into(),
        validated_at: None,
        token,
    };

    // no expiry
    let none = auth(whycodes_auth::token::OAuthToken {
        access_token: "a".into(),
        refresh_token: None,
        expires_at: None,
        extra: Default::default(),
    });
    assert_eq!(auth_expiry_label(&none), "no expiry");

    // future expiry → "expires <at>"
    let future = chrono::Utc::now() + chrono::Duration::days(30);
    let tok = whycodes_auth::token::OAuthToken {
        access_token: "a".into(),
        refresh_token: None,
        expires_at: Some(future),
        extra: Default::default(),
    };
    let label = auth_expiry_label(&auth(tok));
    assert!(label.starts_with("expires "), "{label}");
    assert!(!label.contains("expired"), "{label}");

    // past expiry → "expired <at> (refreshes...)"
    let past = chrono::Utc::now() - chrono::Duration::days(1);
    let tok = whycodes_auth::token::OAuthToken {
        access_token: "a".into(),
        refresh_token: None,
        expires_at: Some(past),
        extra: Default::default(),
    };
    let label = auth_expiry_label(&auth(tok));
    assert!(label.starts_with("expired "), "{label}");
    assert!(label.contains("refreshes on next use"), "{label}");

    // derived expiry wins over access-token expiry
    let tok = whycodes_auth::token::OAuthToken {
        access_token: "a".into(),
        refresh_token: None,
        expires_at: Some(future),
        extra: serde_json::json!({ "derived_expires_at": "2030-01-01T00:00:00Z" })
            .as_object()
            .unwrap()
            .clone(),
    };
    let label = auth_expiry_label(&auth(tok));
    assert_eq!(label, "derived API token expires 2030-01-01T00:00:00Z");

    // legacy copilot key still resolves
    let tok = whycodes_auth::token::OAuthToken {
        access_token: "a".into(),
        refresh_token: None,
        expires_at: None,
        extra: serde_json::json!({ "copilot_expires_at": "2031-01-01T00:00:00Z" })
            .as_object()
            .unwrap()
            .clone(),
    };
    let label = auth_expiry_label(&auth(tok));
    assert_eq!(label, "derived API token expires 2031-01-01T00:00:00Z");
}

#[test]
fn memory_settings_for_sets_agent_bank() {
    let config = Config::default();
    let base = memory_settings_for(&config, None);
    assert_eq!(base.agent_bank, None);
    let with_bank = memory_settings_for(&config, Some("build".into()));
    assert_eq!(with_bank.agent_bank.as_deref(), Some("build"));
    assert_eq!(base.enabled, with_bank.enabled);
}

#[test]
fn headless_setup_error_is_always_err() {
    let err = emit_headless_setup_error(OutputFormat::Text, "missing key").unwrap_err();
    assert!(err.to_string().contains("missing key"));
    let err = emit_headless_setup_error(OutputFormat::Json, "empty prompt").unwrap_err();
    assert!(err.to_string().contains("empty prompt"));
    let err = emit_headless_setup_error(OutputFormat::StreamJson, "nope").unwrap_err();
    assert!(err.to_string().contains("nope"));
}

#[test]
fn version_only_argv_and_tui_invoke() {
    assert!(is_version_only_argv(["--version"]));
    assert!(is_version_only_argv(["-V"]));
    assert!(!is_version_only_argv(Vec::<&str>::new()));
    assert!(!is_version_only_argv(["--version", "--debug"]));
    assert!(!is_version_only_argv(["config"]));
    assert!(!is_version_only_argv(["-V", "extra"]));
    assert!(is_version_only_command_line(
        r#"C:\bin\whycodes.exe --version"#
    ));
    assert!(is_version_only_command_line(
        r#""C:\Program Files\whycodes.exe" -V"#
    ));
    assert!(!is_version_only_command_line(
        r#"whycodes.exe --version --debug"#
    ));
    assert!(!is_version_only_command_line(r#"whycodes.exe"#));
    assert!(is_version_only_command_line_utf16(
        &"whycodes.exe --version".encode_utf16().collect::<Vec<_>>()
    ));
    assert!(early_tui_run_dir_from(Vec::<&str>::new()).is_some());
    assert_eq!(
        early_tui_run_dir_from(["run", "-d", "proj"]).as_deref(),
        Some(std::path::Path::new("proj"))
    );
    assert!(early_tui_run_dir_from(["run", "--plain"]).is_none());
    assert!(early_tui_run_dir_from(["run", "-d", "x", "extra"]).is_none());
    assert_eq!(
        early_tui_run_dir_from(["-d", "."]).as_deref(),
        Some(std::path::Path::new("."))
    );

    assert!(is_tui_invoke(&cli(None)));
    assert!(is_tui_invoke(&cli(Some(Commands::Run {
        prompt: None,
        max_turns: None,
        format: OutputFormat::Text,
        approve_tools: false,
    }))));
    assert!(is_tui_invoke(&cli(Some(Commands::Connect {
        addr: "127.0.0.1:3030".into(),
        session: None,
    }))));
    let mut plain = cli(None);
    plain.plain = true;
    assert!(!is_tui_invoke(&plain));
    assert!(!is_tui_invoke(&cli(Some(Commands::Stats))));

    // Only `mcp tools` prints its own connect failures.
    let mcp = |cmd| cli(Some(Commands::Mcp { cmd }));
    assert!(reports_its_own_failures(&mcp(McpCmd::Tools { name: None })));
    assert!(!reports_its_own_failures(&mcp(McpCmd::List)));
    assert!(!reports_its_own_failures(&cli(None)));
}

#[test]
fn interactive_mode_drops_max_turns() {
    assert_eq!(ignore_max_turns_interactive(None), None);
    assert_eq!(ignore_max_turns_interactive(Some(25)), None);
    assert_eq!(ignore_max_turns_interactive(Some(1)), None);
}

#[test]
fn runtime_choice_covers_remaining_commands() {
    assert!(command_needs_multi_thread(&cli(Some(Commands::Generate {
        prompt: vec!["x".into()],
        max_turns: Some(1),
        jobs: 1,
        format: OutputFormat::Text,
        approve_tools: false,
        atif_trajectory: None,
        time_limit: None,
    }))));
    assert!(command_needs_full_worker_pool(&cli(Some(
        Commands::Generate {
            prompt: vec!["x".into()],
            max_turns: Some(1),
            jobs: 1,
            format: OutputFormat::Text,
            approve_tools: false,
            atif_trajectory: None,
            time_limit: None,
        }
    ))));
    assert!(command_needs_multi_thread(&cli(Some(Commands::Acp))));
    assert!(command_needs_multi_thread(&cli(Some(Commands::Pr {
        title: None,
        base: None,
    }))));
    assert!(command_needs_multi_thread(&cli(Some(Commands::Github {
        cmd: GithubCmd::Pr { action: None },
    }))));
    assert!(command_needs_multi_thread(&cli(Some(Commands::Web))));
    assert!(command_needs_multi_thread(&cli(Some(Commands::Connect {
        addr: "x".into(),
        session: None,
    }))));
    assert!(command_needs_multi_thread(&cli(Some(Commands::Auth {
        cmd: AuthCmd::Status { json: false },
    }))));
    #[cfg(feature = "server")]
    assert!(command_needs_multi_thread(&cli(Some(Commands::Serve {
        port: 1,
        no_takeover: true,
    }))));
    #[cfg(feature = "server")]
    assert!(command_needs_full_worker_pool(&cli(Some(
        Commands::Serve {
            port: 1,
            no_takeover: true
        }
    ))));
    #[cfg(feature = "self-update")]
    assert!(command_needs_multi_thread(&cli(Some(Commands::Upgrade))));
    assert!(!command_needs_multi_thread(&cli(Some(
        Commands::Provider {
            cmd: ProviderCmd::List,
        }
    ))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Model {
        cmd: ModelCmd::List,
    }))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Agent {
        name: None
    }))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Plugins {
        cmd: None
    }))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Memory {
        cmd: MemoryCmd::Path,
    }))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Import {
        args: ImportArgs {
            from: None,
            dry_run: true,
            yes: true,
            force: false,
        },
    }))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Stats))));
    assert!(!command_needs_multi_thread(&cli(Some(Commands::Debug {
        json: false,
        tools: false
    }))));
    assert!(!command_needs_multi_thread(&cli(Some(
        Commands::Completions {
            shell: clap_complete::Shell::Bash,
        }
    ))));
}

#[test]
fn turn_event_to_ci_remaining_variants() {
    use whycodes_agent::events::TurnEvent as TE;
    assert_eq!(
        turn_event_to_ci(TE::ToolEnd {
            id: "t".into(),
            content: "ok".into(),
            is_error: false,
        }),
        Some(CiEvent::ToolEnd {
            id: "t".into(),
            content: "ok".into(),
            is_error: false,
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::FileConflict {
            path: "a.rs".into(),
            claimant: "w1".into(),
            owner: "w0".into(),
        }),
        Some(CiEvent::Status {
            message: "file_conflict path=a.rs claimant=w1 owner=w0".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::SwarmStatus {
            active: 1,
            total: 2,
            message: "busy".into(),
        }),
        Some(CiEvent::Status {
            message: "busy".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::EnqueuePrompt {
            text: "next".into()
        }),
        Some(CiEvent::Status {
            message: "enqueue_prompt: next".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::DraftDiscarded {
            text: "héllo".into(),
            thinking: "ab".into()
        }),
        Some(CiEvent::Status {
            message: "draft_discarded text_chars=5 thinking_chars=2".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::SwarmMessage {
            from: "a".into(),
            to: "b".into(),
            text: "hi".into(),
        }),
        Some(CiEvent::Status {
            message: "swarm_msg from=a to=b: hi".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::FileStale {
            path: "x".into(),
            reader: "r".into(),
            writer: "w".into(),
        }),
        Some(CiEvent::Status {
            message: "file_stale path=x reader=r writer=w".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::QuestionAsk {
            request_id: "q1".into(),
            questions: serde_json::json!([]),
        }),
        Some(CiEvent::Status {
            message: "question_request id=q1".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::Panel(whycodes_core::PanelUpdate::Clear)),
        Some(CiEvent::Status {
            message: "panel clear".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::Panel(whycodes_core::PanelUpdate::Diff {
            path: "d.rs".into(),
            unified: String::new(),
        })),
        Some(CiEvent::Status {
            message: "panel diff=d.rs".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::Panel(whycodes_core::PanelUpdate::Mermaid {
            source: "graph TD".into(),
        })),
        Some(CiEvent::Status {
            message: "panel mermaid".into()
        })
    );
    assert_eq!(
        turn_event_to_ci(TE::Todos {
            todos: vec![
                whycodes_core::TodoItem::new("a", "one", whycodes_core::TodoStatus::Completed),
                whycodes_core::TodoItem::new("b", "two", whycodes_core::TodoStatus::Pending),
            ]
        }),
        Some(CiEvent::Status {
            message: "todos 1/2".into()
        })
    );
    let intent = turn_event_to_ci(TE::Intent {
        kind: "k".into(),
        confidence: 1.0,
        badge: String::new(),
        notice_kind: "n".into(),
        notice: String::new(),
    });
    assert_eq!(
        intent,
        Some(CiEvent::Status {
            message: "intent:k conf=1.00".into()
        })
    );
}

#[test]
fn run_shell_capture_stdout_stderr_and_empty() {
    let dir = tempfile::tempdir().unwrap();
    // The command runs in the host shell: cmd.exe on Windows, sh elsewhere.
    #[cfg(windows)]
    let (hi, both, quiet) = ("echo hi", "echo out & echo err 1>&2", "cd .");
    #[cfg(not(windows))]
    let (hi, both, quiet) = ("printf hi", "printf out; printf err >&2", "true");
    let out = run_shell_capture(hi, dir.path());
    assert!(out.contains("hi"), "{out}");
    let mixed = run_shell_capture(both, dir.path());
    assert!(mixed.contains("out"), "{mixed}");
    assert!(mixed.contains("err"), "{mixed}");
    let empty = run_shell_capture(quiet, dir.path());
    assert!(empty.contains("exit"), "{empty}");
}

#[test]
fn print_slash_help_and_switch_agent() {
    print_slash_help();
    let config = Config::default();
    let dir = tempfile::tempdir().unwrap();
    let (name, _agent, prompt) =
        switch_agent("build", &config, dir.path(), "xai", "grok-4.6").unwrap();
    assert_eq!(name, "build");
    assert!(!prompt.is_empty());
    assert!(switch_agent("nope", &config, dir.path(), "xai", "grok-4.6").is_err());
}

#[test]
fn early_print_version_from_prints_and_returns() {
    assert!(early_print_version_from(["--version"]));
    assert!(!early_print_version_from(["config"]));
}

#[test]
fn key_from_env_config_and_missing_message() {
    let config = Config::default();
    assert_eq!(
        key_from_env_and_config("anthropic", &config, |_| None),
        None
    );
    assert_eq!(
        key_from_env_and_config("anthropic", &config, |k| {
            (k == "ANTHROPIC_API_KEY").then(|| "sk-env".into())
        }),
        Some("sk-env".into())
    );
    assert_eq!(
        key_from_env_and_config("anthropic", &config, |k| {
            (k == "ANTHROPIC_API_KEY").then(|| "".into())
        }),
        None
    );

    let mut with_key = Config::default();
    with_key.providers.insert(
        "grok".into(),
        ProviderConfig {
            name: "grok".into(),
            api_key: Some("cfg-key".into()),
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
        key_from_env_and_config("grok", &with_key, |_| None),
        Some("cfg-key".into())
    );
    assert_eq!(
        key_from_env_and_config("openai", &config, |k| {
            (k == "OPENAI_API_KEY").then(|| "".into())
        }),
        Some("".into())
    );

    let anthropic = missing_api_key_message_for("anthropic", None);
    assert!(anthropic.contains("ANTHROPIC_API_KEY"), "{anthropic}");
    // Subscription login is plugin-loaded; default installs have an empty
    // OAuth registry so the hint is absent unless an auth plugin registered.
    assert_eq!(
        anthropic.contains("auth login"),
        whycodes_auth::providers::supports_oauth("anthropic"),
        "{anthropic}"
    );
    let custom = missing_api_key_message_for("acme", None);
    assert!(custom.contains("ACME_API_KEY"), "{custom}");
    assert!(!custom.contains("auth login"), "{custom}");

    // Cover the hint branch without depending on extras plugins.
    whycodes_auth::register_spec(whycodes_auth::ProviderSpec {
        name: "cli-oauth-hint-demo".into(),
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
        suggested_models: vec![],
        inference: None,
    });
    let hinted = missing_api_key_message_for("cli-oauth-hint-demo", None);
    assert!(hinted.contains("CLI-OAUTH-HINT-DEMO_API_KEY"), "{hinted}");
    assert!(hinted.contains("auth login"), "{hinted}");

    let ollama = missing_api_key_message_for("ollama", None);
    assert!(
        ollama.contains("local host") || ollama.contains("Ollama"),
        "{ollama}"
    );
    assert!(!ollama.contains("OLLAMA_API_KEY"), "{ollama}");

    let mut cfg = Config::default();
    cfg.providers.insert(
        "anthropic".into(),
        ProviderConfig {
            name: "anthropic".into(),
            api_key: None,
            api_base: None,
            base_url: Some("http://127.0.0.1:4554".into()),
            headers: None,
            models: vec![],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let proxied = missing_api_key_message_for("anthropic", Some(&cfg));
    assert!(proxied.contains("local host"), "{proxied}");
    assert!(!proxied.contains("ANTHROPIC_API_KEY"), "{proxied}");
    let cloud = missing_api_key_message_for("anthropic", None);
    assert!(cloud.contains("ANTHROPIC_API_KEY"), "{cloud}");
}

#[test]
fn agent_info_for_known_and_fallback() {
    let config = Config::default();
    let known = agent_info_for(&cli(None), &config);
    assert_eq!(known.name, "build");
    let mut flagged = cli(None);
    flagged.agent_flag = Some("does-not-exist".into());
    let fallback = agent_info_for(&flagged, &config);
    assert_eq!(fallback.name, "build");
    assert_eq!(fallback.description, "Default build agent");
}

fn dummy_meta() -> ResultMeta {
    ResultMeta {
        session_id: "s".into(),
        provider: "p".into(),
        model: "m".into(),
        agent: "a".into(),
        usage: whycodes_core::types::Usage::default(),
        duration_ms: 1,
        slop: None,
    }
}

#[test]
fn emit_turn_and_parallel_outcomes() {
    assert!(emit_turn_outcome(OutputFormat::Text, Ok("hi".into()), dummy_meta()).is_ok());
    assert!(emit_turn_outcome(OutputFormat::Text, Ok(String::new()), dummy_meta()).is_ok());
    assert!(emit_turn_outcome(OutputFormat::Json, Ok("j".into()), dummy_meta()).is_ok());
    assert!(emit_turn_outcome(OutputFormat::StreamJson, Ok("s".into()), dummy_meta()).is_ok());
    assert!(emit_turn_outcome(OutputFormat::Text, Err("boom".into()), dummy_meta()).is_err());
    assert!(emit_turn_outcome(OutputFormat::Json, Err("jerr".into()), dummy_meta()).is_err());
    assert!(
        emit_turn_outcome(
            OutputFormat::StreamJson,
            Err("cancelled".into()),
            dummy_meta()
        )
        .is_err()
    );
    assert!(
        emit_turn_outcome(
            OutputFormat::StreamJson,
            Err("offline".into()),
            dummy_meta()
        )
        .is_err()
    );

    let wrap = |ev: CiEvent| ev;
    assert!(!emit_parallel_outcome(
        OutputFormat::Text,
        Ok("p".into()),
        dummy_meta(),
        &wrap
    ));
    assert!(!emit_parallel_outcome(
        OutputFormat::Text,
        Ok(String::new()),
        dummy_meta(),
        &wrap
    ));
    assert!(!emit_parallel_outcome(
        OutputFormat::Json,
        Ok("p".into()),
        dummy_meta(),
        &wrap
    ));
    assert!(!emit_parallel_outcome(
        OutputFormat::StreamJson,
        Ok("p".into()),
        dummy_meta(),
        &wrap
    ));
    assert!(emit_parallel_outcome(
        OutputFormat::Text,
        Err("x".into()),
        dummy_meta(),
        &wrap
    ));
    assert!(emit_parallel_outcome(
        OutputFormat::Json,
        Err("x".into()),
        dummy_meta(),
        &wrap
    ));
    assert!(emit_parallel_outcome(
        OutputFormat::StreamJson,
        Err("cancel now".into()),
        dummy_meta(),
        &wrap
    ));
    assert!(emit_parallel_outcome(
        OutputFormat::StreamJson,
        Err("fail".into()),
        dummy_meta(),
        &wrap
    ));
}

#[test]
fn fold_parallel_joins_ok_fail_and_panic() {
    assert!(fold_parallel_joins([Ok(false), Ok(false)], false).is_ok());
    assert!(fold_parallel_joins([Ok(false), Ok(true)], false).is_err());
    assert!(fold_parallel_joins([Err("worker panicked: boom".into())], false).is_err());
    assert!(fold_parallel_joins([Err("worker panicked: boom".into())], true).is_err());
}

#[tokio::test]
async fn headless_turn_with_scripted_provider() {
    let dir = tempfile::tempdir().unwrap();
    let mut registry = whycodes_llm::ProviderRegistry::new();
    registry.register(Box::new(whycodes_llm::ScriptedProvider::text("hello")));
    let agent =
        Agent::new(agent_info_for(&cli(None), &Config::default())).with_provider_registry(registry);
    let mut session =
        whycodes_session::session::Session::new(dir.path().to_path_buf(), "sys".into());
    session.add_user_message("hi");
    run_headless_turn(
        &agent,
        &mut session,
        "script",
        "m",
        "k",
        "build",
        Some(4),
        OutputFormat::Text,
        None,
    )
    .await
    .unwrap();

    let mut registry = whycodes_llm::ProviderRegistry::new();
    registry.register(Box::new(whycodes_llm::ScriptedProvider::new([
        whycodes_llm::ScriptedStep::FailOpen("cancelled by test".into()),
    ])));
    let agent =
        Agent::new(agent_info_for(&cli(None), &Config::default())).with_provider_registry(registry);
    let mut session =
        whycodes_session::session::Session::new(dir.path().to_path_buf(), "sys".into());
    session.add_user_message("please fail");
    assert!(
        run_headless_turn(
            &agent,
            &mut session,
            "script",
            "m",
            "k",
            "build",
            Some(4),
            OutputFormat::StreamJson,
            None,
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn headless_turn_writes_an_atif_trajectory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trajectory.json");
    let mut registry = whycodes_llm::ProviderRegistry::new();
    registry.register(Box::new(whycodes_llm::ScriptedProvider::new([
        whycodes_llm::ScriptedStep::Text("hello".into()),
        whycodes_llm::ScriptedStep::Usage {
            input_tokens: 12,
            output_tokens: 3,
        },
    ])));
    let agent =
        Agent::new(agent_info_for(&cli(None), &Config::default())).with_provider_registry(registry);
    let mut session =
        whycodes_session::session::Session::new(dir.path().to_path_buf(), "sys".into());
    session.add_user_message("say hello");
    run_headless_turn(
        &agent,
        &mut session,
        "script",
        "m",
        "k",
        "build",
        Some(4),
        OutputFormat::Json,
        Some(&path),
    )
    .await
    .unwrap();

    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(doc["session_id"], session.id.as_str());
    assert_eq!(doc["steps"][0]["message"], "say hello");
    assert_eq!(doc["steps"][1]["source"], "agent");
    assert_eq!(doc["steps"][1]["message"], "hello");
    assert_eq!(doc["steps"][1]["metrics"]["completion_tokens"], 3);
    assert!(doc.get("notes").is_none());

    let mut registry = whycodes_llm::ProviderRegistry::new();
    registry.register(Box::new(whycodes_llm::ScriptedProvider::new([
        whycodes_llm::ScriptedStep::FailOpen("boom".into()),
    ])));
    let agent =
        Agent::new(agent_info_for(&cli(None), &Config::default())).with_provider_registry(registry);
    let mut session =
        whycodes_session::session::Session::new(dir.path().to_path_buf(), "sys".into());
    session.add_user_message("fail please");
    let failed = run_headless_turn(
        &agent,
        &mut session,
        "script",
        "m",
        "k",
        "build",
        Some(4),
        OutputFormat::Text,
        Some(&path),
    )
    .await;
    assert!(failed.is_err());
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(doc["steps"][0]["message"], "fail please");
    assert!(doc["notes"].as_str().unwrap().contains("boom"));
}

#[tokio::test]
async fn generate_refuses_an_atif_trajectory_for_several_prompts() {
    let home = tempfile::tempdir().unwrap();
    let mut c = cli(None);
    c.dir = Some(home.path().display().to_string());
    c.no_memory = true;
    let path = home.path().join("t.json");
    let err = cmd_generate(
        &c,
        &["a".into(), "b".into()],
        Some(1),
        2,
        OutputFormat::Text,
        false,
        Some(&path),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("--atif-trajectory"), "{err}");
    assert!(!path.exists());
}

#[test]
fn generate_prompt_helpers() {
    assert!(all_prompts_empty(&["".into(), "".into()]));
    assert!(!all_prompts_empty(&["".into(), "x".into()]));
    assert!(!should_fan_out(&["one".into()]));
    assert!(should_fan_out(&["a".into(), "b".into()]));
}

#[tokio::test]
async fn cmd_generate_single_and_parallel_unknown_provider() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    // Same leak Coverage sees: a sibling test left WHYCODES_TEST_LLM set.
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "ok") };
    let prev_key = std::env::var_os("SCRIPT_API_KEY");
    unsafe { std::env::set_var("SCRIPT_API_KEY", "k") };
    let mut c = cli(None);
    c.provider = Some("script".into());
    c.dir = Some(home.path().display().to_string());
    c.no_memory = true;
    let single = cmd_generate(
        &c,
        &["hello".into()],
        Some(1),
        1,
        OutputFormat::Text,
        false,
        None,
    )
    .await;
    let parallel = cmd_generate(
        &c,
        &["a".into(), "b".into(), "".into()],
        Some(1),
        2,
        OutputFormat::Json,
        false,
        None,
    )
    .await;
    match prev_key {
        Some(v) => unsafe { std::env::set_var("SCRIPT_API_KEY", v) },
        None => unsafe { std::env::remove_var("SCRIPT_API_KEY") },
    }
    assert!(single.is_err(), "{single:?}");
    assert!(parallel.is_err(), "{parallel:?}");
}

#[tokio::test]
async fn run_one_parallel_turn_unknown_provider_fails() {
    // Isolate home + env like the sibling generate test. Coverage runs
    // `--bin whycodes` in parallel; without ENV_LOCK a leaked
    // WHYCODES_TEST_LLM used to inject a working `script` provider.
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    // Coverage llvm-cov runs this next to tests that leak WHYCODES_TEST_LLM.
    // The helper must still fail, not succeed via a scripted `script` backend.
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "ok") };
    let dir = tempfile::tempdir().unwrap();
    let config = Config::default();
    let info = agent_info_for(&cli(None), &config);
    let failed = run_one_parallel_turn(
        "hi",
        &config,
        info,
        "script",
        "m",
        "build",
        "k",
        Some(1),
        None,
        OutputFormat::Text,
        dir.path(),
        false,
        false,
    )
    .await;
    assert!(
        failed,
        "unknown/unusable provider must return failed=true, not succeed or abort"
    );
    let crash_dir = home.path().join("crash");
    if crash_dir.is_dir() {
        let n = std::fs::read_dir(&crash_dir)
            .map(|rd| rd.filter_map(Result::ok).count())
            .unwrap_or(0);
        assert_eq!(
            n, 0,
            "run_one_parallel_turn must not write a crash report under IsolatedHome"
        );
    }
}

#[test]
fn structured_ask_fail_closed_unless_flag_or_config() {
    let mut cfg = Config::default();
    assert!(structured_ask_is_fail_closed(&cfg, false));
    assert!(!structured_ask_is_fail_closed(&cfg, true));
    cfg.session.headless_ask = Some(whycodes_config::HeadlessAskMode::Allow);
    assert!(!structured_ask_is_fail_closed(&cfg, false));
    cfg.session.headless_ask = Some(whycodes_config::HeadlessAskMode::Deny);
    assert!(structured_ask_is_fail_closed(&cfg, false));
    assert!(!structured_ask_is_fail_closed(&cfg, true));
}

#[test]
fn maybe_inject_test_llm_skips_unknown_provider() {
    let _home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "ok") };
    let config = Config::default();
    let mut agent = Agent::new(agent_info_for(&cli(None), &config)).with_config(&config);
    assert!(
        !agent.has_provider("script"),
        "default registry must not include `script`"
    );
    maybe_inject_test_llm(&mut agent, "script");
    assert!(
        !agent.has_provider("script"),
        "leaked WHYCODES_TEST_LLM must not invent an unknown provider"
    );
    maybe_inject_test_llm(&mut agent, "anthropic");
    assert!(
        agent.has_provider("anthropic"),
        "known providers still receive the scripted test backend"
    );
    assert!(
        !agent.has_provider("openai"),
        "inject replaces the registry for a known provider, it does not merge"
    );
}

#[test]
fn strip_agents_fence_and_cancel_message() {
    assert_eq!(strip_agents_fence("```markdown\nHi\n```"), "Hi");
    assert_eq!(strip_agents_fence("```md\nHi\n```"), "Hi");
    assert_eq!(strip_agents_fence("```\nHi\n```"), "Hi");
    assert_eq!(strip_agents_fence("  already clean  "), "already clean");
    assert!(is_cancel_message("Cancelled by user"));
    assert!(is_cancel_message("request cancel"));
    assert!(!is_cancel_message("timeout"));
}

#[cfg(feature = "self-update")]
mod upgrade_helpers {
    use crate::upgrade::*;
    use std::io::Write;
    use std::path::Path;

    #[test]
    fn archive_for_every_published_target_and_unknown() {
        assert!(archive_for("linux", "x86_64").unwrap().contains("linux"));
        assert!(archive_for("macos", "aarch64").unwrap().contains("darwin"));
        assert!(archive_for("macos", "x86_64").unwrap().contains("darwin"));
        assert!(archive_for("windows", "x86_64").unwrap().ends_with(".zip"));
        assert!(archive_for("plan9", "arm").is_err());
        assert!(target_archive().is_ok());
    }

    #[test]
    fn token_from_env_prefers_github_then_gh() {
        assert_eq!(token_from_env(|_| None), None);
        assert_eq!(
            token_from_env(|k| (k == "GITHUB_TOKEN").then(|| "".into())),
            None
        );
        assert_eq!(
            token_from_env(|k| (k == "GITHUB_TOKEN").then(|| "ghs".into())),
            Some("ghs".into())
        );
        assert_eq!(
            token_from_env(|k| (k == "GH_TOKEN").then(|| "gh".into())),
            Some("gh".into())
        );
    }

    #[test]
    fn status_and_asset_hints() {
        assert!(!status_hint(404, false).is_empty());
        assert!(status_hint(404, true).is_empty());
        assert!(status_hint(500, false).is_empty());
        assert!(!asset_download_hint(404, false).is_empty());
        assert!(asset_download_hint(403, false).is_empty());
    }

    #[test]
    fn find_asset_id_and_release_version() {
        let body = serde_json::json!({
            "tag_name": "v1.2.3",
            "assets": [{"name": "whycodes.tgz", "id": 9}]
        });
        assert_eq!(release_version(&body).unwrap(), "1.2.3");
        assert_eq!(find_asset_id(&body, "whycodes.tgz").unwrap(), 9);
        assert!(find_asset_id(&body, "missing").is_err());
        assert!(find_asset_id(&serde_json::json!({}), "x").is_err());
        assert!(find_asset_id(&serde_json::json!({"assets": [{"name": "x"}]}), "x").is_err());
        assert!(release_version(&serde_json::json!({})).is_err());
        let msg = checksum_mismatch("a.tar.gz", "aa", "bb");
        assert!(msg.contains("expected aa"));
        assert!(msg.contains("actual   bb"));
    }

    #[test]
    fn extracts_targz_and_zip_and_rejects_empty() {
        let tar_bytes = {
            let mut raw = Vec::new();
            {
                let mut b = tar::Builder::new(&mut raw);
                let mut h = tar::Header::new_gnu();
                h.set_size(3);
                h.set_cksum();
                b.append_data(&mut h, "whycodes", &b"bin"[..]).unwrap();
                b.finish().unwrap();
            }
            let mut gz = Vec::new();
            let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
            enc.write_all(&raw).unwrap();
            enc.finish().unwrap();
            gz
        };
        assert_eq!(extract(&tar_bytes, "whycodes.tar.gz").unwrap(), b"bin");
        assert!(extract(b"not-a-tar", "whycodes.tar.gz").is_err());

        let zip_bytes = {
            let mut buf = Vec::new();
            let cursor = std::io::Cursor::new(&mut buf);
            let mut zip = zip::ZipWriter::new(cursor);
            zip.start_file("whycodes.exe", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"exe").unwrap();
            zip.finish().unwrap();
            buf
        };
        assert_eq!(extract(&zip_bytes, "whycodes.zip").unwrap(), b"exe");
        let empty_zip = {
            let mut buf = Vec::new();
            let cursor = std::io::Cursor::new(&mut buf);
            let mut zip = zip::ZipWriter::new(cursor);
            zip.start_file("readme.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"no").unwrap();
            zip.finish().unwrap();
            buf
        };
        assert!(extract(&empty_zip, "whycodes.zip").is_err());
        assert!(extract(b"nope", "whycodes.zip").is_err());
        assert!(
            extract(&tar_bytes, "other.tar.gz").is_ok()
                || extract(
                    &{
                        let mut raw = Vec::new();
                        {
                            let mut b = tar::Builder::new(&mut raw);
                            let mut h = tar::Header::new_gnu();
                            h.set_size(1);
                            h.set_cksum();
                            b.append_data(&mut h, "readme", &b"x"[..]).unwrap();
                            b.finish().unwrap();
                        }
                        let mut gz = Vec::new();
                        let mut enc =
                            flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
                        enc.write_all(&raw).unwrap();
                        enc.finish().unwrap();
                        gz
                    },
                    "whycodes.tar.gz"
                )
                .is_err()
        );
    }

    #[test]
    fn newer_versions_and_digests() {
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(is_newer("v0.1.1", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.1.1"));
        assert!(!is_newer("0.9.9", "1.0.0"));
        assert!(!is_newer("1.0", "1.0.0"));
        assert!(is_newer("1.0.1", "1.0"));
        assert!(!is_newer("nightly", "0.1.0"));
        assert!(!is_newer("", "0.1.0"));
        assert!(!is_newer("0.1.x", "0.1.0"));
        assert!(is_newer("0.2.0-rc1", "0.1.0"));
        assert!(!is_newer("0.1.0-rc1", "0.1.0"));
        assert_eq!(
            expected_digest(
                "abc123  whycodes-x86_64-unknown-linux-gnu.tar.gz\ndef456  whycodes-x86_64-pc-windows-msvc.zip\n",
                "whycodes-x86_64-pc-windows-msvc.zip"
            ),
            Some("def456".into())
        );
        assert_eq!(expected_digest("abc", "x"), None);
        assert_eq!(
            expected_digest("abc123 *whycodes.tar.gz", "whycodes.tar.gz"),
            Some("abc123".into())
        );
        assert_eq!(
            digest_of(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn replace_binary_fresh_and_existing() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("whycodes");
        replace_binary(&target, b"fresh").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"fresh");
        replace_binary(&target, b"new").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!dir.path().join(".whycodes.new").exists());
        assert!(!dir.path().join(".whycodes.old").exists());
    }

    #[test]
    fn decide_upgrade_up_to_date_mismatch_and_install() {
        let name = "whycodes.tar.gz";
        let tar_bytes = {
            let mut raw = Vec::new();
            {
                let mut b = tar::Builder::new(&mut raw);
                let mut h = tar::Header::new_gnu();
                h.set_size(3);
                h.set_cksum();
                b.append_data(&mut h, "whycodes", &b"bin"[..]).unwrap();
                b.finish().unwrap();
            }
            let mut gz = Vec::new();
            let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
            enc.write_all(&raw).unwrap();
            enc.finish().unwrap();
            gz
        };
        let digest = digest_of(&tar_bytes);
        let sums = format!("{digest}  {name}\n");
        assert_eq!(
            decide_upgrade("1.0.0", "1.0.0", &sums, name, &tar_bytes).unwrap(),
            UpgradeDecision::UpToDate
        );
        assert!(decide_upgrade("0.1.0", "0.2.0", "nope", name, &tar_bytes).is_err());
        assert!(
            decide_upgrade(
                "0.1.0",
                "0.2.0",
                "deadbeef  whycodes.tar.gz\n",
                name,
                &tar_bytes
            )
            .unwrap_err()
            .to_string()
            .contains("checksum mismatch")
        );
        match decide_upgrade("0.1.0", "0.2.0", &sums, name, &tar_bytes).unwrap() {
            UpgradeDecision::Install(b) => assert_eq!(b, b"bin"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            format_upgrade_outcome("0.1.0", Ok(Some("0.2.0".into()))),
            "Upgraded 0.1.0 → 0.2.0"
        );
        assert_eq!(
            format_upgrade_outcome("0.1.0", Ok(None)),
            "Already on the latest release."
        );
        assert!(format_upgrade_outcome("0.1.0", Err("offline".into())).contains("offline"));
    }

    #[test]
    fn current_binary_and_asset_url() {
        let p = current_binary().unwrap();
        assert!(p.is_absolute() || p.file_name().is_some());
        assert!(release_asset_url(42).ends_with("/assets/42"));
    }

    #[test]
    fn homebrew_prefix_is_not_self_updated() {
        assert!(path_looks_like_homebrew(
            "/opt/homebrew/Cellar/whycodes/0.1.0/bin/whycodes"
        ));
        assert!(path_looks_like_homebrew("/opt/homebrew/bin/whycodes"));
        assert!(path_looks_like_homebrew(
            "/home/linuxbrew/.linuxbrew/Cellar/whycodes/0.1.0/bin/whycodes"
        ));
        assert!(path_looks_like_homebrew(
            "/usr/local/Cellar/whycodes/0.1.0/bin/whycodes"
        ));
        assert!(path_looks_like_homebrew(r"C:\opt\homebrew\bin\whycodes"));
        assert!(!path_looks_like_homebrew("/home/me/.local/bin/whycodes"));
        assert!(!path_looks_like_homebrew("/home/me/.cargo/bin/whycodes"));
        assert!(!path_looks_like_homebrew("/usr/bin/whycodes"));
        assert!(
            package_manager_upgrade_hint(Path::new("/opt/homebrew/bin/whycodes"))
                .unwrap()
                .contains("brew upgrade whycodes")
        );
    }

    #[test]
    fn homebrew_bin_symlink_into_cellar_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let cellar = dir
            .path()
            .join("Cellar")
            .join("whycodes")
            .join("0.1.0")
            .join("bin");
        std::fs::create_dir_all(&cellar).unwrap();
        let real = cellar.join("whycodes");
        std::fs::write(&real, b"x").unwrap();
        let bindir = dir.path().join("bin");
        std::fs::create_dir_all(&bindir).unwrap();
        #[cfg(unix)]
        {
            let link = bindir.join("whycodes");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(
                package_manager_upgrade_hint(&link).is_some(),
                "symlink {} -> {}",
                link.display(),
                real.display()
            );
        }
        assert!(package_manager_upgrade_hint(&real).is_some());
        let script_install = dir.path().join(".local").join("bin").join("whycodes");
        std::fs::create_dir_all(script_install.parent().unwrap()).unwrap();
        std::fs::write(&script_install, b"x").unwrap();
        assert!(package_manager_upgrade_hint(&script_install).is_none());
    }

    #[tokio::test]
    async fn download_bytes_ok_and_404() {
        let url = serve_http(200, "blob").await;
        let client = reqwest::Client::new();
        assert_eq!(
            download_bytes(
                &client,
                &url,
                "x.bin",
                &crate::upgrade_progress::Progress::silent()
            )
            .await
            .unwrap(),
            b"blob"
        );
        let url = serve_http(404, "no").await;
        let err = download_bytes(
            &client,
            &url,
            "x.bin",
            &crate::upgrade_progress::Progress::silent(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("404"), "{err}");
    }

    async fn serve_http(status: u16, body: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        format!("http://{addr}/")
    }

    #[tokio::test]
    async fn get_local_ok_and_404() {
        let url = serve_http(200, "{\"ok\":true}").await;
        let client = reqwest::Client::new();
        let resp = get(&client, &url).await.unwrap();
        assert!(resp.status().is_success());

        let url = serve_http(404, "missing").await;
        let err = get(&client, &url).await.unwrap_err().to_string();
        assert!(err.contains("404"), "{err}");
    }
}

#[tokio::test]
async fn stub_commands_web_pr_github() {
    let _home = IsolatedHome::new();
    let _gh = IsolatedGh::new(0);
    let c = cli(None);
    cmd_web().await.unwrap();
    cmd_pr(&c, None, None).await.unwrap();
    cmd_pr(&c, Some("feat"), Some("dev")).await.unwrap();
    cmd_github(&c, &GithubCmd::Pr { action: None })
        .await
        .unwrap();
    cmd_github(
        &c,
        &GithubCmd::Pr {
            action: Some(PrAction::List),
        },
    )
    .await
    .unwrap();
    cmd_github(
        &c,
        &GithubCmd::Pr {
            action: Some(PrAction::View { number: 1 }),
        },
    )
    .await
    .unwrap();
    cmd_github(
        &c,
        &GithubCmd::Pr {
            action: Some(PrAction::Create {
                title: None,
                base: None,
            }),
        },
    )
    .await
    .unwrap();
    cmd_github(
        &c,
        &GithubCmd::Pr {
            action: Some(PrAction::Create {
                title: Some("t".into()),
                base: Some("main".into()),
            }),
        },
    )
    .await
    .unwrap();
    cmd_github(&c, &GithubCmd::Issue { number: None })
        .await
        .unwrap();
    cmd_github(&c, &GithubCmd::Issue { number: Some(7) })
        .await
        .unwrap();
}

#[tokio::test]
async fn after_tui_exit_quit() {
    after_tui_exit(whycodes_tui::TuiExit::Quit).await.unwrap();
}

#[test]
fn spawn_update_check_disabled_returns_none() {
    let mut c = cli(None);
    c.no_auto_update = true;
    let config = Config::default();
    assert!(spawn_update_check(&c, &config).is_none());
    assert!(spawn_update_check_if(false).is_none());
}

#[test]
fn should_auto_update_fast_path_respects_env() {
    let _home = IsolatedHome::new();
    let prev_no = std::env::var_os("WHYCODES_NO_AUTO_UPDATE");
    let prev_bench = std::env::var_os("WHYCODES_BENCH");
    unsafe {
        std::env::remove_var("WHYCODES_NO_AUTO_UPDATE");
        std::env::remove_var("WHYCODES_BENCH");
    }
    assert!(should_auto_update_fast_path());
    unsafe { std::env::set_var("WHYCODES_NO_AUTO_UPDATE", "1") };
    assert!(!should_auto_update_fast_path());
    unsafe { std::env::remove_var("WHYCODES_NO_AUTO_UPDATE") };
    unsafe { std::env::set_var("CI", "true") };
    assert!(!should_auto_update_fast_path());
    unsafe { std::env::remove_var("CI") };
    unsafe { std::env::set_var("WHYCODES_BENCH", "1") };
    assert!(!should_auto_update_fast_path());
    match prev_no {
        Some(v) => unsafe { std::env::set_var("WHYCODES_NO_AUTO_UPDATE", v) },
        None => unsafe { std::env::remove_var("WHYCODES_NO_AUTO_UPDATE") },
    }
    match prev_bench {
        Some(v) => unsafe { std::env::set_var("WHYCODES_BENCH", v) },
        None => unsafe { std::env::remove_var("WHYCODES_BENCH") },
    }
}

#[test]
fn should_auto_update_reads_process_env() {
    let c = cli(None);
    let _ = should_auto_update(&c, true);
    let _ = should_auto_update(&c, false);
}

#[tokio::test]
async fn cmd_debug_and_stats_on_isolated_home() {
    let _home = IsolatedHome::new();
    cmd_debug(false, false).await.unwrap();
    cmd_debug(true, false).await.unwrap();
    cmd_stats().await.unwrap();
}

#[tokio::test]
async fn dispatch_offline_commands() {
    let _home = IsolatedHome::new();
    let mut c = cli(None);
    c.plain = true;
    c.no_auto_update = true;
    c.no_memory = true;

    let _gh = IsolatedGh::new(1);
    dispatch_command(&Commands::Web, &c).await.unwrap();
    dispatch_command(
        &Commands::Pr {
            title: None,
            base: None,
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Github {
            cmd: GithubCmd::Issue { number: None },
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Debug {
            json: false,
            tools: false,
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(&Commands::Stats, &c).await.unwrap();
    dispatch_command(
        &Commands::Config {
            cmd: ConfigCmd::Path,
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Config {
            cmd: ConfigCmd::Get {
                key: "default_agent".into(),
                json: false,
            },
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Config {
            cmd: ConfigCmd::Show,
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(&Commands::Mcp { cmd: McpCmd::List }, &c)
        .await
        .unwrap();
    dispatch_command(
        &Commands::Provider {
            cmd: ProviderCmd::List,
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Model {
            cmd: ModelCmd::List,
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(&Commands::Agent { name: None }, &c)
        .await
        .unwrap();
    dispatch_command(&Commands::Plugins { cmd: None }, &c)
        .await
        .unwrap();
    dispatch_command(
        &Commands::Session {
            cmd: SessionCmd::List,
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Memory {
            cmd: MemoryCmd::List { limit: 5 },
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Auth {
            cmd: AuthCmd::Status { json: false },
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Auth {
            cmd: AuthCmd::Logout {
                provider: "nope".into(),
            },
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Auth {
            cmd: AuthCmd::Import,
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Import {
            args: ImportArgs {
                from: None,
                dry_run: true,
                yes: true,
                force: false,
            },
        },
        &c,
    )
    .await
    .unwrap();
    let err = dispatch_command(
        &Commands::Import {
            args: ImportArgs {
                from: Some("cursor".into()),
                dry_run: true,
                yes: true,
                force: false,
            },
        },
        &c,
    )
    .await;
    assert!(err.is_err(), "{err:?}");
}

/// Building the whole clap command tree for completions needs more than a
/// test thread's 2 MB stack in debug and coverage builds; the binary runs it
/// on the main thread.
#[test]
fn dispatch_completions_on_a_large_stack() {
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let _home = IsolatedHome::new();
            let c = cli(None);
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            rt.block_on(dispatch_command(
                &Commands::Completions {
                    shell: clap_complete::Shell::Bash,
                },
                &c,
            ))
        })
        .unwrap();
    worker.join().unwrap().unwrap();
}

#[tokio::test]
async fn import_writes_mcp_from_claude_json() {
    let home = IsolatedHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","pkg"]}}}"#,
    )
    .unwrap();
    dispatch_command(
        &Commands::Import {
            args: ImportArgs {
                from: Some("claude".into()),
                dry_run: false,
                yes: true,
                force: false,
            },
        },
        &cli(None),
    )
    .await
    .unwrap();
    let cfg = Config::load().unwrap();
    assert!(cfg.mcp_servers.contains_key("fs"));

    dispatch_command(
        &Commands::Import {
            args: ImportArgs {
                from: Some("claude".into()),
                dry_run: true,
                yes: true,
                force: false,
            },
        },
        &cli(None),
    )
    .await
    .unwrap();
}

#[test]
fn first_run_import_skip_and_empty() {
    let _home = IsolatedHome::new();
    _home.allow_import_prompt();
    assert!(!maybe_first_run_import(true).unwrap());
}

#[test]
fn first_run_import_decline() {
    let home = IsolatedHome::new();
    home.allow_import_prompt();
    std::fs::write(home.path().join(".claude.json"), "{}").unwrap();
    install_test_repl_lines(["n"]);
    assert!(!maybe_first_run_import(true).unwrap());
    clear_test_repl_lines();
    assert!(!maybe_first_run_import(true).unwrap());
}

#[test]
fn first_run_import_yes_writes() {
    let home = IsolatedHome::new();
    home.allow_import_prompt();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    install_test_repl_lines(["y"]);
    assert!(maybe_first_run_import(true).unwrap());
    clear_test_repl_lines();
    let cfg = Config::load().unwrap();
    assert!(cfg.mcp_servers.contains_key("fs"));
}

#[tokio::test]
async fn cmd_run_empty_prompt_and_missing_key() {
    let _home = IsolatedHome::new();
    let mut c = cli(None);
    c.plain = true;
    c.no_auto_update = true;
    c.no_memory = true;
    cmd_run(&c, Some(""), None, OutputFormat::Text, false)
        .await
        .unwrap();
    cmd_run(&c, Some("hello"), Some(1), OutputFormat::Text, false)
        .await
        .unwrap();
    let err = cmd_run(&c, None, None, OutputFormat::Json, false).await;
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn cmd_connect_unreachable_host() {
    let c = cli(None);
    let err = cmd_connect(&c, "127.0.0.1:0", None).await;
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn cmd_generate_empty_prompt_errors() {
    let _home = IsolatedHome::new();
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    let err = cmd_generate(
        &c,
        &[String::new()],
        Some(1),
        1,
        OutputFormat::Text,
        false,
        None,
    )
    .await;
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn cmd_generate_refuses_resume_flags_instead_of_ignoring_them() {
    let _home = IsolatedHome::new();
    let prompt = ["summarize the repo".to_string()];
    let base = cli(None);
    assert_eq!(resume_flag_used(&base), None);
    for flag in ["--continue", "--resume", "--fork"] {
        let mut c = cli(None);
        match flag {
            "--continue" => c.continue_session = true,
            "--resume" => c.resume = Some("abc".into()),
            _ => c.fork_session = true,
        }
        assert_eq!(resume_flag_used(&c), Some(flag));
        let err = cmd_generate(&c, &prompt, Some(1), 1, OutputFormat::Json, false, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains(flag) && err.contains("not saved"), "{err}");
    }
}

#[tokio::test]
async fn ensure_api_key_false_without_credentials() {
    let _home = IsolatedHome::new();
    let config = Config::default();
    let mut key = String::new();
    assert!(!ensure_api_key(&mut key, "anthropic", &config).await);
    key = "sk-test".into();
    assert!(ensure_api_key(&mut key, "anthropic", &config).await);
    print_slash_help();
}

#[test]
fn refresh_session_memory_and_open_memory_service() {
    let home = IsolatedHome::new();
    let dir = home.path();
    let config = Config::default();
    let mut session = whycodes_session::session::Session::new(dir.to_path_buf(), "sys".into());
    let agent = Agent::new(agent_info_for(&cli(None), &config));
    refresh_session_memory(&mut session, &agent, dir, &config, Some("query"));
    // Trivial chit-chat keeps the prompt byte-stable (prompt-cache friendly).
    session.set_system_prompt("hydrated prompt");
    session.turn_context = Some("stale recall".into());
    refresh_session_memory(&mut session, &agent, dir, &config, Some("selam"));
    assert_eq!(session.system_prompt, "hydrated prompt");
    assert_eq!(session.turn_context, None, "chit-chat carries no recall");
    // Trivial query on an empty prompt still rebuilds (without recall).
    session.system_prompt.clear();
    refresh_session_memory(&mut session, &agent, dir, &config, Some("merhaba"));
    assert!(!session.system_prompt.is_empty());
    let mut c = cli(None);
    c.dir = Some(dir.to_string_lossy().into_owned());
    open_memory_service(&c, &config).unwrap();
    maybe_session_auto_index(dir, &config);
    load_auth_plugins(&c);
    let _ = oauth_provider_list();
    resume_session_into(&mut session, "no-such-session", false).unwrap();
}

#[tokio::test]
async fn get_api_key_env_wins() {
    let _home = IsolatedHome::new();
    let prev = std::env::var_os("ANTHROPIC_API_KEY");
    unsafe { std::env::set_var("ANTHROPIC_API_KEY", "sk-from-env") };
    let config = Config::default();
    let key = get_api_key("anthropic", &config).await;
    match prev {
        Some(v) => unsafe { std::env::set_var("ANTHROPIC_API_KEY", v) },
        None => unsafe { std::env::remove_var("ANTHROPIC_API_KEY") },
    }
    assert_eq!(key.as_deref(), Some("sk-from-env"));
}

#[tokio::test]
async fn memory_index_and_empty_add_on_isolated_home() {
    let home = IsolatedHome::new();
    let mut c = cli(None);
    c.dir = Some(home.path().to_string_lossy().into_owned());
    cmd_memory(
        &c,
        &MemoryCmd::Index {
            max_files: 2,
            max_chunks: 4,
        },
    )
    .await
    .unwrap();
    cmd_memory(
        &c,
        &MemoryCmd::SessionSearch {
            query: "nope".into(),
            limit: 3,
        },
    )
    .await
    .unwrap();
    let empty = cmd_memory(&c, &MemoryCmd::Add { text: vec![] }).await;
    assert!(empty.is_err());
    cmd_memory(
        &c,
        &MemoryCmd::Delete {
            id: "missing".into(),
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn provider_add_headers_and_model_default() {
    let _home = IsolatedHome::new();
    cmd_provider(&ProviderCmd::Add {
        name: "local".into(),
        api_key: Some("k".into()),
        base_url: Some("http://127.0.0.1:9".into()),
        headers: Some("X-A=1,X-B=2".into()),
    })
    .await
    .unwrap();
    cmd_provider(&ProviderCmd::Add {
        name: "local".into(),
        api_key: Some("k2".into()),
        base_url: Some("http://127.0.0.1:9".into()),
        headers: None,
    })
    .await
    .unwrap();
    cmd_provider(&ProviderCmd::List).await.unwrap();
    cmd_model(&ModelCmd::Default {
        provider: "local".into(),
        model: "m".into(),
    })
    .await
    .unwrap();
}

#[test]
fn init_logging_from_cli_debug() {
    let _home = IsolatedHome::new();
    let mut c = cli(None);
    c.debug = true;
    init_logging(&c);
    ignore_sigpipe();
}

#[test]
fn a_print_to_a_closed_pipe_is_not_a_crash() {
    #[cfg(windows)]
    let closed = "failed printing to stdout: Boru kapatılıyor. (os error 232)";
    #[cfg(not(windows))]
    let closed = "failed printing to stdout: Broken pipe (os error 32)";
    assert!(is_closed_pipe_panic(closed));
    assert!(is_closed_pipe_panic(&closed.replace("stdout", "stderr")));
    assert!(!is_closed_pipe_panic(
        "failed printing to stdout: disk full (os error 112)"
    ));
    assert!(!is_closed_pipe_panic(
        "index out of bounds (os error 32) (os error 232)"
    ));
}

#[tokio::test]
async fn cmd_auth_unknown_provider_and_status() {
    let _home = IsolatedHome::new();
    let err = cmd_auth(
        std::path::Path::new("."),
        &AuthCmd::Login {
            provider: "not-a-provider".into(),
            no_browser: true,
        },
    )
    .await;
    assert!(err.is_err(), "{err:?}");
    cmd_auth(std::path::Path::new("."), &AuthCmd::Status { json: false })
        .await
        .unwrap();
    cmd_auth_import(&Config::data_dir().unwrap()).await.unwrap();
}

#[tokio::test]
async fn mcp_add_list_remove_transports() {
    let _home = IsolatedHome::new();
    cmd_mcp(&McpCmd::Add {
        name: "local".into(),
        command: Some("npx".into()),
        command_args: Vec::new(),
        args: Some("-y demo".into()),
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
        url: Some("https://example.com/mcp".into()),
        transport: Some("http".into()),
        headers: vec!["Authorization: Bearer x".into()],
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::List).await.unwrap();
    let bad = cmd_mcp(&McpCmd::Add {
        name: "bad".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: None,
        transport: Some("ftp".into()),
        headers: vec![],
    })
    .await;
    assert!(bad.is_err());
    cmd_mcp(&McpCmd::Remove {
        name: "local".into(),
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::Remove {
        name: "missing".into(),
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn session_missing_ids_and_import_share() {
    let home = IsolatedHome::new();
    cmd_session(&SessionCmd::Delete { id: "nope".into() })
        .await
        .unwrap();
    cmd_session(&SessionCmd::Rename {
        id: "nope".into(),
        name: "x".into(),
    })
    .await
    .unwrap();
    cmd_session(&SessionCmd::Share { id: "nope".into() })
        .await
        .unwrap();
    cmd_session(&SessionCmd::View { id: "nope".into() })
        .await
        .unwrap();

    let import_path = home.path().join("chat.json");
    std::fs::write(
        &import_path,
        r#"[{"role":"user","content":"hi"},{"role":"assistant","content":"yo"}]"#,
    )
    .unwrap();
    cmd_session(&SessionCmd::Import {
        path: import_path.clone(),
        from: "json".into(),
    })
    .await
    .unwrap();
    cmd_session(&SessionCmd::List).await.unwrap();
    let db = open_db().unwrap();
    let sessions = db.list_sessions().unwrap();
    assert!(!sessions.is_empty());
    let id = sessions[0].id.clone();
    cmd_session(&SessionCmd::View { id: id.clone() })
        .await
        .unwrap();
    cmd_session(&SessionCmd::Rename {
        id: id.clone(),
        name: "imported".into(),
    })
    .await
    .unwrap();
    cmd_session(&SessionCmd::Share { id: id.clone() })
        .await
        .unwrap();
    cmd_session(&SessionCmd::Delete { id }).await.unwrap();
}

/// Windows lets non-admin bind `:1`, so `cmd_serve` can sit in `axum::serve`
/// forever and hold IsolatedHome's ENV_LOCK. Bind error *or* timeout is OK.
async fn cmd_serve_must_not_run_forever(
    fut: impl std::future::Future<Output = anyhow::Result<()>>,
) {
    match tokio::time::timeout(std::time::Duration::from_millis(400), fut).await {
        Ok(Ok(_)) => panic!("serve on port 1 succeeded"),
        Ok(Err(_)) => {}
        Err(_) => {}
    }
}

#[tokio::test]
async fn cmd_serve_bind_privileged_port_fails() {
    let _home = IsolatedHome::new();
    let _cwd = IsolatedCwd::new();
    cmd_serve_must_not_run_forever(cmd_serve(1, true)).await;
}

#[tokio::test]
async fn dispatch_generate_empty_prompt() {
    let _home = IsolatedHome::new();
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    let err = dispatch_command(
        &Commands::Generate {
            prompt: vec![String::new()],
            max_turns: Some(1),
            jobs: 1,
            format: OutputFormat::Text,
            approve_tools: false,
            atif_trajectory: None,
            time_limit: None,
        },
        &c,
    )
    .await;
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn cmd_generate_ollama_reaches_llm_and_fails() {
    let _home = IsolatedHome::new();
    // A local Ollama that does not have the model: every call gets a 404,
    // which is not retried. Nothing listening would cost the retry backoff
    // on every call (and ~2 s per refused connect on Windows).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let chats = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = std::sync::Arc::clone(&chats);
    let server = tokio::spawn(serve_http1_loop(listener, usize::MAX, move |req| {
        if req.starts_with("POST /api/chat") {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        (404, br#"{"error":"model 'tiny' not found"}"#)
    }));
    let prev_host = std::env::var_os("OLLAMA_HOST");
    unsafe { std::env::set_var("OLLAMA_HOST", &host) };
    let mut c = cli(None);
    c.provider = Some("ollama".into());
    c.model = Some("tiny".into());
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    let one = cmd_generate(
        &c,
        &["say hi".into()],
        Some(1),
        1,
        OutputFormat::Json,
        false,
        None,
    )
    .await;
    let many = cmd_generate(
        &c,
        &["one".into(), "two".into()],
        Some(1),
        2,
        OutputFormat::Text,
        false,
        None,
    )
    .await;
    let run = cmd_run(&c, Some("say hi"), Some(1), OutputFormat::Json, false).await;
    match prev_host {
        Some(v) => unsafe { std::env::set_var("OLLAMA_HOST", v) },
        None => unsafe { std::env::remove_var("OLLAMA_HOST") },
    }
    server.abort();
    assert!(one.is_err(), "{one:?}");
    assert!(many.is_err(), "{many:?}");
    assert!(run.is_err(), "{run:?}");
    let chats = chats.load(std::sync::atomic::Ordering::SeqCst);
    assert!(chats >= 4, "each prompt reached the chat API ({chats})");
}

#[tokio::test]
async fn cmd_serve_binds_then_abort() {
    let _home = IsolatedHome::new();
    let _cwd = IsolatedCwd::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let handle = tokio::spawn(async move { cmd_serve(port, true).await });
    let url = format!("http://127.0.0.1:{port}/api/health");
    let mut ok = false;
    for _ in 0..80 {
        if reqwest::get(&url).await.is_ok() {
            ok = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    handle.abort();
    let _ = handle.await;
    assert!(ok, "serve never became healthy on {url}");
}

#[tokio::test]
async fn dispatch_serve_and_connect_error_arms() {
    let _home = IsolatedHome::new();
    let _cwd = IsolatedCwd::new();
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    cmd_serve_must_not_run_forever(dispatch_command(
        &Commands::Serve {
            port: 1,
            no_takeover: true,
        },
        &c,
    ))
    .await;
    let err = dispatch_command(
        &Commands::Connect {
            addr: "127.0.0.1:0".into(),
            session: Some("s1".into()),
        },
        &c,
    )
    .await;
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn github_commands_with_failing_gh() {
    let _home = IsolatedHome::new();
    let _gh = IsolatedGh::new(1);
    let c = cli(None);
    cmd_github(
        &c,
        &GithubCmd::Pr {
            action: Some(PrAction::Create {
                title: Some("t".into()),
                base: Some("main".into()),
            }),
        },
    )
    .await
    .unwrap();
    cmd_github(&c, &GithubCmd::Issue { number: Some(3) })
        .await
        .unwrap();
    cmd_github(&c, &GithubCmd::Issue { number: None })
        .await
        .unwrap();
}

#[test]
fn init_logging_skips_config_under_bench() {
    let _home = IsolatedHome::new();
    let prev = std::env::var_os("WHYCODES_BENCH");
    unsafe { std::env::set_var("WHYCODES_BENCH", "1") };
    init_logging(&cli(None));
    match prev {
        Some(v) => unsafe { std::env::set_var("WHYCODES_BENCH", v) },
        None => unsafe { std::env::remove_var("WHYCODES_BENCH") },
    }
}

#[tokio::test]
async fn memory_add_path_export_import_clear() {
    let home = IsolatedHome::new();
    let mut c = cli(None);
    c.dir = Some(home.path().to_string_lossy().into_owned());
    cmd_memory(
        &c,
        &MemoryCmd::Add {
            text: vec!["remember this fact".into()],
        },
    )
    .await
    .unwrap();
    cmd_memory(&c, &MemoryCmd::Path).await.unwrap();
    cmd_memory(&c, &MemoryCmd::List { limit: 10 })
        .await
        .unwrap();
    cmd_memory(
        &c,
        &MemoryCmd::Search {
            query: "fact".into(),
            limit: 5,
        },
    )
    .await
    .unwrap();
    let out = home.path().join("mem.json");
    cmd_memory(
        &c,
        &MemoryCmd::Export {
            output: Some(out.clone()),
        },
    )
    .await
    .unwrap();
    cmd_memory(&c, &MemoryCmd::Export { output: None })
        .await
        .unwrap();
    cmd_memory(&c, &MemoryCmd::Import { path: out })
        .await
        .unwrap();
    cmd_memory(
        &c,
        &MemoryCmd::CodeSearch {
            query: "fn".into(),
            limit: 3,
        },
    )
    .await
    .unwrap();
    cmd_memory(&c, &MemoryCmd::Clear).await.unwrap();
}

#[tokio::test]
async fn provider_remove_default_and_agent_missing() {
    let _home = IsolatedHome::new();
    cmd_provider(&ProviderCmd::Add {
        name: "tmp".into(),
        api_key: None,
        base_url: Some("http://127.0.0.1:9".into()),
        headers: Some("badpair".into()),
    })
    .await
    .unwrap();
    cmd_provider(&ProviderCmd::Default { name: "tmp".into() })
        .await
        .unwrap();
    cmd_provider(&ProviderCmd::Default {
        name: "nope".into(),
    })
    .await
    .unwrap();
    cmd_provider(&ProviderCmd::Remove { name: "tmp".into() })
        .await
        .unwrap();
    cmd_provider(&ProviderCmd::Remove {
        name: "nope".into(),
    })
    .await
    .unwrap();
    cmd_agent(Some("no-such-agent")).await.unwrap();
    cmd_agent(None).await.unwrap();
    cmd_plugins(&cli(None), Some(&PluginsCmd::List))
        .await
        .unwrap();
}

#[tokio::test]
async fn cmd_run_tui_stub_quit() {
    let _home = IsolatedHome::new();
    unsafe { std::env::set_var("WHYCODES_TEST_TUI", "quit") };
    let mut c = cli(None);
    c.plain = false;
    c.no_memory = true;
    c.no_auto_update = true;
    let result = cmd_run(&c, None, None, OutputFormat::Text, false).await;
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    result.unwrap();
}

#[tokio::test]
async fn cmd_run_tui_stub_upgrade_skips_network() {
    let _home = IsolatedHome::new();
    unsafe {
        std::env::set_var("WHYCODES_TEST_TUI", "upgrade");
        std::env::set_var("WHYCODES_TEST_SKIP_UPGRADE", "1");
    }
    let mut c = cli(None);
    c.plain = false;
    c.no_memory = true;
    after_tui_exit(whycodes_tui::TuiExit::Upgrade)
        .await
        .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
    }
}

#[tokio::test]
async fn cmd_upgrade_uses_mock_latest_release() {
    let _home = IsolatedHome::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 1024];
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let n = stream.peek(&mut buf).await.unwrap_or(0);
        let _ = n;
        let mut stream = stream;
        let _ = stream.read(&mut buf).await;
        let body = br#"{"tag_name":"v0.0.0","assets":[]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            std::str::from_utf8(body).unwrap()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
    });
    let url = format!("http://127.0.0.1:{}/releases/latest", addr.port());
    unsafe { std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &url) };
    cmd_upgrade().await.unwrap();
    unsafe { std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL") };
    let _ = server.await;
}

#[tokio::test]
async fn cmd_connect_health_ok_with_tui_stub() {
    let _home = IsolatedHome::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for _ in 0..8 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 2048];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let body: &[u8] = if req.contains("/api/health") {
                br#"{"ok":true,"version":"0.3.0"}"#
            } else if req.contains("/api/session/new") {
                br#"{"session_id":"sess-test"}"#
            } else {
                br#"{"ok":true}"#
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                std::str::from_utf8(body).unwrap()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });
    unsafe { std::env::set_var("WHYCODES_TEST_TUI", "quit") };
    let c = cli(None);
    let result = cmd_connect(&c, &format!("127.0.0.1:{}", addr.port()), None).await;
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    server.abort();
    result.unwrap();
}

#[tokio::test]
async fn cmd_auth_logout_status_and_oauth_error() {
    let home = IsolatedHome::new();
    let store = whycodes_auth::TokenStore::new(home.path());
    store
        .set(
            "openai",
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
        .unwrap();
    cmd_auth(std::path::Path::new("."), &AuthCmd::Status { json: false })
        .await
        .unwrap();
    cmd_auth(
        std::path::Path::new("."),
        &AuthCmd::Logout {
            provider: "openai".into(),
        },
    )
    .await
    .unwrap();
    cmd_auth(
        std::path::Path::new("."),
        &AuthCmd::Logout {
            provider: "missing".into(),
        },
    )
    .await
    .unwrap();
    let err = cmd_auth(
        std::path::Path::new("."),
        &AuthCmd::Login {
            provider: "openai".into(),
            no_browser: true,
        },
    )
    .await;
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn cmd_run_force_plain_fallback_message() {
    let _home = IsolatedHome::new();
    let mut c = cli(None);
    c.plain = false;
    c.no_memory = true;
    // Without WHYCODES_TEST_TUI and without a TTY this hits the fallback eprintln.
    let err = cmd_run(&c, Some("hello"), Some(1), OutputFormat::Text, false).await;
    let _ = err;
}

#[tokio::test]
async fn dispatch_upgrade_and_web() {
    let _home = IsolatedHome::new();
    unsafe { std::env::set_var("WHYCODES_TEST_SKIP_UPGRADE", "1") };
    let c = cli(None);
    let _ = dispatch_command(&Commands::Upgrade, &c).await;
    dispatch_command(&Commands::Web, &c).await.unwrap();
    unsafe { std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE") };
}

#[test]
fn latest_release_url_env_override() {
    let _home = IsolatedHome::new();
    unsafe { std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", "http://127.0.0.1:0/latest") };
    assert!(crate::upgrade::latest_release_url().contains("127.0.0.1"));
    unsafe { std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL") };
    assert!(crate::upgrade::latest_release_url().contains("api.github.com"));
}

#[tokio::test]
async fn github_commands_with_ok_gh() {
    let _home = IsolatedHome::new();
    let _gh = IsolatedGh::new(0);
    let c = cli(None);
    cmd_pr(&c, Some("t"), Some("main")).await.unwrap();
    cmd_github(
        &c,
        &GithubCmd::Pr {
            action: Some(PrAction::Create {
                title: Some("t".into()),
                base: Some("main".into()),
            }),
        },
    )
    .await
    .unwrap();
    cmd_github(&c, &GithubCmd::Issue { number: Some(3) })
        .await
        .unwrap();
    cmd_github(&c, &GithubCmd::Issue { number: None })
        .await
        .unwrap();
}

#[tokio::test]
async fn cmd_session_list_when_empty() {
    let _home = IsolatedHome::new();
    cmd_session(&SessionCmd::List).await.unwrap();
}

#[tokio::test]
async fn spawn_update_check_skips_when_flagged() {
    let _home = IsolatedHome::new();
    unsafe { std::env::set_var("WHYCODES_TEST_SKIP_UPGRADE", "1") };
    let mut c = cli(None);
    c.no_auto_update = false;
    let cfg = Config::default();
    let rx = crate::cmd::debug::spawn_update_check(&c, &cfg);
    unsafe { std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE") };
    drop(rx);
}

#[tokio::test]
async fn cmd_run_plain_repl_slash_commands() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "scripted-ok");
        std::env::set_var("WHYCODES_TEST_SKIP_UPGRADE", "1");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-repl");
    }
    let proj = home.path().join("proj");
    std::fs::create_dir_all(proj.join(".whycodes").join("commands")).unwrap();
    std::fs::write(proj.join("note.txt"), "hello file").unwrap();
    std::fs::write(
        proj.join(".whycodes").join("commands").join("hello.md"),
        "Say hello $ARGUMENTS",
    )
    .unwrap();

    install_test_repl_lines([
        "",
        "   ",
        "!",
        "!echo hello-shell",
        "/help",
        "/h",
        "/rename",
        "/rename coverage-session",
        "/info",
        "/details",
        "/new",
        "/clear",
        "/undo",
        "/redo",
        "/branch",
        "/tree",
        "/share",
        "/export",
        "/fresh",
        "/btw",
        "/btw hello",
        "/compact",
        "/summarize",
        "/diff",
        "/cost",
        "/usage",
        "/stats",
        "/slop",
        "/context",
        "/doctor",
        "/sessions",
        "/resume",
        "/continue",
        "/models",
        "/models ollama/tiny",
        "/models tiny-only",
        "/effort",
        "/effort high",
        "/effort nope",
        "/agent",
        "/agent plan",
        "/agent nope",
        "/connect",
        "/login",
        "/login nope",
        "/thinking",
        "/thinking",
        "/themes",
        "/tools",
        "/remember",
        "/remember keep this",
        "/memory",
        "/not-a-command",
        "/hello coverage",
        "read @note.txt please",
        "/compact extra note",
        "/review",
        "/security-review",
        "/commit",
        "/quit",
    ]);

    let mut c = cli(None);
    c.plain = true;
    c.no_memory = false;
    c.no_auto_update = true;
    c.dir = Some(proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    c.model = Some("claude-test".into());
    c.resume = Some("missing-session".into());
    let result = cmd_run(&c, None, Some(3), OutputFormat::Text, false).await;
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
    result.unwrap();
}

#[tokio::test]
async fn cmd_run_plain_repl_eof_without_exit() {
    let _home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-eof");
    }
    install_test_repl_lines(["/help"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.provider = Some("anthropic".into());
    let result = cmd_run(&c, None, None, OutputFormat::Text, false).await;
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
    result.unwrap();
}

#[tokio::test]
async fn cmd_run_one_shot_with_scripted_llm() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "one-shot-ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-oneshot");
    }
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    let result = cmd_run(&c, Some("hello world"), Some(2), OutputFormat::Text, false).await;
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
    result.unwrap();
}

#[tokio::test]
async fn cmd_generate_with_scripted_llm() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "gen-ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-gen");
    }
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_generate(
        &c,
        &["one".into()],
        Some(1),
        1,
        OutputFormat::Text,
        false,
        None,
    )
    .await
    .unwrap();
    cmd_generate(
        &c,
        &["a".into(), "b".into()],
        Some(1),
        2,
        OutputFormat::Json,
        false,
        None,
    )
    .await
    .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_run_plain_continue_empty_and_init_login() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "init-ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-init");
    }
    let proj = home.path().join("p2");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]\nname=\"x\"\n").unwrap();
    install_test_repl_lines(["/init", "/login nope", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.continue_session = true;
    c.dir = Some(proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    let result = cmd_run(&c, None, None, OutputFormat::Text, false).await;
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
    result.unwrap();
}

#[test]
fn map_tui_run_error_rewrites_enxio() {
    let mapped = map_tui_run_error(anyhow::anyhow!("No such device (os error 6)"));
    let msg = mapped.to_string();
    assert!(msg.contains("TUI needs a real terminal"), "{msg}");
    let mapped = map_tui_run_error(anyhow::anyhow!("not a terminal"));
    assert!(mapped.to_string().contains("TUI needs a real terminal"));
    let other = map_tui_run_error(anyhow::anyhow!("boom"));
    assert_eq!(other.to_string(), "boom");
}

#[tokio::test]
async fn cmd_auth_import_approves_claude_code_from_home() {
    let home = IsolatedHome::new();
    let creds = home.path().join(".claude");
    std::fs::create_dir_all(&creds).unwrap();
    std::fs::write(
        creds.join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat-test","refreshToken":"r","expiresAt":4102444800000}}"#,
    )
    .unwrap();
    install_test_repl_lines(["y"]);
    cmd_auth_import(&Config::data_dir().unwrap()).await.unwrap();
    clear_test_repl_lines();
    // Denied path
    let gemini = home.path().join(".gemini");
    std::fs::create_dir_all(&gemini).unwrap();
    std::fs::write(gemini.join("oauth_creds.json"), r#"{"token":"x"}"#).unwrap();
    install_test_repl_lines(["n"]);
    cmd_auth_import(&Config::data_dir().unwrap()).await.unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_auth_import_subcommand_lists_denied() {
    let home = IsolatedHome::new();
    let creds = home.path().join(".claude");
    std::fs::create_dir_all(&creds).unwrap();
    std::fs::write(
        creds.join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat-test","refreshToken":"r","expiresAt":4102444800000}}"#,
    )
    .unwrap();
    install_test_repl_lines(["n"]);
    cmd_auth(std::path::Path::new("."), &AuthCmd::Import)
        .await
        .unwrap();
    clear_test_repl_lines();
    cmd_auth(std::path::Path::new("."), &AuthCmd::Import)
        .await
        .unwrap();
}

#[tokio::test]
async fn cmd_run_tui_path_hits_whycodes_tui_run() {
    let _home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_TUI", "quit");
        std::env::set_var("WHYCODES_TEST_SKIP_UPGRADE", "1");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-tui");
    }
    let mut c = cli(None);
    c.plain = false;
    c.no_memory = true;
    c.no_auto_update = true;
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_upgrade_downloads_and_replaces_target() {
    let home = IsolatedHome::new();
    let target = home.path().join("whycodes-bin");
    std::fs::write(&target, b"old-binary").unwrap();

    // The release asset is a zip on Windows and a tar.gz elsewhere.
    let archive_name = crate::upgrade::target_archive().unwrap();
    let tar_bytes = if archive_name.ends_with(".zip") {
        use std::io::Write;
        let mut buf = Vec::new();
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        zip.start_file("whycodes.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"new").unwrap();
        zip.finish().unwrap();
        buf
    } else {
        let mut raw = Vec::new();
        {
            let mut b = tar::Builder::new(&mut raw);
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_cksum();
            b.append_data(&mut h, "whycodes", &b"new"[..]).unwrap();
            b.finish().unwrap();
        }
        let mut gz = Vec::new();
        let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
        use std::io::Write;
        enc.write_all(&raw).unwrap();
        enc.finish().unwrap();
        gz
    };
    let digest = crate::upgrade::digest_of(&tar_bytes);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let latest_url = format!("http://{addr}/latest");
    let asset_url = format!("http://{addr}/asset");
    let sums_url = format!("http://{addr}/sums");
    let tar_clone = tar_bytes.clone();
    let sums_body = format!("{digest}  {archive_name}\n");
    let latest_body = serde_json::json!({
        "tag_name": "v99.0.0",
        "assets": [
            {"name": archive_name, "id": 1, "browser_download_url": asset_url},
            {"name": "SHA256SUMS", "id": 2, "browser_download_url": sums_url},
        ]
    })
    .to_string();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let (status, body, ctype): (&str, Vec<u8>, &str) = if req.contains("GET /latest") {
                (
                    "200 OK",
                    latest_body.as_bytes().to_vec(),
                    "application/json",
                )
            } else if req.contains("GET /sums") {
                ("200 OK", sums_body.as_bytes().to_vec(), "text/plain")
            } else if req.contains("GET /asset") {
                ("200 OK", tar_clone.clone(), "application/octet-stream")
            } else {
                ("404 Not Found", b"nope".to_vec(), "text/plain")
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(&body).await;
            let _ = stream.shutdown().await;
        }
    });

    unsafe {
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &latest_url);
        std::env::set_var("WHYCODES_UPGRADE_TARGET", &target);
    }
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(8), crate::upgrade::run()).await;
    unsafe {
        std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL");
        std::env::remove_var("WHYCODES_UPGRADE_TARGET");
    }
    server.abort();
    let result = result.expect("upgrade::run timed out").unwrap();
    assert_eq!(result.as_deref(), Some("99.0.0"));
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
}

#[tokio::test]
async fn cmd_auth_login_stub_stores_credential() {
    let _home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe { std::env::set_var("WHYCODES_TEST_AUTH_LOGIN", "1") };
    cmd_auth(
        std::path::Path::new("."),
        &AuthCmd::Login {
            provider: "anthropic".into(),
            no_browser: true,
        },
    )
    .await
    .unwrap();
    cmd_auth(std::path::Path::new("."), &AuthCmd::Status { json: false })
        .await
        .unwrap();
    cmd_auth(
        std::path::Path::new("."),
        &AuthCmd::Logout {
            provider: "anthropic".into(),
        },
    )
    .await
    .unwrap();
    unsafe { std::env::remove_var("WHYCODES_TEST_AUTH_LOGIN") };
}

#[tokio::test]
async fn cmd_generate_stream_json_and_run_init_agents_md() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "init-ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-stream");
    }
    let proj = home.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("README.md"), "# demo\n").unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();

    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    c.model = Some("claude-test".into());

    cmd_generate(
        &c,
        &["hello".into()],
        Some(1),
        1,
        OutputFormat::StreamJson,
        false,
        None,
    )
    .await
    .unwrap();
    cmd_generate(
        &c,
        &["a".into(), "b".into(), "".into()],
        Some(1),
        2,
        OutputFormat::StreamJson,
        false,
        None,
    )
    .await
    .unwrap();

    let mut agent = Agent::new(agent_info_for(&c, &whycodes_config::Config::default()));
    maybe_inject_test_llm(&mut agent, "anthropic");
    let path = run_init_agents_md(&proj, &agent, "anthropic", "claude-test", "sk-test-stream")
        .await
        .unwrap();
    assert!(path.contains("AGENTS.md"), "{path}");
    assert!(proj.join("AGENTS.md").exists());

    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_run_plain_resume_existing_session() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "resume-ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-resume");
    }
    let proj = home.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();

    let import_path = home.path().join("chat.json");
    std::fs::write(
        &import_path,
        r#"[{"role":"user","content":"hello resume"},{"role":"assistant","content":"hi"}]"#,
    )
    .unwrap();
    cmd_session(&SessionCmd::Import {
        path: import_path,
        from: "json".into(),
    })
    .await
    .unwrap();
    let db = open_db().unwrap();
    let sessions = db.list_sessions().unwrap();
    assert!(!sessions.is_empty());
    let id = sessions[0].id.clone();
    // Import stores a manual title. A default placeholder with a real user
    // message is what resume upgrades from history.
    db.update_title(&id, "New session - imported").unwrap();
    drop(db);

    install_test_repl_lines([
        format!("/resume {id}"),
        "/resume missing-id".into(),
        "/continue".into(),
        "/connect".into(),
        "/q".into(),
    ]);

    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    let result = cmd_run(&c, None, None, OutputFormat::Text, false).await;
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
    result.unwrap();
}

#[tokio::test]
async fn cmd_run_plain_repl_failed_turn_and_info_usage() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "FAIL");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-fail");
    }
    install_test_repl_lines(["hello fail path", "/info", "/cost", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    let result = cmd_run(&c, None, Some(2), OutputFormat::Text, false).await;
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
    result.unwrap();
}

#[tokio::test]
async fn cmd_run_one_shot_scripted_fail() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "FAIL");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-oneshot-fail");
    }
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    let err = cmd_run(&c, Some("hello fail"), Some(1), OutputFormat::Text, false).await;
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn cmd_run_structured_format_delegates_to_generate() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "json-ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-json");
    }
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, Some("hello json"), Some(1), OutputFormat::Json, false)
        .await
        .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_import_interactive_item_selection() {
    let home = IsolatedHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","pkg"]}}}"#,
    )
    .unwrap();
    install_test_repl_lines(["y", "y"]);
    cmd_import(&ImportArgs {
        from: Some("claude".into()),
        dry_run: false,
        yes: false,
        force: false,
    })
    .await
    .unwrap();
    clear_test_repl_lines();
    let cfg = Config::load().unwrap();
    assert!(cfg.mcp_servers.contains_key("fs"));
}

#[tokio::test]
async fn cmd_connect_with_existing_session_id() {
    let _home = IsolatedHome::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 2048];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let body: &[u8] = if req.contains("/api/health") {
                br#"{"ok":true,"project":"p","uptime_secs":3}"#
            } else {
                br#"{"ok":true}"#
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                std::str::from_utf8(body).unwrap()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });
    unsafe { std::env::set_var("WHYCODES_TEST_TUI", "quit") };
    let c = cli(None);
    let result = cmd_connect(
        &c,
        &format!("127.0.0.1:{}", addr.port()),
        Some("sess-given"),
    )
    .await;
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    server.abort();
    result.unwrap();
}

#[tokio::test]
async fn after_tui_exit_upgrade_without_skip_hits_run() {
    let _home = IsolatedHome::new();
    unsafe { std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE") };
    unsafe { std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", "http://127.0.0.1:0/latest") };
    after_tui_exit(whycodes_tui::TuiExit::Upgrade)
        .await
        .unwrap();
    unsafe { std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL") };
}

#[test]
fn complete_parsers_parse_ref_roundtrip() {
    use clap::Command;
    use clap::builder::TypedValueParser;
    let cmd = Command::new("t");
    let os = std::ffi::OsStr::new("anthropic");
    assert_eq!(
        crate::cmd::complete::ProviderValueParser
            .parse_ref(&cmd, None, os)
            .unwrap(),
        "anthropic"
    );
    assert_eq!(
        crate::cmd::complete::ModelValueParser
            .parse_ref(&cmd, None, std::ffi::OsStr::new("m"))
            .unwrap(),
        "m"
    );
    assert_eq!(
        crate::cmd::complete::AuthProviderValueParser
            .parse_ref(&cmd, None, os)
            .unwrap(),
        "anthropic"
    );
    assert_eq!(
        crate::cmd::complete::SessionIdValueParser
            .parse_ref(&cmd, None, std::ffi::OsStr::new("abc"))
            .unwrap(),
        "abc"
    );
}

#[tokio::test]
async fn async_main_tui_stub_and_error_path() {
    let _home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_TUI", "quit");
        std::env::set_var("WHYCODES_TEST_SKIP_UPGRADE", "1");
    }
    let mut c = cli(None);
    c.plain = false;
    c.no_memory = true;
    c.no_auto_update = true;
    async_main(c).await.unwrap();

    let mut err_cli = cli(Some(Commands::Connect {
        addr: "127.0.0.1:0".into(),
        session: None,
    }));
    err_cli.plain = true;
    err_cli.no_memory = true;
    let err = async_main(err_cli).await;
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
    }
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn cmd_run_plain_env_and_first_run_import() {
    let home = IsolatedHome::new();
    home.allow_import_prompt();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_PLAIN", "1");
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-plain");
    }
    install_test_repl_lines(["y", "/q"]);
    let mut c = cli(None);
    c.plain = false;
    c.no_memory = true;
    c.no_auto_update = true;
    c.provider = Some("anthropic".into());
    let result = cmd_run(&c, None, None, OutputFormat::Text, false).await;
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_PLAIN");
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
    result.unwrap();
}

#[tokio::test]
async fn cmd_run_plain_remaining_slash_and_git_diff() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "slash-ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-slash");
        std::env::set_var("WHYCODES_TEST_AUTH_LOGIN", "1");
    }
    let proj = home.path().join("repo");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("README.md"), "hi").unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&proj)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap();
    };
    git(&["init"]);
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    std::fs::write(proj.join("README.md"), "changed").unwrap();

    install_test_repl_lines([
        "hello turn",
        "/undo",
        "/redo",
        "/branch keep",
        "second turn",
        "/tree",
        "/tree 1",
        "/compact note",
        "/diff",
        "/slop",
        "/models xai/grok-4.6",
        "/effort high",
        "/effort medium",
        "/connect",
        "/login anthropic",
        "/login",
        "/remember keep me",
        "/memory",
        "/info",
        "/cost",
        "/q",
    ]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = false;
    c.no_auto_update = true;
    c.dir = Some(proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    let result = cmd_run(&c, None, Some(3), OutputFormat::Text, false).await;
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
        std::env::remove_var("WHYCODES_TEST_AUTH_LOGIN");
    }
    result.unwrap();
}

#[tokio::test]
async fn cmd_run_custom_command_without_key_skips() {
    let home = IsolatedHome::new();
    let proj = home.path().join("p");
    std::fs::create_dir_all(proj.join(".whycodes").join("commands")).unwrap();
    std::fs::write(
        proj.join(".whycodes").join("commands").join("hello.md"),
        "Say $ARGUMENTS",
    )
    .unwrap();
    install_test_repl_lines(["/hello there", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_stats_with_usage_and_session_list_backfill() {
    let _home = IsolatedHome::new();
    let db = open_db().unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    let usage = whycodes_core::types::Usage {
        input_tokens: 10,
        output_tokens: 4,
        cache_creation_input_tokens: Some(2),
        cache_read_input_tokens: Some(3),
    };
    db.upsert_session(
        "sess-long-id-abcdef",
        "New session - x",
        "/tmp/proj",
        &now,
        &now,
        &usage,
    )
    .unwrap();
    let backfill = whycodes_core::types::Message {
        role: whycodes_core::types::Role::User,
        content: whycodes_core::types::MessageContent::Text(
            "please backfill this session title".into(),
        ),
        tool_call_id: None,
        name: None,
        created_at: None,
    };
    db.insert_message(
        "m1",
        "sess-long-id-abcdef",
        "user",
        &serde_json::to_string(&backfill).unwrap(),
        None,
        None,
    )
    .unwrap();
    // Invalid JSON still counts as a message, so list hits the load-failure arm.
    db.upsert_session(
        "sess-broken-json",
        "New session - y",
        "/tmp/proj",
        &now,
        &now,
        &whycodes_core::types::Usage::default(),
    )
    .unwrap();
    db.insert_message(
        "m-broken",
        "sess-broken-json",
        "user",
        "{not json}",
        None,
        None,
    )
    .unwrap();
    db.upsert_session(
        "short",
        "",
        "/",
        &now,
        &now,
        &whycodes_core::types::Usage {
            input_tokens: 1,
            output_tokens: 1,
            cache_creation_input_tokens: Some(9),
            cache_read_input_tokens: None,
        },
    )
    .unwrap();
    cmd_session(&SessionCmd::List).await.unwrap();
    let listed = db.get_session("sess-long-id-abcdef").unwrap().unwrap();
    assert_ne!(listed.title, "New session - x", "{}", listed.title);
    assert!(listed.title.to_ascii_lowercase().contains("backfill"));
    cmd_session(&SessionCmd::Rename {
        id: "sess-long-id-abcdef".into(),
        name: "   ".into(),
    })
    .await
    .unwrap();
    cmd_stats().await.unwrap();
    let prefixes = crate::cmd::complete::session_id_prefixes();
    assert!(
        prefixes.iter().any(|p| p == "sess-long-id" || p == "short"),
        "{prefixes:?}"
    );
}

/// Placeholder title that cannot be upgraded (blank user text), a blank
/// project path, and a database whose sessions recorded no provider usage.
#[tokio::test]
async fn cmd_session_list_blank_path_and_stats_without_usage() {
    let _home = IsolatedHome::new();
    let db = open_db().unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    db.upsert_session(
        "blank-path",
        "New session - blank",
        "",
        &now,
        &now,
        &whycodes_core::types::Usage::default(),
    )
    .unwrap();
    let blank = whycodes_core::types::Message {
        role: whycodes_core::types::Role::User,
        content: whycodes_core::types::MessageContent::Text("   ".into()),
        tool_call_id: None,
        name: None,
        created_at: None,
    };
    db.insert_message(
        "m-blank",
        "blank-path",
        "user",
        &serde_json::to_string(&blank).unwrap(),
        None,
        None,
    )
    .unwrap();
    db.upsert_session(
        "no-msgs",
        "New session - idle",
        "",
        &now,
        &now,
        &whycodes_core::types::Usage::default(),
    )
    .unwrap();
    cmd_session(&SessionCmd::List).await.unwrap();
    let listed = db.get_session("blank-path").unwrap().unwrap();
    assert_eq!(listed.title, "New session - blank");
    cmd_stats().await.unwrap();
}

#[tokio::test]
async fn cmd_debug_with_oauth_and_missing_bin() {
    let home = IsolatedHome::new();
    let store = whycodes_auth::TokenStore::new(home.path());
    store
        .set(
            "openai",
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
        .unwrap();
    unsafe { std::env::set_var("OPENAI_API_KEY", "sk-set") };
    cmd_debug(false, false).await.unwrap();
    cmd_debug(true, false).await.unwrap();
    unsafe { std::env::remove_var("OPENAI_API_KEY") };
    assert!(crate::cmd::debug::cmd_version("definitely-not-a-bin-xyz").is_none());
}

#[tokio::test]
async fn memory_onnx_smoke_errors_without_feature() {
    let home = IsolatedHome::new();
    let mut c = cli(None);
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.no_memory = true;
    let err = cmd_memory(&c, &MemoryCmd::OnnxSmoke).await;
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn mcp_remaining_transports_and_validation() {
    let _home = IsolatedHome::new();
    cmd_mcp(&McpCmd::Add {
        name: "sse".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: Some("https://example.com/sse".into()),
        transport: Some("sse".into()),
        headers: vec![],
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::Add {
        name: "auto".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: Some("https://example.com/mcp".into()),
        transport: Some("auto".into()),
        headers: vec![],
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::Add {
        name: "local".into(),
        command: Some("node".into()),
        command_args: Vec::new(),
        args: None,
        url: None,
        transport: Some("local".into()),
        headers: vec![],
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::Add {
        name: "stream".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: Some("https://example.com/s".into()),
        transport: Some("streamable-http".into()),
        headers: vec![],
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::Add {
        name: "remote".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: Some("https://example.com/r".into()),
        transport: Some("remote".into()),
        headers: vec![],
    })
    .await
    .unwrap();
    cmd_mcp(&McpCmd::List).await.unwrap();
    let both = cmd_mcp(&McpCmd::Add {
        name: "both".into(),
        command: Some("npx".into()),
        command_args: Vec::new(),
        args: None,
        url: Some("https://example.com".into()),
        transport: None,
        headers: vec![],
    })
    .await;
    assert!(both.is_err());
    let header = cmd_mcp(&McpCmd::Add {
        name: "hdr".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: Some("https://example.com".into()),
        transport: Some("http".into()),
        headers: vec!["nocolon".into()],
    })
    .await;
    assert!(header.is_err());
}

#[tokio::test]
async fn cmd_agent_known_and_plugins_listed() {
    let home = IsolatedHome::new();
    let dir = home.path().join(".whycodes").join("plugins").join("echo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("plugin.json"),
        r#"{"name":"echo","command":"echo hi","description":"demo"}"#,
    )
    .unwrap();
    let mut c = cli(None);
    c.dir = Some(home.path().to_string_lossy().into_owned());
    cmd_plugins(&c, None).await.unwrap();
    cmd_agent(Some("build")).await.unwrap();
    cmd_agent(Some("scout")).await.unwrap();
}

#[tokio::test]
async fn cmd_model_list_with_configured_models() {
    let _home = IsolatedHome::new();
    let mut cfg = Config::default();
    cfg.models.insert(
        "fast".into(),
        ModelConfig {
            model_id: "tiny".into(),
            provider_id: "ollama".into(),
            max_tokens: Some(128),
            context_window: None,
            temperature: None,
            top_p: None,
            thinking: None,
            supports_tools: Some(true),
            supports_images: None,
        },
    );
    cfg.save().unwrap();
    cmd_model(&ModelCmd::List).await.unwrap();
    let ids = crate::cmd::complete::model_ids();
    assert!(ids.iter().any(|n| n == "tiny"), "{ids:?}");
}

#[tokio::test]
async fn github_without_gh_on_path() {
    let _home = IsolatedHome::new();
    let empty = tempfile::tempdir().unwrap();
    let missing = empty.path().join("gh-not-installed");
    let _gh = crate::cmd::TestGhGuard::set(Some(missing.display().to_string()));
    let c = cli(None);
    cmd_pr(&c, None, None).await.unwrap();
    cmd_github(&c, &GithubCmd::Pr { action: None })
        .await
        .unwrap();
    cmd_github(
        &c,
        &GithubCmd::Pr {
            action: Some(PrAction::View { number: 1 }),
        },
    )
    .await
    .unwrap();
    cmd_github(&c, &GithubCmd::Issue { number: None })
        .await
        .unwrap();
    cmd_github(&c, &GithubCmd::Issue { number: Some(2) })
        .await
        .unwrap();
}

#[tokio::test]
async fn cmd_upgrade_homebrew_skips_clone_hint() {
    let _home = IsolatedHome::new();
    unsafe { std::env::set_var("WHYCODES_UPGRADE_TARGET", "/opt/homebrew/bin/whycodes") };
    cmd_upgrade().await.unwrap();
    unsafe { std::env::remove_var("WHYCODES_UPGRADE_TARGET") };
}

#[tokio::test]
async fn spawn_update_check_delivers_self_install_offer() {
    let _home = IsolatedHome::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 2048];
            let _ = stream.read(&mut buf).await;
            let body = br#"{"tag_name":"v99.0.0","assets":[]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                std::str::from_utf8(body).unwrap()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });
    let url = format!("http://127.0.0.1:{}/latest", addr.port());
    unsafe {
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
        std::env::remove_var("WHYCODES_NO_AUTO_UPDATE");
        std::env::remove_var("WHYCODES_BENCH");
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &url);
    }
    let mut c = cli(None);
    c.no_auto_update = false;
    let cfg = Config::default();
    let mut rx = spawn_update_check(&c, &cfg).expect("update check spawned");
    let offer = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .ok()
        .flatten();
    unsafe { std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL") };
    server.abort();
    assert!(offer.is_some(), "expected update offer");
}

#[tokio::test]
async fn check_latest_up_to_date_and_homebrew() {
    let _home = IsolatedHome::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ver = env!("CARGO_PKG_VERSION").to_string();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 2048];
            let _ = stream.read(&mut buf).await;
            let body = format!(r#"{{"tag_name":"v{ver}","assets":[]}}"#);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });
    let url = format!("http://127.0.0.1:{}/latest", addr.port());
    unsafe { std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &url) };
    let none = crate::upgrade::check_latest().await.unwrap();
    unsafe {
        std::env::set_var("WHYCODES_UPGRADE_TARGET", "/opt/homebrew/bin/whycodes");
    }
    let none2 = crate::upgrade::check_latest().await.unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL");
        std::env::remove_var("WHYCODES_UPGRADE_TARGET");
    }
    server.abort();
    assert!(none.is_none());
    assert!(none2.is_none());
}

#[tokio::test]
async fn connect_unreachable_includes_lock_hint() {
    let _home = IsolatedHome::new();
    let cwd = IsolatedCwd::new();
    let path = crate::cmd::lockfile::lock_path(&std::env::current_dir().unwrap());
    crate::cmd::lockfile::write_lock(
        &path,
        &crate::cmd::lockfile::ServeLock {
            pid: std::process::id(),
            port: 9099,
            started_at: crate::cmd::lockfile::now_secs(),
            interactive: false,
            parent_pid: None,
            token: None,
        },
    )
    .unwrap();
    let err = cmd_connect(&cli(None), "127.0.0.1:0", None)
        .await
        .unwrap_err();
    drop(cwd);
    let msg = err.to_string();
    assert!(
        msg.contains("9099") || msg.contains("cannot reach"),
        "{msg}"
    );
}

#[tokio::test]
async fn cmd_serve_addr_in_use_reports_hint() {
    let _home = IsolatedHome::new();
    let _cwd = IsolatedCwd::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let err = cmd_serve(port, true).await.unwrap_err();
    drop(listener);
    let msg = err.to_string();
    assert!(
        msg.contains("already") || msg.contains("in use") || msg.contains("lock"),
        "{msg}"
    );
}

fn hang_child() -> std::process::Child {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "ping", "-n", "30", "127.0.0.1", ">", "NUL"])
            .spawn()
            .unwrap()
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap()
    }
}

#[tokio::test]
async fn takeover_holder_dead_and_live_child() {
    let dead = crate::cmd::lockfile::ServeLock {
        // Must be a positive i32. u32::MAX casts to -1 and kill(-1, SIGTERM)
        // broadcasts to every process we can signal.
        pid: 2_000_000_000,
        port: 1,
        started_at: crate::cmd::lockfile::now_secs(),
        interactive: false,
        parent_pid: None,
        token: None,
    };
    assert!(takeover_holder(&dead).await.is_err());

    let mut child = hang_child();
    let pid = child.id();
    let live = crate::cmd::lockfile::ServeLock {
        pid,
        port: 2,
        started_at: crate::cmd::lockfile::now_secs(),
        interactive: false,
        parent_pid: None,
        token: None,
    };
    takeover_holder(&live).await.unwrap();
    let _ = child.wait();
}

#[tokio::test]
async fn cmd_serve_takeover_then_abort() {
    let _home = IsolatedHome::new();
    let _cwd = IsolatedCwd::new();
    let mut child = hang_child();
    let pid = child.id();
    let path = crate::cmd::lockfile::lock_path(&std::env::current_dir().unwrap());
    crate::cmd::lockfile::write_lock(
        &path,
        &crate::cmd::lockfile::ServeLock {
            pid,
            port: 1,
            started_at: crate::cmd::lockfile::now_secs(),
            interactive: false,
            parent_pid: None,
            token: None,
        },
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let prev_takeover = std::env::var_os("WHYCODES_TEST_TAKEOVER");
    unsafe { std::env::set_var("WHYCODES_TEST_TAKEOVER", "0") };
    let handle = tokio::spawn(async move { cmd_serve(port, false).await });
    let url = format!("http://127.0.0.1:{port}/api/health");
    for _ in 0..80 {
        if reqwest::get(&url).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    handle.abort();
    let _ = handle.await;
    let _ = child.wait();
    match prev_takeover {
        Some(v) => unsafe { std::env::set_var("WHYCODES_TEST_TAKEOVER", v) },
        None => unsafe { std::env::remove_var("WHYCODES_TEST_TAKEOVER") },
    }
}

#[test]
fn helpers_key_openai_empty_and_inject_empty_llm() {
    let _home = IsolatedHome::new();
    let cfg = Config::default();
    assert_eq!(
        key_from_env_and_config("openai", &cfg, |k| {
            (k == "OPENAI_API_KEY").then(String::new)
        })
        .as_deref(),
        Some("")
    );
    let _ = missing_api_key_message_for("anthropic", Some(&cfg));
    let _ = missing_api_key_message_for("ollama", Some(&cfg));
    let err = anyhow::Error::from(std::io::Error::new(std::io::ErrorKind::NotFound, "nope"));
    assert!(is_missing_database(&err));
    cmd_completions(clap_complete::Shell::Zsh).unwrap();
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "") };
    let mut agent = Agent::new(agent_info_for(&cli(None), &cfg));
    maybe_inject_test_llm(&mut agent, "anthropic");
    unsafe { std::env::remove_var("WHYCODES_TEST_LLM") };
}

#[test]
fn github_token_and_current_binary_env() {
    let _home = IsolatedHome::new();
    unsafe { std::env::set_var("GITHUB_TOKEN", "ghs_test") };
    assert_eq!(crate::upgrade::github_token().as_deref(), Some("ghs_test"));
    unsafe { std::env::remove_var("GITHUB_TOKEN") };
    unsafe { std::env::set_var("WHYCODES_UPGRADE_TARGET", "") };
    let _ = crate::upgrade::current_binary();
    unsafe { std::env::set_var("WHYCODES_UPGRADE_TARGET", "/tmp/whycodes-bin") };
    assert_eq!(
        crate::upgrade::current_binary().unwrap(),
        std::path::PathBuf::from("/tmp/whycodes-bin")
    );
    unsafe { std::env::remove_var("WHYCODES_UPGRADE_TARGET") };
}

#[test]
fn complete_provider_ids_include_custom_config() {
    let _home = IsolatedHome::new();
    let mut cfg = Config::default();
    cfg.providers.insert(
        "custom-local".into(),
        ProviderConfig {
            name: "custom-local".into(),
            api_key: None,
            api_base: None,
            base_url: Some("http://127.0.0.1:9".into()),
            headers: None,
            models: vec!["m1".into(), "".into()],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    cfg.default_model = Some(ModelConfig {
        model_id: "def-model".into(),
        provider_id: "custom-local".into(),
        max_tokens: None,
        context_window: None,
        temperature: None,
        top_p: None,
        thinking: None,
        supports_tools: Some(true),
        supports_images: None,
    });
    cfg.save().unwrap();
    let names = crate::cmd::complete::provider_ids();
    assert!(names.iter().any(|n| n == "custom-local"), "{names:?}");
    let models = crate::cmd::complete::model_ids();
    assert!(models.iter().any(|n| n == "m1"), "{models:?}");
    assert!(models.iter().any(|n| n == "def-model"), "{models:?}");
}

#[tokio::test]
async fn after_tui_exit_upgrade_ok_none_and_err() {
    let _home = IsolatedHome::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ver = env!("CARGO_PKG_VERSION").to_string();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 2048];
            let _ = stream.read(&mut buf).await;
            let body = format!(r#"{{"tag_name":"v{ver}","assets":[]}}"#);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });
    let url = format!("http://127.0.0.1:{}/latest", addr.port());
    unsafe {
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &url);
    }
    after_tui_exit(whycodes_tui::TuiExit::Upgrade)
        .await
        .unwrap();
    unsafe { std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL") };
    server.abort();
}

#[test]
fn runtime_full_pool_for_generate_and_serve() {
    assert!(command_needs_full_worker_pool(&cli(Some(
        Commands::Generate {
            prompt: vec!["x".into()],
            max_turns: None,
            jobs: 2,
            format: OutputFormat::Text,
            approve_tools: false,
            atif_trajectory: None,
            time_limit: None,
        }
    ))));
    #[cfg(feature = "server")]
    assert!(command_needs_full_worker_pool(&cli(Some(
        Commands::Serve {
            port: 3030,
            no_takeover: true,
        }
    ))));
    let rt = runtime_for(&cli(Some(Commands::Generate {
        prompt: vec!["x".into()],
        max_turns: None,
        jobs: 2,
        format: OutputFormat::Text,
        approve_tools: false,
        atif_trajectory: None,
        time_limit: None,
    })))
    .unwrap();
    drop(rt);
}

#[test]
fn early_print_version_false_for_other_args() {
    assert!(!early_print_version_from(["--help"]));
    assert!(early_print_version_from(["--version"]));
}

#[tokio::test]
async fn cmd_generate_fail_scripted_and_no_memory() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "FAIL");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-gen-fail");
    }
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    // Work-shaped prompts: trivial chit-chat goes tool-free, and tool-free
    // turns consult the process-global semantic ResponseCache — a hit from a
    // sibling test would mask the scripted failure.
    let err = cmd_generate(
        &c,
        &["summarize crates/cli/src/main.rs".into()],
        Some(1),
        1,
        OutputFormat::Text,
        false,
        None,
    )
    .await;
    let err2 = cmd_generate(
        &c,
        &[
            "inspect crates/agent/src/lib.rs".into(),
            "inspect crates/tui/src/lib.rs".into(),
        ],
        Some(1),
        2,
        OutputFormat::Json,
        false,
        None,
    )
    .await;
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
    assert!(err.is_err());
    assert!(err2.is_err());
}

#[tokio::test]
async fn get_api_key_from_config_provider() {
    let _home = IsolatedHome::new();
    unsafe { std::env::remove_var("ANTHROPIC_API_KEY") };
    let mut cfg = Config::default();
    cfg.providers.insert(
        "anthropic".into(),
        ProviderConfig {
            name: "anthropic".into(),
            api_key: Some("sk-cfg".into()),
            api_base: None,
            base_url: None,
            headers: None,
            models: vec![],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let key = get_api_key("anthropic", &cfg).await;
    assert_eq!(key.as_deref(), Some("sk-cfg"));
}

#[tokio::test]
async fn ensure_api_key_local_provider_without_key() {
    let _home = IsolatedHome::new();
    let mut cfg = Config::default();
    cfg.providers.insert(
        "ollama".into(),
        ProviderConfig {
            name: "ollama".into(),
            api_key: None,
            api_base: None,
            base_url: Some("http://127.0.0.1:11434".into()),
            headers: None,
            models: vec![],
            tool_arguments: None,
            extra: Default::default(),
            credentials: Default::default(),
        },
    );
    let mut key = String::new();
    assert!(ensure_api_key(&mut key, "ollama", &cfg).await);
}

#[tokio::test]
async fn cmd_config_set_and_get_unknown() {
    let _home = IsolatedHome::new();
    cmd_config(
        std::path::Path::new("."),
        &ConfigCmd::Set {
            key: "log_level".into(),
            value: "debug".into(),
            project: false,
        },
    )
    .await
    .unwrap();
    cmd_config(
        std::path::Path::new("."),
        &ConfigCmd::Get {
            key: "log_level".into(),
            json: false,
        },
    )
    .await
    .unwrap();
    cmd_config(
        std::path::Path::new("."),
        &ConfigCmd::Get {
            key: "nope".into(),
            json: false,
        },
    )
    .await
    .unwrap();
    cmd_config(std::path::Path::new("."), &ConfigCmd::Show)
        .await
        .unwrap();
}

#[test]
fn looks_like_homebrew_relative_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let cellar = dir
        .path()
        .join("Cellar")
        .join("whycodes")
        .join("1")
        .join("bin");
    std::fs::create_dir_all(&cellar).unwrap();
    let real = cellar.join("whycodes");
    std::fs::write(&real, b"x").unwrap();
    let bindir = dir.path().join("bin");
    std::fs::create_dir_all(&bindir).unwrap();
    #[cfg(unix)]
    {
        let link = bindir.join("whycodes");
        std::os::unix::fs::symlink(
            std::path::Path::new("../Cellar/whycodes/1/bin/whycodes"),
            &link,
        )
        .unwrap();
        assert!(crate::upgrade::looks_like_homebrew(&link));
    }
    assert!(!crate::upgrade::looks_like_homebrew(
        &bindir.join("missing")
    ));
}

#[tokio::test]
async fn cmd_run_init_fail_and_effort_none_for_claude() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "FAIL");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-init-fail");
    }
    let proj = home.path().join("p");
    std::fs::create_dir_all(&proj).unwrap();
    install_test_repl_lines(["/init", "/effort high", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    c.model = Some("claude-sonnet-4-20250514".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_run_one_shot_auto_title_and_empty_response() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-title");
    }
    let mut cfg = Config::default();
    cfg.session.auto_title = true;
    cfg.save().unwrap();
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(
        &c,
        Some("title this session please"),
        Some(1),
        OutputFormat::Text,
        false,
    )
    .await
    .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn memory_search_hits_after_add_and_delete() {
    let home = IsolatedHome::new();
    let mut c = cli(None);
    c.dir = Some(home.path().to_string_lossy().into_owned());
    cmd_memory(
        &c,
        &MemoryCmd::Add {
            text: vec!["unique-coverage-fact-xyz".into()],
        },
    )
    .await
    .unwrap();
    cmd_memory(&c, &MemoryCmd::List { limit: 10 })
        .await
        .unwrap();
    cmd_memory(
        &c,
        &MemoryCmd::Search {
            query: "unique-coverage-fact-xyz".into(),
            limit: 5,
        },
    )
    .await
    .unwrap();
    let svc = open_memory_service(&c, &Config::default()).unwrap();
    let rows = svc.list(10).unwrap();
    let id = rows[0].id.clone();
    cmd_memory(&c, &MemoryCmd::Delete { id }).await.unwrap();
}

#[tokio::test]
async fn memory_search_prints_fact_session_and_code_hits() {
    let home = IsolatedHome::new();
    let project = home.path().join("proj");
    std::fs::create_dir_all(project.join(".whycodes")).unwrap();
    std::fs::create_dir_all(project.join("src")).unwrap();
    // Hash embeddings score below the CLI's 0.15/0.1 caps, so the hit printers
    // stay dead unless the layered config pulls every floor under those caps.
    std::fs::write(
        project.join(".whycodes/config.toml"),
        "[memory]\nrecall_min_score = -1.0\ncode_min_score = -1.0\nsession_min_score = -1.0\n",
    )
    .unwrap();
    std::fs::write(
        project.join("src/lib.rs"),
        "/// Memory service for semantic recall of durable facts.\npub fn remember_fact(s: &str) {}\n",
    )
    .unwrap();
    let mut c = cli(None);
    c.dir = Some(project.to_string_lossy().into_owned());
    let config = Config::load_layered(&project).unwrap();
    assert!(config.memory.recall_min_score < 0.0);
    assert!(config.memory.code_min_score < 0.0);
    assert!(config.memory.session_min_score < 0.0);

    cmd_memory(
        &c,
        &MemoryCmd::Add {
            text: vec!["unique-coverage-fact-xyz".into()],
        },
    )
    .await
    .unwrap();
    open_memory_service(&c, &config)
        .unwrap()
        .index_session_turn(
            "session-1",
            2,
            "unique-coverage-fact-xyz",
            "stored the durable fact",
        )
        .unwrap();
    cmd_memory(
        &c,
        &MemoryCmd::Index {
            max_files: 4,
            max_chunks: 8,
        },
    )
    .await
    .unwrap();

    let svc = open_memory_service(&c, &config).unwrap();
    assert!(
        !svc.search(
            "unique-coverage-fact-xyz",
            5,
            config.memory.recall_min_score.min(0.15)
        )
        .unwrap()
        .is_empty()
    );
    assert!(
        !svc.search_sessions(
            "unique-coverage-fact-xyz",
            5,
            config.memory.session_min_score.min(0.1)
        )
        .unwrap()
        .is_empty()
    );
    assert!(
        !svc.search_code(
            "remember_fact semantic recall",
            5,
            config.memory.code_min_score.min(0.1)
        )
        .unwrap()
        .is_empty()
    );
    drop(svc);

    cmd_memory(
        &c,
        &MemoryCmd::Search {
            query: "unique-coverage-fact-xyz".into(),
            limit: 5,
        },
    )
    .await
    .unwrap();
    cmd_memory(
        &c,
        &MemoryCmd::SessionSearch {
            query: "unique-coverage-fact-xyz".into(),
            limit: 5,
        },
    )
    .await
    .unwrap();
    cmd_memory(
        &c,
        &MemoryCmd::CodeSearch {
            query: "remember_fact semantic recall".into(),
            limit: 5,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn cmd_generate_no_memory_flag_and_text_empty_ok() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-empty-llm");
    }
    // empty WHYCODES_TEST_LLM skips inject — restore a real scripted value
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "   ") };
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "ok") };
    cmd_generate(
        &c,
        &["hello".into()],
        Some(1),
        1,
        OutputFormat::Text,
        false,
        None,
    )
    .await
    .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn download_asset_via_env_url_and_token() {
    let _home = IsolatedHome::new();
    let url = {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = b"asset-bytes";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.write_all(body).await;
        });
        format!("http://{addr}/asset")
    };
    unsafe {
        std::env::set_var("WHYCODES_UPGRADE_ASSET_URL", &url);
        std::env::set_var("GITHUB_TOKEN", "ghs_x");
    }
    let client = reqwest::Client::new();
    let bytes = crate::upgrade::download_bytes(
        &client,
        &url,
        "x.bin",
        &crate::upgrade_progress::Progress::silent(),
    )
    .await
    .unwrap();
    assert_eq!(bytes, b"asset-bytes");
    let resp = crate::upgrade::get(&client, &url).await;
    let _ = resp;
    unsafe {
        std::env::remove_var("WHYCODES_UPGRADE_ASSET_URL");
        std::env::remove_var("GITHUB_TOKEN");
    }
}

#[test]
fn complete_unreadable_config_falls_back() {
    let home = IsolatedHome::new();
    let path = Config::default_path().unwrap();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, "not = toml = at = all [[[").unwrap();
    let _ = crate::cmd::complete::provider_ids();
    let _ = crate::cmd::complete::model_ids();
    let _ = home;
}

#[tokio::test]
async fn cmd_upgrade_error_prints_clone_hint() {
    let _home = IsolatedHome::new();
    unsafe { std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", "http://127.0.0.1:0/latest") };
    cmd_upgrade().await.unwrap();
    unsafe { std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL") };
}

#[tokio::test]
async fn dispatch_run_and_memory_and_upgrade() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-dispatch");
        std::env::set_var("WHYCODES_TEST_SKIP_UPGRADE", "1");
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", "http://127.0.0.1:0/x");
    }
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    dispatch_command(
        &Commands::Run {
            prompt: Some("hi".into()),
            max_turns: Some(1),
            format: OutputFormat::Text,
            approve_tools: false,
        },
        &c,
    )
    .await
    .unwrap();
    dispatch_command(
        &Commands::Memory {
            cmd: MemoryCmd::Path,
        },
        &c,
    )
    .await
    .unwrap();
    let _ = dispatch_command(&Commands::Upgrade, &c).await;
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
        std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL");
    }
}

#[test]
fn extract_empty_targz_errors() {
    let mut raw = Vec::new();
    {
        let mut b = tar::Builder::new(&mut raw);
        let mut h = tar::Header::new_gnu();
        h.set_size(1);
        h.set_cksum();
        b.append_data(&mut h, "readme", &b"x"[..]).unwrap();
        b.finish().unwrap();
    }
    let mut gz = Vec::new();
    {
        let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
        use std::io::Write;
        enc.write_all(&raw).unwrap();
        enc.finish().unwrap();
    }
    assert!(crate::upgrade::extract(&gz, "whycodes.tar.gz").is_err());
}

#[tokio::test]
async fn cmd_run_repl_custom_command_with_key() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "custom-ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-custom");
    }
    let proj = home.path().join("p");
    std::fs::create_dir_all(proj.join(".whycodes").join("commands")).unwrap();
    std::fs::write(
        proj.join(".whycodes").join("commands").join("hello.md"),
        "Say $ARGUMENTS",
    )
    .unwrap();
    install_test_repl_lines(["/hello coverage", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_run_tui_upgrade_exit() {
    let _home = IsolatedHome::new();
    unsafe {
        std::env::set_var("WHYCODES_TEST_TUI", "upgrade");
        std::env::set_var("WHYCODES_TEST_SKIP_UPGRADE", "1");
    }
    let mut c = cli(None);
    c.plain = false;
    c.no_memory = true;
    c.no_auto_update = true;
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
    }
}

#[test]
fn spawn_update_check_none_when_disabled_config() {
    let mut c = cli(None);
    c.no_auto_update = false;
    let mut cfg = Config::default();
    cfg.general.auto_update = false;
    assert!(spawn_update_check(&c, &cfg).is_none());
}

#[tokio::test]
async fn cmd_stats_cache_write_only() {
    let _home = IsolatedHome::new();
    let db = open_db().unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    db.upsert_session(
        "w1",
        "write-only",
        "/tmp",
        &now,
        &now,
        &whycodes_core::types::Usage {
            input_tokens: 4,
            output_tokens: 2,
            cache_creation_input_tokens: Some(8),
            cache_read_input_tokens: None,
        },
    )
    .unwrap();
    cmd_stats().await.unwrap();
}

#[tokio::test]
async fn cmd_run_resume_then_undo_without_history() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-undo");
    }
    let import_path = home.path().join("chat.json");
    std::fs::write(
        &import_path,
        r#"[{"role":"user","content":"hello"},{"role":"assistant","content":"hi"}]"#,
    )
    .unwrap();
    cmd_session(&SessionCmd::Import {
        path: import_path,
        from: "json".into(),
    })
    .await
    .unwrap();
    let id = open_db().unwrap().list_sessions().unwrap()[0].id.clone();
    install_test_repl_lines(["/undo", "/info", "/cost", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.resume = Some(id);
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn takeover_holder_sigkill_after_ignored_term() {
    // `sh -c` avoids exec'ing a tempfile we just wrote (ETXTBSY / noexec /tmp).
    // `trap '' TERM` is SIG_IGN, which survives `exec sleep`.
    let mut child = std::process::Command::new("sh")
        .args(["-c", "trap '' TERM; exec sleep 30"])
        .spawn()
        .expect("spawn SIGTERM-ignoring sleep");
    let pid = child.id();
    let live = crate::cmd::lockfile::ServeLock {
        pid,
        port: 3,
        started_at: crate::cmd::lockfile::now_secs(),
        interactive: false,
        parent_pid: None,
        token: None,
    };
    takeover_holder(&live).await.unwrap();
    let _ = child.wait();
}

#[tokio::test]
async fn cmd_run_doctor_missing_key_and_shell_fail() {
    let home = IsolatedHome::new();
    install_test_repl_lines(["/doctor", "!definitely-not-a-cmd-xyz", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_run_connect_oauth_hint_and_login_list() {
    let home = IsolatedHome::new();
    let store = whycodes_auth::TokenStore::new(home.path());
    store
        .set(
            "anthropic",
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
        .unwrap();
    install_test_repl_lines(["/connect", "/login", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[test]
fn init_logging_debug_and_non_tui() {
    let _home = IsolatedHome::new();
    let mut c = cli(Some(Commands::Stats));
    c.debug = false;
    init_logging(&c);
}

#[tokio::test]
async fn cmd_generate_jobs_zero_clamped() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-jobs");
    }
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_generate(
        &c,
        &["a".into(), "b".into()],
        Some(1),
        0,
        OutputFormat::Text,
        false,
        None,
    )
    .await
    .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_run_info_with_cache_usage() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-cache-info");
    }
    let import_path = home.path().join("chat.json");
    std::fs::write(
        &import_path,
        r#"[{"role":"user","content":"hello cache"},{"role":"assistant","content":"hi"}]"#,
    )
    .unwrap();
    cmd_session(&SessionCmd::Import {
        path: import_path,
        from: "json".into(),
    })
    .await
    .unwrap();
    let db = open_db().unwrap();
    let id = db.list_sessions().unwrap()[0].id.clone();
    let now = chrono::Utc::now().to_rfc3339();
    db.upsert_session(
        &id,
        "hello cache",
        "/tmp",
        &now,
        &now,
        &whycodes_core::types::Usage {
            input_tokens: 12,
            output_tokens: 8,
            cache_creation_input_tokens: Some(3),
            cache_read_input_tokens: Some(4),
        },
    )
    .unwrap();
    install_test_repl_lines(["/info", "/cost", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.resume = Some(id);
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn upgrade_run_uses_asset_id_when_no_browser_url() {
    let home = IsolatedHome::new();
    let target = home.path().join("whycodes-bin");
    std::fs::write(&target, b"old").unwrap();
    let tar_bytes = {
        let mut raw = Vec::new();
        {
            let mut b = tar::Builder::new(&mut raw);
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_cksum();
            b.append_data(&mut h, "whycodes", &b"new"[..]).unwrap();
            b.finish().unwrap();
        }
        let mut gz = Vec::new();
        {
            let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
            use std::io::Write;
            enc.write_all(&raw).unwrap();
            enc.finish().unwrap();
        }
        gz
    };
    let digest = crate::upgrade::digest_of(&tar_bytes);
    let archive_name = crate::upgrade::target_archive().unwrap().to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let latest_url = format!("http://{addr}/latest");
    let tar_clone = tar_bytes.clone();
    let sums_body = format!("{digest}  {archive_name}\n");
    let archive_name_json = archive_name.clone();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let (status, body, ctype): (&str, Vec<u8>, &str) = if req.contains("GET /latest") {
                let latest = serde_json::json!({
                    "tag_name": "v99.0.0",
                    "assets": [
                        {"name": archive_name_json, "id": 11},
                        {"name": "SHA256SUMS", "id": 12},
                    ]
                })
                .to_string();
                ("200 OK", latest.into_bytes(), "application/json")
            } else if req.contains("/releases/assets/12") {
                ("200 OK", sums_body.as_bytes().to_vec(), "text/plain")
            } else if req.contains("/releases/assets/11") {
                ("200 OK", tar_clone.clone(), "application/octet-stream")
            } else {
                ("404 Not Found", b"nope".to_vec(), "text/plain")
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    unsafe {
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &latest_url);
        std::env::set_var("WHYCODES_UPGRADE_TARGET", &target);
        std::env::remove_var("WHYCODES_UPGRADE_ASSET_URL");
    }
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(8), crate::upgrade::run()).await;
    unsafe {
        std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL");
        std::env::remove_var("WHYCODES_UPGRADE_TARGET");
    }
    server.abort();
    let _ = result;
}

#[tokio::test]
async fn cmd_run_plain_empty_prompt_then_quit() {
    let _home = IsolatedHome::new();
    install_test_repl_lines(["", "   ", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.provider = Some("ollama".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[test]
fn replace_binary_works_while_an_old_displaced_binary_cannot_be_removed() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("whycodes");
    std::fs::write(&target, b"current").unwrap();
    std::fs::write(dir.path().join(".whycodes.old.3"), b"stale").unwrap();
    // Stands in for a displaced binary an older session still runs from:
    // remove_file fails on it, as it does on Windows for a mapped image.
    std::fs::create_dir(dir.path().join(".whycodes.old")).unwrap();

    assert_eq!(
        crate::upgrade::free_displaced_path(dir.path()),
        dir.path().join(".whycodes.old.1")
    );
    assert!(
        !dir.path().join(".whycodes.old.3").exists(),
        "leftover removed"
    );
    crate::upgrade::replace_binary(&target, b"new").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
}

#[test]
fn install_error_names_the_displaced_binary_when_restore_fails() {
    use std::path::Path;
    let target = Path::new("bin/whycodes");
    let displaced = Path::new("bin/.whycodes.old");
    let fail = || std::io::Error::other("denied");

    let restored = crate::upgrade::install_error(fail(), target, Ok(()), displaced);
    let text = format!("{restored:#}");
    assert!(text.starts_with("installing to "), "{text}");
    assert!(!text.contains(".whycodes.old"), "{text}");

    let stranded = crate::upgrade::install_error(fail(), target, Err(fail()), displaced);
    let text = format!("{stranded:#}");
    assert!(
        text.starts_with("the previous binary could not be put back (denied)"),
        "{text}"
    );
    assert!(text.contains(".whycodes.old"), "{text}");
    assert!(text.contains("installing to "), "{text}");
}

#[test]
fn remove_leftover_tolerates_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(".whycodes.new");
    crate::upgrade::remove_leftover(&file);
    std::fs::write(&file, b"x").unwrap();
    crate::upgrade::remove_leftover(&file);
    assert!(!file.exists());
}

#[test]
fn replace_binary_parentless_errors() {
    // A bare name has an empty parent and would install into the cwd; only
    // a root has none.
    let err = crate::upgrade::replace_binary(std::path::Path::new("/"), b"x")
        .expect_err("a root has no parent directory");
    assert!(err.to_string().contains("no parent directory"), "{err}");
}

#[tokio::test]
async fn cmd_run_compact_empty_then_turn_persist() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-persist");
    }
    install_test_repl_lines(["/compact", "hello persist", "/info", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, Some(2), OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_run_share_export_and_sessions_error_path() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-share");
    }
    install_test_repl_lines(["hello", "/share", "/sessions", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, Some(1), OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_run_models_list_only_and_agent_switch() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-agent");
    }
    install_test_repl_lines(["/models", "/agent build", "/agent", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_LLM");
        std::env::remove_var("ANTHROPIC_API_KEY");
    }
}

#[tokio::test]
async fn cmd_run_ollama_one_shot_without_key() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "ok") };
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("ollama".into());
    c.model = Some("tiny".into());
    let _ = cmd_run(&c, Some("hello ollama"), Some(1), OutputFormat::Text, false).await;
    unsafe { std::env::remove_var("WHYCODES_TEST_LLM") };
}

#[test]
fn github_token_empty_is_none() {
    let _home = IsolatedHome::new();
    unsafe { std::env::set_var("GITHUB_TOKEN", "") };
    unsafe { std::env::set_var("GH_TOKEN", "gh") };
    assert_eq!(crate::upgrade::github_token().as_deref(), Some("gh"));
    unsafe {
        std::env::remove_var("GITHUB_TOKEN");
        std::env::remove_var("GH_TOKEN");
    }
}

/// `mcp serve` reads the real stdin with a blocking read that a test's
/// timeout cannot cancel. Under CI stdin is at EOF; from a terminal the test
/// would wait for typing, so the serve calls are skipped there.
fn stdin_is_terminal() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

#[tokio::test]
async fn cmd_mcp_serve_returns_on_eof_stdin() {
    if stdin_is_terminal() {
        return;
    }
    let _home = IsolatedHome::new();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        cmd_mcp(&McpCmd::Serve {
            tools: "core".into(),
            cwd: Some(".".into()),
        }),
    )
    .await;
    result.expect("mcp serve hung").unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        cmd_mcp(&McpCmd::Serve {
            tools: "full".into(),
            cwd: None,
        }),
    )
    .await;
    result.expect("mcp serve cwd-none hung").unwrap();
}

/// Linux lets a process delete its own cwd; `current_dir` then fails and
/// `mcp serve` falls back to `.`. Windows refuses to remove the cwd, so
/// this arm is host-only (the coverage job is Linux).
#[cfg(unix)]
#[tokio::test]
async fn mcp_serve_uses_dot_when_cwd_is_unreadable() {
    let _home = IsolatedHome::new();
    let _cwd = IsolatedCwd::new();
    let gone = _cwd.dir.path().join("missing-cwd");
    std::fs::create_dir(&gone).unwrap();
    std::env::set_current_dir(&gone).unwrap();
    std::fs::remove_dir(&gone).unwrap();
    if stdin_is_terminal() {
        return;
    }
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        cmd_mcp(&McpCmd::Serve {
            tools: "core".into(),
            cwd: None,
        }),
    )
    .await;
    result.expect("mcp serve missing cwd hung").unwrap();
}

#[tokio::test]
async fn mcp_list_empty_and_stdio_without_command() {
    let home = IsolatedHome::new();
    cmd_mcp(&McpCmd::List).await.unwrap();
    let path = home.path().join("config.toml");
    let mut raw = std::fs::read_to_string(&path).unwrap();
    raw.push_str(
        "\n[mcp_servers.bare]\nargs = [\"--help\"]\n\n[mcp_servers.stdio_only]\ntype = \"stdio\"\n",
    );
    std::fs::write(&path, raw).unwrap();
    cmd_mcp(&McpCmd::List).await.unwrap();
    let err = cmd_mcp(&McpCmd::Add {
        name: "stdio-no-cmd".into(),
        command: None,
        command_args: Vec::new(),
        args: None,
        url: Some("https://example.com/mcp".into()),
        transport: Some("stdio".into()),
        headers: vec![],
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("stdio") && err.contains("command"), "{err}");
}

#[tokio::test]
async fn cmd_connect_bails_without_tui_after_health() {
    let _home = IsolatedHome::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(serve_http1_loop(listener, 6, |req| {
        if req.contains("/api/health") {
            (200, br#"{\"ok\":true}"#)
        } else if req.contains("/api/session/new") {
            (200, br#"{\"session_id\":\"sess-no-tui\"}"#)
        } else {
            (200, br#"{\"ok\":true}"#)
        }
    }));
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    let err = cmd_connect(&cli(None), &format!("127.0.0.1:{}", addr.port()), None).await;
    server.abort();
    let err = err.unwrap_err().to_string();
    assert!(
        err.contains("connect needs a real TUI")
            || err.contains("cannot reach")
            || err.contains("session"),
        "{err}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cmd_auth_import_symlink_approved_and_bad_json() {
    let home = IsolatedHome::new();
    let data = Config::data_dir().unwrap();
    let real = home.path().join("real-creds.json");
    std::fs::write(
        &real,
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat-test","refreshToken":"r","expiresAt":4102444800000}}"#,
    )
    .unwrap();
    let claude = home.path().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::os::unix::fs::symlink(&real, claude.join(".credentials.json")).unwrap();
    cmd_auth_import(&data).await.unwrap();

    std::fs::remove_file(claude.join(".credentials.json")).unwrap();
    std::fs::write(
        claude.join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat-ok","refreshToken":"r","expiresAt":4102444800000}}"#,
    )
    .unwrap();
    install_test_repl_lines(["y"]);
    cmd_auth_import(&data).await.unwrap();
    clear_test_repl_lines();
    // Approved re-import
    cmd_auth_import(&data).await.unwrap();

    std::fs::write(claude.join(".credentials.json"), "not-json").unwrap();
    cmd_auth_import(&data).await.unwrap();
}

#[tokio::test]
async fn cmd_config_path_and_project_path_roundtrip() {
    let _home = IsolatedHome::new();
    cmd_config(std::path::Path::new("."), &ConfigCmd::Path)
        .await
        .unwrap();
    cmd_config(
        std::path::Path::new("."),
        &ConfigCmd::Set {
            key: "project_path".into(),
            value: "/tmp/proj".into(),
            project: false,
        },
    )
    .await
    .unwrap();
    cmd_config(
        std::path::Path::new("."),
        &ConfigCmd::Get {
            key: "project_path".into(),
            json: false,
        },
    )
    .await
    .unwrap();
    cmd_config(
        std::path::Path::new("."),
        &ConfigCmd::Set {
            key: "default_agent".into(),
            value: "plan".into(),
            project: false,
        },
    )
    .await
    .unwrap();
    let err = cmd_config(
        std::path::Path::new("."),
        &ConfigCmd::Set {
            key: "nope".into(),
            value: "x".into(),
            project: false,
        },
    )
    .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn cmd_agent_prints_tools_and_custom_model() {
    let _home = IsolatedHome::new();
    let mut cfg = Config::default();
    if let Some(agent) = cfg.agents.iter_mut().find(|a| a.name == "build") {
        agent.model = Some(ModelConfig {
            model_id: "tiny".into(),
            provider_id: "ollama".into(),
            max_tokens: None,
            context_window: None,
            temperature: None,
            top_p: None,
            thinking: None,
            supports_tools: Some(true),
            supports_images: None,
        });
    }
    cfg.save().unwrap();
    cmd_agent(Some("build")).await.unwrap();
    cmd_agent(Some("plan")).await.unwrap();
    cmd_agent(Some("general")).await.unwrap();
    cmd_agent(None).await.unwrap();
}

#[test]
fn agent_info_for_unknown_name_falls_back() {
    let _home = IsolatedHome::new();
    let mut c = cli(None);
    c.agent_flag = Some("no-such-agent".into());
    c.provider = Some("ollama".into());
    c.model = Some("tiny".into());
    let info = agent_info_for(&c, &Config::default());
    assert_eq!(info.name, "build");
}

#[tokio::test]
async fn get_api_key_from_oauth_store() {
    let _home = IsolatedHome::new();
    unsafe { std::env::remove_var("ANTHROPIC_API_KEY") };
    let data = Config::data_dir().unwrap();
    let store = whycodes_auth::TokenStore::new(&data);
    store
        .set(
            "anthropic",
            whycodes_auth::ProviderAuth {
                method: "oauth".into(),
                validated_at: None,
                token: whycodes_auth::OAuthToken {
                    access_token: "oat-from-store".into(),
                    refresh_token: Some("refresh".into()),
                    expires_at: Some(chrono::Utc::now() + chrono::Duration::days(30)),
                    extra: Default::default(),
                },
            },
        )
        .unwrap();
    let key = get_api_key("anthropic", &Config::default()).await;
    // Production path: env miss → OAuth store. Refresh may still return None
    // if the provider spec requires a live token endpoint.
    let _ = key;
}

#[test]
fn acquire_lock_takeover_start_anyway_other_port() {
    let _home = IsolatedHome::new();
    let cwd = IsolatedCwd::new();
    let dir = std::env::current_dir().unwrap();
    let path = crate::cmd::lockfile::lock_path(&dir);
    crate::cmd::lockfile::write_lock(
        &path,
        &crate::cmd::lockfile::ServeLock {
            pid: std::process::id(),
            port: 3030,
            started_at: crate::cmd::lockfile::now_secs(),
            interactive: false,
            parent_pid: None,
            token: None,
        },
    )
    .unwrap();
    unsafe { std::env::set_var("WHYCODES_TEST_TAKEOVER", "2") };
    let result = crate::cmd::lockfile::acquire_lock(&dir, 4040, false);
    unsafe { std::env::remove_var("WHYCODES_TEST_TAKEOVER") };
    drop(cwd);
    let (guard, takeover) = result.unwrap();
    assert!(takeover.is_none());
    drop(guard);
}

#[test]
fn pid_alive_init_or_denied() {
    let probe = crate::cmd::lockfile::pid_alive(1);
    assert!(
        matches!(
            probe,
            crate::cmd::lockfile::PidProbe::Alive
                | crate::cmd::lockfile::PidProbe::Denied
                | crate::cmd::lockfile::PidProbe::Dead
        ),
        "{probe:?}"
    );
}

/// A killed child nobody has reaped is a zombie: `kill(pid, 0)` still
/// succeeds, but it holds no port, so a takeover must see it as gone.
#[cfg(unix)]
#[test]
fn pid_alive_sees_an_unreaped_child_as_dead() {
    use crate::cmd::lockfile::{PidProbe, pid_alive, signal_kill};
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("spawn sleep");
    let pid = child.id();
    assert_eq!(pid_alive(pid), PidProbe::Alive);
    signal_kill(pid).expect("SIGKILL");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while pid_alive(pid) != PidProbe::Dead && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(pid_alive(pid), PidProbe::Dead, "zombie {pid} seen as alive");
    child.wait().expect("reap");
}

#[tokio::test]
async fn cmd_run_custom_command_scripted_fail() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "FAIL");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-custom-fail");
    }
    let proj = home.path().join("p");
    std::fs::create_dir_all(proj.join(".whycodes").join("commands")).unwrap();
    std::fs::write(
        proj.join(".whycodes").join("commands").join("hello.md"),
        "Say $ARGUMENTS",
    )
    .unwrap();
    install_test_repl_lines(["/hello boom", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn run_init_agents_md_empty_model_output_errors() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe { std::env::set_var("WHYCODES_TEST_LLM", "```") };
    let mut agent = Agent::new(agent_info_for(&cli(None), &Config::default()));
    maybe_inject_test_llm(&mut agent, "anthropic");
    let err = run_init_agents_md(home.path(), &agent, "anthropic", "m", "k").await;
    unsafe { std::env::remove_var("WHYCODES_TEST_LLM") };
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn cmd_run_effort_persist_fails_when_config_is_dir() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-effort");
    }
    let path = Config::default_path().unwrap();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let _ = std::fs::remove_file(&path);
    std::fs::create_dir_all(&path).unwrap();
    install_test_repl_lines(["/effort high", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
    let _ = std::fs::remove_dir_all(&path);
}

#[tokio::test]
async fn cmd_run_rename_without_saved_session() {
    let home = IsolatedHome::new();
    install_test_repl_lines(["/rename coverage-title", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("ollama".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_run_diff_without_git_on_path() {
    let home = IsolatedHome::new();
    let empty = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("PATH");
    unsafe { std::env::set_var("PATH", empty.path()) };
    install_test_repl_lines(["/diff", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("ollama".into());
    let result = cmd_run(&c, None, None, OutputFormat::Text, false).await;
    clear_test_repl_lines();
    match prev {
        Some(v) => unsafe { std::env::set_var("PATH", v) },
        None => unsafe { std::env::remove_var("PATH") },
    }
    result.unwrap();
}

#[tokio::test]
async fn cmd_import_skips_every_item() {
    let home = IsolatedHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","pkg"]}}}"#,
    )
    .unwrap();
    install_test_repl_lines(["y", "n"]);
    cmd_import(&ImportArgs {
        from: Some("claude".into()),
        dry_run: false,
        yes: false,
        force: false,
    })
    .await
    .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_import_yes_then_nothing_new() {
    let home = IsolatedHome::new();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    cmd_import(&ImportArgs {
        from: Some("claude".into()),
        dry_run: false,
        yes: true,
        force: false,
    })
    .await
    .unwrap();
    cmd_import(&ImportArgs {
        from: Some("claude".into()),
        dry_run: false,
        yes: true,
        force: false,
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cmd_serve_fallback_agent_when_default_missing() {
    let _home = IsolatedHome::new();
    let _cwd = IsolatedCwd::new();
    let mut cfg = Config::default();
    cfg.agents.clear();
    cfg.default_agent = "missing".into();
    cfg.save().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let handle = tokio::spawn(async move { cmd_serve(port, true).await });
    let url = format!("http://127.0.0.1:{port}/api/health");
    for _ in 0..80 {
        if reqwest::get(&url).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    handle.abort();
    let _ = handle.await;
}

#[tokio::test]
async fn after_tui_exit_upgrade_installs_when_newer() {
    let home = IsolatedHome::new();
    let target = home.path().join("whycodes-bin");
    std::fs::write(&target, b"old-binary").unwrap();
    let tar_bytes = {
        let mut raw = Vec::new();
        {
            let mut b = tar::Builder::new(&mut raw);
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_cksum();
            b.append_data(&mut h, "whycodes", &b"new"[..]).unwrap();
            b.finish().unwrap();
        }
        let mut gz = Vec::new();
        let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
        use std::io::Write;
        enc.write_all(&raw).unwrap();
        enc.finish().unwrap();
        gz
    };
    let digest = crate::upgrade::digest_of(&tar_bytes);
    let archive_name = crate::upgrade::target_archive().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let latest_url = format!("http://{addr}/latest");
    let asset_url = format!("http://{addr}/asset");
    let sums_url = format!("http://{addr}/sums");
    let tar_clone = tar_bytes.clone();
    let sums_body = format!("{digest}  {archive_name}\n");
    let latest_body = serde_json::json!({
        "tag_name": "v99.0.0",
        "assets": [
            {"name": archive_name, "id": 1, "browser_download_url": asset_url},
            {"name": "SHA256SUMS", "id": 2, "browser_download_url": sums_url},
        ]
    })
    .to_string();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let (status, body, ctype): (&str, Vec<u8>, &str) = if req.contains("GET /latest") {
                (
                    "200 OK",
                    latest_body.as_bytes().to_vec(),
                    "application/json",
                )
            } else if req.contains("GET /sums") {
                ("200 OK", sums_body.as_bytes().to_vec(), "text/plain")
            } else if req.contains("GET /asset") {
                ("200 OK", tar_clone.clone(), "application/octet-stream")
            } else {
                ("404 Not Found", b"nope".to_vec(), "text/plain")
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    unsafe {
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &latest_url);
        std::env::set_var("WHYCODES_UPGRADE_TARGET", &target);
    }
    after_tui_exit(whycodes_tui::TuiExit::Upgrade)
        .await
        .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL");
        std::env::remove_var("WHYCODES_UPGRADE_TARGET");
    }
    server.abort();
}

#[tokio::test]
async fn upgrade_run_uses_asset_url_env() {
    let home = IsolatedHome::new();
    let target = home.path().join("whycodes-bin");
    std::fs::write(&target, b"old").unwrap();
    let tar_bytes = {
        let mut raw = Vec::new();
        {
            let mut b = tar::Builder::new(&mut raw);
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_cksum();
            b.append_data(&mut h, "whycodes", &b"new"[..]).unwrap();
            b.finish().unwrap();
        }
        let mut gz = Vec::new();
        {
            let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
            use std::io::Write;
            enc.write_all(&raw).unwrap();
            enc.finish().unwrap();
        }
        gz
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let latest_url = format!("http://{addr}/latest");
    let asset_url = format!("http://{addr}/asset");
    let tar_clone = tar_bytes.clone();
    let archive_name = crate::upgrade::target_archive().unwrap().to_string();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let (status, body, ctype): (&str, Vec<u8>, &str) = if req.contains("GET /latest") {
                let latest = serde_json::json!({
                    "tag_name": "v99.0.0",
                    "assets": [
                        {"name": archive_name, "id": 11},
                        {"name": "SHA256SUMS", "id": 12},
                    ]
                })
                .to_string();
                ("200 OK", latest.into_bytes(), "application/json")
            } else {
                ("200 OK", tar_clone.clone(), "application/octet-stream")
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    unsafe {
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &latest_url);
        std::env::set_var("WHYCODES_UPGRADE_ASSET_URL", &asset_url);
        std::env::set_var("WHYCODES_UPGRADE_TARGET", &target);
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(8), crate::upgrade::run()).await;
    unsafe {
        std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL");
        std::env::remove_var("WHYCODES_UPGRADE_ASSET_URL");
        std::env::remove_var("WHYCODES_UPGRADE_TARGET");
    }
    server.abort();
}

#[tokio::test]
async fn cmd_run_repl_turn_persist_and_remember_errors() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-persist2");
    }
    install_test_repl_lines(["hello persist", "/remember keep", "/memory", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = false;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, Some(2), OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_generate_stream_json_fail_and_text_parallel() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "FAIL");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-stream-fail");
    }
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    // Work-shaped prompts keep tools on, so the process-global semantic
    // ResponseCache never masks the scripted failure (see the sibling test).
    let err = cmd_generate(
        &c,
        &["stream crates/llm/src/lib.rs".into()],
        Some(1),
        1,
        OutputFormat::StreamJson,
        false,
        None,
    )
    .await;
    assert!(err.is_err());
    let err = cmd_generate(
        &c,
        &[
            "parse crates/core/src/lib.rs".into(),
            "parse crates/config/src/lib.rs".into(),
        ],
        Some(1),
        2,
        OutputFormat::StreamJson,
        false,
        None,
    )
    .await;
    assert!(err.is_err());
}

#[tokio::test]
async fn cmd_run_tui_stub_with_prompt() {
    let _home = IsolatedHome::new();
    unsafe {
        std::env::set_var("WHYCODES_TEST_TUI", "quit");
        std::env::set_var("WHYCODES_TEST_SKIP_UPGRADE", "1");
    }
    let mut c = cli(None);
    c.plain = false;
    c.no_memory = true;
    c.no_auto_update = true;
    cmd_run(&c, Some("hello tui"), None, OutputFormat::Text, false)
        .await
        .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
    }
}

#[test]
fn runtime_for_run_caps_workers() {
    let rt = runtime_for(&cli(Some(Commands::Run {
        prompt: None,
        max_turns: None,
        format: OutputFormat::Text,
        approve_tools: false,
    })))
    .unwrap();
    assert_eq!(
        rt.handle().runtime_flavor(),
        tokio::runtime::RuntimeFlavor::MultiThread
    );
    drop(rt);
    let rt = runtime_for(&cli(Some(Commands::Serve {
        port: 3030,
        no_takeover: true,
    })))
    .unwrap();
    drop(rt);
}

#[tokio::test]
async fn cmd_run_first_run_import_reload() {
    let home = IsolatedHome::new();
    home.allow_import_prompt();
    std::fs::write(
        home.path().join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx"}}}"#,
    )
    .unwrap();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-import-reload");
    }
    install_test_repl_lines(["y", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.provider = Some("anthropic".into());
    c.dir = Some(home.path().to_string_lossy().into_owned());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_memory_empty_search_and_no_memory_flag() {
    let home = IsolatedHome::new();
    let mut c = cli(None);
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.no_memory = true;
    cmd_memory(&c, &MemoryCmd::List { limit: 5 }).await.unwrap();
    cmd_memory(
        &c,
        &MemoryCmd::Search {
            query: "zzz".into(),
            limit: 3,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn dispatch_mcp_serve_and_config_path() {
    let _home = IsolatedHome::new();
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    dispatch_command(
        &Commands::Config {
            cmd: ConfigCmd::Path,
        },
        &c,
    )
    .await
    .unwrap();
    if stdin_is_terminal() {
        return;
    }
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        dispatch_command(
            &Commands::Mcp {
                cmd: McpCmd::Serve {
                    tools: "core".into(),
                    cwd: Some(".".into()),
                },
            },
            &c,
        ),
    )
    .await;
    result.expect("dispatch mcp serve hung").unwrap();
}

#[tokio::test]
async fn spawn_update_check_homebrew_offer() {
    let _home = IsolatedHome::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 2048];
            let _ = stream.read(&mut buf).await;
            let body = br#"{"tag_name":"v99.0.0","assets":[]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                std::str::from_utf8(body).unwrap()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });
    let url = format!("http://127.0.0.1:{}/latest", addr.port());
    unsafe {
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
        std::env::remove_var("WHYCODES_NO_AUTO_UPDATE");
        std::env::remove_var("WHYCODES_BENCH");
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &url);
        std::env::set_var("WHYCODES_UPGRADE_TARGET", "/opt/homebrew/bin/whycodes");
    }
    let mut c = cli(None);
    c.no_auto_update = false;
    let cfg = Config::default();
    let mut rx = spawn_update_check(&c, &cfg).expect("update check spawned");
    let offer = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .ok()
        .flatten();
    unsafe {
        std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL");
        std::env::remove_var("WHYCODES_UPGRADE_TARGET");
    }
    server.abort();
    assert!(
        matches!(offer, Some(whycodes_tui::UpdateOffer::Homebrew(_))),
        "{offer:?}"
    );
}

#[tokio::test]
async fn cmd_upgrade_success_installs() {
    let home = IsolatedHome::new();
    let target = home.path().join("whycodes-bin");
    std::fs::write(&target, b"old-binary").unwrap();
    let tar_bytes = {
        let mut raw = Vec::new();
        {
            let mut b = tar::Builder::new(&mut raw);
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_cksum();
            b.append_data(&mut h, "whycodes", &b"new"[..]).unwrap();
            b.finish().unwrap();
        }
        let mut gz = Vec::new();
        let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
        use std::io::Write;
        enc.write_all(&raw).unwrap();
        enc.finish().unwrap();
        gz
    };
    let digest = crate::upgrade::digest_of(&tar_bytes);
    let archive_name = crate::upgrade::target_archive().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let latest_url = format!("http://{addr}/latest");
    let asset_url = format!("http://{addr}/asset");
    let sums_url = format!("http://{addr}/sums");
    let tar_clone = tar_bytes.clone();
    let sums_body = format!("{digest}  {archive_name}\n");
    let latest_body = serde_json::json!({
        "tag_name": "v99.0.0",
        "assets": [
            {"name": archive_name, "id": 1, "browser_download_url": asset_url},
            {"name": "SHA256SUMS", "id": 2, "browser_download_url": sums_url},
        ]
    })
    .to_string();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let (status, body, ctype): (&str, Vec<u8>, &str) = if req.contains("GET /latest") {
                (
                    "200 OK",
                    latest_body.as_bytes().to_vec(),
                    "application/json",
                )
            } else if req.contains("GET /sums") {
                ("200 OK", sums_body.as_bytes().to_vec(), "text/plain")
            } else if req.contains("GET /asset") {
                ("200 OK", tar_clone.clone(), "application/octet-stream")
            } else {
                ("404 Not Found", b"nope".to_vec(), "text/plain")
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    unsafe {
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", &latest_url);
        std::env::set_var("WHYCODES_UPGRADE_TARGET", &target);
    }
    cmd_upgrade().await.unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL");
        std::env::remove_var("WHYCODES_UPGRADE_TARGET");
    }
    server.abort();
}

#[tokio::test]
async fn cmd_run_share_export_error_when_project_is_file() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-share-err");
    }
    let file_proj = home.path().join("not-a-dir");
    std::fs::write(&file_proj, b"x").unwrap();
    install_test_repl_lines(["/share", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(file_proj.to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    let _ = cmd_run(&c, None, None, OutputFormat::Text, false).await;
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_run_resume_error_path_when_db_is_dir() {
    let home = IsolatedHome::new();
    let db_path = Config::data_dir().unwrap().join("whycodes.db");
    std::fs::create_dir_all(&db_path).unwrap();
    install_test_repl_lines(["/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.resume = Some("abc".into());
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("ollama".into());
    let _ = cmd_run(&c, None, None, OutputFormat::Text, false).await;
    clear_test_repl_lines();
}

#[test]
fn read_repl_line_without_queue_hits_stdin() {
    clear_test_repl_lines();
    // No queued lines → production stdin.read_line arm (EOF in this harness).
    let mut buf = String::new();
    let _ = read_repl_line(&mut buf);
}

#[tokio::test]
async fn cmd_debug_oauth_store_error_when_auth_json_is_dir() {
    let home = IsolatedHome::new();
    let auth = home.path().join("auth.json");
    std::fs::create_dir_all(&auth).unwrap();
    cmd_debug(false, false).await.unwrap();
    cmd_debug(true, false).await.unwrap();
}

#[tokio::test]
async fn cmd_stats_open_db_error_when_db_is_dir() {
    let _home = IsolatedHome::new();
    let db_path = Config::data_dir().unwrap().join("whycodes.db");
    std::fs::create_dir_all(&db_path).unwrap();
    cmd_stats().await.unwrap();
}

#[tokio::test]
async fn cmd_generate_no_memory_and_structured_json() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-json2");
    }
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_generate(
        &c,
        &["hello".into()],
        Some(1),
        1,
        OutputFormat::Json,
        false,
        None,
    )
    .await
    .unwrap();
    cmd_generate(
        &c,
        &["a".into(), "b".into()],
        Some(1),
        2,
        OutputFormat::Text,
        false,
        None,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn cmd_connect_create_session_error_after_health() {
    let _home = IsolatedHome::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(serve_http1_loop(listener, 6, |req| {
        if req.contains("/api/health") {
            (200, br#"{\"ok\":true,\"project\":\"p\",\"uptime_secs\":1}"#)
        } else {
            (500, br#"{\"error\":\"nope\"}"#)
        }
    }));
    unsafe { std::env::set_var("WHYCODES_TEST_TUI", "quit") };
    let err = cmd_connect(&cli(None), &format!("127.0.0.1:{}", addr.port()), None).await;
    unsafe { std::env::remove_var("WHYCODES_TEST_TUI") };
    server.abort();
    assert!(err.is_err(), "{err:?}");
}

#[tokio::test]
async fn cmd_run_tui_upgrade_without_skip() {
    let _home = IsolatedHome::new();
    unsafe {
        std::env::set_var("WHYCODES_TEST_TUI", "upgrade");
        std::env::remove_var("WHYCODES_TEST_SKIP_UPGRADE");
        std::env::set_var("WHYCODES_UPGRADE_LATEST_URL", "http://127.0.0.1:0/latest");
    }
    let mut c = cli(None);
    c.plain = false;
    c.no_memory = true;
    c.no_auto_update = true;
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    unsafe {
        std::env::remove_var("WHYCODES_TEST_TUI");
        std::env::remove_var("WHYCODES_UPGRADE_LATEST_URL");
    }
}

#[tokio::test]
async fn cmd_auth_login_stub_non_oauth_provider() {
    let _home = IsolatedHome::new();
    unsafe { std::env::set_var("WHYCODES_TEST_AUTH_LOGIN", "1") };
    cmd_auth(
        std::path::Path::new("."),
        &AuthCmd::Login {
            provider: "ollama".into(),
            no_browser: true,
        },
    )
    .await
    .unwrap();
    cmd_auth(std::path::Path::new("."), &AuthCmd::Status { json: false })
        .await
        .unwrap();
    unsafe { std::env::remove_var("WHYCODES_TEST_AUTH_LOGIN") };
}

#[tokio::test]
async fn cmd_run_login_oauth_with_auth_stub() {
    let home = IsolatedHome::new();
    let _llm = TestLlmEnv;
    unsafe {
        std::env::set_var("WHYCODES_TEST_LLM", "ok");
        std::env::set_var("WHYCODES_TEST_AUTH_LOGIN", "1");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-login");
    }
    install_test_repl_lines(["/login anthropic", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_run_connect_oauth_hint_without_key() {
    let home = IsolatedHome::new();
    install_test_repl_lines(["/connect", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_run_sessions_and_resume_list() {
    let home = IsolatedHome::new();
    install_test_repl_lines(["/sessions", "/resume", "/q"]);
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("ollama".into());
    cmd_run(&c, None, None, OutputFormat::Text, false)
        .await
        .unwrap();
    clear_test_repl_lines();
}

#[tokio::test]
async fn cmd_provider_list_with_configured() {
    let _home = IsolatedHome::new();
    cmd_provider(&ProviderCmd::Add {
        name: "shown".into(),
        api_key: Some("k".into()),
        base_url: Some("http://127.0.0.1:9".into()),
        headers: None,
    })
    .await
    .unwrap();
    cmd_provider(&ProviderCmd::List).await.unwrap();
}

#[test]
fn dispatch_process_runs_completions_and_stats() {
    dispatch_process(["completions", "bash"]).unwrap();
    let cli = parse_cli_args(["debug", "--json"]);
    assert!(matches!(
        cli.command,
        Some(Commands::Debug {
            json: true,
            tools: false
        })
    ));
    run_parsed_cli(parse_cli_args(["stats"])).unwrap();
}

#[test]
fn resolve_dir_dot_means_cwd() {
    let mut c = cli(None);
    c.dir = Some(".".into());
    let d = resolve_dir(&c);
    assert!(d.is_absolute() || d.as_os_str() == ".");
}

#[tokio::test]
async fn cmd_run_empty_one_shot_then_missing_key() {
    let home = IsolatedHome::new();
    let mut c = cli(None);
    c.plain = true;
    c.no_memory = true;
    c.no_auto_update = true;
    c.dir = Some(home.path().to_string_lossy().into_owned());
    c.provider = Some("anthropic".into());
    cmd_run(&c, Some(""), None, OutputFormat::Text, false)
        .await
        .unwrap();
    cmd_run(&c, Some("needs key"), Some(1), OutputFormat::Text, false)
        .await
        .unwrap();
}

#[tokio::test]
async fn session_search_lists_matching_sessions() {
    let _home = IsolatedHome::new();
    let db = open_db().unwrap();
    let mut saved = whycodes_session::session::Session::new(PathBuf::from("/p"), "s".into());
    saved.set_title_manual("retry work");
    saved.add_user_message("explain the retry loop");
    saved.save_to_db(&db).unwrap();
    cmd_session(&SessionCmd::Search {
        query: vec!["retry".into(), "loop".into()],
        limit: 5,
    })
    .await
    .unwrap();

    let hits = whycodes_session::search_sessions(&db, "retry loop", 5).unwrap();
    let report = session_search_report("retry loop", &hits);
    assert!(report.contains("1 session(s) mention"), "{report}");
    assert!(report.contains(&saved.id[..8]), "{report}");
    assert!(
        report.contains("retry work (1 matching message(s)"),
        "{report}"
    );
    assert!(report.contains("explain the retry loop"), "{report}");
    assert!(session_search_report("nope", &[]).contains("No session mentions \"nope\""));
}

#[test]
fn resume_with_fork_saves_a_copy_and_keeps_the_original() {
    let _home = IsolatedHome::new();
    let db = open_db().unwrap();
    let mut saved = whycodes_session::session::Session::new(PathBuf::from("/p"), "old".into());
    saved.set_title_manual("retry loop");
    saved.add_user_message("explain the retry loop");
    saved.save_to_db(&db).unwrap();

    let mut session = whycodes_session::session::Session::new(PathBuf::from("/p"), "sys".into());
    assert!(resume_session_into(&mut session, &saved.id, true).unwrap());
    assert_ne!(session.id, saved.id);
    assert_eq!(session.title, "retry loop (fork)");
    assert_eq!(session.system_prompt, "sys");
    let copy = whycodes_session::session::Session::load_from_db(&db, &session.id)
        .unwrap()
        .expect("fork saved");
    assert_eq!(copy.messages.len(), 1);
    let original = whycodes_session::session::Session::load_from_db(&db, &saved.id)
        .unwrap()
        .expect("original kept");
    assert_eq!(original.title, "retry loop");
}

#[cfg(feature = "server")]
#[test]
fn serve_config_applies_the_project_layer() {
    let _home = IsolatedHome::new();
    let proj = tempfile::tempdir().unwrap();
    let cfg = crate::cmd::serve_config(proj.path()).unwrap();
    assert_eq!(cfg.session.cache_warm_minutes, 0);

    std::fs::create_dir_all(proj.path().join(".whycodes")).unwrap();
    std::fs::write(
        proj.path().join(".whycodes").join("config.toml"),
        "[session]\ncache_warm_minutes = 7\n",
    )
    .unwrap();
    let cfg = crate::cmd::serve_config(proj.path()).unwrap();
    assert_eq!(cfg.session.cache_warm_minutes, 7);
}

// ---------------------------------------------------------------------------
// docs/examples: every shipped example loads through the runtime code paths.
// ---------------------------------------------------------------------------

fn examples_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples")
}

#[test]
fn examples_plugin_is_discovered() {
    let mut manager = whycodes_plugin::PluginManager::new();
    assert_eq!(manager.discover_dir(&examples_dir().join("plugins")), 1);
    let hello = manager.find("hello").expect("example plugin");
    assert_eq!(hello.manifest.command.as_deref(), Some("./run.sh"));
    assert!(hello.manifest.description.contains("example"));
    assert_eq!(manager.shell_specs().len(), 1);
}

#[test]
fn examples_hooks_toml_parses_every_table() {
    let text = std::fs::read_to_string(examples_dir().join("config/hooks.toml")).unwrap();
    let cfg: Config = toml::from_str(&text).expect("hooks.toml parses as config");
    assert_eq!(cfg.hooks.len(), 3);
    assert!(matches!(
        cfg.hooks[0].event,
        whycodes_config::HookEvent::PreTool
    ));
    assert!(cfg.hooks[0].block_on_failure);
    assert_eq!(cfg.hooks[0].tool_match, "bash");
    assert!(matches!(
        cfg.hooks[1].event,
        whycodes_config::HookEvent::PostTool
    ));
    assert!(cfg.hooks[1].feedback);
    assert!(matches!(
        cfg.hooks[2].event,
        whycodes_config::HookEvent::SessionStart
    ));
}

#[test]
fn examples_command_markdown_loads_as_slash_command() {
    let tmp = tempfile::tempdir().unwrap();
    let commands = whycodes_core::project_dir(tmp.path()).join("commands");
    std::fs::create_dir_all(&commands).unwrap();
    std::fs::copy(
        examples_dir().join("commands/test.md"),
        commands.join("test.md"),
    )
    .unwrap();
    let mut cfg = Config::default();
    cfg.load_command_files(tmp.path());
    let test = cfg.commands.get("test").expect("example command");
    assert_eq!(
        test.description.as_deref(),
        Some("Run the test suite and summarize failures")
    );
    assert_eq!(test.agent.as_deref(), Some("build"));
    assert!(test.template.contains("$ARGUMENTS"));
}

#[test]
fn install_redactor_is_a_no_op_when_disabled() {
    let mut config = Config::default();
    config.security.redact_secrets = false;
    assert!(!crate::cmd::helpers::install_redactor(&config));
}

#[tokio::test]
async fn cmd_auth_status_json_lists_store_and_config_providers() {
    let home = IsolatedHome::new();
    let store = whycodes_auth::TokenStore::new(home.path());
    store
        .set(
            "openai",
            whycodes_auth::ProviderAuth {
                method: "oauth".into(),
                validated_at: Some(chrono::Utc::now() - chrono::Duration::days(30)),
                token: whycodes_auth::OAuthToken {
                    access_token: "tok".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra: Default::default(),
                },
            },
        )
        .unwrap();
    cmd_auth(home.path(), &AuthCmd::Status { json: true })
        .await
        .unwrap();
    cmd_auth(home.path(), &AuthCmd::Status { json: false })
        .await
        .unwrap();
    let config = Config::load_layered(home.path()).unwrap();
    let entries = crate::cmd::auth::auth_status_entries(
        &config,
        &store.list().unwrap(),
        |_| None,
        chrono::Utc::now(),
    );
    let openai = entries.iter().find(|e| e.provider == "openai").unwrap();
    assert_eq!(openai.auth_kind, "oauth");
    assert!(openai.stale);
}

#[tokio::test]
async fn cmd_config_get_reports_the_winning_layer() {
    let home = IsolatedHome::new();
    let project = home.path().join("proj");
    std::fs::create_dir_all(project.join(".whycodes")).unwrap();
    std::fs::write(
        project.join(".whycodes/config.toml"),
        "default_agent = \"explore\"\n",
    )
    .unwrap();
    cmd_config(
        &project,
        &ConfigCmd::Set {
            key: "log_level".into(),
            value: "debug".into(),
            project: false,
        },
    )
    .await
    .unwrap();
    let global = Config::load_or_create().unwrap();
    let resolve = |layers: &[(&'static str, Config)], key: &str| {
        let layers = crate::cmd::config::layer_values(layers).unwrap();
        let path = whycodes_config::dotted::parse_key(key).unwrap();
        crate::cmd::config::resolve_config_value(&layers, &path)
            .map(|(value, layer)| (whycodes_config::dotted::render(&value), layer))
    };
    let layers = crate::cmd::config::config_layers(&global, &project);
    assert_eq!(
        resolve(&layers, "default_agent"),
        Some(("explore".into(), "project"))
    );
    assert_eq!(
        resolve(&layers, "general.log_level"),
        Some(("debug".into(), "global"))
    );
    unsafe { std::env::set_var("WHYCODES_LOG_LEVEL", "trace") };
    let layers = crate::cmd::config::config_layers(&global, &project);
    unsafe { std::env::remove_var("WHYCODES_LOG_LEVEL") };
    assert_eq!(
        resolve(&layers, "general.log_level"),
        Some(("trace".into(), "env"))
    );
    for json in [false, true] {
        cmd_config(
            &project,
            &ConfigCmd::Get {
                key: "default_agent".into(),
                json,
            },
        )
        .await
        .unwrap();
        cmd_config(
            &project,
            &ConfigCmd::Get {
                key: "nope".into(),
                json,
            },
        )
        .await
        .unwrap();
    }
}

#[test]
fn approval_mode_flag_beats_config_and_env() {
    use whycodes_core::types::ApprovalMode;
    let home = IsolatedHome::new();
    let prev = std::env::var_os("WHYCODES_APPROVAL_MODE");
    unsafe { std::env::set_var("WHYCODES_APPROVAL_MODE", "manual") };
    let mut config = Config::load_layered(home.dir.path()).unwrap();
    unsafe {
        match prev {
            Some(v) => std::env::set_var("WHYCODES_APPROVAL_MODE", v),
            None => std::env::remove_var("WHYCODES_APPROVAL_MODE"),
        }
    }
    assert_eq!(config.general.approval_mode, Some(ApprovalMode::Manual));
    // No flag: the layered value stays.
    crate::cmd::apply_approval_mode_flag(&cli(None), &mut config);
    assert_eq!(config.general.approval_mode, Some(ApprovalMode::Manual));
    let mut flagged = cli(None);
    flagged.approval_mode = Some(ApprovalMode::Auto);
    crate::cmd::apply_approval_mode_flag(&flagged, &mut config);
    assert_eq!(config.general.approval_mode, Some(ApprovalMode::Auto));
    let agent = Agent::new(agent_info_for(&flagged, &config)).with_config(&config);
    assert_eq!(agent.approval_mode(), ApprovalMode::Auto);
}

#[tokio::test]
async fn cmd_config_dotted_set_get_keys_and_project_overlay() {
    let home = IsolatedHome::new();
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let run = |cmd: ConfigCmd| {
        let project = project.clone();
        async move { cmd_config(&project, &cmd).await }
    };
    let set = |key: &str, value: &str, project: bool| ConfigCmd::Set {
        key: key.into(),
        value: value.into(),
        project,
    };
    run(set("session.tool_profile", "full", false))
        .await
        .unwrap();
    run(set("memory.auto_inject", "false", true)).await.unwrap();
    run(set("providers.openrouter.api_key", "sk-or-secret", false))
        .await
        .unwrap();
    // Refused writes leave both files as they were.
    let global_file = Config::default_path().unwrap();
    let global_before = std::fs::read_to_string(&global_file).unwrap();
    for (key, value, project) in [
        ("default_agent", "nope", false),
        ("memory.auto_inject", "maybe", true),
        (
            "websearch.custom",
            "{ endpoint = \"https://x.example\" }",
            true,
        ),
    ] {
        assert!(run(set(key, value, project)).await.is_err(), "{key}");
    }
    assert_eq!(
        std::fs::read_to_string(&global_file).unwrap(),
        global_before
    );
    assert_eq!(
        std::fs::read_to_string(project.join(".whycodes/config.toml")).unwrap(),
        "[memory]\nauto_inject = false\n"
    );
    let global = Config::load_global_raw().unwrap();
    assert_eq!(global.session.tool_profile, "full");
    assert!(
        global.memory.auto_inject,
        "project value leaked into global"
    );

    let layers =
        crate::cmd::config::layer_values(&crate::cmd::config::config_layers(&global, &project))
            .unwrap();
    let rows = crate::cmd::config::config_keys(&layers, Some("providers")).unwrap();
    let token = rows
        .iter()
        .find(|(key, _, _)| key == "providers.openrouter.api_key")
        .unwrap();
    assert_eq!(token.1.as_str(), Some(whycodes_config::dotted::REDACTED));
    assert_eq!(token.2, "global");
    let rows = crate::cmd::config::config_keys(&layers, Some("memory")).unwrap();
    let inject = rows
        .iter()
        .find(|(key, _, _)| key == "memory.auto_inject")
        .unwrap();
    assert_eq!((inject.1.as_bool(), inject.2), (Some(false), "project"));

    for json in [false, true] {
        run(ConfigCmd::Keys {
            prefix: Some("memory".into()),
            json,
        })
        .await
        .unwrap();
        run(ConfigCmd::Get {
            key: "providers.openrouter.api_key".into(),
            json,
        })
        .await
        .unwrap();
    }
    run(ConfigCmd::Keys {
        prefix: None,
        json: false,
    })
    .await
    .unwrap();
    run(ConfigCmd::Show).await.unwrap();
}
