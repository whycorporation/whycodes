//! Conversation turn loop (LLM stream → tool batch → repeat).

use futures::StreamExt;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use whycodes_core::types::{ContentBlock, StreamEvent, ToolResult};
use whycodes_session::session::Session;

use crate::events::{TurnEvent, TurnOpts, emit, is_cancelled, wait_until_cancelled};
use crate::stream_rules::StreamChannel;
use crate::tool_stream::ToolCallAssembler;

use super::{
    Agent, DOOM_LOOP_THRESHOLD, MAX_CONSECUTIVE_COMPACT_FAILURES, append_request_user_suffix,
    settle_checkpoint_rewind, tool_call_signature, tool_result_digest, would_doom_loop,
};

impl Agent {
    /// Tool schemas sent with a step (cached; extra activations still apply).
    pub(crate) fn step_tools(&self) -> std::sync::Arc<[whycodes_core::types::ToolDefinition]> {
        let extra = self.activated_tools_snapshot();
        let defs = self.tool_executor.get_definitions_profile_extra(
            &self.info.permission,
            self.tool_profile,
            &extra,
        );
        if !self.swarm_enabled && defs_include_swarm(&defs) {
            defs_without_swarm(&defs).into()
        } else {
            defs
        }
    }

    /// Run a single conversation turn (no streaming UI events).
    ///
    /// `max_turns` is a headless safety cap (`None` = unlimited, as in
    /// the TUI). Interactive sessions pass `None` and stop on end-of-turn,
    /// cancel, or doom-loop instead.
    pub async fn run_turn(
        &self,
        session: &mut Session,
        provider_name: &str,
        model: &str,
        api_key: &str,
        max_turns: Option<usize>,
    ) -> whycodes_core::Result<String> {
        self.run_turn_with_events(
            session,
            TurnOpts {
                provider_name,
                model,
                api_key,
                max_turns,
                events: None,
                cancel: None,
            },
        )
        .await
    }

    /// Run a turn, optionally streaming `TurnEvent`s and honouring a cancel flag (Esc).
    ///
    /// `session_start` / `user_prompt_submit` hooks run first; `stop` hooks
    /// run after a reply.
    pub async fn run_turn_with_events(
        &self,
        session: &mut Session,
        opts: TurnOpts<'_>,
    ) -> whycodes_core::Result<String> {
        let prompt = session
            .messages
            .iter()
            .rev()
            .find(|m| m.role == whycodes_core::types::Role::User)
            .and_then(|m| m.content.as_text().map(str::to_string))
            .unwrap_or_default();
        self.run_prompt_hooks(session, &prompt).await?;
        let usage_before = session.usage.clone();
        let cancel = opts.cancel.clone();
        let events = opts.events.clone();
        let steps = Box::pin(self.run_turn_steps(session, opts));
        let outcome = match self.time_limit {
            // Dropping the steps stops a running command or model reply too.
            Some(limit) => tokio::time::timeout(limit, steps).await.map_err(|_| limit),
            None => Ok(steps.await),
        };
        let reply = match outcome {
            Ok(Ok(reply)) => reply,
            Err(limit) => {
                self.abort_speculative_summary();
                let note = crate::time_limit::stopped_note(limit);
                tracing::warn!("turn reached its time limit");
                emit(&events, TurnEvent::Status(note.clone()));
                format!("[{note}]")
            }
            Ok(Err(e)) => {
                // Esc: the summary prepared for this turn's compaction would
                // run on for up to a minute, paid for and never read.
                if is_cancelled(&cancel) {
                    self.abort_speculative_summary();
                }
                return Err(e);
            }
        };
        self.run_stop_hooks(session, &reply, &usage_before).await;
        Ok(reply)
    }

