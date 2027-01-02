use super::*;
use whycodes_core::types::Message;

fn req_with(messages: Vec<Message>) -> LlmRequest {
    LlmRequest {
        system: "sys".into(),
        messages: std::sync::Arc::from(messages),
        tools: std::sync::Arc::from([]),
        max_tokens: None,
        temperature: None,
        top_p: None,
        top_k: None,
        stop_sequences: None,
        thinking: None,
        use_prompt_cache: true,
        session_key: None,
    }
}

#[test]
fn thinking_blocks_replay_as_reasoning_content() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(vec![
            ContentBlock::Thinking {
                text: "plan first".into(),
                signature: Some("sig".into()),
            },
            ContentBlock::Text {
                text: "done".into(),
            },
        ]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    assert_eq!(msgs[1]["content"].as_str().unwrap(), "done");
    assert_eq!(msgs[1]["reasoning_content"].as_str().unwrap(), "plan first");
}

#[test]
fn untrusted_replay_escapes_harmony_tokens() {
    let req = req_with(vec![Message {
        role: Role::Tool,
        content: MessageContent::Text("see <|channel|> then <|call|>".into()),
        tool_call_id: Some("c1".into()),
        name: Some("read".into()),
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    let body = msgs[1]["content"].as_str().unwrap();
    assert!(!body.contains("<|channel|>"), "{body}");
    assert!(!body.contains("<|call|>"), "{body}");
    assert!(body.contains("< channel >"), "{body}");
}

#[test]
fn empty_system_is_omitted_from_converted_messages() {
    let mut req = req_with(vec![Message {
        role: Role::User,
        content: MessageContent::Text("hi".into()),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    req.system.clear();
    let msgs = convert_messages(&req);
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["role"], "user");
}

#[test]
fn empty_text_and_thinking_blocks_are_dropped() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(vec![
            ContentBlock::Text {
                text: String::new(),
            },
            ContentBlock::Thinking {
                text: String::new(),
                signature: None,
            },
            ContentBlock::Text {
                text: "kept".into(),
            },
        ]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    assert_eq!(msgs[1]["content"].as_str().unwrap(), "kept");
    assert!(msgs[1].get("reasoning_content").is_none());
}

#[test]
fn tool_call_delta_without_index_uses_zero() {
    use whycodes_core::types::StreamEvent;
    let events = stream_events_for_tool_call_delta(&json!({
        "function": { "arguments": "{\"q\":1}" }
    }));
    assert!(matches!(
        &events[0],
        StreamEvent::ToolUseDelta { id, .. } if id == "0"
    ));
}

#[test]
fn thinking_only_assistant_is_kept() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(vec![ContentBlock::Thinking {
            text: "hidden".into(),
            signature: None,
        }]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    assert_eq!(msgs.len(), 2);
    assert!(msgs[1]["content"].is_null());
    assert_eq!(msgs[1]["reasoning_content"].as_str().unwrap(), "hidden");
}

#[test]
fn content_blocks_from_chat_message_reads_reasoning() {
    let message = serde_json::json!({
        "role": "assistant",
        "reasoning_content": "think",
        "content": "hi",
        "tool_calls": [{
            "id": "c1",
            "type": "function",
            "function": { "name": "read", "arguments": "{\"path\":\"a\"}" }
        }]
    });
    let blocks = content_blocks_from_chat_message(&message);
    assert!(matches!(&blocks[0], ContentBlock::Thinking { text, .. } if text == "think"));
    assert!(matches!(&blocks[1], ContentBlock::Text { text } if text == "hi"));
    assert!(matches!(&blocks[2], ContentBlock::ToolUse { name, .. } if name == "read"));
}

#[test]
fn text_blocks_become_plain_string_content() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(vec![ContentBlock::Text {
            text: "Hello there".into(),
        }]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    // system + assistant
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"].as_str().unwrap(), "Hello there");
    assert!(msgs[1].get("tool_calls").is_none());
}

#[test]
fn empty_assistant_blocks_are_skipped() {
    let req = req_with(vec![
        Message {
            role: Role::User,
            content: MessageContent::Text("hi".into()),
            tool_call_id: None,
            name: None,
            created_at: None,
        },
        Message {
            role: Role::Assistant,
            content: MessageContent::Blocks(vec![]),
            tool_call_id: None,
            name: None,
            created_at: None,
        },
    ]);
    let msgs = convert_messages(&req);
    assert_eq!(msgs.len(), 2); // system + user only
    assert_eq!(msgs[1]["role"], "user");
}

#[test]
fn empty_assistant_text_is_skipped() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Text(String::new()),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    assert_eq!(msgs.len(), 1); // system only
}

#[test]
fn tool_use_becomes_tool_calls() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(vec![
            ContentBlock::Text {
                text: "Calling…".into(),
            },
            ContentBlock::ToolUse {
                id: "call_1".into(),
                name: "bash".into(),
                input: serde_json::json!({"command": "ls"}),
            },
        ]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    let asst = &msgs[1];
    assert_eq!(asst["content"].as_str().unwrap(), "Calling…");
    let tcs = asst["tool_calls"].as_array().unwrap();
    assert_eq!(tcs.len(), 1);
    assert_eq!(tcs[0]["id"], "call_1");
    assert_eq!(tcs[0]["type"], "function");
    assert_eq!(tcs[0]["function"]["name"], "bash");
    // arguments must be a string
    assert!(tcs[0]["function"]["arguments"].is_string());
    assert!(
        tcs[0]["function"]["arguments"]
            .as_str()
            .unwrap()
            .contains("ls")
    );
}

#[test]
fn tool_only_assistant_uses_null_content() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(vec![ContentBlock::ToolUse {
            id: "c1".into(),
            name: "read".into(),
            input: serde_json::json!({}),
        }]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    let asst = &msgs[1];
    assert!(asst["content"].is_null());
    assert_eq!(asst["tool_calls"].as_array().unwrap().len(), 1);
}

#[test]
fn tool_role_keeps_tool_call_id() {
    let req = req_with(vec![Message {
        role: Role::Tool,
        content: MessageContent::Text("ok".into()),
        tool_call_id: Some("c1".into()),
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    assert_eq!(msgs[1]["role"], "tool");
    assert_eq!(msgs[1]["tool_call_id"], "c1");
    assert_eq!(msgs[1]["content"], "ok");
}

#[test]
fn empty_tool_call_id_is_omitted_not_sent_as_empty_string() {
    let req = req_with(vec![Message {
        role: Role::Tool,
        content: MessageContent::Text("ok".into()),
        tool_call_id: Some(String::new()),
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    assert_eq!(msgs.len(), 1, "empty tool_call_id must not go to xAI");
    assert_eq!(msgs[0]["role"], "system");
}

#[test]
fn empty_tool_use_id_is_filled() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(vec![ContentBlock::ToolUse {
            id: String::new(),
            name: "read".into(),
            input: serde_json::json!({"path": "a.rs"}),
        }]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    let id = msgs[1]["tool_calls"][0]["id"].as_str().unwrap();
    assert!(!id.is_empty(), "{id:?}");
}

#[test]
fn parse_tool_arguments_from_json_string() {
    let raw = Value::String(r#"{"query":"nuxt latest"}"#.into());
    let parsed = parse_tool_arguments(&raw);
    assert_eq!(parsed["query"], "nuxt latest");
}

#[test]
fn null_arguments_never_become_string_null() {
    // Regression: Value::Null.to_string() == "null" breaks strict templates
    // (e.g. Kimi K3) that require a JSON object after json.loads.
    let encoded = encode_tool_arguments(&Value::Null, ToolArgumentsFormat::JsonString);
    assert_eq!(encoded.as_str().unwrap(), "{}");
    let as_obj = encode_tool_arguments(&Value::Null, ToolArgumentsFormat::Object);
    assert!(as_obj.is_object());
    assert!(as_obj.as_object().unwrap().is_empty());
}

#[test]
fn object_format_is_opt_in_via_convert_messages_with_format() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(vec![ContentBlock::ToolUse {
            id: "c1".into(),
            name: "websearch".into(),
            input: serde_json::json!({"query": "nuxt"}),
        }]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    // Default path: OpenAI JSON string
    let default_msgs = convert_messages(&req);
    assert!(default_msgs[1]["tool_calls"][0]["function"]["arguments"].is_string());

    // Explicit provider config path: bare object
    let object_msgs = convert_messages_with_format(&req, ToolArgumentsFormat::Object);
    let args = &object_msgs[1]["tool_calls"][0]["function"]["arguments"];
    assert!(args.is_object(), "expected object, got {args}");
    assert_eq!(args["query"], "nuxt");
}

#[test]
fn parse_tool_arguments_empty_null() {
    assert!(
        parse_tool_arguments(&Value::Null)
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(
        parse_tool_arguments(&Value::String(String::new()))
            .as_object()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn stream_tool_call_start_then_delta() {
    use whycodes_core::types::StreamEvent;

    let start = serde_json::json!({
        "index": 0,
        "id": "call_abc",
        "type": "function",
        "function": { "name": "websearch", "arguments": "" }
    });
    let events = stream_events_for_tool_call_delta(&start);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        StreamEvent::ToolUse { id, name, .. } if id == "call_abc" && name == "websearch"
    ));

    let delta = serde_json::json!({
        "index": 0,
        "function": { "arguments": r#"{"query":"nuxt"}"# }
    });
    let events = stream_events_for_tool_call_delta(&delta);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        StreamEvent::ToolUseDelta { id, input_json_delta }
            if id == "0" && input_json_delta.contains("nuxt")
    ));
}

#[test]
fn chat_delta_emits_thinking_from_reasoning_content() {
    use whycodes_core::types::StreamEvent;

    // DeepSeek / Grok-compat reasoning stream — must not be dropped.
    let delta = serde_json::json!({
        "role": "assistant",
        "reasoning_content": "Let me check the file first.",
        "content": null
    });
    let events = stream_events_for_chat_delta(&delta);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        StreamEvent::ThinkingDelta { text } if text.contains("check the file")
    ));
}

#[test]
fn chat_delta_thinking_then_text_then_tools() {
    use whycodes_core::types::StreamEvent;

    let delta = serde_json::json!({
        "reasoning": "plan",
        "content": "ok",
        "tool_calls": [{
            "index": 0,
            "id": "c1",
            "type": "function",
            "function": { "name": "read", "arguments": "" }
        }]
    });
    let events = stream_events_for_chat_delta(&delta);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ThinkingDelta { text } if text == "plan")),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::TextDelta { text } if text == "ok")),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolUse { name, .. } if name == "read")),
        "{events:?}"
    );
}

#[test]
fn nested_reasoning_object_is_parsed() {
    use whycodes_core::types::StreamEvent;

    let delta = serde_json::json!({
        "reasoning": { "content": "nested thought" }
    });
    let events = stream_events_for_chat_delta(&delta);
    assert!(matches!(
        events.as_slice(),
        [StreamEvent::ThinkingDelta { text }] if text == "nested thought"
    ));
}

#[test]
fn whitespace_only_reasoning_is_skipped() {
    let delta = serde_json::json!({
        "reasoning_content": "  \n\t  ",
        "content": "hi"
    });
    let events = stream_events_for_chat_delta(&delta);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        whycodes_core::types::StreamEvent::TextDelta { text } if text == "hi"
    ));
}

