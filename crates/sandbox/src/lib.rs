//! OS-level sandbox for shell commands.
//!
//! `whycodes-command-risk` classifies command *strings*. This crate is the
//! second lock: when enabled, shell runs inside a restricted filesystem (and
//! optionally network) namespace so blast radius is limited even if the string
//! gate misses.
//!
//! Linux uses bubblewrap (`bwrap`), macOS uses Seatbelt (`sandbox-exec`).
//! Other platforms follow `SandboxFallback`.
//! This is defence in depth, not a multi-tenant security boundary.

mod bwrap;
mod clean;
mod host;
mod policy;
#[cfg(windows)]
mod process_tree;
mod scratch;
mod seatbelt;

pub use clean::clean_terminal_output;
pub use host::{EMBEDDED_SHELL_NAME, embedded_shell, host_shell_name, set_embedded_shell};
pub use policy::{
    Backend, PreparedCommand, SandboxError, SandboxOutcome, SandboxRequest, first_sighting,
    kill_pid_group, pid_group_alive, prepare, prepare_with, run, run_timeout,
};
#[cfg(windows)]
pub use process_tree::ProcessTree;
pub use scratch::{SCRATCH_ENV, SCRATCH_MAX_AGE, SCRATCH_MAX_BYTES};

use whycodes_core::{SandboxFallback, SandboxMode, SandboxSettings};

pub fn backend_available() -> bool {
    workspace_backend() != Backend::Host
}

/// The backend `sandbox=workspace` uses on this host; [`Backend::Host`] when
/// there is none.
pub(crate) fn workspace_backend() -> Backend {
    pick_backend(bwrap::bwrap_path().is_some(), seatbelt::available())
}

fn pick_backend(bwrap: bool, seatbelt: bool) -> Backend {
    if bwrap {
        Backend::Bubblewrap
    } else if seatbelt {
        Backend::Seatbelt
    } else {
        Backend::Host
    }
}

pub fn describe_backend(settings: &SandboxSettings) -> String {
    describe_backend_with(settings, workspace_backend())
}

fn describe_backend_with(settings: &SandboxSettings, workspace: Backend) -> String {
    let network = if settings.network { "on" } else { "off" };
    match (settings.mode, workspace) {
        (SandboxMode::Off, _) => "off (host shell)".to_string(),
        (SandboxMode::Workspace, Backend::Bubblewrap) => {
            format!("workspace (bwrap, network {network})")
        }
        (SandboxMode::Workspace, Backend::Seatbelt) => {
            format!("workspace (seatbelt, network {network})")
        }
        (SandboxMode::Workspace, Backend::Host) => match settings.fallback {
            SandboxFallback::Allow => {
                "workspace requested, no sandbox backend → host (fallback allow)".to_string()
            }
            SandboxFallback::Deny => "workspace requested, no sandbox backend → deny".to_string(),
        },
    }
}

#[cfg(test)]
mod tests;