    /// The model/tool step loop of one user turn.
    async fn run_turn_steps(
        &self,
        session: &mut Session,
        opts: TurnOpts<'_>,
    ) -> whycodes_core::Result<String> {
        let TurnOpts {
            provider_name,
            model,
            api_key,
            max_turns,
            events,
            cancel,
        } = opts;
        session.stream_rules.begin_turn();
        let watch_tool_args = self.stream_rules.iter().any(|r| {
            r.scopes
                .contains(&whycodes_config::StreamRuleScope::ToolArgs)
        });
        // Trivial chit-chat: omit tools entirely (huge prefill savings).
        // Only on short single-user sessions — once tools were used, keep them.
        let last_user = session
            .messages
            .iter()
            .rev()
            .find(|m| m.role == whycodes_core::types::Role::User)
            .and_then(|m| m.content.as_text().map(|s| s.to_string()))
            .unwrap_or_default();
        let magic = crate::magic_keywords::scan(&last_user, &self.magic_keywords);
        let skip_cache = self
            .skip_prompt_cache_once
            .swap(false, std::sync::atomic::Ordering::Relaxed);
        // Prewalk plans on `model_plan`, like the `plan` agent.
        let plan_role = if self.prewalk {
            "plan"
        } else {
            &self.info.name
        };
        let (role_provider, role_model) = crate::routing::resolve_agent_model(
            provider_name,
            model,
            plan_role,
            self.model_plan.as_deref(),
        );
        let provider_name = role_provider.as_str();
        let model = role_model.as_str();
        let tools_free_chat = crate::title::is_trivial_title_seed(&last_user)
            && session.user_message_count() <= 1
            && !transcript_has_tool_work(&session.messages);

        // Classify once per user turn (zero LLM cost): badge, posture, tool auth.
        let turn_intent = crate::intent::classify_user_intent(&last_user);
        {
            let badge = crate::intent::badge_label(&turn_intent)
                .unwrap_or("")
                .to_string();
            let (notice_kind, notice) =
                match crate::intent::intent_notice(&turn_intent, &self.info.name) {
                    Some(n) => {
                        let k = match n.kind {
                            crate::intent::IntentNoticeKind::Info => "info",
                            crate::intent::IntentNoticeKind::Warning => "warning",
                        };
                        (k.to_string(), n.message)
                    }
                    None => (String::new(), String::new()),
                };
            emit(
                &events,
                TurnEvent::Intent {
                    kind: turn_intent.intent.as_str().to_string(),
                    confidence: turn_intent.confidence,
                    badge,
                    notice_kind,
                    notice,
                },
            );
        }

        // Model-only text for this turn: memory recall, the intent posture and
        // the magic-keyword notice. Pinned to the turn's prompt so every step,
        // and every later turn, sends that message byte-identical; adding it to
        // whichever user message came last moved it with each recovery note and
        // dropped it at the next turn, breaking the cached prefix each time.
        let mut turn_suffix = session.turn_context.clone().unwrap_or_default();
        if crate::intent::should_inject(self.intent_guidance, &turn_intent)
            && let Some(posture) = crate::intent::posture_suffix(&turn_intent, &self.info.name)
        {
            turn_suffix.push_str(&posture);
            let intent = turn_intent.intent.as_str();
            let confidence = turn_intent.confidence;
            tracing::debug!(intent, confidence, agent = %self.info.name, "intent posture pinned");
        }
        if magic.any() {
            turn_suffix.push_str(&magic.notice());
            let (ultrathink, orchestrate) = (magic.ultrathink, magic.orchestrate);
            tracing::debug!(ultrathink, orchestrate, "magic keyword notice pinned");
        }
        let mut turn_anchor = None;

        let provider = self
            .provider_registry
            .get(provider_name)
            .ok_or_else(|| {
                whycodes_core::Error::llm(format!(
                    "Unknown provider: {}. Available: anthropic, openai, google, google-antigravity, and configured custom providers",
                    provider_name
                ))
            })?;
        // A prompt-only provider (decision models) reads the prompt as the
        // question: no recall, posture or keyword notice may ride along.
        if provider.prompt_only() {
            turn_suffix.clear();
        }

        // Completed LLM steps. A step that is retried before its stream finished
        // (overflow, credential rotation, fallback, stream rule, harmony leak)
        // is not counted, so `max_turns` and the first-step suffixes see the
        // retry as the same step.
        let mut turn_count = 0;
        let mut final_text = String::new();
        // Latency: wall clock for the whole user turn (all LLM steps + tools).
        let user_turn_t0 = Instant::now();
        let mut ttft_ms: Option<u128> = None;
        // Tells the model how much of `generate --time-limit` is left.
        let mut time_notes = self
            .time_limit
            .map(|total| crate::time_limit::TimeNotes::new(user_turn_t0, total));
        // Steps refused as a doom loop this turn; the turn ends at the cap.
        let mut doom_refusals: u32 = 0;
        // Recent tool signatures for doom-loop detection.
        let mut recent_tool_sigs: VecDeque<(String, u64)> = VecDeque::with_capacity(8);
        // Autocompact circuit breaker: stop retrying after N ineffective passes.
        let mut compact_failures: u32 = 0;
        let mut compact_paused = false;
        // The status for a context kept whole was shown this turn.
        let mut context_kept_noted = false;
        let mut overflow_retries: u32 = 0;
        let mut harmony_retries: u32 = 0;
        // Steps in a row cut off at the output token limit.
        let mut cut_offs: u32 = 0;
        // A todo list was written this turn / the model was reminded of it.
        let (mut todos_written, mut todos_reminded) = (false, false);
        // A tool ran this turn / a reply that announced a step was nudged.
        let (mut tools_ran, mut stall_reminded) = (false, false);
        let small_talk = turn_intent.intent == crate::intent::UserIntent::Trivial;
        // Mid-stream drop retry (`stream_retry_secs`): first drop + count.
        let mut stream_drop_t0: Option<Instant> = None;
        let mut stream_drops: usize = 0;
        let mut api_key = api_key.to_string();
        // Set once the primary fails to open, or at the prewalk hand-off;
        // sticks for the rest of this turn. The index is the next
        // `fallback_models` entry to try.
        let mut fallback: Option<(usize, super::FallbackTarget, &dyn whycodes_llm::LlmProvider)> =
            None;
        let (strong_provider, strong_model) = (provider_name, model);
        if let Some((target, next)) = self.prewalk_resume(strong_provider, strong_model) {
            emit(
                &events,
                TurnEvent::Status(format!(
                    "Prewalk: continuing on {}/{} (/prewalk restart plans again)",
                    target.provider, target.model
                )),
            );
            api_key = target.api_key.clone();
            fallback = Some((0, target, next));
        }

        loop {
            let (provider_name, model, provider) = match &fallback {
                Some((_, target, p)) => (target.provider.as_str(), target.model.as_str(), *p),
                None => (provider_name, model, provider),
            };
            let harmony = whycodes_llm::uses_harmony_dialect(provider_name, model);
            self.inject_background_completions(session);
            self.inject_steering(session, &events);
            // Cached schemas; extra activations still apply per step.
            let tools = if tools_free_chat {
                std::sync::Arc::from([])
            } else {
                self.step_tools()
            };
            let can_call_tools = !tools.is_empty();
            let tool_ctx = self.tool_context(session);
            if is_cancelled(&cancel) {
                emit(&events, TurnEvent::Cancelled);
                return Err(whycodes_core::Error::Agent("Cancelled".into()));
            }

            let max = max_turns.unwrap_or(0);
            // Out of steps: keep what was done (and say so) instead of an
            // error that dropped the turn's text, as a subagent already does.
            if max_turns.is_some() && turn_count >= max {
                let note = format!(
                    "Stopped at the step limit ({max}) before a final answer; \
                     raise --max-turns to let it finish."
                );
                tracing::warn!(max, "turn reached its step limit");
                emit(&events, TurnEvent::Status(note.clone()));
                append_step_text(&mut final_text, &format!("[{note}]"));
                break;
            }

            if let Some(note) = time_notes.as_mut().and_then(|n| n.due(Instant::now())) {
                session.add_agent_note(&note);
            }

            // Always shrink oversized / old tool dumps before prefill (cheap).
            // When still hot, shake older tool bodies harder so overflow is less likely.
            // Full-replace compact when over the configured token threshold —
            // and only while the circuit breaker has not tripped.
            let _truncated = session.truncate_large_tool_results();
            // Old results stay whole while the context has room: a model that
            // lost a file it read a few steps ago reads it again. Once the
            // context is filling they shrink in batches: each pass rewrites
            // the cached prefix, so one per step missed the cache every step.
            if session.token_count_cached() > self.shrink_threshold_for(provider_name, model)
                && session.old_tool_results_due()
            {
                let spilled = session.spill_old_tool_results(&mut super::spill::artifact_store(
                    session.project_path.clone(),
                ));
                let pruned = session.prune_old_tool_results();
                tracing::debug!(spilled, pruned, "shrank old tool results");
            }
            let compaction_threshold = self.compaction_threshold_for(provider_name, model);
            if compaction_threshold > 0
                && session.token_count_cached() > compaction_threshold.saturating_mul(7) / 8
            {
                let shaken = session.shake_old_tool_results();
                if shaken > 0 {
                    tracing::debug!(shaken, "shook old tool results before LLM step");
                }
            }
            if compaction_threshold > 0 && !compact_paused {
                let before = session.token_count_cached();
                if before > compaction_threshold {
                    let waits =
                        self.waits_for_summary(session, before, provider_name, model, &api_key);
                    if !waits {
                        emit(&events, TurnEvent::Status("Compacting context…".into()));
                    }
                    let compact = async {
                        if waits {
                            return super::compact::AutoCompact::Kept { tokens: before };
                        }
                        match self.take_speculative_summary(session).await {
                            Some(summary) => {
                                tracing::info!(
                                    "compacting with the summary prepared before the threshold"
                                );
                                super::compact::AutoCompact::Compacted(
                                    self.compact_with_summary(session, &summary).await,
                                )
                            }
                            None => {
                                self.auto_compact_session(session, provider_name, model, &api_key)
                                    .await
                            }
                        }
                    };
                    let pass = tokio::select! {
                        biased;
                        _ = wait_until_cancelled(&cancel) => {
                            emit(&events, TurnEvent::Cancelled);
                            return Err(whycodes_core::Error::Agent("Cancelled".into()));
                        }
                        pass = compact => pass,
                    };
                    match pass {
                        // Kept whole: neither a failure nor a reset, so the
                        // next step asks for a summary again once the
                        // cooldown ends.
                        super::compact::AutoCompact::Kept { tokens } => {
                            if !context_kept_noted {
                                context_kept_noted = true;
                                emit(
                                    &events,
                                    TurnEvent::Status(format!(
                                        "No summary available yet; keeping the full context \
                                         (~{tokens} tok, it still fits)"
                                    )),
                                );
                            }
                            tracing::info!(tokens, "kept the context: no model summary available");
                        }
                        super::compact::AutoCompact::Compacted(outcome) => {
                            if outcome.reduced() || outcome.dropped_messages() {
                                emit(
                                    &events,
                                    TurnEvent::Status(format!(
                                        "Compacted context ({} → {} msgs, ~{} → ~{} tok)…",
                                        outcome.messages_before,
                                        outcome.messages_after,
                                        outcome.tokens_before,
                                        outcome.tokens_after
                                    )),
                                );
                                tracing::info!(
                                    before_tokens = outcome.tokens_before,
                                    after_tokens = outcome.tokens_after,
                                    messages_before = outcome.messages_before,
                                    messages_after = outcome.messages_after,
                                    "auto-compact before LLM step"
                                );
                            }
                            compact_failures = next_compact_failures(
                                compact_failures,
                                outcome.still_over(compaction_threshold),
                            );
                            if compact_failures >= MAX_CONSECUTIVE_COMPACT_FAILURES
                                && !compact_paused
                            {
                                compact_paused = true;
                                emit(
                                    &events,
                                    TurnEvent::Status(format!(
                                        "Auto-compact paused after {MAX_CONSECUTIVE_COMPACT_FAILURES} \
                                     passes (~{} tok still over threshold)",
                                        outcome.tokens_after
                                    )),
                                );
                                tracing::warn!(
                                    failures = compact_failures,
                                    tokens = outcome.tokens_after,
                                    "autocompact circuit breaker tripped"
                                );
                            }
                        }
                    }
                } else if before.saturating_mul(100)
                    >= compaction_threshold.saturating_mul(super::compact::SPECULATIVE_LEAD_PERCENT)
                    && self.maybe_spawn_speculative_summary(session, provider_name, model, &api_key)
                {
                    tracing::debug!(
                        tokens = before,
                        "preparing a compaction summary ahead of the threshold"
                    );
                }
            }

            emit(
                &events,
                TurnEvent::Status(format!("LLM request (step {})…", turn_count + 1)),
            );

            // Pin once; again only when compaction replaced the pinned prompt.
            if !turn_suffix.is_empty()
                && !turn_anchor.is_some_and(|at| session.has_user_message_at(at))
            {
                turn_anchor = session.pin_prompt_suffix(&turn_suffix);
            }
            let mut request = session.build_request(tools, None, self.info.temperature, Some(true));
            // No stamped prompt to pin to (an old resumed transcript): carry the
            // text on the latest user message of each request instead.
            if turn_anchor.is_none() && !turn_suffix.is_empty() {
                append_request_user_suffix(&mut request, &turn_suffix);
            }
            request.use_prompt_cache = self.use_prompt_cache && !skip_cache;
            crate::thinking_acc::attach_thinking_request(
                &mut request,
                provider_name,
                model,
                self.info.model.as_ref(),
                self.reasoning_effort.as_deref(),
            );
            if magic.ultrathink {
                crate::thinking_acc::apply_ultrathink(&mut request, model);
            }

            let mut accumulated_text = String::new();
            let mut accumulated_thinking = String::new();
            let mut thinking_acc = crate::thinking_acc::ThinkingAccumulator::new();
            let mut turn_usage = whycodes_core::types::Usage::default();
            let mut assembler = ToolCallAssembler::new();
            let mut speculative_reads: Vec<crate::speculative_read::SpeculativeRead> = Vec::new();
            let mut hit_output_limit = false;
            let step_t0 = Instant::now();

            // Professional transport: classify + full-jitter backoff + Retry-After.
            // Only the HTTP open is retried — mid-stream drops stay single-shot.
            // Race the open against cancel so a hung gateway cannot ignore Esc.
            // Bind transport so `stream()`'s future is not tied to a temporary.
            let transport = whycodes_llm::default_transport()
                .with_redactor(self.secrets.clone())
                .with_retry(whycodes_llm::RetryPolicy {
                    rate_limit_wait: self.rate_limit_wait,
                    ..whycodes_llm::RetryPolicy::default()
                });
            let race_ids = self.race_partner(provider_name, model);
            let race_provider = race_ids
                .as_ref()
                .and_then(|(p, _)| self.provider_registry.get(p.as_str()));
            // The partner may be another provider: it gets its own key, never
            // this turn's (that would send it to a third party).
            let race_key = race_ids
                .as_ref()
                .map(|(p, _)| super::side_request_key(p, provider_name, &api_key))
                .unwrap_or_default();
            let race_target = match (race_ids.as_ref(), race_provider) {
                (Some((_, m)), Some(rp)) => Some(whycodes_llm::StreamTarget {
                    provider: rp,
                    api_key: &race_key,
                    model: m.as_str(),
                }),
                _ => None,
            };
            let opened = tokio::select! {
                biased;
                _ = wait_until_cancelled(&cancel) => {
                    emit(&events, TurnEvent::Cancelled);
                    return Err(whycodes_core::Error::Agent("Cancelled".into()));
                }
                opened = transport.stream_turn(
                    whycodes_llm::StreamTarget {
                        provider,
                        api_key: &api_key,
                        model,
                    },
                    &request,
                    whycodes_llm::StreamTurnOpts {
                        cache: self.response_cache && request.tools.is_empty() && !skip_cache,
                        race: race_target,
                        race_after: self.race_after,
                    },
                ) => opened,
            };
            let turn = match opened {
                Ok(t) => t,
                Err(e) => {
                    let kind = whycodes_llm::classify(&e).kind;
                    if kind == whycodes_llm::ErrorKind::ContextOverflow && overflow_retries < 1 {
                        overflow_retries = overflow_retries.saturating_add(1);
                        emit(
                            &events,
                            TurnEvent::Status(
                                "Context overflow — compacting and retrying this step…".into(),
                            ),
                        );
                        let outcome = self
                            .compact_session(session, provider_name, model, &api_key, None)
                            .await;
                        tracing::info!(
                            after_tokens = outcome.tokens_after,
                            "compacted after context overflow"
                        );
                        continue;
                    }
                    if kind == whycodes_llm::ErrorKind::RateLimited {
                        let next = self.failover_api_key(provider_name, &api_key);
                        let (name, secret) = match &next {
                            Some((name, secret)) => (name.clone(), secret.clone()),
                            None => (String::new(), String::new()),
                        };
                        if !secret.is_empty() && secret != api_key {
                            let mut status = String::from("Rate limited — retrying ");
                            status.push_str(provider_name);
                            status.push('/');
                            status.push_str(model);
                            status.push_str(" on credential `");
                            status.push_str(&name);
                            status.push('`');
                            emit(&events, TurnEvent::Status(status));
                            api_key = secret;
                            self.set_sticky_credential(Some(name));
                            continue;
                        }
                    }
                    let from = fallback.as_ref().map_or(0, |(next, _, _)| *next);
                    if kind.retryable()
                        && let Some((idx, target)) =
                            self.next_fallback(from, provider_name, model, &api_key)
                        && let Some(next) = self.provider_registry.get(&target.provider)
                    {
                        let from_ref = format!("{provider_name}/{model}");
                        let to_ref = format!("{}/{}", target.provider, target.model);
                        emit(
                            &events,
                            TurnEvent::Status(format!(
                                "{from_ref} unavailable ({kind}) — falling back to {to_ref}"
                            )),
                        );
                        tracing::warn!(from = %from_ref, to = %to_ref, %kind, "model fallback");
                        api_key = target.api_key.clone();
                        fallback = Some((idx + 1, target, next));
                        continue;
                    }
                    return Err(e);
                }
            };
            // The request holds a full copy of the transcript. Once the stream is
            // open it is only needed to store a tools-free reply in the response
            // cache; drop it now otherwise instead of holding it while streaming.
            let cacheable = (self.response_cache && request.tools.is_empty()).then_some(request);
            let cache_hit = turn.cache_hit;
            if self.sticky_credential().is_none() {
                self.set_sticky_credential(Some("default".into()));
            }
            let race_tag = turn.race.as_str();
            if cache_hit {
                emit(&events, TurnEvent::Status("Response cache hit".into()));
            } else if turn.race.raced() {
                let partner = race_ids.as_ref().map(|(_, m)| m.as_str()).unwrap_or("?");
                emit(
                    &events,
                    TurnEvent::Status(format!("First-token race: {partner} ({race_tag})")),
                );
            }
            let mut event_stream = turn.events;
            let mut stream_rule_retry = false;

            // Stream body: check cancel between tokens *and* while idle waiting
            // for the next SSE line (select! with wait_until_cancelled).
            loop {
                let event = tokio::select! {
                    biased;
                    _ = wait_until_cancelled(&cancel) => {
                        crate::speculative_read::abort_all(&mut speculative_reads);
                        let mut blocks = thinking_acc.into_blocks();
                        if !accumulated_text.is_empty() {
                            blocks.push(ContentBlock::Text {
                                text: accumulated_text.clone(),
                            });
                            append_step_text(&mut final_text, &accumulated_text);
                        }
                        if !blocks.is_empty() {
                            session.add_assistant_message(blocks);
                        }
                        emit(&events, TurnEvent::Cancelled);
                        return Err(whycodes_core::Error::Agent("Cancelled".into()));
                    }
                    next = event_stream.next() => next,
                    _ = tokio::time::sleep(self.stream_idle) => {
                        let secs = self.stream_idle.as_secs();
                        let stalled = format!("stream stalled: no data for {secs} s");
                        let kind = whycodes_core::ErrorKind::Timeout;
                        Some(Err(whycodes_core::Error::llm_kind(kind, stalled)))
                    }
                };

                let Some(event) = event else {
                    break;
                };

                let event = match event {
                    Ok(ev) => ev,
                    Err(e)
                        if whycodes_llm::classify(&e).kind
                            == whycodes_llm::ErrorKind::ContextOverflow
                            && overflow_retries < 1 =>
                    {
                        crate::speculative_read::abort_all(&mut speculative_reads);
                        overflow_retries = overflow_retries.saturating_add(1);
                        emit(
                            &events,
                            TurnEvent::Status(
                                "Context overflow — compacting and retrying this step…".into(),
                            ),
                        );
                        let outcome = self
                            .compact_session(session, provider_name, model, &api_key, None)
                            .await;
                        tracing::info!(
                            after_tokens = outcome.tokens_after,
                            "compacted after streamed context overflow"
                        );
                        stream_rule_retry = true;
                        break;
                    }
                    Err(e) => {
                        crate::speculative_read::abort_all(&mut speculative_reads);
                        whycodes_core::logging::emit_sid(
                            "agent",
                            "error",
                            "turn.stream_error",
                            Some(session.id.as_str()),
                            Some(serde_json::json!({
                                "provider": provider_name,
                                "model": model,
                                "error": e.to_string(),
                            })),
                        );
                        let drops = (&mut stream_drop_t0, &mut stream_drops);
                        wait_stream_retry(self.stream_retry, drops, e, &events, &cancel).await?;
                        stream_rule_retry = true;
                        break;
                    }
                };

                match event {
                    StreamEvent::TextDelta { text } => {
                        thinking_acc.flush();
                        if ttft_ms.is_none() {
                            ttft_ms = Some(user_turn_t0.elapsed().as_millis());
                        }
                        emit(&events, TurnEvent::TextDelta(text.clone()));
                        accumulated_text.push_str(&text);
                        if check_stream_rules(
                            &self.stream_rules,
                            StreamChannel::Text,
                            &accumulated_text,
                            &mut speculative_reads,
                            &events,
                            session,
                        ) {
                            stream_rule_retry = true;
                            break;
                        }
                    }
                    StreamEvent::ToolUse { id, name, input } => {
                        thinking_acc.flush();
                        // Defer ToolStart until after argument fragments are
                        // merged — OpenAI streams send null/empty args first.
                        assembler.on_tool_use(id, name, input);
                        if watch_tool_args
                            && check_tool_args_rules(
                                &self.stream_rules,
                                &assembler,
                                &mut speculative_reads,
                                &events,
                                session,
                            )
                        {
                            stream_rule_retry = true;
                            break;
                        }
                        // Complete objects (Anthropic non-streamed) can start I/O now.
                        maybe_start_speculative(&mut speculative_reads, &assembler, &tool_ctx);
                    }
                    StreamEvent::ToolUseDelta {
                        id,
                        input_json_delta,
                    } => {
                        assembler.on_tool_use_delta(&id, &input_json_delta);
                        if watch_tool_args
                            && check_tool_args_rules(
                                &self.stream_rules,
                                &assembler,
                                &mut speculative_reads,
                                &events,
                                session,
                            )
                        {
                            stream_rule_retry = true;
                            break;
                        }
                        // Path often closes mid-stream — start `read` I/O early.
                        maybe_start_speculative(&mut speculative_reads, &assembler, &tool_ctx);
                    }
                    StreamEvent::Thinking { text } => {
                        if text.is_empty() {
                            continue;
                        }
                        if ttft_ms.is_none() {
                            ttft_ms = Some(user_turn_t0.elapsed().as_millis());
                        }
                        thinking_acc.push_text(&text);
                        emit(&events, TurnEvent::ThinkingDelta(text.clone()));
                        tracing::trace!(n = text.len(), "thinking delta");
                        accumulated_thinking.push_str(&text);
                        if check_stream_rules(
                            &self.stream_rules,
                            StreamChannel::Thinking,
                            &accumulated_thinking,
                            &mut speculative_reads,
                            &events,
                            session,
                        ) {
                            stream_rule_retry = true;
                            break;
                        }
                    }
                    StreamEvent::ThinkingDelta { text } => {
                        if text.is_empty() {
                            continue;
                        }
                        if ttft_ms.is_none() {
                            ttft_ms = Some(user_turn_t0.elapsed().as_millis());
                        }
                        thinking_acc.push_text(&text);
                        emit(&events, TurnEvent::ThinkingDelta(text.clone()));
                        tracing::trace!(n = text.len(), "thinking delta");
                        accumulated_thinking.push_str(&text);
                        if check_stream_rules(
                            &self.stream_rules,
                            StreamChannel::Thinking,
                            &accumulated_thinking,
                            &mut speculative_reads,
                            &events,
                            session,
                        ) {
                            stream_rule_retry = true;
                            break;
                        }
                    }
                    StreamEvent::ThinkingSignature { signature } => {
                        thinking_acc.push_signature(&signature);
                    }
                    StreamEvent::RedactedThinking { data } => {
                        thinking_acc.push_redacted(&data);
                    }
                    StreamEvent::MessageStop => break,
                    StreamEvent::Usage {
                        input_tokens,
                        output_tokens,
                    } => {
                        // Snapshot fold (max), not sum: Anthropic splits
                        // input/output across events; OpenAI-compat gateways
                        // often repeat the full usage object.
                        turn_usage.absorb_stream(input_tokens, output_tokens);
                    }
                    StreamEvent::CacheUsage {
                        creation_input_tokens,
                        read_input_tokens,
                    } => {
                        turn_usage.absorb_stream_cache(creation_input_tokens, read_input_tokens);
                    }
                    StreamEvent::MessageStart { .. } => skip_event(),
                    StreamEvent::MessageDelta { delta } => {
                        hit_output_limit |= is_output_limit_stop(&delta);
                    }
                    StreamEvent::Error { message } => {
                        if whycodes_llm::classify_message(&message).kind
                            == whycodes_llm::ErrorKind::ContextOverflow
                            && overflow_retries < 1
                        {
                            crate::speculative_read::abort_all(&mut speculative_reads);
                            overflow_retries = overflow_retries.saturating_add(1);
                            emit(
                                &events,
                                TurnEvent::Status(
                                    "Context overflow — compacting and retrying this step…".into(),
                                ),
                            );
                            let outcome = self
                                .compact_session(session, provider_name, model, &api_key, None)
                                .await;
                            tracing::info!(
                                after_tokens = outcome.tokens_after,
                                "compacted after streamed context overflow"
                            );
                            stream_rule_retry = true;
                            break;
                        }
                        crate::speculative_read::abort_all(&mut speculative_reads);
                        // A provider error event (`response.failed`, an
                        // overloaded upstream) is a drop like any other.
                        let e = whycodes_core::Error::llm(message);
                        let drops = (&mut stream_drop_t0, &mut stream_drops);
                        wait_stream_retry(self.stream_retry, drops, e, &events, &cancel).await?;
                        stream_rule_retry = true;
                        break;
                    }
                }
            }

            if stream_rule_retry {
                if !accumulated_text.is_empty() || !accumulated_thinking.is_empty() {
                    emit(
                        &events,
                        TurnEvent::DraftDiscarded {
                            text: accumulated_text,
                            thinking: accumulated_thinking,
                        },
                    );
                }
                continue;
            }
            // This step streamed to the end: a later drop gets a fresh window.
            (stream_drop_t0, stream_drops) = (None, 0);

            // Merge streamed argument fragments into parsed JSON objects.
            let mut tool_calls = assembler.finish();
            let step_ms = step_t0.elapsed().as_millis();
            // A response cut off at the output token limit is not an answer,
            // and its last tool call may hold half its arguments: run none of
            // them and ask the model to go on from where it stopped.
            let cut_off = hit_output_limit && cut_offs < MAX_CUT_OFFS;
            if cut_off {
                cut_offs += 1;
                let dropped = tool_calls.len();
                tracing::warn!(
                    dropped_tool_calls = dropped,
                    cut_offs,
                    "response cut off at the output token limit; continuing"
                );
                emit(
                    &events,
                    TurnEvent::Status("Response hit the output token limit — continuing…".into()),
                );
                tool_calls.clear();
            } else if hit_output_limit {
                // Still cut off after every continuation: keep the text as
                // the answer, but a call cut mid-arguments must not run.
                let dropped = tool_calls.len();
                tracing::warn!(
                    dropped_tool_calls = dropped,
                    "still cut off; keeping the text"
                );
                emit(
                    &events,
                    TurnEvent::Status("Response kept hitting the output token limit".into()),
                );
                tool_calls.clear();
            } else {
                cut_offs = 0;
            }

            if harmony
                && let Some(hit) = harmony_leak(&accumulated_text, &thinking_acc, &tool_calls)
            {
                crate::speculative_read::abort_all(&mut speculative_reads);
                let summary = hit.summary();
                let co_signal = hit.co_signal.as_str();
                tracing::warn!(
                    co_signal,
                    retry = harmony_retries,
                    "harmony protocol leak; discarding draft"
                );
                emit(
                    &events,
                    TurnEvent::Status(format!("{summary} — retrying this step…")),
                );
                if harmony_retries >= 2 {
                    return Err(whycodes_core::Error::Agent(format!(
                        "{summary}; stopped after {harmony_retries} retries"
                    )));
                }
                harmony_retries = harmony_retries.saturating_add(1);
                continue;
            }

            if let Some(request) = &cacheable
                && !cache_hit
                && !cut_off
                && tool_calls.is_empty()
                && !accumulated_text.trim().is_empty()
            {
                whycodes_llm::ResponseCache::global().store(request, model, &accumulated_text);
            }

            // Emit ToolStart with final parsed arguments (not the empty first chunk).
            for tc in &tool_calls {
                if ttft_ms.is_none() {
                    ttft_ms = Some(user_turn_t0.elapsed().as_millis());
                }
                emit(
                    &events,
                    TurnEvent::ToolStart {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        input: tc.arguments.clone(),
                    },
                );
            }

            // Once per turn, after the stream closes and before any tool runs.
            // A provider that reports nothing produces no event, so a silent
            // provider is distinguishable from a zero-cost turn.
            if !turn_usage.is_empty() {
                session.add_usage(&turn_usage);
                session
                    .cost
                    .add(self.step_cost(provider_name, model, &turn_usage));
                emit(&events, TurnEvent::Usage(turn_usage.clone()));
                if let Some(note) = Self::note_cache_read(session, &turn_usage, skip_cache) {
                    tracing::info!(session = %session.id, "{note}");
                    emit(&events, TurnEvent::Status(note));
                }
            }

            // The stream finished: this step counts.
            turn_count += 1;
            session
                .run_stats
                .record_request(provider_name, model, &turn_usage);

            let mut blocks: Vec<ContentBlock> = thinking_acc.into_blocks();

            if !accumulated_text.is_empty() {
                blocks.push(ContentBlock::Text {
                    text: accumulated_text.clone(),
                });
                append_step_text(&mut final_text, &accumulated_text);
            }

            for tc in &tool_calls {
                blocks.push(ContentBlock::ToolUse {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    input: tc.arguments.clone(),
                });
            }

            // Never persist an empty assistant turn — strict OpenAI-compatible
            // APIs reject assistant messages with no text/tool_calls.
            if !blocks.is_empty() {
                session.add_assistant_message(blocks);
            }

            if cut_off {
                crate::speculative_read::abort_all(&mut speculative_reads);
                session.add_agent_note(CUT_OFF_NOTE);
                continue;
            }

            // Stopping with open items on a list written this turn usually
            // means the model lost track of its plan: remind it once, then
            // accept the next stop (it may be blocked on the user).
            if tool_calls.is_empty()
                && todos_written
                && !todos_reminded
                && let Some(note) = self.open_todos_note(session)
            {
                todos_reminded = true;
                crate::speculative_read::abort_all(&mut speculative_reads);
                emit(
                    &events,
                    TurnEvent::Status("Todo list still has open items — continuing".into()),
                );
                session.add_agent_note(&note);
                continue;
            }

            // "Now I'll run the tests:" and no tool call: the turn would end
            // before the announced work. Nudge once, then accept the stop.
            if tool_calls.is_empty()
                && can_call_tools
                && !stall_reminded
                && crate::stall::announces_unfinished_step(&accumulated_text, tools_ran, small_talk)
            {
                stall_reminded = true;
                crate::speculative_read::abort_all(&mut speculative_reads);
                emit(
                    &events,
                    TurnEvent::Status(
                        "Reply announced a step without doing it — continuing".into(),
                    ),
                );
                session.add_agent_note(crate::stall::STALL_NOTE);
                continue;
            }

            if tool_calls.is_empty() {
                crate::speculative_read::abort_all(&mut speculative_reads);
                whycodes_core::logging::emit_sid(
                    "agent",
                    "info",
                    "turn.step",
                    Some(session.id.as_str()),
                    Some(serde_json::json!({
                        "step": turn_count,
                        "step_ms": step_ms,
                        "ttft_ms": ttft_ms,
                        "tool_batch_ms": null,
                        "tool_count": 0,
                        "tools_profile": self.tool_profile.as_str(),
                        "input_tokens": turn_usage.input_tokens,
                        "output_tokens": turn_usage.output_tokens,
                        "cache_read_tokens": turn_usage.cache_read_input_tokens,
                        "cache_creation_tokens": turn_usage.cache_creation_input_tokens,
                        "response_cache_hit": cache_hit,
                        "race": race_tag,
                        "done": true,
                    })),
                );
                break;
            }
            tools_ran = true;
            todos_written |= tool_calls
                .iter()
                .any(|tc| matches!(tc.name.as_str(), "todowrite" | "todo"));

            // Doom-loop: refuse identical tool+args repeated DOOM_LOOP_THRESHOLD times
            let doom_loop = would_doom_loop(&recent_tool_sigs, &tool_calls);
            let results = if doom_loop {
                doom_refusals += 1;
                crate::speculative_read::abort_all(&mut speculative_reads);
                emit(
                    &events,
                    TurnEvent::Status("Doom loop: identical tool call repeated — refusing".into()),
                );
                let tools: Vec<&str> = tool_calls.iter().map(|t| t.name.as_str()).collect();
                tracing::warn!(tools = ?tools, "doom loop refused");
                let mut refused = Vec::with_capacity(tool_calls.len());
                for tc in &tool_calls {
                    emit(
                        &events,
                        TurnEvent::ToolEnd {
                            id: tc.id.clone(),
                            content: format!(
                                "Doom loop: tool `{}` with the same arguments was repeated \
                                 {DOOM_LOOP_THRESHOLD}+ times. Stop retrying; change approach \
                                 or ask the user.",
                                tc.name
                            ),
                            is_error: true,
                        },
                    );
                    refused.push(ToolResult {
                        tool_call_id: tc.id.clone(),
                        content: format!(
                            "Doom loop: tool `{}` with the same arguments was repeated \
                             {DOOM_LOOP_THRESHOLD}+ times. Stop retrying; change approach \
                             or ask the user.",
                            tc.name
                        ),
                        is_error: true,
                    });
                    let sig = tool_call_signature(tc);
                    let digest = tool_result_digest(&refused[refused.len() - 1].content);
                    recent_tool_sigs.push_back((sig, digest));
                    while recent_tool_sigs.len() > 16 {
                        recent_tool_sigs.pop_front();
                    }
                }
                refused
            } else {
                // Parallel when safe.
                // Sequential for shell / mutating / permission-ask tools so risk
                // gates and the TUI single-slot permission UI stay correct.
                let tool_t0 = Instant::now();
                let mut results = Vec::with_capacity(tool_calls.len());
                let executed = self
                    .run_tool_calls(
                        &tool_calls,
                        session,
                        &tool_ctx,
                        (provider_name, model, &api_key),
                        &events,
                        &cancel,
                        Some(&turn_intent),
                        &mut speculative_reads,
                        &mut results,
                    )
                    .await;
                if let Err(e) = executed {
                    return Err(close_unanswered_calls(session, &tool_calls, results, e));
                }
                crate::speculative_read::abort_all(&mut speculative_reads);
                // Prewalk: the strong model planned and made the first edit;
                // the remaining steps run on the cheap model.
                if fallback.is_none()
                    && let Some((target, next)) = self.prewalk_target(
                        &tool_calls,
                        &tool_ctx.working_dir,
                        strong_provider,
                        strong_model,
                        &api_key,
                    )
                {
                    emit(
                        &events,
                        TurnEvent::Status(format!(
                            "Prewalk: handing off to {}/{} after the plan",
                            target.provider, target.model
                        )),
                    );
                    api_key = target.api_key.clone();
                    fallback = Some((0, target, next));
                }
                let tool_batch_ms = tool_t0.elapsed().as_millis();
                for tc in &tool_calls {
                    let sig = tool_call_signature(tc);
                    let digest = results
                        .iter()
                        .find(|r| r.tool_call_id == tc.id)
                        .map(|r| tool_result_digest(&r.content))
                        .unwrap_or_default();
                    recent_tool_sigs.push_back((sig, digest));
                    while recent_tool_sigs.len() > 16 {
                        recent_tool_sigs.pop_front();
                    }
                }
                whycodes_core::logging::emit_sid(
                    "agent",
                    "info",
                    "turn.step",
                    Some(session.id.as_str()),
                    Some(serde_json::json!({
                        "step": turn_count,
                        "step_ms": step_ms,
                        "ttft_ms": ttft_ms,
                        "tool_batch_ms": tool_batch_ms,
                        "tool_count": tool_calls.len(),
                        "tools_profile": self.tool_profile.as_str(),
                        "input_tokens": turn_usage.input_tokens,
                        "output_tokens": turn_usage.output_tokens,
                        "cache_read_tokens": turn_usage.cache_read_input_tokens,
                        "cache_creation_tokens": turn_usage.cache_creation_input_tokens,
                        "response_cache_hit": cache_hit,
                        "race": race_tag,
                        "done": false,
                    })),
                );
                results
            };

            let mut results = results;
            let nested = nested_instructions_for(session, &tool_calls, &results);
            let (checkpoint_goal, rewind_report) =
                settle_checkpoint_rewind(session, &tool_calls, &mut results);

            // Name the failures; the output itself is already in the tool
            // result. Copying it here put a red test run in context twice,
            // uncapped, in a user message that pruning never shrinks.
            let mut failed_tools = Vec::new();
            for result in results.iter().filter(|_| !doom_loop) {
                if result.is_error {
                    let name = tool_calls
                        .iter()
                        .find(|c| c.id == result.tool_call_id)
                        .map_or("tool", |c| c.name.as_str());
                    failed_tools.push(format!(
                        "`{name}` failed; its output is in the tool result above. Correct your approach."
                    ));
                }
            }

            session.record_edit_results(&tool_calls, &results);
            session.run_stats.record_tools(&tool_calls, &results);
            // A read that repeats an output still in context names it instead.
            crate::reread::collapse_repeated_reads(&session.messages, &tool_calls, &mut results);
            // A result over the cap is cut; its whole body is kept on disk.
            session.add_tool_results_with(
                results,
                &mut super::spill::artifact_store(session.project_path.clone()),
            );
            if !nested.is_empty() {
                session.add_agent_note(nested.trim_start());
            }
            let goal = checkpoint_goal.unwrap_or_default();
            if !goal.is_empty() {
                session.mark_checkpoint(&goal);
            }
            let report = rewind_report.unwrap_or_default();
            if !report.is_empty() {
                // `settle_checkpoint_rewind` only yields a report when a checkpoint
                // is already active, so apply always succeeds.
                let applied = session.apply_rewind(&report);
                tracing::debug!(applied, "collapsed exploratory context after rewind");
            }

            // Fold subagent tokens into this turn + parent session (plan-performance).
            let fold = take_pending_usage(&self.subagent_usage_pending).unwrap_or_default();
            if !fold.is_empty() {
                turn_usage.add(&fold);
                session.add_usage(&fold);
                let fold_cost =
                    std::mem::take(&mut *super::recover_lock(&self.subagent_cost_pending));
                session.cost.merge(&fold_cost);
                tracing::debug!(
                    input = fold.input_tokens,
                    output = fold.output_tokens,
                    "folded subagent usage into parent session"
                );
            }

            if !failed_tools.is_empty() {
                let recovery_msg = failed_tools.join("\n");
                session.add_agent_note(&recovery_msg);
            }
            // Told to stop and still repeating: end the turn instead of
            // paying for more identical requests (no step cap when interactive).
            if doom_refusals >= MAX_DOOM_REFUSALS {
                tracing::warn!(doom_refusals, "doom loop: ending the turn");
                emit(
                    &events,
                    TurnEvent::Status(
                        "Stopped: the model kept repeating the same tool call".into(),
                    ),
                );
                break;
            }
        }

        whycodes_core::logging::emit_sid(
            "agent",
            "info",
            "turn.done",
            Some(session.id.as_str()),
            Some(serde_json::json!({
                "steps": turn_count,
                "ttft_ms": ttft_ms,
                "worked_ms": user_turn_t0.elapsed().as_millis(),
                "tools_profile": self.tool_profile.as_str(),
                "response_cache": self.response_cache,
                "model_race": self.model_race,
            })),
        );

        crate::notify::spawn_turn_done(
            &self.notify,
            "Turn done",
            &format!("Session · {}", session.title),
            Some(session.id.as_str()),
        );

        // Hindsight-style auto-retain (heuristic + optional LLM). Best-effort
        // and **async** — never await here. LLM extract can take 5–12s and used
        // to keep the TUI on `generating` after the answer was already on screen
        // (same pitfall as title refine; see docs/knowhow.md).
        crate::memory_retain::spawn_post_turn_retain(
            session,
            &final_text,
            &self.memory,
            Arc::clone(&self.provider_registry),
            provider_name,
            model,
            &api_key,
            events,
        );

        Ok(final_text)
    }
}

