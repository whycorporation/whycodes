use super::*;

#[test]
fn spawn_is_noop_when_off() {
    let cfg = NotifyConfig::default();
    spawn_turn_done(&cfg, "t", "b", Some("abc"));
    spawn_need_input_wait(&cfg, "permission", "bash rm");
    let mut on = cfg;
    on.on = vec!["need_input".into(), "turn_done".into()];
    spawn_need_input_wait(&on, "question", "");
    spawn_need_input_wait(&on, "permission", &"x".repeat(400));
    spawn_need_input_wait(&on, "permission", "short");
    spawn_turn_done(&on, "t", "b", None);
    spawn_need_input(&on, "t", "b", Some("sid"));
    let _ = handle_from_config(&on);
}

#[tokio::test]
async fn spawn_fires_when_channel_configured() {
    let on = NotifyConfig {
        on: vec!["need_input".into(), "turn_done".into()],
        discord_webhook: Some("https://example.invalid/webhook".into()),
        ..Default::default()
    };
    spawn_turn_done(&on, "done", "body", Some("abc"));
    spawn_need_input(&on, "need", "body", None);
    spawn_need_input_wait(&on, "permission", "bash rm");
    spawn_need_input_wait(&on, "question", "");
    spawn_need_input_wait(&on, "permission", &"x".repeat(400));
}

#[tokio::test]
async fn telegram_approver_exists_only_with_control_on_and_waits_when_unreachable() {
    use crate::permission::RemoteApprover;
    let dir = std::path::Path::new("data");
    let mut cfg = NotifyConfig {
        telegram_bot_token: Some("bot:token".into()),
        telegram_chat_id: Some("42".into()),
        ..Default::default()
    };
    assert!(TelegramApprover::from_config(&cfg, dir).is_none());
    cfg.telegram_control = Some(true);
    assert!(TelegramApprover::from_config(&cfg, dir).is_some());

    // Nothing listens on the port: the prompt cannot be sent, so the
    // approver never answers and the terminal keeps the ask.
    let control =
        whycodes_plugin::remote::Control::new("http://127.0.0.1:1", "bot:token", "42", dir);
    let approver = TelegramApprover::new(control);
    let waited = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        approver.answer("Permission", "x"),
    )
    .await;
    assert!(waited.is_err());
}
