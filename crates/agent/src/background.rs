//! Background shell jobs for agent automation (FEATURES §11).
//!
//! Long-running shell commands can return immediately with a job id; output is
//! buffered and available via the `bg` tool / `/bg` slash. Completions notify
//! via an optional listener (`TurnEvent::Background`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use whycodes_core::SandboxSettings;
use whycodes_sandbox::{
    PreparedCommand, SandboxError, SandboxRequest, kill_pid_group, pid_group_alive, prepare,
};

/// Recover from a poisoned mutex instead of aborting (`panic = "abort"` in release).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Soft cap on concurrent running jobs.
pub const DEFAULT_MAX_BACKGROUND_JOBS: usize = 8;

/// Keep at most this many bytes of combined stdout/stderr per job.
pub const MAX_JOB_OUTPUT_BYTES: usize = 64 * 1024;

/// Stop growing a job's scratch log at this size; memory keeps the tail.
pub const MAX_JOB_LOG_BYTES: u64 = 64 * 1024 * 1024;

/// Finished jobs retained for `/bg` / `bg list` after exit.
const RETAIN_FINISHED: usize = 16;

/// After the shell exits, wait this long for its pipes to end. A process it
/// left running (`server &`) holds them open, and EOF would never come.
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// How often a job that writes straight to its log is read back.
const LOG_POLL: Duration = Duration::from_millis(100);

/// The same wait for such a job: time for a server's first lines.
const LEFTOVER_GRACE: Duration = Duration::from_secs(1);

fn leftover_note(id: &str) -> String {
    format!(
        "\n[a process this command started is still running; its later output: read proc://{id}]\n"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Done,
    Failed,
    Killed,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Killed => "killed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BackgroundEvent {
    pub id: String,
    pub status: JobStatus,
    pub summary: String,
}

pub type BackgroundListener = Arc<dyn Fn(BackgroundEvent) + Send + Sync>;

/// A job's end as the model is told about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSnapshotWithOutput {
    pub id: String,
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub output: String,
}

/// Characters of output a completion notice carries (the newest).
const NOTICE_CHARS: usize = 4_000;

impl JobSnapshotWithOutput {
    /// The message that tells the model this job ended.
    pub fn notice(&self) -> String {
        let shown = self.display();
        let count = shown.chars().count();
        let tail: String = shown
            .chars()
            .skip(count.saturating_sub(NOTICE_CHARS))
            .collect();
        let cut = if count > NOTICE_CHARS {
            format!(
                "[last {NOTICE_CHARS} chars; full log: read proc://{}]\n",
                self.id
            )
        } else {
            String::new()
        };
        format!(
            "Background job `{}` finished ({}). Output:\n{cut}{tail}",
            self.id,
            self.status.as_str()
        )
    }

    /// Output as a finished foreground shell shows it: terminal noise
    /// cleaned, a pointer to the full log when the head was dropped, and the
    /// exit code of a failure.
    pub fn display(&self) -> String {
        let mut text = whycodes_sandbox::clean_terminal_output(&self.output);
        if text.starts_with('…') {
            text.insert_str(
                0,
                &format!(
                    "[earlier output dropped past {} KB; full log: read proc://{}]\n",
                    MAX_JOB_OUTPUT_BYTES / 1024,
                    self.id
                ),
            );
        }
        let code = self
            .exit_code
            .map_or_else(|| "none".to_string(), |c| c.to_string());
        match self.status {
            JobStatus::Done if text.trim().is_empty() => {
                format!("Command executed successfully (exit code: {code})")
            }
            JobStatus::Failed => {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&format!("(exit code: {code})"));
                text
            }
            _ => text,
        }
    }
}

#[derive(Debug, Clone)]
pub struct JobSnapshot {
    pub id: String,
    pub label: String,
    pub status: JobStatus,
    pub elapsed: Duration,
    pub output_len: usize,
    pub exit_code: Option<i32>,
}