#[test]
fn empty_delta_emits_nothing() {
    let delta = serde_json::json!({"role": "assistant"});
    assert!(stream_events_for_chat_delta(&delta).is_empty());
}

// ── Regressions reported against other agents: schema sanitize ────────

use serde_json::json;

#[test]
fn sanitize_strips_unsupported_keywords_recursively() {
    // Regression (uniqueItems + propertyNames): a single
    // unsupported keyword used to 400 the whole tool catalog.
    let schema = json!({
        "type": "object",
        "properties": {
            "ids": {
                "type": "array",
                "items": { "type": "string" },
                "uniqueItems": true
            },
            "data": {
                "type": "object",
                "propertyNames": { "type": "string" },
                "additionalProperties": { "type": "string" }
            }
        }
    });
    let out = sanitize_schema_for_openai(&schema);
    assert!(out.pointer("/properties/ids/uniqueItems").is_none());
    assert!(out.pointer("/properties/data/propertyNames").is_none());
    let with_meta = sanitize_schema_for_openai(&json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "urn:example",
        "type": "object",
    }));
    assert!(with_meta.get("$schema").is_none());
    assert!(with_meta.get("$id").is_none());
    assert_eq!(with_meta["type"], json!("object"));
    // Everything else is preserved.
    assert_eq!(
        out.pointer("/properties/ids/items/type"),
        Some(&json!("string"))
    );
    assert!(
        out.pointer("/properties/data/additionalProperties")
            .is_some()
    );
}

