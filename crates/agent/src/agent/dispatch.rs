//! In-process tool dispatch: background jobs, wait, tool_search, worktree, schedule, swarm, task.

use std::sync::Arc;
use std::time::{Duration, Instant};

use whycodes_core::tool::ToolContext;
use whycodes_core::types::{ToolCall, ToolResult};
use whycodes_session::session::Session;
use whycodes_tools::profile::ToolProfile;

use crate::background::JobStatus;
use crate::events::{EventSink, TurnEvent, emit};
use crate::subagent::{SubagentRunner, SubagentTask};
use crate::tool_policy::*;

fn skip_dispatch() {}

use super::{Agent, persist_agent_artifact, persist_agent_json};

impl Agent {
    /// `bash`/`shell` with `background: true` — return job id immediately.
    pub(crate) fn execute_background_shell(
        &self,
        call: &ToolCall,
        tool_ctx: &ToolContext,
        events: Option<&EventSink>,
    ) -> ToolResult {
        let command = call
            .arguments
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if command.trim().is_empty() {
            return ToolResult {
                tool_call_id: call.id.clone(),
                content: "background shell requires a non-empty `command`".into(),
                is_error: true,
            };
        }
        let label = call
            .arguments
            .get("description")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        // Prefer long-lived sink; fall back to turn events for listener (optional).
        self.wire_background_turn_listener(events);
        match self.background.start_shell(
            &command,
            std::path::PathBuf::from(&tool_ctx.working_dir),
            tool_ctx.sandbox.clone(),
            label,
        ) {
            Ok(id) => {
                emit(
                    &first_event_sink(events, self.event_sink.as_ref()),
                    TurnEvent::Background {
                        id: id.clone(),
                        status: "running".into(),
                        summary: truncate_permission_detail(&command),
                    },
                );
                let mut content = String::from("Background job `");
                content.push_str(&id);
                content.push_str("` started.\nCommand: ");
                content.push_str(&command);
                content.push_str("\nUse tool `bg` with action=wait|read|kill (id=");
                content.push_str(&id);
                content.push_str("); wait blocks until it ends, so do not sleep or poll.");
                ToolResult {
                    tool_call_id: call.id.clone(),
                    content,
                    is_error: false,
                }
            }
            Err(e) => ToolResult {
                tool_call_id: call.id.clone(),
                content: e,
                is_error: true,
            },
        }
    }

    /// Foreground `bash` that auto-detaches after idle unless catastrophic.
    pub(crate) async fn execute_shell_with_auto_background(
        &self,
        call: &ToolCall,
        tool_ctx: &ToolContext,
        events: Option<&EventSink>,
    ) -> ToolResult {
        let command = call
            .arguments
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if command.trim().is_empty() {
            return self
                .tool_executor
                .execute(call, tool_ctx, &self.info.permission)
                .await;
        }
        let assessment =
            whycodes_command_risk::assess(&command, std::path::Path::new(&tool_ctx.working_dir));
        if assessment.level == whycodes_command_risk::RiskLevel::Catastrophic {
            let mut content = String::from("Refused: `");
            content.push_str(&command);
            content.push_str(
                "` is catastrophic and cannot be auto-backgrounded. Run it yourself if you are certain.",
            );
            return ToolResult {
                tool_call_id: call.id.clone(),
                content,
                is_error: true,
            };
        }
        let label = call
            .arguments
            .get("description")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        self.wire_background_turn_listener(events);
        let id = match self.background.start_shell(
            &command,
            std::path::PathBuf::from(&tool_ctx.working_dir),
            tool_ctx.sandbox.clone(),
            label,
        ) {
            Ok(id) => id,
            Err(_start) => {
                return self
                    .tool_executor
                    .execute(call, tool_ctx, &self.info.permission)
                    .await;
            }
        };
        // A `timeout` that ends before the detach point is honoured like a
        // plain `bash`: the model asked for the command to be stopped.
        let timeout = call
            .arguments
            .get("timeout")
            .and_then(|v| v.as_u64())
            .map(|secs| Duration::from_secs(secs.max(1)))
            .filter(|t| *t <= self.bash_auto_background_after);
        let mut guard = KillUnlessReturned {
            registry: &self.background,
            id: &id,
            armed: true,
        };
        let status = self
            .background
            .wait_until_idle(&id, timeout.unwrap_or(self.bash_auto_background_after))
            .await;
        if let Some(t) = timeout
            && status == crate::background::JobStatus::Running
        {
            // The guard kills it on return; the result says why.
            let output = self.background.output(&id).map(|job| job.display());
            return ToolResult {
                tool_call_id: call.id.clone(),
                content: whycodes_tools::shell::timed_out_text(
                    t.as_secs(),
                    &output.unwrap_or_default(),
                ),
                is_error: true,
            };
        }
        guard.armed = false;
        if status == crate::background::JobStatus::Running {
            let tail = self.background.tail(&id, 2_000);
            emit(
                &first_event_sink(events, self.event_sink.as_ref()),
                TurnEvent::Background {
                    id: id.clone(),
                    status: "running".into(),
                    summary: truncate_permission_detail(&command),
                },
            );
            let secs = self.bash_auto_background_after.as_secs().to_string();
            let mut content = String::from("job_id: ");
            content.push_str(&id);
            content.push_str("\nstate: running\nCommand: ");
            content.push_str(&command);
            content.push_str("\nAuto-backgrounded after ");
            content.push_str(&secs);
            content.push_str("s. Use `bg` action=wait|read|kill (id=");
            content.push_str(&id);
            content.push_str("); wait blocks until it ends, so do not sleep or poll.\n");
            content.push_str(&tail);
            return ToolResult {
                tool_call_id: call.id.clone(),
                content,
                is_error: false,
            };
        }
        // Finished in the foreground: shown like a plain `bash` result (whole
        // output, cleaned, no job header), and never injected again.
        self.background.mark_delivered(&id);
        ToolResult {
            tool_call_id: call.id.clone(),
            content: self
                .background
                .output(&id)
                .map(|job| job.display())
                .unwrap_or_default(),
            is_error: status == crate::background::JobStatus::Failed,
        }
    }

    fn wire_background_turn_listener(&self, events: Option<&EventSink>) {
        if self.event_sink.is_some() {
            return;
        }
        match events {
            Some(tx) => self
                .background
                .set_listener(Some(background_turn_listener(tx.clone()))),
            None => skip_dispatch(),
        }
    }

