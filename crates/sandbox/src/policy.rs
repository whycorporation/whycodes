use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use thiserror::Error;
use whycodes_core::{SandboxFallback, SandboxMode, SandboxSettings};

use crate::{bwrap, host, seatbelt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Host,
    Bubblewrap,
    Seatbelt,
}

#[derive(Debug, Clone)]
pub struct SandboxRequest {
    pub command: String,
    pub working_dir: PathBuf,
    pub settings: SandboxSettings,
}

#[derive(Debug, Clone)]
pub struct PreparedCommand {
    pub program: String,
    pub args: Vec<String>,
    pub working_dir: PathBuf,
    pub backend: Backend,
    pub warning: Option<String>,
    /// Extra variables for the child (`WHYCODES_SCRATCH`), set by
    /// [`prepare_with`]. Every spawner applies them.
    pub env: Vec<(String, std::ffi::OsString)>,
}

#[derive(Debug)]
pub struct SandboxOutcome {
    pub backend: Backend,
    pub warning: Option<String>,
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl SandboxOutcome {
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    pub fn display_content(&self) -> (String, bool) {
        let mut result = shown_output(&self.stdout, &self.stderr);
        if result.is_empty() {
            result = format!(
                "Command executed successfully (exit code: {})",
                self.status.code().unwrap_or(0)
            );
        }
        if let Some(ref w) = self.warning
            && first_sighting(w)
        {
            append_sandbox_warning(&mut result, w);
        }
        (result, self.status.success())
    }
}

/// Both streams as the model reads them, cleaned of terminal noise.
fn shown_output(stdout: &[u8], stderr: &[u8]) -> String {
    let mut result = crate::clean::clean_terminal_output(&String::from_utf8_lossy(stdout));
    let stderr = crate::clean::clean_terminal_output(&String::from_utf8_lossy(stderr));
    if !stderr.is_empty() {
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str("[stderr]\n");
        result.push_str(&stderr);
    }
    result
}

/// True the first time this process sees `warning`.
///
/// The no-bubblewrap fallback warning was appended to every command's output
/// (~40 tokens each on Windows/macOS, where bwrap never exists). The model
/// needs it once; later outputs stay clean.
pub fn first_sighting(warning: &str) -> bool {
    let mut seen = SEEN_WARNINGS.lock().unwrap_or_else(|e| e.into_inner());
    seen.insert(warning.to_string())
}

/// Warnings already shown this process (see [`first_sighting`]).
pub(crate) static SEEN_WARNINGS: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

fn append_sandbox_warning(result: &mut String, warning: &str) {
    if !result.is_empty() {
        result.push('\n');
    }
    result.push_str("[sandbox] ");
    result.push_str(warning);
}

#[cfg(test)]
pub(crate) fn append_sandbox_warning_for_test(result: &mut String, warning: &str) {
    append_sandbox_warning(result, warning);
}

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("{0}")]
    Unavailable(String),
    #[error("sandbox I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("working directory is invalid: {0}")]
    BadWorkingDir(String),
    /// Seconds allowed, and what the command had printed by then.
    #[error("command timed out after {0} seconds")]
    TimedOut(u64, String),
}

pub fn prepare(request: &SandboxRequest) -> Result<PreparedCommand, SandboxError> {
    prepare_with(request, crate::workspace_backend())
}

/// Same as [`prepare`] but the caller supplies the workspace backend
/// ([`Backend::Host`] for none). Tests use this to hit every branch on any
/// host.
pub fn prepare_with(
    request: &SandboxRequest,
    workspace: Backend,
) -> Result<PreparedCommand, SandboxError> {
    let mut prepared = prepare_backend(request, workspace)?;
    prepared.env = crate::scratch::scratch_env(&request.working_dir);
    Ok(prepared)
}

/// Why `sandbox=workspace` fell through. Only Linux has something to
/// install: the old "requires bubblewrap on Linux" text read as a fix to
/// apply on Windows and macOS.
#[cfg(target_os = "linux")]
const WORKSPACE_UNAVAILABLE: &str =
    "sandbox=workspace requires bubblewrap (`bwrap`); it is not installed on this host";
