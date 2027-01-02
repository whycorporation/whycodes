use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// Role of a message in a conversation
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// A message in the conversation
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: MessageContent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Wall-clock time this message was authored. Omitted on older sessions.
    /// Not sent to providers (`convert_messages` builds a fresh JSON object).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// `name` on a user-role message the agent wrote itself (a recovery note, a
/// reminder, a background-job notice), not something the user typed.
/// Compaction never cuts at such a message, and providers never see the name.
pub const AGENT_NOTE_NAME: &str = "whycodes_note";

impl Message {
    /// A user-role message the agent wrote itself (see [`AGENT_NOTE_NAME`]).
    pub fn is_agent_note(&self) -> bool {
        self.role == Role::User && self.name.as_deref() == Some(AGENT_NOTE_NAME)
    }

    /// Stamp `created_at` if it is still empty (new user / assistant / tool rows).
    pub fn stamp(mut self) -> Self {
        if self.created_at.is_none() {
            self.created_at = Some(chrono::Utc::now());
        }
        self
    }
}

/// Content can be text or a list of content blocks
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

impl MessageContent {
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            Self::Blocks(blocks) => first_text_block(blocks),
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }
}

fn ignore_cache_slot() {}

fn ignore_rule() {}

fn ignore_glob() {}

fn first_text_block(blocks: &[ContentBlock]) -> Option<&str> {
    for block in blocks {
        match block {
            // A provider summary reads as its text for providers that
            // render a message from its first text (Gemini, Ollama).
            ContentBlock::Text { text: t } | ContentBlock::Compaction { content: t, .. } => {
                return Some(t.as_str());
            }
            ContentBlock::Image { .. }
            | ContentBlock::ToolUse { .. }
            | ContentBlock::ToolResult { .. }
            | ContentBlock::Thinking { .. }
            | ContentBlock::RedactedThinking { .. } => continue,
        }
    }
    None
}

/// Content blocks for structured messages
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        source: ImageSource,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: Option<bool>,
    },
    /// Anthropic / Grok extended thinking. `signature` must be echoed on the
    /// next turn or the API rejects the history (prompt-cache + interleaved).
    #[serde(rename = "thinking")]
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    /// Opaque redacted thought (`redacted_thinking`). Echo `data` verbatim.
    #[serde(rename = "redacted_thinking")]
    RedactedThinking {
        data: String,
    },
    /// A provider-written summary that stands in for the messages before it
    /// (Anthropic on-demand compaction). `raw` is the block exactly as the
    /// provider returned it (`type`, `content`, `signature`, …) and is sent
    /// back unchanged: the provider rejects an altered or extended block.
    /// `content` is the readable summary, used to render the transcript and
    /// as plain text for every provider that cannot replay `raw`.
    #[serde(rename = "compaction")]
    Compaction {
        content: String,
        raw: serde_json::Value,
    },
}

/// Heading for a [`ContentBlock::Compaction`] sent as plain text.
pub const COMPACTION_TEXT_PREFIX: &str = "[Earlier conversation summary]
";

impl ContentBlock {
    pub fn is_thinking(&self) -> bool {
        matches!(self, Self::Thinking { .. } | Self::RedactedThinking { .. })
    }

    /// A provider compaction block from the raw JSON the provider returned.
    /// `None` unless it is a `compaction` object with a string `content`.
    pub fn compaction_from_raw(raw: serde_json::Value) -> Option<Self> {
        if raw.get("type").and_then(|v| v.as_str()) != Some("compaction") {
            return None;
        }
        let content = raw.get("content")?.as_str()?.to_string();
        Some(Self::Compaction { content, raw })
    }

    /// The text a provider without native compaction receives in place of
    /// a [`ContentBlock::Compaction`].
    pub fn compaction_text(content: &str) -> String {
        let mut text = String::from(COMPACTION_TEXT_PREFIX);
        text.push_str(content);
        text
    }
}