#[test]
fn sanitize_adds_missing_types() {
    // Regression: a property without `type` used to 400 OpenAI.
    let schema = json!({
        "properties": {
            "key": { "type": "string" },
            "value": { "description": "JSON type depends on the key." }
        },
        "required": ["key", "value"]
    });
    let out = sanitize_schema_for_openai(&schema);
    // Root: properties+required → object.
    assert_eq!(out["type"], json!("object"));
    // Leaf without `type`: full union (every JSON value accepted).
    assert_eq!(
        out.pointer("/properties/value/type"),
        Some(&json!([
            "string", "number", "integer", "boolean", "object", "array", "null"
        ]))
    );
    // Node with `items` but no `type` → array.
    let arr = sanitize_schema_for_openai(&json!({ "items": { "type": "string" } }));
    assert_eq!(arr["type"], json!("array"));
    // Nodes carrying anyOf/$ref are left untouched.
    let any = sanitize_schema_for_openai(&json!({ "anyOf": [{ "type": "string" }] }));
    assert!(any.get("type").is_none());
}

#[test]
fn sanitize_leaves_annotation_values_untouched() {
    // Data inside `default` is not a schema; it must not gain a type.
    let schema = json!({
        "type": "object",
        "properties": {
            "opts": {
                "type": "object",
                "default": { "retries": 3 },
                "examples": [{ "retries": 1 }]
            }
        }
    });
    let out = sanitize_schema_for_openai(&schema);
    assert_eq!(
        out.pointer("/properties/opts/default"),
        Some(&json!({ "retries": 3 }))
    );
    assert_eq!(
        out.pointer("/properties/opts/examples"),
        Some(&json!([{ "retries": 1 }]))
    );
}