#[cfg(target_os = "macos")]
const WORKSPACE_UNAVAILABLE: &str =
    "sandbox=workspace needs /usr/bin/sandbox-exec, which is missing on this host";
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const WORKSPACE_UNAVAILABLE: &str = "sandbox=workspace needs Linux (bubblewrap) or macOS (Seatbelt); this host has no workspace sandbox";

fn prepare_backend(
    request: &SandboxRequest,
    workspace: Backend,
) -> Result<PreparedCommand, SandboxError> {
    let cwd = resolve_working_dir(&request.working_dir)?;

    match request.settings.mode {
        SandboxMode::Off => Ok(host::prepare_host(&request.command, cwd, None)),
        SandboxMode::Workspace => match workspace {
            Backend::Bubblewrap => {
                bwrap::prepare_bwrap(&request.command, &cwd, request.settings.network)
            }
            Backend::Seatbelt => Ok(seatbelt::prepare_seatbelt(
                &request.command,
                &cwd,
                request.settings.network,
            )),
            Backend::Host => {
                let msg = WORKSPACE_UNAVAILABLE.to_string();
                match request.settings.fallback {
                    SandboxFallback::Deny => Err(SandboxError::Unavailable(msg)),
                    SandboxFallback::Allow => {
                        // Same message every command: log it once, not per call.
                        if first_sighting(&msg) {
                            tracing::warn!("{msg}; running on host (sandbox_fallback=allow)");
                        }
                        Ok(host::prepare_host(
                            &request.command,
                            cwd,
                            Some(format!("{msg}; ran on host (sandbox_fallback=allow)")),
                        ))
                    }
                }
            }
        },
    }
}

pub fn run(request: &SandboxRequest) -> Result<SandboxOutcome, SandboxError> {
    run_timeout(request, None)
}

/// Like [`run`] but kill the process group if `timeout` elapses.
///
/// Dropping a `spawn_blocking` future does **not** stop `Command::output()`.
/// The timeout must live inside this spawn so the child (and its group) die.
pub fn run_timeout(
    request: &SandboxRequest,
    timeout: Option<Duration>,
) -> Result<SandboxOutcome, SandboxError> {
    run_with_timeout(request, crate::workspace_backend(), timeout)
}

#[cfg(test)]
pub(crate) fn run_with(
    request: &SandboxRequest,
    workspace: Backend,
) -> Result<SandboxOutcome, SandboxError> {
    run_with_timeout(request, workspace, None)
}

