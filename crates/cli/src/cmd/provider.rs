//! Provider, model, plugin, and agent commands.
use super::helpers::*;
use crate::Cli;
use crate::args::*;
use colored::*;
use whycodes_config::Config;
use whycodes_core::types::{ModelConfig, ProviderConfig};

pub(crate) fn provider_key_status(has_key: bool) -> &'static str {
    if has_key { "set" } else { "not set" }
}

pub(crate) fn provider_base_url<'a>(
    base_url: Option<&'a str>,
    api_base: Option<&'a str>,
) -> &'a str {
    base_url.or(api_base).unwrap_or("(default)")
}

pub(crate) fn provider_add_summary(has_key: bool) -> &'static str {
    if has_key {
        "added with API key"
    } else {
        "added (no API key — set via env var or --api-key)"
    }
}

pub(crate) fn parse_provider_headers(raw: &str) -> std::collections::HashMap<String, String> {
    let mut headers_map = std::collections::HashMap::new();
    for pair in raw.split(',') {
        let parts: Vec<&str> = pair.splitn(2, '=').collect();
        if parts.len() == 2 {
            headers_map.insert(parts[0].trim().to_string(), parts[1].trim().to_string());
        }
    }
    headers_map
}

pub(crate) fn agent_default_marker(name: &str, default_agent: &str) -> String {
    if name == default_agent {
        " (default)".dimmed().to_string()
    } else {
        String::new()
    }
}

pub(crate) fn provider_updating_line(name: &str) -> String {
    format!(
        "{} Provider '{}' already exists. Updating...",
        "⚠".yellow(),
        name.cyan()
    )
}

pub(crate) fn provider_saved_line(name: &str, summary: &str) -> String {
    format!("{} Provider '{}' {}", "✓".green(), name.cyan(), summary)
}

pub(crate) fn provider_removed_line(name: &str) -> String {
    format!("{} Provider '{}' removed.", "✓".green(), name.cyan())
}

pub(crate) fn provider_not_found_line(name: &str) -> String {
    format!("{} Provider '{}' not found.", "✗".red(), name.cyan())
}

pub(crate) fn provider_default_set_line(name: &str) -> String {
    format!("{} Default provider set to '{}'.", "✓".green(), name.cyan())
}

pub(crate) fn provider_default_use_line(name: &str) -> String {
    format!("  Use: whycodes -P {name} ...")
}

pub(crate) fn provider_default_missing_line(name: &str) -> String {
    format!(
        "{} Provider '{}' not found. Add it first: whycodes provider add {name}",
        "✗".red(),
        name.cyan()
    )
}

pub(crate) fn model_default_set_line(provider: &str, model: &str) -> String {
    format!(
        "{} Default model set to {}/{}",
        "✓".green(),
        provider.cyan(),
        model.cyan()
    )
}

pub(crate) fn agent_not_found_line(name: &str) -> String {
    format!("{} Agent '{}' not found.", "✗".red(), name)
}

pub(crate) fn provider_none_lines(built_in: &str) -> Vec<String> {
    vec![
        format!("{} No providers configured.", "ℹ".cyan()),
        String::new(),
        "Add a provider:".into(),
        "  whycodes provider add <name> --api-key <key> --base-url <url>".into(),
        String::new(),
        format!("Built-in providers supported: {built_in}"),
    ]
}

pub(crate) fn provider_list_header() -> String {
    format!("{} Configured providers:", "🔌".bold())
}

pub(crate) fn model_none_lines(config_path: Option<&str>) -> Vec<String> {
    let mut lines = vec![
        format!("{} No models configured.", "ℹ".cyan()),
        String::new(),
        "Configure models in your config file:".into(),
    ];
    if let Some(path) = config_path {
        lines.push(format!("  {path}"));
    }
    lines
}

pub(crate) fn model_list_header() -> String {
    format!("{} Configured models:", "🔌".bold())
}

pub(crate) fn plugins_empty_lines() -> Vec<String> {
    vec![
        format!("{} No shell plugins configured.", "🔌".bold()),
        "TOML: ~/.config/whycodes/plugins.toml or".into(),
        "      .whycodes/plugins.toml".into(),
        String::new(),
        "  [[plugins]]".into(),
        "  name = \"hello\"".into(),
        "  command = \"echo hello from plugin\"".into(),
        "  description = \"Demo plugin\"".into(),
        String::new(),
        "Or a directory plugin:".into(),
        "  .whycodes/plugins/hello/plugin.json".into(),
        "  {\"name\":\"hello\",\"command\":\"./run.sh\",\"description\":\"Demo\"}".into(),
        String::new(),
        "Tools appear as plugin_<name> (tool_profile=full or tool_search).".into(),
    ]
}

pub(crate) fn plugins_header(n: usize) -> String {
    format!("{} Shell plugins ({n}):", "🔌".bold())
}

