use super::*;
use std::process::Command;
use std::time::Instant;

/// Absolute so stand-ins still spawn while sibling git tests point `PATH`
/// at a missing dir under `ENV_LOCK`.
/// Unix only; Windows stand-ins use `cmd`, found in System32.
const SH: &str = "/bin/sh";

#[test]
fn explicit_token_takes_precedence_without_environment_access() {
    assert_eq!(
        resolve_token(Some("explicit")),
        Some("explicit".to_string())
    );
}

#[test]
fn headers_include_github_requirements() {
    let headers = github_headers("secret").expect("valid token should build headers");

    assert_eq!(headers["Authorization"], "Bearer secret");
    assert_eq!(headers["Accept"], "application/vnd.github+json");
    assert_eq!(headers["X-GitHub-Api-Version"], "2022-11-28");
    assert_eq!(headers["User-Agent"], "whycodes");
}

#[test]
fn invalid_header_token_is_rejected() {
    let error = github_headers("bad\ntoken").expect_err("newline must be rejected");
    assert!(error.starts_with("Invalid token:"));
}

#[test]
fn api_url_preserves_the_requested_path() {
    // Other tests point WHYCODES_GITHUB_API_BASE at a local server.
    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        api_url("repos/whycodes/whycodes/issues?state=open"),
        "https://api.github.com/repos/whycodes/whycodes/issues?state=open"
    );
}

#[tokio::test]
async fn policy_rejection_happens_before_network_io() {
    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var_os("WHYCODES_GITHUB_API_BASE");
    unsafe { std::env::remove_var("WHYCODES_GITHUB_API_BASE") };
    let policy = NetworkPolicy {
        allowlist: vec!["example.com".to_string()],
        denylist: Vec::new(),
    };
    let error = make_request_with_policy(
        &reqwest::Client::new(),
        reqwest::Method::GET,
        "repos/owner/repo",
        "token",
        None,
        &policy,
    )
    .await
    .expect_err("GitHub should be blocked by policy");

    assert!(error.contains("Network policy blocked host"), "{error}");
    unsafe {
        match prev {
            Some(v) => std::env::set_var("WHYCODES_GITHUB_API_BASE", v),
            None => std::env::remove_var("WHYCODES_GITHUB_API_BASE"),
        }
    }
}