#[test]
fn convert_tools_sanitizes_parameters() {
    let tools = vec![ToolDefinition {
        name: "mcp__x__y".into(),
        description: "d".into(),
        parameters: json!({
            "type": "object",
            "properties": { "ids": { "type": "array", "uniqueItems": true } }
        }),
    }];
    let out = convert_tools(&tools);
    assert!(
        out[0]
            .pointer("/function/parameters/properties/ids/uniqueItems")
            .is_none()
    );
}

#[test]
fn error_source_chain_walks_nested_sources() {
    #[derive(Debug)]
    struct Inner;
    impl std::fmt::Display for Inner {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unexpected EOF during chunk")
        }
    }
    impl std::error::Error for Inner {}

    #[derive(Debug)]
    struct Outer(Inner);
    impl std::fmt::Display for Outer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("error decoding response body")
        }
    }
    impl std::error::Error for Outer {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    let chain = error_source_chain(&Outer(Inner));
    assert!(chain.contains("error decoding response body"), "{chain}");
    assert!(chain.contains("unexpected EOF"), "{chain}");
    let err = stream_chunk_error("grokv", &chain);
    let s = err.to_string();
    assert!(s.contains("Stream:"), "{s}");
    assert!(s.contains("unexpected EOF"), "{s}");
}

