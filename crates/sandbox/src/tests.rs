//! Unit tests. Kept in a sibling file so the crate's 100% llvm-cov floor
//! measures production `lib.rs` / `bwrap.rs` / `policy.rs` / `host.rs` only.
//! Host-dependent branches in this file must not fail CI.

use super::*;
use std::path::{Path, PathBuf};
use std::time::Duration;
use whycodes_core::{SandboxFallback, SandboxMode, SandboxSettings};

#[test]
fn off_mode_prepares_host_bash() {
    let req = SandboxRequest {
        command: "echo hi".into(),
        working_dir: PathBuf::from("/tmp"),
        settings: SandboxSettings {
            mode: SandboxMode::Off,
            network: true,
            fallback: SandboxFallback::Allow,
        },
    };
    let prepared = prepare(&req).expect("off always prepares");
    assert_eq!(prepared.backend, Backend::Host);
    #[cfg(windows)]
    {
        let p = prepared.program.to_ascii_lowercase();
        assert!(
            p.contains("bash") || p.contains("cmd"),
            "windows host shell should be git bash or cmd, got {}",
            prepared.program
        );
        assert!(
            !p.contains("system32") && !p.contains("windowsapps"),
            "must not pick the WSL stub: {}",
            prepared.program
        );
    }
    #[cfg(not(windows))]
    {
        assert_eq!(prepared.program, "bash");
        assert_eq!(prepared.args, ["-c", "echo hi"]);
    }
}

#[test]
fn wsl_stub_paths_are_rejected() {
    use std::path::Path;
    assert!(crate::host::is_wsl_stub(Path::new(
        r"C:\Windows\System32\bash.exe"
    )));
    assert!(crate::host::is_wsl_stub(Path::new(
        r"C:/Windows/SysWOW64/bash.exe"
    )));
    assert!(crate::host::is_wsl_stub(Path::new(
        r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\bash.exe"
    )));
    assert!(crate::host::is_wsl_stub(Path::new(
        r"C:\Windows\System32\wsl.exe"
    )));
    assert!(crate::host::is_wsl_stub(Path::new("wsl")));
    assert!(!crate::host::is_wsl_stub(Path::new(
        r"C:\Program Files\Git\bin\bash.exe"
    )));
    assert!(!crate::host::is_wsl_stub(Path::new(
        r"C:\Program Files\Git\cmd\git.exe"
    )));
}

#[test]
fn find_native_bash_skips_wsl_stub_and_hits_git() {
    let dir = tempfile::tempdir().unwrap();
    let wsl = dir.path().join("System32");
    std::fs::create_dir_all(&wsl).unwrap();
    let wsl_bash = wsl.join("bash.exe");
    std::fs::write(&wsl_bash, b"").unwrap();

    let git = dir.path().join("Git").join("bin");
    std::fs::create_dir_all(&git).unwrap();
    let git_bash = git.join("bash.exe");
    std::fs::write(&git_bash, b"").unwrap();

    let path = std::env::join_paths([&wsl, git.as_path()]).expect("join");
    let found = crate::host::find_native_bash(Some(path.as_os_str()), &[]);
    assert_eq!(found.as_deref(), Some(git_bash.as_path()));

    let via_extra = crate::host::find_native_bash(None, &[wsl_bash.clone(), git_bash.clone()]);
    assert_eq!(via_extra.as_deref(), Some(git_bash.as_path()));

    let none = crate::host::find_native_bash(None, &[wsl_bash]);
    assert!(none.is_none());
}

#[test]
fn windows_host_shell_prefers_git_bash_then_cmd() {
    let git = PathBuf::from(r"C:\Program Files\Git\bin\bash.exe");
    let picked = crate::host::resolve_windows_host_shell(
        None,
        Some(git.clone()),
        None,
        Some(r"C:\Windows\System32\cmd.exe"),
    );
    assert_eq!(picked.program, git.to_string_lossy());
    assert_eq!(picked.args_prefix, ["-c"]);
    assert!(picked.warning.is_none());

    let cmd = crate::host::resolve_windows_host_shell(
        None,
        None,
        None,
        Some(r"C:\Windows\System32\cmd.exe"),
    );
    assert!(cmd.program.to_ascii_lowercase().contains("cmd"));
    assert_eq!(cmd.args_prefix, ["/C"]);
    assert!(cmd.warning.as_deref().unwrap_or("").contains("Git Bash"));

    let default_cmd = crate::host::resolve_windows_host_shell(None, None, None, Some(""));
    assert_eq!(default_cmd.program, "cmd.exe");

    let overridden = crate::host::resolve_windows_host_shell(
        Some(r"C:\bin\pwsh.exe"),
        Some(git.clone()),
        None,
        Some("cmd.exe"),
    );
    assert!(overridden.program.to_ascii_lowercase().contains("pwsh"));
    assert_eq!(
        overridden.args_prefix,
        ["-NoProfile", "-NonInteractive", "-Command"]
    );

    let wsl_override = crate::host::resolve_windows_host_shell(
        Some(r"C:\Windows\System32\bash.exe"),
        Some(git),
        None,
        Some("cmd.exe"),
    );
    assert!(wsl_override.program.to_ascii_lowercase().contains("git"));
}

