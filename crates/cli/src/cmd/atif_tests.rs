use super::*;
use serde_json::json;

fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn usage(input: u64, output: u64, cached: Option<u64>) -> TurnEvent {
    TurnEvent::Usage(Usage {
        input_tokens: input,
        output_tokens: output,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: cached,
    })
}

#[test]
fn the_prompt_is_written_before_any_model_call() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trajectory.json");
    let _rec = AtifRecorder::new(&path, "s1", "m1", "fix the bug");

    let doc = read(&path);
    assert_eq!(doc["schema_version"], "ATIF-v1.7");
    assert_eq!(doc["session_id"], "s1");
    assert_eq!(doc["agent"]["name"], "whycodes");
    assert_eq!(doc["agent"]["model_name"], "m1");
    assert_eq!(doc["steps"][0]["step_id"], 1);
    assert_eq!(doc["steps"][0]["source"], "user");
    assert_eq!(doc["steps"][0]["message"], "fix the bug");
    assert_eq!(doc["final_metrics"]["total_steps"], 1);
    assert!(doc.get("notes").is_none());
}

#[test]
fn each_model_call_is_one_step_with_its_tools_and_usage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.json");
    let mut rec = AtifRecorder::new(&path, "s", "m", "task");

    rec.on_event(&TurnEvent::ThinkingDelta("look ".into()));
    rec.on_event(&TurnEvent::ThinkingDelta("first".into()));
    rec.on_event(&TurnEvent::TextDelta("Reading.".into()));
    rec.on_event(&TurnEvent::ToolStart {
        id: "c1".into(),
        name: "read".into(),
        input: json!({"path": "a.rs"}),
    });
    rec.on_event(&TurnEvent::ToolStart {
        id: "c2".into(),
        name: "bash".into(),
        input: json!("ls"),
    });
    rec.on_event(&usage(100, 20, Some(60)));
    rec.on_event(&TurnEvent::ToolEnd {
        id: "c1".into(),
        content: "fn main() {}".into(),
        is_error: false,
    });
    rec.on_event(&TurnEvent::ToolEnd {
        id: "c2".into(),
        content: "no such file".into(),
        is_error: true,
    });
    // The second call: new output after the results opens step 3.
    rec.on_event(&TurnEvent::Status("ignored".into()));
    rec.on_event(&TurnEvent::TextDelta("Done.".into()));
    rec.on_event(&usage(10, 5, None));
    rec.finish(None);

    let doc = read(&path);
    let steps = doc["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);

    let first = &steps[1];
    assert_eq!(first["step_id"], 2);
    assert_eq!(first["source"], "agent");
    assert_eq!(first["message"], "Reading.");
    assert_eq!(first["reasoning_content"], "look first");
    assert_eq!(first["llm_call_count"], 1);
    assert_eq!(first["tool_calls"][0]["tool_call_id"], "c1");
    assert_eq!(first["tool_calls"][0]["function_name"], "read");
    assert_eq!(first["tool_calls"][0]["arguments"], json!({"path": "a.rs"}));
    assert_eq!(first["tool_calls"][1]["arguments"], json!({"input": "ls"}));
    assert_eq!(
        first["metrics"],
        json!({"prompt_tokens": 160, "completion_tokens": 20, "cached_tokens": 60})
    );
    let results = first["observation"]["results"].as_array().unwrap();
    assert_eq!(results[0]["source_call_id"], "c1");
    assert_eq!(results[0]["content"], "fn main() {}");
    assert!(results[0].get("extra").is_none());
    assert_eq!(results[1]["extra"], json!({"is_error": true}));

    let second = &steps[2];
    assert_eq!(second["step_id"], 3);
    assert_eq!(second["message"], "Done.");
    assert!(second.get("tool_calls").is_none());
    assert!(second.get("reasoning_content").is_none());

    assert_eq!(
        doc["final_metrics"],
        json!({
            "total_prompt_tokens": 170,
            "total_completion_tokens": 25,
            "total_cached_tokens": 60,
            "total_steps": 3
        })
    );
    assert!(steps[0]["timestamp"].as_str().unwrap().ends_with('Z'));
}