/// Text or JSON listing for `provider discover`.
pub(crate) fn provider_discover_lines(
    found: &[whycodes_llm::LocalServer],
    json: bool,
) -> anyhow::Result<Vec<String>> {
    if json {
        return Ok(vec![serde_json::to_string_pretty(found)?]);
    }
    if found.is_empty() {
        let probed: Vec<String> = whycodes_llm::LOCAL_SERVER_CANDIDATES
            .iter()
            .map(|c| format!("{} :{}", c.label, c.port))
            .collect();
        return Ok(vec![
            format!(
                "{} No local model servers answered on 127.0.0.1 ({}).",
                "ℹ".cyan(),
                probed.join(", ")
            ),
            "Start one, then run `whycodes provider discover --save` or pick it with Ctrl+P in the TUI.".into(),
        ]);
    }
    let mut lines = vec![format!("{} Local model servers:", "🔌".bold())];
    for server in found {
        lines.push(format!(
            "  {} {}  {}",
            server.provider.cyan(),
            server.label.dimmed(),
            server.api_base
        ));
        if server.models.is_empty() {
            lines.push("    (no models loaded)".dimmed().to_string());
        }
        for model in &server.models {
            lines.push(format!("    {model}"));
        }
    }
    Ok(lines)
}

/// Save every found server into `config.providers` without overwriting a
/// configured block; returns one status line per server and whether
/// `config` changed.
pub(crate) fn save_discovered_providers(
    config: &mut Config,
    found: &[whycodes_llm::LocalServer],
) -> (Vec<String>, bool) {
    let mut lines = Vec::new();
    let mut changed = false;
    for server in found {
        let id = &server.provider;
        let (block, summary) = match server.plan_save(config.get_provider(id)) {
            whycodes_llm::LocalSave::New(pc) => (pc, "saved (api_base, no key)"),
            whycodes_llm::LocalSave::FillApiBase(pc) => (pc, "api_base filled in, rest kept"),
            whycodes_llm::LocalSave::AlreadyConfigured => {
                lines.push(format!(
                    "{} Provider '{}' already points at {}; left as is",
                    "ℹ".cyan(),
                    id.cyan(),
                    server.api_base
                ));
                continue;
            }
            whycodes_llm::LocalSave::Conflict { configured } => {
                lines.push(format!(
                    "{} Provider '{}' already configured with a different api_base ({configured}); skipped",
                    "⚠".yellow(),
                    id.cyan()
                ));
                continue;
            }
        };
        config.providers.insert(id.clone(), block);
        lines.push(provider_saved_line(id, summary));
        changed = true;
    }
    (lines, changed)
}

/// `provider discover` body: with `save`, persist `found` to config first;
/// the save status lines are text-mode only so `--json` stays parseable.
pub(crate) fn provider_discover_run(
    config: &mut Config,
    found: &[whycodes_llm::LocalServer],
    json: bool,
    save: bool,
) -> anyhow::Result<Vec<String>> {
    let mut lines = provider_discover_lines(found, json)?;
    if save {
        let (status, changed) = save_discovered_providers(config, found);
        if changed {
            Config::update_global(&mut |global| {
                save_discovered_providers(global, found);
            })?;
        }
        if !json {
            lines.extend(status);
        }
    }
    Ok(lines)
}

fn empty_provider_lines() -> Vec<String> {
    provider_none_lines(&whycodes_llm::ProviderRegistry::default().names().join(", "))
}

pub(crate) async fn cmd_provider(cmd: &ProviderCmd) -> anyhow::Result<()> {
    let mut config = Config::load_or_create()?;

    match cmd {
        ProviderCmd::List => {
            if config.providers.is_empty() {
                for line in empty_provider_lines() {
                    println!("{line}");
                }
            } else {
                println!("{}", provider_list_header());
                for (name, provider) in &config.providers {
                    let key_status = if provider.api_key.is_some() {
                        "✓".green()
                    } else {
                        "✗".red()
                    };
                    let url = provider_base_url(
                        provider.base_url.as_deref(),
                        provider.api_base.as_deref(),
                    );
                    println!(
                        "  {} {}  API key: {}  Base URL: {}",
                        name.cyan(),
                        key_status,
                        provider_key_status(provider.api_key.is_some()),
                        url
                    );
                }
            }
        }
        ProviderCmd::Add {
            name,
            api_key,
            base_url,
            headers,
        } => {
            let headers_map = headers
                .as_deref()
                .map(parse_provider_headers)
                .unwrap_or_default();

            let provider = ProviderConfig {
                name: name.clone(),
                api_key: api_key.clone(),
                api_base: None,
                base_url: base_url.clone(),
                headers: if headers_map.is_empty() {
                    None
                } else {
                    Some(headers_map)
                },
                models: Vec::new(),
                tool_arguments: None,
                extra: std::collections::HashMap::new(),
                credentials: Default::default(),
            };

            if config.providers.contains_key(name) {
                println!("{}", provider_updating_line(name));
            }

            Config::update_global(&mut |global| {
                global.providers.insert(name.clone(), provider.clone());
            })?;
            println!(
                "{}",
                provider_saved_line(name, provider_add_summary(api_key.is_some()))
            );
        }
        ProviderCmd::Remove { name } => {
            if config.providers.remove(name).is_some() {
                Config::update_global(&mut |global| {
                    global.providers.remove(name);
                })?;
                println!("{}", provider_removed_line(name));
            } else {
                eprintln!("{}", provider_not_found_line(name));
            }
        }
        ProviderCmd::Default { name } => {
            if config.providers.contains_key(name) {
                // Save provider name as metadata
                Config::update_global(&mut |_| {})?;
                println!("{}", provider_default_set_line(name));
                println!("{}", provider_default_use_line(name));
            } else {
                eprintln!("{}", provider_default_missing_line(name));
            }
        }
        ProviderCmd::Discover { json, save } => {
            let found =
                whycodes_llm::discover_local_servers(whycodes_llm::DEFAULT_DISCOVERY_TIMEOUT).await;
            for line in provider_discover_run(&mut config, &found, *json, *save)? {
                println!("{line}");
            }
        }
    }

    Ok(())
}