#[test]
fn windows_host_shell_order_is_override_git_bash_embedded_cmd() {
    let git = PathBuf::from(r"C:\Program Files\Git\bin\bash.exe");
    let exe = PathBuf::from(r"C:\Users\me\bin\whycodes.exe");
    let cmd = Some(r"C:\Windows\System32\cmd.exe");
    let pick = |over: Option<&str>, bash: Option<PathBuf>, embedded: Option<&Path>| {
        crate::host::resolve_windows_host_shell(over, bash, embedded, cmd)
    };

    let overridden = pick(Some(r"C:\bin\pwsh.exe"), Some(git.clone()), Some(&exe));
    assert!(overridden.program.ends_with("pwsh.exe"));

    let bash = pick(None, Some(git.clone()), Some(&exe));
    assert_eq!(bash.program, git.to_string_lossy());

    let embedded = pick(None, None, Some(&exe));
    assert_eq!(embedded.program, exe.to_string_lossy());
    assert_eq!(embedded.args_prefix, ["__shell", "-c"]);
    assert!(embedded.warning.is_none());

    let fallback = pick(None, None, None);
    assert!(fallback.program.ends_with("cmd.exe"));
    assert!(fallback.warning.is_some());
}

#[test]
fn embedded_shell_registration_and_display_name() {
    let exe = std::env::temp_dir().join("whycodes-embedded-test.exe");
    crate::set_embedded_shell(exe.clone());
    crate::set_embedded_shell(PathBuf::from("second-call-is-ignored"));
    assert_eq!(crate::embedded_shell(), Some(exe.as_path()));

    let program = exe.to_string_lossy();
    assert_eq!(
        crate::host::shell_display_name(&program, Some(&exe)),
        crate::EMBEDDED_SHELL_NAME
    );
    assert!(crate::EMBEDDED_SHELL_NAME.contains("bash-compatible"));
    assert_eq!(
        crate::host::shell_display_name(r"C:\Git\bin\bash.exe", Some(&exe)),
        "bash.exe"
    );
    assert_eq!(crate::host::shell_display_name("bash", None), "bash");
}

#[test]
fn windows_shell_from_program_picks_flag_style() {
    let cmd = crate::host::windows_shell_from_program("cmd", None);
    assert_eq!(cmd.args_prefix, ["/C"]);
    let ps = crate::host::windows_shell_from_program("powershell.exe", None);
    assert_eq!(
        ps.args_prefix,
        ["-NoProfile", "-NonInteractive", "-Command"]
    );
    let bash = crate::host::windows_shell_from_program("bash", Some("w".into()));
    assert_eq!(bash.args_prefix, ["-c"]);
    assert_eq!(bash.warning.as_deref(), Some("w"));
}

#[test]
fn well_known_git_bash_paths_cover_install_layouts() {
    let paths = crate::host::well_known_git_bash_paths(
        Some(PathBuf::from(r"C:\Program Files")),
        Some(PathBuf::from(r"C:\Program Files (x86)")),
        Some(PathBuf::from(r"C:\Users\me\AppData\Local")),
        Some(PathBuf::from(r"C:\Users\me")),
    );
    let joined = paths
        .iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("Program Files/Git/bin/bash.exe"),
        "{joined}"
    );
    assert!(
        joined.contains("Program Files (x86)/Git/bin/bash.exe"),
        "{joined}"
    );
    assert!(joined.contains("Programs/Git/bin/bash.exe"), "{joined}");
    assert!(
        joined.contains("scoop/apps/git/current/bin/bash.exe"),
        "{joined}"
    );
    assert!(crate::host::well_known_git_bash_paths(None, None, None, None).is_empty());
}

#[test]
fn merge_warnings_joins_or_passes_through() {
    assert_eq!(crate::host::merge_warnings(None, None), None);
    assert_eq!(
        crate::host::merge_warnings(Some("a".into()), None).as_deref(),
        Some("a")
    );
    assert_eq!(
        crate::host::merge_warnings(None, Some("b".into())).as_deref(),
        Some("b")
    );
    assert_eq!(
        crate::host::merge_warnings(Some("a".into()), Some("b".into())).as_deref(),
        Some("a; b")
    );
}

/// Program name stored on `PreparedCommand`. Need not exist — prepare
/// never execs it.
fn stub_bwrap() -> &'static std::path::Path {
    std::path::Path::new("/usr/bin/bwrap")
}

#[test]
fn prepare_bwrap_bin_unshare_net_when_network_off() {
    let dir = tempfile::tempdir().unwrap();
    let prepared =
        crate::bwrap::prepare_bwrap_bin(Some(stub_bwrap()), "echo hi", dir.path(), false)
            .expect("prepare");
    assert_eq!(prepared.backend, Backend::Bubblewrap);
    assert_eq!(prepared.program, stub_bwrap().to_string_lossy());
    assert!(
        prepared.args.iter().any(|a| a == "--unshare-net"),
        "network=false must pass --unshare-net: {:?}",
        prepared.args
    );
}

