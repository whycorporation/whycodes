use serde_json::json;
use std::path::PathBuf;

use super::tool::{Tool, ToolContext};
use whycodes_core::types::ToolResult;
use whycodes_sandbox::{SandboxRequest, run_timeout as sandbox_run};

pub struct ShellTool {
    name: &'static str,
}

impl Default for ShellTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellTool {
    pub fn new() -> Self {
        Self { name: "bash" }
    }

    pub fn as_shell() -> Self {
        Self { name: "shell" }
    }
}
impl Tool for ShellTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "Run a shell command. Long notes: `read agent://tools/bash`."
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "The shell command to execute"
                },
                "timeout": {
                    "type": "integer",
                    "description": "Timeout in seconds (default: 120; ignored when background=true)"
                },
                "description": {
                    "type": "string",
                    "description": "Short description of why this command is run (optional)"
                },
                "background": {
                    "type": "boolean",
                    "description": "If true, start the command in the background and return a job id immediately"
                }
            },
            "required": ["command"]
        })
    }

    fn execute<'a>(
        &'a self,
        args: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> whycodes_core::ToolFuture<'a> {
        Box::pin(async move {
            let command_str = args["command"].as_str().unwrap_or("");
            // An empty script exits 0: the model read that as a command that
            // ran and succeeded.
            if command_str.trim().is_empty() {
                return ToolResult {
                    tool_call_id: String::new(),
                    content: "Missing required parameter `command`; nothing was run. \
                              Parameters: command, timeout (seconds), description, background."
                        .into(),
                    is_error: true,
                };
            }
            let timeout_secs = args["timeout"].as_u64().unwrap_or(120);

            let request = SandboxRequest {
                command: command_str.to_string(),
                working_dir: PathBuf::from(&ctx.working_dir),
                settings: ctx.sandbox.clone(),
            };
            let timeout = std::time::Duration::from_secs(timeout_secs.max(1));

            // Timeout lives inside the spawn: dropping this future must not leak
            // `sleep 999` / hung `cargo test` on a blocking thread.
            shell_from_join(
                tokio::task::spawn_blocking(move || sandbox_run(&request, Some(timeout)))
                    .await
                    .map_err(join_error_string),
            )
        })
    }
}

/// Result text for a command stopped at its timeout, with what it printed.
pub fn timed_out_text(secs: u64, output: &str) -> String {
    let mut text = format!(
        "Command timed out after {secs} seconds and was stopped, \
         along with anything it had started with `&`. \
         Raise `timeout` for a longer run, or use `background: true`."
    );
    if !output.trim().is_empty() {
        text.push_str("\nOutput before it was stopped:\n");
        text.push_str(output);
    }
    text
}

fn join_error_string(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn shell_from_join(
    result: Result<
        Result<whycodes_sandbox::SandboxOutcome, whycodes_sandbox::SandboxError>,
        String,
    >,
) -> ToolResult {
    match result {
        Ok(Ok(outcome)) => {
            let (content, success) = outcome.display_content();
            ToolResult {
                tool_call_id: String::new(),
                content,
                is_error: !success,
            }
        }
        Ok(Err(whycodes_sandbox::SandboxError::TimedOut(secs, output))) => ToolResult {
            tool_call_id: String::new(),
            content: timed_out_text(secs, &output),
            is_error: true,
        },
        Ok(Err(e)) => ToolResult {
            tool_call_id: String::new(),
            content: format!("Sandbox error: {e}"),
            is_error: true,
        },
        Err(e) => shell_join_failed(&e),
    }
}

fn shell_join_failed(e: &str) -> ToolResult {
    shell_join_error(e)
}

fn shell_join_error(e: &str) -> ToolResult {
    ToolResult {
        tool_call_id: String::new(),
        content: format!("Task join error: {e}"),
        is_error: true,
    }
}

#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;