struct JobInner {
    id: String,
    label: String,
    status: JobStatus,
    started: Instant,
    finished: Option<Instant>,
    output: String,
    exit_code: Option<i32>,
    kill_flag: Arc<AtomicBool>,
    /// Shell pid (= its process group) while it runs and is not yet reaped,
    /// so `kill` can signal the group without waiting for the job task.
    pid: Option<u32>,
    /// Windows has no process groups: the shell's Job Object, same lifetime
    /// as `pid`, so `kill` reaches the processes it started.
    #[cfg(windows)]
    tree: Option<whycodes_sandbox::ProcessTree>,
    /// The model has seen how this job ended (a completion notice, `wait`,
    /// `bg read`, or it killed the job): no notice is injected for it.
    completion_delivered: bool,
    /// Detached stdout/stderr under `.whycodes/scratch/<id>.log`.
    log: Option<ScratchLog>,
}

/// Shared registry of background shell jobs for one agent/session.
#[derive(Clone)]
pub struct BackgroundRegistry {
    inner: Arc<RegistryInner>,
}

struct RegistryInner {
    next_id: AtomicU64,
    jobs: Mutex<HashMap<String, Arc<Mutex<JobInner>>>>,
    /// Order of job ids for list (newest last).
    order: Mutex<Vec<String>>,
    max_jobs: AtomicU64,
    listener: Mutex<Option<BackgroundListener>>,
    /// Woken on every finish or kill (each goes through `emit`).
    changed: tokio::sync::Notify,
    /// See [`BackgroundRegistry::keep_jobs_on_exit`].
    keep_on_exit: AtomicBool,
}

impl std::fmt::Debug for BackgroundRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.running_count();
        f.debug_struct("BackgroundRegistry")
            .field("running", &n)
            .finish()
    }
}

impl Default for BackgroundRegistry {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_BACKGROUND_JOBS)
    }
}