/// Add one step's text to the turn's text, a blank line apart: each step is
/// its own message, and gluing them read "…in parallel.The stubs match…".
fn append_step_text(final_text: &mut String, step: &str) {
    if step.trim().is_empty() {
        return;
    }
    if final_text.trim().is_empty() {
        final_text.clear();
        final_text.push_str(step);
        return;
    }
    let end = final_text.trim_end().len();
    final_text.truncate(end);
    final_text.push_str("\n\n");
    final_text.push_str(step.trim_start());
}

fn take_pending_usage(
    pending: &std::sync::Mutex<whycodes_core::types::Usage>,
) -> Option<whycodes_core::types::Usage> {
    let mut pending = super::recover_lock(pending);
    if pending.is_empty() {
        return None;
    }
    Some(std::mem::take(&mut *pending))
}

fn next_compact_failures(failures: u32, still_over: bool) -> u32 {
    if still_over {
        failures.saturating_add(1)
    } else {
        0
    }
}

fn harmony_leak(
    visible: &str,
    thinking: &crate::thinking_acc::ThinkingAccumulator,
    tool_calls: &[whycodes_core::types::ToolCall],
) -> Option<whycodes_core::harmony::Hit> {
    match whycodes_core::harmony::scan_text(visible) {
        Some(hit) => Some(hit),
        None => harmony_leak_thinking(thinking, tool_calls),
    }
}