#[test]
fn the_open_step_is_on_disk_after_a_tool_result() {
    // A run killed mid-call keeps everything up to its last tool result.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.json");
    let mut rec = AtifRecorder::new(&path, "s", "m", "task");
    rec.on_event(&TurnEvent::ToolStart {
        id: "c1".into(),
        name: "bash".into(),
        input: json!({"command": "make"}),
    });
    rec.on_event(&TurnEvent::ToolEnd {
        id: "c1".into(),
        content: "ok".into(),
        is_error: false,
    });

    let doc = read(&path);
    assert_eq!(doc["steps"].as_array().unwrap().len(), 2);
    assert_eq!(
        doc["steps"][1]["observation"]["results"][0]["content"],
        "ok"
    );
    assert_eq!(doc["final_metrics"]["total_steps"], 2);
}

#[test]
fn a_result_for_a_call_of_another_step_names_no_call() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.json");
    let mut rec = AtifRecorder::new(&path, "s", "m", "task");
    rec.on_event(&TurnEvent::ToolEnd {
        id: "elsewhere".into(),
        content: "late".into(),
        is_error: false,
    });
    rec.finish(None);

    let doc = read(&path);
    let result = &doc["steps"][1]["observation"]["results"][0];
    assert!(result.get("source_call_id").is_none());
    assert_eq!(result["content"], "late");
}

#[test]
fn a_discarded_draft_is_taken_back_off_the_step() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.json");
    let mut rec = AtifRecorder::new(&path, "s", "m", "task");
    // Nothing open yet: nothing to take back.
    rec.on_event(&TurnEvent::DraftDiscarded {
        text: "x".into(),
        thinking: String::new(),
    });
    rec.on_event(&TurnEvent::ThinkingDelta("plan".into()));
    rec.on_event(&TurnEvent::TextDelta("keep drop".into()));
    rec.on_event(&TurnEvent::DraftDiscarded {
        text: " drop".into(),
        thinking: "plan".into(),
    });
    // A draft that does not end the text leaves it alone.
    rec.on_event(&TurnEvent::DraftDiscarded {
        text: "missing".into(),
        thinking: "gone".into(),
    });
    rec.finish(None);

    let doc = read(&path);
    assert_eq!(doc["steps"][1]["message"], "keep");
    assert!(doc["steps"][1].get("reasoning_content").is_none());
}

#[test]
fn a_failed_run_says_why_in_notes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.json");
    let mut rec = AtifRecorder::new(&path, "s", "m", "task");
    rec.on_event(&TurnEvent::TextDelta("partial".into()));
    rec.finish(Some("provider timed out"));

    let doc = read(&path);
    assert_eq!(doc["notes"], "run ended with an error: provider timed out");
    assert_eq!(doc["steps"][1]["message"], "partial");
}

#[test]
fn an_unwritable_path_does_not_stop_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing-dir").join("t.json");
    let mut rec = AtifRecorder::new(&path, "s", "m", "task");
    rec.on_event(&usage(1, 1, None));
    rec.finish(None);
    assert!(!path.exists());
}

#[test]
fn a_call_that_writes_nothing_still_gets_a_step_for_its_usage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.json");
    let mut rec = AtifRecorder::new(&path, "s", "m", "task");
    rec.on_event(&TurnEvent::TextDelta("one".into()));
    rec.on_event(&usage(5, 1, None));
    rec.on_event(&usage(7, 0, None));
    rec.finish(None);

    let doc = read(&path);
    assert_eq!(doc["steps"].as_array().unwrap().len(), 3);
    assert_eq!(doc["steps"][2]["message"], "");
    assert_eq!(doc["steps"][2]["metrics"]["prompt_tokens"], 7);
}
