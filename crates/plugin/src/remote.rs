//! Answer a permission prompt from Telegram.
//!
//! The prompt goes to the configured chat with Allow / Deny buttons. While it
//! waits, the bot's callback updates are polled (short polls, so several
//! sessions and processes can share one bot) and every answer is written to
//! `<data dir>/telegram-control/<nonce>`. Whoever polled, the session that
//! owns the nonce reads its answer from that file.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use whycodes_config::NotifyConfig;

use crate::notify::{TELEGRAM_API_BASE, err_string, telegram_method_url, truncate_chars};

/// Where and how to ask.
#[derive(Debug, Clone)]
pub struct Control {
    base: String,
    token: String,
    chat: String,
    dir: PathBuf,
    timeout: Duration,
    poll_every: Duration,
}

impl Control {
    /// `None` unless `notify.telegram_control` is on with a complete pair.
    pub fn from_config(cfg: &NotifyConfig, data_dir: &Path) -> Option<Self> {
        let (token, chat) = cfg.telegram_control_target()?;
        let mut control = Self::new(TELEGRAM_API_BASE, token, chat, data_dir);
        control.timeout = Duration::from_secs(cfg.timeout_secs.clamp(1, 60));
        Some(control)
    }

    pub fn new(base: &str, token: &str, chat: &str, data_dir: &Path) -> Self {
        Self {
            base: base.to_string(),
            token: token.to_string(),
            chat: chat.to_string(),
            dir: data_dir.join("telegram-control"),
            timeout: Duration::from_secs(8),
            poll_every: Duration::from_secs(2),
        }
    }

    /// Time between polls while a prompt waits.
    pub fn with_poll_every(mut self, every: Duration) -> Self {
        self.poll_every = every;
        self
    }
}

/// One prompt sent to the chat.
struct Ticket {
    nonce: String,
    text: String,
    entities: Vec<Value>,
    message_id: Option<i64>,
}

/// Rewrites the message when the prompt is over, however it ended: dropped
/// while waiting means the terminal answered first.
struct Sent {
    control: Arc<Control>,
    ticket: Option<Ticket>,
}

impl Sent {
    fn finish(&mut self, outcome: &'static str) {
        if let Some(ticket) = self.ticket.take() {
            tokio::spawn(close(Arc::clone(&self.control), ticket, outcome));
        }
    }
}

impl Drop for Sent {
    fn drop(&mut self) {
        self.finish("Answered in the terminal.");
    }
}

/// Send the prompt and wait for a button. Never resolves when the prompt
/// could not be sent, so a caller racing it against the terminal keeps
/// waiting there.
pub async fn answer(control: Arc<Control>, title: &str, detail: &str) -> bool {
    let ticket = match open(&control, title, detail).await {
        Ok(ticket) => ticket,
        Err(e) => {
            tracing::warn!(error = %e, "telegram control: could not send the prompt");
            return std::future::pending().await;
        }
    };
    let nonce = ticket.nonce.clone();
    let mut sent = Sent {
        control: Arc::clone(&control),
        ticket: Some(ticket),
    };
    let allow = wait(&control, &nonce).await;
    sent.finish(if allow { "Allowed." } else { "Denied." });
    allow
}

async fn open(control: &Control, title: &str, detail: &str) -> Result<Ticket, String> {
    let nonce = new_nonce();
    let (text, entities) = render(title, detail);
    let body = json!({
        "chat_id": control.chat,
        "text": text,
        "entities": entities,
        "disable_web_page_preview": true,
        "reply_markup": { "inline_keyboard": [[
            { "text": "Allow", "callback_data": format!("wc:a:{nonce}") },
            { "text": "Deny", "callback_data": format!("wc:d:{nonce}") },
        ]] },
    });
    let sent = call(control, "sendMessage", &body).await?;
    let message_id = sent["message_id"].as_i64();
    Ok(Ticket {
        nonce,
        text,
        entities,
        message_id,
    })
}

/// The prompt as Telegram text and entities: a backtick span of the title
/// is inline code, the detail a block the chat can copy with one tap.
fn render(title: &str, detail: &str) -> (String, Vec<Value>) {
    let mut text = String::new();
    let mut entities = Vec::new();
    for (i, part) in title.split('`').enumerate() {
        if i % 2 == 1 {
            entities.push(entity("code", &text, part));
        }
        text.push_str(part);
    }
    let detail = truncate_chars(detail.trim(), 1800);
    if !detail.is_empty() {
        text.push('\n');
        entities.push(entity("pre", &text, &detail));
        text.push_str(&detail);
    }
    (text, entities)
}