fn harmony_leak_thinking(
    thinking: &crate::thinking_acc::ThinkingAccumulator,
    tool_calls: &[whycodes_core::types::ToolCall],
) -> Option<whycodes_core::harmony::Hit> {
    match thinking.harmony_leak() {
        Some(hit) => Some(hit),
        None => harmony_leak_tools(tool_calls),
    }
}

fn harmony_leak_tools(
    tool_calls: &[whycodes_core::types::ToolCall],
) -> Option<whycodes_core::harmony::Hit> {
    for tc in tool_calls {
        match whycodes_core::harmony::scan_json(&tc.arguments) {
            Some(hit) => return Some(hit),
            None => note_clean_tool_args(),
        }
    }
    None
}

fn note_clean_tool_args() {}

fn maybe_start_speculative(
    speculative_reads: &mut Vec<crate::speculative_read::SpeculativeRead>,
    assembler: &crate::tool_stream::ToolCallAssembler,
    tool_ctx: &whycodes_core::tool::ToolContext,
) {
    if let Some((cid, cname, buf)) = assembler.last_updated() {
        crate::speculative_read::maybe_start(speculative_reads, &cid, &cname, &buf, tool_ctx);
    }
}

fn skip_event() {}

/// Backoff before re-sending a step whose stream failed with `err`, or `None`
/// to fail the turn: retry is off (`window` zero), the error is not
/// transient, or `window` has passed since `first_drop`. `drops` is the
/// number of retries already spent in this turn.
fn stream_retry_delay(
    window: std::time::Duration,
    first_drop: Instant,
    drops: usize,
    err: &whycodes_core::Error,
) -> Option<std::time::Duration> {
    let remaining = window.checked_sub(first_drop.elapsed())?;
    if remaining.is_zero() || !whycodes_llm::classify(err).retryable {
        return None;
    }
    let backoff = whycodes_llm::RetryPolicy::default().backoff_for_attempt(drops + 1);
    Some(backoff.min(remaining))
}