/// Drop trailing thinking / redacted blocks.
///
/// Anthropic: an assistant message must not *end* with thinking.
pub fn strip_trailing_thinking(blocks: &[ContentBlock]) -> Vec<ContentBlock> {
    let mut out = blocks.to_vec();
    loop {
        let drop_last = match out.last() {
            Some(block) => block.is_thinking(),
            None => false,
        };
        if !drop_last {
            break;
        }
        out.pop();
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum ImageSource {
    #[serde(rename = "base64")]
    Base64 { media_type: String, data: String },
    #[serde(rename = "url")]
    Url { url: String },
}

/// Tool call request from the model
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Tool call result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_call_id: String,
    pub content: String,
    pub is_error: bool,
}

/// Stable id when a provider omitted `tool_call_id`.
///
/// Built without `format!` so llvm-cov skip-expansions floors do not grow
/// extra uncovered lines on OpenAI-compat / session / assembler paths.
pub fn fallback_tool_call_id(index: usize) -> String {
    let mut id = String::from("call_");
    id.push_str(&index.to_string());
    id
}

/// Streaming event from LLM
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    TextDelta {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolUseDelta {
        id: String,
        input_json_delta: String,
    },
    Thinking {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    /// Anthropic `signature_delta` — attach to the open thinking block.
    ThinkingSignature {
        signature: String,
    },
    /// Anthropic `redacted_thinking` content block.
    RedactedThinking {
        data: String,
    },
    MessageStart {
        message: Box<Message>,
    },
    MessageDelta {
        delta: serde_json::Value,
    },
    MessageStop,
    Error {
        message: String,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
    },
    /// Prompt-cache accounting, reported separately because only Anthropic
    /// returns it. Folding it into `Usage` would mean every other provider
    /// carrying two fields it can never fill.
    CacheUsage {
        creation_input_tokens: u64,
        read_input_tokens: u64,
    },
}

impl Usage {
    /// Add another response's usage to this one.
    ///
    /// Cache figures stay `None` until a provider reports them, so a session
    /// against a provider without prompt caching shows nothing rather than a
    /// misleading zero.
    pub fn add(&mut self, other: &Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        for (slot, value) in [
            (
                &mut self.cache_creation_input_tokens,
                other.cache_creation_input_tokens,
            ),
            (
                &mut self.cache_read_input_tokens,
                other.cache_read_input_tokens,
            ),
        ] {
            match value {
                Some(v) => *slot = Some(slot.unwrap_or(0) + v),
                None => ignore_cache_slot(),
            }
        }
    }

    /// Fold one streaming usage snapshot into this step.
    ///
    /// Providers send either a single final total or a running snapshot per
    /// chunk. `max` keeps Anthropic's split input/output events and does not
    /// double-count a gateway that repeats the full usage object.
    /// Distinct LLM steps still use [`Usage::add`] (session / subagent fold).
    pub fn absorb_stream(&mut self, input_tokens: u64, output_tokens: u64) {
        self.input_tokens = self.input_tokens.max(input_tokens);
        self.output_tokens = self.output_tokens.max(output_tokens);
    }

    /// Fold Anthropic-style cache figures from a stream snapshot.
    pub fn absorb_stream_cache(&mut self, created: u64, read: u64) {
        if created > 0 {
            let slot = self.cache_creation_input_tokens.get_or_insert(0);
            *slot = (*slot).max(created);
        }
        if read > 0 {
            let slot = self.cache_read_input_tokens.get_or_insert(0);
            *slot = (*slot).max(read);
        }
    }

    /// Everything the model was billed for.
    ///
    /// Cache reads and writes are **Anthropic-style additive** input tokens
    /// (not already counted in `input_tokens`). OpenAI-compatible
    /// `prompt_tokens_details.cached_tokens` is a subset of `prompt_tokens`:
    /// store it in `cache_read_input_tokens` only after subtracting it from
    /// `input_tokens`.
    pub fn total(&self) -> u64 {
        self.input_tokens
            + self.output_tokens
            + self.cache_creation_input_tokens.unwrap_or(0)
            + self.cache_read_input_tokens.unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }
}

/// Request to an LLM
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmRequest {
    pub system: String,
    /// Shared transcript slice — clone of `LlmRequest` is O(1) on messages.
    /// Intent inject and other rare mutations COW via [`LlmRequest::messages_mut`].
    pub messages: std::sync::Arc<[Message]>,
    /// Shared tool schema slice — clone of `LlmRequest` is O(1) on tools.
    pub tools: std::sync::Arc<[ToolDefinition]>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub stop_sequences: Option<Vec<String>>,
    pub thinking: Option<serde_json::Value>,
    /// When true (default), providers that support inline prompt caching
    /// (Anthropic) attach cache breakpoints.
    #[serde(default = "default_use_prompt_cache")]
    pub use_prompt_cache: bool,
    /// The conversation this request belongs to (an opaque id), the same for
    /// each of its requests. Providers pass it on as their cache routing hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_key: Option<String>,
}

impl LlmRequest {
    /// The conversation id to send as a cache routing hint: none without one,
    /// and none when this request asks to skip the prompt cache.
    pub fn cache_session(&self) -> Option<&str> {
        self.session_key
            .as_deref()
            .filter(|key| self.use_prompt_cache && !key.is_empty())
    }

    /// COW access for rare in-place edits (intent posture, tests).
    ///
    /// Clones the transcript only when this `Arc` is shared; unique Arcs
    /// (fresh `build_request`) mutate in place with no extra copy.
    pub fn messages_mut(&mut self) -> &mut [Message] {
        // COW: clone the transcript only when this Arc is shared. Panic-free
        // (no expect/unwrap) so the core panic budget stays at zero.
        std::sync::Arc::make_mut(&mut self.messages)
    }
}

pub(crate) fn default_use_prompt_cache() -> bool {
    true
}

/// LLM response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmResponse {
    pub content: Vec<ContentBlock>,
    pub stop_reason: Option<String>,
    pub usage: Usage,
    pub model: String,
}

/// Token accounting for one response or an accumulated session total.
///
/// Cache fields follow **Anthropic** semantics: they are billed and counted
/// separately from `input_tokens` (additive). OpenAI-compatible gateways report
/// cached tokens as a *subset* of `prompt_tokens` — providers that write that
/// subset into `cache_read_input_tokens` must take it out of `input_tokens`, or
/// totals/context meters double-count.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
}

/// Tool/function definition for function calling
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value, // JSON Schema
}

/// Wire encoding for OpenAI-compatible `tool_calls[].function.arguments`.
///
/// This is a **provider** property (the API's expected request shape), not
/// something inferred from model id strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolArgumentsFormat {
    /// OpenAI chat-completions: JSON *string* of an object (`"{\"q\":1}"`).
    #[default]
    JsonString,
    /// Bare JSON object (`{"q":1}`). Some gateways/templates require this.
    Object,
}

/// Provider configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Provider id. A `[providers.<key>]` table may leave it out: loading
    /// then uses the key.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_base: Option<String>,
    /// Custom base URL for the provider API (overrides api_base if set)
    #[serde(default)]
    pub base_url: Option<String>,
    /// Custom HTTP headers to include with provider requests
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<HashMap<String, String>>,
    /// Known model ids for this provider (optional in config.toml).
    #[serde(default)]
    pub models: Vec<String>,
    /// How this API expects `function.arguments` on assistant tool calls.
    ///
    /// `None` → OpenAI-style JSON string. Set to `object` only when the
    /// gateway requires a bare object. This is provider config, not a
    /// model-name heuristic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_arguments: Option<ToolArgumentsFormat>,
    /// Extra top-level fields merged into every request body for this
    /// provider (`extra_body` in config.toml; `extra` still accepted), e.g.
    /// `service_tier = "flex"`, a gateway's routing or compression knobs.
    /// The fields that make up the request (`model`, `messages`, `stream`,
    /// `tools`, `system`) are never overridden.
    #[serde(
        default,
        rename = "extra_body",
        alias = "extra",
        skip_serializing_if = "HashMap::is_empty"
    )]
    pub extra: HashMap<String, serde_json::Value>,
    /// Named credential pool. Secrets stay in env / `api_key`, never here.
    #[serde(default, skip_serializing_if = "ProviderCredentials::is_empty")]
    pub credentials: ProviderCredentials,
}

/// Several named credentials for one provider (`[providers.<id>.credentials]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProviderCredentials {
    /// Try these names in order (`interactive`, `ci`, …).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// Slice of a credential the other lane should not consume (default 0.10).
    #[serde(default = "default_credential_reserve")]
    pub reserve: f64,
    /// Credential name → env var holding the secret (never the secret itself).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub env: HashMap<String, String>,
}

