//! MCP subcommands.
use crate::args::*;
use colored::*;
use whycodes_config::Config;

pub(crate) fn parse_mcp_transport(
    raw: Option<&str>,
) -> anyhow::Result<Option<whycodes_config::McpTransportKind>> {
    match raw {
        None => Ok(None),
        Some("stdio") | Some("local") => Ok(Some(whycodes_config::McpTransportKind::Stdio)),
        Some("http") | Some("streamable-http") | Some("remote") => {
            Ok(Some(whycodes_config::McpTransportKind::Http))
        }
        Some("sse") => Ok(Some(whycodes_config::McpTransportKind::Sse)),
        Some("auto") => Ok(Some(whycodes_config::McpTransportKind::Auto)),
        Some(other) => {
            anyhow::bail!("unknown MCP transport '{other}' (expected stdio|http|sse|auto)")
        }
    }
}

pub(crate) fn parse_mcp_headers(
    headers: &[String],
) -> anyhow::Result<Option<std::collections::HashMap<String, String>>> {
    if headers.is_empty() {
        return Ok(None);
    }
    let mut map = std::collections::HashMap::new();
    for h in headers {
        let (k, v) = h
            .split_once(':')
            .ok_or_else(|| anyhow::anyhow!("invalid --header '{h}' (expected 'Key: Value')"))?;
        map.insert(k.trim().to_string(), v.trim().to_string());
    }
    Ok(Some(map))
}

pub(crate) fn mcp_remote_line(name: &str, kind: &str, url: &str) -> String {
    format!("  {} → {} {url}", name.cyan(), kind.dimmed())
}

pub(crate) fn mcp_stdio_line(name: &str, command: &str, args: &[String]) -> String {
    let args = if args.is_empty() {
        String::new()
    } else {
        format!(" {}", args.join(" "))
    };
    format!(
        "  {} → {}{}{}",
        name.cyan(),
        "stdio ".dimmed(),
        command,
        args.dimmed()
    )
}

pub(crate) fn mcp_saved_remote_line(name: &str, url: &str) -> String {
    format!(
        "{} MCP server '{}' saved (remote {url}).",
        "✓".green(),
        name.cyan()
    )
}

pub(crate) fn mcp_saved_stdio_line(name: &str, command: &str, args: &str) -> String {
    format!(
        "{} MCP server '{}' saved (stdio {command} {args}).",
        "✓".green(),
        name.cyan()
    )
}

pub(crate) fn mcp_removed_line(name: &str) -> String {
    format!("{} MCP server '{}' removed.", "✓".green(), name.cyan())
}

fn missing_mcp_endpoint(url: Option<&str>, command: Option<&str>) -> bool {
    url.is_none() && command.is_none()
}

pub(crate) fn mcp_not_found_line(name: &str) -> String {
    format!("{} MCP server '{}' not found.", "✗".red(), name.cyan())
}

pub(crate) fn mcp_empty_lines() -> Vec<String> {
    vec![
        format!("{} No MCP servers configured.", "🔌".bold()),
        String::new(),
        "Add one:".into(),
        "  whycodes mcp add <name> <command> [--args \"arg1 arg2\"]".into(),
        "  whycodes mcp add <name> --url https://mcp.example.com/mcp".into(),
        "  whycodes mcp add <name> --url https://host/sse --type sse".into(),
    ]
}

pub(crate) fn mcp_configured_header() -> String {
    format!("{} Configured MCP servers:", "🔌".bold())
}

/// The URL to sign in to: `name` must be a configured remote server.
pub(crate) fn mcp_login_url(config: &Config, name: &str) -> anyhow::Result<String> {
    let server = config
        .mcp_servers
        .get(name)
        .ok_or_else(|| anyhow::anyhow!("no MCP server named '{name}' (see `whycodes mcp list`)"))?;
    match (&server.url, server.is_remote()) {
        (Some(url), true) => Ok(url.clone()),
        _ => anyhow::bail!("'{name}' is a local (stdio) server; OAuth applies to remote servers"),
    }
}

pub(crate) fn mcp_login_start_line(name: &str) -> String {
    format!(
        "{} Signing in to MCP server '{}' — finish in the browser.",
        "🔑".bold(),
        name.cyan()
    )
}

pub(crate) fn mcp_login_done_line(name: &str) -> String {
    format!(
        "{} Signed in to '{}'. The token is used from the next session on.",
        "✓".green(),
        name.cyan()
    )
}

