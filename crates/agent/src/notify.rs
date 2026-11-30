//! Session notifications: Discord / Telegram, fire-and-forget from the agent loop.

use std::sync::Arc;

use whycodes_config::{NotifyConfig, NotifyEvent};
use whycodes_plugin::notify::{NotifyPayload, spawn_notify};

/// Shared notify config (cloned onto permission/question waiters).
pub type NotifyHandle = Arc<NotifyConfig>;

pub fn handle_from_config(cfg: &NotifyConfig) -> NotifyHandle {
    Arc::new(cfg.clone())
}

pub fn spawn_turn_done(cfg: &NotifyConfig, title: &str, body: &str, session_id: Option<&str>) {
    if !cfg.enabled_for(NotifyEvent::TurnDone) {
        return;
    }
    spawn_notify(
        cfg.clone(),
        NotifyPayload::turn_done(title, body, session_id.map(str::to_string)),
    );
}

pub fn spawn_need_input(cfg: &NotifyConfig, title: &str, body: &str, session_id: Option<&str>) {
    if !cfg.enabled_for(NotifyEvent::NeedInput) {
        return;
    }
    spawn_notify(
        cfg.clone(),
        NotifyPayload::need_input(title, body, session_id.map(str::to_string)),
    );
}

/// Permission asks answered with the Allow / Deny buttons of a Telegram
/// message (`notify.telegram_control`).
pub struct TelegramApprover(Arc<whycodes_plugin::remote::Control>);

impl TelegramApprover {
    /// `None` unless the config turns Telegram control on.
    pub fn from_config(
        cfg: &NotifyConfig,
        data_dir: &std::path::Path,
    ) -> Option<Arc<dyn crate::permission::RemoteApprover>> {
        let control = whycodes_plugin::remote::Control::from_config(cfg, data_dir)?;
        Some(Arc::new(Self::new(control)))
    }

    pub fn new(control: whycodes_plugin::remote::Control) -> Self {
        Self(Arc::new(control))
    }
}

impl crate::permission::RemoteApprover for TelegramApprover {
    fn answer<'a>(
        &'a self,
        title: &'a str,
        detail: &'a str,
    ) -> crate::permission::PermissionAskFuture<'a> {
        Box::pin(whycodes_plugin::remote::answer(
            Arc::clone(&self.0),
            title,
            detail,
        ))
    }
}

/// Permission / question waiters that actually block a human.
pub fn spawn_need_input_wait(cfg: &NotifyConfig, kind: &str, detail: &str) {
    let body = if detail.trim().is_empty() {
        kind.to_string()
    } else {
        let d = detail.trim();
        let short: String = d.chars().take(280).collect();
        if d.chars().count() > 280 {
            format!("{kind}\n{short}…")
        } else {
            format!("{kind}\n{short}")
        }
    };
    spawn_need_input(cfg, "Waiting for you", &body, None);
}

#[cfg(test)]
#[path = "notify_tests.rs"]
mod tests;