impl BackgroundRegistry {
    pub fn new(max_jobs: usize) -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                next_id: AtomicU64::new(1),
                jobs: Mutex::new(HashMap::new()),
                order: Mutex::new(Vec::new()),
                max_jobs: AtomicU64::new(max_jobs.max(1) as u64),
                listener: Mutex::new(None),
                changed: tokio::sync::Notify::new(),
                keep_on_exit: AtomicBool::new(false),
            }),
        }
    }

    /// Update concurrent-job ceiling (e.g. after config load).
    pub fn set_max_jobs(&self, max_jobs: usize) {
        self.inner
            .max_jobs
            .store(max_jobs.max(1) as u64, Ordering::Relaxed);
    }

    pub fn max_jobs(&self) -> usize {
        self.inner.max_jobs.load(Ordering::Relaxed) as usize
    }

    /// Jobs started from now on outlive this process. For one-shot runs: a
    /// server the task asked for must still answer after the answer is
    /// printed. Such a job writes to its log file instead of a pipe, because
    /// a pipe breaks when its reader exits and the next write kills the job.
    pub fn keep_jobs_on_exit(&self) {
        self.inner.keep_on_exit.store(true, Ordering::Relaxed);
    }

    /// The running jobs a one-shot run leaves behind, for its last lines.
    pub fn kept_jobs_notice(&self) -> Option<String> {
        if !self.inner.keep_on_exit.load(Ordering::Relaxed) {
            return None;
        }
        let jobs = lock(&self.inner.jobs);
        let order = lock(&self.inner.order);
        let mut lines = Vec::new();
        for job in order.iter().filter_map(|id| jobs.get(id)) {
            let g = lock(job);
            if let (JobStatus::Running, Some(pid)) = (g.status, g.pid) {
                lines.push(format!("Left running: {} (pid {pid}) {}", g.id, g.label));
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    pub fn set_listener(&self, listener: Option<BackgroundListener>) {
        *lock(&self.inner.listener) = listener;
    }

    pub fn running_count(&self) -> usize {
        let jobs = lock(&self.inner.jobs);
        jobs.values()
            .filter(|j| lock(j).status == JobStatus::Running)
            .count()
    }

    pub fn list(&self) -> Vec<JobSnapshot> {
        // `jobs` before `order`, as in `start_prepared`; the reverse deadlocks.
        let jobs = lock(&self.inner.jobs);
        let order = lock(&self.inner.order);
        let mut out = Vec::new();
        for id in order.iter() {
            let Some(j) = jobs.get(id) else {
                continue;
            };
            let g = lock(j);
            let elapsed = job_elapsed(g.finished, g.started);
            out.push(JobSnapshot {
                id: g.id.clone(),
                label: g.label.clone(),
                status: g.status,
                elapsed,
                output_len: g.output.len(),
                exit_code: g.exit_code,
            });
        }
        out
    }

    pub fn read(&self, id: &str, max_chars: usize) -> Result<String, String> {
        let jobs = lock(&self.inner.jobs);
        let job = jobs
            .get(id)
            .ok_or_else(|| format!("unknown background job `{id}`"))?;
        let mut g = lock(job);
        if g.status != JobStatus::Running {
            g.completion_delivered = true;
        }
        // The exit code is here too: live runs had the model call `bg list`
        // after `bg read` only to learn it.
        let state = match g.exit_code {
            Some(code) => format!("{} (exit {code})", g.status.as_str()),
            None => g.status.as_str().to_string(),
        };
        let text = whycodes_sandbox::clean_terminal_output(&g.output);
        let count = text.chars().count();
        if max_chars == 0 || count <= max_chars {
            return Ok(format!("[{} {state}] {}\n{text}", g.id, g.label));
        }
        let tail: String = text.chars().skip(count - max_chars).collect();
        Ok(format!(
            "[{} {state}] {}\n…(truncated)\n{tail}",
            g.id, g.label
        ))
    }

    pub fn kill(&self, id: &str) -> Result<String, String> {
        let jobs = lock(&self.inner.jobs);
        let job = jobs
            .get(id)
            .ok_or_else(|| format!("unknown background job `{id}`"))?
            .clone();
        drop(jobs);
        let mut g = lock(&job);
        if g.status != JobStatus::Running {
            return Ok(format!("job `{}` already {}", g.id, g.status.as_str()));
        }
        g.kill_flag.store(true, Ordering::SeqCst);
        // Signal the group now: at teardown the runtime may drop the job task
        // before it runs, and kill_on_drop reaches the shell only.
        kill_child_group(g.pid.take());
        #[cfg(windows)]
        if let Some(tree) = g.tree.take() {
            tree.kill();
        }
        // Wait loop in the spawn task observes the flag and start_kill()s the child.
        g.status = JobStatus::Killed;
        g.finished = Some(Instant::now());
        // Whoever killed it knows; no "finished (killed)" notice follows.
        g.completion_delivered = true;
        let id = g.id.clone();
        let label = g.label.clone();
        drop(g);
        self.emit(BackgroundEvent {
            id: id.clone(),
            status: JobStatus::Killed,
            summary: format!("killed: {label}"),
        });
        Ok(format!("killed background job `{id}`"))
    }

    /// Kill every running job (session teardown).
    pub fn kill_all(&self) {
        let ids: Vec<String> = self
            .list()
            .into_iter()
            .filter(|j| j.status == JobStatus::Running)
            .map(|j| j.id)
            .collect();
        for id in ids {
            note_kill_result(self.kill(&id), &id);
        }
    }

    /// Start a shell command in the background. Returns job id.
    pub fn start_shell(
        &self,
        command: &str,
        working_dir: PathBuf,
        sandbox: SandboxSettings,
        label: Option<String>,
    ) -> Result<String, String> {
        let max = self.max_jobs();
        if self.running_count() >= max {
            return Err(format!(
                "too many background jobs (max {max}); kill one with `bg` action=kill"
            ));
        }

        let request = SandboxRequest {
            command: command.to_string(),
            working_dir,
            settings: sandbox,
        };
        self.start_prepared(command, label, prepare_job(&request))
    }

    /// Wait until `id` leaves `Running` or `timeout` elapses. Does not observe
    /// other jobs — a different completion cannot detach this wait.
    pub async fn wait_until_idle(&self, id: &str, timeout: Duration) -> JobStatus {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            // Registered before the status read, so a finish in between still wakes us.
            let changed = self.inner.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let status = {
                let jobs = lock(&self.inner.jobs);
                jobs.get(id).map(|j| lock(j).status)
            };
            match status {
                None => return JobStatus::Failed,
                Some(JobStatus::Running) => {
                    if tokio::time::timeout_at(deadline, changed).await.is_err() {
                        return JobStatus::Running;
                    }
                }
                Some(st) => return st,
            }
        }
    }

    /// Return when any job finishes or is killed, or after `max`.
    pub async fn changed_within(&self, max: Duration) {
        drop(tokio::time::timeout(max, self.inner.changed.notified()).await);
    }

    /// Last lines of output for a running handle (truncated).
    pub fn tail(&self, id: &str, max_chars: usize) -> String {
        self.read(id, max_chars).unwrap_or_default()
    }

    /// Finished jobs whose end the model has not seen yet, oldest first.
    /// Jobs started with `background: true` are included: without a notice
    /// the model only learnt that its test run ended by polling.
    pub fn take_completions(&self) -> Vec<JobSnapshotWithOutput> {
        let jobs = lock(&self.inner.jobs);
        let order = lock(&self.inner.order);
        let mut out = Vec::new();
        for id in order.iter() {
            let Some(job) = jobs.get(id) else {
                continue;
            };
            let mut g = lock(job);
            if g.completion_delivered || g.status == JobStatus::Running {
                continue;
            }
            g.completion_delivered = true;
            out.push(JobSnapshotWithOutput {
                id: g.id.clone(),
                status: g.status,
                exit_code: g.exit_code,
                output: g.output.clone(),
            });
        }
        out
    }

    /// How a job ended and its output (the in-memory tail), if it exists.
    pub fn output(&self, id: &str) -> Option<JobSnapshotWithOutput> {
        let jobs = lock(&self.inner.jobs);
        let g = lock(jobs.get(id)?);
        Some(JobSnapshotWithOutput {
            id: g.id.clone(),
            status: g.status,
            exit_code: g.exit_code,
            output: g.output.clone(),
        })
    }

    /// The model saw this job's end another way (a finished foreground
    /// `bash`, `wait`): do not inject it again.
    pub fn mark_delivered(&self, id: &str) {
        let jobs = lock(&self.inner.jobs);
        if let Some(job) = jobs.get(id) {
            lock(job).completion_delivered = true;
        }
    }

    #[allow(clippy::question_mark)]
    fn start_prepared(
        &self,
        command: &str,
        label: Option<String>,
        prepared: Result<PreparedCommand, String>,
    ) -> Result<String, String> {
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(e) => return Err(e),
        };

        let (id, log) = claim_job_log(&self.inner.next_id, &prepared.working_dir);
        let label = nonempty_or_truncated(label, command);
        let kill_flag = Arc::new(AtomicBool::new(false));

        let job = Arc::new(Mutex::new(JobInner {
            id: id.clone(),
            label: label.clone(),
            status: JobStatus::Running,
            started: Instant::now(),
            finished: None,
            output: String::new(),
            exit_code: None,
            kill_flag: Arc::clone(&kill_flag),
            pid: None,
            #[cfg(windows)]
            tree: None,
            completion_delivered: false,
            log,
        }));

        {
            let mut jobs = lock(&self.inner.jobs);
            jobs.insert(id.clone(), Arc::clone(&job));
            let mut order = lock(&self.inner.order);
            order.push(id.clone());
            // Prune old finished beyond retain count.
            self.prune_locked(&mut jobs, &mut order);
        }

        let reg = self.clone();
        let job_for_task = Arc::clone(&job);
        let id_for_task = id.clone();
        let label_for_task = label.clone();
        let program = prepared.program.clone();
        let args = prepared.args.clone();
        let cwd = prepared.working_dir.clone();
        let env = prepared.env.clone();
        let warning = prepared.warning.clone();

        tokio::spawn(async move {
            run_background_job(
                reg,
                job_for_task,
                id_for_task,
                label_for_task,
                program,
                args,
                cwd,
                env,
                warning,
                kill_flag,
            )
            .await;
        });

        Ok(id)
    }

    fn emit(&self, ev: BackgroundEvent) {
        self.inner.changed.notify_waiters();
        if let Some(ref f) = *lock(&self.inner.listener) {
            f(ev);
        }
    }

    #[cfg(test)]
    pub(crate) fn emit_for_test(&self, ev: BackgroundEvent) {
        self.emit(ev);
    }

    fn prune_locked(
        &self,
        jobs: &mut HashMap<String, Arc<Mutex<JobInner>>>,
        order: &mut Vec<String>,
    ) {
        // A finished job the model has not heard about yet stays until its
        // notice is taken, or the notice would be lost.
        let finished: Vec<String> = order
            .iter()
            .filter(|id| {
                jobs.get(id.as_str())
                    .map(|j| {
                        let g = lock(j);
                        g.status != JobStatus::Running && g.completion_delivered
                    })
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        if finished.len() <= RETAIN_FINISHED {
            return;
        }
        let drop_n = finished.len() - RETAIN_FINISHED;
        for id in finished.into_iter().take(drop_n) {
            jobs.remove(&id);
            order.retain(|x| x != &id);
        }
    }
}

fn truncate_label(s: &str, max: usize) -> String {
    let t = s.trim().replace('\n', " ");
    if t.chars().count() <= max {
        return t;
    }
    let kept: String = t.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

#[allow(clippy::too_many_arguments)]
async fn run_background_job(
    reg: BackgroundRegistry,
    job: Arc<Mutex<JobInner>>,
    id: String,
    label: String,
    program: String,
    mut args: Vec<String>,
    cwd: PathBuf,
    env: Vec<(String, std::ffi::OsString)>,
    warning: Option<String>,
    kill_flag: Arc<AtomicBool>,
) {
    let keep = reg.inner.keep_on_exit.load(Ordering::Relaxed);
    if keep {
        // Bubblewrap would end the job with this process.
        args.retain(|a| a != "--die-with-parent");
    }
    // The no-bubblewrap fallback warning is the same for every job; the model
    // needs it once per process, like foreground shell output.
    if let Some(ref w) = warning
        && whycodes_sandbox::first_sighting(w)
    {
        append_output(&job, &format!("[sandbox] {w}\n"));
    }

    let mut cmd = tokio::process::Command::new(&program);
    cmd.args(&args)
        .current_dir(&cwd)
        .envs(env)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(!keep);
    let log_path = match keep.then(|| write_to_log(&job)).flatten() {
        Some((path, out, err)) => {
            cmd.stdout(out).stderr(err);
            Some(path)
        }
        None => None,
    };
    whycodes_core::secret_env::strip_secret_env_vars(|name| {
        cmd.env_remove(name);
    });
    #[cfg(unix)]
    {
        // Own process group so `bg` kill / drop reaps grandchildren.
        cmd.process_group(0);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            finalize_job(
                &reg,
                &job,
                &id,
                JobStatus::Failed,
                None,
                &format!("spawn failed: {e}"),
            );
            return;
        }
    };

    let pid = child.id();
    lock(&job).pid = pid;
    #[cfg(windows)]
    {
        lock(&job).tree = child
            .raw_handle()
            .and_then(whycodes_sandbox::ProcessTree::adopt);
    }
    let shell_ended = Arc::new(tokio::sync::Notify::new());
    let to_log = log_path.is_some();
    let out_task = match log_path {
        Some(path) => tokio::spawn(follow_log(path, Arc::clone(&job), Arc::clone(&shell_ended))),
        None => spawn_pipe_task(boxed_reader(child.stdout.take()), Arc::clone(&job)),
    };
    let err_task = spawn_pipe_task(boxed_reader(child.stderr.take()), Arc::clone(&job));

    let status = loop {
        if kill_flag.load(Ordering::SeqCst) {
            kill_child_group(child.id());
            // Kill/wait errors are best-effort: the child may already have exited.
            let kill = child.start_kill();
            let reaped = child.wait().await;
            drop((kill, reaped));
            break None;
        }
        match tokio::time::timeout(Duration::from_millis(200), child.wait()).await {
            Ok(wait) => break wait_status(wait, &job),
            Err(_timeout) => continue,
        }
    };
    // Reaped: the pid may be reused, so `kill` must not signal it any more.
    lock(&job).pid = None;
    #[cfg(windows)]
    {
        lock(&job).tree = None;
    }

    let left_running = || to_log && pid.is_some_and(pid_group_alive);
    if left_running() {
        tokio::time::sleep(LEFTOVER_GRACE).await;
    }
    shell_ended.notify_one();
    let drain_until = tokio::time::Instant::now() + PIPE_DRAIN_GRACE;
    let out_held = join_pipe_task(out_task, drain_until, "background stdout task skipped").await;
    let err_held = join_pipe_task(err_task, drain_until, "background stderr task skipped").await;
    if out_held || err_held || left_running() {
        append_output(&job, &leftover_note(&id));
    }

    if kill_flag.load(Ordering::SeqCst) {
        finalize_job(&reg, &job, &id, JobStatus::Killed, None, &label);
        return;
    }

    let (st, code) = job_status_from_wait(status);
    let summary = exit_summary(label, code);
    finalize_job(&reg, &job, &id, st, code, &summary);
}

fn job_elapsed(finished: Option<Instant>, started: Instant) -> Duration {
    match finished {
        Some(f) => f.saturating_duration_since(started),
        None => started.elapsed(),
    }
}

fn nonempty_or_truncated(label: Option<String>, command: &str) -> String {
    match label {
        Some(s) if !s.trim().is_empty() => s,
        _ => truncate_label(command, 72),
    }
}

fn kill_child_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        kill_pid_group(pid);
    }
}