#[test]
fn truncated_tool_arguments_yield_empty_object() {
    // Regression: a truncated stream yields a harmless {} instead of a panic/400.
    let parsed = parse_tool_arguments(&json!(r#"{"patchText": "@@ -1,3"#));
    assert_eq!(parsed, json!({}));
    assert_eq!(parse_tool_arguments(&json!("")), json!({}));
    assert_eq!(parse_tool_arguments(&Value::Null), json!({}));
}

#[test]
fn usage_from_chat_completion_splits_the_cached_subset_out() {
    // cached_tokens is inside prompt_tokens: it moves to cache_read, so the
    // total still equals prompt + completion.
    let usage = usage_from_chat_completion(&json!({
        "prompt_tokens": 1200,
        "completion_tokens": 40,
        "prompt_tokens_details": { "cached_tokens": 900 },
    }));
    assert_eq!(usage.input_tokens, 300);
    assert_eq!(usage.output_tokens, 40);
    assert_eq!(usage.cache_read_input_tokens, Some(900));
    assert_eq!(usage.cache_creation_input_tokens, None);
    assert_eq!(usage.total(), 1240);

    // DeepSeek's field; a cached count above the prompt is clamped.
    let deepseek = usage_from_chat_completion(&json!({
        "prompt_tokens": 100, "completion_tokens": 1, "prompt_cache_hit_tokens": 60,
    }));
    assert_eq!(
        (deepseek.input_tokens, deepseek.cache_read_input_tokens),
        (40, Some(60))
    );
    let clamped = usage_from_chat_completion(&json!({
        "prompt_tokens": 10, "prompt_tokens_details": { "cached_tokens": 50 },
    }));
    assert_eq!((clamped.input_tokens, clamped.total()), (0, 10));

    let uncached = usage_from_chat_completion(&json!({ "prompt_tokens": 5 }));
    assert_eq!(uncached.cache_read_input_tokens, None);
}

#[test]
fn stream_usage_reports_cached_prompt_as_a_cache_read() {
    use whycodes_core::types::StreamEvent;
    let event = json!({
        "choices": [],
        "usage": {
            "prompt_tokens": 162, "completion_tokens": 33,
            "prompt_tokens_details": { "cached_tokens": 128 }
        }
    });
    assert!(matches!(
        stream_usage_from_chunk(&event),
        Some(StreamEvent::Usage {
            input_tokens: 34,
            output_tokens: 33
        })
    ));
    assert!(matches!(
        stream_cache_from_chunk(&event),
        Some(StreamEvent::CacheUsage {
            creation_input_tokens: 0,
            read_input_tokens: 128
        })
    ));
    // A fully cached prompt is still a usage event.
    let all_cached = json!({ "usage": {
        "prompt_tokens": 8, "completion_tokens": 0,
        "prompt_tokens_details": { "cached_tokens": 8 }
    }});
    assert!(stream_usage_from_chunk(&all_cached).is_some());
    assert!(stream_cache_from_chunk(&json!({ "choices": [] })).is_none());
    assert!(stream_cache_from_chunk(&json!({ "usage": { "prompt_tokens": 3 } })).is_none());
}

#[test]
fn stream_usage_from_final_include_usage_chunk() {
    // OpenAI final chunk: empty choices, usage only (no finish_reason).
    let event = json!({
        "choices": [],
        "usage": { "prompt_tokens": 1500, "completion_tokens": 12 }
    });
    assert!(matches!(
        stream_usage_from_chunk(&event),
        Some(whycodes_core::types::StreamEvent::Usage {
            input_tokens: 1500,
            output_tokens: 12
        })
    ));
    assert!(stream_usage_from_chunk(&json!({ "choices": [] })).is_none());
    assert!(stream_usage_from_chunk(&json!({ "usage": 1 })).is_none());
    assert!(
        stream_usage_from_chunk(&json!({
            "usage": { "prompt_tokens": 0, "completion_tokens": 0 }
        }))
        .is_none()
    );
}

#[test]
fn attach_stream_usage_option_sets_include_usage() {
    let mut body = json!({ "model": "x", "stream": true });
    attach_stream_usage_option(&mut body);
    assert_eq!(body["stream_options"]["include_usage"], true);
}

#[test]
fn json_number_skips_non_finite_and_encodes_finite() {
    assert!(json_number(f64::NAN).is_none());
    assert!(json_number(f64::INFINITY).is_none());
    assert!(json_number(f64::NEG_INFINITY).is_none());
    assert_eq!(json_number(0.5).unwrap(), json!(0.5));

    let mut body = json!({});
    set_json_f64(&mut body, "temperature", f32::NAN);
    assert!(body.get("temperature").is_none());
    apply_sampling(
        &mut body,
        &LlmRequest {
            system: String::new(),
            messages: std::sync::Arc::from(Vec::<Message>::new()),
            tools: std::sync::Arc::from([]),
            max_tokens: None,
            temperature: Some(0.5),
            top_p: Some(0.25),
            top_k: None,
            stop_sequences: None,
            thinking: None,
            use_prompt_cache: false,
            session_key: None,
        },
    );
    // 0.5 / 0.25 are exact in f32 and f64, so they round-trip as JSON numbers.
    assert_eq!(body["temperature"], json!(0.5));
    assert_eq!(body["top_p"], json!(0.25));
}

#[test]
fn convert_messages_covers_roles_images_tool_result_and_name() {
    let req = LlmRequest {
        system: "sys".into(),
        messages: std::sync::Arc::from(vec![
            Message {
                role: Role::System,
                content: MessageContent::Text("inner-sys".into()),
                tool_call_id: None,
                name: Some("sys-name".into()),
                created_at: None,
            },
            Message {
                role: Role::User,
                content: MessageContent::Blocks(vec![
                    ContentBlock::Text {
                        text: "look".into(),
                    },
                    ContentBlock::Image {
                        source: ImageSource::Base64 {
                            media_type: "image/png".into(),
                            data: "AAAA".into(),
                        },
                    },
                    ContentBlock::Image {
                        source: ImageSource::Url {
                            url: "http://example.invalid/x.png".into(),
                        },
                    },
                    ContentBlock::ToolResult {
                        tool_use_id: "c1".into(),
                        content: "ok".into(),
                        is_error: None,
                    },
                    ContentBlock::RedactedThinking {
                        data: "opaque".into(),
                    },
                ]),
                tool_call_id: None,
                name: Some("user-fn".into()),
                created_at: None,
            },
            Message {
                role: Role::Assistant,
                content: MessageContent::Blocks(vec![ContentBlock::Image {
                    source: ImageSource::Url {
                        url: "http://example.invalid/a.png".into(),
                    },
                }]),
                tool_call_id: None,
                name: None,
                created_at: None,
            },
        ]),
        tools: std::sync::Arc::from([]),
        max_tokens: None,
        temperature: None,
        top_p: None,
        top_k: None,
        stop_sequences: None,
        thinking: None,
        use_prompt_cache: false,
        session_key: None,
    };
    let msgs = convert_messages(&req);
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(msgs[1]["role"], "system");
    assert_eq!(msgs[1]["name"], "sys-name");
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[2]["name"], "user-fn");
    let parts = msgs[2]["content"].as_array().unwrap();
    assert!(
        parts.iter().any(
            |p| p["type"] == "text" && p["text"].as_str().unwrap().contains("[tool_result c1]")
        ),
        "{parts:?}"
    );
    assert!(
        parts.iter().any(|p| p["image_url"]["url"]
            .as_str()
            .is_some_and(|u| u.starts_with("data:image/png;base64,"))),
        "{parts:?}"
    );
    assert!(
        parts
            .iter()
            .any(|p| p["image_url"]["url"] == "http://example.invalid/x.png"),
        "{parts:?}"
    );
    assert_eq!(msgs[3]["role"], "assistant");
    assert!(msgs[3]["content"].is_array());
}

#[test]
fn ensure_object_arguments_coerces_non_objects() {
    assert_eq!(ensure_object_arguments(&json!([1, 2])), json!({}));
    assert_eq!(ensure_object_arguments(&json!(7)), json!({}));
    assert_eq!(ensure_object_arguments(&json!("null")), json!({}));
    assert_eq!(
        ensure_object_arguments(&json!("{\"a\":1}")),
        json!({"a": 1})
    );
    assert!(
        arguments_stream_fragment(&json!({"q": "x"}))
            .unwrap()
            .contains("q")
    );
    assert!(arguments_stream_fragment(&json!("")).is_none());
    let events = stream_events_for_tool_call_delta(&json!({
        "index": true,
        "function": { "arguments": "{\"a\":1}" }
    }));
    assert!(matches!(
        &events[0],
        whycodes_core::types::StreamEvent::ToolUseDelta { id, .. } if id == "0"
    ));
    let events = stream_events_for_tool_call_delta(&json!({
        "index": "2",
        "function": { "arguments": "{\"a\":1}" }
    }));
    assert!(matches!(
        &events[0],
        whycodes_core::types::StreamEvent::ToolUseDelta { id, .. } if id == "2"
    ));
    assert_eq!(
        sanitize_schema_for_openai(&json!("not-an-object")),
        json!("not-an-object")
    );
    let mixed = sanitize_schema_for_openai(&json!({
        "properties": "not-an-object",
        "anyOf": "not-an-array"
    }));
    assert_eq!(mixed["properties"], json!("not-an-object"));
    assert_eq!(mixed["anyOf"], json!("not-an-array"));
    assert!(
        reasoning_text_from_delta(&json!({
            "reasoning": { "content": "   " }
        }))
        .is_none()
    );

    #[derive(Debug)]
    struct ChainErr {
        msg: &'static str,
        source: Option<Box<ChainErr>>,
    }
    impl std::fmt::Display for ChainErr {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.msg)
        }
    }
    impl std::error::Error for ChainErr {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.source.as_ref().map(|e| e as _)
        }
    }
    let mut err = ChainErr {
        msg: "leaf",
        source: None,
    };
    for i in 0..10 {
        err = ChainErr {
            msg: Box::leak(format!("e{i}").into_boxed_str()),
            source: Some(Box::new(err)),
        };
    }
    let chain = error_source_chain(&err);
    assert!(chain.contains("e1"), "{chain}");
    assert!(!chain.contains("e0"), "{chain}");
    assert!(!chain.contains("leaf"), "{chain}");
    let blocks = content_blocks_from_chat_message(&json!({
        "reasoning": { "content": "leaf" },
        "content": "hi"
    }));
    assert!(matches!(&blocks[0], ContentBlock::Thinking { text, .. } if text == "leaf"));
}