/// Wait out a retryable stream failure inside the `stream_retry_secs`
/// window: `drops` is (first drop of this run of failures, retries spent).
/// `Err` when the turn ends instead: not retryable, window spent, or Esc.
async fn wait_stream_retry(
    window: std::time::Duration,
    drops: (&mut Option<Instant>, &mut usize),
    e: whycodes_core::Error,
    events: &Option<crate::events::EventSink>,
    cancel: &Option<crate::events::CancelFlag>,
) -> whycodes_core::Result<()> {
    let (first, count) = drops;
    let first_drop = *first.get_or_insert_with(Instant::now);
    let Some(delay) = stream_retry_delay(window, first_drop, *count, &e) else {
        return Err(e);
    };
    *count += 1;
    let kind = whycodes_llm::classify(&e).kind;
    emit(
        events,
        TurnEvent::Status(format!("Stream dropped ({kind}) — retrying this step…")),
    );
    let (stream_drops, delay_ms) = (*count, delay.as_millis() as u64);
    tracing::warn!(stream_drops, delay_ms, error = %e, "stream drop retry");
    tokio::select! {
        biased;
        _ = wait_until_cancelled(cancel) => {
            emit(events, TurnEvent::Cancelled);
            Err(whycodes_core::Error::Agent("Cancelled".into()))
        }
        _ = tokio::time::sleep(delay) => Ok(()),
    }
}