#[test]
fn describe_backend_covers_every_mode() {
    let off = SandboxSettings {
        mode: SandboxMode::Off,
        network: true,
        fallback: SandboxFallback::Allow,
    };
    assert!(describe_backend(&off).contains("off"));

    let ws_net = SandboxSettings {
        mode: SandboxMode::Workspace,
        network: true,
        fallback: SandboxFallback::Allow,
    };
    let ws_nonet = SandboxSettings {
        mode: SandboxMode::Workspace,
        network: false,
        fallback: SandboxFallback::Deny,
    };
    assert!(describe_backend_with(&ws_net, Backend::Bubblewrap).contains("network on"));
    assert!(describe_backend_with(&ws_nonet, Backend::Bubblewrap).contains("network off"));
    assert!(describe_backend_with(&ws_net, Backend::Host).contains("fallback allow"));
    assert!(describe_backend_with(&ws_nonet, Backend::Host).contains("deny"));
    // Exercise the public wrapper against the real host.
    let live = describe_backend(&ws_net);
    assert!(!live.is_empty());
}

#[test]
fn workspace_without_bwrap_respects_fallback() {
    let req_deny = SandboxRequest {
        command: "true".into(),
        working_dir: PathBuf::from("/tmp"),
        settings: SandboxSettings {
            mode: SandboxMode::Workspace,
            network: false,
            fallback: SandboxFallback::Deny,
        },
    };
    assert!(matches!(
        prepare_with(&req_deny, Backend::Host),
        Err(SandboxError::Unavailable(_))
    ));

    let req_allow = SandboxRequest {
        command: "true".into(),
        working_dir: PathBuf::from("/tmp"),
        settings: SandboxSettings {
            mode: SandboxMode::Workspace,
            network: false,
            fallback: SandboxFallback::Allow,
        },
    };
    let prepared = prepare_with(&req_allow, Backend::Host).expect("allow fallback");
    assert_eq!(prepared.backend, Backend::Host);
    assert!(prepared.warning.is_some());
    // A second fallback is logged no more, but still carries the warning.
    let again = prepare_with(&req_allow, Backend::Host).expect("allow fallback");
    assert!(again.warning.is_some());
}

#[test]
fn find_bwrap_in_none_path_uses_fallbacks() {
    let none = crate::bwrap::find_bwrap_in(None, &["/no/bwrap"]);
    assert!(none.is_none());
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("bwrap");
    std::fs::write(&fake, b"").unwrap();
    let hit = crate::bwrap::find_bwrap_in(None, &[fake.to_str().unwrap()]);
    assert_eq!(hit.as_deref(), Some(fake.as_path()));
}

fn fake_status(code: i32) -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code << 8)
    }
    #[cfg(windows)]
    {
        let arg = if code == 0 { "exit 0" } else { "exit 1" };
        std::process::Command::new("cmd")
            .args(["/C", arg])
            .status()
            .expect("cmd exit status")
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = code;
        std::process::Command::new("true")
            .status()
            .expect("exit status")
    }
}