#[tokio::test]
async fn chat_sse_from_scripted_bytes_covers_pending_error_and_done_break() {
    use futures::StreamExt;
    use std::time::Duration;

    let first = b"data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}\n".to_vec();
    let rest = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"llo\"}}]}\n",
        "data: [DONE]\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"ignored\"}}]}\n",
    )
    .as_bytes()
    .to_vec();
    let mut stream = chat_sse_from_bytes(
        scripted_bytes([Ok(first), Err("chunk fail".into()), Ok(rest.clone())]),
        "openai",
    );
    let mut text = String::new();
    let mut saw_err = false;
    let mut saw_stop = false;
    while let Some(ev) = stream.next().await {
        match ev {
            Ok(StreamEvent::TextDelta { text: d }) => text.push_str(&d),
            Ok(StreamEvent::MessageStop) => saw_stop = true,
            Err(_) => saw_err = true,
            _ => {}
        }
    }
    assert!(saw_err);
    assert_eq!(text, "hello");
    assert!(saw_stop);

    let mut delayed = chat_sse_from_bytes(
        Box::pin(async_stream::stream! {
            yield Ok(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n".to_vec());
            tokio::time::sleep(Duration::from_millis(5)).await;
            yield Ok(b"data: [DONE]\nextra-without-newline".to_vec());
        }),
        "openai",
    );
    let mut text = String::new();
    let mut saw_stop = false;
    while let Some(ev) = delayed.next().await {
        match ev.unwrap() {
            StreamEvent::TextDelta { text: d } => text.push_str(&d),
            StreamEvent::MessageStop => saw_stop = true,
            _ => {}
        }
    }
    assert_eq!(text, "hi");
    assert!(saw_stop);
}

#[tokio::test]
async fn chat_sse_keeps_multibyte_text_split_across_chunks() {
    // A network chunk boundary can land inside `ş` (0xC5 0x9F). Decoding each
    // chunk alone used to paint two U+FFFD for it.
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"Merhaba, şöyle güzel\"}}]}\n\
                data: [DONE]\n";
    let bytes = body.as_bytes();
    let cut = body.find('ş').expect("ş") + 1;
    let mut stream = chat_sse_from_bytes(
        scripted_bytes([Ok(bytes[..cut].to_vec()), Ok(bytes[cut..].to_vec())]),
        "openai",
    );
    let mut text = String::new();
    while let Some(ev) = stream.next().await {
        if let Ok(StreamEvent::TextDelta { text: d }) = ev {
            text.push_str(&d);
        }
    }
    assert_eq!(text, "Merhaba, şöyle güzel");
}

