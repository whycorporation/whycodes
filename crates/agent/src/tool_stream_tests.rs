use super::*;
use serde_json::json;

#[test]
fn openai_style_stream_merges_index_deltas() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use(
        "call_abc".into(),
        "websearch".into(),
        Value::String(String::new()),
    );
    a.on_tool_use_delta("0", r#"{"query":"#);
    a.on_tool_use_delta("0", r#""nuxt latest"}"#);
    let calls = a.finish();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "websearch");
    assert_eq!(calls[0].arguments["query"], "nuxt latest");
}

#[test]
fn first_chunk_may_include_full_json_string() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use(
        "c1".into(),
        "websearch".into(),
        Value::String(r#"{"query":"nuxt"}"#.into()),
    );
    let calls = a.finish();
    assert_eq!(calls[0].arguments["query"], "nuxt");
}

#[test]
fn anthropic_style_empty_id_deltas() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("tu_1".into(), "bash".into(), json!({}));
    a.on_tool_use_delta("", r#"{"command":"#);
    a.on_tool_use_delta("", r#""ls"}"#);
    let calls = a.finish();
    assert_eq!(calls[0].arguments["command"], "ls");
}

#[test]
fn parallel_tools_by_index() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("c0".into(), "a".into(), Value::Null);
    a.on_tool_use("c1".into(), "b".into(), Value::Null);
    a.on_tool_use_delta("1", r#"{"x":1}"#);
    a.on_tool_use_delta("0", r#"{"y":2}"#);
    let calls = a.finish();
    assert_eq!(calls[0].arguments["y"], 2);
    assert_eq!(calls[1].arguments["x"], 1);
}

#[test]
fn pre_parsed_object_kept_without_deltas() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("c".into(), "read".into(), json!({"path": "x.rs"}));
    let calls = a.finish();
    assert_eq!(calls[0].arguments["path"], "x.rs");
}

#[test]
fn empty_tool_use_id_is_filled_on_finish() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use(String::new(), "read".into(), json!({"path": "a.rs"}));
    let calls = a.finish();
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].id.is_empty());
    assert_eq!(calls[0].name, "read");
}

#[test]
fn finish_keeps_non_empty_id_and_null_args_become_object() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("keep-me".into(), "read".into(), Value::Null);
    let snaps = a.pending_snapshots();
    assert_eq!(snaps[0].2, "");
    assert!(a.last_updated().is_some());
    let calls = a.finish();
    assert_eq!(calls[0].id, "keep-me");
    assert!(calls[0].arguments.is_object());
}