#[test]
fn display_content_combines_streams_and_warning() {
    fn outcome(stdout: &str, stderr: &str, code: i32, warning: Option<&str>) -> SandboxOutcome {
        SandboxOutcome {
            backend: Backend::Host,
            warning: warning.map(str::to_string),
            status: fake_status(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    let (empty, ok) = outcome("", "", 0, None).display_content();
    assert!(ok);
    assert!(empty.contains("exit code: 0"), "{empty}");

    let (warn_only, _) = outcome("", "", 0, Some("only-warn")).display_content();
    assert!(warn_only.contains("[sandbox] only-warn"), "{warn_only}");

    let mut empty = String::new();
    crate::policy::append_sandbox_warning_for_test(&mut empty, "lone");
    assert_eq!(empty, "[sandbox] lone");
    crate::policy::append_sandbox_warning_for_test(&mut empty, "two");
    assert!(empty.contains('\n'), "{empty}");

    let (out_only, _) = outcome("hello", "", 0, None).display_content();
    assert_eq!(out_only, "hello");

    let (err_only, fail) = outcome("", "boom", 1, None).display_content();
    assert!(!fail);
    assert!(err_only.contains("[stderr]"), "{err_only}");
    assert!(err_only.contains("boom"), "{err_only}");

    let (both, _) = outcome("out", "err", 0, Some("warn")).display_content();
    assert!(both.contains("out") && both.contains("[stderr]") && both.contains("[sandbox] warn"));
}

#[test]
fn run_off_mode_captures_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(&SandboxRequest {
        command: "echo captured".into(),
        working_dir: dir.path().to_path_buf(),
        settings: SandboxSettings {
            mode: SandboxMode::Off,
            network: true,
            fallback: SandboxFallback::Allow,
        },
    })
    .expect("run");
    assert!(out.status.success());
    assert!(out.stdout_lossy().contains("captured"));
    assert!(out.stderr_lossy().is_empty());
}

#[test]
fn missing_working_dir_still_prepares() {
    let missing = PathBuf::from("/no/such/whycodes-sandbox-cwd");
    let req = SandboxRequest {
        command: "true".into(),
        working_dir: missing.clone(),
        settings: SandboxSettings {
            mode: SandboxMode::Off,
            network: true,
            fallback: SandboxFallback::Allow,
        },
    };
    let prepared = prepare(&req).expect("missing cwd is allowed");
    assert_eq!(prepared.working_dir, missing);
}

#[test]
fn prepare_bwrap_skips_missing_cwd_and_optional_binds() {
    let missing = tempfile::tempdir().unwrap().path().join("not-created");
    let prepared = crate::bwrap::prepare_bwrap_bin(Some(stub_bwrap()), "echo hi", &missing, true)
        .expect("prepare");
    assert_eq!(prepared.backend, Backend::Bubblewrap);
    assert!(!prepared.args.iter().any(|a| a == "--unshare-net"));
    assert!(
        !prepared
            .args
            .windows(3)
            .any(|w| w[0] == "--bind" && w[1] == missing.to_string_lossy())
    );
}

#[test]
fn prepare_bwrap_binds_ssh_agent_and_home_cache() {
    let _lock = env_lock();
    let home = tempfile::tempdir().unwrap();
    let cargo = home.path().join(".cargo");
    std::fs::create_dir_all(&cargo).unwrap();
    let sock_dir = home.path().join("ssh");
    std::fs::create_dir_all(&sock_dir).unwrap();
    let sock = sock_dir.join("agent.sock");
    std::fs::write(&sock, b"").unwrap();

    let prev_home = std::env::var_os("HOME");
    let prev_sock = std::env::var_os("SSH_AUTH_SOCK");
    unsafe { std::env::set_var("HOME", home.path()) };
    unsafe { std::env::set_var("SSH_AUTH_SOCK", &sock) };
    let dir = tempfile::tempdir().unwrap();
    let prepared = crate::bwrap::prepare_bwrap_bin(Some(stub_bwrap()), "true", dir.path(), false);
    restore_os("HOME", prev_home);
    restore_os("SSH_AUTH_SOCK", prev_sock);
    let prepared = prepared.expect("prepare");
    let cargo_s = cargo.to_string_lossy();
    assert!(
        prepared
            .args
            .windows(3)
            .any(|w| w[0] == "--bind-try" && w[1] == cargo_s),
        "{:?}",
        prepared.args
    );
    let sock_parent = sock_dir.to_string_lossy();
    assert!(
        prepared
            .args
            .windows(3)
            .any(|w| w[0] == "--bind-try" && w[1] == sock_parent),
        "{:?}",
        prepared.args
    );
}

#[test]
fn prepare_delegates_to_prepare_with_real_availability() {
    let req = SandboxRequest {
        command: "true".into(),
        working_dir: PathBuf::from("/tmp"),
        settings: SandboxSettings {
            mode: SandboxMode::Workspace,
            network: true,
            fallback: SandboxFallback::Allow,
        },
    };
    let got = prepare(&req).expect("prepare");
    let sandboxed = got.backend != Backend::Host;
    let host_fallback = got.backend == Backend::Host && got.warning.is_some();
    assert!(
        sandboxed || host_fallback,
        "backend={:?} warning={:?}",
        got.backend,
        got.warning
    );
}

#[test]
fn prepare_with_forced_bwrap_hits_prepare_bwrap() {
    let req = SandboxRequest {
        command: "true".into(),
        working_dir: PathBuf::from("/tmp"),
        settings: SandboxSettings {
            mode: SandboxMode::Workspace,
            network: true,
            fallback: SandboxFallback::Allow,
        },
    };
    let got = prepare_with(&req, Backend::Bubblewrap);
    let is_bwrap = got.as_ref().ok().map(|p| p.backend) == Some(Backend::Bubblewrap);
    let is_unavail = matches!(got, Err(SandboxError::Unavailable(_)));
    assert!(is_bwrap || is_unavail, "{got:?}");
}

#[test]
fn canonicalize_missing_path_is_bad_working_dir() {
    let err =
        crate::policy::canonicalize_or_bad(std::path::Path::new("/no/such/whycodes-sandbox-canon"));
    assert!(matches!(err, Err(SandboxError::BadWorkingDir(_))));
}

#[test]
fn canonicalize_existing_working_dir() {
    let dir = tempfile::tempdir().unwrap();
    let req = SandboxRequest {
        command: "true".into(),
        working_dir: dir.path().to_path_buf(),
        settings: SandboxSettings {
            mode: SandboxMode::Off,
            network: true,
            fallback: SandboxFallback::Allow,
        },
    };
    let prepared = prepare(&req).expect("ok");
    assert!(prepared.working_dir.is_absolute());
}

#[test]
fn find_bwrap_path_and_fallback_and_none() {
    let found = crate::bwrap::find_bwrap();
    assert_eq!(found.is_some(), workspace_backend() == Backend::Bubblewrap);

    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("bwrap");
    std::fs::write(&fake, b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut p = std::fs::metadata(&fake).unwrap().permissions();
        p.set_mode(0o755);
        std::fs::set_permissions(&fake, p).unwrap();
    }
    let via_path =
        crate::bwrap::find_bwrap_in(Some(dir.path().as_os_str().to_os_string()), &["/no/bwrap"]);
    assert_eq!(via_path.as_deref(), Some(fake.as_path()));

    let none = crate::bwrap::find_bwrap_in(Some("/no/such/bin".into()), &["/no/bwrap"]);
    assert!(none.is_none());

    let fallback_file = dir.path().join("fallback-bwrap");
    std::fs::write(&fallback_file, b"").unwrap();
    let via_fallback = crate::bwrap::find_bwrap_in(
        Some("/no/such/bin".into()),
        &[fallback_file.to_str().unwrap()],
    );
    assert_eq!(via_fallback.as_deref(), Some(fallback_file.as_path()));
}

#[test]
fn prepare_bwrap_without_home_and_root_auth_sock() {
    let _lock = env_lock();
    let prev_home = std::env::var_os("HOME");
    let prev_sock = std::env::var_os("SSH_AUTH_SOCK");
    unsafe { std::env::remove_var("HOME") };
    unsafe { std::env::set_var("SSH_AUTH_SOCK", "/") };
    let dir = tempfile::tempdir().unwrap();
    let prepared = crate::bwrap::prepare_bwrap_bin(Some(stub_bwrap()), "true", dir.path(), true);
    restore_os("HOME", prev_home);
    restore_os("SSH_AUTH_SOCK", prev_sock);
    prepared.expect("prepare without HOME");

    let prev_home = std::env::var_os("HOME");
    let prev_sock = std::env::var_os("SSH_AUTH_SOCK");
    unsafe { std::env::set_var("HOME", tempfile::tempdir().unwrap().path()) };
    unsafe { std::env::set_var("SSH_AUTH_SOCK", "/no/such/whycodes-ssh-dir/agent.sock") };
    let dir = tempfile::tempdir().unwrap();
    let prepared = crate::bwrap::prepare_bwrap_bin(Some(stub_bwrap()), "true", dir.path(), true);
    restore_os("HOME", prev_home);
    restore_os("SSH_AUTH_SOCK", prev_sock);
    prepared.expect("prepare with missing ssh parent");

    // HOME set, SSH_AUTH_SOCK unset — the `if let Ok(auth_sock)` miss
    // path. Self-hosted CI often has an agent socket in the environment,
    // so other tests never take this branch and llvm-cov flags the
    // closing brace of that `if let` (bwrap.rs) as uncovered.
    let prev_home = std::env::var_os("HOME");
    let prev_sock = std::env::var_os("SSH_AUTH_SOCK");
    unsafe { std::env::set_var("HOME", tempfile::tempdir().unwrap().path()) };
    unsafe { std::env::remove_var("SSH_AUTH_SOCK") };
    let dir = tempfile::tempdir().unwrap();
    let prepared = crate::bwrap::prepare_bwrap_bin(Some(stub_bwrap()), "true", dir.path(), true);
    restore_os("HOME", prev_home);
    restore_os("SSH_AUTH_SOCK", prev_sock);
    prepared.expect("prepare without SSH_AUTH_SOCK");
}

fn home_or_tmp(home: Option<std::ffi::OsString>) -> PathBuf {
    home.map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

#[test]
fn home_or_tmp_none_uses_tmp() {
    assert_eq!(home_or_tmp(None), PathBuf::from("/tmp"));
    assert_eq!(
        home_or_tmp(Some(std::ffi::OsString::from("/home/x"))),
        PathBuf::from("/home/x")
    );
}

#[test]
fn prepare_bwrap_bin_none_is_unavailable() {
    let err = crate::bwrap::prepare_bwrap_bin(None, "true", std::path::Path::new("/tmp"), true);
    assert!(matches!(err, Err(SandboxError::Unavailable(_))));
}

#[test]
fn run_with_unavailable_bwrap_denies() {
    let req = SandboxRequest {
        command: "true".into(),
        working_dir: PathBuf::from("/tmp"),
        settings: SandboxSettings {
            mode: SandboxMode::Workspace,
            network: false,
            fallback: SandboxFallback::Deny,
        },
    };
    assert!(matches!(
        crate::policy::run_with(&req, Backend::Host),
        Err(SandboxError::Unavailable(_))
    ));
}

fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn restore_os_both_branches() {
    let prev = std::env::var_os("WHYCODES_SANDBOX_COV");
    restore_os("WHYCODES_SANDBOX_COV", Some(std::ffi::OsString::from("1")));
    restore_os("WHYCODES_SANDBOX_COV", None);
    restore_os("WHYCODES_SANDBOX_COV", prev);
}

#[test]
fn env_lock_recovers_from_poison() {
    let _ = std::thread::spawn(|| {
        let _guard = env_lock();
        panic!("poison the sandbox env lock");
    })
    .join();
    let _guard = env_lock();
}

fn restore_os(key: &str, prev: Option<std::ffi::OsString>) {
    match prev {
        Some(v) => unsafe { std::env::set_var(key, v) },
        None => unsafe { std::env::remove_var(key) },
    }
}

#[test]
fn sandbox_error_display() {
    let u = SandboxError::Unavailable("nope".into());
    assert_eq!(u.to_string(), "nope");
    let bad = crate::policy::bad_working_dir_for_test(
        std::path::Path::new("/x"),
        std::io::Error::other("e"),
    );
    assert!(bad.to_string().contains("invalid"));
    let io = SandboxError::from(std::io::Error::other("e"));
    assert!(io.to_string().contains("I/O"));
    let t = SandboxError::TimedOut(3, String::new());
    assert!(t.to_string().contains("timed out"));
}

#[test]
fn spawn_capture_missing_program_is_io_error() {
    let err = crate::policy::spawn_capture(&PreparedCommand {
        program: "/no/such/whycodes-sandbox-bin".into(),
        args: vec![],
        working_dir: PathBuf::from("/tmp"),
        backend: Backend::Host,
        warning: None,
        env: Vec::new(),
    });
    assert!(matches!(err, Err(SandboxError::Io(_))));
}

#[test]
fn run_timeout_kills_sleep() {
    let req = SandboxRequest {
        command: "echo partial; echo oops >&2; sleep 30".into(),
        working_dir: PathBuf::from("/tmp"),
        settings: SandboxSettings {
            mode: SandboxMode::Off,
            network: true,
            fallback: SandboxFallback::Allow,
        },
    };
    let started = std::time::Instant::now();
    let err = crate::policy::run_timeout(&req, Some(std::time::Duration::from_secs(2)));
    let Err(SandboxError::TimedOut(2, output)) = err else {
        panic!("expected timeout, got {err:?}");
    };
    assert_eq!(output, "partial\n\n[stderr]\noops\n");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(8),
        "timeout should not wait for sleep 30"
    );
}

fn host_req(command: &str) -> SandboxRequest {
    SandboxRequest {
        command: command.into(),
        working_dir: PathBuf::from("/tmp"),
        settings: SandboxSettings {
            mode: SandboxMode::Off,
            network: true,
            fallback: SandboxFallback::Allow,
        },
    }
}

#[test]
fn host_spawn_strips_openai_api_key() {
    let prev = std::env::var_os("OPENAI_API_KEY");
    unsafe { std::env::set_var("OPENAI_API_KEY", "sk-must-not-leak") };
    // Host shell is Git Bash on Windows CI (`printf` tests), so use POSIX.
    let cmd = r#"if [ -n "${OPENAI_API_KEY:-}" ]; then echo LEAKED; else echo STRIPPED; fi"#;
    let out = crate::run(&host_req(cmd)).expect("run");
    match prev {
        Some(v) => unsafe { std::env::set_var("OPENAI_API_KEY", v) },
        None => unsafe { std::env::remove_var("OPENAI_API_KEY") },
    }
    assert!(out.status.success(), "stderr={}", out.stderr_lossy());
    assert!(
        out.stdout_lossy().contains("STRIPPED"),
        "stdout={} stderr={}",
        out.stdout_lossy(),
        out.stderr_lossy()
    );
}

#[test]
fn run_timeout_fast_command_collects_output() {
    let out = crate::policy::run_timeout(&host_req("echo covered"), Some(Duration::from_secs(5)))
        .expect("echo should finish before the timeout");
    assert!(out.status.success());
    assert!(
        out.stdout_lossy().contains("covered"),
        "stdout={}",
        out.stdout_lossy()
    );
}

#[test]
fn run_without_timeout_uses_blocking_wait() {
    let out = crate::run(&host_req("printf hi")).expect("run");
    assert!(out.status.success());
    assert_eq!(out.stdout_lossy(), "hi");
}

#[test]
fn zero_timeout_falls_back_to_blocking_wait() {
    let out = crate::policy::run_timeout(&host_req("echo z"), Some(Duration::ZERO)).expect("zero");
    assert!(out.status.success());
    assert!(out.stdout_lossy().contains('z'));
}

#[test]
fn wait_child_timeout_without_pipes_and_kill_unused_pid() {
    use std::process::{Command, Stdio};

    let mut child = Command::new("true")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn true");
    let result = crate::policy::wait_child_timeout(&mut child, Duration::from_secs(2)).unwrap();
    assert!(matches!(result, crate::policy::WaitResult::Done(_)));

    crate::kill_pid_group(u32::MAX);
    assert!(!crate::pid_group_alive(i32::MAX as u32));
}

#[cfg(unix)]
#[test]
fn run_timeout_does_not_wait_for_a_process_left_holding_the_pipe() {
    // The shell exits at once; `sleep` inherits stdout and outlives the grace.
    let started = std::time::Instant::now();
    let out = crate::policy::run_timeout(
        &host_req("sleep 6 & echo started"),
        Some(Duration::from_secs(30)),
    )
    .expect("run");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(
        out.stdout_lossy().contains("started"),
        "{}",
        out.stdout_lossy()
    );
    assert!(
        out.stderr_lossy().contains("still holds it open"),
        "{}",
        out.stderr_lossy()
    );
}

#[cfg(windows)]
#[test]
fn run_timeout_kills_the_shells_children_on_windows() {
    // The subshell is a separate Windows process. Killing the shell alone
    // left it appending to `hb` after the timeout.
    let dir = tempfile::tempdir().expect("tempdir");
    let req = SandboxRequest {
        command: "(while :; do echo x >> hb; sleep 0.2; done) & sleep 30".into(),
        working_dir: dir.path().to_path_buf(),
        settings: SandboxSettings::off(),
    };
    let err = crate::policy::run_timeout(&req, Some(Duration::from_secs(2)));
    assert!(matches!(err, Err(SandboxError::TimedOut(..))), "{err:?}");
    let hb = dir.path().join("hb");
    let len = || std::fs::metadata(&hb).map(|m| m.len()).unwrap_or(0);
    let before = len();
    assert!(before > 0, "heartbeat never ran");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(len(), before, "the shell's child survived the timeout");
}

/// Run `command` until a 2 s timeout; whether the `hb` file it appends to in
/// the background still grows afterwards.
#[cfg(target_os = "linux")]
fn heartbeat_survives_timeout(dir: &std::path::Path, prepared: &PreparedCommand) -> bool {
    let err = crate::policy::spawn_capture_timeout(prepared, Some(Duration::from_secs(2)));
    assert!(matches!(err, Err(SandboxError::TimedOut(..))), "{err:?}");
    let len = || std::fs::metadata(dir.join("hb")).map_or(0, |m| m.len());
    let before = len();
    assert!(before > 0, "heartbeat never ran");
    std::thread::sleep(Duration::from_secs(1));
    len() != before
}

// The loop ends by itself, so a failing test leaves nothing behind.
#[cfg(target_os = "linux")]
const HEARTBEAT: &str = "(for i in $(seq 40); do echo x >> hb; sleep 0.2; done) & sleep 30";

/// A stand-in named `bwrap` that starts the command in a new session, as
/// `--new-session` does: CI has no bubblewrap.
#[cfg(target_os = "linux")]
#[test]
fn run_timeout_kills_the_session_bwrap_started() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bwrap = dir.path().join("bwrap");
    std::os::unix::fs::symlink("/bin/bash", &bwrap).expect("symlink");
    let mut prepared = PreparedCommand {
        program: bwrap.to_string_lossy().into_owned(),
        args: vec![
            "-c".into(),
            "setsid bash -c \"$0\" & wait".into(),
            HEARTBEAT.into(),
        ],
        working_dir: dir.path().to_path_buf(),
        backend: Backend::Bubblewrap,
        warning: None,
        env: Vec::new(),
    };
    assert!(!heartbeat_survives_timeout(dir.path(), &prepared));

    // Without bubblewrap, `setsid` is how a command keeps a process running.
    prepared.program = "/bin/bash".into();
    assert!(heartbeat_survives_timeout(dir.path(), &prepared));
}

#[cfg(target_os = "linux")]
#[test]
fn run_timeout_kills_background_processes_under_real_bwrap() {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("tempdir");
    let Ok(prepared) = crate::bwrap::prepare_bwrap(HEARTBEAT, dir.path(), true) else {
        return;
    };
    let probe = crate::bwrap::prepare_bwrap("true", dir.path(), true).expect("prepare");
    if !crate::policy::spawn_capture(&probe).is_ok_and(|out| out.status.success()) {
        return;
    }
    assert!(!heartbeat_survives_timeout(dir.path(), &prepared));
}

#[test]
fn shared_buf_collects_writes() {
    use std::io::Write;
    let mut buf = crate::policy::SharedBuf::default();
    buf.write_all(b"ab").expect("write");
    buf.flush().expect("flush");
    assert_eq!(buf.take(), b"ab");
    assert!(buf.take().is_empty());

    // A reader thread that panicked mid-write must not lose the output.
    let inner = std::sync::Arc::clone(&buf.inner);
    let _ = std::thread::spawn(move || {
        let _guard = inner.lock().expect("lock");
        panic!("poison shared buf");
    })
    .join();
    buf.write_all(b"cd").expect("write after poison");
    assert_eq!(buf.take(), b"cd");
}

#[test]
fn shared_buf_keeps_head_and_tail_past_the_cap() {
    use std::io::Write;
    let mut buf = crate::policy::SharedBuf::with_cap(8);
    buf.write_all(b"abcdef").expect("write");
    buf.write_all(b"gh").expect("write");
    assert_eq!(buf.take(), b"abcdefgh");

    // One write larger than the tail, then small writes rolling the tail.
    buf.write_all(b"0123456789").expect("write");
    assert_eq!(
        buf.take(),
        b"0123
[2 bytes of output dropped]
6789"
    );
    buf.write_all(b"0123").expect("write");
    buf.write_all(b"ab").expect("write");
    buf.write_all(b"cde").expect("write");
    buf.write_all(b"fgh").expect("write");
    assert_eq!(
        buf.take(),
        b"0123
[4 bytes of output dropped]
efgh"
    );
    assert!(buf.take().is_empty());
}

#[test]
fn ignore_io_ok_and_err() {
    crate::policy::ignore_io(Ok(()), "ok");
    crate::policy::ignore_io::<()>(Err(std::io::Error::other("boom")), "err");
}

#[cfg(unix)]
#[test]
fn own_process_group_sets_pgid() {
    crate::policy::own_process_group().expect("setpgid");
}

fn host_outcome(stdout: &str, stderr: &str, warning: Option<&str>) -> SandboxOutcome {
    SandboxOutcome {
        backend: Backend::Host,
        warning: warning.map(str::to_string),
        status: fake_status(0),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

#[test]
fn a_repeated_sandbox_warning_reaches_the_model_once() {
    let warning = "fallback warning seen once per process (test-only text)";
    let (first, _) = host_outcome("out", "", Some(warning)).display_content();
    let (second, _) = host_outcome("out", "", Some(warning)).display_content();
    assert!(first.ends_with(&format!("[sandbox] {warning}")), "{first}");
    assert_eq!(second, "out", "later outputs stay clean");
}

#[test]
fn display_content_cleans_terminal_noise() {
    let (shown, _) = host_outcome(
        "\x1b[32mok\x1b[0m 10%\rok 100%",
        "\x1b[31mwarn\x1b[0m",
        None,
    )
    .display_content();
    assert_eq!(shown, "ok 100%\n[stderr]\nwarn");
}

#[test]
fn warning_dedup_survives_a_poisoned_set() {
    let poisoned = std::thread::spawn(|| {
        let _guard = crate::policy::SEEN_WARNINGS.lock().expect("first lock");
        panic!("poison the warning set");
    })
    .join();
    assert!(poisoned.is_err());
    let (first, _) = host_outcome("x", "", Some("after-poison warning")).display_content();
    assert!(first.contains("[sandbox] after-poison warning"), "{first}");
}

#[test]
fn host_shell_name_is_the_shell_file_name() {
    let name = crate::host_shell_name();
    assert!(!name.is_empty());
    assert!(!name.contains(['/', '\\']), "{name}");
    #[cfg(not(windows))]
    assert_eq!(name, "bash");
    assert_eq!(
        crate::host::shell_file_name(r"C:\Program Files\Git\bin\bash.exe"),
        "bash.exe"
    );
    assert_eq!(crate::host::shell_file_name("/usr/bin/zsh"), "zsh");
    assert_eq!(crate::host::shell_file_name("cmd.exe"), "cmd.exe");
}

#[test]
fn pick_backend_prefers_bwrap_then_seatbelt_then_host() {
    assert_eq!(pick_backend(true, true), Backend::Bubblewrap);
    assert_eq!(pick_backend(false, true), Backend::Seatbelt);
    assert_eq!(pick_backend(false, false), Backend::Host);
    assert_eq!(backend_available(), workspace_backend() != Backend::Host);
    assert_eq!(
        crate::seatbelt::available(),
        cfg!(target_os = "macos") && Path::new(crate::seatbelt::SANDBOX_EXEC).is_file()
    );
}

#[test]
fn seatbelt_profile_allows_writes_only_where_listed() {
    let home = Path::new("/Users/me");
    let profile = crate::seatbelt::profile(Path::new("/Users/me/proj"), Some(home), true);
    assert!(profile.starts_with(
        "(version 1)
(allow default)
(deny file-write*)
"
    ));
    for rule in [
        r#"(subpath "/Users/me/proj")"#,
        r#"(subpath "/private/tmp")"#,
        r#"(subpath "/private/var/folders")"#,
        r#"(literal "/dev/null")"#,
        r#"(subpath "/Users/me/.cargo")"#,
        r#"(subpath "/Users/me/Library/Caches")"#,
    ] {
        assert!(
            profile.contains(rule),
            "missing {rule} in:
{profile}"
        );
    }
    // The home directory itself is never writable, and the network stays on.
    assert!(!profile.contains(r#"(subpath "/Users/me")"#), "{profile}");
    assert!(!profile.contains("network"), "{profile}");

    let no_home = crate::seatbelt::profile(Path::new("/p"), None, false);
    assert!(!no_home.contains(".cargo"), "{no_home}");
    assert!(
        no_home.ends_with(
            "(deny network*)
"
        ),
        "{no_home}"
    );
}

#[test]
fn seatbelt_profile_escapes_quotes_and_backslashes() {
    let profile = crate::seatbelt::profile(Path::new(r#"/p/a"b\c"#), None, true);
    assert!(profile.contains(r#"(subpath "/p/a\"b\\c")"#), "{profile}");
}

#[test]
fn workspace_on_seatbelt_wraps_bash_in_sandbox_exec() {
    let dir = tempfile::tempdir().unwrap();
    let req = SandboxRequest {
        command: "echo hi".into(),
        working_dir: dir.path().to_path_buf(),
        settings: SandboxSettings {
            mode: SandboxMode::Workspace,
            network: false,
            fallback: SandboxFallback::Deny,
        },
    };
    let prepared = prepare_with(&req, Backend::Seatbelt).expect("prepare");
    assert_eq!(prepared.backend, Backend::Seatbelt);
    assert_eq!(prepared.program, crate::seatbelt::SANDBOX_EXEC);
    assert!(prepared.warning.is_none());
    assert_eq!(prepared.args[0], "-p");
    assert!(prepared.args[1].contains("(deny network*)"));
    assert_eq!(prepared.args[2..], ["bash", "-c", "echo hi"]);
    // The canonical project path is what Seatbelt matches against.
    let cwd = std::fs::canonicalize(dir.path()).unwrap();
    assert_eq!(prepared.working_dir, cwd);
    let rule = crate::seatbelt::profile(&cwd, None, true);
    let first = rule.lines().nth(4).unwrap();
    assert!(prepared.args[1].contains(first), "{first}");
    assert!(prepared.env.iter().any(|(k, _)| k == crate::SCRATCH_ENV));

    let settings = SandboxSettings {
        mode: SandboxMode::Workspace,
        network: true,
        fallback: SandboxFallback::Allow,
    };
    assert_eq!(
        describe_backend_with(&settings, Backend::Seatbelt),
        "workspace (seatbelt, network on)"
    );
}
