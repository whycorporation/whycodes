//! Auto session titles via a small/fast model (industry standard + refine).
//!
//! Flow elsewhere:
//! 1. Placeholder `{project}-{ab}` at create
//! 2. Offline heuristic on first user message
//! 3. This module upgrades the title after the first successful turn using the
//!    user prompt + a short assistant excerpt (better than first-message-only).

use whycodes_core::types::{LlmRequest, Message, MessageContent, Role};
use whycodes_llm::provider::LlmProvider;
use whycodes_session::Session;
use whycodes_session::title::sanitize_title;

const TITLE_SYSTEM: &str = "\
You name coding-agent chat sessions.
Reply with ONLY a short title (3–8 words). No quotes, no trailing punctuation, \
no markdown, no emoji unless essential to meaning. Prefer concrete nouns \
(files, features, bugs, APIs) over vague words like \"help\" or \"question\". \
Match the user's language.";

/// Resolve which model id to use for title generation.
///
/// Prefer `override_model` (`provider/model` or bare model id). Otherwise pick
/// a known small/fast sibling for the active provider; fall back to `model`.
pub fn resolve_title_model(
    provider: &str,
    model: &str,
    override_model: Option<&str>,
) -> (String, String) {
    let raw = match override_model {
        Some(raw) => raw.trim(),
        None => "",
    };
    if !raw.is_empty() {
        match raw.split_once('/') {
            Some((p, m)) => return (p.to_string(), m.to_string()),
            None => return (provider.to_string(), raw.to_string()),
        }
    }
    let p = provider.to_ascii_lowercase();
    let m = model.to_ascii_lowercase();
    let small = small_model_for(&p, &m).unwrap_or(model);
    (provider.to_string(), small.to_string())
}

fn small_model_for(provider: &str, model: &str) -> Option<&'static str> {
    // Already a cheap model — keep it.
    if is_already_small(model) {
        return None;
    }
    match provider {
        "anthropic" => Some("claude-haiku-4-5-20251001"),
        "openai" => Some("gpt-4o-mini"),
        "google" => Some("gemini-2.0-flash"),
        "google-antigravity" => Some("gemini-3.5-flash-low"),
        "xai" => Some("grok-3-mini"),
        "groq" => Some("llama-3.1-8b-instant"),
        "mistral" => Some("mistral-small-latest"),
        "deepseek" => Some("deepseek-chat"),
        "together" => Some("meta-llama/Meta-Llama-3.1-8B-Instruct-Turbo"),
        "openrouter" => {
            // Prefer same family cheap routes when possible.
            if model.contains("claude") {
                Some("anthropic/claude-haiku-4.5")
            } else if model.contains("gpt") || model.contains("o1") || model.contains("o3") {
                Some("openai/gpt-4o-mini")
            } else {
                // `gemini` is already-small (`mini` substring / flash), so that
                // family never reaches this arm; keep the cheap default.
                Some("openai/gpt-4o-mini")
            }
        }
        "ollama" => None, // keep local model
        _ => None,
    }
}

fn is_already_small(model: &str) -> bool {
    const MARKERS: &[&str] = &[
        "haiku", "mini", "nano", "flash", "small", "lite", "8b", "7b", "3b", "instant",
    ];
    for marker in MARKERS {
        if model.contains(marker) {
            return true;
        }
    }
    false
}

/// Generate a refined title; empty string on blank/useless output.
pub async fn generate_title(
    provider: &dyn LlmProvider,
    api_key: &str,
    model: &str,
    user_text: &str,
    assistant_snippet: Option<&str>,
) -> whycodes_core::Result<String> {
    let user_text = truncate(user_text, 800);
    let mut body = String::from("User request:\n");
    body.push_str(&user_text);
    let snippet = match assistant_snippet {
        Some(snippet) => snippet.trim(),
        None => "",
    };
    if !snippet.is_empty() {
        body.push_str("\n\nAssistant excerpt:\n");
        body.push_str(&truncate(snippet, 400));
    }
    body.push_str("\n\nSession title:");

    let request = LlmRequest {
        system: TITLE_SYSTEM.to_string(),
        messages: std::sync::Arc::from(vec![Message {
            role: Role::User,
            content: MessageContent::Text(body),
            tool_call_id: None,
            name: None,
            created_at: None,
        }]),
        tools: std::sync::Arc::from([]),
        max_tokens: Some(48),
        temperature: Some(0.2),
        top_p: None,
        top_k: None,
        stop_sequences: None,
        thinking: None,
        use_prompt_cache: false,
        session_key: None,
    };

    // Title is a fire-and-forget nicety — short timeout + light retry.
    let transport = whycodes_llm::LlmTransport {
        redactor: None,
        complete_timeout: Some(std::time::Duration::from_secs(8)),
        retry: whycodes_llm::RetryPolicy {
            max_retries: 1,
            initial_backoff: std::time::Duration::from_millis(200),
            max_backoff: std::time::Duration::from_secs(2),
            max_elapsed: std::time::Duration::from_secs(8),
            full_jitter: true,
            rate_limit_wait: std::time::Duration::ZERO,
        },
    };
    let completed = transport.complete(provider, &request, api_key, model).await;
    let response = match completed {
        Ok(response) => response,
        Err(err) => return Err(err),
    };
    let mut raw = String::new();
    for b in &response.content {
        match text_block(b) {
            Some(text) => {
                if !raw.is_empty() {
                    raw.push(' ');
                }
                raw.push_str(text);
            }
            None => note_non_text_title_block(),
        }
    }
    let mut line = String::new();
    for candidate in raw.lines() {
        let candidate = candidate.trim();
        if !candidate.is_empty() {
            line = candidate.to_string();
            break;
        }
    }
    let line = line.trim_start_matches("Title:");
    let line = line.trim_start_matches("title:").trim();
    Ok(sanitize_title(line))
}