pub(crate) fn note_kill_result(result: Result<String, String>, id: &str) {
    match result {
        Ok(_) => {}
        Err(e) => tracing::debug!(error = %e, %id, "background kill skipped"),
    }
}

fn exit_summary(label: String, code: Option<i32>) -> String {
    match code {
        Some(c) => format!("{label} (exit {c})"),
        None => label,
    }
}

fn wait_status(
    wait: Result<std::process::ExitStatus, std::io::Error>,
    job: &Arc<Mutex<JobInner>>,
) -> Option<std::process::ExitStatus> {
    match wait {
        Ok(st) => Some(st),
        Err(e) => {
            append_output(job, &format!("\nwait error: {e}\n"));
            None
        }
    }
}

fn job_status_from_wait(status: Option<std::process::ExitStatus>) -> (JobStatus, Option<i32>) {
    match status {
        Some(s) if s.success() => (JobStatus::Done, s.code()),
        Some(s) => (JobStatus::Failed, s.code()),
        None => (JobStatus::Failed, None),
    }
}

fn prepare_job(request: &SandboxRequest) -> Result<PreparedCommand, String> {
    sandbox_prepare_result(prepare(request))
}

fn sandbox_prepare_result(
    result: Result<PreparedCommand, SandboxError>,
) -> Result<PreparedCommand, String> {
    match result {
        Ok(prepared) => Ok(prepared),
        Err(e) => Err(e.to_string()),
    }
}