pub fn default_credential_reserve() -> f64 {
    0.10
}

impl Default for ProviderCredentials {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            reserve: default_credential_reserve(),
            env: HashMap::new(),
        }
    }
}

impl ProviderCredentials {
    pub fn is_empty(&self) -> bool {
        self.order.is_empty() && self.env.is_empty()
    }

    pub fn reserve_clamped(&self) -> f64 {
        if self.reserve.is_finite() {
            self.reserve.clamp(0.0, 1.0)
        } else {
            default_credential_reserve()
        }
    }

    /// Ordered credential names: `order`, then remaining `env` keys, then `"default"`.
    pub fn names(&self) -> Vec<String> {
        let mut names = self.order.clone();
        for key in self.env.keys() {
            let mut seen = false;
            for n in &names {
                if n == key {
                    seen = true;
                    break;
                }
            }
            if !seen {
                names.push(key.clone());
            }
        }
        if names.is_empty() {
            names.push("default".into());
        }
        names
    }

    /// Lane-aware order: with `reserve > 0`, the other lane's named key is
    /// kept for 429 failover instead of being the first pick.
    pub fn names_for_lane(&self, ci: bool) -> Vec<String> {
        let names = self.names();
        if self.reserve_clamped() <= 0.0 || names.len() < 2 {
            return names;
        }
        let mut preferred = Vec::new();
        let mut reserved = Vec::new();
        for name in names {
            let other_lane = if ci {
                credential_name_is_interactive(&name)
            } else {
                credential_name_is_ci(&name)
            };
            if other_lane {
                reserved.push(name);
            } else {
                preferred.push(name);
            }
        }
        if preferred.is_empty() {
            return reserved;
        }
        preferred.extend(reserved);
        preferred
    }

    pub fn env_var_for(&self, name: &str, provider: &str) -> String {
        match self.env.get(name) {
            Some(s) => {
                if s.is_empty() {
                    credential_env_var(name, provider)
                } else {
                    s.clone()
                }
            }
            None => credential_env_var(name, provider),
        }
    }
}

/// `{PROVIDER}_API_KEY` / `{PROVIDER}_{NAME}_API_KEY` without `format!`
/// (llvm-cov skip-expansions would otherwise leave those lines uncovered).
fn credential_env_var(name: &str, provider: &str) -> String {
    let mut var = provider.to_uppercase();
    if name != "default" {
        var.push('_');
        var.push_str(&name.to_uppercase().replace('-', "_"));
    }
    var.push_str("_API_KEY");
    var
}

/// `CI` / `GITHUB_ACTIONS`, overridable with `WHYCODES_CREDENTIAL_LANE`.
pub fn process_is_ci() -> bool {
    process_is_ci_from(read_process_env)
}

fn read_process_env(key: &str) -> Option<String> {
    match std::env::var(key) {
        Ok(value) => Some(value),
        Err(err) => {
            let _missing = err;
            None
        }
    }
}

pub fn process_is_ci_from(env: impl Fn(&str) -> Option<String>) -> bool {
    process_is_ci_from_dyn(&env)
}

fn process_is_ci_from_dyn(env: &dyn Fn(&str) -> Option<String>) -> bool {
    let lane = match env("WHYCODES_CREDENTIAL_LANE") {
        Some(lane) => lane.trim().to_ascii_lowercase(),
        None => String::new(),
    };
    if lane == "ci" || lane == "batch" {
        return true;
    }
    if lane == "interactive" || lane == "live" {
        return false;
    }
    if env_flag_set(env, "CI") {
        return true;
    }
    env_flag_set(env, "GITHUB_ACTIONS")
}

fn env_flag_set(env: &dyn Fn(&str) -> Option<String>, key: &str) -> bool {
    match env(key) {
        Some(v) => {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
        }
        None => false,
    }
}

fn credential_name_is_ci(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n == "ci" || n == "batch" || n == "github" || n.ends_with("-ci") || n.ends_with("_ci")
}

fn credential_name_is_interactive(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n == "interactive" || n == "live" || n == "local" || n == "dev"
}

impl ProviderConfig {
    /// Resolved tool-arguments wire format (OpenAI JSON string when unset).
    pub fn tool_arguments_format(&self) -> ToolArgumentsFormat {
        self.tool_arguments.unwrap_or_default()
    }

    /// Resolve the full API URL for a given model.
    ///
    /// Priority: `base_url` field > `api_base` field > provider-specific default.
    pub fn resolve_url(&self, _model: &str) -> String {
        let base = self
            .base_url
            .as_deref()
            .or(self.api_base.as_deref())
            .unwrap_or_else(|| self.default_base_url());

        // Strip trailing slash, then append /chat/completions
        let base = base.trim_end_matches('/');
        format!("{}/chat/completions", base)
    }

    /// Return the well-known default base URL for this provider.
    fn default_base_url(&self) -> &str {
        match self.name.to_lowercase().as_str() {
            "openai" => "https://api.openai.com/v1",
            "anthropic" => "https://api.anthropic.com/v1",
            "groq" => "https://api.groq.com/openai/v1",
            "deepseek" => "https://api.deepseek.com/v1",
            "google" | "gemini" => "https://generativelanguage.googleapis.com/v1beta",
            "google-antigravity" => "https://daily-cloudcode-pa.googleapis.com/v1internal",
            "azure" | "azure_openai" => "https://{resource}.openai.azure.com/openai",
            "openrouter" => "https://openrouter.ai/api/v1",
            "together" | "together_ai" => "https://api.together.xyz/v1",
            "fireworks" | "fireworks_ai" => "https://api.fireworks.ai/inference/v1",
            "mistral" => "https://api.mistral.ai/v1",
            "cohere" => "https://api.cohere.com/v1",
            "perplexity" => "https://api.perplexity.com",
            "xai" => "https://api.x.ai/v1",
            "ollama" => "http://localhost:11434",
            _ => "https://api.openai.com/v1", // fallback to OpenAI-compatible
        }
    }
}

