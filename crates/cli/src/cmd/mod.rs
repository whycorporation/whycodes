//! CLI command bodies. `Commands` stays in `args.rs`; this module owns dispatch.
use crate::{Cli, Commands};

mod acp;
pub(crate) mod atif;
pub(crate) mod auth;
pub(crate) mod complete;
pub(crate) mod config;
pub(crate) mod debug;
mod github;
pub(crate) mod hang;
pub(crate) mod helpers;
mod import;
pub(crate) mod lockfile;
mod mcp;
mod memory;
mod provider;
mod rules;
mod run;
mod serve;
mod session;
mod slop;
mod trust;
#[cfg(feature = "self-update")]
mod upgrade;

#[allow(unused_imports)] // re-exported for `main` tests via `use cmd::*`
pub(crate) use auth::*;
#[allow(unused_imports)]
pub(crate) use config::*;
#[allow(unused_imports)]
pub(crate) use debug::*;
#[allow(unused_imports)]
pub(crate) use github::*;
pub(crate) use helpers::*;
#[allow(unused_imports)]
pub(crate) use import::*;
#[allow(unused_imports)]
pub(crate) use mcp::*;
#[allow(unused_imports)]
pub(crate) use memory::*;
#[allow(unused_imports)]
pub(crate) use provider::*;
#[allow(unused_imports)]
pub(crate) use run::*;
#[allow(unused_imports)]
pub(crate) use serve::*;
#[allow(unused_imports)]
pub(crate) use session::*;
#[allow(unused_imports)]
pub(crate) use slop::*;
#[cfg(feature = "self-update")]
#[allow(unused_imports)]
pub(crate) use upgrade::*;

pub(crate) async fn dispatch_command(cmd: &Commands, cli: &Cli) -> anyhow::Result<()> {
    match cmd {
        Commands::Run {
            prompt,
            max_turns,
            format,
            approve_tools,
        } => {
            let given: Vec<String> = prompt.iter().cloned().collect();
            let prompt = helpers::stdin_prompts(&given, helpers::read_stdin)?.pop();
            run::cmd_run(cli, prompt.as_deref(), *max_turns, *format, *approve_tools).await
        }
        Commands::Generate {
            prompt,
            max_turns,
            jobs,
            format,
            approve_tools,
            atif_trajectory,
            time_limit: _, // read from `cli` (`time_limit_flag`)
        } => {
            let prompt = helpers::stdin_prompts(prompt, helpers::read_stdin)?;
            run::cmd_generate(
                cli,
                &prompt,
                *max_turns,
                *jobs,
                *format,
                *approve_tools,
                atif_trajectory.as_deref(),
            )
            .await
        }
        Commands::Acp => acp::cmd_acp(cli).await,
        Commands::Pr { title, base } => {
            github::cmd_pr(cli, title.as_deref(), base.as_deref()).await
        }
        Commands::Github { cmd: gh_cmd } => github::cmd_github(cli, gh_cmd).await,
        #[cfg(feature = "server")]
        Commands::Serve { port, no_takeover } => serve::cmd_serve(*port, *no_takeover).await,
        Commands::Connect { addr, session } => {
            serve::cmd_connect(cli, addr, session.as_deref()).await
        }
        Commands::Web => serve::cmd_web().await,
        Commands::Mcp { cmd: mcp_cmd } => mcp::cmd_mcp(mcp_cmd).await,
        Commands::Provider { cmd: provider_cmd } => provider::cmd_provider(provider_cmd).await,
        Commands::Model { cmd: model_cmd } => provider::cmd_model(model_cmd).await,
        Commands::Agent { name } => provider::cmd_agent(name.as_deref()).await,
        Commands::Plugins { cmd } => provider::cmd_plugins(cli, cmd.as_ref()).await,
        Commands::Config { cmd: config_cmd } => {
            config::cmd_config(&helpers::resolve_dir(cli), config_cmd).await
        }
        Commands::Session { cmd: session_cmd } => session::cmd_session(session_cmd).await,
        Commands::Memory { cmd: memory_cmd } => memory::cmd_memory(cli, memory_cmd).await,
        Commands::Auth { cmd } => auth::cmd_auth(&helpers::resolve_dir(cli), cmd).await,
        Commands::Import { args } => import::cmd_import(args).await,
        Commands::Stats => session::cmd_stats().await,
        Commands::Debug { json, tools } => debug::cmd_debug(*json, *tools).await,
        Commands::Rules { cmd } => rules::cmd_rules(cli, cmd),
        Commands::Trust { revoke } => trust::cmd_trust(&helpers::resolve_dir(cli), *revoke),
        Commands::Slop { base, json } => slop::cmd_slop(cli, base.as_deref(), *json).await,
        #[cfg(feature = "self-update")]
        Commands::Upgrade => upgrade::cmd_upgrade().await,
        Commands::Completions { shell } => cmd_completions(*shell),
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