fn append_output(job: &Arc<Mutex<JobInner>>, chunk: &str) {
    let mut g = lock(job);
    g.output.push_str(chunk);
    cap_job_output(&mut g.output);
    if let Some(log) = g.log.as_mut() {
        log.append(chunk);
    }
}

/// A job's `.whycodes/scratch/<id>.log`, opened once: reopening it and
/// reading its length for every chunk dominated noisy commands on Windows.
struct ScratchLog {
    file: std::fs::File,
    path: PathBuf,
    len: u64,
    /// The job writes the file itself; `append` only counts.
    written_by_job: bool,
}

impl ScratchLog {
    fn append(&mut self, chunk: &str) {
        if self.written_by_job {
            self.len += chunk.len() as u64;
            return;
        }
        if self.len >= MAX_JOB_LOG_BYTES {
            return;
        }
        match std::io::Write::write_all(&mut self.file, chunk.as_bytes()) {
            Ok(()) => self.len += chunk.len() as u64,
            Err(e) => tracing::debug!(error = %e, "background scratch write skipped"),
        }
    }
}

/// Takes the next job id whose log this call creates itself. Two sessions in
/// one project share `.whycodes/scratch/`: an id another one already logs
/// under is skipped instead of truncating its log.
fn claim_job_log(next_id: &AtomicU64, working_dir: &Path) -> (String, Option<ScratchLog>) {
    let dir = whycodes_core::project_scratch_dir(working_dir);
    loop {
        let id = format!("bg-{}", next_id.fetch_add(1, Ordering::SeqCst));
        let opened = whycodes_core::create_scratch_dir(working_dir).and_then(|_| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dir.join(format!("{id}.log")))
        });
        match opened {
            Ok(file) => {
                let path = dir.join(format!("{id}.log"));
                let log = ScratchLog {
                    file,
                    path,
                    len: 0,
                    written_by_job: false,
                };
                return (id, Some(log));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => continue,
            Err(e) => {
                tracing::debug!(error = %e, "background scratch log skipped");
                return (id, None);
            }
        }
    }
}