#[tokio::test]
async fn chat_sse_reports_the_finish_reason() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"half an ans\"}}]}\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n",
        "data: [DONE]\n",
    );
    let mut stream = chat_sse_from_bytes(scripted_bytes([Ok(body.as_bytes().to_vec())]), "openai");
    let mut reasons = Vec::new();
    while let Some(ev) = stream.next().await {
        if let StreamEvent::MessageDelta { delta } = ev.unwrap() {
            reasons.push(delta["stop_reason"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(reasons, ["length"]);
}

#[tokio::test]
async fn chat_sse_errors_when_the_stream_ends_mid_answer() {
    // Seen behind a local gateway: the upstream resets mid-reasoning and the
    // gateway closes cleanly, with neither `finish_reason` nor `[DONE]`.
    let body = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Update cli\"}}]}\n";
    let mut stream = chat_sse_from_bytes(scripted_bytes([Ok(body.as_bytes().to_vec())]), "zcode");
    let mut last = None;
    while let Some(ev) = stream.next().await {
        last = Some(ev);
    }
    let err = last.expect("events").expect_err("truncation is an error");
    let class = crate::classify(&err);
    assert_eq!(class.kind, crate::ErrorKind::Network);
    assert!(class.retryable);
}

#[tokio::test]
async fn chat_sse_reports_cached_prompt_tokens() {
    let body = concat!(
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":162,\"completion_tokens\":33,",
        "\"prompt_tokens_details\":{\"cached_tokens\":128}}}\n",
        "data: [DONE]\n",
    );
    let mut stream = chat_sse_from_bytes(scripted_bytes([Ok(body.as_bytes().to_vec())]), "openai");
    let mut usage = whycodes_core::types::Usage::default();
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            StreamEvent::Usage {
                input_tokens,
                output_tokens,
            } => usage.absorb_stream(input_tokens, output_tokens),
            StreamEvent::CacheUsage {
                creation_input_tokens,
                read_input_tokens,
            } => usage.absorb_stream_cache(creation_input_tokens, read_input_tokens),
            _ => {}
        }
    }
    assert_eq!(
        (usage.input_tokens, usage.cache_read_input_tokens),
        (34, Some(128))
    );
    assert_eq!(usage.total(), 195);
}

/// (thinking, text) of a whole SSE body.
async fn sse_thinking_and_text(body: &str) -> (String, String) {
    let mut stream = chat_sse_from_bytes(scripted_bytes([Ok(body.as_bytes().to_vec())]), "openai");
    let (mut thinking, mut text) = (String::new(), String::new());
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            StreamEvent::ThinkingDelta { text: d } => thinking.push_str(&d),
            StreamEvent::TextDelta { text: d } => text.push_str(&d),
            _ => {}
        }
    }
    (thinking, text)
}

#[tokio::test]
async fn chat_sse_moves_a_leading_think_tag_to_thinking() {
    // A `reasoning` field and an inline tag in one response both count.
    let closed = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning\":\"field \"}}]}\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"<think>check main.rs\"}}]}\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"</think>It prints hi.\"}}]}\n",
        "data: [DONE]\n",
    );
    assert_eq!(
        sse_thinking_and_text(closed).await,
        ("field check main.rs".into(), "It prints hi.".into())
    );

    // No `[DONE]` and the tag never closes: the thought is also the answer.
    let unclosed = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"<think>It prints hi.\"}}]}\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n",
    );
    assert_eq!(
        sse_thinking_and_text(unclosed).await,
        ("It prints hi.".into(), "It prints hi.".into())
    );
}

fn assistant(blocks: Vec<ContentBlock>) -> Message {
    Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(blocks),
        tool_call_id: None,
        name: None,
        created_at: None,
    }
}

fn thinking(text: &str) -> ContentBlock {
    ContentBlock::Thinking {
        text: text.into(),
        signature: None,
    }
}

fn reasoning_request() -> LlmRequest {
    req_with(vec![
        Message {
            role: Role::User,
            content: MessageContent::Text("q".into()),
            tool_call_id: None,
            name: None,
            created_at: None,
        },
        // Thinking only: becomes `content: null` + `reasoning_content`.
        assistant(vec![thinking("only thoughts")]),
        assistant(vec![
            thinking("plan the call"),
            ContentBlock::ToolUse {
                id: "c1".into(),
                name: "read".into(),
                input: serde_json::json!({"path": "a"}),
            },
        ]),
        assistant(vec![
            thinking("why"),
            ContentBlock::Text {
                text: "answer".into(),
            },
        ]),
    ])
}