/// `model` — Model management
pub(crate) async fn cmd_model(cmd: &ModelCmd) -> anyhow::Result<()> {
    let config = Config::load_or_create()?;

    match cmd {
        ModelCmd::List => {
            if config.models.is_empty() {
                let path = Config::default_path().ok().map(|p| p.display().to_string());
                for line in model_none_lines(path.as_deref()) {
                    println!("{line}");
                }
            } else {
                println!("{}", model_list_header());
                for (key, model) in &config.models {
                    println!(
                        "  {} → {}/{}",
                        key.cyan(),
                        model.provider_id.dimmed(),
                        model.model_id
                    );
                    if let Some(max_tok) = model.max_tokens {
                        println!("    max_tokens: {}", max_tok);
                    }
                }
            }
        }
        ModelCmd::Default { provider, model } => {
            let default_model = ModelConfig {
                model_id: model.clone(),
                provider_id: provider.clone(),
                max_tokens: None,
                context_window: None,
                temperature: None,
                top_p: None,
                thinking: None,
                supports_tools: Some(true),
                supports_images: None,
            };
            Config::update_global(&mut |global| {
                global.default_model = Some(default_model.clone());
            })?;
            println!("{}", model_default_set_line(provider, model));
        }
    }

    Ok(())
}

/// `agent` — Agent configuration
pub(crate) async fn cmd_plugins(cli: &Cli, cmd: Option<&PluginsCmd>) -> anyhow::Result<()> {
    let _ = cmd; // only List for now
    let project = resolve_dir(cli);
    let listed = whycodes_tools::list_shell_plugins(Some(&project));
    // An untrusted project's plugins are not in the list: say so.
    if let Some(notice) = super::trust::untrusted_notice(&project) {
        eprintln!("{notice}");
    }
    if listed.is_empty() {
        for line in plugins_empty_lines() {
            println!("{line}");
        }
        return Ok(());
    }
    println!("{}", plugins_header(listed.len()));
    for p in &listed {
        println!(
            "  {} → {} — {} ({})",
            p.tool_name.cyan(),
            p.command.dimmed(),
            p.description,
            p.origin.dimmed()
        );
    }
    Ok(())
}

pub(crate) async fn cmd_agent(name: Option<&str>) -> anyhow::Result<()> {
    // A saved file lists the built-in agents it was written with; merge onto
    // the defaults so agents added since (e.g. `whycodes`) are listed too.
    let config = Config::default().merge_with(&Config::load_or_create()?);

    match name {
        Some(name) => {
            if let Some(agent) = config.get_agent(name) {
                println!("{} Agent: {}", "🤖".bold(), agent.name.cyan().bold());
                println!("  Description: {}", agent.description);
                println!("  Mode: {:?}", agent.mode);
                println!("  File writes: {}", agent.permission.allow_file_writes);
                println!("  Network:     {}", agent.permission.allow_network);
                println!("  Shell:       {}", agent.permission.allow_shell);
                if let Some(ref tools) = agent.permission.allowed_tools {
                    println!("  Allowed tools: {:?}", tools);
                }
                if let Some(ref tools) = agent.permission.denied_tools {
                    println!("  Denied tools: {:?}", tools);
                }
                if let Some(ref model) = agent.model {
                    println!("  Model: {}/{}", model.provider_id, model.model_id);
                }
            } else {
                eprintln!("{}", agent_not_found_line(name));
                println!();
                println!("Available agents:");
                for a in &config.agents {
                    println!("  {} — {}", a.name.cyan(), a.description);
                }
            }
        }
        None => {
            println!("{} Available agents:", "🤖".bold());
            for agent in &config.agents {
                let default_marker = agent_default_marker(&agent.name, &config.default_agent);
                println!(
                    "  {}{} — {}",
                    agent.name.cyan(),
                    default_marker,
                    agent.description
                );
            }
        }
    }

    Ok(())
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;