/// Hand the job's log to the job: its path and two append handles for stdout
/// and stderr. `None` without a log; the caller then uses pipes.
fn write_to_log(job: &Arc<Mutex<JobInner>>) -> Option<(PathBuf, std::fs::File, std::fs::File)> {
    let mut g = lock(job);
    let log = g.log.as_mut()?;
    let open = || {
        std::fs::OpenOptions::new()
            .append(true)
            .open(&log.path)
            .inspect_err(|e| tracing::debug!(error = %e, "job log not handed over"))
    };
    let (Ok(out), Ok(err)) = (open(), open()) else {
        return None;
    };
    log.written_by_job = true;
    Some((log.path.clone(), out, err))
}

/// Read back what a job writes to its log, until `ended` fires and the rest
/// has been read. A log past [`MAX_JOB_LOG_BYTES`] is emptied and starts over,
/// so a command that never stops printing cannot fill the disk.
async fn follow_log(path: PathBuf, job: Arc<Mutex<JobInner>>, ended: Arc<tokio::sync::Notify>) {
    use std::io::{Read, Seek};
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path);
    let mut file = match opened {
        Ok(file) => file,
        Err(e) => {
            tracing::debug!(error = %e, "job log not read back");
            return;
        }
    };
    let mut buf = vec![0u8; MAX_JOB_OUTPUT_BYTES];
    let mut pending = Vec::new();
    let mut at = 0u64;
    let mut last_pass = false;
    loop {
        while let Ok(n @ 1..) = file.read(&mut buf) {
            push_chunk(&job, &mut pending, &buf[..n]);
            at += n as u64;
            if at >= MAX_JOB_LOG_BYTES {
                // Not emptied: `at` stays, so the next chunk tries again.
                let emptied = file.set_len(0).and_then(|()| file.rewind());
                at = emptied.map_or(at, |()| 0);
            }
            tokio::task::yield_now().await;
        }
        if last_pass {
            break;
        }
        last_pass = tokio::time::timeout(LOG_POLL, ended.notified())
            .await
            .is_ok();
    }
    if !pending.is_empty() {
        append_output(&job, &String::from_utf8_lossy(&pending));
    }
}