fn sent(model: &str) -> Vec<Value> {
    let req = reasoning_request();
    chat_completions_body(&req, model, convert_messages(&req))["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[test]
fn reasoning_is_replayed_to_thinking_tool_models() {
    for model in [
        "deepseek-chat",
        "deepseek-v4",
        "kimi-k2-thinking",
        "qwq-32b",
        "glm-4.6",
    ] {
        let messages = sent(model);
        let replayed = messages
            .iter()
            .filter(|m| m.get("reasoning_content").is_some())
            .count();
        assert_eq!(replayed, 3, "{model}: {messages:#?}");
        assert!(replays_reasoning(model));
    }
}

#[test]
fn mistral_and_deepseek_reasoner_never_get_reasoning_back() {
    for model in [
        "mistral-large-latest",
        "mistralai/codestral-2508",
        "magistral-medium",
        "deepseek-reasoner",
        "deepseek/deepseek-r1",
    ] {
        assert!(!replays_reasoning(model), "{model}");
        let messages = sent(model);
        assert!(
            messages
                .iter()
                .all(|m| m.get("reasoning_content").is_none()),
            "{model}: {messages:#?}"
        );
        // The thinking-only turn would be an empty assistant message: dropped.
        // The tool-call and text turns stay.
        let roles: Vec<&str> = messages.iter().filter_map(|m| m["role"].as_str()).collect();
        assert_eq!(
            roles,
            ["system", "user", "assistant", "assistant"],
            "{model}"
        );
        assert_eq!(messages[2]["tool_calls"][0]["id"], "c1");
        assert_eq!(messages[3]["content"], "answer");
    }
}

#[test]
fn compaction_block_is_sent_as_summary_text() {
    let req = req_with(vec![Message {
        role: Role::Assistant,
        content: MessageContent::Blocks(vec![
            whycodes_core::types::ContentBlock::compaction_from_raw(serde_json::json!({
                "type": "compaction", "content": "the summary", "signature": "sig"
            }))
            .unwrap(),
        ]),
        tool_call_id: None,
        name: None,
        created_at: None,
    }]);
    let msgs = convert_messages(&req);
    assert_eq!(
        msgs[1]["content"].as_str().unwrap(),
        "[Earlier conversation summary]\nthe summary"
    );
}

#[tokio::test]
async fn chat_sse_keeps_a_finished_answer_when_the_connection_resets() {
    // `finish_reason` arrived, then the gateway reset before `[DONE]`.
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"all done\"}}]}\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n",
    );
    let mut stream = chat_sse_from_bytes(
        scripted_bytes([Ok(body.as_bytes().to_vec()), Err("connection reset".into())]),
        "zcode",
    );
    let mut text = String::new();
    while let Some(ev) = stream.next().await {
        if let StreamEvent::TextDelta { text: d } = ev.expect("no error after finish") {
            text.push_str(&d);
        }
    }
    assert_eq!(text, "all done");
}

#[test]
fn agent_note_name_never_reaches_the_provider() {
    let note = Message {
        role: Role::User,
        content: MessageContent::Text("the tool failed".into()),
        tool_call_id: None,
        name: Some(whycodes_core::types::AGENT_NOTE_NAME.into()),
        created_at: None,
    };
    let out = convert_messages(&req_with(vec![note]));
    let user = out
        .iter()
        .find(|m| m["role"] == "user")
        .expect("user message");
    assert!(user.get("name").is_none(), "{user}");
    assert_eq!(user["content"], "the tool failed");
}

#[tokio::test]
async fn an_error_chunk_mid_stream_is_reported_not_dropped() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n",
        "data: {\"error\":{\"code\":429,\"type\":\"rate_limit_error\",\"message\":\"slow down\"}}\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"error\"}]}\n",
    );
    let mut stream = chat_sse_from_bytes(scripted_bytes([Ok(body.as_bytes().to_vec())]), "gw");
    let mut error = None;
    let mut finished = false;
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            StreamEvent::Error { message } => error = Some(message),
            StreamEvent::MessageDelta { .. } => finished = true,
            _ => {}
        }
    }
    let message = error.expect("the error reaches the agent");
    assert_eq!(message, "(429 rate_limit_error) slow down");
    assert!(!finished, "nothing after the error is read");
}

#[test]
fn stream_error_message_keeps_what_there_is() {
    let msg = |v: serde_json::Value| stream_error_message(&v);
    assert_eq!(msg(serde_json::json!({"message": "boom"})), "boom");
    assert_eq!(
        msg(serde_json::json!({"type": "overloaded"})),
        "(overloaded) provider error"
    );
    assert_eq!(msg(serde_json::json!({"code": true})), "provider error");
}

#[tokio::test]
async fn chat_sse_reads_data_lines_without_the_optional_space() {
    let body = concat!(
        "data:{\"choices\":[{\"delta\":{\"content\":\"tight\"}}]}
",
        "data:[DONE]
",
    );
    let mut stream = chat_sse_from_bytes(scripted_bytes([Ok(body.as_bytes().to_vec())]), "openai");
    let mut text = String::new();
    let mut stopped = false;
    while let Some(ev) = stream.next().await {
        match ev.unwrap() {
            StreamEvent::TextDelta { text: t } => text.push_str(&t),
            StreamEvent::MessageStop => stopped = true,
            _ => {}
        }
    }
    assert_eq!(text, "tight");
    assert!(stopped);
    assert_eq!(sse_data("event: x"), None);
    assert_eq!(sse_data("data:  two"), Some(" two"));
}