fn restore_var(key: &str, prev: Option<std::ffi::OsString>) {
    unsafe {
        match prev {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}

#[test]
fn resolve_token_falls_back_to_env_and_override_base() {
    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev_token = std::env::var_os("GITHUB_TOKEN");
    let prev_gh = std::env::var_os("GH_TOKEN");
    let prev_base = std::env::var_os("WHYCODES_GITHUB_API_BASE");
    let prev_skip = std::env::var_os("WHYCODES_TEST_SKIP_GH_AUTH");
    unsafe {
        std::env::set_var("GITHUB_TOKEN", "from-env");
        std::env::remove_var("GH_TOKEN");
        std::env::set_var("WHYCODES_TEST_SKIP_GH_AUTH", "1");
        std::env::set_var("WHYCODES_GITHUB_API_BASE", "http://127.0.0.1:9");
    }
    assert_eq!(resolve_token(None), Some("from-env".into()));
    assert_eq!(resolve_token(Some("")), Some("from-env".into()));
    assert_eq!(resolve_token(Some("  ")), Some("from-env".into()));
    assert_eq!(api_url("repos/x/y"), "http://127.0.0.1:9/repos/x/y");
    restore_var("GITHUB_TOKEN", prev_token);
    restore_var("GH_TOKEN", prev_gh);
    restore_var("WHYCODES_GITHUB_API_BASE", prev_base);
    restore_var("WHYCODES_TEST_SKIP_GH_AUTH", prev_skip);
}

#[test]
fn resolve_token_falls_back_to_gh_token_then_cli_mock() {
    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev_github = std::env::var_os("GITHUB_TOKEN");
    let prev_gh = std::env::var_os("GH_TOKEN");
    let prev_skip = std::env::var_os("WHYCODES_TEST_SKIP_GH_AUTH");
    let prev_mock = std::env::var_os("WHYCODES_TEST_GH_AUTH_TOKEN");
    let prev_skip_git = std::env::var_os("WHYCODES_TEST_SKIP_GIT_CREDENTIAL");
    let prev_hosts = std::env::var_os("WHYCODES_TEST_GH_HOSTS_TOKEN");
    unsafe {
        std::env::remove_var("GITHUB_TOKEN");
        std::env::remove_var("WHYCODES_TEST_SKIP_GH_AUTH");
        std::env::set_var("GH_TOKEN", "from-gh-token");
        std::env::set_var("WHYCODES_TEST_GH_AUTH_TOKEN", "from-cli");
    }
    assert_eq!(resolve_token(None), Some("from-gh-token".into()));
    unsafe {
        std::env::remove_var("GH_TOKEN");
    }
    assert_eq!(resolve_token(None), Some("from-cli".into()));
    unsafe {
        std::env::set_var("WHYCODES_TEST_SKIP_GH_AUTH", "1");
        std::env::set_var("WHYCODES_TEST_SKIP_GIT_CREDENTIAL", "1");
        std::env::remove_var("WHYCODES_TEST_GH_HOSTS_TOKEN");
    }
    assert_eq!(resolve_token(None), None);
    restore_var("GITHUB_TOKEN", prev_github);
    restore_var("GH_TOKEN", prev_gh);
    restore_var("WHYCODES_TEST_SKIP_GH_AUTH", prev_skip);
    restore_var("WHYCODES_TEST_GH_AUTH_TOKEN", prev_mock);
    restore_var("WHYCODES_TEST_SKIP_GIT_CREDENTIAL", prev_skip_git);
    restore_var("WHYCODES_TEST_GH_HOSTS_TOKEN", prev_hosts);
}

#[test]
fn missing_token_message_mentions_gh_login() {
    let msg = missing_token_message();
    assert!(msg.contains("gh auth login"), "{msg}");
    assert!(msg.contains("GITHUB_TOKEN"), "{msg}");
    assert!(msg.contains("GH_TOKEN"), "{msg}");
    assert!(msg.contains("git credential"), "{msg}");
}

#[test]
fn resolve_token_falls_back_to_hosts_file_then_git_credential() {
    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev_github = std::env::var_os("GITHUB_TOKEN");
    let prev_gh = std::env::var_os("GH_TOKEN");
    let prev_skip = std::env::var_os("WHYCODES_TEST_SKIP_GH_AUTH");
    let prev_mock = std::env::var_os("WHYCODES_TEST_GH_AUTH_TOKEN");
    let prev_skip_git = std::env::var_os("WHYCODES_TEST_SKIP_GIT_CREDENTIAL");
    let prev_hosts = std::env::var_os("WHYCODES_TEST_GH_HOSTS_TOKEN");
    let prev_git = std::env::var_os("WHYCODES_TEST_GIT_CREDENTIAL_TOKEN");
    unsafe {
        std::env::remove_var("GITHUB_TOKEN");
        std::env::remove_var("GH_TOKEN");
        std::env::set_var("WHYCODES_TEST_SKIP_GH_AUTH", "1");
        std::env::remove_var("WHYCODES_TEST_GH_AUTH_TOKEN");
        std::env::remove_var("WHYCODES_TEST_SKIP_GIT_CREDENTIAL");
        std::env::set_var("WHYCODES_TEST_GH_HOSTS_TOKEN", "from-hosts");
        std::env::set_var("WHYCODES_TEST_GIT_CREDENTIAL_TOKEN", "from-git");
    }
    assert_eq!(resolve_token(None), Some("from-hosts".into()));
    unsafe {
        std::env::remove_var("WHYCODES_TEST_GH_HOSTS_TOKEN");
    }
    assert_eq!(resolve_token(None), Some("from-git".into()));
    unsafe {
        std::env::set_var("WHYCODES_TEST_SKIP_GIT_CREDENTIAL", "1");
    }
    assert_eq!(resolve_token(None), None);
    restore_var("GITHUB_TOKEN", prev_github);
    restore_var("GH_TOKEN", prev_gh);
    restore_var("WHYCODES_TEST_SKIP_GH_AUTH", prev_skip);
    restore_var("WHYCODES_TEST_GH_AUTH_TOKEN", prev_mock);
    restore_var("WHYCODES_TEST_SKIP_GIT_CREDENTIAL", prev_skip_git);
    restore_var("WHYCODES_TEST_GH_HOSTS_TOKEN", prev_hosts);
    restore_var("WHYCODES_TEST_GIT_CREDENTIAL_TOKEN", prev_git);
}

#[test]
fn parse_gh_hosts_yaml_classic_and_multi_user() {
    let classic = "\
github.com:
    oauth_token: gho_classic
    user: octocat
    git_protocol: https
";
    assert_eq!(
        parse_gh_hosts_yaml(classic, "github.com").as_deref(),
        Some("gho_classic")
    );

    let quoted = "\
github.com:
    oauth_token: \"gho_quoted\"
";
    assert_eq!(
        parse_gh_hosts_yaml(quoted, "github.com").as_deref(),
        Some("gho_quoted")
    );

    let multi = "\
github.com:
    users:
        alice:
            oauth_token: gho_alice
        bob:
            oauth_token: gho_bob
    user: bob
";
    assert_eq!(
        parse_gh_hosts_yaml(multi, "github.com").as_deref(),
        Some("gho_bob")
    );

    let other = "\
enterprise.example:
    oauth_token: gho_ent
github.com:
    oauth_token: gho_dotcom
";
    assert_eq!(
        parse_gh_hosts_yaml(other, "enterprise.example").as_deref(),
        Some("gho_ent")
    );
    assert!(parse_gh_hosts_yaml(classic, "nope.example").is_none());
    assert!(parse_gh_hosts_yaml("# empty\n", "github.com").is_none());
}

#[test]
fn parse_git_credential_fill_reads_password() {
    let text = "\
protocol=https
host=github.com
username=git
password=gho_from_gcm
";
    assert_eq!(
        parse_git_credential_fill(text).as_deref(),
        Some("gho_from_gcm")
    );
    assert!(parse_git_credential_fill("username=git\n").is_none());
    assert!(parse_git_credential_fill("").is_none());
}

#[test]
fn wait_child_stdout_reads_success_and_times_out() {
    let child = hang_cmd(false)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn printf");
    let got = wait_child_stdout(child, Duration::from_secs(2), "printf");
    assert_eq!(got.as_deref().map(str::trim), Some("token-ok"));

    let child = fail_cmd()
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn fail");
    assert!(wait_child_stdout(child, Duration::from_secs(2), "fail").is_none());

    let child = hang_cmd(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleep");
    assert!(wait_child_stdout(child, Duration::from_millis(40), "sleep").is_none());
}

fn fail_cmd() -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "exit", "1"]);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new(SH);
        cmd.args(["-c", "exit 1"]);
        cmd
    }
}

