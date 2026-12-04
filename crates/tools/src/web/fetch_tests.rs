use super::*;
use whycodes_core::NetworkPolicy;

#[tokio::test]
async fn network_allowlist_blocks_disallowed_host() {
    let tool = WebFetchTool::new();
    let mut ctx = ToolContext::unsandboxed("/tmp");
    ctx.network = NetworkPolicy {
        allowlist: vec!["allowed.example".into()],
        denylist: vec![],
    };
    let result = tool
        .execute(json!({ "url": "https://evil.example/secret" }), &ctx)
        .await;
    assert!(result.is_error);
    assert!(
        result.content.contains("Network policy blocked")
            || result.content.contains("blocked host"),
        "unexpected: {}",
        result.content
    );
}

#[tokio::test]
async fn execute_requires_url_and_fetches_loopback() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let ctx = ToolContext::unsandboxed("/");
    let missing = WebFetchTool::new().execute(json!({}), &ctx).await;
    assert!(missing.is_error, "{}", missing.content);
    assert!(
        missing.content.contains("URL is required"),
        "{}",
        missing.content
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let body = "hello-fetch";
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let payload = format!("{header}{body}");
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(payload.as_bytes());
        }
    });
    let url = format!("http://{addr}/page");
    let out = WebFetchTool::new()
        .execute(json!({ "url": url }), &ctx)
        .await;
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("hello-fetch"), "{}", out.content);
    assert!(out.content.contains("200"), "{}", out.content);

    // Headers only, then the socket closes: `response.bytes()` returns Err.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\n",
            );
        }
    });
    let cut = WebFetchTool::new()
        .execute(json!({ "url": format!("http://{addr}/cut") }), &ctx)
        .await;
    assert!(cut.is_error, "{}", cut.content);
    assert!(
        cut.content.contains("Error reading response"),
        "{}",
        cut.content
    );
}

#[test]
fn json_pretty_printed() {
    let out = format_body("application/json", r#"{"version":"4.5.1","name":"nuxt"}"#);
    assert!(out.contains("\n"));
    assert!(out.contains("\"version\": \"4.5.1\"") || out.contains("\"version\":\"4.5.1\""));
    assert!(out.contains("4.5.1"));
    assert_eq!(fetch_body_error("eof"), "eof");
    let fallback = pretty_json_or_raw("not-json", "not-json");
    assert_eq!(fallback, "not-json");
    let pretty = pretty_json_value(&json!({"a": 1}), "raw");
    assert!(pretty.contains("\"a\""), "{pretty}");
}

#[test]
fn json_sniffed_without_content_type() {
    let out = format_body("", r#"{"version":"1.0.0"}"#);
    assert!(out.contains("1.0.0"));
    assert!(!out.contains("<"));
}

#[test]
fn plain_text_passthrough() {
    let out = format_body("text/plain", "hello\n\nworld");
    assert!(out.contains("hello"));
    assert!(out.contains("world"));
}

#[test]
fn html_strips_tags_and_scripts() {
    let html = r#"<html><head><script>alert(1)</script><style>.x{}</style></head>
        <body><h1>Title</h1><p>Hello &amp; <b>world</b></p></body></html>"#;
    let out = html_to_text(html);
    assert!(!out.contains("alert"));
    assert!(!out.contains(".x{}"));
    assert!(out.contains("Title"));
    assert!(
        out.contains("Hello & world") || out.contains("Hello &amp; world") || out.contains("Hello")
    );
    assert!(out.contains("world"));
    assert!(!out.contains("<h1>"));
}

#[test]
fn truncate_respects_char_boundary() {
    let s = "héllo world";
    let out = truncate_chars(s, 3);
    assert!(out.contains("[truncated]"));
    // Must not panic on multi-byte.
}

#[test]
fn remaining_format_and_html_helpers() {
    let t = WebFetchTool::default();
    assert_eq!(t.name(), "webfetch");
    assert!(!t.description().is_empty());
    let _ = t.parameters();
    assert!(looks_like_json("[1]"));
    assert!(!looks_like_json("nope"));
    assert!(looks_like_html("<!DOCTYPE html>"));
    assert!(looks_like_html("<p></p>"));
    assert!(!looks_like_html("plain"));
    let md = format_body("text/markdown", "hello\n\nworld");
    assert!(md.contains("hello"));
    let html = format_body("text/html", "<p>Hi</p>");
    assert!(html.contains("Hi"));
    let unknown = format_body("application/octet-stream", "plain text");
    assert!(unknown.contains("plain"));
    let markup = format_body("", "<div></div>");
    assert!(!markup.contains("<div"));
    let bad_json = format_body("application/json", "{not json");
    assert_eq!(bad_json, "{not json");
    let decoded = decode_basic_entities("&lt;&gt;&quot;&#39;&apos;&nbsp;");
    let read_err = fetch_read_error("eof");
    assert!(read_err.is_error);
    assert!(
        read_err.content.contains("Error reading response"),
        "{}",
        read_err.content
    );
    assert!(fetch_bytes_failed("eof").is_error);
    skip_closed_tag();
    assert_eq!(next_html_char(""), '\0');
    assert_eq!(next_html_char("ab"), 'a');
    assert_eq!(html_char_at(None), '\0');
    assert_eq!(exhausted_html_char(), '\0');
    assert!(
        fetch_bytes_result("http://x", 200, false, "text/plain", 100, Err("eof".into())).is_error
    );
    let ok_body = fetch_bytes_result(
        "http://x",
        200,
        false,
        "text/plain",
        100,
        Ok(b"hello".to_vec()),
    );
    assert!(!ok_body.is_error);
    assert!(ok_body.content.contains("hello"));
    assert!(decoded.contains('<'));
    let short = truncate_chars("abc", 10);
    assert_eq!(short, "abc");
    let _ = http_client();
    let _ = http_client();
    let fallback = client_from_build(None);
    let _ = fallback.get("http://127.0.0.1/");
}

#[tokio::test]
async fn fetch_connect_error_and_html_fallback() {
    let ctx = ToolContext::unsandboxed("/");
    let err = WebFetchTool::new()
        .execute(json!({ "url": "http://127.0.0.1:1/missing" }), &ctx)
        .await;
    assert!(err.is_error, "{}", err.content);
    assert!(
        err.content.contains("Error fetching URL"),
        "{}",
        err.content
    );

    let htmlish = format_body("application/octet-stream", "<div>Hi</div>");
    assert!(htmlish.contains("Hi"));
    assert_eq!(fallback_body("plain", false), normalize_whitespace("plain"));
    assert!(fallback_body("<p>Hi</p>", true).contains("Hi"));
    let truncated = truncate_chars("héllo", 2);
    assert!(truncated.contains("[truncated]"));
    let unclosed = strip_tag_blocks("<script>alert(1)", &["script"]);
    assert!(unclosed.contains("alert") || unclosed.contains("<script"));
}

/// A loopback server that answers one connection per entry of `replies`.
fn serve(replies: Vec<String>) -> std::net::SocketAddr {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 2048];
            let read = stream.read(&mut buf);
            let wrote = stream.write_all(reply.as_bytes());
            assert!(read.is_ok() && wrote.is_ok());
        }
    });
    addr
}