/// Match `text` on `channel` against the stream rules. On a hit: abort
/// speculative reads, record the hit for `repeat`, and inject the hint. The
/// caller then discards the draft and retries the step.
fn check_stream_rules(
    rules: &[crate::stream_rules::StreamRule],
    channel: StreamChannel<'_>,
    text: &str,
    speculative_reads: &mut Vec<crate::speculative_read::SpeculativeRead>,
    events: &Option<crate::events::EventSink>,
    session: &mut whycodes_session::Session,
) -> bool {
    let Some(rule) = crate::stream_rules::first_hit(rules, channel, text, &session.stream_rules)
    else {
        return false;
    };
    let (name, hint) = (rule.name.as_str(), rule.hint.as_str());
    crate::speculative_read::abort_all(speculative_reads);
    emit(
        events,
        TurnEvent::Status(format!("Stream rule `{name}` interrupted the draft")),
    );
    session.stream_rules.record(name);
    session.add_agent_note(&format!(
        "<whycodes_rule name=\"{name}\">\n{hint}\n\
         The previous draft was discarded. Continue without violating this rule.\n\
         </whycodes_rule>"
    ));
    true
}

/// [`check_stream_rules`] on the arguments of the tool call that just streamed.
fn check_tool_args_rules(
    rules: &[crate::stream_rules::StreamRule],
    assembler: &ToolCallAssembler,
    speculative_reads: &mut Vec<crate::speculative_read::SpeculativeRead>,
    events: &Option<crate::events::EventSink>,
    session: &mut whycodes_session::Session,
) -> bool {
    let Some((_, tool, args)) = assembler.last_updated() else {
        return false;
    };
    check_stream_rules(
        rules,
        StreamChannel::ToolArgs(&tool),
        &args,
        speculative_reads,
        events,
        session,
    )
}

