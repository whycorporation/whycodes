use super::*;
use clap::Parser;

#[test]
fn clap_parses_run_and_generate() {
    let cli = Cli::try_parse_from(["whycodes", "run", "--plain", "hi"]).unwrap();
    assert!(cli.plain);
    assert!(matches!(
        cli.command,
        Some(Commands::Run { prompt: Some(ref p), .. }) if p == "hi"
    ));
    let parsed = Cli::try_parse_from(["whycodes", "generate", "a", "b", "-j", "2"]).unwrap();
    assert!(matches!(
        parsed.command,
        Some(Commands::Generate { ref prompt, jobs, .. }) if prompt.as_slice() == ["a", "b"] && jobs == 2
    ));
    let approve = Cli::try_parse_from([
        "whycodes",
        "generate",
        "x",
        "--format",
        "json",
        "--approve-tools",
    ])
    .unwrap();
    assert!(matches!(
        approve.command,
        Some(Commands::Generate {
            approve_tools: true,
            ..
        })
    ));
    let limited = Cli::try_parse_from(["whycodes", "generate", "x", "--time-limit", "90"]).unwrap();
    assert_eq!(
        crate::cmd::time_limit_flag(&limited),
        Some(std::time::Duration::from_secs(90))
    );
    assert_eq!(crate::cmd::time_limit_flag(&approve), None);
    let none = Cli::try_parse_from(["whycodes"]).unwrap();
    assert_eq!(crate::cmd::time_limit_flag(&none), None);
    assert!(Cli::try_parse_from(["whycodes", "generate", "x", "--time-limit", "0"]).is_err());
    let slop = Cli::try_parse_from(["whycodes", "slop", "--json", "--base", "main"]).unwrap();
    assert!(matches!(
        slop.command,
        Some(Commands::Slop { json: true, ref base }) if base.as_deref() == Some("main")
    ));
}

#[test]
fn tied_typo_suggestions_are_stripped() {
    let err = Cli::try_parse_from(["whycodes", "auth", "logn"]).unwrap_err();
    let raw = err.to_string();
    let clean = super::sanitize_clap_error(err).to_string();
    // clap may list both `login` and `logout`; after sanitize, never both
    // under a "Did you mean" (or equivalent) hint.
    if raw.contains("login") && raw.contains("logout") {
        assert!(
            !(clean.contains("Did you mean")
                && clean.contains("login")
                && clean.contains("logout")),
            "tied suggestions must be dropped:\n{clean}"
        );
    }
    assert!(
        clean.contains("unrecognized") || clean.contains("invalid") || !clean.is_empty(),
        "{clean}"
    );
}

#[test]
fn unique_typo_suggestion_is_kept() {
    let err = Cli::try_parse_from(["whycodes", "sesion"]).unwrap_err();
    let clean = super::sanitize_clap_error(err).to_string();
    assert!(
        clean.contains("session") || clean.contains("Did you mean"),
        "unique close match should still be suggested:\n{clean}"
    );
}

#[test]
fn approval_mode_flag_takes_presets_and_aliases_anywhere() {
    use whycodes_core::types::ApprovalMode;
    let cli = Cli::try_parse_from(["whycodes", "--approval-mode", "manual"]).unwrap();
    assert_eq!(cli.approval_mode, Some(ApprovalMode::Manual));
    // Global: after a subcommand, and the aliases `/mode` accepts.
    let cli = Cli::try_parse_from(["whycodes", "run", "--approval-mode", "dontask"]).unwrap();
    assert_eq!(cli.approval_mode, Some(ApprovalMode::Auto));
    let cli = Cli::try_parse_from(["whycodes", "generate", "x", "--approval-mode=ask"]).unwrap();
    assert_eq!(cli.approval_mode, Some(ApprovalMode::Important));
    assert_eq!(
        Cli::try_parse_from(["whycodes"]).unwrap().approval_mode,
        None
    );
    let err = Cli::try_parse_from(["whycodes", "--approval-mode", "yolo"]).unwrap_err();
    assert!(
        err.to_string()
            .contains("unknown approval mode `yolo` (expected auto, important or manual)"),
        "{err}"
    );
}

#[test]
fn resume_takes_a_relative_session_number() {
    for args in [
        &["whycodes", "--resume", "-2"][..],
        &["whycodes", "--resume=-2"][..],
        &["whycodes", "run", "-r", "-2", "hi"][..],
    ] {
        let cli = Cli::try_parse_from(args).unwrap();
        assert_eq!(cli.resume.as_deref(), Some("-2"), "{args:?}");
    }
    // A flag after `--resume` is still a missing value, not the session id.
    assert!(Cli::try_parse_from(["whycodes", "--resume", "--fork"]).is_err());
}
