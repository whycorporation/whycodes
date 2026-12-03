use super::*;
use crate::cmd::helpers::IsolatedHome;

fn project(home: &Path, text: &str) -> std::path::PathBuf {
    let proj = home.join("proj");
    std::fs::create_dir_all(proj.join(".whycodes")).unwrap();
    std::fs::write(proj.join(".whycodes/config.toml"), text).unwrap();
    proj
}

#[test]
fn trust_lists_the_programs_and_revoke_forgets_them() {
    let home = IsolatedHome::new();
    let proj = project(home.dir(), "[mcp_servers.git]\ncommand = \"npx\"\n");

    let notice = untrusted_notice(&proj).expect("notice");
    assert!(
        notice.starts_with("warning: 1 server or plugin definition(s)"),
        "{notice}"
    );
    assert!(notice.contains("  mcp_servers.git: {"), "{notice}");

    let out = trust_report(&proj, false).unwrap();
    assert!(out.starts_with("Trusted "), "{out}");
    assert!(out.contains("  mcp_servers.git: {"), "{out}");
    assert!(untrusted_notice(&proj).is_none());

    let out = trust_report(&proj, true).unwrap();
    assert!(out.ends_with("is no longer trusted.\n"), "{out}");
    let out = trust_report(&proj, true).unwrap();
    assert!(out.ends_with("was not trusted.\n"), "{out}");
    assert!(untrusted_notice(&proj).is_some());

    cmd_trust(&proj, false).unwrap();
    assert!(untrusted_notice(&proj).is_none());
}

#[test]
fn a_project_without_servers_has_nothing_to_trust() {
    let home = IsolatedHome::new();
    let proj = project(home.dir(), "[general]\napproval_mode = \"manual\"\n");
    let out = trust_report(&proj, false).unwrap();
    assert!(out.contains("there is nothing to trust"), "{out}");
    assert!(untrusted_notice(&proj).is_none());
}

#[test]
fn the_trust_command_parses_with_and_without_revoke() {
    use crate::{Cli, Commands};
    use clap::Parser;
    let cli = Cli::try_parse_from(["whycodes", "trust"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Commands::Trust { revoke: false })
    ));
    let cli = Cli::try_parse_from(["whycodes", "trust", "--revoke"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Commands::Trust { revoke: true })
    ));
}