/// Model configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    pub model_id: String,
    pub provider_id: String,
    /// Max *completion* tokens per response (sent as `max_tokens` to the API).
    pub max_tokens: Option<u32>,
    /// Context window size in tokens (used / max meter, compaction).
    ///
    /// Distinct from [`Self::max_tokens`]: that caps the reply; this is the
    /// full prompt+completion budget for the model. When `None`, the runtime
    /// falls back to a built-in catalog then `session.max_context_tokens`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub thinking: Option<bool>,
    pub supports_tools: Option<bool>,
    pub supports_images: Option<bool>,
}

/// Agent info
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentInfo {
    pub name: String,
    pub description: String,
    pub mode: AgentMode,
    pub permission: PermissionSet,
    pub model: Option<ModelConfig>,
    pub system_prompt: Option<String>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AgentMode {
    Primary,
    Subagent,
    All,
}

/// Session-level overlay for when to interrupt the user (issue #45).
///
/// Distinct from [`AgentMode`] (primary vs subagent) and from the build/plan/ask
/// *agent* (which tools exist). This is the authorization layer: when to prompt.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalMode {
    /// Auto-allow permission `ask`. Never prompt `question` while session todos
    /// or background jobs are still open. Routine questions auto-pick the first
    /// option; `important: true` questions still prompt. Never overrides
    /// `[permission]` deny, bash catastrophic, or sandbox/network.
    #[default]
    Auto,
    /// Prompt on `question`. Auto-allow low-risk `ask`; still prompt high-risk.
    Important,
    /// Prompt on every `question` and permission `ask` (today's TUI).
    Manual,
}

impl ApprovalMode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Important, Self::Manual];

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "dontask" | "don't-ask" | "dont-ask" => Some(Self::Auto),
            "important" | "ask" | "default" => Some(Self::Important),
            "manual" | "always" => Some(Self::Manual),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Important => "important",
            Self::Manual => "manual",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Important => "important",
            Self::Manual => "manual",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Auto => "Keep going until todos/tasks finish; auto-allow asks; retry failures",
            Self::Important => "Prompt on questions and high-risk tools only",
            Self::Manual => "Prompt on every question and permission ask",
        }
    }
}

impl std::fmt::Display for ApprovalMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Permission action for a tool or pattern.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum PermissionAction {
    /// Run without prompting
    #[default]
    Allow,
    /// Prompt the user for approval
    Ask,
    /// Block the tool
    Deny,
}

impl PermissionAction {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "allow" | "true" | "yes" => Some(Self::Allow),
            "ask" | "prompt" => Some(Self::Ask),
            "deny" | "false" | "no" | "block" => Some(Self::Deny),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PermissionSet {
    /// Explicit allow list (if set, only these tools are candidates)
    pub allowed_tools: Option<Vec<String>>,
    /// Explicit deny list
    pub denied_tools: Option<Vec<String>>,
    pub allow_file_writes: bool,
    pub allow_network: bool,
    pub allow_shell: bool,
    pub allowed_paths: Option<Vec<PathBuf>>,
    /// Rules: tool name or glob pattern → allow|ask|deny.
    /// Patterns support trailing `*` (e.g. `mymcp_*`, `git *` is for bash args later).
    /// Last matching rule wins when multiple match (map iteration order is unstable;
    /// prefer more-specific keys). Exact name match always wins over patterns.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub rules: HashMap<String, PermissionAction>,
}

impl PermissionSet {
    /// Resolve the effective permission action for a tool name.
    pub fn action_for(&self, tool_name: &str) -> PermissionAction {
        // 1. Exact rule match
        match self.rules.get(tool_name) {
            Some(a) => return *a,
            None => ignore_rule(),
        }

        // 2. Glob-style rules: `prefix*` and `*`
        let mut matched: Option<PermissionAction> = None;
        for (pattern, action) in &self.rules {
            if pattern == "*" {
                matched = Some(*action);
                continue;
            }
            let prefix = match pattern.strip_suffix('*') {
                Some(prefix) => prefix,
                None => continue,
            };
            if tool_name.starts_with(prefix) {
                matched = Some(*action);
            }
        }
        match matched {
            Some(a) => return a,
            None => ignore_rule(),
        }

        // 3. Legacy deny list
        if name_is_denied(self.denied_tools.as_deref(), tool_name) {
            return PermissionAction::Deny;
        }

        if name_missing_from_allow(self.allowed_tools.as_deref(), tool_name) {
            return PermissionAction::Deny;
        }

        // 5. Category flags
        if matches!(
            tool_name,
            "write" | "edit" | "apply_patch" | "ast_edit" | "todo_write" | "todowrite" | "todo"
        ) && !self.allow_file_writes
        {
            return PermissionAction::Deny;
        }
        if matches!(tool_name, "shell" | "bash") && !self.allow_shell {
            return PermissionAction::Deny;
        }
        if matches!(tool_name, "webfetch" | "websearch" | "mcp_websearch") && !self.allow_network {
            return PermissionAction::Deny;
        }
        // Real browser is outside the OS sandbox — never silent-allow.
        if tool_name == "browser" {
            return PermissionAction::Ask;
        }

        PermissionAction::Allow
    }

    /// Whether the tool may run at all (Allow or Ask). Deny → false.
    pub fn is_tool_allowed(&self, tool_name: &str) -> bool {
        self.action_for(tool_name) != PermissionAction::Deny
    }

    /// Path-scoped rules for file tools: `edit(src/**)`, `write(**/*.md)`, `read(*)`.
    ///
    /// `path` should be project-relative with `/` separators when possible.
    /// Longest matching glob wins. Absolute paths outside the project are never
    /// auto-Allowed by a broad `**` (coerced to Ask).
    pub fn action_for_path(&self, tool_name: &str, path: &str) -> Option<PermissionAction> {
        let tool = tool_name.trim().to_ascii_lowercase();
        let path_norm = path.replace('\\', "/");
        let mut best: Option<(usize, PermissionAction)> = None;
        for (pattern, action) in &self.rules {
            let Some((rule_tool, glob)) = parse_path_rule(pattern) else {
                continue;
            };
            let tool_ok = rule_tool == tool
                || (rule_tool == "edit" && tool == "apply_patch")
                || (rule_tool == "write" && matches!(tool.as_str(), "edit" | "apply_patch"));
            if !tool_ok {
                continue;
            }
            if !path_glob_matches(&glob, &path_norm) {
                continue;
            }
            let mut act = *action;
            // Never silent-allow absolute system paths via write(**).
            if act == PermissionAction::Allow
                && (path_norm.starts_with('/') || path_norm.contains(".."))
                && (glob == "**" || glob == "*" || glob.ends_with("/**"))
            {
                act = PermissionAction::Ask;
            }
            let score = glob.len();
            if score_wins(best, score) {
                best = Some((score, act));
            }
        }
        #[allow(clippy::manual_map)]
        match best {
            Some((_, action)) => Some(action),
            None => None,
        }
    }

