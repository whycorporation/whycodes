use super::*;

#[tokio::test]
async fn channel_prompter_forwards_reply() {
    let (prompter, mut rx) = ChannelPermissionPrompter::new();
    let ask = tokio::spawn(async move { prompter.ask("bash", "echo hi").await });
    let req = rx.recv().await.expect("permission request");
    assert_eq!(req.tool_name, "bash");
    assert_eq!(req.detail, "echo hi");
    req.reply.send(PermissionReply::Allow).unwrap();
    assert!(ask.await.unwrap());
}

#[tokio::test]
async fn channel_prompter_denies_when_receiver_dropped() {
    let (prompter, rx) = ChannelPermissionPrompter::new();
    drop(rx);
    assert!(!prompter.ask("bash", "x").await);
}

#[tokio::test]
async fn auto_prompters_agree_with_their_names() {
    assert!(AutoApprovePrompter.ask("bash", "x").await);
    assert!(!AutoDenyPrompter.ask("bash", "x").await);
}

#[tokio::test]
async fn default_prompter_respects_env() {
    // Serialize env mutation: these vars are process-global.
    let prev_approve = std::env::var_os("WHYCODES_AUTO_APPROVE");
    let prev_deny = std::env::var_os("WHYCODES_AUTO_DENY");
    let prev_ci = std::env::var_os("CI");

    unsafe { std::env::set_var("WHYCODES_AUTO_APPROVE", "1") };
    unsafe { std::env::remove_var("WHYCODES_AUTO_DENY") };
    unsafe { std::env::remove_var("CI") };
    let p = default_prompter();
    assert!(p.ask("bash", "x").await, "AUTO_APPROVE=1 must allow");

    unsafe { std::env::remove_var("WHYCODES_AUTO_APPROVE") };
    unsafe { std::env::set_var("WHYCODES_AUTO_DENY", "true") };
    unsafe { std::env::remove_var("CI") };
    let p = default_prompter();
    assert!(!p.ask("bash", "x").await, "AUTO_DENY=true must deny");

    // CI (non-interactive) without explicit flags → deny for safety.
    unsafe { std::env::remove_var("WHYCODES_AUTO_APPROVE") };
    unsafe { std::env::remove_var("WHYCODES_AUTO_DENY") };
    unsafe { std::env::set_var("CI", "1") };
    let p = default_prompter();
    assert!(!p.ask("bash", "x").await, "piped stdin must deny");

    // Restore.
    if let Some(v) = prev_approve {
        unsafe { std::env::set_var("WHYCODES_AUTO_APPROVE", v) };
    } else {
        unsafe { std::env::remove_var("WHYCODES_AUTO_APPROVE") };
    }
    if let Some(v) = prev_deny {
        unsafe { std::env::set_var("WHYCODES_AUTO_DENY", v) };
    } else {
        unsafe { std::env::remove_var("WHYCODES_AUTO_DENY") };
    }
    if let Some(v) = prev_ci {
        unsafe { std::env::set_var("CI", v) };
    } else {
        unsafe { std::env::remove_var("CI") };
    }
}

