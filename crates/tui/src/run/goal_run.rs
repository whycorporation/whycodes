//! `/goal` in the run loop: count each finished turn, ask the evaluator off
//! the UI thread, and act on its verdict (continue, achieved, impossible).
use super::*;
use crate::goal::{TurnStep, Verdict};
use whycodes_core::types::Role;

/// One evaluator answer, or why the check failed.
pub(crate) type GoalCheck = Result<GoalAnswer, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GoalAnswer {
    pub verdict: Verdict,
    pub reason: String,
    /// Input plus output tokens the check spent (both attempts).
    pub tokens: u64,
}

/// Rounds a check waits out a transient failure (rate limit, 5xx, network)
/// after the transport's own retries, before the goal pauses. Live runs on a
/// shared free pool: a gateway answered 429 for ~15s and the goal stopped;
/// an unattended goal should outlast that.
const CHECK_ROUNDS: u32 = 3;
const CHECK_ROUND_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Asked again once when the first answer has no verdict line.
const VERDICT_REMINDER: &str = "Your answer had no verdict line. Reply with exactly two lines \
and no markdown:\nVERDICT: met | not_met | impossible\nREASON: one sentence";

const GOAL_RESUME_HINT: &str = "Send a prompt to resume.";

/// After a successful turn: pause on too many idle turns, else ask the
/// evaluator. The answer arrives on this runtime's `goal_rx`.
pub(super) fn goal_after_turn(
    app: &mut TuiApp,
    rt: &mut SessionRuntime,
    config: &Config,
    provider: &str,
    model: &str,
    api_key: &str,
) {
    let Some(goal) = rt.goal.as_mut() else {
        return;
    };
    let used_tools = crate::goal::turn_used_tools(&rt.session.messages);
    let step = goal.record_turn(used_tools);
    crate::goal::save(rt.db.as_ref(), &rt.session.id, Some(goal));
    match step {
        TurnStep::Pause => {
            let why = goal.paused.clone().unwrap_or_default();
            app.add_message(
                ChatRole::System,
                format!("◎ goal paused: {why}. {GOAL_RESUME_HINT}"),
            );
        }
        TurnStep::Evaluate => {
            let todos = whycodes_core::todo::load_todos(
                &rt.session.project_path,
                Some(rt.session.id.as_str()),
            );
            let request = crate::goal::evaluator_request(
                &goal.condition,
                goal.turns,
                &goal.findings,
                &todos,
                &rt.session.messages,
            );
            let (provider, model) =
                crate::goal::checker_model(provider, model, config.session.goal_model.as_deref());
            let mut registry = whycodes_llm::provider::ProviderRegistry::default();
            registry.register_from_config(config);
            let api_key = api_key.to_string();
            let tx = rt.goal_tx.clone();
            tokio::spawn(async move {
                let check = run_goal_check(
                    &registry,
                    &provider,
                    &request,
                    &api_key,
                    &model,
                    &goal_transport(),
                    CHECK_ROUND_WAIT,
                )
                .await;
                if tx.send(check).is_err() {
                    tracing::debug!("goal check dropped: session runtime closed");
                }
            });
        }
    }
}

/// A failed or cancelled turn pauses the goal instead of looping on it.
pub(super) fn pause_goal_after_error(app: &mut TuiApp, rt: &mut SessionRuntime, cancelled: bool) {
    let Some(goal) = rt.goal.as_mut() else {
        return;
    };
    if goal.paused.is_some() {
        return;
    }
    let why = if cancelled {
        "turn cancelled"
    } else {
        "turn failed"
    };
    goal.pause(why);
    app.add_message(
        ChatRole::System,
        format!("◎ goal paused: {why}. {GOAL_RESUME_HINT}"),
    );
}

