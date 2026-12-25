use super::*;
use crate::permission::PermissionPrompter;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use whycodes_core::Tool;
use whycodes_core::types::{
    AgentInfo, AgentMode, ApprovalMode, PermissionAction, PermissionSet, ToolCall,
};

fn info(name: &str) -> AgentInfo {
    AgentInfo {
        name: name.to_string(),
        description: format!("Test agent: {name}"),
        mode: AgentMode::Primary,
        permission: PermissionSet {
            allowed_tools: None,
            denied_tools: None,
            allow_file_writes: true,
            allow_network: true,
            allow_shell: true,
            allowed_paths: None,
            rules: Default::default(),
        },
        model: None,
        system_prompt: Some("You are a test agent.".to_string()),
        temperature: Some(0.5),
        top_p: None,
    }
}

fn agent() -> Agent {
    Agent::new(info("build"))
}

fn tc(name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: "t1".into(),
        name: name.into(),
        arguments: args,
    }
}

fn session_ctx(agent: &Agent) -> (Session, ToolContext) {
    let session = Session::new(std::path::PathBuf::from("/work/proj"), "test".into());
    let ctx = agent.tool_context(&session);
    (session, ctx)
}

struct CountingDenyPrompter {
    asks: AtomicUsize,
}

impl PermissionPrompter for CountingDenyPrompter {
    fn ask<'a>(
        &'a self,
        _tool_name: &'a str,
        _detail: &'a str,
    ) -> crate::permission::PermissionAskFuture<'a> {
        Box::pin(async move {
            self.asks.fetch_add(1, Ordering::SeqCst);
            false
        })
    }
}

struct FlakyRead {
    hits: Arc<AtomicUsize>,
}

impl whycodes_core::Tool for FlakyRead {
    fn name(&self) -> &str {
        "read"
    }
    fn description(&self) -> &str {
        "flaky"
    }
    fn parameters(&self) -> serde_json::Value {
        json!({"type": "object"})
    }
    fn execute<'a>(
        &'a self,
        _args: serde_json::Value,
        _ctx: &'a whycodes_core::ToolContext,
    ) -> whycodes_core::ToolFuture<'a> {
        let hits = Arc::clone(&self.hits);
        Box::pin(async move {
            let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
            if n < 3 {
                ToolResult {
                    tool_call_id: String::new(),
                    content: format!("transient fail {n}"),
                    is_error: true,
                }
            } else {
                ToolResult {
                    tool_call_id: String::new(),
                    content: "ok".into(),
                    is_error: false,
                }
            }
        })
    }
}

#[test]
fn retryable_skips_policy_and_question() {
    let err = |c: &str| ToolResult {
        tool_call_id: "t".into(),
        content: c.into(),
        is_error: true,
    };
    assert!(!tool_error_is_retryable(
        "read",
        &ToolResult {
            tool_call_id: "t".into(),
            content: "ok".into(),
            is_error: false,
        }
    ));
    assert!(tool_error_is_retryable("read", &err("transient fail 1")));
    // Argument errors repeat identically; retrying them only burns steps.
    assert!(!tool_error_is_retryable(
        "read",
        &err("Missing required parameter `path`.")
    ));
    assert!(!tool_error_is_retryable(
        "nope",
        &err("Unknown tool: 'nope'.")
    ));
    assert!(!tool_error_is_retryable("question", &err("do not ask")));
    assert!(!tool_error_is_retryable("bash", &err("exit 101")));
    assert!(!tool_error_is_retryable(
        "shell",
        &err("Command timed out after 3 seconds")
    ));
    assert!(!tool_error_is_retryable("task", &err("subagent failed")));
    assert!(!tool_error_is_retryable("swarm", &err("x")));
    assert!(!tool_error_is_retryable("bg", &err("x")));
    assert!(!tool_error_is_retryable("schedule", &err("x")));
    assert!(!tool_error_is_retryable("worktree", &err("x")));
    assert!(!tool_error_is_retryable("todowrite", &err("x")));
    assert!(!tool_error_is_retryable("todo", &err("x")));
    assert!(!tool_error_is_retryable("todoread", &err("x")));
    assert!(!tool_error_is_retryable("checkpoint", &err("x")));
    assert!(!tool_error_is_retryable("rewind", &err("x")));
    assert!(!tool_error_is_retryable(
        "read",
        &err("Permission denied for tool 'read'.")
    ));
    assert!(!tool_error_is_retryable("bash", &err("user denied")));
    assert!(!tool_error_is_retryable(
        "bash",
        &err("denied:headless for tool 'bash'.")
    ));
    assert!(!tool_error_is_retryable("bash", &err("doom loop")));
    assert!(!tool_error_is_retryable("bash", &err("cannot be approved")));
    assert!(!tool_error_is_retryable("bash", &err("catastrophic")));
    assert!(!tool_error_is_retryable(
        "bash",
        &err("Refused: catastrophic")
    ));
    assert_eq!(AUTO_TOOL_RETRY_LIMIT, 2);
}