    /// `wait` and `bg` action=wait: block until a background job finishes, a
    /// steering message is pending for `session_id`, or the timeout elapses.
    /// The message is not consumed here; the turn loop drains it at the start
    /// of the next step.
    /// Cancellation drops this future (`execute_tool_calls` races it against
    /// the cancel flag), so nothing here outlives the turn.
    pub(crate) async fn execute_wait_tool(&self, call: &ToolCall, session_id: &str) -> ToolResult {
        let timeout_secs = whycodes_tools::wait::wait_timeout_secs(&call.arguments);
        let job_id = whycodes_tools::wait::wait_job_id(&call.arguments);
        let jobs = self.background.list();
        if let Some(id) = job_id
            && !jobs.iter().any(|j| j.id == id)
        {
            return ToolResult {
                tool_call_id: call.id.clone(),
                content: format!("unknown background job `{id}`"),
                is_error: true,
            };
        }
        // Jobs that had already finished when the wait began are not news;
        // a job named by `job_id` is reported even when it finished earlier.
        let seen_finished: Vec<String> = match job_id {
            Some(_) => Vec::new(),
            None => jobs
                .iter()
                .filter(|j| j.status != JobStatus::Running)
                .map(|j| j.id.clone())
                .collect(),
        };
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            if self.steer.has_pending(session_id) {
                return wait_result(
                    call,
                    "A message from the user is pending for this session. End this step: it is delivered before your next request."
                        .into(),
                );
            }
            let finished = self.background.list().into_iter().find(|j| {
                j.status != JobStatus::Running
                    && job_id.is_none_or(|id| j.id == id)
                    && !seen_finished.contains(&j.id)
            });
            if let Some(job) = finished {
                // Reported here; do not inject the same completion next step.
                self.background.mark_delivered(&job.id);
                return wait_result(
                    call,
                    format!(
                        "Background job `{}` finished ({}{}).
{}",
                        job.id,
                        job.status.as_str(),
                        optional_exit_suffix(job.exit_code),
                        self.background.tail(&job.id, 8_000)
                    ),
                );
            }
            if job_id.is_none() && self.background.running_count() == 0 {
                return wait_result(
                    call,
                    "Nothing to wait for: no background job is running.".into(),
                );
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let mut content = format!("Nothing happened in {timeout_secs} s.");
                if let Some(id) = job_id {
                    // Saves the `bg read` that would follow.
                    content.push('\n');
                    content.push_str(&self.background.tail(id, 2_000));
                }
                return wait_result(call, content);
            }
            // Wakes on a job finishing; the poll still catches steering.
            self.background
                .changed_within(remaining.min(WAIT_POLL))
                .await;
        }
    }

    pub(crate) fn execute_bg_tool(&self, call: &ToolCall) -> ToolResult {
        let action = call
            .arguments
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("list");
        match action {
            "list" => {
                let jobs = self.background.list();
                if jobs.is_empty() {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: "No background jobs.".into(),
                        is_error: false,
                    };
                }
                let mut lines = vec![format!(
                    "Background jobs ({} running):",
                    self.background.running_count()
                )];
                for j in jobs {
                    lines.push(format!(
                        "- {} [{}] {:.1}s · {}{}",
                        j.id,
                        j.status.as_str(),
                        j.elapsed.as_secs_f64(),
                        j.label,
                        optional_exit_suffix(j.exit_code)
                    ));
                }
                ToolResult {
                    tool_call_id: call.id.clone(),
                    content: lines.join("\n"),
                    is_error: false,
                }
            }
            "read" => {
                let id = call
                    .arguments
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if id.is_empty() {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: "bg read requires `id`".into(),
                        is_error: true,
                    };
                }
                let max = call
                    .arguments
                    .get("max_chars")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(8_000) as usize;
                match self.background.read(id, max) {
                    Ok(s) => ToolResult {
                        tool_call_id: call.id.clone(),
                        content: s,
                        is_error: false,
                    },
                    Err(e) => ToolResult {
                        tool_call_id: call.id.clone(),
                        content: e,
                        is_error: true,
                    },
                }
            }
            "kill" => {
                let id = call
                    .arguments
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if id.is_empty() {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: "bg kill requires `id`".into(),
                        is_error: true,
                    };
                }
                match self.background.kill(id) {
                    Ok(s) => ToolResult {
                        tool_call_id: call.id.clone(),
                        content: s,
                        is_error: false,
                    },
                    Err(e) => ToolResult {
                        tool_call_id: call.id.clone(),
                        content: e,
                        is_error: true,
                    },
                }
            }
            other => ToolResult {
                tool_call_id: call.id.clone(),
                content: format!("unknown bg action `{other}` (list|wait|read|kill)"),
                is_error: true,
            },
        }
    }

    /// `read mcp://…` is answered here: the MCP clients live on the agent,
    /// not in the tool executor.
    pub(crate) async fn execute_mcp_read(&self, call: &ToolCall, rest: &str) -> ToolResult {
        let (content, is_error) =
            match crate::mcp_content::read_mcp_url(&self.mcp_servers, rest).await {
                Ok(text) => (text, false),
                Err(e) => (e, true),
            };
        ToolResult {
            tool_call_id: call.id.clone(),
            content,
            is_error,
        }
    }

    pub(crate) fn execute_tool_search(&self, call: &ToolCall) -> ToolResult {
        let action = call
            .arguments
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("search");
        let query = call
            .arguments
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let max = call
            .arguments
            .get("max_results")
            .and_then(|v| v.as_u64())
            .unwrap_or(8)
            .clamp(1, 40) as usize;

        let catalog = self.tool_executor.deferred_catalog(&self.info.permission);
        let activated = self.activated_tools_snapshot();

        match action {
            "list" => {
                let mut lines = vec![format!(
                    "Activated ({}): {}",
                    activated.len(),
                    if activated.is_empty() {
                        "(none)".into()
                    } else {
                        activated.join(", ")
                    }
                )];
                lines.push(format!("Deferred catalogue ({}):", catalog.len()));
                for (name, desc) in catalog.iter().take(40) {
                    let active = if names_contain(&activated, name) {
                        " [on]"
                    } else {
                        ""
                    };
                    let short: String = desc.chars().take(72).collect();
                    lines.push(format!("- {name}{active} — {short}"));
                }
                if catalog.len() > 40 {
                    lines.push(format!("…and {} more", catalog.len() - 40));
                }
                ToolResult {
                    tool_call_id: call.id.clone(),
                    content: lines.join("\n"),
                    is_error: false,
                }
            }
            "select" => {
                if query.is_empty() {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: "tool_search select requires `query` (tool name or comma list)"
                            .into(),
                        is_error: true,
                    };
                }
                let names = split_nonempty(&query);
                let mut added = Vec::new();
                let mut missing = Vec::new();
                let mut guard = super::recover_lock(&self.activated_tools);
                for name in names {
                    if self.tool_executor.get(&name).is_some() {
                        if !ToolProfile::Core.includes(&name) {
                            guard.insert(name.clone());
                        }
                        added.push(name);
                    } else {
                        missing.push(name);
                    }
                }
                drop(guard);
                let mut content = format!(
                    "Activated for this session: {}\nThey appear on the next LLM step.",
                    if added.is_empty() {
                        "(none)".into()
                    } else {
                        added.join(", ")
                    }
                );
                if !missing.is_empty() {
                    content.push_str(&format!("\nUnknown: {}", missing.join(", ")));
                }
                ToolResult {
                    tool_call_id: call.id.clone(),
                    content,
                    is_error: !missing.is_empty() && added.is_empty(),
                }
            }
            _ => {
                if query.is_empty() {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: "tool_search search requires `query` keywords".into(),
                        is_error: true,
                    };
                }
                let q = query.to_ascii_lowercase();
                let terms: Vec<&str> = q.split_whitespace().collect();
                let mut scored: Vec<(i32, &str, &str)> = catalog
                    .iter()
                    .filter_map(|(name, desc)| {
                        let hay = format!("{name} {desc}").to_ascii_lowercase();
                        let mut score = 0i32;
                        for t in &terms {
                            if name.to_ascii_lowercase() == *t {
                                score += 10;
                            } else if name.to_ascii_lowercase().contains(t) {
                                score += 5;
                            } else if hay.contains(t) {
                                score += 2;
                            }
                        }
                        if score > 0 {
                            Some((score, name.as_str(), desc.as_str()))
                        } else {
                            None
                        }
                    })
                    .collect();
                scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
                scored.truncate(max);
                if scored.is_empty() {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: format!(
                            "No deferred tools match `{query}`. Try action=list for the catalogue."
                        ),
                        is_error: false,
                    };
                }
                let mut lines = vec![format!(
                    "Matches for `{query}` (select with action=select query=<name>):"
                )];
                for (_, name, desc) in scored {
                    let short: String = desc.chars().take(80).collect();
                    lines.push(format!("- {name} — {short}"));
                }
                ToolResult {
                    tool_call_id: call.id.clone(),
                    content: lines.join("\n"),
                    is_error: false,
                }
            }
        }
    }

    pub(crate) fn execute_worktree_tool(&self, call: &ToolCall, session: &Session) -> ToolResult {
        let action = call
            .arguments
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let name = call
            .arguments
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();

        let root = crate::swarm_worktree::git_toplevel(&session.project_path)
            .unwrap_or_else(|| session.project_path.clone());
        let base = whycodes_core::project_dir(&root).join("worktrees");

        match action {
            "list" => {
                let mut lines = vec![format!("Worktrees under {}", base.display())];
                match self.cwd_override_path() {
                    Some(cwd) => lines.push(format!("Active cwd override: {}", cwd.display())),
                    None => skip_dispatch(),
                }
                match std::fs::read_dir(&base) {
                    Ok(rd) => {
                        let mut names: Vec<_> = rd
                            .flatten()
                            .filter(|e| e.path().is_dir())
                            .map(|e| e.file_name().to_string_lossy().to_string())
                            .collect();
                        names.sort();
                        if names.is_empty() {
                            lines.push("(none)".into());
                        } else {
                            for n in names {
                                lines.push(format!("- {n}"));
                            }
                        }
                    }
                    Err(_read_dir) => lines.push("(directory missing — create one first)".into()),
                }
                ToolResult {
                    tool_call_id: call.id.clone(),
                    content: lines.join("\n"),
                    is_error: false,
                }
            }
            "create" => {
                if name.is_empty() || !is_safe_worktree_name(name) {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: "worktree create needs a safe `name` (alnum, -, _)".into(),
                        is_error: true,
                    };
                }
                if !crate::swarm_worktree::is_git_repo(&root) {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: "not a git repository".into(),
                        is_error: true,
                    };
                }
                let dest = base.join(name);
                match crate::swarm_worktree::create_worktree(&root, &dest, name) {
                    Ok(wt) => ToolResult {
                        tool_call_id: call.id.clone(),
                        content: format!(
                            "Created worktree `{name}` at {}\nbase HEAD {}\nUse action=enter name={name} to switch tool cwd.",
                            wt.path.display(),
                            wt.base_head
                        ),
                        is_error: false,
                    },
                    Err(e) => ToolResult {
                        tool_call_id: call.id.clone(),
                        content: e,
                        is_error: true,
                    },
                }
            }
            "remove" => {
                if name.is_empty() || !is_safe_worktree_name(name) {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: "worktree remove needs a safe `name`".into(),
                        is_error: true,
                    };
                }
                let dest = base.join(name);
                clear_cwd_if_under(&self.cwd_override, &dest);
                let wt = crate::swarm_worktree::SwarmWorktree {
                    path: dest,
                    repo_root: root,
                    base_head: String::new(),
                    worker_id: name.to_string(),
                };
                match crate::swarm_worktree::remove_worktree(&wt) {
                    Ok(()) => ToolResult {
                        tool_call_id: call.id.clone(),
                        content: format!("Removed worktree `{name}`"),
                        is_error: false,
                    },
                    Err(e) => ToolResult {
                        tool_call_id: call.id.clone(),
                        content: e,
                        is_error: true,
                    },
                }
            }
            "enter" => {
                if name.is_empty() || !is_safe_worktree_name(name) {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: "worktree enter needs a safe `name`".into(),
                        is_error: true,
                    };
                }
                let dest = base.join(name);
                if !dest.is_dir() {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: format!(
                            "worktree `{name}` not found — create it first ({})",
                            dest.display()
                        ),
                        is_error: true,
                    };
                }
                *super::recover_lock(&self.cwd_override) = Some(dest.clone());
                ToolResult {
                    tool_call_id: call.id.clone(),
                    content: format!(
                        "Tool cwd → {}\nUse action=exit to restore project root.",
                        dest.display()
                    ),
                    is_error: false,
                }
            }
            "exit" => {
                let prev = super::recover_lock(&self.cwd_override).take();
                ToolResult {
                    tool_call_id: call.id.clone(),
                    content: match prev {
                        Some(p) => {
                            format!("Restored tool cwd to project root (was {})", p.display())
                        }
                        None => "No worktree cwd override was active.".into(),
                    },
                    is_error: false,
                }
            }
            other => ToolResult {
                tool_call_id: call.id.clone(),
                content: format!(
                    "unknown worktree action `{other}` (create|list|remove|enter|exit)"
                ),
                is_error: true,
            },
        }
    }

    /// Delay then either start a background shell or enqueue a user prompt.
    pub(crate) async fn execute_schedule_tool(
        &self,
        call: &ToolCall,
        tool_ctx: &ToolContext,
        events: Option<&EventSink>,
    ) -> ToolResult {
        let after_secs = call
            .arguments
            .get("after_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .min(86_400);
        let command = call
            .arguments
            .get("command")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let goal = call
            .arguments
            .get("goal")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        if command.is_none() && goal.is_none() {
            return ToolResult {
                tool_call_id: call.id.clone(),
                content: "schedule requires `command` and/or `goal`".into(),
                is_error: true,
            };
        }

        let background = self.background.clone();
        let sandbox = tool_ctx.sandbox.clone();
        let cwd = std::path::PathBuf::from(&tool_ctx.working_dir);
        let sink = first_event_sink(events, self.event_sink.as_ref());
        let label = call
            .arguments
            .get("description")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        tokio::spawn(async move {
            if after_secs > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(after_secs)).await;
            }
            if let Some(cmd) = command {
                match background.start_shell(&cmd, cwd, sandbox, label) {
                    Ok(id) => {
                        if let Some(tx) = &sink {
                            send_or_debug(
                                tx,
                                TurnEvent::Background {
                                    id: id.clone(),
                                    status: "running".into(),
                                    summary: format!("scheduled: {cmd}"),
                                },
                                "scheduled background event dropped (listener closed)",
                            );
                        }
                    }
                    Err(e) => {
                        if let Some(tx) = &sink {
                            send_or_debug(
                                tx,
                                TurnEvent::Background {
                                    id: "schedule".into(),
                                    status: "failed".into(),
                                    summary: e,
                                },
                                "scheduled background failure dropped (listener closed)",
                            );
                        }
                    }
                }
            }
            match (&goal, &sink) {
                (Some(g), Some(tx)) => send_or_debug(
                    tx,
                    TurnEvent::EnqueuePrompt { text: g.clone() },
                    "scheduled prompt dropped (listener closed)",
                ),
                _ => skip_dispatch(),
            }
        });

        let mut parts = vec![format!("Scheduled in {after_secs}s")];
        match call.arguments.get("command").and_then(|v| v.as_str()) {
            Some(c) => parts.push(format!("shell: {c}")),
            None => skip_dispatch(),
        }
        match call.arguments.get("goal").and_then(|v| v.as_str()) {
            Some(g) => parts.push(format!("prompt queue: {g}")),
            None => skip_dispatch(),
        }
        ToolResult {
            tool_call_id: call.id.clone(),
            content: parts.join("\n"),
            is_error: false,
        }
    }

    /// Execute the `swarm` tool: parallel subagents + file-claim / worktree isolation.
    pub(crate) async fn execute_swarm_tool(
        &self,
        call: &ToolCall,
        session: &Session,
        provider_name: &str,
        model: &str,
        api_key: &str,
        events: Option<&EventSink>,
    ) -> whycodes_core::types::ToolResult {
        use std::time::Instant;
        use tokio::sync::Semaphore;
        use whycodes_core::types::{AgentInfo, AgentMode, PermissionSet, ToolResult};
        use whycodes_core::{ClaimResult, FileClaimRegistry};

        if !self.swarm_enabled {
            return ToolResult {
                tool_call_id: call.id.clone(),
                content: "swarm is disabled (`[swarm] enabled = false` in config).".into(),
                is_error: true,
            };
        }

        let specs = match crate::swarm::parse_swarm_tasks(&call.arguments) {
            Ok(s) => s,
            Err(e) => {
                return ToolResult {
                    tool_call_id: call.id.clone(),
                    content: e,
                    is_error: true,
                };
            }
        };

        let defined = crate::custom_agents::load(&session.project_path);
        let mut customs: std::collections::HashMap<String, crate::custom_agents::CustomAgent> =
            std::collections::HashMap::new();
        for spec in &specs {
            match crate::custom_agents::resolve(&spec.subagent_type, &defined) {
                Ok(Some(c)) => {
                    customs.insert(c.name.clone(), c);
                }
                Ok(None) => skip_dispatch(),
                Err(e) => {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: e,
                        is_error: true,
                    };
                }
            }
        }

        let max_from_args = call
            .arguments
            .get("max_concurrent")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize);
        let max_concurrent = max_from_args
            .unwrap_or(self.swarm_max_agents)
            .clamp(1, crate::swarm::SWARM_HARD_MAX_AGENTS)
            .min(specs.len())
            .max(1);

        // Worktrees when configured and project is a git repo; else same-checkout + claims.
        let repo_root = crate::swarm_worktree::git_toplevel(&session.project_path)
            .unwrap_or_else(|| session.project_path.clone());
        let use_worktrees =
            self.swarm_worktrees && crate::swarm_worktree::is_git_repo(&session.project_path);
        let run_id = format!(
            "{}-{}",
            session.id.chars().take(8).collect::<String>(),
            chrono::Utc::now().format("%H%M%S")
        );
        let swarm_run_dir = crate::swarm_worktree::run_dir(&repo_root, &run_id);

        let claims = FileClaimRegistry::new();
        let hub = whycodes_core::SwarmHub::new();
        hub.ensure("parent");
        if let Some(tx) = events {
            let tx_c = tx.clone();
            claims.set_listener(Some(std::sync::Arc::new(move |ev| {
                if let Err(e) = tx_c.send(TurnEvent::FileConflict {
                    path: ev.path,
                    claimant: ev.claimant_label,
                    owner: ev.owner_label,
                }) {
                    let error = e.to_string();
                    tracing::debug!(error = %error, "swarm conflict event dropped");
                }
            })));
            let tx_s = tx.clone();
            claims.set_stale_listener(Some(std::sync::Arc::new(move |ev| {
                send_or_debug(
                    &tx_s,
                    TurnEvent::FileStale {
                        path: ev.path,
                        reader: ev.reader_id,
                        writer: ev.writer_label,
                    },
                    "swarm stale event dropped",
                );
            })));
            let tx_m = tx.clone();
            hub.set_listener(Some(std::sync::Arc::new(move |msg| {
                send_or_debug(
                    &tx_m,
                    TurnEvent::SwarmMessage {
                        from: msg.from,
                        to: msg.to,
                        text: msg.text,
                    },
                    "swarm message event dropped",
                );
            })));
        }

        let wall_t0 = Instant::now();
        let total = specs.len();
        let mode_label = if use_worktrees {
            "worktrees"
        } else if self.swarm_worktrees {
            "same-checkout (not a git repo)"
        } else {
            "same-checkout (worktrees off)"
        };
        emit(
            &events.cloned(),
            TurnEvent::SwarmStatus {
                active: 0,
                total,
                message: format!(
                    "Starting swarm: {total} workers, {mode_label}, max {max_concurrent} concurrent…"
                ),
            },
        );

        // Pre-claim optional paths (logical ownership for merge / same-checkout).
        for (i, spec) in specs.iter().enumerate() {
            let worker_id = format!("worker-{i}");
            let label = format!("{worker_id}/{}", spec.subagent_type);
            for rel in &spec.paths {
                let full = if std::path::Path::new(rel).is_absolute() {
                    std::path::PathBuf::from(rel)
                } else {
                    // Claim against main checkout paths so ownership is shared across worktrees.
                    session.project_path.join(rel)
                };
                match claims.try_claim(&worker_id, &label, &full) {
                    ClaimResult::Acquired | ClaimResult::Held => skip_dispatch(),
                    ClaimResult::Conflict {
                        owner_label,
                        owner_id: _,
                    } => {
                        if let Some(tx) = events {
                            send_or_debug(
                                tx,
                                TurnEvent::FileConflict {
                                    path: full.display().to_string(),
                                    claimant: label.clone(),
                                    owner: owner_label.clone(),
                                },
                                "pre-claim conflict event dropped (listener closed)",
                            );
                        }
                        return ToolResult {
                            tool_call_id: call.id.clone(),
                            content: format!(
                                "Pre-claim conflict: `{rel}` for {label} is already claimed by `{owner_label}`. \
                                 Give each worker disjoint `paths`."
                            ),
                            is_error: true,
                        };
                    }
                }
            }
        }

        let sem = std::sync::Arc::new(Semaphore::new(max_concurrent));
        let session_route = (provider_name.to_string(), model.to_string());
        let (worker_provider, worker_model) =
            crate::routing::resolve_worker_model(provider_name, model, self.model_smol.as_deref());
        let provider_name: std::sync::Arc<str> = worker_provider.into();
        let model: std::sync::Arc<str> = worker_model.into();
        let api_key: std::sync::Arc<str> = api_key.into();
        let project_path = session.project_path.clone();
        let registry = Arc::clone(&self.provider_registry);
        let executor = Arc::clone(&self.tool_executor);
        let sandbox = self.sandbox.clone();
        let network = self.network.clone();
        let memory = self.memory.clone();
        let parent_permission = self.info.permission.clone();
        let agents_md_path = session.project_path.clone();
        let repo_root_arc = repo_root.clone();
        let swarm_run_dir = swarm_run_dir.clone();
        let file_index = self.file_index.clone();
        let panel = self.panel_sink();
        let hub = hub.clone();
        let steer = self.steer.clone();
        let cancels = self.worker_cancels.clone();
        let question_prompter = Arc::clone(&self.question_prompter);
        let approval_mode = self.approval_mode;
        let risk_threshold = self.risk_threshold;
        let secrets = self.secrets.clone();
        let hooks = self.hooks.clone();
        let overlays = self.system_prompt_overlays.clone();

        let mut handles = Vec::with_capacity(specs.len());

        for (i, spec) in specs.into_iter().enumerate() {
            let worker_id = format!("worker-{i}");
            let label = format!("{worker_id}/{}", spec.subagent_type);
            let permit = Arc::clone(&sem);
            let custom = customs.get(&spec.subagent_type).cloned();
            let (pn, m, handoff): (Arc<str>, Arc<str>, _) = match &custom {
                Some(c) => {
                    let ((p, m), handoff) = c.prewalk_route(
                        &session_route.0,
                        &session_route.1,
                        (provider_name.to_string(), model.to_string()),
                    );
                    (p.into(), m.into(), handoff)
                }
                None => (Arc::clone(&provider_name), Arc::clone(&model), None),
            };
            let ak = Arc::clone(&api_key);
            let claims = claims.clone();
            let registry = Arc::clone(&registry);
            let executor = Arc::clone(&executor);
            let sandbox = sandbox.clone();
            let network = network.clone();
            let memory = memory.clone();
            let parent_permission = parent_permission.clone();
            let project_path = project_path.clone();
            let agents_md_path = agents_md_path.clone();
            let events_tx = events.cloned();
            let repo_root = repo_root_arc.clone();
            let swarm_run_dir = swarm_run_dir.clone();
            let file_index = file_index.clone();
            let panel = panel.clone();
            let hub = hub.clone();
            let steer = steer.clone();
            let cancels = cancels.clone();
            let question_prompter = Arc::clone(&question_prompter);
            let hooks = hooks.clone();
            let secrets = secrets.clone();
            let overlays = overlays.clone();
            hub.ensure(&worker_id);

            handles.push(tokio::spawn(async move {
                // The semaphore lives for this swarm run; it is never closed.
                let _guard = permit.acquire().await;
                match &events_tx {
                    Some(tx) => send_or_debug(
                        tx,
                        TurnEvent::SwarmStatus {
                            active: 0,
                            total,
                            message: format!("Swarm {label}: running…"),
                        },
                        "swarm status event dropped (listener closed)",
                    ),
                    None => skip_dispatch(),
                }

                // Optional isolated checkout.
                let mut worktree = None;
                let worker_cwd = if use_worktrees {
                    let dest = swarm_run_dir.join(&worker_id);
                    match crate::swarm_worktree::create_worktree(&repo_root, &dest, &worker_id) {
                        Ok(wt) => {
                            let path = wt.path.clone();
                            worktree = Some(wt);
                            path
                        }
                        Err(e) => {
                            return (
                                worker_id,
                                spec.subagent_type,
                                spec.goal,
                                false,
                                0.0,
                                format!("Failed to create git worktree: {e}"),
                                whycodes_core::types::Usage::default(),
                                None,
                                project_path,
                                events_tx,
                                label,
                            );
                        }
                    }
                } else {
                    project_path.clone()
                };

                let (permission, system_prompt) = match (&custom, spec.subagent_type.as_str()) {
                    (Some(c), _) => {
                        let mut perm = c.permission(
                            &parent_permission,
                            &["todowrite", "todo", "todoread", "task", "swarm"],
                        );
                        if let Some(allowed) = perm.allowed_tools.as_mut() {
                            push_unique(allowed, "swarm_msg");
                        }
                        (
                            perm,
                            Agent::with_prompt_overlays(
                                &c.prompt,
                                &overlays,
                                pn.as_ref(),
                                m.as_ref(),
                            ),
                        )
                    }
                    (None, "explore" | "scout") => (
                        PermissionSet {
                            allowed_tools: Some(vec![
                                "read".into(),
                                "grep".into(),
                                "glob".into(),
                                "list".into(),
                                "repomap".into(),
                                "webfetch".into(),
                                "websearch".into(),
                                "lsp".into(),
                                "swarm_msg".into(),
                            ]),
                            denied_tools: Some(vec![
                                "write".into(),
                                "edit".into(),
                                "shell".into(),
                                "bash".into(),
                                "apply_patch".into(),
                                "todowrite".into(),
                                "todo".into(),
                                "task".into(),
                                "swarm".into(),
                            ]),
                            allow_file_writes: false,
                            allow_network: true,
                            allow_shell: false,
                            allowed_paths: None,
                            rules: Default::default(),
                        },
                        Agent::with_prompt_overlays(
                            &Agent::system_prompt_for(&spec.subagent_type),
                            &overlays,
                            pn.as_ref(),
                            m.as_ref(),
                        ),
                    ),
                    (None, _) => {
                        let mut perm = parent_permission;
                        let mut denied = perm.denied_tools.unwrap_or_default();
                        for t in ["todowrite", "todo", "todoread", "task", "swarm"] {
                            push_unique(&mut denied, t);
                        }
                        perm.denied_tools = Some(denied);
                        (
                            perm,
                            Agent::with_prompt_overlays(
                                &Agent::system_prompt_for("general"),
                                &overlays,
                                pn.as_ref(),
                                m.as_ref(),
                            ),
                        )
                    }
                };

                let isolation_note = if worktree.is_some() {
                    "\n\nYou are running in an isolated git worktree. Edit freely; \
                     changes merge back into the main checkout when you finish. \
                     Prefer staying within your assigned paths."
                        .to_string()
                } else {
                    "\n\nYou share the main checkout with sibling workers. \
                     File claims block double-writes. Use `swarm_msg` to tell \
                     siblings what you changed. A `read` of a file another \
                     worker wrote will be marked stale."
                        .to_string()
                };
                let claim_note = if spec.paths.is_empty() {
                    String::new()
                } else {
                    format!(
                        "\n\nYou own these paths exclusively for this swarm run: {}.\
                         \nDo not edit other workers' files.",
                        spec.paths.join(", ")
                    )
                };
                let context = {
                    let extra = format!("{isolation_note}{claim_note}");
                    match spec.context {
                        Some(c) => Some(format!("{c}{extra}")),
                        None => Some(extra.trim().to_string()),
                    }
                };

                let info = AgentInfo {
                    name: spec.subagent_type.clone(),
                    description: format!("Swarm worker {worker_id}"),
                    mode: AgentMode::Subagent,
                    permission,
                    model: None,
                    // Instructions come from the project; the working
                    // directory is the worker's own (its worktree).
                    system_prompt: Some(Agent::with_agents_md_in(
                        &system_prompt,
                        &agents_md_path,
                        &worker_cwd,
                    )),
                    temperature: None,
                    top_p: None,
                };

                let task = SubagentTask {
                    goal: spec.goal.clone(),
                    context,
                    tools: None,
                    max_turns: spec.max_turns,
                    output_schema: custom.as_ref().and_then(|c| c.output.clone()),
                };

                // File claims apply in same-checkout mode; with worktrees,
                // physical isolation holds during the run and merge does 3-way.
                let mut runner =
                    SubagentRunner::new(registry, executor, info, worker_cwd, sandbox, network)
                        .with_memory(memory)
                        .with_memory_project(project_path.clone())
                        // The parent's index covers the main checkout and
                        // never sees a worktree's edits; tools walk instead.
                        .with_file_index(if use_worktrees {
                            None
                        } else {
                            file_index.clone()
                        })
                        .with_panel(panel.clone())
                        .with_swarm_hub(Some(hub.clone()))
                        .with_steer(steer.clone(), worker_id.clone())
                        .with_cancel(cancels, worker_id.clone())
                        .with_progress(
                            events_tx.clone(),
                            worker_id.clone(),
                            spec.subagent_type.clone(),
                            spec.goal.clone(),
                        )
                        .with_identity(worker_id.clone(), label.clone())
                        .with_question_prompter(question_prompter)
                        .with_approval_mode(approval_mode)
                        .with_risk_threshold(risk_threshold)
                        .with_redactor(secrets)
                        .with_hooks(hooks)
                        .with_prewalk(handoff);
                if !use_worktrees {
                    runner =
                        runner.with_file_claims(claims.clone(), worker_id.clone(), label.clone());
                }

                let t0 = Instant::now();
                match &events_tx {
                    Some(tx) => match tx.send(TurnEvent::Subagent {
                        id: worker_id.clone(),
                        kind: spec.subagent_type.clone(),
                        description: spec.goal.clone(),
                        status: "running".into(),
                        activity: "Thinking".into(),
                        elapsed_ms: 0,
                        output: String::new(),
                        tokens: 0,
                    }) {
                        Ok(()) => skip_dispatch(),
                        Err(e) => {
                            let error = e.to_string();
                            tracing::debug!(error = %error, "subagent running event dropped");
                        }
                    },
                    None => skip_dispatch(),
                }
                let result = runner.run(task, &pn, &m, &ak).await;
                let secs = t0.elapsed().as_secs_f64();
                claims.release_agent(&worker_id);

                let status = worker_status(&result);
                if result.success {
                    persist_structured(&project_path, &worker_id, &result);
                }
                let note = structured_note(&worker_id, &result);
                let (success, body, worker_usage) = (
                    result.success,
                    format!("{}{note}", result.output),
                    result.usage,
                );
                match &events_tx {
                    Some(tx) => match tx.send(TurnEvent::Subagent {
                        id: worker_id.clone(),
                        kind: spec.subagent_type.clone(),
                        description: spec.goal.clone(),
                        status: status.into(),
                        activity: String::new(),
                        elapsed_ms: (secs * 1000.0) as u64,
                        output: body.clone(),
                        tokens: worker_usage.input_tokens + worker_usage.output_tokens,
                    }) {
                        Ok(()) => skip_dispatch(),
                        Err(e) => {
                            let error = e.to_string();
                            tracing::debug!(error = %error, "subagent finished event dropped");
                        }
                    },
                    None => skip_dispatch(),
                }

                (
                    worker_id,
                    spec.subagent_type,
                    spec.goal,
                    success,
                    secs,
                    body,
                    worker_usage,
                    worktree,
                    project_path,
                    events_tx,
                    label,
                )
            }));
        }

        let mut sections = Vec::with_capacity(handles.len());
        let mut ok = 0usize;
        let mut merge_conflicts = 0usize;
        for handle in handles {
            match handle.await {
                Ok((
                    worker_id,
                    kind,
                    goal,
                    mut success,
                    secs,
                    mut body,
                    worker_usage,
                    worktree,
                    project_path,
                    events_tx,
                    label,
                )) => {
                    fold_pending_usage(&self.subagent_usage_pending, &worker_usage);
                    fold_pending_cost(
                        &self.subagent_cost_pending,
                        &worker_usage,
                        self.step_cost(&provider_name, &model, &worker_usage),
                    );
                    match worktree {
                        Some(wt) => {
                            let merge = crate::swarm_worktree::merge_into_main(&wt, &project_path);
                            for c in &merge.conflicts {
                                if let Some(tx) = &events_tx {
                                    send_or_debug(
                                        tx,
                                        TurnEvent::FileConflict {
                                            path: c.path.clone(),
                                            claimant: label.clone(),
                                            owner: "main".into(),
                                        },
                                        "merge conflict event dropped (listener closed)",
                                    );
                                }
                            }
                            if !merge.conflicts.is_empty() {
                                success = false;
                            }
                            let merge_txt = crate::swarm_worktree::format_merge_report(&merge);
                            if !merge_txt.is_empty() {
                                body = format!("{body}\n\n{merge_txt}");
                            }
                            body = append_cleanup_warning(
                                body,
                                crate::swarm_worktree::remove_worktree(&wt),
                            );
                        }
                        None => skip_dispatch(),
                    }

                    if success {
                        ok += 1;
                    }
                    if body.contains("**Merge conflicts:**") {
                        merge_conflicts += 1;
                    }
                    sections.push(crate::swarm::format_worker_report(
                        &worker_id, &kind, success, secs, &goal, &body,
                    ));
                }
                Err(e) => {
                    sections.push(format!("### worker join error\n\n{e}\n"));
                }
            }
        }

        claims.clear();
        // Best-effort prune empty swarm run dir.
        if let Err(e) = std::fs::remove_dir_all(&swarm_run_dir) {
            tracing::debug!(error = %e, path = %swarm_run_dir.display(), "swarm run dir remove skipped");
        }

        let wall = wall_t0.elapsed().as_secs_f64();
        emit(
            &events.cloned(),
            TurnEvent::SwarmStatus {
                active: 0,
                total,
                message: format!(
                    "Swarm done: {ok}/{total} ok in {wall:.1}s ({mode_label}{})",
                    if merge_conflicts > 0 {
                        format!(", {merge_conflicts} merge conflict(s)")
                    } else {
                        String::new()
                    }
                ),
            },
        );

        let mut report = crate::swarm::format_swarm_header(total, ok, wall);
        report.push_str(&format!("\n_isolation: {mode_label}_\n\n"));
        report.push_str(&sections.join("\n"));
        // The parent is blocked on this call, so mail addressed to it is
        // delivered here rather than lost.
        report.push_str(&crate::swarm::format_parent_inbox(&hub.drain("parent")));

        ToolResult {
            tool_call_id: call.id.clone(),
            content: report,
            is_error: ok == 0,
        }
    }

    /// Execute the `task` tool by spawning a real subagent.
    pub(crate) async fn execute_task_tool(
        &self,
        call: &ToolCall,
        session: &Session,
        provider_name: &str,
        model: &str,
        api_key: &str,
        events: Option<&EventSink>,
    ) -> whycodes_core::types::ToolResult {
        use whycodes_core::types::{AgentMode, PermissionSet, ToolResult};

        let goal = call
            .arguments
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if goal.is_empty() {
            return ToolResult {
                tool_call_id: call.id.clone(),
                content: "task requires a non-empty `goal`".to_string(),
                is_error: true,
            };
        }

        let context = call
            .arguments
            .get("context")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let subagent_type = call
            .arguments
            .get("subagent_type")
            .and_then(|v| v.as_str())
            .unwrap_or("general");
        let max_turns = call
            .arguments
            .get("max_turns")
            .and_then(|v| v.as_u64())
            .unwrap_or(15) as usize;

        let custom = match crate::custom_agents::resolve(
            subagent_type,
            &crate::custom_agents::load(&session.project_path),
        ) {
            Ok(c) => c,
            Err(e) => {
                return ToolResult {
                    tool_call_id: call.id.clone(),
                    content: e,
                    is_error: true,
                };
            }
        };

        let output_schema =
            match crate::structured_output::from_arg(call.arguments.get("output_schema")) {
                Ok(Some(schema)) => Some(schema),
                Ok(None) => custom.as_ref().and_then(|c| c.output.clone()),
                Err(e) => {
                    return ToolResult {
                        tool_call_id: call.id.clone(),
                        content: format!("task `output_schema`: {e}"),
                        is_error: true,
                    };
                }
            };

        // Permission profile per subagent type
        let worker =
            crate::routing::resolve_worker_model(provider_name, model, self.model_smol.as_deref());
        let ((worker_provider, worker_model), handoff) = match &custom {
            Some(c) => c.prewalk_route(provider_name, model, worker),
            None => (worker, None),
        };
        let (permission, system_prompt) = match (&custom, subagent_type) {
            (Some(c), _) => (
                c.permission(
                    &self.info.permission,
                    &["todowrite", "todo", "todoread", "swarm"],
                ),
                Self::with_prompt_overlays(
                    &c.prompt,
                    &self.system_prompt_overlays,
                    &worker_provider,
                    &worker_model,
                ),
            ),
            (None, "explore" | "scout") => (
                PermissionSet {
                    allowed_tools: Some(vec![
                        "read".into(),
                        "grep".into(),
                        "glob".into(),
                        "list".into(),
                        "repomap".into(),
                        "webfetch".into(),
                        "websearch".into(),
                        "lsp".into(),
                    ]),
                    denied_tools: Some(vec![
                        "write".into(),
                        "edit".into(),
                        "shell".into(),
                        "bash".into(),
                        "apply_patch".into(),
                        "todowrite".into(),
                        "todo".into(),
                        "swarm".into(),
                    ]),
                    allow_file_writes: false,
                    allow_network: true,
                    allow_shell: false,
                    allowed_paths: None,
                    rules: Default::default(),
                },
                Self::with_prompt_overlays(
                    &Self::system_prompt_for(subagent_type),
                    &self.system_prompt_overlays,
                    &worker_provider,
                    &worker_model,
                ),
            ),
            (None, _) => {
                // general: full tools except todo / nested swarm (default + safety)
                let mut perm = self.info.permission.clone();
                let mut denied = perm.denied_tools.unwrap_or_default();
                for t in ["todowrite", "todo", "todoread", "swarm"] {
                    push_unique(&mut denied, t);
                }
                perm.denied_tools = Some(denied);
                (
                    perm,
                    Self::with_prompt_overlays(
                        &Self::system_prompt_for("general"),
                        &self.system_prompt_overlays,
                        &worker_provider,
                        &worker_model,
                    ),
                )
            }
        };

        let mut info = self.info.clone();
        info.name = subagent_type.to_string();
        info.mode = AgentMode::Subagent;
        info.permission = permission;
        info.system_prompt = Some(Self::with_agents_md(&system_prompt, &session.project_path));

        let task = SubagentTask {
            goal: goal.clone(),
            context,
            tools: None,
            max_turns,
            output_schema,
        };

        let runner = SubagentRunner::new(
            Arc::clone(&self.provider_registry),
            Arc::clone(&self.tool_executor),
            info,
            session.project_path.clone(),
            self.sandbox.clone(),
            self.network.clone(),
        )
        .with_memory(self.memory.clone())
        .with_file_index(self.file_index.clone())
        .with_panel(self.panel_sink())
        .with_question_prompter(Arc::clone(&self.question_prompter))
        .with_approval_mode(self.approval_mode)
        .with_risk_threshold(self.risk_threshold)
        .with_redactor(self.secrets.clone())
        .with_hooks(self.hooks.clone())
        .with_steer(self.steer.clone(), format!("task-{}", call.id))
        .with_prewalk(handoff)
        .with_cancel(self.worker_cancels.clone(), format!("task-{}", call.id))
        .with_progress(
            events.cloned(),
            format!("task-{}", call.id),
            subagent_type,
            goal.clone(),
        );

        let child_id = format!("task-{}", call.id);
        let started = std::time::Instant::now();
        emit(
            &events.cloned(),
            TurnEvent::Subagent {
                id: child_id.clone(),
                kind: subagent_type.to_string(),
                description: goal.clone(),
                status: "running".into(),
                activity: "Thinking".into(),
                elapsed_ms: 0,
                output: String::new(),
                tokens: 0,
            },
        );

        let result = runner
            .run(task, &worker_provider, &worker_model, api_key)
            .await;
        fold_pending_usage(&self.subagent_usage_pending, &result.usage);
        fold_pending_cost(
            &self.subagent_cost_pending,
            &result.usage,
            self.step_cost(&worker_provider, &worker_model, &result.usage),
        );
        let usage_note = if result.usage.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n[subagent usage: {} in / {} out]",
                result.usage.input_tokens, result.usage.output_tokens
            )
        };
        let status = worker_status(&result);
        emit(
            &events.cloned(),
            TurnEvent::Subagent {
                id: child_id.clone(),
                kind: subagent_type.to_string(),
                description: goal.clone(),
                status: status.into(),
                activity: String::new(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                output: result.output.clone(),
                tokens: result.usage.input_tokens + result.usage.output_tokens,
            },
        );
        if result.success {
            persist_structured(&session.project_path, &child_id, &result);
        }
        let structured_note = structured_note(&child_id, &result);
        ToolResult {
            tool_call_id: call.id.clone(),
            content: if result.success {
                format!(
                    "Subagent ({}) completed in {:.1}s. Re-read with `read agent://{child_id}`.\n\n{}{structured_note}{usage_note}",
                    subagent_type,
                    result.duration.as_secs_f64(),
                    result.output
                )
            } else if result.cancelled {
                format!("Subagent ({subagent_type}) {}{usage_note}", result.output)
            } else {
                format!(
                    "Subagent ({}) finished with errors:\n\n{}{usage_note}",
                    subagent_type, result.output
                )
            },
            is_error: !result.success,
        }
    }
}

