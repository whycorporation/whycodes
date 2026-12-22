//! `generate --atif-trajectory <file>`: the run as an ATIF trajectory (Agent
//! Trajectory Interchange Format, the JSON that Harbor-based benchmarks read).
//!
//! One step per model call: the user's prompt, then for each call the text,
//! reasoning, tool calls, the tool results and the call's token usage. The
//! file is rewritten (through a temporary file and a rename) whenever a call
//! ends or a tool finishes, so a run that is killed at a time limit still
//! leaves a valid trajectory of everything up to its last tool result.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};
use whycodes_agent::events::TurnEvent;
use whycodes_core::types::Usage;

const SCHEMA_VERSION: &str = "ATIF-v1.7";
const AGENT_NAME: &str = "whycodes";

#[derive(Serialize)]
struct Trajectory<'a> {
    schema_version: &'static str,
    session_id: &'a str,
    agent: AgentInfo<'a>,
    steps: Vec<&'a Step>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<&'a str>,
    final_metrics: FinalMetrics,
}

#[derive(Serialize)]
struct AgentInfo<'a> {
    name: &'static str,
    version: &'static str,
    model_name: &'a str,
}

#[derive(Serialize, Default)]
struct FinalMetrics {
    total_prompt_tokens: u64,
    total_completion_tokens: u64,
    total_cached_tokens: u64,
    total_steps: usize,
}

#[derive(Serialize, Clone)]
struct Step {
    step_id: usize,
    timestamp: String,
    source: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observation: Option<Observation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metrics: Option<Metrics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    llm_call_count: Option<u32>,
}

#[derive(Serialize, Clone)]
struct ToolCall {
    tool_call_id: String,
    function_name: String,
    arguments: Map<String, Value>,
}

#[derive(Serialize, Clone)]
struct Observation {
    results: Vec<ObservationResult>,
}

#[derive(Serialize, Clone)]
struct ObservationResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    source_call_id: Option<String>,
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    extra: Option<Value>,
}

#[derive(Serialize, Clone)]
struct Metrics {
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_tokens: u64,
}

/// Prompt tokens as ATIF counts them: cached and uncached together. Our
/// `Usage` keeps cache reads and writes apart from `input_tokens`.
fn prompt_tokens(u: &Usage) -> u64 {
    u.input_tokens
        + u.cache_read_input_tokens.unwrap_or(0)
        + u.cache_creation_input_tokens.unwrap_or(0)
}

fn metrics(u: &Usage) -> Metrics {
    Metrics {
        prompt_tokens: prompt_tokens(u),
        completion_tokens: u.output_tokens,
        cached_tokens: u.cache_read_input_tokens.unwrap_or(0),
    }
}