fn cap_job_output(output: &mut String) {
    if output.len() <= MAX_JOB_OUTPUT_BYTES {
        return;
    }
    // Cut on a char boundary: draining inside one panics (abort in release).
    let mut excess = output.len() - MAX_JOB_OUTPUT_BYTES;
    while !output.is_char_boundary(excess) {
        excess += 1;
    }
    output.drain(..excess);
    prefix_ellipsis(output);
}

fn prefix_ellipsis(output: &mut String) {
    if output.starts_with('…') {
        return;
    }
    output.insert(0, '…');
}

type JobReader = Box<dyn tokio::io::AsyncRead + Unpin + Send>;

fn boxed_reader<R>(reader: Option<R>) -> Option<JobReader>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    reader.map(|r| Box::new(r) as JobReader)
}

fn spawn_pipe_task(
    reader: Option<JobReader>,
    job: Arc<Mutex<JobInner>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Some(out) = reader {
            pipe_to_job(out, &job).await;
        }
    })
}

/// Join a pipe reader by `deadline`; past it, return true (something still
/// holds the pipe open) and leave the reader running. Closing the pipe would
/// kill a server at its next write.
async fn join_pipe_task(
    mut task: tokio::task::JoinHandle<()>,
    deadline: tokio::time::Instant,
    skipped: &'static str,
) -> bool {
    match tokio::time::timeout_at(deadline, &mut task).await {
        Ok(joined) => {
            if let Err(e) = joined {
                let error = e.to_string();
                tracing::debug!(error = %error, "{skipped}");
            }
            false
        }
        Err(_elapsed) => true,
    }
}