/// `completed` / `cancelled` / `failed` for a finished worker's event.
fn worker_status(result: &crate::subagent::SubagentResult) -> &'static str {
    if result.success {
        "completed"
    } else if result.cancelled {
        "cancelled"
    } else {
        "failed"
    }
}

/// Write a finished worker's Markdown artifact and, when it has one, its
/// validated structured result.
fn persist_structured(
    project: &std::path::Path,
    id: &str,
    result: &crate::subagent::SubagentResult,
) {
    persist_agent_artifact(project, id, &result.output);
    if let Some(value) = result.structured.as_ref().and_then(|s| s.value.as_ref()) {
        persist_agent_json(project, id, value);
    }
}

/// The structured-result part of a worker report; empty without a schema.
fn structured_note(id: &str, result: &crate::subagent::SubagentResult) -> String {
    match &result.structured {
        Some(s) => s.note(id),
        None => String::new(),
    }
}

/// The part after `mcp://` when `call` is a `read` of an MCP URL.
pub(crate) fn mcp_read_target(call: &ToolCall) -> Option<&str> {
    if call.name != "read" {
        return None;
    }
    call.arguments
        .get("path")
        .and_then(|v| v.as_str())
        .and_then(|p| p.trim().strip_prefix("mcp://"))
}

/// `bg` with `action: "wait"`: `wait` under the name the model always sees
/// (`wait` itself is deferred), so it does not poll a job with `sleep`.
pub(crate) fn is_bg_wait(call: &ToolCall) -> bool {
    call.name == "bg" && call.arguments.get("action").and_then(|v| v.as_str()) == Some("wait")
}