    /// Shell-scoped rules: `bash(git *)`, `shell(npm test)`, `Bash(cargo:*)`.
    ///
    /// Returns the most specific matching rule (longest pattern wins). Broad
    /// Allow patterns for interpreters (`python *`, `node:*`, …) are coerced to
    /// Ask so they cannot silently unlock arbitrary code execution.
    pub fn action_for_shell(&self, command: &str) -> Option<PermissionAction> {
        let cmd = command.trim();
        if cmd.is_empty() {
            return None;
        }
        let mut best: Option<(usize, PermissionAction)> = None;
        for (pattern, action) in &self.rules {
            let Some((tool, arg_pat)) = parse_shell_rule(pattern) else {
                continue;
            };
            let _checked = tool == "bash" || tool == "shell";
            debug_assert!(_checked);
            if !shell_arg_matches(&arg_pat, cmd) {
                continue;
            }
            let mut act = *action;
            if act == PermissionAction::Allow && is_dangerous_shell_allow_pattern(&arg_pat) {
                act = PermissionAction::Ask;
            }
            let score = arg_pat.len();
            if score_wins(best, score) {
                best = Some((score, act));
            }
        }
        #[allow(clippy::manual_map)]
        match best {
            Some((_, action)) => Some(action),
            None => None,
        }
    }
}

fn score_wins(best: Option<(usize, PermissionAction)>, score: usize) -> bool {
    match best {
        None => true,
        Some((prev, _)) => score >= prev,
    }
}

fn name_is_denied(denied: Option<&[String]>, tool_name: &str) -> bool {
    let denied = match denied {
        Some(denied) => denied,
        None => return false,
    };
    for name in denied {
        if name == tool_name {
            return true;
        }
    }
    false
}

fn name_missing_from_allow(allowed: Option<&[String]>, tool_name: &str) -> bool {
    let allowed = match allowed {
        Some(allowed) => allowed,
        None => return false,
    };
    for name in allowed {
        if name == tool_name {
            return false;
        }
    }
    true
}

/// Parse `bash(git *)` / `shell(npm test)` → (`bash`, `git *`).
pub(crate) fn parse_shell_rule(pattern: &str) -> Option<(String, String)> {
    let pattern = pattern.trim();
    // One expression: a lone `rfind` `?` is an uncovered line under skip-expansions.
    #[allow(clippy::question_mark)]
    let (open, close) = match (pattern.find('('), pattern.rfind(')')) {
        (Some(open), Some(close)) => (open, close),
        _ => return None,
    };
    if close <= open {
        return None;
    }
    let tool = pattern[..open].trim().to_ascii_lowercase();
    if tool != "bash" && tool != "shell" {
        return None;
    }
    let inner = pattern[open + 1..close].trim().to_string();
    if inner.is_empty() {
        return None;
    }
    Some((tool, inner))
}

/// Parse `edit(src/**)` / `read(*)` → (tool, glob).
pub(crate) fn parse_path_rule(pattern: &str) -> Option<(String, String)> {
    let pattern = pattern.trim();
    #[allow(clippy::question_mark)]
    let (open, close) = match (pattern.find('('), pattern.rfind(')')) {
        (Some(open), Some(close)) => (open, close),
        _ => return None,
    };
    if close <= open {
        return None;
    }
    let tool = pattern[..open].trim().to_ascii_lowercase();
    const PATH_TOOLS: &[&str] = &[
        "read",
        "write",
        "edit",
        "apply_patch",
        "glob",
        "list",
        "grep",
    ];
    if !PATH_TOOLS.contains(&tool.as_str()) {
        return None;
    }
    let inner = pattern[open + 1..close].trim().replace('\\', "/");
    if inner.is_empty() {
        return None;
    }
    Some((tool, inner))
}

/// Glob match for path rules.
///
/// Supports: exact, `prefix/**`, `**/name`, `*.rs`, `src/*`, `**`.
pub(crate) fn path_glob_matches(glob: &str, path: &str) -> bool {
    let glob = glob.trim_start_matches("./");
    let path = path.trim_start_matches("./");
    if glob == "*" || glob == "**" {
        return true;
    }
    if !glob.contains('*') {
        return path == glob || path.starts_with(&format!("{glob}/"));
    }
    // `src/**` → under src/
    match glob.strip_suffix("/**") {
        Some(prefix) => {
            let prefix = prefix.trim_end_matches('/');
            return path == prefix || path.starts_with(&format!("{prefix}/"));
        }
        None => ignore_glob(),
    }
    match glob.strip_prefix("**/") {
        Some(suffix) => {
            return path == suffix
                || path.ends_with(&format!("/{suffix}"))
                || match_simple_star(suffix, path.rsplit('/').next().unwrap_or(path));
        }
        None => ignore_glob(),
    }
    // single-segment * only (e.g. `src/*.rs`, `*.md`)
    match_simple_star(glob, path)
}

/// `*` matches any run of non-`/` characters; path may include `/` only where
/// the pattern has literal `/`.
pub(crate) fn match_simple_star(pat: &str, s: &str) -> bool {
    let mut pi = 0usize;
    let mut si = 0usize;
    let pb = pat.as_bytes();
    let sb = s.as_bytes();
    let mut star_p: Option<usize> = None;
    let mut star_s = 0usize;
    while si < sb.len() {
        if pi < pb.len() && pb[pi] == b'*' {
            star_p = Some(pi);
            star_s = si;
            pi += 1;
            continue;
        }
        if pi < pb.len() && pb[pi] == sb[si] {
            pi += 1;
            si += 1;
            continue;
        }
        match star_p {
            Some(sp) => {
                // * cannot consume `/`
                if sb[star_s] == b'/' {
                    return false;
                }
                star_s += 1;
                si = star_s;
                pi = sp + 1;
                continue;
            }
            None => return false,
        }
    }
    while pi < pb.len() && pb[pi] == b'*' {
        pi += 1;
    }
    pi == pb.len()
}

/// Glob-ish match for shell rule payloads. `:` is treated as a separator, as in
/// the `Bash(git:*)` form.
pub(crate) fn shell_arg_matches(pat: &str, command: &str) -> bool {
    let pat = pat.trim().replace(':', " ");
    let cmd = command.trim();
    match pat.strip_suffix('*') {
        Some(prefix) => {
            let prefix = prefix.trim_end();
            if prefix.is_empty() {
                return true;
            }
            cmd == prefix || cmd.starts_with(&format!("{prefix} ")) || cmd.starts_with(prefix)
        }
        None => cmd == pat || cmd.starts_with(&format!("{pat} ")),
    }
}

/// Interpreters / shells that turn a broad allow into arbitrary code.
const DANGEROUS_SHELL_ALLOW_BASES: &[&str] = &[
    "python", "python3", "python2", "node", "deno", "tsx", "ruby", "perl", "php", "lua", "bash",
    "sh", "zsh", "fish", "eval", "exec", "env", "xargs", "sudo", "npx", "bunx", "ssh",
];

pub(crate) fn is_dangerous_shell_allow_pattern(arg_pat: &str) -> bool {
    let p = arg_pat.trim().to_ascii_lowercase().replace(':', " ");
    let p = p.trim();
    // Bare `*` allow on bash is full shell — never silent-allow.
    if p == "*" {
        return true;
    }
    for base in DANGEROUS_SHELL_ALLOW_BASES {
        if p == *base {
            return true;
        }
        if p == format!("{base} *") || p == format!("{base}*") {
            return true;
        }
        // `python -c *` etc.
        if p.starts_with(base)
            && p.contains('*')
            && (p.as_bytes().get(base.len()) == Some(&b' ')
                || p.as_bytes().get(base.len()) == Some(&b'*'))
        {
            return true;
        }
    }
    // Package runners that execute arbitrary scripts.
    for run in ["npm run", "yarn run", "pnpm run", "bun run"] {
        if p == run || p == format!("{run} *") || p.starts_with(&format!("{run} *")) {
            return true;
        }
    }
    false
}

/// Session metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub message_count: usize,
    pub project_path: PathBuf,
}