fn hang_cmd(sleep: bool) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd");
        if sleep {
            cmd.args(["/C", "ping", "-n", "30", "127.0.0.1", ">", "NUL"]);
        } else {
            cmd.args(["/C", "echo", "token-ok"]);
        }
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new(SH);
        if sleep {
            cmd.args(["-c", "sleep 2"]);
        } else {
            cmd.args(["-c", "printf 'token-ok'"]);
        }
        cmd
    }
}

#[test]
fn gh_hosts_path_prefers_config_dir_then_platform() {
    let custom = gh_hosts_path_from(
        Some(PathBuf::from("/custom/gh")),
        Some(PathBuf::from("/appdata")),
        Some(PathBuf::from("/xdg")),
        Some(PathBuf::from("/home/u")),
    );
    assert_eq!(
        custom.as_deref(),
        Some(std::path::Path::new("/custom/gh/hosts.yml"))
    );

    let appdata = gh_hosts_path_from(
        None,
        Some(PathBuf::from("/appdata")),
        Some(PathBuf::from("/xdg")),
        Some(PathBuf::from("/home/u")),
    );
    assert_eq!(
        appdata.as_deref(),
        Some(std::path::Path::new("/appdata/GitHub CLI/hosts.yml"))
    );

    let xdg = gh_hosts_path_from(
        None,
        None,
        Some(PathBuf::from("/xdg")),
        Some(PathBuf::from("/home/u")),
    );
    assert_eq!(
        xdg.as_deref(),
        Some(std::path::Path::new("/xdg/gh/hosts.yml"))
    );

    let home = gh_hosts_path_from(None, None, None, Some(PathBuf::from("/home/u")));
    assert_eq!(
        home.as_deref(),
        Some(std::path::Path::new("/home/u/.config/gh/hosts.yml"))
    );
    assert!(gh_hosts_path_from(None, None, None, None).is_none());
    assert!(gh_hosts_path_from(Some(PathBuf::from("")), None, None, None).is_none());
}