pub(super) async fn run_goal_check(
    registry: &whycodes_llm::provider::ProviderRegistry,
    provider: &str,
    request: &whycodes_core::types::LlmRequest,
    api_key: &str,
    model: &str,
    transport: &whycodes_llm::LlmTransport,
    round_wait: std::time::Duration,
) -> GoalCheck {
    let Some(prov) = registry.get(provider) else {
        return Err(format!("provider {provider} is not configured"));
    };
    let mut request = request.clone();
    let mut tokens = 0;
    let mut text = String::new();
    for attempt in 0..2 {
        if attempt == 1 {
            // Same question, plus the unreadable answer and a reminder of
            // the format: at temperature 0 a bare retry repeats itself.
            let mut messages = request.messages.to_vec();
            messages.push(goal_message(Role::Assistant, &text));
            messages.push(goal_message(Role::User, VERDICT_REMINDER));
            request.messages = std::sync::Arc::from(messages);
            // Live runs: reasoning models spent the whole budget thinking
            // and answered with no text; the retry gets room to finish.
            request.max_tokens = Some(4096);
        }
        let mut round = 0;
        let response = loop {
            match transport
                .complete_uncached(prov, &request, api_key, model)
                .await
            {
                Ok(response) => break response,
                Err(e) if round < CHECK_ROUNDS && whycodes_llm::retry::is_retryable(&e) => {
                    round += 1;
                    tracing::debug!(error = %e, round, "goal check waits out a transient failure");
                    tokio::time::sleep(round_wait).await;
                }
                Err(e) => return Err(e.to_string()),
            }
        };
        tokens += response.usage.input_tokens + response.usage.output_tokens;
        text = response
            .content
            .iter()
            .filter_map(|b| match b {
                whycodes_core::types::ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        if let (Some(verdict), reason) = crate::goal::parse_verdict(&text) {
            return Ok(GoalAnswer {
                verdict,
                reason,
                tokens,
            });
        }
    }
    let snippet: String = text.trim().chars().take(120).collect();
    Err(format!("the check gave no verdict ({snippet:?})"))
}

fn goal_message(role: Role, text: &str) -> whycodes_core::types::Message {
    whycodes_core::types::Message {
        role,
        content: whycodes_core::types::MessageContent::Text(text.to_string()),
        tool_call_id: None,
        name: None,
        created_at: None,
    }
}

/// Overloads and dropped connections retry; a dead provider pauses the goal.
/// The timeout covers every attempt: at 60s one slow answer from a free
/// model (the checker is the session model now) paused goals in live runs.
fn goal_transport() -> whycodes_llm::LlmTransport {
    whycodes_llm::LlmTransport {
        redactor: None,
        complete_timeout: Some(std::time::Duration::from_secs(180)),
        // Rate limits (429) outlasted 8s backoffs in live runs; waiting up
        // to 30s between attempts still fits the budget.
        retry: whycodes_llm::RetryPolicy {
            max_retries: 5,
            initial_backoff: std::time::Duration::from_secs(1),
            max_backoff: std::time::Duration::from_secs(30),
            max_elapsed: std::time::Duration::from_secs(180),
            full_jitter: true,
            rate_limit_wait: std::time::Duration::ZERO,
        },
    }
}

/// Visible session: met / impossible clear the goal; not met queues the next
/// turn unless the user already has a prompt waiting, the goal was paused
/// while the check ran (Esc, a failed turn), or this run reached
/// `max_turns` (`session.goal_max_turns`, 0 = no cap).
pub(super) fn apply_goal_check(
    app: &mut TuiApp,
    rt: &mut SessionRuntime,
    check: GoalCheck,
    max_turns: u32,
) {
    let Some(goal) = rt.goal.as_mut() else {
        // Cleared while the check was in flight.
        return;
    };
    goal.evaluating = false;
    app.mark_dirty();
    let GoalAnswer {
        verdict,
        reason,
        tokens,
    } = match check {
        Ok(answer) => answer,
        Err(e) => {
            goal.pause(format!("goal check failed: {e}"));
            app.add_message(
                ChatRole::System,
                format!("◎ goal paused: goal check failed: {e}. {GOAL_RESUME_HINT}"),
            );
            return;
        }
    };
    goal.check_tokens += tokens;
    let (line, toast) = match verdict {
        Verdict::NotMet => {
            goal.record_finding(&reason);
            if goal.paused.is_some() {
                app.add_message(ChatRole::System, format!("◎ goal not met yet: {reason}"));
                return;
            }
            if max_turns > 0 && goal.turns_this_run >= max_turns {
                goal.pause(format!(
                    "not met after {max_turns} turns (session.goal_max_turns)"
                ));
                app.add_message(
                    ChatRole::System,
                    format!(
                        "◎ goal paused: not met after {max_turns} turns — {reason}. {GOAL_RESUME_HINT}"
                    ),
                );
                return;
            }
            app.add_message(ChatRole::System, format!("◎ goal not met yet: {reason}"));
            let next = crate::goal::continue_prompt(&goal.condition, &reason);
            if !rt.agent_busy && !app.has_pending_turn() {
                app.enqueue_prompt_text(next);
            }
            return;
        }
        Verdict::Met => (
            format!("◎ goal achieved: {reason}"),
            crate::toast::ToastKind::Success,
        ),
        Verdict::Impossible => (
            format!("◎ goal stopped, not achievable: {reason}"),
            crate::toast::ToastKind::Warning,
        ),
    };
    rt.goal = None;
    crate::goal::save(rt.db.as_ref(), &rt.session.id, None);
    app.add_message(ChatRole::System, &line);
    app.toasts.push(toast, line);
}

/// A parked session's turn ended. Nothing there can queue the goal's next
/// turn, so an active goal pauses until the user comes back and prompts;
/// left active it would sit unevaluated with no sign it stopped. Returns
/// the line for the session's transcript when it paused.
pub(super) fn pause_parked_goal(rt: &mut SessionRuntime, why: &str) -> Option<String> {
    let goal = rt.goal.as_mut().filter(|g| g.paused.is_none())?;
    goal.pause(why);
    crate::goal::save(rt.db.as_ref(), &rt.session.id, Some(goal));
    Some(format!("◎ goal paused: {why}. {GOAL_RESUME_HINT}"))
}

/// Background session: nothing to queue into, so not met pauses until the
/// user switches back and prompts. Met / impossible still clear the goal.
pub(super) fn drain_background_goal(rt: &mut SessionRuntime) {
    while let Ok(check) = rt.goal_rx.try_recv() {
        let Some(goal) = rt.goal.as_mut() else {
            continue;
        };
        goal.evaluating = false;
        rt.unread = true;
        match check {
            Ok(GoalAnswer {
                verdict: Verdict::NotMet,
                reason,
                tokens,
            }) => {
                goal.check_tokens += tokens;
                goal.record_finding(&reason);
                goal.pause("session was in the background");
            }
            Ok(_) => {
                rt.goal = None;
                crate::goal::save(rt.db.as_ref(), &rt.session.id, None);
            }
            Err(e) => goal.pause(format!("goal check failed: {e}")),
        }
    }
}