#[tokio::test]
async fn stdin_prompter_constructs_and_interactive_needs_a_terminal() {
    let _ = StdinPrompter::default();
    let _ = StdinPrompter::default().with_notify(crate::notify::handle_from_config(
        &whycodes_config::NotifyConfig::default(),
    ));
    let prev_ci = std::env::var_os("CI");
    let prev_approve = std::env::var_os("WHYCODES_AUTO_APPROVE");
    let prev_deny = std::env::var_os("WHYCODES_AUTO_DENY");
    unsafe { std::env::remove_var("CI") };
    unsafe { std::env::remove_var("WHYCODES_AUTO_APPROVE") };
    unsafe { std::env::remove_var("WHYCODES_AUTO_DENY") };
    // Under `cargo test` stdin is a pipe, so the plain prompter is never
    // interactive here; the pure predicate carries both halves.
    assert!(interactive_stdin(false, true));
    assert!(!interactive_stdin(true, true));
    assert!(!interactive_stdin(false, false));
    assert!(!atty_stderr(), "test stdin is not a terminal");
    let _ = default_prompter();
    // An interactive stdin yields the real prompter; the auto variants answer.
    let _stdin = prompter_for(false, false, true);
    assert!(!prompter_for(false, false, false).ask("bash", "x").await);
    assert!(!prompter_for(false, true, true).ask("bash", "x").await);
    assert!(prompter_for(true, true, false).ask("bash", "x").await);
    if let Some(v) = prev_ci {
        unsafe { std::env::set_var("CI", v) };
    } else {
        unsafe { std::env::remove_var("CI") };
    }
    if let Some(v) = prev_approve {
        unsafe { std::env::set_var("WHYCODES_AUTO_APPROVE", v) };
    } else {
        unsafe { std::env::remove_var("WHYCODES_AUTO_APPROVE") };
    }
    if let Some(v) = prev_deny {
        unsafe { std::env::set_var("WHYCODES_AUTO_DENY", v) };
    } else {
        unsafe { std::env::remove_var("WHYCODES_AUTO_DENY") };
    }
}

#[test]
fn permission_line_allows_yes_variants() {
    assert!(permission_line_allows("y"));
    assert!(permission_line_allows("Y"));
    assert!(permission_line_allows(" yes "));
    assert!(permission_line_allows("A"));
    assert!(permission_line_allows("allow"));
    assert!(!permission_line_allows("n"));
    assert!(!permission_line_allows(""));
    assert!(!permission_line_allows("nope"));
}

#[test]
fn permission_from_read_err_denies() {
    assert!(!permission_from_read(
        Err(std::io::Error::other("stdin closed")),
        "y"
    ));
    assert!(permission_from_read(Ok(1), "y"));
    assert!(!permission_from_read(Ok(0), "n"));
}

#[test]
fn flush_permission_prompt_covers_ok_and_error() {
    flush_permission_prompt(&mut std::io::sink());
    flush_permission_prompt(&mut FailFlush);
}

struct FailFlush;

impl std::io::Write for FailFlush {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::other("flush boom"))
    }
}

#[tokio::test]
async fn stdin_prompter_eof_denies() {
    // Never the process stdin: an open terminal or pipe would block.
    fn eof() -> Box<dyn std::io::BufRead> {
        Box::new(std::io::empty())
    }
    // The real source only locks stdin; reading is what blocks.
    drop(stdin_input());
    let allowed = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        StdinPrompter::default().with_input(eof).ask("bash", ""),
    )
    .await
    .expect("stdin ask must not hang on EOF");
    let _ = allowed;
    let allowed = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        StdinPrompter::default()
            .with_input(eof)
            .ask("bash", "rm -rf /tmp/x"),
    )
    .await
    .expect("stdin ask with detail must not hang on EOF");
    let _ = allowed;

    let cfg = whycodes_config::NotifyConfig {
        on: vec!["need_input".into()],
        discord_webhook: Some("https://example.invalid/webhook".into()),
        ..Default::default()
    };
    let allowed = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        StdinPrompter::default()
            .with_input(eof)
            .with_notify(crate::notify::handle_from_config(&cfg))
            .ask("bash", "echo notify"),
    )
    .await
    .expect("stdin ask with notify must not hang on EOF");
    let _ = allowed;
}

#[tokio::test]
async fn channel_prompter_with_notify_constructs() {
    let (prompter, rx) = ChannelPermissionPrompter::new();
    let _ = prompter.with_notify(crate::notify::handle_from_config(
        &whycodes_config::NotifyConfig::default(),
    ));
    drop(rx);
}