#[test]
fn empty_assembler_and_non_object_input() {
    let a = ToolCallAssembler::new();
    assert!(a.is_empty());
    assert!(a.pending_snapshots().is_empty());
    assert!(a.last_updated().is_none());

    let mut a = ToolCallAssembler::new();
    a.on_tool_use("n1".into(), "read".into(), json!(12));
    a.on_tool_use_delta("n1", "");
    a.on_tool_use_delta("missing", r#"{"path":"x"}"#);
    a.active = None;
    a.on_tool_use_delta("", r#"{"ignored":true}"#);
    a.on_tool_use_delta("0", r#"{"path":"x.rs"}"#);
    let snaps = a.pending_snapshots();
    assert_eq!(snaps.len(), 1);
    assert!(snaps[0].2.contains("path") || snaps[0].2.contains("12"));
    let last = a.last_updated().expect("active");
    assert_eq!(last.0, "n1");
    let calls = a.finish();
    assert_eq!(calls.len(), 1);
}

#[test]
fn numeric_alias_id_inserts_key_on_delta() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("n1".into(), "read".into(), json!({}));
    a.on_tool_use_delta("00", r#"{"path":"x.rs"}"#);
    let snaps = a.pending_snapshots();
    assert_eq!(snaps.len(), 1);
    assert!(snaps[0].2.contains("path"), "{snaps:?}");
    let calls = a.finish();
    assert_eq!(calls.len(), 1);
}

#[test]
fn pending_snapshots_use_preparsed_object() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("c".into(), "read".into(), json!({"path": "x.rs"}));
    let snaps = a.pending_snapshots();
    assert!(snaps[0].2.contains("x.rs"), "{snaps:?}");
    a.on_tool_use("c2".into(), "grep".into(), Value::Null);
    let snaps = a.pending_snapshots();
    assert_eq!(snaps.len(), 2);
    assert!(snaps[1].2.is_empty());
    let calls = a.finish();
    assert_eq!(calls[1].arguments, json!({}));
}

#[test]
fn named_id_delta_reuses_existing_key() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("call_abc".into(), "read".into(), json!({}));
    a.on_tool_use_delta("call_abc", r#"{"path":"x.rs"}"#);
    a.on_tool_use_delta("call_abc", r#""}"#);
    let snaps = a.pending_snapshots();
    assert_eq!(snaps[0].0, "call_abc");
    assert!(snaps[0].2.contains("path"), "{snaps:?}");
    let calls = a.finish();
    assert_eq!(calls.len(), 1);
}

#[test]
fn new_named_alias_id_inserts_when_active_is_set() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("n1".into(), "read".into(), json!({}));
    a.on_tool_use_delta("alias-x", r#"{"path":"x.rs"}"#);
    let snaps = a.pending_snapshots();
    assert_eq!(snaps.len(), 1);
    assert!(snaps[0].2.contains("path"), "{snaps:?}");
    a.on_tool_use_delta("alias-x", r#","offset":1}"#);
    let calls = a.finish();
    assert_eq!(calls.len(), 1);
}

#[test]
fn repeated_start_with_the_same_id_continues_the_call() {
    // grokv: every chunk of one call repeats id + name.
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("call-0".into(), "write".into(), json!(""));
    a.on_tool_use("call-1".into(), "read".into(), json!(""));
    a.on_tool_use(
        "call-0".into(),
        "write".into(),
        json!(r#"{"path":"notes.txt","content":"1. Apple"}"#),
    );
    a.on_tool_use(
        "call-1".into(),
        "read".into(),
        json!(r#"{"path":"calc.py"}"#),
    );
    let calls = a.finish();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0].name, "write");
    assert_eq!(calls[0].arguments["path"], "notes.txt");
    assert_eq!(calls[1].name, "read");
    assert_eq!(calls[1].arguments["path"], "calc.py");
}

#[test]
fn repeated_start_merges_fragments_cumulative_args_and_objects() {
    let mut a = ToolCallAssembler::new();
    // Fragments append; a cumulative repeat replaces instead of doubling.
    a.on_tool_use("c".into(), String::new(), json!(r#"{"path":"#));
    a.on_tool_use("c".into(), "read".into(), json!(r#""a.rs"}"#));
    a.on_tool_use("c".into(), "read".into(), json!(r#"{"path":"a.rs"}"#));
    a.on_tool_use("c".into(), "ignored".into(), Value::Null);
    a.on_tool_use("c".into(), "read".into(), json!(7));
    let calls = a.finish();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "read", "an empty name is filled once");

    let mut b = ToolCallAssembler::new();
    b.on_tool_use("o".into(), "bash".into(), json!(""));
    b.on_tool_use("o".into(), "bash".into(), json!({"command": "ls"}));
    let calls = b.finish();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].arguments["command"], "ls");
}

#[test]
fn shell_and_edit_argument_aliases_get_their_real_names() {
    let finish = |name: &str, args: Value| {
        let mut a = ToolCallAssembler::new();
        a.on_tool_use("c".into(), name.into(), args);
        a.finish().remove(0).arguments
    };
    assert_eq!(
        finish("bash", json!({"cmd": "ls", "timeoutSeconds": 5})),
        json!({"command": "ls", "timeout": 5})
    );
    assert_eq!(
        finish(
            "edit",
            json!({"file_path": "a", "old_str": "x", "newString": "y"})
        ),
        json!({"path": "a", "old_string": "x", "new_string": "y"})
    );
    // The real name wins, and other tools' arguments are not touched.
    let both = json!({"command": "ls", "cmd": "rm"});
    assert_eq!(finish("bash", both.clone()), both);
    let mcp = json!({"cmd": "ls", "old_str": "x"});
    assert_eq!(finish("srv_run", mcp.clone()), mcp);
}

#[test]
fn file_path_becomes_path_for_built_in_file_tools_only() {
    let mut a = ToolCallAssembler::new();
    a.on_tool_use("r".into(), "read".into(), json!({"file_path": "main.rs"}));
    a.on_tool_use("e".into(), "edit".into(), Value::String(String::new()));
    a.on_tool_use_delta("e", r#"{"filepath":"a.rs","new_string":"x"}"#);
    a.on_tool_use(
        "w".into(),
        "write".into(),
        json!({"path": "keep.rs", "file": "other.rs"}),
    );
    a.on_tool_use(
        "m".into(),
        "srv_open".into(),
        json!({"file_path": "mcp.rs"}),
    );
    a.on_tool_use("s".into(), "read".into(), Value::String("[1]".into()));
    let calls = a.finish();
    assert_eq!(calls[0].arguments, json!({"path": "main.rs"}));
    assert_eq!(
        calls[1].arguments,
        json!({"path": "a.rs", "new_string": "x"})
    );
    // An explicit `path` wins; the alias is left alone.
    assert_eq!(
        calls[2].arguments,
        json!({"path": "keep.rs", "file": "other.rs"})
    );
    // MCP / plugin tools keep their own argument names.
    assert_eq!(calls[3].arguments, json!({"file_path": "mcp.rs"}));
    // Arguments that are not an object get no invented `path`.
    assert!(calls[4].arguments.get("path").is_none());
}