pub(crate) fn mcp_logout_line(name: &str, removed: bool) -> String {
    if removed {
        format!(
            "{} Removed the OAuth token for '{}'.",
            "✓".green(),
            name.cyan()
        )
    } else {
        format!("No OAuth token stored for '{name}'.")
    }
}

/// One tool as `whycodes mcp tools` prints it: the name the model sees, its
/// arguments (`?` marks an optional one) and the first description line.
pub(crate) fn mcp_tool_line(server: &str, tool: &whycodes_mcp::McpTool) -> String {
    let schema = &tool.input_schema;
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|names| names.iter().filter_map(|n| n.as_str()).collect())
        .unwrap_or_default();
    let args: Vec<String> = schema["properties"]
        .as_object()
        .map(|props| props.keys().map(|k| arg_label(k, &required)).collect())
        .unwrap_or_default();
    let name = whycodes_agent::mcp_load::bound_tool_name(server, &tool.name);
    let about = tool.description.as_deref().unwrap_or("");
    let about = short_line(about.lines().next().unwrap_or("").trim());
    format!("  {name}({})  {about}", args.join(", "))
        .trim_end()
        .to_string()
}

/// Longest description shown per tool; the rest is one `read` away.
const TOOL_ABOUT_CHARS: usize = 100;

/// `text` cut to [`TOOL_ABOUT_CHARS`] with an ellipsis when it is longer.
fn short_line(text: &str) -> String {
    if text.chars().count() <= TOOL_ABOUT_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(TOOL_ABOUT_CHARS - 1).collect();
    format!("{}…", kept.trim_end())
}

fn arg_label(name: &str, required: &[&str]) -> String {
    if required.contains(&name) {
        name.to_string()
    } else {
        format!("{name}?")
    }
}

/// The lines for one probed server: its tools, or the error and what to do.
pub(crate) fn mcp_probe_lines(probe: &whycodes_agent::mcp_load::McpProbe) -> Vec<String> {
    match &probe.outcome {
        Ok(tools) => {
            let mut lines = vec![format!("{} ({} tools)", probe.server.bold(), tools.len())];
            lines.extend(tools.iter().map(|t| mcp_tool_line(&probe.server, t)));
            lines
        }
        Err(failure) => {
            let mut lines = vec![format!("{}: {}", probe.server.bold(), failure.error.red())];
            if !failure.hint.is_empty() {
                lines.push(format!("  {}", failure.hint));
            }
            lines
        }
    }
}

/// `config` with only the server called `name`, or an error naming the
/// servers that exist.
pub(crate) fn only_mcp_server(mut config: Config, name: Option<&str>) -> anyhow::Result<Config> {
    let Some(name) = name else {
        return Ok(config);
    };
    if !config.mcp_servers.contains_key(name) {
        anyhow::bail!("{}", mcp_not_found_line(name));
    }
    config.mcp_servers.retain(|n, _| n == name);
    Ok(config)
}

fn open_login_url(url: &str) {
    println!("  {url}");
    if let Err(e) = whycodes_auth::flow::open_browser(url) {
        eprintln!("  (could not open a browser: {e}; open the link above)");
    }
}

/// Working directory for `mcp serve` when `--cwd` is omitted. A deleted cwd
/// (Linux) falls back to `.` instead of failing the server start.
fn mcp_serve_cwd() -> String {
    std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| ".".into())
}