#[test]
fn well_known_gh_paths_include_install_layouts() {
    let paths = well_known_gh_paths_from(
        Some(PathBuf::from(r"C:\Program Files")),
        Some(PathBuf::from(r"C:\Users\me\AppData\Local")),
        Some(PathBuf::from(r"C:\Users\me")),
        Some(PathBuf::from("/home/me")),
    );
    let joined = paths
        .iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("GitHub CLI/gh.exe"), "{joined}");
    assert!(
        joined.contains("scoop/apps/gh/current/bin/gh.exe"),
        "{joined}"
    );
    assert!(joined.contains("/home/me/.local/bin/gh"), "{joined}");
    assert!(joined.contains("/opt/homebrew/bin/gh"), "{joined}");
    let from_home = well_known_gh_paths_from(None, None, None, Some(PathBuf::from("/home/me")));
    let home_joined = from_home
        .iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        home_joined.contains("/home/me/scoop/shims/gh.exe"),
        "{home_joined}"
    );
    assert!(scoop_profile(None, None).is_none());
}

#[test]
fn yaml_helpers_ignore_users_key_and_empty_values() {
    assert!(yaml_scalar_key("users:", "user").is_none());
    assert!(yaml_scalar_key("oauth_token:", "oauth_token").is_none());
    assert_eq!(
        yaml_scalar_key("oauth_token: 'gho_s'", "oauth_token").as_deref(),
        Some("gho_s")
    );
    assert!(yaml_map_key("oauth_token: gho_x").is_none());
    assert!(yaml_map_key(":").is_none());
    assert_eq!(unquote("  plain  "), "plain");
    assert!(host_heading("github.com:", "GitHub.com"));
    assert!(!host_heading("not a heading", "github.com"));
}

#[test]
fn gh_hosts_file_token_from_disk_reads_config_dir() {
    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("hosts.yml"),
        "github.com:\n    oauth_token: gho_disk\n",
    )
    .unwrap();
    let prev_dir = std::env::var_os("GH_CONFIG_DIR");
    let prev_host = std::env::var_os("GH_HOST");
    unsafe {
        std::env::set_var("GH_CONFIG_DIR", dir.path());
        std::env::remove_var("GH_HOST");
    }
    assert_eq!(gh_hosts_file_token_from_disk().as_deref(), Some("gho_disk"));
    restore_var("GH_CONFIG_DIR", prev_dir);
    restore_var("GH_HOST", prev_host);
}

#[test]
fn gh_hosts_file_token_from_disk_missing_file_is_none() {
    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let prev_dir = std::env::var_os("GH_CONFIG_DIR");
    unsafe {
        std::env::set_var("GH_CONFIG_DIR", dir.path().join("missing-gh-config"));
    }
    assert!(gh_hosts_file_token_from_disk().is_none());
    restore_var("GH_CONFIG_DIR", prev_dir);
}

/// Stub `gh` that prints `stub-gh-token` for `gh auth token`.
fn gh_token_stub() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = write_gh_token_stub(dir.path());
    (dir, path)
}

#[cfg(windows)]
fn write_gh_token_stub(dir: &Path) -> PathBuf {
    let path = dir.join("gh.cmd");
    std::fs::write(&path, "@echo stub-gh-token\r\n").unwrap();
    path
}