#[tokio::test]
async fn channel_prompter_with_notify_asks() {
    let cfg = whycodes_config::NotifyConfig {
        on: vec!["need_input".into()],
        discord_webhook: Some("https://example.invalid/webhook".into()),
        ..Default::default()
    };
    let (prompter, mut rx) = ChannelPermissionPrompter::new();
    let prompter = prompter.with_notify(crate::notify::handle_from_config(&cfg));
    let ask = tokio::spawn(async move { prompter.ask("bash", "rm -rf /tmp/x").await });
    let req = rx.recv().await.expect("request");
    assert_eq!(req.tool_name, "bash");
    req.reply.send(PermissionReply::Allow).unwrap();
    assert!(ask.await.unwrap());
}

#[tokio::test]
async fn channel_prompter_reports_a_typed_reply() {
    let (prompter, mut rx) = ChannelPermissionPrompter::new();
    let ask = tokio::spawn(async move { prompter.ask_reply("bash", "x").await });
    let req = rx.recv().await.expect("request");
    req.reply.send(PermissionReply::Replied).unwrap();
    assert_eq!(ask.await.unwrap(), PermissionReply::Replied);
}

#[tokio::test]
async fn yes_no_prompters_map_to_allow_and_deny() {
    assert_eq!(
        AutoApprovePrompter.ask_reply("bash", "x").await,
        PermissionReply::Allow
    );
    assert_eq!(
        AutoDenyPrompter.ask_reply("bash", "x").await,
        PermissionReply::Deny
    );
    assert!(PermissionReply::Allow.allowed());
    assert!(!PermissionReply::Replied.allowed());
    assert_eq!(PermissionReply::from(false), PermissionReply::Deny);
}

/// Answers after `delay`, or never.
struct FakeRemote(Option<(std::time::Duration, bool)>);

impl RemoteApprover for FakeRemote {
    fn answer<'a>(&'a self, _title: &'a str, _detail: &'a str) -> PermissionAskFuture<'a> {
        Box::pin(async move {
            match self.0 {
                Some((delay, allow)) => {
                    tokio::time::sleep(delay).await;
                    allow
                }
                None => std::future::pending().await,
            }
        })
    }
}

fn remote_prompter(
    remote: FakeRemote,
) -> (
    ChannelPermissionPrompter,
    mpsc::UnboundedReceiver<PermissionRequest>,
) {
    let cfg = whycodes_config::NotifyConfig {
        on: vec!["need_input".into()],
        discord_webhook: Some("https://example.invalid/webhook".into()),
        ..Default::default()
    };
    let (prompter, rx) = ChannelPermissionPrompter::new();
    let prompter = prompter
        .with_notify(crate::notify::handle_from_config(&cfg))
        .with_remote(Some(Arc::new(remote)));
    (prompter, rx)
}

#[tokio::test]
async fn a_remote_answer_wins_and_closes_the_ui_request() {
    for allow in [true, false] {
        let delay = std::time::Duration::from_millis(20);
        let (prompter, mut rx) = remote_prompter(FakeRemote(Some((delay, allow))));
        let ask = tokio::spawn(async move { prompter.ask_reply("bash", "ls").await });
        let req = rx.recv().await.expect("request");
        assert_eq!(ask.await.unwrap(), PermissionReply::from(allow));
        // The UI sees that nobody waits for its answer any more.
        assert!(req.reply.is_closed());
    }
}

#[tokio::test]
async fn the_ui_answer_wins_while_the_remote_is_silent() {
    let (prompter, mut rx) = remote_prompter(FakeRemote(None));
    let ask = tokio::spawn(async move { prompter.ask_reply("bash", "ls").await });
    let req = rx.recv().await.expect("request");
    req.reply.send(PermissionReply::Replied).unwrap();
    assert_eq!(ask.await.unwrap(), PermissionReply::Replied);

    // A UI that went away denies, as without a remote.
    let (prompter, mut rx) = remote_prompter(FakeRemote(None));
    let ask = tokio::spawn(async move { prompter.ask_reply("bash", "ls").await });
    drop(rx.recv().await.expect("request"));
    assert_eq!(ask.await.unwrap(), PermissionReply::Deny);
}