/// ATIF wants an object; a tool input that is not one keeps its value under `input`.
fn arguments(input: Value) -> Map<String, Value> {
    match input {
        Value::Object(map) => map,
        other => Map::from_iter([("input".to_string(), other)]),
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Builds the trajectory from turn events and keeps the file current.
pub(crate) struct AtifRecorder {
    path: PathBuf,
    session_id: String,
    model: String,
    steps: Vec<Step>,
    /// The model call in progress; it closes when the next call starts.
    open: Option<Step>,
    totals: Usage,
    notes: Option<String>,
}

impl AtifRecorder {
    /// Start with the user's prompt as step 1 and write the file once, so it
    /// exists even if the first model call never returns.
    pub(crate) fn new(path: &Path, session_id: &str, model: &str, prompt: &str) -> Self {
        let mut rec = Self {
            path: path.to_path_buf(),
            session_id: session_id.to_string(),
            model: model.to_string(),
            steps: Vec::new(),
            open: None,
            totals: Usage::default(),
            notes: None,
        };
        rec.steps.push(Step {
            step_id: 1,
            timestamp: now(),
            source: "user",
            message: prompt.to_string(),
            reasoning_content: None,
            tool_calls: None,
            observation: None,
            metrics: None,
            llm_call_count: None,
        });
        rec.flush();
        rec
    }

    /// The open step a model event belongs to. A call's usage or a tool
    /// result means that call is over, so new model output opens the next step.
    fn model_step(&mut self) -> &mut Step {
        let finished = self
            .open
            .as_ref()
            .is_some_and(|s| s.metrics.is_some() || s.observation.is_some());
        if finished {
            self.close();
        }
        self.open_step()
    }

    /// The step in progress, whatever it holds; a new one if none is open.
    fn open_step(&mut self) -> &mut Step {
        let step_id = self.steps.len() + 1;
        self.open.get_or_insert_with(|| Step {
            step_id,
            timestamp: now(),
            source: "agent",
            message: String::new(),
            reasoning_content: None,
            tool_calls: None,
            observation: None,
            metrics: None,
            llm_call_count: Some(1),
        })
    }

    fn close(&mut self) {
        if let Some(step) = self.open.take() {
            self.steps.push(step);
        }
    }

    pub(crate) fn on_event(&mut self, ev: &TurnEvent) {
        match ev {
            TurnEvent::TextDelta(text) => self.model_step().message.push_str(text),
            TurnEvent::ThinkingDelta(text) => self
                .model_step()
                .reasoning_content
                .get_or_insert_with(String::new)
                .push_str(text),
            TurnEvent::ToolStart { id, name, input } => {
                self.model_step()
                    .tool_calls
                    .get_or_insert_with(Vec::new)
                    .push(ToolCall {
                        tool_call_id: id.clone(),
                        function_name: name.clone(),
                        arguments: arguments(input.clone()),
                    });
            }
            TurnEvent::DraftDiscarded { text, thinking } => {
                if let Some(step) = self.open.as_mut() {
                    if let Some(kept) = step.message.strip_suffix(text.as_str()) {
                        step.message.truncate(kept.len());
                    }
                    if let Some(reasoning) = step.reasoning_content.as_mut()
                        && let Some(kept) = reasoning.strip_suffix(thinking.as_str())
                    {
                        reasoning.truncate(kept.len());
                    }
                    if step.reasoning_content.as_deref() == Some("") {
                        step.reasoning_content = None;
                    }
                }
            }
            TurnEvent::Usage(usage) => {
                self.totals.add(usage);
                // Usage arrives after the call's tool requests and before
                // their results; usage on a step that has either already
                // belongs to a call of its own (one that wrote nothing).
                let step = self.model_step();
                step.metrics = Some(metrics(usage));
                self.flush();
            }
            TurnEvent::ToolEnd {
                id,
                content,
                is_error,
            } => {
                let step = self.open_step();
                // A result may only name a call of its own step.
                let known = step
                    .tool_calls
                    .as_ref()
                    .is_some_and(|calls| calls.iter().any(|c| &c.tool_call_id == id));
                step.observation
                    .get_or_insert_with(|| Observation {
                        results: Vec::new(),
                    })
                    .results
                    .push(ObservationResult {
                        source_call_id: known.then(|| id.clone()),
                        content: content.clone(),
                        extra: is_error.then(|| serde_json::json!({ "is_error": true })),
                    });
                self.flush();
            }
            _ => {}
        }
    }

    /// End of the run: close the last step and write the final file. An
    /// error is kept in `notes` so a failed run still says why it stopped.
    pub(crate) fn finish(&mut self, error: Option<&str>) {
        self.close();
        self.notes = error.map(|e| format!("run ended with an error: {e}"));
        self.flush();
    }

    fn document(&self) -> Trajectory<'_> {
        let steps: Vec<&Step> = self.steps.iter().chain(self.open.as_ref()).collect();
        let final_metrics = FinalMetrics {
            total_prompt_tokens: prompt_tokens(&self.totals),
            total_completion_tokens: self.totals.output_tokens,
            total_cached_tokens: self.totals.cache_read_input_tokens.unwrap_or(0),
            total_steps: steps.len(),
        };
        Trajectory {
            schema_version: SCHEMA_VERSION,
            session_id: &self.session_id,
            agent: AgentInfo {
                name: AGENT_NAME,
                version: env!("CARGO_PKG_VERSION"),
                model_name: &self.model,
            },
            steps,
            notes: self.notes.as_deref(),
            final_metrics,
        }
    }

    fn flush(&self) {
        if let Err(e) = self.write() {
            tracing::warn!(path = %self.path.display(), error = %e, "atif trajectory write failed");
        }
    }

    fn write(&self) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(&self.document())?;
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
#[path = "atif_tests.rs"]
mod tests;