pub(crate) async fn cmd_mcp(cmd: &McpCmd) -> anyhow::Result<()> {
    let mut config = Config::load_or_create()?;

    match cmd {
        McpCmd::Serve { tools, cwd } => {
            use std::sync::Arc;
            use whycodes_core::types::PermissionSet;
            use whycodes_tools::executor::ToolExecutor;
            use whycodes_tools::profile::ToolProfile;

            let profile = ToolProfile::parse(tools);
            let working_dir = cwd.clone().unwrap_or_else(mcp_serve_cwd);
            let permissions = PermissionSet {
                allow_file_writes: true,
                allow_network: true,
                allow_shell: true,
                ..Default::default()
            };
            // Restrictive defaults: shell still risk-gated only when used via agent.
            // MCP serve runs tools directly — document risk; prefer core profile.
            let executor = Arc::new(ToolExecutor::new());
            eprintln!(
                "whycodes mcp serve — profile={} cwd={} (stdio JSON-RPC)",
                profile.as_str(),
                working_dir
            );
            whycodes_mcp::run_stdio_server(executor, permissions, profile, working_dir).await?;
            return Ok(());
        }
        McpCmd::List => {
            if config.mcp_servers.is_empty() {
                for line in mcp_empty_lines() {
                    println!("{line}");
                }
            } else {
                println!("{}", mcp_configured_header());
                for (name, server) in &config.mcp_servers {
                    if let Some(url) = &server.url {
                        let kind = server
                            .transport
                            .map(|t| format!("{t:?}").to_lowercase())
                            .unwrap_or_else(|| "auto".into());
                        println!("{}", mcp_remote_line(name, &kind, url));
                    } else {
                        let cmd = server.command.as_deref().unwrap_or("?");
                        println!("{}", mcp_stdio_line(name, cmd, &server.args));
                    }
                }
            }
        }
        McpCmd::Add {
            name,
            command,
            command_args,
            args,
            url,
            transport,
            headers,
        } => {
            let transport_kind = parse_mcp_transport(transport.as_deref())?;
            let header_map = parse_mcp_headers(headers)?;

            if missing_mcp_endpoint(url.as_deref(), command.as_deref()) {
                anyhow::bail!("provide either a local <command> or --url <endpoint>");
            }
            if url.is_some() && command.is_some() {
                anyhow::bail!("use either a local <command> or --url, not both");
            }

            let mut arg_vec: Vec<String> = args.as_deref().map(split_args).unwrap_or_default();
            arg_vec.extend(command_args.iter().cloned());

            let server = whycodes_config::McpServerConfig {
                transport: transport_kind,
                command: command.clone(),
                args: arg_vec.clone(),
                env: None,
                cwd: None,
                url: url.clone(),
                headers_helper: None,
                headers: header_map,
            };
            server
                .resolved_transport()
                .map_err(|e| anyhow::anyhow!(e))?;
            if let Some(problem) = server.stdio_problem() {
                anyhow::bail!(problem);
            }

            Config::update_global(&mut |global| {
                global.mcp_servers.insert(name.clone(), server.clone());
            })?;

            if let Some(url) = url {
                println!("{}", mcp_saved_remote_line(name, url));
            } else if let Some(command) = command.as_deref() {
                println!(
                    "{}",
                    mcp_saved_stdio_line(name, command, &arg_vec.join(" "))
                );
            }
        }
        McpCmd::Login { name } => {
            let url = mcp_login_url(&config, name)?;
            println!("{}", mcp_login_start_line(name));
            whycodes_mcp::oauth::login(
                name,
                &url,
                &whycodes_core::paths::data_dir(),
                &open_login_url,
            )
            .await?;
            println!("{}", mcp_login_done_line(name));
        }
        McpCmd::Logout { name } => {
            let removed = whycodes_mcp::oauth::logout(name, &whycodes_core::paths::data_dir())?;
            println!("{}", mcp_logout_line(name, removed));
        }
        McpCmd::Tools { name } => {
            let config = only_mcp_server(config, name.as_deref())?;
            if config.mcp_servers.is_empty() {
                mcp_empty_lines().iter().for_each(|line| println!("{line}"));
                return Ok(());
            }
            let limit = whycodes_agent::mcp_load::server_start_timeout();
            let probes = whycodes_agent::mcp_load::probe_mcp_servers(&config, limit).await;
            let lines = probes.iter().flat_map(mcp_probe_lines);
            lines.for_each(|line| println!("{line}"));
            let failed = probes.iter().filter(|p| p.outcome.is_err()).count();
            if failed > 0 {
                anyhow::bail!("{failed} MCP server(s) did not connect");
            }
        }
        McpCmd::Remove { name } => {
            if config.mcp_servers.remove(name).is_some() {
                Config::update_global(&mut |global| {
                    global.mcp_servers.remove(name);
                })?;
                println!("{}", mcp_removed_line(name));
            } else {
                eprintln!("{}", mcp_not_found_line(name));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;

/// `--args` as one string: split on whitespace, but a "double" or 'single'
/// quoted part stays one argument (a path with spaces). Backslashes are
/// kept as written: they are Windows path separators, not escapes.
pub(crate) fn split_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in raw.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => current.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, c) => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    args
}