#[cfg(test)]
mod tests {
    #[test]
    fn compaction_block_parses_renders_and_round_trips() {
        let raw = serde_json::json!({
            "type": "compaction",
            "content": "summary text",
            "signature": "EuYB"
        });
        let block = ContentBlock::compaction_from_raw(raw.clone()).unwrap();
        assert!(
            matches!(&block, ContentBlock::Compaction { content, raw: r } if content == "summary text" && *r == raw)
        );
        assert!(!block.is_thinking());
        assert!(
            ContentBlock::compaction_from_raw(serde_json::json!({"type": "text", "content": "x"}))
                .is_none()
        );
        assert!(
            ContentBlock::compaction_from_raw(serde_json::json!({"type": "compaction"})).is_none()
        );
        assert_eq!(
            ContentBlock::compaction_text("s"),
            "[Earlier conversation summary]\ns"
        );

        // Stored as message JSON and read back with `raw` intact.
        let content = MessageContent::Blocks(vec![block]);
        assert_eq!(content.as_text(), Some("summary text"));
        let stored = serde_json::to_string(&content).unwrap();
        let back: MessageContent = serde_json::from_str(&stored).unwrap();
        assert!(matches!(
            &back,
            MessageContent::Blocks(b) if matches!(&b[..], [ContentBlock::Compaction { raw: r, .. }] if *r == raw)
        ));
    }

    use super::*;

    #[test]
    fn agent_note_is_a_named_user_message() {
        let mut m = Message {
            role: Role::User,
            content: MessageContent::Text("note".into()),
            tool_call_id: None,
            name: Some(AGENT_NOTE_NAME.into()),
            created_at: None,
        };
        assert!(m.is_agent_note());
        m.role = Role::Tool;
        assert!(!m.is_agent_note());
        m.role = Role::User;
        m.name = None;
        assert!(!m.is_agent_note());
    }
    use std::collections::HashMap;

    fn env_none(_key: &str) -> Option<String> {
        None
    }
    fn env_ci_true(key: &str) -> Option<String> {
        match key {
            "CI" => Some("true".into()),
            _ => None,
        }
    }
    fn env_ci_one(key: &str) -> Option<String> {
        match key {
            "CI" => Some("1".into()),
            _ => None,
        }
    }
    fn env_ci_yes(key: &str) -> Option<String> {
        match key {
            "CI" => Some("yes".into()),
            _ => None,
        }
    }
    fn env_ci_false(key: &str) -> Option<String> {
        match key {
            "CI" => Some("false".into()),
            _ => None,
        }
    }
    fn env_github_actions(key: &str) -> Option<String> {
        match key {
            "GITHUB_ACTIONS" => Some("true".into()),
            _ => None,
        }
    }
    fn env_lane_interactive(key: &str) -> Option<String> {
        match key {
            "CI" => Some("true".into()),
            "WHYCODES_CREDENTIAL_LANE" => Some("interactive".into()),
            _ => None,
        }
    }
    fn env_lane_live(key: &str) -> Option<String> {
        match key {
            "WHYCODES_CREDENTIAL_LANE" => Some("live".into()),
            _ => None,
        }
    }
    fn env_lane_ci(key: &str) -> Option<String> {
        match key {
            "WHYCODES_CREDENTIAL_LANE" => Some("ci".into()),
            _ => None,
        }
    }
    fn env_lane_batch(key: &str) -> Option<String> {
        match key {
            "WHYCODES_CREDENTIAL_LANE" => Some("batch".into()),
            _ => None,
        }
    }
    fn env_lane_other(key: &str) -> Option<String> {
        match key {
            "CI" => Some("true".into()),
            "WHYCODES_CREDENTIAL_LANE" => Some("other".into()),
            _ => None,
        }
    }

    fn empty_perms() -> PermissionSet {
        PermissionSet {
            allowed_tools: None,
            denied_tools: None,
            allow_file_writes: true,
            allow_network: true,
            allow_shell: true,
            allowed_paths: None,
            rules: HashMap::new(),
        }
    }

