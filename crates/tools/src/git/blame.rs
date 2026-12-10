use serde_json::json;
use std::process::Command;

use crate::tool::{Tool, ToolContext};
use whycodes_core::types::ToolResult;

pub struct GitBlameTool;

impl Default for GitBlameTool {
    fn default() -> Self {
        Self::new()
    }
}

impl GitBlameTool {
    pub fn new() -> Self {
        Self
    }
}
impl Tool for GitBlameTool {
    fn name(&self) -> &str {
        "git_blame"
    }

    fn description(&self) -> &str {
        "Show what revision and author last modified each line of a file. Runs 'git blame' in the working directory."
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "file": {
                    "type": "string",
                    "description": "Path to the file to blame (required)"
                },
                "revision": {
                    "type": "string",
                    "description": "Revision to blame against (default: HEAD)"
                },
                "line_start": {
                    "type": "integer",
                    "description": "Start line number (1-based) to limit blame range"
                },
                "line_end": {
                    "type": "integer",
                    "description": "End line number (1-based) to limit blame range"
                }
            },
            "required": ["file"]
        })
    }

    fn execute<'a>(
        &'a self,
        args: serde_json::Value,
        ctx: &'a ToolContext,
    ) -> whycodes_core::ToolFuture<'a> {
        Box::pin(async move {
            let file = match args["file"].as_str() {
                Some(f) => f.to_string(),
                None => {
                    return ToolResult {
                        tool_call_id: String::new(),
                        content: "Missing required parameter: 'file'".to_string(),
                        is_error: true,
                    };
                }
            };

            // A revision goes to git as a bare word: one that starts with a
            // dash would be read as an option (`--contents=<any file>`).
            if args["revision"]
                .as_str()
                .is_some_and(|r| r.starts_with('-'))
            {
                return ToolResult {
                    tool_call_id: String::new(),
                    content: "'revision' must be a commit, tag or branch, not an option"
                        .to_string(),
                    is_error: true,
                };
            }

            let working_dir = ctx.working_dir.clone();
            crate::blocking::tool(Box::new(move || {
                let mut cmd = Command::new("git");
                cmd.arg("blame");

                if let Some(rev) = args["revision"].as_str() {
                    cmd.arg(rev);
                }

                if let Some(range) =
                    blame_line_args(args["line_start"].as_u64(), args["line_end"].as_u64())
                {
                    cmd.arg("-L").arg(range);
                }

                cmd.arg("--").arg(&file);
                cmd.current_dir(&working_dir);

                let output = match cmd.output() {
                    Ok(o) => o,
                    Err(e) => {
                        return ToolResult {
                            tool_call_id: String::new(),
                            content: format!("Failed to run git blame: {}", e),
                            is_error: true,
                        };
                    }
                };

                if !output.status.success() {
                    return ToolResult {
                        tool_call_id: String::new(),
                        content: String::from_utf8_lossy(&output.stderr).to_string(),
                        is_error: true,
                    };
                }

                let content = blame_stdout(&output.stdout);

                ToolResult {
                    tool_call_id: String::new(),
                    content,
                    is_error: false,
                }
            }))
            .await
        })
    }
}

fn blame_stdout(stdout: &[u8]) -> String {
    let stdout = String::from_utf8_lossy(stdout).to_string();
    if stdout.is_empty() {
        "No blame information available.".to_string()
    } else {
        stdout
    }
}

fn blame_line_args(line_start: Option<u64>, line_end: Option<u64>) -> Option<String> {
    match (line_start, line_end) {
        (Some(start), Some(end)) => Some(format!("{start},{end}")),
        (Some(start), None) => Some(format!("{start},")),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::await_holding_lock)]
#[path = "blame_tests.rs"]
mod tests;
