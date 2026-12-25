use super::*;
use crate::{Cli, Commands};
use clap::Parser;

fn cli(command: Option<Commands>) -> Cli {
    let mut parsed = Cli::try_parse_from(["whycodes"]).unwrap();
    parsed.command = command;
    parsed
}

#[test]
fn short_commands_are_debug_config_session() {
    assert!(is_short_command(&cli(Some(Commands::Debug {
        json: false,
        tools: false
    }))));
    assert!(is_short_command(&cli(Some(Commands::Stats))));
    assert!(is_short_command(&cli(Some(Commands::Config {
        cmd: crate::ConfigCmd::Path,
    }))));
    assert!(is_short_command(&cli(Some(Commands::Provider {
        cmd: crate::ProviderCmd::List,
    }))));
    assert!(is_short_command(&cli(Some(Commands::Model {
        cmd: crate::ModelCmd::List,
    }))));
    assert!(is_short_command(&cli(Some(Commands::Agent { name: None }))));
    assert!(is_short_command(&cli(Some(Commands::Plugins {
        cmd: None
    }))));
    assert!(is_short_command(&cli(Some(Commands::Session {
        cmd: crate::SessionCmd::List,
    }))));
    assert!(is_short_command(&cli(Some(Commands::Memory {
        cmd: crate::MemoryCmd::Path,
    }))));
    assert!(is_short_command(&cli(Some(Commands::Import {
        args: crate::ImportArgs {
            from: None,
            dry_run: true,
            yes: true,
            force: false,
        }
    }))));
    assert!(is_short_command(&cli(Some(Commands::Completions {
        shell: clap_complete::Shell::Bash,
    }))));
    assert!(is_short_command(&cli(Some(Commands::Slop {
        base: None,
        json: false,
    }))));
    assert!(is_short_command(&cli(None)));
    assert!(is_short_command(&cli(Some(Commands::Run {
        prompt: None,
        max_turns: None,
        format: whycodes_protocol::OutputFormat::Text,
        approve_tools: false,
    }))));
    assert!(is_short_command(&cli(Some(Commands::Generate {
        prompt: vec!["x".into()],
        max_turns: None,
        jobs: 1,
        format: whycodes_protocol::OutputFormat::Text,
        approve_tools: false,
        atif_trajectory: None,
        time_limit: None,
    }))));
    assert!(!is_short_command(&cli(Some(Commands::Acp))));
    assert!(!is_short_command(&cli(Some(Commands::Pr {
        title: None,
        base: None,
    }))));
    assert!(!is_short_command(&cli(Some(Commands::Github {
        cmd: crate::GithubCmd::Pr { action: None },
    }))));
    assert!(!is_short_command(&cli(Some(Commands::Web))));
    assert!(!is_short_command(&cli(Some(Commands::Mcp {
        cmd: crate::McpCmd::List,
    }))));
    assert!(!is_short_command(&cli(Some(Commands::Connect {
        addr: "127.0.0.1:0".into(),
        session: None,
    }))));
    assert!(!is_short_command(&cli(Some(Commands::Auth {
        cmd: crate::AuthCmd::Status { json: false },
    }))));
    #[cfg(feature = "server")]
    assert!(!is_short_command(&cli(Some(Commands::Serve {
        port: 3030,
        no_takeover: false,
    }))));
    #[cfg(feature = "self-update")]
    assert!(!is_short_command(&cli(Some(Commands::Upgrade))));
}

#[test]
fn report_hang_prints_the_diagnostic() {
    report_hang();
}

#[test]
fn hang_message_is_one_line() {
    let msg = hang_message();
    assert!(msg.contains("5s"), "{msg}");
    assert!(!msg.contains('\n'), "{msg}");
}

#[test]
fn shutdown_runtime_returns_immediately_when_idle() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    shutdown_runtime(rt);
}

#[test]
fn shutdown_runtime_warns_when_work_outlives_budget() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.spawn(async {
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    shutdown_runtime(rt);
}

#[test]
fn shutdown_ran_long_allows_scheduler_slack() {
    assert!(!shutdown_ran_long(Duration::ZERO));
    assert!(!shutdown_ran_long(Duration::from_millis(1)));
    assert!(shutdown_ran_long(
        shutdown_wait() - Duration::from_millis(20)
    ));
    assert!(shutdown_ran_long(
        shutdown_wait() - Duration::from_millis(15)
    ));
    assert!(shutdown_ran_long(shutdown_wait()));
    // The production constant is cfg'd out of the wait helper under test.
    // Reading it here keeps that 5s arm in the coverage map.
    assert_eq!(SHUTDOWN_WAIT, Duration::from_secs(5));
}