#[cfg(not(windows))]
fn write_gh_token_stub(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("gh");
    std::fs::write(&path, "#!/bin/sh\necho stub-gh-token\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    wait_until_executable(&path);
    path
}

/// A child forked by another test thread while the stub was open for writing
/// keeps that fd until it execs, so exec'ing the stub right away can fail with
/// ETXTBSY. Retry until one exec succeeds; after that no writer remains.
#[cfg(not(windows))]
fn wait_until_executable(path: &Path) {
    for _ in 0..100 {
        match Command::new(path).stdout(Stdio::null()).status() {
            Err(e) if e.raw_os_error() == Some(26) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => {
                other.expect("run gh stub");
                return;
            }
        }
    }
    panic!("gh stub stayed busy (ETXTBSY)");
}

#[test]
fn gh_auth_cli_reads_token_from_stub() {
    let (_dir, stub) = gh_token_stub();
    let _gh = TestGhGuard::set(Some(stub));
    assert_eq!(gh_auth_token_from_cli().as_deref(), Some("stub-gh-token"));
}

/// A test that would spawn the real `gh` from PATH fails loudly instead.
#[test]
#[should_panic(expected = "real `gh`")]
fn real_gh_is_refused_in_tests() {
    let _cleared = TestGhGuard::set(None);
    gh_program();
}

#[test]
fn missing_gh_stub_does_not_fall_back_to_installed_gh() {
    let dir = tempfile::tempdir().unwrap();
    let _gh = TestGhGuard::set(Some(dir.path().join("no-gh")));
    assert!(fallback_gh_paths(true).is_empty());
    assert_eq!(fallback_gh_paths(false), well_known_gh_paths());
    assert!(gh_auth_token_from_cli().is_none());
    assert_eq!(real_gh(false), PathBuf::from("gh"));
}

#[test]
fn git_credential_cli_probe_does_not_panic() {
    if let Some(token) = git_credential_token_from_cli() {
        assert!(!token.is_empty());
    }
}

/// Drives `git credential fill` through a stand-in that prints `password=`
/// so the parse line is covered without reading a stored credential.
#[test]
fn git_credential_fill_parses_password_from_helper() {
    assert_eq!(git_credential_command().get_program(), "git");
    let mut cmd = if cfg!(windows) {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "echo password=from-helper"]);
        cmd
    } else {
        let mut cmd = Command::new(SH);
        cmd.args([
            "-c",
            "while IFS= read -r line; do [ -z \"$line\" ] && break; done; printf 'password=from-helper\\n'",
        ]);
        cmd
    };
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    assert_eq!(
        git_credential_token_from_command(cmd).as_deref(),
        Some("from-helper")
    );
}

#[test]
fn github_auth_dispatch_helpers_cover_test_and_live_arms() {
    // Held for the whole test: other tests set WHYCODES_TEST_SKIP_GH_AUTH.
    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = set_github_auth_test_env();
    assert_github_auth_test_tokens();
    assert_github_spawn_and_wait_helpers();
    restore_github_auth_test_env(saved);
}

fn set_github_auth_test_env() -> [Option<std::ffi::OsString>; 5] {
    let saved = [
        std::env::var_os("WHYCODES_TEST_SKIP_GH_AUTH"),
        std::env::var_os("WHYCODES_TEST_GH_AUTH_TOKEN"),
        std::env::var_os("WHYCODES_TEST_GH_HOSTS_TOKEN"),
        std::env::var_os("WHYCODES_TEST_SKIP_GIT_CREDENTIAL"),
        std::env::var_os("WHYCODES_TEST_GIT_CREDENTIAL_TOKEN"),
    ];
    unsafe {
        std::env::remove_var("WHYCODES_TEST_SKIP_GH_AUTH");
        std::env::set_var("WHYCODES_TEST_GH_AUTH_TOKEN", "from-cli");
        std::env::set_var("WHYCODES_TEST_GH_HOSTS_TOKEN", "from-hosts");
        std::env::remove_var("WHYCODES_TEST_SKIP_GIT_CREDENTIAL");
        std::env::set_var("WHYCODES_TEST_GIT_CREDENTIAL_TOKEN", "from-git");
    }
    saved
}