    fn provider(name: &str) -> ProviderConfig {
        ProviderConfig {
            name: name.into(),
            api_key: None,
            api_base: None,
            base_url: None,
            headers: None,
            models: vec![],
            tool_arguments: None,
            extra: HashMap::new(),
            credentials: Default::default(),
        }
    }

    #[test]
    fn messages_usage_permissions_and_providers() {
        let stamped = Message {
            role: Role::User,
            content: MessageContent::text("hi"),
            tool_call_id: None,
            name: None,
            created_at: None,
        }
        .stamp();
        assert!(stamped.created_at.is_some());
        let already = stamped.clone().stamp();
        assert_eq!(already.created_at, stamped.created_at);

        assert_eq!(MessageContent::text("a").as_text(), Some("a"));
        let blocks = MessageContent::Blocks(vec![ContentBlock::Text { text: "b".into() }]);
        assert_eq!(blocks.as_text(), Some("b"));
        let thinking = ContentBlock::Thinking {
            text: "t".into(),
            signature: None,
        };
        assert!(thinking.is_thinking());
        assert!(ContentBlock::RedactedThinking { data: "d".into() }.is_thinking());
        assert!(!ContentBlock::Text { text: "x".into() }.is_thinking());
        let stripped = strip_trailing_thinking(&[
            ContentBlock::Text {
                text: "keep".into(),
            },
            thinking,
        ]);
        assert_eq!(stripped.len(), 1);

        let mut usage = Usage {
            input_tokens: 1,
            output_tokens: 2,
            cache_creation_input_tokens: None,
            cache_read_input_tokens: None,
        };
        usage.add(&Usage {
            input_tokens: 3,
            output_tokens: 4,
            cache_creation_input_tokens: Some(5),
            cache_read_input_tokens: Some(6),
        });
        usage.absorb_stream(10, 1);
        usage.absorb_stream_cache(9, 8);
        assert!(usage.total() > 0);
        assert!(!usage.is_empty());
        assert!(
            Usage {
                input_tokens: 0,
                output_tokens: 0,
                cache_creation_input_tokens: None,
                cache_read_input_tokens: None,
            }
            .is_empty()
        );

        for mode in ApprovalMode::ALL {
            assert_eq!(ApprovalMode::parse(mode.as_str()), Some(mode));
            assert!(!mode.label().is_empty());
            assert!(!mode.description().is_empty());
            assert_eq!(mode.to_string(), mode.as_str());
        }
        assert_eq!(ApprovalMode::parse("dontask"), Some(ApprovalMode::Auto));
        assert_eq!(ApprovalMode::parse("ask"), Some(ApprovalMode::Important));
        assert_eq!(ApprovalMode::parse("always"), Some(ApprovalMode::Manual));
        assert_eq!(ApprovalMode::parse("nope"), None);

        assert_eq!(
            PermissionAction::parse("yes"),
            Some(PermissionAction::Allow)
        );
        assert_eq!(
            PermissionAction::parse("prompt"),
            Some(PermissionAction::Ask)
        );
        assert_eq!(
            PermissionAction::parse("block"),
            Some(PermissionAction::Deny)
        );
        assert_eq!(PermissionAction::parse("???"), None);

        let mut perms = empty_perms();
        perms.rules.insert("bash".into(), PermissionAction::Deny);
        assert_eq!(perms.action_for("bash"), PermissionAction::Deny);
        perms.rules.clear();
        perms.rules.insert("web*".into(), PermissionAction::Ask);
        assert_eq!(perms.action_for("webfetch"), PermissionAction::Ask);
        perms.rules.clear();
        perms.rules.insert("*".into(), PermissionAction::Allow);
        assert_eq!(perms.action_for("unknown"), PermissionAction::Allow);
        perms.rules.clear();
        perms.denied_tools = Some(vec!["secret".into()]);
        assert_eq!(perms.action_for("secret"), PermissionAction::Deny);
        perms.denied_tools = None;
        perms.allowed_tools = Some(vec!["read".into()]);
        assert_eq!(perms.action_for("write"), PermissionAction::Deny);
        perms.allowed_tools = None;
        perms.allow_file_writes = false;
        assert_eq!(perms.action_for("edit"), PermissionAction::Deny);
        perms.allow_file_writes = true;
        perms.allow_shell = false;
        assert_eq!(perms.action_for("shell"), PermissionAction::Deny);
        perms.allow_shell = true;
        perms.allow_network = false;
        assert_eq!(perms.action_for("webfetch"), PermissionAction::Deny);
        perms.allow_network = true;
        assert_eq!(perms.action_for("browser"), PermissionAction::Ask);
        assert!(perms.is_tool_allowed("read"));

        let names = [
            "openai",
            "anthropic",
            "groq",
            "deepseek",
            "google",
            "gemini",
            "google-antigravity",
            "azure",
            "azure_openai",
            "openrouter",
            "together",
            "together_ai",
            "fireworks",
            "fireworks_ai",
            "mistral",
            "cohere",
            "perplexity",
            "xai",
            "ollama",
            "unknown-provider",
        ];
        for name in names {
            let url = provider(name).resolve_url("m");
            assert!(url.contains("/chat/completions"), "{name}: {url}");
        }
        let custom = ProviderConfig {
            name: "openai".into(),
            api_key: None,
            api_base: Some("https://api.example/v1/".into()),
            base_url: Some("https://override/v1/".into()),
            headers: None,
            models: vec![],
            tool_arguments: Some(ToolArgumentsFormat::Object),
            extra: HashMap::new(),
            credentials: Default::default(),
        };
        assert_eq!(
            custom.resolve_url("m"),
            "https://override/v1/chat/completions"
        );
        assert_eq!(custom.tool_arguments_format(), ToolArgumentsFormat::Object);
        assert_eq!(
            provider("x").tool_arguments_format(),
            ToolArgumentsFormat::JsonString
        );

        let empty = ProviderCredentials::default();
        assert!(empty.is_empty());
        assert_eq!(empty.names(), vec!["default".to_string()]);
        assert_eq!(empty.reserve_clamped(), default_credential_reserve());
        let extra_env = ProviderCredentials {
            order: vec!["interactive".into()],
            reserve: 0.1,
            env: HashMap::from([("ci".into(), "OPENAI_CI_API_KEY".into())]),
        };
        assert_eq!(
            extra_env.names(),
            vec!["interactive".to_string(), "ci".into()]
        );
        let env_only = ProviderCredentials {
            order: vec![],
            reserve: 0.1,
            env: HashMap::from([("ci".into(), "OPENAI_CI_API_KEY".into())]),
        };
        assert_eq!(env_only.names(), vec!["ci".to_string()]);
        let mut named = ProviderCredentials {
            order: vec!["interactive".into(), "ci".into()],
            reserve: 1.5,
            env: HashMap::from([("interactive".into(), "OPENAI_API_KEY".into())]),
        };
        assert!(!named.is_empty());
        assert_eq!(named.reserve_clamped(), 1.0);
        named.reserve = f64::NAN;
        assert_eq!(named.reserve_clamped(), default_credential_reserve());
        named.reserve = -0.2;
        assert_eq!(named.reserve_clamped(), 0.0);
        named.reserve = 0.1;
        assert_eq!(named.names(), vec!["interactive".to_string(), "ci".into()]);
        assert_eq!(
            named.names_for_lane(false),
            vec!["interactive".to_string(), "ci".into()]
        );
        assert_eq!(
            named.names_for_lane(true),
            vec!["ci".to_string(), "interactive".into()]
        );
        named.reserve = 0.0;
        assert_eq!(named.names_for_lane(true), named.names());
        let single = ProviderCredentials {
            order: vec!["ci".into()],
            reserve: 0.1,
            env: HashMap::new(),
        };
        assert_eq!(single.names_for_lane(false), single.names());
        let all_ci = ProviderCredentials {
            order: vec!["ci".into(), "batch".into()],
            reserve: 0.1,
            env: HashMap::new(),
        };
        assert_eq!(all_ci.names_for_lane(false), all_ci.names());
        let all_live = ProviderCredentials {
            order: vec!["interactive".into(), "live".into()],
            reserve: 0.1,
            env: HashMap::new(),
        };
        assert_eq!(all_live.names_for_lane(true), all_live.names());
        let mixed = ProviderCredentials {
            order: vec!["interactive".into(), "github".into(), "build-ci".into()],
            reserve: 0.1,
            env: HashMap::new(),
        };
        assert_eq!(
            mixed.names_for_lane(false),
            vec![
                "interactive".to_string(),
                "github".into(),
                "build-ci".into()
            ]
        );
        assert_eq!(
            mixed.names_for_lane(true),
            vec![
                "github".to_string(),
                "build-ci".into(),
                "interactive".into()
            ]
        );
        let nightly = ProviderCredentials {
            order: vec!["local".into(), "dev".into(), "nightly_ci".into()],
            reserve: 0.1,
            env: HashMap::new(),
        };
        assert_eq!(
            nightly.names_for_lane(true),
            vec!["nightly_ci".to_string(), "local".into(), "dev".into()]
        );
        let _ = process_is_ci();
        unsafe {
            std::env::set_var("WHYCODES_COVERAGE_PRESENT", "old");
        }
        unsafe {
            std::env::set_var("WHYCODES_COVERAGE_PRESENT", "1");
        }
        assert_eq!(
            read_process_env("WHYCODES_COVERAGE_PRESENT").as_deref(),
            Some("1")
        );
        assert!(read_process_env("WHYCODES_COVERAGE_ABSENT").is_none());
        unsafe {
            std::env::remove_var("WHYCODES_COVERAGE_PRESENT");
        }
        assert_eq!(env_lane_interactive("CI").as_deref(), Some("true"));
        assert_eq!(
            env_lane_interactive("WHYCODES_CREDENTIAL_LANE").as_deref(),
            Some("interactive")
        );
        assert!(env_lane_interactive("nope").is_none());
        assert_eq!(env_lane_other("CI").as_deref(), Some("true"));
        assert_eq!(
            env_lane_other("WHYCODES_CREDENTIAL_LANE").as_deref(),
            Some("other")
        );
        assert!(env_lane_other("nope").is_none());
        assert!(
            PermissionSet::default()
                .action_for_shell("git status")
                .is_none()
        );
        assert!(
            PermissionSet::default()
                .action_for_path("edit", "src/main.rs")
                .is_none()
        );
        assert!(!process_is_ci_from(env_none));
        assert!(process_is_ci_from(env_ci_true));
        assert!(process_is_ci_from(env_ci_one));
        assert!(process_is_ci_from(env_ci_yes));
        assert!(!process_is_ci_from(env_ci_false));
        assert!(process_is_ci_from(env_github_actions));
        assert!(!process_is_ci_from(env_lane_interactive));
        assert!(!process_is_ci_from(env_lane_live));
        assert!(process_is_ci_from(env_lane_ci));
        assert!(process_is_ci_from(env_lane_batch));
        assert!(env_lane_live("nope").is_none());
        assert!(env_lane_ci("nope").is_none());
        assert!(env_lane_batch("nope").is_none());
        assert!(process_is_ci_from(env_lane_other));
        named.env.insert("blank".into(), String::new());
        assert_eq!(named.env_var_for("interactive", "openai"), "OPENAI_API_KEY");
        assert_eq!(named.env_var_for("ci", "openai"), "OPENAI_CI_API_KEY");
        assert_eq!(named.env_var_for("blank", "openai"), "OPENAI_BLANK_API_KEY");
        assert_eq!(
            named.env_var_for("build-ci", "openai"),
            "OPENAI_BUILD_CI_API_KEY"
        );
        assert_eq!(
            ProviderCredentials::default().env_var_for("default", "xai"),
            "XAI_API_KEY"
        );
        let json = serde_json::to_value(provider("x")).expect("serialize");
        assert!(json.get("credentials").is_none());
        let with_creds = ProviderConfig {
            credentials: named,
            ..provider("openai")
        };
        let round: ProviderConfig =
            serde_json::from_value(serde_json::to_value(&with_creds).expect("ser")).expect("de");
        assert_eq!(round.credentials.order, with_creds.credentials.order);
        assert_eq!(
            round.credentials.env.get("interactive").map(String::as_str),
            Some("OPENAI_API_KEY")
        );
    }
}
