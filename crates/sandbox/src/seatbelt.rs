//! Seatbelt (`sandbox-exec`) backend for macOS.
//!
//! The profile allows everything, then denies file writes outside the
//! project, the temp directories and the toolchain caches. Unlike bubblewrap
//! there is no private `/tmp`: the host's temp directories stay writable.

use std::path::Path;

use super::policy::{Backend, PreparedCommand};

/// Ships with macOS; there is nothing to install.
pub(crate) const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

pub(crate) fn available() -> bool {
    cfg!(target_os = "macos") && Path::new(SANDBOX_EXEC).is_file()
}

/// Writable outside the project. `/tmp` and `/var` are symlinks into
/// `/private`, and Seatbelt matches the resolved path.
const WRITABLE_SUBPATHS: &[&str] = &["/private/tmp", "/private/var/folders", "/dev/fd"];

const WRITABLE_DEVICES: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/tty",
    "/dev/ptmx",
    "/dev/stdout",
    "/dev/stderr",
    "/dev/dtracehelper",
];

/// macOS keeps most tool caches here (Go, pip, Homebrew), not in `~/.cache`.
const MACOS_HOME_RW: &[&str] = &["Library/Caches"];

pub(crate) fn prepare_seatbelt(
    command: &str,
    working_dir: &Path,
    network: bool,
) -> PreparedCommand {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    PreparedCommand {
        program: SANDBOX_EXEC.to_string(),
        args: vec![
            "-p".into(),
            profile(working_dir, home.as_deref(), network),
            "bash".into(),
            "-c".into(),
            command.to_string(),
        ],
        working_dir: working_dir.to_path_buf(),
        backend: Backend::Seatbelt,
        warning: None,
        env: Vec::new(),
    }
}

pub(crate) fn profile(working_dir: &Path, home: Option<&Path>, network: bool) -> String {
    let mut out =
        String::from("(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write*");
    push_rule(&mut out, "subpath", &working_dir.to_string_lossy());
    for path in WRITABLE_SUBPATHS {
        push_rule(&mut out, "subpath", path);
    }
    for path in WRITABLE_DEVICES {
        push_rule(&mut out, "literal", path);
    }
    out.push_str("\n  (regex #\"^/dev/ttys[0-9]+$\")");
    if let Some(home) = home {
        for rel in super::bwrap::HOME_RW_BINDS.iter().chain(MACOS_HOME_RW) {
            push_rule(&mut out, "subpath", &format!("{}/{rel}", home.display()));
        }
    }
    out.push_str(")\n");
    if !network {
        out.push_str("(deny network*)\n");
    }
    out
}

fn push_rule(out: &mut String, kind: &str, path: &str) {
    out.push_str("\n  (");
    out.push_str(kind);
    out.push_str(" \"");
    for c in path.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push_str("\")");
}
