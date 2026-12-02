//! Live Seatbelt exec. Outside `src/` for the same reason as `live.rs`.

#![cfg(target_os = "macos")]

use std::path::PathBuf;

use whycodes_core::{SandboxFallback, SandboxMode, SandboxSettings};
use whycodes_sandbox::{Backend, SandboxOutcome, SandboxRequest, prepare, run};

fn settings(network: bool) -> SandboxSettings {
    SandboxSettings {
        mode: SandboxMode::Workspace,
        network,
        fallback: SandboxFallback::Deny,
    }
}

fn run_in(dir: &std::path::Path, command: String, network: bool) -> SandboxOutcome {
    run(&SandboxRequest {
        command,
        working_dir: dir.to_path_buf(),
        settings: settings(network),
    })
    .expect("run")
}

#[test]
fn workspace_uses_seatbelt() {
    let dir = tempfile::tempdir().unwrap();
    let prepared = prepare(&SandboxRequest {
        command: "echo hi".into(),
        working_dir: dir.path().to_path_buf(),
        settings: settings(true),
    })
    .expect("prepare");
    assert_eq!(prepared.backend, Backend::Seatbelt);
}

#[test]
fn project_and_tmp_are_writable_home_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_in(
        dir.path(),
        "echo sandboxed > marker.txt && cat marker.txt && echo t > /tmp/whycodes-sb-$$ && rm /tmp/whycodes-sb-$$ && echo x > /dev/null && git init -q . && ls .git >/dev/null".into(),
        true,
    );
    assert!(out.status.success(), "stderr={}", out.stderr_lossy());
    assert!(out.stdout_lossy().contains("sandboxed"));

    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let probe = home.join(format!("whycodes-sandbox-probe-{}", std::process::id()));
    let out = run_in(dir.path(), format!("echo x > '{}'", probe.display()), true);
    let leaked = probe.exists();
    let _ = std::fs::remove_file(&probe);
    assert!(!out.status.success() && !leaked, "home write must fail");
}

#[test]
fn network_off_blocks_tcp() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_in(dir.path(), "exec 3<>/dev/tcp/1.1.1.1/80".into(), false);
    assert!(!out.status.success(), "TCP should fail with network off");
}
