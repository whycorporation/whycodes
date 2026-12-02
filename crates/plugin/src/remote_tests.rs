use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

/// A loopback Bot API: every request is logged as `(method, body)` and
/// answered with what `reply` returns for it.
fn mock_bot(reply: impl Fn(&str, &Value) -> Value + Send + 'static) -> (String, Calls) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock bot");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let calls: Calls = Arc::default();
    let log = Arc::clone(&calls);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let (method, body) = read_request(&mut stream);
            let answer = reply(&method, &body).to_string();
            log.lock().expect("lock").push((method, body));
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                answer.len()
            );
            stream
                .write_all(format!("{head}{answer}").as_bytes())
                .expect("write");
        }
    });
    (base, calls)
}

fn read_request(stream: &mut std::net::TcpStream) -> (String, Value) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.read(&mut buf).expect("read");
        raw.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&raw).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length: usize = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|v| v.trim().parse().expect("length"))
            })
            .unwrap_or(0);
        if body.len() < length {
            continue;
        }
        let path = head.split_whitespace().nth(1).expect("path");
        let method = path.rsplit('/').next().expect("method").to_string();
        return (method, serde_json::from_str(body).unwrap_or(Value::Null));
    }
}

fn ok(result: Value) -> Value {
    json!({ "ok": true, "result": result })
}

fn control(base: &str, dir: &Path) -> Arc<Control> {
    Arc::new(Control::new(base, "bot:token", "42", dir).with_poll_every(Duration::from_millis(10)))
}

/// The nonce in the Allow button of the logged `sendMessage`.
fn sent_nonce(calls: &Calls) -> Option<String> {
    let calls = calls.lock().expect("lock");
    let (_, body) = calls.iter().find(|(m, _)| m == "sendMessage")?;
    let data = body["reply_markup"]["inline_keyboard"][0][0]["callback_data"].as_str()?;
    Some(data.trim_start_matches("wc:a:").to_string())
}

fn press(update_id: i64, chat: Value, data: &str) -> Value {
    json!({
        "update_id": update_id,
        "callback_query": { "id": format!("q{update_id}"), "data": data, "message": { "chat": { "id": chat } } },
    })
}