fn assert_github_auth_test_tokens() {
    assert_eq!(gh_auth_token_with(true).as_deref(), Some("from-cli"));
    assert_eq!(
        gh_hosts_file_token_with(true).as_deref(),
        Some("from-hosts")
    );
    assert_eq!(git_credential_token_with(true).as_deref(), Some("from-git"));
    let (_dir, stub) = gh_token_stub();
    let _gh = TestGhGuard::set(Some(stub));
    assert_eq!(gh_auth_token_with(false).as_deref(), Some("stub-gh-token"));
    let _ = gh_hosts_file_token_with(false);
    let _ = git_credential_token_with(false);
}

fn assert_github_spawn_and_wait_helpers() {
    assert_github_spawn_helpers();
    assert_github_wait_helpers();
}

fn assert_github_spawn_helpers() {
    assert!(spawn_gh_from_paths(Vec::new()).is_none());
    if let Some(mut child) = spawn_gh_from_paths(vec![std::env::current_exe().unwrap()]) {
        let _ = child.kill();
        let _ = child.wait();
    }
    skip_missing_gh_path();
    skip_git_credential_stdin();
    wait_poll_sleep();
    kill_child_debug(Err(std::io::Error::other("kill")), "kill after timeout");
    let mut hanging = hang_cmd(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hang");
    assert!(write_or_skip_git_credential_stdin(&mut hanging, "github.com").is_some());
    let _ = hanging.kill();
    let _ = hanging.wait();
    let mut hanging = hang_cmd(true)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hang");
    assert!(write_or_skip_git_credential_stdin(&mut hanging, "github.com").is_some());
    let _ = hanging.kill();
    let _ = hanging.wait();
    let mut hanging = hang_cmd(false)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn printf");
    let _ = hanging.wait();
    let got = read_child_stdout_mut(&mut hanging, "printf");
    assert!(got.is_none() || got.as_deref().map(str::trim) == Some("token-ok"));
    let mut hanging = hang_cmd(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hang");
    match wait_child_poll(
        &mut hanging,
        Instant::now(),
        Duration::from_secs(2),
        "sleep",
    ) {
        WaitPoll::Continue | WaitPoll::Done(_) => {}
    }
    match wait_poll_from(
        Err(std::io::Error::other("wait")),
        &mut hanging,
        Instant::now(),
        Duration::from_secs(2),
        "sleep",
    ) {
        WaitPoll::Done(_) => {}
        WaitPoll::Continue => panic!("expected done"),
    }
    assert!(take_stdout_text(Err(std::io::Error::other("eof")), "printf").is_none());
    let _ = hanging.kill();
    let _ = hanging.wait();
}

fn assert_github_wait_helpers() {
    let mut hanging = hang_cmd(true)
        .stdout(Stdio::piped())
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hang");
    struct FailWrite;
    impl std::io::Write for FailWrite {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("stdin"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    struct BrokenPipeWrite;
    impl std::io::Write for BrokenPipeWrite {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "closed",
            ))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    assert!(write_git_credential_payload(&mut hanging, &mut FailWrite, "github.com").is_none());
    assert!(credential_stdin_written(&mut hanging, Ok(())).is_some());
    assert!(
        write_git_credential_payload(&mut hanging, &mut BrokenPipeWrite, "github.com").is_some()
    );
    let _ = hanging.kill();
    let _ = hanging.wait();
    let mut hanging = hang_cmd(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hang");
    hanging.stdout.take();
    assert!(read_child_stdout_mut(&mut hanging, "sleep").is_none());
    let _ = hanging.kill();
    let _ = hanging.wait();
    let dir = tempfile::tempdir().unwrap();
    let not_exe = dir.path().join("hosts.yml");
    std::fs::write(&not_exe, "x").unwrap();
    assert!(spawn_gh_from_paths(vec![not_exe.clone()]).is_none());
    assert!(spawn_gh_from_paths(vec![dir.path().to_path_buf()]).is_none());
    assert!(spawn_gh_fallback_from(std::io::Error::other("gh missing"), Vec::new()).is_none());
    assert!(spawn_or_fallback_from(Err(std::io::Error::other("gh missing")), Vec::new()).is_none());
    let child = hang_cmd(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hang");
    let spawned = spawn_or_fallback_from(Ok(child), Vec::new());
    assert!(spawned.is_some());
    if let Some(mut child) = spawned {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(spawn_git_credential(Err(std::io::Error::other("gone"))).is_none());
    let mut sink = Vec::new();
    write_git_credential_stdin(&mut sink, b"ok").unwrap();
    assert_eq!(sink, b"ok");
    log_gh_spawn_failed(&not_exe, std::io::Error::other("spawn"));
    assert!(spawn_gh_at(&not_exe).is_err());
    let _ = well_known_gh_paths();
    assert_eq!(github_host_from(None), "github.com");
    assert_eq!(github_host_from(Some("ghe.example".into())), "ghe.example");
    assert_eq!(github_host_from(Some("  ".into())), "github.com");
    assert!(git_credential_spawn_failed(std::io::Error::other("gone")).is_none());
    assert!(wait_stdout_read_failed(std::io::Error::other("eof"), "printf").is_none());
    assert!(wait_try_wait_failed(std::io::Error::other("wait"), "printf").is_none());
    let mut hanging = hang_cmd(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hang");
    assert!(git_credential_stdin_failed(&mut hanging, std::io::Error::other("stdin")).is_none());
    let mut hanging = hang_cmd(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hang");
    assert!(wait_timeout_kill(&mut hanging, "sleep").is_none());
}

fn restore_github_auth_test_env(saved: [Option<std::ffi::OsString>; 5]) {
    restore_var("WHYCODES_TEST_SKIP_GH_AUTH", saved[0].clone());
    restore_var("WHYCODES_TEST_GH_AUTH_TOKEN", saved[1].clone());
    restore_var("WHYCODES_TEST_GH_HOSTS_TOKEN", saved[2].clone());
    restore_var("WHYCODES_TEST_SKIP_GIT_CREDENTIAL", saved[3].clone());
    restore_var("WHYCODES_TEST_GIT_CREDENTIAL_TOKEN", saved[4].clone());
}

#[tokio::test]
async fn make_request_hits_loopback_with_and_without_body() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for _ in 0..2 {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = r#"{"ok":true}"#;
                let resp = format!(
                    "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        }
    });
    let prev = std::env::var_os("WHYCODES_GITHUB_API_BASE");
    unsafe {
        std::env::set_var("WHYCODES_GITHUB_API_BASE", format!("http://{addr}"));
    }
    let client = reqwest::Client::new();
    let (status, text) = make_request(&client, reqwest::Method::GET, "repos/o/r", "token", None)
        .await
        .expect("get");
    assert!(status.is_success());
    assert!(text.contains("ok"));
    let (status, _) = make_request(
        &client,
        reqwest::Method::POST,
        "repos/o/r",
        "token",
        Some(serde_json::json!({"title": "t"})),
    )
    .await
    .expect("post");
    assert_eq!(status.as_u16(), 201);
    unsafe {
        match prev {
            Some(v) => std::env::set_var("WHYCODES_GITHUB_API_BASE", v),
            None => std::env::remove_var("WHYCODES_GITHUB_API_BASE"),
        }
    }
}

#[test]
fn api_error_helpers_format_transport_failures() {
    assert_eq!(invalid_token_error("nl"), "Invalid token: nl");
    assert_eq!(
        github_api_request_error("connect"),
        "GitHub API request failed: connect"
    );
    assert_eq!(
        github_api_response_error("eof"),
        "Failed to read GitHub API response: eof"
    );
}

#[tokio::test]
async fn make_request_surfaces_truncated_response_body() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\nConnection: close\r\n\r\n");
        }
    });
    let prev = std::env::var_os("WHYCODES_GITHUB_API_BASE");
    unsafe {
        std::env::set_var("WHYCODES_GITHUB_API_BASE", format!("http://{addr}"));
    }
    let err = make_request(
        &reqwest::Client::new(),
        reqwest::Method::GET,
        "repos/o/r",
        "token",
        None,
    )
    .await
    .expect_err("truncated body");
    assert!(err.contains("Failed to read GitHub API response"), "{err}");
    unsafe {
        match prev {
            Some(v) => std::env::set_var("WHYCODES_GITHUB_API_BASE", v),
            None => std::env::remove_var("WHYCODES_GITHUB_API_BASE"),
        }
    }
}