async fn pipe_to_job(mut reader: JobReader, job: &Arc<Mutex<JobInner>>) {
    use tokio::io::AsyncReadExt;
    let mut buf = [0u8; 4096];
    // A read can end inside a multibyte char; its first bytes wait here for
    // the rest instead of turning into U+FFFD.
    let mut pending = Vec::new();
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                push_chunk(job, &mut pending, &buf[..n]);
            }
            Err(_read) => break,
        }
    }
    if !pending.is_empty() {
        append_output(job, &String::from_utf8_lossy(&pending));
    }
}

/// Append `bytes` as text; a char cut at their end waits in `pending`.
fn push_chunk(job: &Arc<Mutex<JobInner>>, pending: &mut Vec<u8>, bytes: &[u8]) {
    pending.extend_from_slice(bytes);
    let complete = complete_utf8_len(pending);
    append_output(job, &String::from_utf8_lossy(&pending[..complete]));
    pending.drain(..complete);
}

/// Length of `bytes` minus an incomplete UTF-8 sequence at its end. Invalid
/// bytes count as complete (they decode lossily right away).
fn complete_utf8_len(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        _complete_or_invalid => bytes.len(),
    }
}

/// A job whose in-memory tail was cut often fits again once cleaned: a test
/// run's thousands of `... ok` lines fold to three. Its complete log then
/// replaces the tail, so the model sees how the run started, not only its end.
fn restore_from_log(g: &mut JobInner) {
    if !g.output.starts_with('…') {
        return;
    }
    let Some(log) = g.log.as_ref() else {
        return;
    };
    if let Some(full) = cleaned_log_if_fits(&log.path, log.len) {
        g.output = full;
    }
}

/// The whole log, cleaned, when it was kept in full and cleaning brings it
/// under [`MAX_JOB_OUTPUT_BYTES`].
fn cleaned_log_if_fits(path: &Path, len: u64) -> Option<String> {
    // A log that reached its cap stopped recording: its end is missing.
    if len >= MAX_JOB_LOG_BYTES {
        return None;
    }
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) => {
            tracing::debug!(error = %e, "background log re-read skipped");
            return None;
        }
    };
    let text = whycodes_sandbox::clean_terminal_output(&String::from_utf8_lossy(&raw));
    (text.len() <= MAX_JOB_OUTPUT_BYTES).then_some(text)
}

fn finalize_job(
    reg: &BackgroundRegistry,
    job: &Arc<Mutex<JobInner>>,
    id: &str,
    status: JobStatus,
    exit_code: Option<i32>,
    summary: &str,
) {
    {
        let mut g = lock(job);
        // Don't overwrite Killed if already set by kill().
        if g.status == JobStatus::Killed {
            return;
        }
        g.status = status;
        g.exit_code = exit_code;
        g.finished = Some(Instant::now());
        restore_from_log(&mut g);
    }
    reg.emit(BackgroundEvent {
        id: id.to_string(),
        status,
        summary: summary.to_string(),
    });
}

#[cfg(test)]
#[path = "background_tests.rs"]
mod tests;