pub(crate) fn run_with_timeout(
    request: &SandboxRequest,
    workspace: Backend,
    timeout: Option<Duration>,
) -> Result<SandboxOutcome, SandboxError> {
    let prepared = prepare_with(request, workspace)?;
    let output = spawn_capture_timeout(&prepared, timeout)?;
    Ok(SandboxOutcome {
        backend: prepared.backend,
        warning: prepared.warning,
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

#[cfg(test)]
pub(crate) fn spawn_capture(prepared: &PreparedCommand) -> Result<Output, SandboxError> {
    spawn_capture_timeout(prepared, None)
}

pub(crate) fn spawn_capture_timeout(
    prepared: &PreparedCommand,
    timeout: Option<Duration>,
) -> Result<Output, SandboxError> {
    let mut cmd = Command::new(&prepared.program);
    cmd.args(&prepared.args)
        .current_dir(&prepared.working_dir)
        .envs(prepared.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    whycodes_core::secret_env::strip_std_command_secrets(&mut cmd);
    configure_new_process_group(&mut cmd);
    let child = cmd.spawn()?;
    let Some(limit) = timeout.filter(|d| !d.is_zero()) else {
        return Ok(child.wait_with_output()?);
    };
    let mut child = child;
    // Windows has no process groups: a Job Object lets the timeout reach the
    // shell's children too.
    #[cfg(windows)]
    let tree = {
        use std::os::windows::io::AsRawHandle;
        crate::ProcessTree::adopt(child.as_raw_handle())
    };
    match wait_child_timeout(&mut child, limit)? {
        WaitResult::Done(output) => Ok(output),
        WaitResult::TimedOut(secs, out, err) => {
            #[cfg(windows)]
            if let Some(tree) = &tree {
                tree.kill();
            }
            kill_process_group(&mut child);
            ignore_io(child.wait(), "wait after timeout kill");
            let drain_until = Instant::now() + PIPE_DRAIN_GRACE;
            let (stdout, _) = finish_pipe(out, drain_until);
            let (stderr, _) = finish_pipe(err, drain_until);
            Err(SandboxError::TimedOut(secs, shown_output(&stdout, &stderr)))
        }
    }
}

pub(crate) enum WaitResult {
    Done(Output),
    /// The pipes are read after the kill: until then they may stay open.
    TimedOut(u64, Option<PipeReader>, Option<PipeReader>),
}

/// After the shell exits, keep reading its pipes this long. A process it left
/// running (`server &`) holds them open, and EOF would never come.
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(2);

const PIPE_HELD_NOTE: &[u8] =
    b"\n[stopped reading output: a process this command started still holds it open]\n";

/// Most bytes kept from one pipe. A command that never stops printing
/// (`yes`, a runaway loop) would otherwise grow the buffer until the timeout,
/// or until memory runs out. The head and the tail are kept; the middle is
/// counted and dropped. Spilled tool results keep head and tail too.
pub(crate) const OUTPUT_CAP: usize = 8 * 1024 * 1024;

/// Bytes read so far, shared with the reader thread, capped at `cap`.
#[derive(Clone)]
pub(crate) struct SharedBuf {
    pub(crate) inner: Arc<Mutex<CappedBytes>>,
}

#[derive(Default)]
pub(crate) struct CappedBytes {
    cap: usize,
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    dropped: u64,
}

impl Default for SharedBuf {
    fn default() -> Self {
        Self::with_cap(OUTPUT_CAP)
    }
}

impl SharedBuf {
    pub(crate) fn with_cap(cap: usize) -> Self {
        let bytes = CappedBytes {
            cap,
            ..CappedBytes::default()
        };
        Self {
            inner: Arc::new(Mutex::new(bytes)),
        }
    }

    pub(crate) fn take(&self) -> Vec<u8> {
        let mut bytes = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = std::mem::take(&mut bytes.head);
        if bytes.dropped > 0 {
            let note = format!(
                "
[{} bytes of output dropped]
",
                bytes.dropped
            );
            out.extend_from_slice(note.as_bytes());
        }
        out.extend(bytes.tail.drain(..));
        bytes.dropped = 0;
        out
    }
}

impl CappedBytes {
    fn push(&mut self, mut bytes: &[u8]) {
        let head_cap = self.cap / 2;
        let room = head_cap.saturating_sub(self.head.len());
        let (first, rest) = bytes.split_at(room.min(bytes.len()));
        self.head.extend_from_slice(first);
        bytes = rest;
        let tail_cap = self.cap - head_cap;
        if bytes.len() > tail_cap {
            let skip = bytes.len() - tail_cap;
            self.dropped += (skip + self.tail.len()) as u64;
            self.tail.clear();
            bytes = &bytes[skip..];
        }
        let overflow = (self.tail.len() + bytes.len()).saturating_sub(tail_cap);
        self.tail.drain(..overflow);
        self.dropped += overflow as u64;
        self.tail.extend(bytes);
    }
}

impl std::io::Write for SharedBuf {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut buf = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        buf.push(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A pipe drained on its own thread; `done` disconnects at EOF.
pub(crate) struct PipeReader {
    buf: SharedBuf,
    done: mpsc::Receiver<()>,
}

type Pipe = Box<dyn std::io::Read + Send>;

fn boxed_pipe<R: std::io::Read + Send + 'static>(pipe: Option<R>) -> Option<Pipe> {
    pipe.map(|p| Box::new(p) as Pipe)
}

/// Not generic over the pipe type: the coverage summary counts lines per
/// instantiation, and stdout/stderr would each miss a branch.
fn spawn_pipe_reader(pipe: Option<Pipe>, what: &'static str) -> Option<PipeReader> {
    let mut pipe = pipe?;
    let buf = SharedBuf::default();
    let mut sink = buf.clone();
    let (tx, done) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        ignore_io(std::io::copy(&mut pipe, &mut sink).map(drop), what);
        drop(tx);
    });
    Some(PipeReader { buf, done })
}

/// The bytes read by `deadline`, and whether the pipe reached EOF.
fn finish_pipe(reader: Option<PipeReader>, deadline: Instant) -> (Vec<u8>, bool) {
    let Some(reader) = reader else {
        return (Vec::new(), true);
    };
    let wait = deadline.saturating_duration_since(Instant::now());
    let closed = reader.done.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Disconnected);
    (reader.buf.take(), closed)
}

pub(crate) fn wait_child_timeout(
    child: &mut Child,
    limit: Duration,
) -> Result<WaitResult, SandboxError> {
    let out = spawn_pipe_reader(boxed_pipe(child.stdout.take()), "drain stdout");
    let err = spawn_pipe_reader(boxed_pipe(child.stderr.take()), "drain stderr");

    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait()? {
            Some(status) => {
                let drain_until = Instant::now() + PIPE_DRAIN_GRACE;
                let (stdout, out_closed) = finish_pipe(out, drain_until);
                let (mut stderr, err_closed) = finish_pipe(err, drain_until);
                if !(out_closed && err_closed) {
                    stderr.extend_from_slice(PIPE_HELD_NOTE);
                }
                return Ok(WaitResult::Done(Output {
                    status,
                    stdout,
                    stderr,
                }));
            }
            None => {
                if Instant::now() >= deadline {
                    return Ok(WaitResult::TimedOut(limit.as_secs().max(1), out, err));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Log and swallow I/O that is already on a best-effort path (timeout kill,
/// pipe drain). Extracted so the 100% line floor can hit the error arm.
pub(crate) fn ignore_io<T>(result: std::io::Result<T>, what: &'static str) {
    if let Err(e) = result {
        tracing::debug!(error = %e, context = what, "sandbox io");
    }
}

/// `setpgid(0, 0)` so timeout can SIGKILL bash + grandchildren.
///
/// Pulled out of `pre_exec`: llvm-cov does not attribute the forked child
/// closure, which would fail the crate's 100% line floor.
#[cfg(unix)]
pub(crate) fn own_process_group() -> std::io::Result<()> {
    unsafe {
        libc::setpgid(0, 0);
    }
    Ok(())
}

fn configure_new_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(own_process_group);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
}

/// Kill `pid` and every process in its group (Unix). No-op on other platforms
/// besides what the caller does with `Child::kill`.
///
/// Under bubblewrap the command is in a group of its own (`--new-session`), so
/// that group is killed too.
pub fn kill_pid_group(pid: u32) {
    #[cfg(target_os = "linux")]
    for command in bwrap_children(pid) {
        unsafe {
            libc::kill(-command, libc::SIGKILL);
        }
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// The processes `pid` started, if `pid` is bubblewrap. Any other program's
/// children share its group unless they left it on purpose (`setsid server`).
#[cfg(target_os = "linux")]
fn bwrap_children(pid: u32) -> Vec<i32> {
    let read = |file: &str| std::fs::read_to_string(format!("/proc/{pid}/{file}"));
    if read("comm").unwrap_or_default().trim_end() != "bwrap" {
        return Vec::new();
    }
    let children = read(&format!("task/{pid}/children")).unwrap_or_default();
    children
        .split_whitespace()
        .flat_map(str::parse::<i32>)
        .collect()
}

/// Whether `pid`'s process group still has a member (Unix). Always false on
/// other platforms.
pub fn pid_group_alive(pid: u32) -> bool {
    #[cfg(unix)]
    let alive = unsafe { libc::kill(-(pid as i32), 0) == 0 };
    #[cfg(not(unix))]
    let alive = {
        let _ = pid;
        false
    };
    alive
}

fn kill_process_group(child: &mut Child) {
    kill_pid_group(child.id());
    ignore_io(child.kill(), "kill child after timeout");
}

fn resolve_working_dir(path: &Path) -> Result<PathBuf, SandboxError> {
    if !path.exists() {
        return Ok(path.to_path_buf());
    }
    canonicalize_or_bad(path)
}

pub(crate) fn canonicalize_or_bad(path: &Path) -> Result<PathBuf, SandboxError> {
    std::fs::canonicalize(path).map_err(|e| bad_working_dir(path, e))
}

fn bad_working_dir(path: &Path, e: std::io::Error) -> SandboxError {
    SandboxError::BadWorkingDir(format!("{}: {e}", path.display()))
}

#[cfg(test)]
pub(crate) fn bad_working_dir_for_test(path: &Path, e: std::io::Error) -> SandboxError {
    bad_working_dir(path, e)
}