fn transcript_has_tool_work(messages: &[whycodes_core::types::Message]) -> bool {
    messages.iter().any(|message| {
        if matches!(message.role, whycodes_core::types::Role::Tool) {
            return true;
        }
        let whycodes_core::types::MessageContent::Blocks(blocks) = &message.content else {
            return false;
        };
        blocks
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolUse { .. }))
    })
}

fn defs_include_swarm(defs: &[whycodes_core::types::ToolDefinition]) -> bool {
    defs.iter().any(|def| def.name == "swarm")
}

fn defs_without_swarm(
    defs: &[whycodes_core::types::ToolDefinition],
) -> Vec<whycodes_core::types::ToolDefinition> {
    defs.iter()
        .filter(|def| def.name != "swarm")
        .cloned()
        .collect()
}

/// The instruction files of nested directories (their `AGENTS.md`, …) that
/// this step's successful `read`s reached for the first time this session.
///
/// They go into an agent note after the step's results, not into a result
/// and not into the system prompt: the cached prefix stays byte-stable, and
/// unlike a tool result the note is never spilled or pruned, so a
/// directory's rules stay in context after later steps shrink the read (it
/// is attached once per directory). See [`crate::context_files::nested_for`].
fn nested_instructions_for(
    session: &mut Session,
    calls: &[whycodes_core::types::ToolCall],
    results: &[whycodes_core::types::ToolResult],
) -> String {
    let mut out = String::new();
    for result in results {
        let path = read_path_for(calls, result);
        if path.is_empty() {
            continue;
        }
        let file = session.project_path.join(path);
        let found = crate::context_files::nested_for(
            &session.project_path,
            &file,
            &mut session.instruction_dirs,
        );
        if !found.is_empty() {
            out.push_str(&crate::context_files::render_nested(&found));
        }
    }
    out
}