async fn wait_for_call(calls: &Calls, method: &str) -> Value {
    for _ in 0..500 {
        let found = calls
            .lock()
            .expect("lock")
            .iter()
            .rev()
            .find(|(m, _)| m == method)
            .map(|(_, body)| body.clone());
        if let Some(body) = found {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no {method} call");
}

fn methods(calls: &Calls) -> Vec<String> {
    let calls = calls.lock().expect("lock");
    calls.iter().map(|(m, _)| m.clone()).collect()
}

#[tokio::test]
async fn an_allow_button_from_the_chat_answers_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let nonce: Arc<Mutex<Option<String>>> = Arc::default();
    let seen = Arc::clone(&nonce);
    let (base, calls) = mock_bot(move |method, body| match method {
        "sendMessage" => {
            let data = body["reply_markup"]["inline_keyboard"][0][0]["callback_data"].as_str();
            *seen.lock().unwrap() = data.map(|d| d.trim_start_matches("wc:a:").to_string());
            ok(json!({ "message_id": 7 }))
        }
        "getUpdates" if body["offset"] == 0 => {
            let nonce = seen.lock().unwrap().clone().unwrap();
            ok(json!([
                // Another chat pressing a copied button is ignored.
                press(10, json!(666), &format!("wc:d:{nonce}")),
                press(11, json!(42), "something else"),
                press(12, json!("42"), &format!("wc:a:{nonce}")),
            ]))
        }
        "getUpdates" => ok(json!([])),
        _ => ok(json!(true)),
    });

    let allowed = answer(
        control(&base, dir.path()),
        "Permission · `bash`",
        " rm -rf target ",
    )
    .await;
    assert!(allowed);

    let sent = wait_for_call(&calls, "sendMessage").await;
    assert_eq!(sent["chat_id"], "42");
    assert_eq!(sent["text"], "Permission · bash\nrm -rf target");
    // The tool name is inline code, the command a copyable block.
    let entities = json!([
        { "type": "code", "offset": 13, "length": 4 },
        { "type": "pre", "offset": 18, "length": 13 },
    ]);
    assert_eq!(sent["entities"], entities);
    let ack = wait_for_call(&calls, "answerCallbackQuery").await;
    assert_eq!(
        ack,
        json!({ "callback_query_id": "q12", "text": "Allowed" })
    );
    // The read updates are confirmed, and the prompt is rewritten.
    let confirm = wait_for_call(&calls, "getUpdates").await;
    assert_eq!(confirm["offset"], 13);
    let edit = wait_for_call(&calls, "editMessageText").await;
    assert_eq!(edit["message_id"], 7);
    assert_eq!(edit["text"], "Permission · bash\nrm -rf target\n\nAllowed.");
    assert_eq!(edit["entities"], entities);
    // The answer file is consumed.
    assert_eq!(
        std::fs::read_dir(dir.path().join("telegram-control"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn a_deny_button_wins_after_a_failed_poll_and_a_failed_acknowledgement() {
    let dir = tempfile::tempdir().unwrap();
    let polls = Arc::new(Mutex::new(0));
    let (base, calls) = mock_bot(move |method, body| match method {
        "sendMessage" => ok(json!({ "message_id": 5 })),
        "getUpdates" => {
            let mut polls = polls.lock().unwrap();
            *polls += 1;
            if *polls == 1 {
                return json!({ "ok": false, "description": "busy" });
            }
            let _ = body;
            ok(json!([]))
        }
        _ => json!({ "ok": false, "description": "too old" }),
    });
    let control = control(&base, dir.path());
    let task = tokio::spawn(answer(Arc::clone(&control), "Permission", "x"));
    let nonce = loop {
        if let Some(nonce) = sent_nonce(&calls) {
            break nonce;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    // Another process polled the button and left the answer for this one.
    record_answer(&control.dir, &nonce, false).unwrap();
    assert!(!task.await.unwrap());
    // Rewriting the prompt fails here; the answer stands.
    wait_for_call(&calls, "editMessageText").await;

    // A prompt sent without a message id has nothing to rewrite.
    let before = methods(&calls).len();
    let ticket = Ticket {
        nonce,
        text: "t".into(),
        entities: Vec::new(),
        message_id: None,
    };
    close(control, ticket, "Denied.").await;
    assert_eq!(methods(&calls).len(), before);
}

#[tokio::test]
async fn poll_once_records_a_deny_and_survives_a_failed_acknowledgement() {
    let dir = tempfile::tempdir().unwrap();
    let nonce = new_nonce();
    let data = format!("wc:d:{nonce}");
    let (base, calls) = mock_bot(move |method, _| match method {
        "getUpdates" => ok(json!([press(3, json!(42), &data)])),
        _ => json!({ "ok": false, "description": "too old" }),
    });
    let control = control(&base, dir.path());
    assert_eq!(poll_once(&control, 0).await, Ok(4));
    assert_eq!(methods(&calls), ["getUpdates", "answerCallbackQuery"]);
    assert_eq!(take_answer(&control.dir, &nonce), Some(false));
    assert_eq!(take_answer(&control.dir, &nonce), None);

    // The answer cannot be written when the spool path is taken by a file.
    let blocked = tempfile::tempdir().unwrap();
    std::fs::write(blocked.path().join("telegram-control"), "x").unwrap();
    let control = self::control(&base, blocked.path());
    assert!(poll_once(&control, 0).await.is_err());
}

#[tokio::test]
async fn a_prompt_dropped_while_waiting_says_the_terminal_answered() {
    let dir = tempfile::tempdir().unwrap();
    let (base, calls) = mock_bot(|method, _| match method {
        "sendMessage" => ok(json!({ "message_id": 9 })),
        "getUpdates" => ok(json!([])),
        _ => ok(json!(true)),
    });
    let task = tokio::spawn(answer(control(&base, dir.path()), "Permission", "x"));
    wait_for_call(&calls, "getUpdates").await;
    task.abort();
    let edit = wait_for_call(&calls, "editMessageText").await;
    assert_eq!(edit["text"], "Permission\nx\n\nAnswered in the terminal.");
}

#[tokio::test]
async fn a_prompt_that_cannot_be_sent_never_answers() {
    let dir = tempfile::tempdir().unwrap();
    let (base, _calls) = mock_bot(|_, _| json!({ "ok": false, "description": "chat not found" }));
    let pending = answer(control(&base, dir.path()), "Permission", "x");
    let waited = tokio::time::timeout(Duration::from_millis(150), pending).await;
    assert!(waited.is_err());

    let control = Control::new(&base, "bad token", "42", dir.path());
    let err = call(&control, "getUpdates", &json!({})).await.unwrap_err();
    assert!(err.contains("invalid characters"), "{err}");
}

#[test]
fn callbacks_are_checked_for_chat_shape_and_nonce() {
    let nonce = "0123456789abcdef0123456789abcdef";
    let q =
        |chat: Value, data: Value| json!({ "data": data, "message": { "chat": { "id": chat } } });
    let allow = q(json!(42), json!(format!("wc:a:{nonce}")));
    assert_eq!(parse_callback(&allow, "42"), Some((true, nonce)));
    let deny = q(json!("42"), json!(format!("wc:d:{nonce}")));
    assert_eq!(parse_callback(&deny, "42"), Some((false, nonce)));

    assert_eq!(parse_callback(&allow, "43"), None);
    assert_eq!(parse_callback(&q(json!(null), json!("wc:a:x")), "42"), None);
    assert_eq!(parse_callback(&q(json!(42), json!(null)), "42"), None);
    assert_eq!(parse_callback(&q(json!(42), json!("wc:x:1")), "42"), None);
    let traversal = q(json!(42), json!("wc:a:../../../../etc/passwd0000000000"));
    assert_eq!(parse_callback(&traversal, "42"), None);

    assert!(is_nonce(nonce));
    assert!(!is_nonce(&nonce[1..]));
    let (a, b) = (new_nonce(), new_nonce());
    assert!(is_nonce(&a) && is_nonce(&b));
    assert_ne!(a, b);
}

#[test]
fn render_counts_entities_in_utf16_units_and_skips_an_empty_detail() {
    // The emoji is two UTF-16 units, so the block starts at 4 + 1.
    let (text, entities) = render("😀 `x`", "ğ😀");
    assert_eq!(text, "😀 x\nğ😀");
    assert_eq!(
        json!(entities),
        json!([
            { "type": "code", "offset": 3, "length": 1 },
            { "type": "pre", "offset": 5, "length": 3 },
        ])
    );
    assert_eq!(
        render("Permission", "  "),
        ("Permission".to_string(), vec![])
    );
}

#[test]
fn control_is_built_only_when_the_config_turns_it_on() {
    let dir = Path::new("data");
    let mut cfg = NotifyConfig {
        telegram_bot_token: Some("bot:token".into()),
        telegram_chat_id: Some("42".into()),
        timeout_secs: 500,
        ..NotifyConfig::default()
    };
    assert!(Control::from_config(&cfg, dir).is_none());
    cfg.telegram_control = Some(true);
    let control = Control::from_config(&cfg, dir).expect("control");
    assert_eq!(control.base, TELEGRAM_API_BASE);
    assert_eq!(
        (control.token.as_str(), control.chat.as_str()),
        ("bot:token", "42")
    );
    assert_eq!(control.dir, dir.join("telegram-control"));
    assert_eq!(control.timeout, Duration::from_secs(60));
    assert_eq!(control.poll_every, Duration::from_secs(2));
}
