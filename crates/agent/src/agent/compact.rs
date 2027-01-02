//! Full-replace session compaction.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use whycodes_core::types::{ContentBlock, LlmResponse};
use whycodes_llm::provider::ProviderRegistry;
use whycodes_session::session::Session;

use super::Agent;

/// Structured compact prompt (full-replace), with optional `/compact` note.
fn build_compact_summary_prompt(transcript: &str, user_context: Option<&str>) -> String {
    let instructions = compact_instructions(user_context);
    format!("{instructions}\n\nConversation:\n{transcript}")
}

/// The summarizer instructions without the transcript: the body of
/// [`build_compact_summary_prompt`], and the provider's `instructions` for a
/// native compaction (which reads the conversation itself).
fn compact_instructions(user_context: Option<&str>) -> String {
    let user_context_section = match user_context.map(str::trim).filter(|s| !s.is_empty()) {
        Some(context) => format!(
            "\n\n**User-provided context for this compaction:**\n{context}\n\n\
             Please incorporate this context into your summary, ensuring it is \
             prominently addressed in the relevant sections.\n"
        ),
        None => String::new(),
    };
    format!(
        "Your task is to produce a faithful, concise summary of the conversation so far \
so that a successor assistant can continue the work seamlessly after the earlier turns \
are discarded. The successor will see the user's original query plus this summary. \
Capture what is needed to continue — the user's explicit requests, your most recent \
actions, key technical details, file paths, commands, configuration, and architectural \
decisions — but be economical: prefer tight prose and short references over long \
verbatim dumps, and do not pad.
{user_context_section}
CRITICAL: If earlier turns include a prior compaction summary (marked with a \
\"This session is being continued\" preamble or \"[Compacted\" stub), treat it as \
authoritative for the early history and carry its still-relevant information forward.

Think through the conversation in your private reasoning before writing; do NOT emit a \
separate analysis block. Output the final summary inside a single <summary>...</summary> \
block, organized into the following numbered sections. Include every section heading \
even if a section is empty (write \"None\" in that case):

1. Primary Request and Intent: All of the user's explicit requests and their underlying \
intent, in detail. Preserve nuance and any constraints, scope boundaries, or stated preferences.
2. Key Technical Concepts: All important technologies, languages, frameworks, libraries, \
tools, and patterns discussed or relied upon.
3. Files and Code Sections: Every file examined, created, or modified. For each, give \
the full path, why it matters, and the relevant code — include full snippets of any \
code you wrote or changed (with the most recent edits in full), not just descriptions.
4. Errors and Fixes: Every error, failed command, or test/build failure encountered, \
the root cause, and exactly how it was fixed. Note any fix that came from user feedback verbatim.
5. Problem Solving: Problems already solved and any in-progress diagnosis or troubleshooting.
6. All User Messages: List ALL messages from the user that are not tool results, in order. \
Do NOT include this summarization instruction itself.
7. Pending Tasks: Tasks the user has explicitly asked for that are not yet complete. \
Do not invent tasks the user never requested.
8. Current Work: Precisely what you were doing immediately before this summary request.
9. Optional Next Step: The single next step that directly continues the most recent work.

IMPORTANT: Do NOT call or use any tools. Respond with ONLY the <summary>...</summary> \
block as your text output."
    )
}

/// Longest `/compact` note kept in native instructions, so the fixed prompt
/// (with its "do not call tools" line) always fits the provider's
/// 16,384-character `instructions` cap.
const NATIVE_NOTE_MAX_CHARS: usize = 8_000;

/// `max_tokens` of a native compaction call. It caps the whole call,
/// thinking included, so it leaves room beyond the summary itself.
const NATIVE_COMPACT_MAX_TOKENS: u32 = 8_192;

/// [`compact_instructions`] for a native compaction, with the note capped.
fn native_compact_instructions(user_context: Option<&str>) -> String {
    let note: Option<String> =
        user_context.map(|note| note.chars().take(NATIVE_NOTE_MAX_CHARS).collect());
    compact_instructions(note.as_deref())
}

/// The compaction block of a native compaction response: `stop_reason`
/// `"compaction"` and exactly one `compaction` block. Anything else (a
/// truncated, refused or tool-calling summary comes back as HTTP 200 with
/// empty content) is `None`.
fn native_compaction_block(resp: LlmResponse) -> Option<ContentBlock> {
    let stop_reason = resp.stop_reason;
    let mut blocks = resp.content.into_iter();
    match (stop_reason.as_deref(), blocks.next(), blocks.next()) {
        (Some("compaction"), Some(block @ ContentBlock::Compaction { .. }), None) => Some(block),
        (stop_reason, ..) => {
            tracing::debug!(?stop_reason, "native compaction returned no block");
            None
        }
    }
}

/// Wall-clock limit of one summary call, retries included.
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(120);

/// Transport for summary calls: bounded by [`SUMMARY_TIMEOUT`], with a short
/// retry policy. Within that limit a busy provider is waited out for as long
/// as a step would wait (`rate_limit_wait`): the step after a failed summary
/// goes to the same provider, only with the whole context.
fn summary_transport(
    redactor: Option<Arc<whycodes_llm::Redactor>>,
    rate_limit_wait: Duration,
) -> whycodes_llm::LlmTransport {
    whycodes_llm::LlmTransport {
        redactor,
        complete_timeout: Some(SUMMARY_TIMEOUT),
        retry: whycodes_llm::RetryPolicy {
            max_retries: 2,
            initial_backoff: std::time::Duration::from_millis(200),
            max_backoff: std::time::Duration::from_secs(3),
            max_elapsed: std::time::Duration::from_secs(90),
            full_jitter: true,
            rate_limit_wait,
        },
    }
}

/// `threshold`, lowered so `percent` of a `window`-token context stays free.
/// `0` (auto-compact off) stays `0`.
pub(crate) fn buffered_threshold(threshold: usize, percent: u8, window: u64) -> usize {
    let cap = window.saturating_mul(u64::from(100u8.saturating_sub(percent))) / 100;
    threshold.min(usize::try_from(cap).unwrap_or(usize::MAX))
}

impl Agent {
    /// The token count that triggers auto-compaction for `provider/model`:
    /// `compaction_threshold`, or lower when `compaction_buffer_percent` is
    /// set and the model's window (config, then built-in catalog, then
    /// `max_context_tokens`) is too small to hold it plus the buffer.
    pub(crate) fn compaction_threshold_for(&self, provider: &str, model: &str) -> usize {
        let Some(percent) = self.compaction_buffer_percent else {
            return self.compaction_threshold;
        };
        buffered_threshold(
            self.compaction_threshold,
            percent,
            self.context_window_for(provider, model),
        )
    }

    /// Above how many tokens old tool results are shrunk before a step: three
    /// quarters of what the conversation may grow to, which is the compaction
    /// threshold or the model's window, whichever is smaller.
    pub(crate) fn shrink_threshold_for(&self, provider: &str, model: &str) -> usize {
        let window =
            usize::try_from(self.context_window_for(provider, model)).unwrap_or(usize::MAX);
        let room = match self.compaction_threshold_for(provider, model) {
            0 => window,
            threshold => threshold.min(window),
        };
        room.saturating_mul(3) / 4
    }

    /// The context window of `provider/model`: config, then the built-in
    /// catalog, then `max_context_tokens`.
    fn context_window_for(&self, provider: &str, model: &str) -> u64 {
        let configured = self
            .configured_windows
            .get(&format!("{provider}/{model}"))
            .or_else(|| self.configured_windows.get(&format!("/{model}")))
            .copied();
        whycodes_llm::resolve_context_window(
            provider,
            model,
            configured,
            None,
            self.fallback_context_tokens,
        )
    }

    /// Up to how many tokens auto-compaction keeps the conversation as it is
    /// when no model-written summary is available: the window less
    /// [`KEEP_ORIGINAL_HEADROOM_PERCENT`] for the reply and the next results.
    pub(crate) fn keep_original_limit(&self, provider: &str, model: &str) -> usize {
        buffered_threshold(
            usize::MAX,
            KEEP_ORIGINAL_HEADROOM_PERCENT,
            self.context_window_for(provider, model),
        )
    }
}

/// Share of the context window left free when auto-compaction keeps the
/// conversation instead of replacing it with the local summary.
pub(crate) const KEEP_ORIGINAL_HEADROOM_PERCENT: u8 = 20;

/// What an auto-compaction pass did.
#[derive(Debug)]
pub(crate) enum AutoCompact {
    /// The conversation was compacted (or a cheap pass shrank it).
    Compacted(whycodes_session::CompactOutcome),
    /// A model-written summary was wanted but none came (the call failed or
    /// is cooling down after a failure), and the conversation still fits
    /// the window, so it was kept: the local summary would drop most of it.
    Kept { tokens: usize },
}

impl AutoCompact {
    /// The pass as a [`whycodes_session::CompactOutcome`]; a kept
    /// conversation of `messages` messages changed nothing.
    pub(crate) fn into_outcome(self, messages: usize) -> whycodes_session::CompactOutcome {
        match self {
            Self::Compacted(outcome) => outcome,
            Self::Kept { tokens } => whycodes_session::CompactOutcome {
                tokens_before: tokens,
                tokens_after: tokens,
                messages_before: messages,
                messages_after: messages,
                dropped_transcript: String::new(),
            },
        }
    }
}

/// How long compaction keeps to the local summary after a model-written
/// one failed, so a slow or exhausted provider does not stall every step.
pub(crate) const SUMMARY_COOLDOWN: Duration = Duration::from_secs(600);

/// When a model-written summary last failed (shared with background jobs).
pub(crate) type SummaryFailure = Arc<Mutex<Option<Instant>>>;

fn cooling_down(failed_at: &SummaryFailure) -> bool {
    super::recover_lock(failed_at).is_some_and(|t| t.elapsed() < SUMMARY_COOLDOWN)
}

/// Share of `compaction_threshold` at which a summary of the current prefix
/// is prepared in the background, so the compaction at the threshold does not
/// wait for a model call.
pub(crate) const SPECULATIVE_LEAD_PERCENT: usize = 85;

/// A background summary of the messages before the last user turn.
pub(crate) struct SpeculativeSummary {
    session_id: String,
    prefix_end: usize,
    handle: tokio::task::JoinHandle<Option<String>>,
}

impl Agent {
    /// Start summarizing the prefix in the background. Returns whether a job
    /// was started: not when compaction is local-only, when a job for this
    /// prefix already exists, when there is no prefix, or when the cut lies
    /// inside the running turn (it moves with every step, so the summary
    /// would be stale by the time it is needed).
    pub(crate) fn maybe_spawn_speculative_summary(
        &self,
        session: &Session,
        provider_name: &str,
        model: &str,
        api_key: &str,
    ) -> bool {
        // Local-only: a native block is signed for the exact messages it was
        // asked about, so preparing one ahead would need the provider's
        // background swap bookkeeping. With native compaction on, the
        // threshold pass asks the provider directly instead.
        if !self.compaction_llm
            || api_key.is_empty()
            || cooling_down(&self.summary_failed_at)
            || self.native_compaction_enabled(provider_name, model, api_key)
            || session.turn_cut().is_some()
        {
            return false;
        }
        let Some((prefix_end, transcript)) = session.prefix_transcript_for_summary() else {
            return false;
        };
        let mut slot = super::recover_lock(&self.speculative_summary);
        if let Some(job) = slot.as_ref()
            && job.session_id == session.id
            && job.prefix_end == prefix_end
        {
            return false;
        }
        if let Some(stale) = slot.take() {
            stale.handle.abort();
        }
        let registry = Arc::clone(&self.provider_registry);
        let redactor = self.secrets.clone();
        let failed_at = Arc::clone(&self.summary_failed_at);
        let rate_limit_wait = self.rate_limit_wait;
        let provider_name = provider_name.to_string();
        let model = model.to_string();
        let api_key = api_key.to_string();
        let handle = tokio::spawn(async move {
            summarize_with_model(
                &registry,
                redactor,
                &failed_at,
                &transcript,
                &provider_name,
                &model,
                &api_key,
                None,
                rate_limit_wait,
            )
            .await
        });
        *slot = Some(SpeculativeSummary {
            session_id: session.id.clone(),
            prefix_end,
            handle,
        });
        true
    }

    /// Drop a background summary nobody will read (the turn was cancelled).
    pub(crate) fn abort_speculative_summary(&self) {
        if let Some(job) = super::recover_lock(&self.speculative_summary).take() {
            job.handle.abort();
        }
    }

    /// The prepared summary when it still describes the session's prefix.
    /// Consumes the job; a stale one (other session, or the prefix moved) is
    /// aborted and `None` is returned.
    pub(crate) async fn take_speculative_summary(&self, session: &Session) -> Option<String> {
        let job = super::recover_lock(&self.speculative_summary).take()?;
        let fresh =
            job.session_id == session.id && session.compaction_prefix_end() == Some(job.prefix_end);
        if !fresh {
            job.handle.abort();
            return None;
        }
        match job.handle.await {
            Ok(Some(summary)) if !summary.trim().is_empty() => Some(summary),
            Ok(_) => None,
            Err(err) => {
                tracing::debug!(error = %err, "speculative summary task did not finish");
                None
            }
        }
    }

    /// [`Self::compact_session`] with a summary prepared earlier: the same
    /// cheap passes and `pre_compact` hooks, no model call.
    pub(crate) async fn compact_with_summary(
        &self,
        session: &mut Session,
        summary: &str,
    ) -> whycodes_session::CompactOutcome {
        session.truncate_large_tool_results();
        session.spill_old_tool_results(&mut super::spill::artifact_store(
            session.project_path.clone(),
        ));
        session.prune_old_tool_results();
        if session.messages.is_empty() {
            return whycodes_session::CompactOutcome::default();
        }
        self.run_pre_compact_hooks(session).await;
        session.apply_full_replace(summary)
    }

    /// Whether a compaction pass asks the provider first:
    /// `compaction_method = "auto"`, model calls allowed (`compaction_llm`),
    /// a key, and a model with [`whycodes_llm::capabilities::ModelCapabilities::compaction`].
    fn native_compaction_enabled(&self, provider_name: &str, model: &str, api_key: &str) -> bool {
        self.compaction_native
            && self.compaction_llm
            && !api_key.is_empty()
            && !cooling_down(&self.summary_failed_at)
            && whycodes_llm::capabilities::detect_capabilities(provider_name, model).compaction
    }

    /// Provider-native compaction: the messages before the last real user
    /// turn go to the provider with the turn's system prompt, tools and
    /// thinking settings; the returned block replaces them. `None` (with a
    /// debug log) whenever that does not work out, so the caller runs
    /// full-replace instead.
    async fn native_compact(
        &self,
        session: &mut Session,
        provider_name: &str,
        model: &str,
        api_key: &str,
        user_context: Option<&str>,
    ) -> Option<whycodes_session::CompactOutcome> {
        if !self.native_compaction_enabled(provider_name, model, api_key) {
            return None;
        }
        let Some((cut, prefix)) = session.native_compaction_prefix() else {
            tracing::debug!("no cut for native compaction; using full-replace");
            return None;
        };
        let provider = self.provider_registry.get_for_side_request(provider_name)?;
        let mut request = session.build_request(
            self.step_tools(),
            Some(NATIVE_COMPACT_MAX_TOKENS),
            self.info.temperature,
            Some(true),
        );
        request.messages = Arc::from(prefix);
        request.use_prompt_cache = self.use_prompt_cache;
        crate::thinking_acc::attach_thinking_request(
            &mut request,
            provider_name,
            model,
            self.info.model.as_ref(),
            self.reasoning_effort.as_deref(),
        );
        let instructions = native_compact_instructions(user_context);
        let transport = summary_transport(self.secrets.clone(), self.rate_limit_wait);
        let block = match transport
            .compact(provider, &request, api_key, model, &instructions)
            .await
        {
            Ok(resp) => native_compaction_block(resp)?,
            Err(err) => {
                tracing::debug!(error = %err, "native compaction failed; using full-replace");
                return None;
            }
        };
        Some(session.apply_native_compaction(cut, block))
    }

    /// Full-replace compact: summarize the whole conversation,
    /// keep the last real user query + current-turn tail (its last steps when
    /// the turn is long), replace the rest with a continuation carrier.
    ///
    /// Manual `/compact [context]` always runs this (no token threshold).
    /// Auto-compact uses the same path when over `compaction_threshold`.
    /// With `compaction_method = "auto"` and a capable model the provider's
    /// own compaction runs first ([`Self::native_compact`]). Falls back to a
    /// local stub when LLM is off, the key is missing, or sampling fails.
    pub async fn compact_session(
        &self,
        session: &mut Session,
        provider_name: &str,
        model: &str,
        api_key: &str,
        user_context: Option<&str>,
    ) -> whycodes_session::CompactOutcome {
        self.compact_or_keep(session, provider_name, model, api_key, user_context, None)
            .await
            .into_outcome(session.messages.len())
    }

    /// Auto-compaction at the threshold: [`Self::compact_session`], except
    /// that a conversation still within [`Self::keep_original_limit`] is
    /// kept when the model-written summary it wanted did not come.
    pub(crate) async fn auto_compact_session(
        &self,
        session: &mut Session,
        provider_name: &str,
        model: &str,
        api_key: &str,
    ) -> AutoCompact {
        let keep_under = self.keep_original_limit(provider_name, model);
        self.compact_or_keep(
            session,
            provider_name,
            model,
            api_key,
            None,
            Some(keep_under),
        )
        .await
    }

    /// Whether a pass now would only end in [`AutoCompact::Kept`]: a summary
    /// is wanted, the last one failed less than [`SUMMARY_COOLDOWN`] ago, none
    /// was prepared, and `tokens` still fit. Asked before each pass, because a
    /// pass runs the `pre_compact` hooks and rewrites old results first.
    pub(crate) fn waits_for_summary(
        &self,
        session: &Session,
        tokens: usize,
        provider_name: &str,
        model: &str,
        api_key: &str,
    ) -> bool {
        self.compaction_llm
            && !api_key.is_empty()
            && cooling_down(&self.summary_failed_at)
            && session.compaction_prefix_end().is_some_and(|end| end > 0)
            && super::recover_lock(&self.speculative_summary).is_none()
            && tokens <= self.keep_original_limit(provider_name, model)
    }

    async fn compact_or_keep(
        &self,
        session: &mut Session,
        provider_name: &str,
        model: &str,
        api_key: &str,
        user_context: Option<&str>,
        keep_under: Option<usize>,
    ) -> AutoCompact {
        session.truncate_large_tool_results();
        session.spill_old_tool_results(&mut super::spill::artifact_store(
            session.project_path.clone(),
        ));
        session.prune_old_tool_results();
        if session.messages.is_empty() {
            return AutoCompact::Compacted(whycodes_session::CompactOutcome::default());
        }
        self.run_pre_compact_hooks(session).await;
        if let Some(outcome) = self
            .native_compact(session, provider_name, model, api_key, user_context)
            .await
        {
            return AutoCompact::Compacted(outcome);
        }

        let transcript = session.transcript_for_full_summary(0);
        // Nothing before the cut: it keeps every message, so a model call
        // could not shrink anything.
        let model_can_help = self.compaction_llm
            && !api_key.is_empty()
            && !transcript.trim().is_empty()
            && session.prefix_transcript_for_summary().is_some();
        let summary = if model_can_help && !cooling_down(&self.summary_failed_at) {
            summarize_with_model(
                &self.provider_registry,
                self.secrets.clone(),
                &self.summary_failed_at,
                &transcript,
                provider_name,
                model,
                api_key,
                user_context,
                self.rate_limit_wait,
            )
            .await
            .filter(|s| !s.trim().is_empty())
        } else {
            None
        };
        let summary = match summary {
            Some(summary) => summary,
            None => {
                let tokens = session.token_count_cached();
                if model_can_help && keep_under.is_some_and(|limit| tokens <= limit) {
                    return AutoCompact::Kept { tokens };
                }
                session.local_full_replace_summary()
            }
        };
        AutoCompact::Compacted(session.apply_full_replace(&summary))
    }
}

/// Structured summarizer used by full-replace compact (session model). Free
/// of `Agent` so a speculative job can run it from a background task.
#[allow(clippy::too_many_arguments)]
async fn summarize_with_model(
    registry: &ProviderRegistry,
    redactor: Option<Arc<whycodes_llm::Redactor>>,
    failed_at: &SummaryFailure,
    transcript: &str,
    provider_name: &str,
    model: &str,
    api_key: &str,
    user_context: Option<&str>,
    rate_limit_wait: Duration,
) -> Option<String> {
    {
        if transcript.trim().is_empty() {
            return None;
        }
        let provider = registry.get_for_side_request(provider_name)?;
        use whycodes_core::types::{LlmRequest, Message, MessageContent, Role};
        let request = LlmRequest {
            system: String::new(),
            messages: std::sync::Arc::from(vec![Message {
                role: Role::User,
                content: MessageContent::Text(build_compact_summary_prompt(
                    transcript,
                    user_context,
                )),
                tool_call_id: None,
                name: None,
                created_at: None,
            }]),
            tools: std::sync::Arc::from([]),
            // As a step sends it: a cap would count thinking too, and a model
            // that thinks past it returns no text. The deadline bounds the call.
            max_tokens: None,
            temperature: Some(0.2),
            top_p: None,
            top_k: None,
            stop_sequences: None,
            thinking: whycodes_llm::ThinkingConfig::side_call_thinking(provider_name, model),
            use_prompt_cache: false,
            session_key: None,
        };
        let transport = summary_transport(redactor, rate_limit_wait);
        match transport.complete(provider, &request, api_key, model).await {
            Ok(resp) => {
                let text = resp
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    .trim()
                    .to_string();
                if text.is_empty() {
                    tracing::warn!(
                        stop_reason = ?resp.stop_reason,
                        "LLM compact summary came back without text"
                    );
                    *super::recover_lock(failed_at) = Some(Instant::now());
                    return None;
                }
                Some(text)
            }
            Err(e) => {
                tracing::warn!(error = %e, "LLM compact summary failed");
                *super::recover_lock(failed_at) = Some(Instant::now());
                None
            }
        }
    }
}

#[cfg(test)]
#[path = "compact_tests.rs"]
mod tests;
