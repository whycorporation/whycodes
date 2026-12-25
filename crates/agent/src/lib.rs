pub mod agent;

/// Tests that set `WHYCODES_CREDENTIAL_LANE` and the named-credential env
/// vars hold this across their turn. Without it two such tests ran in
/// parallel and one restored the other's vars mid-turn, so the 429
/// failover found no second credential (flaky in Coverage).
#[cfg(test)]
pub(crate) static CREDENTIAL_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub mod background;
#[cfg(test)]
#[path = "behavior_eval_tests.rs"]
mod behavior_eval;
mod cache_watch;
pub mod context_files;
pub mod custom_agents;
pub mod events;
pub mod intent;
pub mod magic_keywords;
pub mod mcp_content;
pub mod mcp_load;
pub mod memory_retain;
pub mod notify;
pub mod permission;
pub mod question;
mod reread;
pub mod routing;
pub mod side_turn;
pub mod speculative_read;
mod stall;
pub mod steer;
pub mod stream_rules;
pub mod structured_output;
pub mod subagent;
pub mod swarm;
pub mod swarm_worktree;
#[cfg(test)]
mod tests;
pub mod thinking_acc;
pub mod time_limit;
pub mod title;
mod tool_policy;
pub mod tool_stream;
pub mod worker_cancel;

pub use agent::{Agent, memory_settings_from_config};
pub use background::{BackgroundRegistry, JobSnapshot, JobStatus};
pub use events::{
    CancelFlag, TurnEvent, TurnOpts, is_cancelled, new_cancel_flag, request_cancel,
    wait_until_cancelled,
};
pub use intent::{
    IntentAssessment, IntentGuidanceMode, IntentNotice, IntentNoticeKind, ToolAuthDecision,
    UserIntent, authorize_tool, badge_label, classify_user_intent, intent_notice,
    is_read_only_shell,
};
pub use permission::{
    AutoApprovePrompter, AutoDenyPrompter, ChannelPermissionPrompter, PermissionPrompter,
    PermissionReply, PermissionRequest, StdinPrompter, default_prompter,
};
pub use question::{
    AutoAnswerPrompter, ChannelQuestionPrompter, QuestionError, QuestionPrompter, QuestionRequest,
    StdinQuestionPrompter, default_question_prompter, run_question_tool, should_prompt_questions,
};
pub use routing::{
    resolve_agent_model, resolve_override, resolve_turn_model, resolve_worker_model,
};
pub use title::{generate_title, is_trivial_title_seed, resolve_title_model, should_refine_title};