fn note_non_text_title_block() {}

fn text_block(block: &whycodes_core::types::ContentBlock) -> Option<&str> {
    match block {
        whycodes_core::types::ContentBlock::Text { text } => Some(text.as_str()),
        whycodes_core::types::ContentBlock::Image { .. } => None,
        whycodes_core::types::ContentBlock::ToolUse { .. } => None,
        whycodes_core::types::ContentBlock::ToolResult { .. } => None,
        whycodes_core::types::ContentBlock::Thinking { .. } => None,
        whycodes_core::types::ContentBlock::RedactedThinking { .. }
        | whycodes_core::types::ContentBlock::Compaction { .. } => None,
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let n = s.chars().count();
    if n <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

/// Whether this session is eligible for an LLM title pass right now.
///
/// - First user turn (`user_message_count == 1`): normal path after heuristic.
/// - Still on [`TitleSource::Default`] with a longer transcript: one chance to
///   replace legacy `New session - …` / `project-ab` placeholders on resume.
/// - Skips trivial greetings / pings — offline heuristic is enough and an extra
///   LLM round-trip would only add latency (e.g. "selam" → Worked for 30s+).
pub fn should_refine_title(session: &Session) -> bool {
    if !session.title_source.allows_llm() {
        return false;
    }
    let user = match session.first_user_text() {
        Some(text) => text,
        None => return false,
    };
    if is_trivial_title_seed(&user) {
        return false;
    }
    session.user_message_count() == 1
        || session.title_source == whycodes_session::TitleSource::Default
}

/// Short chit-chat where full context / a flagship model adds little value.
///
/// Judged by the *shape* of the text, not a greeting whitelist: short (few
/// words, few characters), no code or project cues, and no work-shaped words.
/// That covers greetings and simple small-talk in any language ("selam",
/// "naber kanka", "how are you", "bu ne demek") while directives and
/// confirmations stay non-trivial however short ("commit", "devam", "evet",
/// "fix it") — those steer real work and keep the full model + context.
pub fn is_trivial_title_seed(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    // Short by shape: few characters, few words, single line. Real questions
    // about the project run longer even in Turkish ("Compaction nasıl
    // çalışıyor?" is 27 chars) while chit-chat stays under both limits.
    let too_long = t.chars().count() > 20;
    let multi_line = t.lines().count() > 1;
    let too_many_words = t.split_whitespace().count() > 3;
    if too_long {
        return false;
    }
    if multi_line {
        return false;
    }
    if too_many_words {
        return false;
    }
    // Code / project cues: paths, code spans, flags, identifiers, numbers.
    if t.contains('/')
        || t.contains('\\')
        || t.contains('`')
        || t.contains('=')
        || t.contains('_')
        || t.contains('(')
        || t.contains(')')
        || t.contains('{')
        || t.contains('}')
        || t.contains('<')
        || t.contains('>')
        || t.contains('@')
        || t.contains('#')
        || t.contains('$')
    {
        return false;
    }
    for c in t.chars() {
        if c.is_ascii_digit() {
            return false;
        }
    }
    // Dotted names ("main.rs") — but allow sentence-final punctuation.
    if t.trim_end_matches(['.', '!', '?']).contains('.') {
        return false;
    }
    // Work-shaped words anywhere in a short message → keep full context.
    !crate::intent::looks_actionish(&t.to_ascii_lowercase())
}

/// Apply a generated title string, logging success/empty results.
pub fn apply_refine_result(session: &mut Session, title: &str, model: &str) {
    match title.is_empty() {
        true => tracing::debug!("title model returned empty; keeping heuristic/default"),
        false => apply_nonempty_title(session, title, model),
    }
}

fn apply_nonempty_title(session: &mut Session, title: &str, model: &str) {
    match session.apply_generated_title(title) {
        true => tracing::debug!(%title, %model, "session title refined"),
        false => tracing::debug!(%title, "session title left unchanged"),
    }
}

#[cfg(test)]
#[path = "title_tests.rs"]
mod tests;