fn redirect(location: &str) -> String {
    format!(
        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
}

fn page(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

async fn fetch(ctx: &ToolContext, url: String) -> ToolResult {
    WebFetchTool::new()
        .execute(json!({ "url": url }), ctx)
        .await
}

#[tokio::test]
async fn a_redirect_is_followed_and_the_final_url_reported() {
    let ctx = ToolContext::unsandboxed("/");
    // A relative Location resolves against the page that sent it.
    let addr = serve(vec![redirect("/landed"), page("arrived")]);
    let out = fetch(&ctx, format!("http://{addr}/start")).await;
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("arrived"), "{}", out.content);
    let first_line = format!("URL: http://{addr}/landed\n");
    assert!(out.content.starts_with(&first_line), "{}", out.content);

    // A 304 has no Location: it is the answer, not a hop.
    let not_modified =
        "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let addr = serve(vec![not_modified.to_string()]);
    let out = fetch(&ctx, format!("http://{addr}/cached")).await;
    assert!(out.content.contains("Status: 304"), "{}", out.content);
}

#[tokio::test]
async fn a_redirect_to_a_host_the_policy_blocks_is_not_followed() {
    let mut ctx = ToolContext::unsandboxed("/");
    ctx.network = NetworkPolicy {
        allowlist: vec!["127.0.0.1".into()],
        denylist: vec![],
    };
    let addr = serve(vec![redirect("http://internal.example/secret")]);
    let out = fetch(&ctx, format!("http://{addr}/start")).await;
    assert!(out.is_error, "{}", out.content);
    assert!(
        out.content
            .contains("Network policy blocked host `internal.example`"),
        "{}",
        out.content
    );
}

#[tokio::test]
async fn a_redirect_loop_stops_after_the_limit() {
    let ctx = ToolContext::unsandboxed("/");
    let addr = serve(vec![redirect("/again"); MAX_REDIRECTS + 1]);
    let out = fetch(&ctx, format!("http://{addr}/again")).await;
    assert!(out.is_error, "{}", out.content);
    assert!(
        out.content.contains("more than 10 redirects"),
        "{}",
        out.content
    );
}

#[tokio::test]
async fn a_body_is_cut_at_the_byte_limit() {
    let addr = serve(vec![page(&"x".repeat(4000))]);
    let response = fetch_client()
        .get(format!("http://{addr}/big"))
        .send()
        .await
        .unwrap();
    let body = read_fetch_body(response, 100).await.unwrap();
    assert_eq!(body.len(), 100);
}

#[tokio::test]
async fn a_name_that_resolves_to_a_denied_address_is_not_fetched() {
    let private = NetworkPolicy {
        allowlist: vec![],
        denylist: vec!["private".into()],
    };
    // `localhost` is not on the denylist by name; its address is.
    let blocked = check_resolved(&private, "http://localhost:9/x")
        .await
        .unwrap_err();
    assert!(blocked.contains("`localhost`: it resolves to"), "{blocked}");

    // The tool reports it instead of connecting.
    let mut ctx = ToolContext::unsandboxed("/tmp");
    ctx.network = private.clone();
    let out = WebFetchTool::new()
        .execute(json!({"url": "http://localhost:9/x"}), &ctx)
        .await;
    assert!(out.is_error);
    assert!(out.content.contains("resolves to"), "{}", out.content);

    // A name that does not resolve fails here, not later in the request.
    let unresolved = check_resolved(&private, "http://no-such-host.invalid/")
        .await
        .unwrap_err();
    assert!(unresolved.contains("could not resolve"), "{unresolved}");

    // A denied name that is not this host, and no denylist at all: no block.
    let other = NetworkPolicy {
        allowlist: vec![],
        denylist: vec!["203.0.113.7".into()],
    };
    assert!(check_resolved(&other, "http://localhost:9/x").await.is_ok());
    let open = NetworkPolicy::unrestricted();
    assert!(check_resolved(&open, "http://localhost:9/x").await.is_ok());
}