/// An entity over `part`, which follows `before`. Telegram counts in UTF-16
/// code units.
fn entity(kind: &str, before: &str, part: &str) -> Value {
    let units = |s: &str| s.encode_utf16().count();
    json!({ "type": kind, "offset": units(before), "length": units(part) })
}

async fn wait(control: &Control, nonce: &str) -> bool {
    let mut offset = 0;
    loop {
        offset = poll(control, offset).await;
        if let Some(allow) = take_answer(&control.dir, nonce) {
            // Confirm what was read, so the next prompt does not see it again.
            poll(control, offset).await;
            return allow;
        }
        tokio::time::sleep(control.poll_every).await;
    }
}

/// [`poll_once`], keeping the offset when the call fails.
async fn poll(control: &Control, offset: i64) -> i64 {
    match poll_once(control, offset).await {
        Ok(next) => next,
        Err(e) => {
            tracing::debug!(error = %e, "telegram control: poll failed");
            offset
        }
    }
}

/// Fetch pending button presses, record each answer, and return the offset
/// that confirms them on the next call.
async fn poll_once(control: &Control, offset: i64) -> Result<i64, String> {
    let body = json!({ "offset": offset, "timeout": 0, "allowed_updates": ["callback_query"] });
    let updates = call(control, "getUpdates", &body).await?;
    let mut next = offset;
    for update in updates.as_array().map(Vec::as_slice).unwrap_or_default() {
        next = next.max(update["update_id"].as_i64().unwrap_or(0) + 1);
        let query = &update["callback_query"];
        let Some((allow, nonce)) = parse_callback(query, &control.chat) else {
            continue;
        };
        record_answer(&control.dir, nonce, allow).map_err(io_string)?;
        let note = if allow { "Allowed" } else { "Denied" };
        let ack = json!({ "callback_query_id": query["id"], "text": note });
        if let Err(e) = call(control, "answerCallbackQuery", &ack).await {
            tracing::debug!(error = %e, "telegram control: could not acknowledge the button");
        }
    }
    Ok(next)
}

/// The answer in a button press, when it comes from the configured chat and
/// carries one of our nonces.
fn parse_callback<'a>(query: &'a Value, chat: &str) -> Option<(bool, &'a str)> {
    let from = match &query["message"]["chat"]["id"] {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    if from != chat {
        return None;
    }
    let data = query["data"].as_str()?;
    let (allow, nonce) = match data.strip_prefix("wc:a:") {
        Some(nonce) => (true, nonce),
        None => (false, data.strip_prefix("wc:d:")?),
    };
    is_nonce(nonce).then_some((allow, nonce))
}

/// A nonce becomes a file name, so nothing but our own shape is accepted.
fn is_nonce(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn new_nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = || {
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    };
    format!("{:016x}{:016x}", part(), part())
}

fn record_answer(dir: &Path, nonce: &str, allow: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(nonce), if allow { "a" } else { "d" })
}

fn take_answer(dir: &Path, nonce: &str) -> Option<bool> {
    let path = dir.join(nonce);
    let text = std::fs::read_to_string(&path).ok()?;
    let removed = std::fs::remove_file(&path);
    tracing::debug!(?removed, "telegram control: answer read");
    Some(text == "a")
}

/// A named fn (not a closure) so the error path holds no unrun region.
fn io_string(e: std::io::Error) -> String {
    e.to_string()
}

/// Replace the prompt with its outcome; without `reply_markup` the buttons go.
async fn close(control: Arc<Control>, ticket: Ticket, outcome: &'static str) {
    let Some(message_id) = ticket.message_id else {
        return;
    };
    let text = format!("{}\n\n{outcome}", ticket.text);
    let body = json!({
        "chat_id": control.chat,
        "message_id": message_id,
        "text": text,
        "entities": ticket.entities,
    });
    if let Err(e) = call(&control, "editMessageText", &body).await {
        tracing::debug!(error = %e, "telegram control: could not update the prompt");
    }
}

/// One Bot API call; the `result` of an `ok` reply.
async fn call(control: &Control, method: &str, body: &Value) -> Result<Value, String> {
    let url = telegram_method_url(&control.base, &control.token, method)?;
    let client = reqwest::Client::builder()
        .timeout(control.timeout)
        .build()
        .map_err(err_string)?;
    let resp = client
        .post(url)
        .json(body)
        .send()
        .await
        .map_err(err_string)?;
    let mut reply: Value = resp.json().await.map_err(err_string)?;
    if reply["ok"] != true {
        return Err(format!("{method}: {}", reply["description"]));
    }
    Ok(reply["result"].take())
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