#[tokio::test]
async fn dispatch_tool_special_names_via_permission() {
    let mut a = agent();
    a.swarm_enabled = false;
    let (session, ctx) = session_ctx(&a);

    let bg = a
        .execute_with_permission(
            &tc("bg", json!({"action": "list"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(bg.content.contains("No background jobs"), "{bg:?}");

    let search = a
        .execute_with_permission(
            &tc("tool_search", json!({"action": "list"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(!search.is_error, "{search:?}");

    let wt = a
        .execute_with_permission(
            &tc("worktree", json!({"action": "nope"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(wt.is_error, "{wt:?}");

    let sched = a
        .execute_with_permission(
            &tc("schedule", json!({})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(sched.is_error, "{sched:?}");

    let task = a
        .execute_with_permission(
            &tc("task", json!({})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(task.is_error, "{task:?}");

    let swarm = a
        .execute_with_permission(
            &tc("swarm", json!({"tasks": [{"goal": "x"}]})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(swarm.is_error, "{swarm:?}");
    assert!(
        swarm.content.to_lowercase().contains("disabled"),
        "{swarm:?}"
    );

    let bg_shell = a
        .execute_with_permission(
            &tc("bash", json!({"command": "", "background": true})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(bg_shell.is_error, "{bg_shell:?}");
    assert!(
        bg_shell.content.to_lowercase().contains("command"),
        "{bg_shell:?}"
    );
}

#[tokio::test]
async fn fail_closed_ask_denies_without_executing_write() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("must-not-exist.txt");
    let mut write_info = info("build");
    write_info
        .permission
        .rules
        .insert("write".into(), PermissionAction::Ask);
    let mut a = Agent::new(write_info);
    a.set_fail_closed_ask(true);
    a.set_approval_mode(ApprovalMode::Auto);
    let _ = Agent::new(info("build")).with_fail_closed_ask(true);
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let result = a
        .execute_with_permission(
            &tc(
                "write",
                json!({"path": "must-not-exist.txt", "content": "nope"}),
            ),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(result.is_error, "{result:?}");
    assert!(
        result.content.contains("denied:headless"),
        "{}",
        result.content
    );
    assert!(!target.exists(), "ask-gated write must not run");
}

#[tokio::test]
async fn confirm_class_bash_denied_by_prompter() {
    let prompter = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut a = Agent::new(info("build")).with_permission_prompter(prompter.clone());
    a.set_approval_mode(ApprovalMode::Manual);
    let (session, ctx) = session_ctx(&a);
    let result = a
        .execute_with_permission(
            &tc("bash", json!({"command": "rm -rf /tmp/scratch"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(prompter.asks.load(Ordering::SeqCst), 1);
    assert!(
        result.content.contains("User denied permission"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn shell_rule_deny_allow_and_ask() {
    let mut deny_info = info("build");
    deny_info
        .permission
        .rules
        .insert("bash(git *)".into(), PermissionAction::Deny);
    let deny = Agent::new(deny_info);
    let (session, ctx) = session_ctx(&deny);
    let denied = deny
        .execute_with_permission(
            &tc("bash", json!({"command": "git status"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(denied.is_error, "{denied:?}");
    assert!(
        denied.content.contains("Permission denied for shell"),
        "{}",
        denied.content
    );

    let asks = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut allow_info = info("build");
    allow_info
        .permission
        .rules
        .insert("bash(git *)".into(), PermissionAction::Allow);
    let mut allow = Agent::new(allow_info).with_permission_prompter(asks.clone());
    allow.set_approval_mode(ApprovalMode::Manual);
    // Allowed means it really runs: keep its cwd (and any scratch log) in a tempdir.
    let dir = tempfile::tempdir().unwrap();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = allow.tool_context(&session);
    let _ = allow
        .execute_with_permission(
            &tc("bash", json!({"command": "git status"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 0);

    let ask_p = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut ask_info = info("build");
    ask_info
        .permission
        .rules
        .insert("bash(git status)".into(), PermissionAction::Ask);
    let mut ask_agent = Agent::new(ask_info).with_permission_prompter(ask_p.clone());
    ask_agent.set_approval_mode(ApprovalMode::Manual);
    let (session, ctx) = session_ctx(&ask_agent);
    let asked = ask_agent
        .execute_with_permission(
            &tc("bash", json!({"command": "git status"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(ask_p.asks.load(Ordering::SeqCst), 1);
    assert!(
        asked.content.contains("User denied permission"),
        "{}",
        asked.content
    );
}

#[tokio::test]
async fn intent_refuse_and_confirm_deny() {
    let ask = Agent::new(info("ask"));
    let (session, ctx) = session_ctx(&ask);
    let intent = crate::intent::classify_user_intent("please write a file");
    let refused = ask
        .execute_with_permission(
            &tc("write", json!({"path": "a.md", "content": "x"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            Some(&intent),
            None,
        )
        .await;
    assert!(refused.is_error, "{refused:?}");
    assert!(
        refused.content.contains("intent") || refused.content.contains("read-only"),
        "{}",
        refused.content
    );

    let deny = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut build = Agent::new(info("build")).with_permission_prompter(deny.clone());
    build.set_approval_mode(ApprovalMode::Manual);
    let (session, ctx) = session_ctx(&build);
    let q = crate::intent::classify_user_intent("how does auth work?");
    let confirmed = build
        .execute_with_permission(
            &tc("write", json!({"path": "a.md", "content": "x"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            Some(&q),
            None,
        )
        .await;
    assert_eq!(deny.asks.load(Ordering::SeqCst), 1);
    assert!(
        confirmed.content.contains("intent gate"),
        "{}",
        confirmed.content
    );
}

#[tokio::test]
async fn path_rule_deny_allow_and_ask() {
    let mut deny_info = info("build");
    deny_info
        .permission
        .rules
        .insert("edit(src/**)".into(), PermissionAction::Deny);
    let deny = Agent::new(deny_info);
    let (session, ctx) = session_ctx(&deny);
    let denied = deny
        .execute_with_permission(
            &tc(
                "edit",
                json!({"path": "src/lib.rs", "old_string": "a", "new_string": "b"}),
            ),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(denied.is_error, "{denied:?}");
    assert!(denied.content.contains("path rule"), "{}", denied.content);

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    let asks = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut allow_info = info("build");
    allow_info
        .permission
        .rules
        .insert("write(docs/**)".into(), PermissionAction::Allow);
    let mut allow = Agent::new(allow_info).with_permission_prompter(asks.clone());
    allow.set_approval_mode(ApprovalMode::Manual);
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = allow.tool_context(&session);
    let _ = allow
        .execute_with_permission(
            &tc("write", json!({"path": "docs/a.md", "content": "ok"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 0);

    let ask_p = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut ask_info = info("build");
    ask_info
        .permission
        .rules
        .insert("write(docs/**)".into(), PermissionAction::Ask);
    let mut ask_agent = Agent::new(ask_info).with_permission_prompter(ask_p.clone());
    ask_agent.set_approval_mode(ApprovalMode::Manual);
    let (session, ctx) = session_ctx(&ask_agent);
    let asked = ask_agent
        .execute_with_permission(
            &tc("write", json!({"path": "docs/a.md", "content": "ok"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(ask_p.asks.load(Ordering::SeqCst), 1);
    assert!(
        asked.content.contains("User denied permission"),
        "{}",
        asked.content
    );
}

#[tokio::test]
async fn invalid_question_and_background_open_work() {
    let mut a = agent();
    a.set_approval_mode(ApprovalMode::Auto);
    let (session, ctx) = session_ctx(&a);
    let invalid = a
        .execute_with_permission(
            &tc("question", json!({})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(invalid.is_error, "{invalid:?}");
    assert!(
        invalid.content.contains("Invalid questionnaire"),
        "{}",
        invalid.content
    );

    let dir = tempfile::tempdir().unwrap();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let started = a.execute_background_shell(
        &tc(
            "bash",
            json!({"command": "sleep 30", "description": "hold"}),
        ),
        &ctx,
        None,
    );
    assert!(!started.is_error, "{started:?}");
    let q = a
        .execute_with_permission(
            &tc(
                "question",
                json!({"question": "Pick", "choices": ["A", "B"]}),
            ),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    a.background.kill_all();
    assert!(q.is_error, "{q:?}");
    assert!(q.content.contains("background tasks"), "{}", q.content);
}

#[tokio::test]
async fn auto_question_refuses_when_session_todos_are_open() {
    let mut a = agent();
    a.set_approval_mode(ApprovalMode::Auto);
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::new(dir.path().to_path_buf(), "test".into());
    session.id = "todo-sess".into();
    whycodes_core::todo::save_todos(
        dir.path(),
        Some(&session.id),
        &[whycodes_core::todo::TodoItem::new(
            "1",
            "keep going",
            whycodes_core::todo::TodoStatus::Pending,
        )],
    )
    .expect("save todos");
    let ctx = a.tool_context(&session);
    let q = a
        .execute_with_permission(
            &tc(
                "question",
                json!({"question": "Pick", "choices": ["A", "B"]}),
            ),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(q.is_error, "{q:?}");
    assert!(q.content.contains("todos"), "{}", q.content);
}

#[tokio::test]
async fn auto_retry_emits_status() {
    let hits = Arc::new(AtomicUsize::new(0));
    let mut exec = whycodes_tools::executor::ToolExecutor::new();
    exec.register(Box::new(FlakyRead {
        hits: Arc::clone(&hits),
    }));
    let mut a = Agent::new(info("build")).with_tool_executor(exec);
    a.set_approval_mode(ApprovalMode::Auto);
    let (session, ctx) = session_ctx(&a);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = a
        .execute_with_permission(
            &tc("read", json!({"path": "x"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            Some(&tx),
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    let mut saw = false;
    while let Ok(ev) = rx.try_recv() {
        if let TurnEvent::Status(s) = ev
            && s.contains("Auto: retrying")
        {
            saw = true;
        }
    }
    assert!(saw, "expected Auto: retrying status");
}

#[tokio::test]
async fn execute_tool_calls_empty_and_cancel() {
    let a = agent();
    let (session, ctx) = session_ctx(&a);
    let empty = a
        .execute_tool_calls(
            &[],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &None,
            None,
            &mut Vec::new(),
        )
        .await
        .expect("empty");
    assert!(empty.is_empty());

    let cancel = crate::events::new_cancel_flag();
    crate::events::request_cancel(&cancel);
    let single = a
        .execute_tool_calls(
            &[tc("read", json!({"path": "x"}))],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &Some(cancel.clone()),
            None,
            &mut Vec::new(),
        )
        .await;
    assert!(single.is_err());

    let parallel = a
        .execute_tool_calls(
            &[
                ToolCall {
                    id: "a".into(),
                    name: "read".into(),
                    arguments: json!({"path": "a"}),
                },
                ToolCall {
                    id: "b".into(),
                    name: "read".into(),
                    arguments: json!({"path": "b"}),
                },
            ],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &Some(cancel.clone()),
            None,
            &mut Vec::new(),
        )
        .await;
    assert!(parallel.is_err());

    let sequential = a
        .execute_tool_calls(
            &[
                tc("read", json!({"path": "a"})),
                tc("bash", json!({"command": "echo hi"})),
            ],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &Some(cancel),
            None,
            &mut Vec::new(),
        )
        .await;
    assert!(sequential.is_err());
}

#[tokio::test]
async fn take_speculative_read_hits_matching_call() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("n.txt"), "payload").unwrap();
    let a = agent();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let mut jobs = Vec::new();
    crate::speculative_read::maybe_start(&mut jobs, "t1", "read", r#"{"path":"n.txt"}"#, &ctx);
    assert_eq!(jobs.len(), 1);
    let out = a
        .execute_tool_calls(
            &[tc("read", json!({"path": "n.txt"}))],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &None,
            None,
            &mut jobs,
        )
        .await
        .expect("read");
    assert_eq!(out.len(), 1);
    assert!(out[0].content.contains("payload"), "{:?}", out[0]);
    assert!(jobs.is_empty());
}

#[tokio::test]
async fn read_with_outline_argument_skips_speculative_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("n.txt"), "payload").unwrap();
    let a = agent();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let mut jobs = Vec::new();
    crate::speculative_read::maybe_start(&mut jobs, "t1", "read", r#"{"path":"n.txt"}"#, &ctx);
    let out = a
        .execute_tool_calls(
            &[tc("read", json!({"path": "n.txt", "outline": false}))],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &None,
            None,
            &mut jobs,
        )
        .await
        .expect("read");
    assert!(out[0].content.contains("payload"), "{:?}", out[0]);
    assert_eq!(jobs.len(), 1, "the early read was not taken");
    crate::speculative_read::abort_all(&mut jobs);
}

#[tokio::test]
async fn important_prompts_high_risk_schedule() {
    let asks = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut info = info("build");
    info.permission
        .rules
        .insert("schedule".into(), PermissionAction::Ask);
    let mut a = Agent::new(info).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Important);
    let (session, ctx) = session_ctx(&a);
    let result = a
        .execute_with_permission(
            &tc(
                "schedule",
                json!({"command": "rm -rf /tmp/scratch", "after_secs": 0}),
            ),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 1);
    assert!(
        result.content.contains("User denied permission"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn important_treats_blank_schedule_command_as_low_risk() {
    let asks = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut info = info("build");
    info.permission
        .rules
        .insert("schedule".into(), PermissionAction::Ask);
    let mut a = Agent::new(info).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Important);
    let (session, ctx) = session_ctx(&a);
    let _ = a
        .execute_with_permission(
            &tc("schedule", json!({"command": "   "})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn parallel_speculative_and_sequential_speculative() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha").unwrap();
    std::fs::write(dir.path().join("b.txt"), "beta").unwrap();
    let a = agent();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let mut jobs = Vec::new();
    crate::speculative_read::maybe_start(&mut jobs, "a", "read", r#"{"path":"a.txt"}"#, &ctx);
    crate::speculative_read::maybe_start(&mut jobs, "b", "read", r#"{"path":"b.txt"}"#, &ctx);
    let parallel = a
        .execute_tool_calls(
            &[
                ToolCall {
                    id: "a".into(),
                    name: "read".into(),
                    arguments: json!({"path": "a.txt"}),
                },
                ToolCall {
                    id: "b".into(),
                    name: "read".into(),
                    arguments: json!({"path": "b.txt"}),
                },
            ],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &None,
            None,
            &mut jobs,
        )
        .await
        .expect("parallel");
    assert_eq!(parallel.len(), 2);
    assert!(parallel[0].content.contains("alpha"), "{:?}", parallel[0]);
    assert!(parallel[1].content.contains("beta"), "{:?}", parallel[1]);

    let mut jobs = Vec::new();
    crate::speculative_read::maybe_start(&mut jobs, "t1", "read", r#"{"path":"a.txt"}"#, &ctx);
    let mixed = a
        .execute_tool_calls(
            &[
                tc("read", json!({"path": "a.txt"})),
                tc("bash", json!({"command": "echo hi"})),
            ],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &None,
            None,
            &mut jobs,
        )
        .await
        .expect("mixed");
    assert_eq!(mixed.len(), 2);
    assert!(mixed[0].content.contains("alpha"), "{:?}", mixed[0]);
}

struct HangRead;

impl whycodes_core::Tool for HangRead {
    fn name(&self) -> &str {
        "read"
    }
    fn description(&self) -> &str {
        "hang"
    }
    fn parameters(&self) -> serde_json::Value {
        json!({"type": "object"})
    }
    fn execute<'a>(
        &'a self,
        _args: serde_json::Value,
        _ctx: &'a whycodes_core::ToolContext,
    ) -> whycodes_core::ToolFuture<'a> {
        Box::pin(async move {
            // Longer than the cancel-during-execute wait (30ms) so cancel
            // wins; short enough that hang_read_execute can await it.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            ToolResult {
                tool_call_id: String::new(),
                content: "never".into(),
                is_error: false,
            }
        })
    }
}

#[tokio::test]
async fn cancel_during_single_and_sequential_execute() {
    let mut exec = whycodes_tools::executor::ToolExecutor::new();
    exec.register(Box::new(HangRead));
    let a = Agent::new(info("build")).with_tool_executor(exec);
    let (session, ctx) = session_ctx(&a);
    let cancel = crate::events::new_cancel_flag();
    let handle = {
        let cancel = cancel.clone();
        let session = session.clone();
        let ctx = ctx.clone();
        tokio::spawn(async move {
            a.execute_tool_calls(
                &[tc("read", json!({"path": "x"}))],
                &session,
                &ctx,
                "script",
                "m",
                "k",
                &None,
                &Some(cancel),
                None,
                &mut Vec::new(),
            )
            .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    crate::events::request_cancel(&cancel);
    let err = handle.await.expect("join");
    assert!(err.is_err(), "{err:?}");

    let mut exec = whycodes_tools::executor::ToolExecutor::new();
    exec.register(Box::new(HangRead));
    let a = Agent::new(info("build")).with_tool_executor(exec);
    let (session, ctx) = session_ctx(&a);
    let cancel = crate::events::new_cancel_flag();
    let handle = {
        let cancel = cancel.clone();
        let session = session.clone();
        let ctx = ctx.clone();
        tokio::spawn(async move {
            a.execute_tool_calls(
                &[
                    tc("read", json!({"path": "x"})),
                    tc("bash", json!({"command": "echo hi"})),
                ],
                &session,
                &ctx,
                "script",
                "m",
                "k",
                &None,
                &Some(cancel),
                None,
                &mut Vec::new(),
            )
            .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    crate::events::request_cancel(&cancel);
    let err = handle.await.expect("join");
    assert!(err.is_err(), "{err:?}");
}

struct CountingAllowPrompter {
    asks: AtomicUsize,
}

impl PermissionPrompter for CountingAllowPrompter {
    fn ask<'a>(
        &'a self,
        _tool_name: &'a str,
        _detail: &'a str,
    ) -> crate::permission::PermissionAskFuture<'a> {
        Box::pin(async move {
            self.asks.fetch_add(1, Ordering::SeqCst);
            true
        })
    }
}

#[tokio::test]
async fn confirm_then_ask_rule_skips_second_prompt() {
    let asks = Arc::new(CountingAllowPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut info = info("build");
    info.permission
        .rules
        .insert("bash(rm *)".into(), PermissionAction::Ask);
    let mut a = Agent::new(info).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Manual);
    // Allowed means it really runs: keep its cwd (and any scratch log) in a tempdir.
    let dir = tempfile::tempdir().unwrap();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let result = a
        .execute_with_permission(
            &tc("bash", json!({"command": "rm -rf /tmp/scratch-cov"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 1, "{result:?}");
    assert!(!result.content.contains("User denied"), "{result:?}");
}

#[test]
fn dummy_tool_trait_methods_are_callable() {
    let flaky = FlakyRead {
        hits: Arc::new(AtomicUsize::new(0)),
    };
    assert_eq!(flaky.description(), "flaky");
    assert_eq!(flaky.parameters()["type"], "object");
    let hang = HangRead;
    assert_eq!(hang.description(), "hang");
    assert_eq!(hang.parameters()["type"], "object");
}

#[tokio::test]
async fn hang_read_execute_returns_after_short_sleep() {
    // Cover the post-sleep ToolResult in HangRead without a 30s wait.
    struct QuickHang;
    impl whycodes_core::Tool for QuickHang {
        fn name(&self) -> &str {
            "read"
        }
        fn description(&self) -> &str {
            "hang"
        }
        fn parameters(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        fn execute<'a>(
            &'a self,
            _args: serde_json::Value,
            _ctx: &'a whycodes_core::ToolContext,
        ) -> whycodes_core::ToolFuture<'a> {
            Box::pin(async move {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                ToolResult {
                    tool_call_id: String::new(),
                    content: "never".into(),
                    is_error: false,
                }
            })
        }
    }
    let tool = QuickHang;
    let ctx = whycodes_core::ToolContext::new("/tmp");
    let out = tool.execute(json!({}), &ctx).await;
    assert_eq!(out.content, "never");
    let hang = HangRead;
    let _ = hang.description();
    let _ = hang.parameters();
    let hang_out = hang.execute(json!({}), &ctx).await;
    assert_eq!(hang_out.content, "never");
}

#[tokio::test]
async fn intent_confirm_skipped_after_risk_confirmed() {
    let asks = Arc::new(CountingAllowPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut a = Agent::new(info("build")).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Manual);
    a.intent_guidance = crate::intent::IntentGuidanceMode::Always;
    // Allowed means it really runs: keep its cwd (and any scratch log) in a tempdir.
    let dir = tempfile::tempdir().unwrap();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let q = crate::intent::classify_user_intent("how does auth work?");
    let result = a
        .execute_with_permission(
            &tc("bash", json!({"command": "rm -rf /tmp/scratch-intent-cov"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            Some(&q),
            None,
        )
        .await;
    // Destructive Confirm already set risk_confirmed; intent Confirm must not ask again.
    assert_eq!(asks.asks.load(Ordering::SeqCst), 1, "{result:?}");
    assert!(!result.content.contains("User denied"), "{result:?}");
}

#[tokio::test]
async fn path_ask_skipped_after_intent_confirm() {
    let asks = Arc::new(CountingAllowPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut info = info("build");
    info.permission
        .rules
        .insert("write(docs/**)".into(), PermissionAction::Ask);
    let mut a = Agent::new(info).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Manual);
    a.intent_guidance = crate::intent::IntentGuidanceMode::Always;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let q = crate::intent::classify_user_intent("how does auth work?");
    let result = a
        .execute_with_permission(
            &tc("write", json!({"path": "docs/a.md", "content": "ok"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            Some(&q),
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 1, "{result:?}");
    assert!(!result.content.contains("User denied"), "{result:?}");
}

#[tokio::test]
async fn tool_ask_skipped_after_path_allow() {
    let asks = Arc::new(CountingAllowPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut info = info("build");
    info.permission
        .rules
        .insert("write(docs/**)".into(), PermissionAction::Allow);
    info.permission
        .rules
        .insert("write".into(), PermissionAction::Ask);
    let mut a = Agent::new(info).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Manual);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let result = a
        .execute_with_permission(
            &tc("write", json!({"path": "docs/a.md", "content": "ok"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 0, "{result:?}");
    assert!(!result.content.contains("User denied"), "{result:?}");
}

#[tokio::test]
async fn shell_ask_rule_allows_and_sets_risk_confirmed() {
    let asks = Arc::new(CountingAllowPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut info = info("build");
    info.permission
        .rules
        .insert("bash(echo *)".into(), PermissionAction::Ask);
    let mut a = Agent::new(info).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Manual);
    let dir = tempfile::tempdir().unwrap();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let result = a
        .execute_with_permission(
            &tc("bash", json!({"command": "echo hello-ask"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 1, "{result:?}");
    assert!(!result.is_error, "{result:?}");
}

#[tokio::test]
async fn path_ask_allows_without_prior_confirm() {
    let asks = Arc::new(CountingAllowPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut info = info("build");
    info.permission
        .rules
        .insert("write(docs/**)".into(), PermissionAction::Ask);
    let mut a = Agent::new(info).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Manual);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let result = a
        .execute_with_permission(
            &tc("write", json!({"path": "docs/a.md", "content": "ok"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 1, "{result:?}");
    assert!(!result.content.contains("User denied"), "{result:?}");
}

#[tokio::test]
async fn path_ask_denied_without_prior_confirm() {
    let asks = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut info = info("build");
    info.permission
        .rules
        .insert("write(docs/**)".into(), PermissionAction::Ask);
    let mut a = Agent::new(info).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Manual);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let result = a
        .execute_with_permission(
            &tc("write", json!({"path": "docs/a.md", "content": "ok"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert_eq!(asks.asks.load(Ordering::SeqCst), 1, "{result:?}");
    assert!(result.is_error, "{result:?}");
    assert!(
        result.content.contains("User denied permission"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn intent_refuse_does_not_prompt() {
    let asks = Arc::new(CountingAllowPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut a = Agent::new(info("ask")).with_permission_prompter(asks.clone());
    a.set_approval_mode(ApprovalMode::Manual);
    a.intent_guidance = crate::intent::IntentGuidanceMode::Always;
    let (session, ctx) = session_ctx(&a);
    let q = crate::intent::classify_user_intent("how does auth work?");
    let result = a
        .execute_with_permission(
            &tc("write", json!({"path": "docs/a.md", "content": "nope"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            Some(&q),
            None,
        )
        .await;
    assert!(result.is_error, "{result:?}");
    assert!(
        result.content.to_lowercase().contains("intent")
            || result.content.to_lowercase().contains("refused"),
        "{}",
        result.content
    );
    assert_eq!(asks.asks.load(Ordering::SeqCst), 0, "{result:?}");
}

#[tokio::test]
async fn read_mcp_url_is_dispatched_in_process() {
    let a = agent();
    let (session, ctx) = session_ctx(&a);
    let r = a
        .execute_with_permission(
            &tc("read", json!({"path": "mcp://"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(!r.is_error, "{r:?}");
    assert!(r.content.contains("No MCP servers connected"), "{r:?}");
    assert_eq!(r.tool_call_id, "t1");

    let unknown = a
        .execute_with_permission(
            &tc("read", json!({"path": " mcp://zzz "})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(unknown.is_error, "{unknown:?}");
    assert!(
        unknown.content.contains("unknown MCP server 'zzz'"),
        "{unknown:?}"
    );

    use crate::agent::dispatch::mcp_read_target;
    assert_eq!(
        mcp_read_target(&tc("read", json!({"path": "mcp://a/b"}))),
        Some("a/b")
    );
    assert_eq!(
        mcp_read_target(&tc("read", json!({"path": "src/x.rs"}))),
        None
    );
    assert_eq!(mcp_read_target(&tc("read", json!({}))), None);
    assert_eq!(
        mcp_read_target(&tc("grep", json!({"path": "mcp://a"}))),
        None
    );
}

struct ReplyPrompter;

impl PermissionPrompter for ReplyPrompter {
    fn ask<'a>(
        &'a self,
        _tool_name: &'a str,
        _detail: &'a str,
    ) -> crate::permission::PermissionAskFuture<'a> {
        Box::pin(async move { false })
    }

    fn ask_reply<'a>(
        &'a self,
        _tool_name: &'a str,
        _detail: &'a str,
    ) -> crate::permission::PermissionReplyFuture<'a> {
        Box::pin(async move { crate::permission::PermissionReply::Replied })
    }
}

#[tokio::test]
async fn typed_reply_denies_with_its_own_stamp_and_is_not_retried() {
    let mut a = Agent::new(info("build")).with_permission_prompter(Arc::new(ReplyPrompter));
    a.set_approval_mode(ApprovalMode::Manual);
    assert!(!ReplyPrompter.ask("bash", "x").await);
    let (session, ctx) = session_ctx(&a);
    let result = a
        .execute_with_permission(
            &tc("bash", json!({"command": "rm -rf /tmp/scratch"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            None,
            None,
        )
        .await;
    assert!(result.is_error);
    assert_eq!(result.content, "denied: user replied for tool 'bash'.");
    assert!(!tool_error_is_retryable("bash", &result));
}

#[cfg(windows)]
fn gate_hang_cmd() -> &'static str {
    "ping -n 4 127.0.0.1 >NUL"
}

#[cfg(not(windows))]
fn gate_hang_cmd() -> &'static str {
    "sleep 3"
}

#[tokio::test]
async fn wait_tool_runs_through_the_gate_and_cancel_interrupts_it() {
    let a = Agent::new(info("build"));
    let (session, ctx) = session_ctx(&a);
    let idle = a
        .execute_tool_calls(
            &[tc("wait", json!({"timeout_secs": 5}))],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &None,
            None,
            &mut Vec::new(),
        )
        .await
        .expect("wait");
    assert_eq!(idle.len(), 1);
    assert!(!idle[0].is_error);
    assert!(idle[0].content.contains("Nothing to wait for"), "{idle:?}");

    a.background
        .start_shell(
            gate_hang_cmd(),
            std::env::temp_dir(),
            whycodes_core::SandboxSettings::off(),
            Some("hang".into()),
        )
        .expect("start");
    let cancel = crate::events::new_cancel_flag();
    let a = Arc::new(a);
    let handle = {
        let a = Arc::clone(&a);
        let cancel = cancel.clone();
        let session = session.clone();
        let ctx = ctx.clone();
        tokio::spawn(async move {
            a.execute_tool_calls(
                &[tc("wait", json!({"timeout_secs": 60}))],
                &session,
                &ctx,
                "script",
                "m",
                "k",
                &None,
                &Some(cancel),
                None,
                &mut Vec::new(),
            )
            .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(!handle.is_finished(), "wait must block while the job runs");
    crate::events::request_cancel(&cancel);
    let err = handle.await.expect("join");
    assert!(err.is_err(), "{err:?}");
    a.background.kill_all();
}

struct UrgentOnRun {
    inbox: crate::steer::SteerInbox,
    session_id: String,
    runs: Arc<AtomicUsize>,
}

impl whycodes_core::Tool for UrgentOnRun {
    fn name(&self) -> &str {
        "git_commit"
    }
    fn description(&self) -> &str {
        "urgent"
    }
    fn parameters(&self) -> serde_json::Value {
        json!({"type": "object"})
    }
    fn execute<'a>(
        &'a self,
        _args: serde_json::Value,
        _ctx: &'a whycodes_core::ToolContext,
    ) -> whycodes_core::ToolFuture<'a> {
        Box::pin(async move {
            self.runs.fetch_add(1, Ordering::SeqCst);
            let content = whycodes_core::types::MessageContent::Text("stop".into());
            self.inbox
                .push_mode(&self.session_id, crate::steer::SteerMode::Urgent, content);
            ToolResult {
                tool_call_id: String::new(),
                content: "ran".into(),
                is_error: false,
            }
        })
    }
}

fn calls(ids: &[&str]) -> Vec<ToolCall> {
    ids.iter()
        .map(|id| ToolCall {
            id: (*id).into(),
            name: "git_commit".into(),
            arguments: json!({}),
        })
        .collect()
}

#[tokio::test]
async fn urgent_message_skips_the_rest_of_a_sequential_batch() {
    let runs = Arc::new(AtomicUsize::new(0));
    let probe = Agent::new(info("build"));
    let inbox = probe.steer_inbox();
    let (session, _) = session_ctx(&probe);
    let mut exec = whycodes_tools::executor::ToolExecutor::new();
    exec.register(Box::new(UrgentOnRun {
        inbox: inbox.clone(),
        session_id: session.id.clone(),
        runs: Arc::clone(&runs),
    }));
    let mut a = probe.with_tool_executor(exec);
    a.set_approval_mode(ApprovalMode::Auto);
    let ctx = a.tool_context(&session);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let batch = calls(&["c1", "c2", "c3"]);
    let results = a
        .execute_tool_calls(
            &batch,
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &Some(tx),
            &None,
            None,
            &mut Vec::new(),
        )
        .await
        .expect("batch");
    assert_eq!(runs.load(Ordering::SeqCst), 1, "only the first call ran");
    let ids: Vec<&str> = results.iter().map(|r| r.tool_call_id.as_str()).collect();
    assert_eq!(ids, ["c1", "c2", "c3"], "every call keeps its result");
    assert_eq!(results[0].content, "ran");
    for r in &results[1..] {
        assert_eq!(r.content, NOT_RUN_URGENT);
        assert!(!r.is_error);
    }
    let mut ended = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let TurnEvent::ToolEnd { id, .. } = ev {
            ended.push(id);
        }
    }
    assert_eq!(ended, ["c1", "c2", "c3"]);
    assert!(inbox.has_urgent(&session.id), "the turn loop delivers it");
}

#[tokio::test]
async fn whycodes_agent_writes_config_but_not_project_source() {
    let config = whycodes_config::Config::default();
    let mut info = config.get_agent("whycodes").unwrap().clone();
    let home = tempfile::tempdir().unwrap();
    let global = home.path().join("config.toml");
    crate::agent::allow_config_file_write(&mut info.permission, &global);
    let asks = Arc::new(CountingDenyPrompter {
        asks: AtomicUsize::new(0),
    });
    let mut agent = Agent::new(info).with_permission_prompter(asks.clone());
    agent.set_approval_mode(ApprovalMode::Manual);
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project.path().join("src")).unwrap();
    std::fs::write(project.path().join("src/lib.rs"), "a").unwrap();
    let session = Session::new(project.path().to_path_buf(), "test".into());
    let ctx = agent.tool_context(&session);
    let run = |call: ToolCall| {
        let agent = &agent;
        let session = &session;
        let ctx = &ctx;
        async move {
            agent
                .execute_with_permission(&call, session, ctx, "script", "m", "k", None, None)
                .await
        }
    };

    for call in [
        tc("write", json!({"path": "src/lib.rs", "content": "b"})),
        tc(
            "edit",
            json!({"path": "src/lib.rs", "old_string": "a", "new_string": "b"}),
        ),
        tc("write", json!({"path": "Cargo.toml", "content": "b"})),
    ] {
        let denied = run(call).await;
        assert!(denied.is_error, "{denied:?}");
        assert!(denied.content.contains("path rule"), "{}", denied.content);
    }
    assert_eq!(
        std::fs::read_to_string(project.path().join("src/lib.rs")).unwrap(),
        "a"
    );
    let patch = run(tc("apply_patch", json!({"patch": "*** Begin Patch"}))).await;
    assert!(patch.is_error, "{patch:?}");

    let overlay = run(tc(
        "write",
        json!({"path": ".whycodes/config.toml", "content": "default_agent = \"build\"\n"}),
    ))
    .await;
    assert!(!overlay.is_error, "{}", overlay.content);
    assert!(project.path().join(".whycodes/config.toml").is_file());

    let global_path = global.to_string_lossy().replace('\\', "/");
    let written = run(tc(
        "write",
        json!({"path": global_path, "content": "default_agent = \"build\"\n"}),
    ))
    .await;
    assert!(!written.is_error, "{}", written.content);
    assert!(global.is_file());
    assert_eq!(asks.asks.load(Ordering::SeqCst), 0);

    let shell = run(tc("bash", json!({"command": "echo hi"}))).await;
    assert!(shell.is_error, "{shell:?}");
    assert!(
        shell.content.contains("Permission denied"),
        "{}",
        shell.content
    );
    let perms = &agent.info.permission;
    for allowed in ["whycodes config get default_agent", "whycodes debug --json"] {
        assert_eq!(
            perms.action_for_shell(allowed),
            Some(PermissionAction::Allow),
            "{allowed}"
        );
    }
}

#[test]
fn safety_ctx_names_the_gate_and_never_the_arguments() {
    let call = tc("bash", json!({"command": "echo SECRET_TOKEN"}));
    let ctx = safety_ctx(&call, "risk", "refused");
    assert_eq!(ctx["tool"], "bash");
    assert_eq!(ctx["call_id"], call.id.as_str());
    assert_eq!(ctx["gate"], "risk");
    assert_eq!(ctx["outcome"], "refused");
    assert!(!ctx.to_string().contains("SECRET_TOKEN"), "{ctx}");
}

#[test]
fn reply_outcome_covers_every_reply() {
    assert_eq!(reply_outcome(PermissionReply::Allow), "approved");
    assert_eq!(reply_outcome(PermissionReply::Deny), "denied");
    assert_eq!(reply_outcome(PermissionReply::Replied), "replied");
}

/// Headless run of a one-shot task whose wording reads as "plan" to the
/// intent heuristic: the write must run, not end as `denied:headless`.
#[tokio::test]
async fn headless_plan_intent_does_not_deny_the_write() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Agent::new(info("build"));
    a.set_fail_closed_ask(true);
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let plan = crate::intent::classify_user_intent(
        "In this task you will implement a batching scheduler and produce a plan \
         in out/plan.json. Write the file.",
    );
    assert_eq!(plan.intent, crate::intent::UserIntent::Plan);
    let result = a
        .execute_with_permission(
            &tc("write", json!({"path": "plan.json", "content": "[3,5,8]"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            Some(&plan),
            None,
        )
        .await;
    assert!(!result.is_error, "{result:?}");
    assert!(dir.path().join("plan.json").is_file());

    // A real question still fails closed headless.
    let q = crate::intent::classify_user_intent("how does auth work?");
    let denied = a
        .execute_with_permission(
            &tc("write", json!({"path": "q.md", "content": "x"})),
            &session,
            &ctx,
            "script",
            "m",
            "k",
            Some(&q),
            None,
        )
        .await;
    assert!(denied.content.contains("denied:headless"), "{denied:?}");
    assert!(!dir.path().join("q.md").exists());
}

fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: args,
    }
}

#[tokio::test]
async fn speculative_read_does_not_skip_read_rules() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("secret.txt"), "payload").unwrap();
    for (rule, action) in [
        ("read(secret.txt)", PermissionAction::Deny),
        ("read", PermissionAction::Deny),
        ("read", PermissionAction::Ask),
    ] {
        let mut gated = info("build");
        gated.permission.rules.insert(rule.into(), action);
        let mut a = Agent::new(gated).with_permission_prompter(Arc::new(CountingDenyPrompter {
            asks: AtomicUsize::new(0),
        }));
        a.set_approval_mode(ApprovalMode::Manual);
        let session = Session::new(dir.path().to_path_buf(), "test".into());
        let ctx = a.tool_context(&session);
        let mut jobs = Vec::new();
        crate::speculative_read::maybe_start(
            &mut jobs,
            "t1",
            "read",
            r#"{"path":"secret.txt"}"#,
            &ctx,
        );
        assert_eq!(jobs.len(), 1, "{rule}");
        let out = a
            .execute_tool_calls(
                &[tc("read", json!({"path": "secret.txt"}))],
                &session,
                &ctx,
                "script",
                "m",
                "k",
                &None,
                &None,
                None,
                &mut jobs,
            )
            .await
            .expect("read");
        assert!(out[0].is_error, "{rule}: {:?}", out[0]);
        assert!(!out[0].content.contains("payload"), "{rule}: {:?}", out[0]);
    }
}

#[tokio::test]
async fn speculative_read_is_dropped_after_a_write_in_the_same_batch() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("n.txt"), "before").unwrap();
    let a = agent();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let mut jobs = Vec::new();
    crate::speculative_read::maybe_start(&mut jobs, "r1", "read", r#"{"path":"n.txt"}"#, &ctx);
    assert_eq!(jobs.len(), 1);
    // Let the early read finish against the old content.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let out = a
        .execute_tool_calls(
            &[
                call("w1", "write", json!({"path": "n.txt", "content": "after"})),
                call("r1", "read", json!({"path": "n.txt"})),
            ],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &None,
            None,
            &mut jobs,
        )
        .await
        .expect("batch");
    assert!(!out[0].is_error, "{:?}", out[0]);
    assert!(out[1].content.contains("after"), "{:?}", out[1]);
    assert!(!out[1].content.contains("before"), "{:?}", out[1]);
    assert!(jobs.is_empty());
}

#[tokio::test]
async fn path_rules_see_apply_patch_header_targets() {
    let mut deny_info = info("build");
    deny_info
        .permission
        .rules
        .insert("edit(.env)".into(), PermissionAction::Deny);
    let deny = Agent::new(deny_info);
    let (session, ctx) = session_ctx(&deny);
    let patch = "--- a/.env\n+++ b/.env\n@@ -1 +1 @@\n-A=1\n+A=2\n";
    for args in [
        json!({"path": "src/lib.rs", "patch_content": patch}),
        json!({"patch_content": patch}),
    ] {
        let denied = deny
            .execute_with_permission(
                &tc("apply_patch", args.clone()),
                &session,
                &ctx,
                "script",
                "m",
                "k",
                None,
                None,
            )
            .await;
        assert!(denied.is_error, "{args}: {denied:?}");
        assert!(denied.content.contains("path rule"), "{}", denied.content);
        assert!(denied.content.contains(".env"), "{}", denied.content);
    }
}

#[test]
fn paths_rule_gate_needs_every_path_allowed() {
    let mut permission = info("build").permission;
    permission
        .rules
        .insert("edit(docs/**)".into(), PermissionAction::Allow);
    permission
        .rules
        .insert("edit(ci/**)".into(), PermissionAction::Ask);
    let gate = |paths: &[&str]| {
        let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
        paths_rule_gate(&permission, "apply_patch", &paths, false)
    };
    assert!(matches!(gate(&["docs/a.md"]), PathRuleGate::Allow));
    assert!(matches!(
        gate(&["docs/a.md", "src/b.rs"]),
        PathRuleGate::Skip
    ));
    assert!(matches!(
        gate(&["docs/a.md", "ci/x.yml"]),
        PathRuleGate::Ask { .. }
    ));
    assert!(matches!(gate(&[]), PathRuleGate::Skip));
}

#[tokio::test]
async fn speculative_read_runs_under_a_question_intent() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("n.txt"), "payload").unwrap();
    let a = agent();
    let session = Session::new(dir.path().to_path_buf(), "test".into());
    let ctx = a.tool_context(&session);
    let mut jobs = Vec::new();
    crate::speculative_read::maybe_start(&mut jobs, "t1", "read", r#"{"path":"n.txt"}"#, &ctx);
    let intent = crate::intent::classify_user_intent("Why does the auth refresh fail?");
    let out = a
        .execute_tool_calls(
            &[tc("read", json!({"path": "n.txt"}))],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &None,
            Some(&intent),
            &mut jobs,
        )
        .await
        .expect("read");
    assert!(out[0].content.contains("payload"), "{:?}", out[0]);
    assert!(
        jobs.is_empty(),
        "a read is allowed under any intent: early result used"
    );
}

#[tokio::test]
async fn bg_wait_blocks_until_the_named_job_ends() {
    let a = Agent::new(info("build"));
    let (session, ctx) = session_ctx(&a);
    let id = a
        .background
        .start_shell(
            gate_hang_cmd(),
            std::env::temp_dir(),
            whycodes_core::SandboxSettings::off(),
            Some("hang".into()),
        )
        .expect("start");
    let out = a
        .execute_tool_calls(
            &[tc(
                "bg",
                json!({"action": "wait", "id": id, "timeout_secs": 30}),
            )],
            &session,
            &ctx,
            "script",
            "m",
            "k",
            &None,
            &None,
            None,
            &mut Vec::new(),
        )
        .await
        .expect("bg wait");
    assert!(!out[0].is_error, "{out:?}");
    assert!(
        out[0]
            .content
            .starts_with(&format!("Background job `{id}` finished")),
        "{out:?}"
    );
}