/// How often `wait` looks at the job registry and the steer inbox.
const WAIT_POLL: Duration = Duration::from_millis(250);

/// Every outcome of `wait` is a normal result; only a bad `job_id` is an error.
fn wait_result(call: &ToolCall, content: String) -> ToolResult {
    ToolResult {
        tool_call_id: call.id.clone(),
        content,
        is_error: false,
    }
}

fn optional_exit_suffix(code: Option<i32>) -> String {
    match code {
        Some(c) => format!(" exit={c}"),
        None => String::new(),
    }
}

fn keep_cwd() {}

fn clear_cwd_if_under(cwd: &std::sync::Mutex<Option<std::path::PathBuf>>, dest: &std::path::Path) {
    let mut g = super::recover_lock(cwd);
    match g.as_ref() {
        Some(p) if p.starts_with(dest) => *g = None,
        _ => keep_cwd(),
    }
}

fn first_event_sink(events: Option<&EventSink>, fallback: Option<&EventSink>) -> Option<EventSink> {
    match events {
        Some(tx) => Some(tx.clone()),
        None => fallback.cloned(),
    }
}

fn fold_pending_usage(
    pending: &std::sync::Mutex<whycodes_core::types::Usage>,
    usage: &whycodes_core::types::Usage,
) {
    if usage.is_empty() {
        return;
    }
    super::recover_lock(pending).add(usage);
}