/// The `path` of the successful `read` call that produced `result`, or "".
fn read_path_for<'a>(
    calls: &'a [whycodes_core::types::ToolCall],
    result: &whycodes_core::types::ToolResult,
) -> &'a str {
    let mut path = "";
    for call in calls {
        if call.id == result.tool_call_id && call.name == "read" && !result.is_error {
            path = call.arguments["path"].as_str().unwrap_or("");
        }
    }
    path
}

/// Result body for a call the turn stopped before it could answer.
const NOT_RUN: &str = "Tool not run: the turn was stopped before this call finished.";

/// Doom-loop refusals in one turn before it ends.
const MAX_DOOM_REFUSALS: u32 = 3;

/// Continue after this many cut-off steps in a row, then accept the reply.
const MAX_CUT_OFFS: u32 = 3;

const CUT_OFF_NOTE: &str = "Your last response was cut off at the output token limit, so none of \
     its tool calls ran. Continue from where you stopped. Keep each response shorter: split a \
     large file write into several smaller edits.";

/// The reminder for a model that stopped with open todo items, or `None`
/// when every item is done or cancelled.
fn open_todos_note(todos: &[whycodes_core::todo::TodoItem]) -> Option<String> {
    let open: Vec<String> = todos
        .iter()
        .filter(|t| !t.status.is_terminal())
        .map(|t| format!("- {}", t.line()))
        .collect();
    if open.is_empty() {
        return None;
    }
    Some(format!(
        "You stopped while your todo list still has open items:\n{}\n\
         Continue with the next one. If an item is already done, no longer needed, or \
         needs the user, update it with todowrite (completed or cancelled) and say why.",
        open.join("\n")
    ))
}

impl Agent {
    /// [`open_todos_note`] for this session's list. The `plan` agent leaves
    /// implementation steps pending on purpose, so it is never reminded.
    fn open_todos_note(&self, session: &whycodes_session::Session) -> Option<String> {
        if self.info.name == "plan" {
            return None;
        }
        let sid = Some(session.id.trim()).filter(|s| !s.is_empty());
        open_todos_note(&whycodes_core::todo::load_todos(&session.project_path, sid))
    }
}

/// Whether a stream's stop reason says the output token limit cut it off:
/// `length` (OpenAI-compatible), `max_tokens` (Anthropic), `MAX_TOKENS` (Google).
fn is_output_limit_stop(delta: &serde_json::Value) -> bool {
    ["stop_reason", "finishReason"].iter().any(|key| {
        delta[key].as_str().is_some_and(|r| {
            r.eq_ignore_ascii_case("length") || r.eq_ignore_ascii_case("max_tokens")
        })
    })
}

/// Answer every call of an interrupted batch, then hand back `err`: the
/// calls that finished keep their results (`done`), the rest read as not run.
///
/// The assistant turn holding these calls is already in the transcript.
/// Strict APIs reject the next request if any call lacks a result (OpenAI:
/// tool_calls must be followed by tool messages; Anthropic: tool_use needs a
/// tool_result), so a cancel mid-tool used to break the following message.
fn close_unanswered_calls(
    session: &mut Session,
    calls: &[whycodes_core::types::ToolCall],
    mut done: Vec<whycodes_core::types::ToolResult>,
    err: whycodes_core::Error,
) -> whycodes_core::Error {
    for call in calls.iter().skip(done.len()) {
        done.push(whycodes_core::types::ToolResult {
            tool_call_id: call.id.clone(),
            content: NOT_RUN.to_string(),
            is_error: true,
        });
    }
    session.add_tool_results(done);
    err
}

#[cfg(test)]
#[path = "turn_tests.rs"]
mod tests;