fn fold_pending_cost(
    pending: &std::sync::Mutex<whycodes_session::SessionCost>,
    usage: &whycodes_core::types::Usage,
    usd: Option<f64>,
) {
    if usage.is_empty() {
        return;
    }
    super::recover_lock(pending).add(usd);
}

/// Kills a foreground `bash` job when its call is dropped before returning:
/// Esc cancels a turn by dropping the tool future, and the job (run through
/// the background registry for auto-detach) used to keep running.
struct KillUnlessReturned<'a> {
    registry: &'a crate::background::BackgroundRegistry,
    id: &'a str,
    armed: bool,
}

impl Drop for KillUnlessReturned<'_> {
    fn drop(&mut self) {
        if self.armed {
            crate::background::note_kill_result(self.registry.kill(self.id), self.id);
        }
    }
}

fn background_turn_listener(tx: EventSink) -> crate::background::BackgroundListener {
    std::sync::Arc::new(move |ev| {
        send_or_debug(
            &tx,
            TurnEvent::Background {
                id: ev.id,
                status: ev.status.as_str().to_string(),
                summary: ev.summary,
            },
            "background event dropped (listener closed)",
        );
    })
}

fn send_or_debug(tx: &EventSink, event: TurnEvent, dropped: &'static str) {
    if tx.send(event).is_ok() {
        return;
    }
    tracing::debug!("{dropped}");
}

fn append_cleanup_warning(body: String, err: Result<(), String>) -> String {
    match err {
        Ok(()) => body,
        Err(e) => format!("{body}\n\n_Worktree cleanup warning: {e}_"),
    }
}

fn names_contain(names: &[String], needle: &str) -> bool {
    for name in names {
        if name == needle {
            return true;
        }
    }
    false
}

fn split_nonempty(query: &str) -> Vec<String> {
    let mut names = Vec::new();
    for part in query.split(|c: char| c == ',' || c.is_whitespace()) {
        let part = part.trim();
        if !part.is_empty() {
            names.push(part.to_string());
        }
    }
    names
}

fn push_unique(denied: &mut Vec<String>, name: &str) {
    if !names_contain(denied, name) {
        denied.push(name.to_string());
    }
}

#[cfg(test)]
#[path = "dispatch_tests.rs"]
mod tests;
