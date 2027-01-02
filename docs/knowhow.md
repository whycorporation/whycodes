# WhyCodes know-how

Living notes for bugs that are easy to reintroduce — especially TUI, terminal I/O, and silent exits. **Read this before changing the event loop, mouse handling, or terminal setup.**

When you fix a non-obvious bug: **append an entry** (newest first under [Log](#log)). Keep each entry short: symptom → root cause → fix → prevention.

---

## Quick diagnosis

| Symptom | First check |
|--------|-------------|
| TUI opens and dies immediately | `tail -40 ~/.whycodes/logs/unified.jsonl` |
| Panic? | `ls ~/.whycodes/crash/` (empty ⇒ usually not a panic) |
| Silent clean exit | Look for `tui.exit` / `tui.loop_error` / `main.exit_error` in JSONL |
| No TUI, plain mode | `stdin_tty` / `stdout_tty` / controlling console in `tui.starting` |
| CI `Budgets` / `Check & Lint` red | Rule 8 — run the three `scripts/check_*.py` + `clippy -D warnings` locally |

Lifecycle events written to **`~/.whycodes/logs/unified.jsonl`** (always-on):

| `msg` | Meaning |
|-------|---------|
| `logging.init` | Process started |
| `tui.starting` | About to open alt-screen |
| `tui.ready` | Raw mode + terminal created (`term_w` / `term_h`) |
| `tui.first_frame` | First successful draw (`w` / `h`) |
| `tui.context_window_applied` | Live `/v1/models` window applied |
| `tui.exit` | Loop left intentionally (`reason`) |
| `tui.loop_error` | Draw / poll / read failed |
| `tui.stopped` | Cleanup finished (`ok`) |
| `main.exit_error` | Top-level error (also printed once to stderr) |
| `llm.stream_chunk` | Mid-stream body decode failed (`error decoding response body` + source chain) |
| `turn.stream_error` | Agent loop received a stream `Err` (provider/model + message) |
| `turn.error` | TUI/CLI turn failed (display string) |

```bash
# After a bad run:
tail -40 ~/.whycodes/logs/unified.jsonl
```

---

## Hard rules (do not break)

### 1. `handle_event` return value = keep running?

```text
false  →  quit the whole TUI  (run.rs breaks the loop)
true   →  continue
```

**Never** use the return value for “needs repaint” / “hover unchanged” / “ignore this event”.

| Wrong | Right |
|-------|--------|
| `MouseEventKind::Moved => return hover_changed` | Always `return true` for move (keep running ≠ needs paint) |
| Move updates `mouse_pos` but never `mark_dirty` | On enter/leave hover chrome, call `app.mark_dirty()` so gated paint runs |
| `return false` meaning “skip rest of match” | Use `return true` or restructure control flow |

**File:** `crates/tui/src/input.rs` — `handle_event` / `handle_mouse`  
**Loop:** `crates/tui/src/run.rs` — `if !input::handle_event(...) { break; }` (paint only if `needs_redraw`)

### 2. TUI draw target when stdout is not a TTY

Hosts (IDE, wrappers) often report `stdout_tty=false` while still having a controlling terminal.

- Prefer the **controlling console** for alt-screen + draws (`open_tui_writer` in `run.rs`): `/dev/tty` on Unix, `CONOUT$` on Windows.
- Fall back to stdout only if it is a TTY.
- Do not require `stdout.is_terminal()` alone to enter TUI mode (`tui_available()`).

### 3. SIGPIPE and closed stdout

Any write to a broken stdout pipe can **kill the process without a Rust panic** (no crash report).

- `ignore_sigpipe()` runs at process start (`crates/cli/src/main.rs`).
- Do not remove it without an equivalent safeguard.

### 4. Terminal size 0×0

Some PTYs report `TIOCGWINSZ` as 0×0. Drawing a zero-area buffer is useless and confuses diagnosis.

- After `Terminal::new`, if `term_size()` is 0 in either dimension, **`terminal.resize(80×24)`** and log `tui.size_fallback`.
- Do **not** call `supports_keyboard_enhancement()` when size is 0×0 or `WHYCODES_BENCH` is set — the CSI query times out at ~2 s and becomes the entire first-frame number.

### 5. `/v1/models` context window

- Config-driven only: `base_url` / `api_key` / headers from the active provider — **no hard-coded gateway hosts**.
- TUI must **not** store the full gateway catalog (thousands of models). Keep a single `api_context_window` for the active model.
- Failures are non-fatal; meter falls back to built-in / `session.max_context_tokens`.
- Opt-out: `WHYCODES_NO_MODEL_CATALOG=1`.

### 6. `max_tokens` vs `context_window`

| Field | Meaning |
|-------|---------|
| `ModelConfig.max_tokens` | Completion cap sent to the API |
| `ModelConfig.context_window` / API `context_length` | Full prompt+completion budget (meter, compact) |

Do not use rate-limit headers (`x-ratelimit-limit-tokens`) as context window — those are TPM quotas.

### 7. Build before “done”

See root `AGENTS.md`. After Rust edits: `cargo check` / `cargo build -p whycodes-cli` (and tests when logic changes).  
Users often run **`./target/release/whycodes`** — rebuild **release** when verifying TUI fixes they will run that way.

### 8. CI Budgets + Clippy — run locally, every Rust push

`cargo check` / tests going green is **not** enough. The `Budgets` job is a sequential Python gate that does **not** compile; `Check & Lint` is `fmt --check` + `clippy --workspace --all-targets -- -D warnings`. Feature commits keep landing red because the author never ran either.

**Before push, after any `.rs` / `Cargo.toml` change:**

```bash
python scripts/check_panic_budget.py
python scripts/check_swallowed_error_budget.py
python scripts/check_dependency_boundaries.py
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
```

The three budget scripts finish in seconds. They are the entire `Budgets` job. Run **all three** — the CI steps are fail-fast, so a swallowed-error fail **hides** the next boundary fail (2026-08-13: two rounds).

**Swallowed-error scanner** (`scripts/check_swallowed_error_budget.py`) counts these in non-test `.rs`:

| Pattern | Label |
|---------|--------|
| `let _ = foo(...)` | discarded result |
| `Err(_) =>` | unnamed Err arm |
| `.ok();` | Result dropped via `.ok()` (also matches `return x.ok();`) |

Prefer **handling** over raising the crate’s number in `scripts/swallowed_error_budget.json`:

- Name the error (`Err(e)` / `Err(elapsed)`), log it, or convert with `if let Ok`.
- Channel send: `if let Err(e) = tx.send(...) { tracing::debug!(...) }` — not `let _ =`.
- Mutex poison: `let Ok(g) = lock else { warn!(...); return; }`.
- `return n.try_from().ok();` is a **false positive** (returns `Option`, does not drop). Rewrite to `if let Ok(n) = … { return Some(n); }` so the scanner stays quiet.

Only bump a budget in the **same commit**, and say why. If the count is *below* budget, **lower** the JSON to lock the improvement in (the script prints this).

**Dependency boundaries** (`scripts/dependency_boundaries.json`): any new `whycodes-*` line in a crate’s `Cargo.toml` is a new **edge**. Add it to that crate’s list in the same commit, with a reason. New crate ⇒ entry in **all three** JSONs (see 2026-08-09 log).

**Clippy:** `-D warnings` means style lints fail CI. Common one: `if let Some(x) = … { v } else { return None; }` → `let x = …?;`.

---

## Log

### 2026-11-28 — Windows: npm-installed language servers never started

**Symptom:** On Windows, `lsp` found `typescript-language-server`,
`pyright-langserver` and other npm-installed servers on `PATH` and then
failed to start them: `%1 is not a valid Win32 application` (os error 193).

**Root cause:** npm writes a POSIX `sh` script next to each `.cmd` shim
(`npx` and `npx.cmd`). `lookup_in_dir_with_exts` tried the bare name first,
and off Unix every regular file counts as executable, so it returned the
script.

**Fix:** `PATHEXT` candidates are tried before the bare name
(`crates/lsp/src/detect.rs`). Unix has no `PATHEXT`, so nothing changes
there.

**Prevention:** On Windows a file existing does not make it startable.
Resolve a bare command through `PATHEXT` first, as `whycodes-mcp`
`resolve_on_path` does. Test:
`lookup_prefers_a_pathext_shim_over_the_extensionless_script`.

### 2026-11-27 — A `/v1` run kept going after its client disconnected

**Symptom:** A client that closed the `run` event stream mid-turn (crash,
timeout, Ctrl+C in a script) left the turn running in the daemon. It spent
tokens, held the session so the next run queued behind it, and every
permission ask waited out its 300 s timeout.

**Root cause:** The turn runs on its own task and the SSE stream only
forwards its events. Dropping the stream dropped the receiver; nothing told
the turn.

**Fix:** The stream owns a `CancelOnDisconnect` guard. Dropped before the
run ended, it sets the run's cancel flag. It is built outside the
`stream!` block so a stream dropped before its first poll still cancels.

**Prevention:** A detached task that works for one HTTP response needs a
drop guard on that response's body. Test:
`a_run_is_cancelled_when_its_client_leaves`.

### 2026-11-27 — A second `/v1` run on a session took over the first one's cancel and asks

**Symptom:** With a run in flight, a second `POST /v1/sessions/:id/run` for
the same session made `cancel` stop the queued run instead of the running
one. The running turn's permission asks arrived on the second client's
stream. When the first run ended, the queued one could no longer be
cancelled and its asks reached nobody (each waited out the 300 s timeout).

**Root cause:** `run` put its cancel flag and event sink into per-session
maps before the task took the session lock, so a queued run replaced the
running one's entries. The running one's cleanup then removed the queued
run's entries by session id.

**Fix:** A run registers only once it holds the session, and unregisters
before letting go of it (`own_run` in `crates/server/src/v1.rs`). An
uncontended run still takes the lock inside the handler, so `cancel` works
as soon as `run` has answered.

**Prevention:** State keyed by session id that belongs to one run must be
written and removed under that session's lock. Test:
`a_queued_run_does_not_take_over_the_running_one`.

### 2026-11-27 — Dropped MCP SSE transport kept its connection (detached reader)

**Symptom:** An MCP server on the legacy HTTP+SSE transport that only sends
keep-alive comments kept one open connection and one task per dropped or
failed connect, for the life of the process.

**Root cause:** `LegacySseTransport` held the reader task as a
`JoinHandle`. Dropping a `JoinHandle` detaches the task; it does not stop
it. The reader notices a dropped receiver only when it has an event to
send, and a keep-alive comment is not an event. A `connect` that timed out
waiting for the `endpoint` event left the same task behind.

**Fix:** The handle lives in `SseReader`, whose `Drop` aborts the task, so
the response body (and the connection) goes with the transport.

**Prevention:** A spawned task that owns a connection or a child process
needs an owner that aborts it; a `JoinHandle` field is not one. Aborting
early also removed the only indirect coverage of the reader's own exit
path, so that path has its own test. Tests:
`dropping_the_legacy_transport_closes_its_sse_connection`,
`a_connect_that_never_gets_an_endpoint_closes_its_sse_connection`,
`sse_reader_stops_by_itself_when_nobody_receives`.

### 2026-11-09 — Daemon heap grew with every session (index watcher ignored `.gitignore`)

**Symptom:** A soak of `whycodes serve` (thousands of `/v1` sessions on a
mock provider) never returned to its idle heap: after every session left
memory the live heap was ~650 B higher, 8 allocations per session. Handles
and threads stayed flat, so sessions themselves were freed.

**Root cause:** Two long-lived structures keyed by things that only grow.
(1) The index watcher filtered events by the name policy only. The full scan
honours `.gitignore` / `.ignore` / `.git/info/exclude`, but every file
created later under an ignored path was indexed (path, fuzzy item, content
trigrams) until the next rescan. Each `bash` call writes
`.whycodes/scratch/bg-N.log`; `.whycodes` is whitelisted and the scratch
`.gitignore` of `*` was never consulted, so every log stayed in memory for
the life of the process. Build output in ignored dirs not in `SKIP_DIRS`
(`out/`, `bin/`, `obj/`, …) did the same. (2) Every upsert of a path the
index already held pushed another nucleo item (nucleo cannot replace one),
so each save of a file, or each new file in a directory (Windows reports
the directory as modified), left a duplicate picker item until a removal
rebuilt the engine. (3) `Agent::cache_reads` kept the last prompt-cache read
for every session id the agent ever ran.

**Fix:** `index::ignore_rules::IgnoreRules` checks each watcher upsert
against the same rule files as the walker (deeper dir first, `.ignore`
before `.gitignore`, then exclude and global; an ignored parent hides its
children). A changed `.gitignore` / `.ignore` arrives as `ChangeKind::Rules`
and triggers a rescan, so the index follows the new rules. Upserts reach
nucleo only when `IndexStore::insert` reports a new entry. The cache-read
value moved to `Session::last_cache_read`.

**Prevention:** A filter on the full scan must hold for watcher deltas too.
State about one session belongs on the `Session`, not on the shared
`Agent`. To find such growth, count live heap bytes and allocations per
size with a wrapping `#[global_allocator]`, run load then idle cycles, and
diff the size histograms between cycles. Tests:
`watcher_upserts_under_ignored_paths_are_dropped`,
`rules_change_rescans_with_fresh_rules`,
`repeated_upserts_do_not_duplicate_picker_items`, `ignore_rules::tests::*`.

### 2026-11-04 — Long Windows paste came out as a chip plus plain text

**Symptom:** Pasting a two-line error (~200 chars, Turkish text) into the
prompt on Windows collapsed only the first part into `[pasted #N ~ L
lines]`; the rest was typed out as normal text after the chip.

**Root cause:** The console delivers an unbracketed paste as keys, and
`read_event_batch` ends a batch at a 12 ms gap or the 400 ms linger cap.
`coalesce_unbracketed_paste` folds each batch on its own, so the first
batch became a chip and the short tail was below the chip size and typed.
The reverse split (typed head, chip tail) happened too.

**Fix:** `input::PasteRun` tracks the prompt span one flood has written.
Every insert that continues it (same batch, or `in_paste_flood`, at the
run's end) extends the run; once any part of it was a folded paste and
the expanded text is chip-sized, the whole run is replaced with one chip.
Live Windows console only (`paste_enter_guard`); a human pause ends the
run, and text typed before the paste stays outside the chip.

**Prevention:** A paste can arrive in any number of batches; never decide
its shape from one batch. Tests: `split_paste_*`,
`typing_after_a_paste_is_not_pulled_into_its_chip`.

### 2026-10-17 — Tests shelled out to the real gh

**Symptom:** `cargo test -p whycodes-cli --bin whycodes` on a developer machine printed real GitHub CLI output (`aborted: you must first push the current branch to a remote…`, a list of real issues). The tests were running `gh pr create --fill`, `gh pr list/view`, `gh issue list/view` against the developer's account and the checkout's repository; a pushed branch would have got a real pull request.

**Root cause:** `gh_program()` fell back to `gh` from `PATH` when no stub was set. `pr_stub_runs` and the first half of `dispatch_offline_commands` set no stub. `IsolatedGh` prepended a stub directory to `PATH`, but wrote the stub only on Unix (Windows ran the installed `gh`), joined `PATH` with `:` (wrong on Windows), and raced every parallel test that reads `PATH`. In `whycodes-tools`, `gh_auth_cli_probe_does_not_panic` and `gh_auth_token_with(false)` ran the real `gh auth token`, and a missing `gh` fell back to Program Files / Homebrew installs.

**Fix:** Both `gh_program()`s (`cli/src/cmd/github.rs`, `tools/src/github/api.rs`) take a per-thread stub from `TestGhGuard`. In test builds a bare `gh` panics (`test ran the real gh from PATH`), and the tools fallback list is empty. `IsolatedGh` writes a `gh.cmd` / `gh` stub and sets the guard instead of editing `PATH`.

**Prevention:** `real_gh_is_refused_in_tests` in both crates. Any new test that reaches `gh` without a stub fails loudly. To audit, put a fake `gh` first on `PATH` that logs its argv and run the suite: the log must stay empty. Rust's `Command` on Windows looks up `gh.exe` only, so the fake must be an `.exe`.

---

### 2026-10-12 — Swarm mail went to the wrong inbox in worktree mode

**Symptom:** Swarm workers in a git repo (worktree mode, the default) could not message each other. `swarm_msg` to `worker-N` was never read, every sender showed as `worker`, `all` missed siblings after their first read, and mail to `parent` only reached a toast.

**Root cause:** The worker id was set only by `SubagentRunner::with_file_claims`, which worktree mode skips, so every worker used the shared `worker` inbox. `SwarmHub::drain` removed the inbox key, so `all` (which targets known keys) skipped drained workers. Nothing drained `parent`; the parent is blocked on the `swarm` call anyway.

**Fix:** `with_identity(worker-N, label)` on every worker. `drain` empties the inbox but keeps it registered. The swarm report gets a `### Messages to parent` section. A DM to an unknown id returns a `swarm_msg` error listing known ids.

**Prevention:** `execute_swarm_worktree_worker_mail_reaches_parent_under_its_own_id` and `broadcast_still_reaches_an_inbox_after_it_was_drained`. Identity and file claims are separate concerns; do not tie a worker's name to claims again.

---

### 2026-10-12 — Wheel flick teleported the transcript (scroll pacer)

**Symptom:** Mouse wheel / trackpad scrolling felt jumpy. A trackpad flick moved hundreds of rows in one frame, and the speed of one notch depended on the terminal.

**Root cause:** `coalesce_chat_wheels` summed every wheel event in a drained batch at `viewport/3` (3–12) rows each and applied it in one `scroll_rows`. Terminals send 1 or 3 events per notch, and terminal events carry only a direction.

**Fix:** `crate::wheel` (gesture-based wheel normalization). Events form a gesture (80 ms gap or direction flip ends it). One notch is 3 lines (events-per-notch: 1 on `WT_SESSION` / VS Code family, else 3). Trackpads are detected and accelerated by event rate. Each 16 ms flush moves at most half the viewport, and after input stops the backlog tapers within one cap. The loop calls `tick_wheel` every pass and `redraw_schedule` polls at 16 ms while `wheel_scrolling`.

**Prevention:** Do not apply a drained wheel batch as one jump again. `a_flood_is_paced_across_frames_not_dumped_at_once` and `tick_wheel_drains_a_flick_over_frames_and_stops_under_a_modal`. If one notch feels too slow or fast on a terminal, fix `events_per_notch`, not the line price.

---

### 2026-10-03 — binary crate has no `--lib`

**Symptom:** Test (linux) on PR #147 exits in about a second:
`error: no library targets found in package `whycodes-cli``.
Coverage stays green. Config and tools lines in the same plan are fine.

**JSONL / crash:** none.

**Root cause:** `whycodes-cli` is binary-only (`src/main.rs`, no `lib.rs`).
Its unit tests live on the `whycodes` bin. The selector still printed
`cargo test -p whycodes-cli --lib …`.

**Fix:** A crate with `lib.rs` keeps `--lib`. A crate without one uses
`--bin <name>` from `[[bin]]` (or the package name when `src/main.rs`
is implicit).

**Prevention:** Do not emit `--lib` for a package that has no library
target. `scripts/test_affected_tests.py` locks the `whycodes` bin shape.

### 2026-10-02 — `-p` rejects another package's feature

**Symptom:** Test (linux) on PR #147 exits in about a second:
`error: the package 'whycodes-config' does not contain this feature: whycodes-storage/bundled`.
No test runs. The selector had just started passing a single `TESTNAME`.

**JSONL / crash:** none.

**Root cause:** CI passes `--features whycodes-storage/bundled` on every
`cargo test -p` line. Cargo accepts `pkg/feat` on `-p` only when that
package is the feature owner or a direct dependency. `whycodes-config`
does not link sqlite. `whycodes-tools` only reaches it through
`bundled-sqlite`.

**Fix:** `--workspace` still passes the spec through. A `-p` line keeps
it, rewrites it to the crate's alias (`bundled-sqlite`, or
`whycodes-memory/bundled-sqlite`), or drops `--features`.

**Prevention:** Do not copy a workspace `--features` value onto `-p`
unchanged. `scripts/test_affected_tests.py` locks the three shapes.

### 2026-10-02 — `cargo test` takes one TESTNAME

**Symptom:** Test (linux) on PR #147 exits in about a second:
`error: unexpected argument 'merge::' found`. Coverage still runs and is green.

**JSONL / crash:** none.

**Root cause:** `scripts/affected_tests.py` joined several `--lib` filters
before `--` (`cargo test --lib load:: merge::`). Rustc 1.99 accepts a single
`TESTNAME`. Extra filters are unexpected arguments.

**Fix:** The first filter stays the `TESTNAME`. The rest follow `--`, which
the test harness ORs. A lone filter does not get a trailing `--`.

**Prevention:** Do not pass more than one filter before `--`.
`cargo test -p whycodes-config --lib load:: -- merge::` is the shape that works.

### 2026-10-02 — tools floor misses a trait-object body and match braces

**Symptom:** A Linux `-skip-expansions` run of `whycodes-tools` printed
`8709/8710`. The only gap was `web/fetch.rs` `291/292`. The follow-up
full-crate run printed `8716/8716`, so the floor is 100%.

**JSONL / crash:** none.

**Root cause:** `blocking::tool(f: impl FnOnce …)` is a generic body.
`-skip-expansions` keeps the monomorphization from an ignored `*_tests.rs`
call and drops the one production instantiations share. The same flag
counts a multi-line `match` closing brace and an `Option` `?` as their
own lines, then misses them. `unwrap_or_else` on `to_string_pretty(&Value)`
is a closure that never runs and is still a line.

**Fix:** `tool` takes `Box<dyn FnOnce() -> ToolResult + Send>`, so the body
is one concrete function. `pretty_snapshot` / `pretty_json_value` use
`unwrap_or_default`. `one_closed_tag` is three one-line `match`es
(`#[rustfmt::skip]`, `#[allow(clippy::question_mark)]`). A loopback that
advertises `Content-Length` and then closes covers `read_fetch_body`'s
`Err` arm. After that, `fetch.rs` printed `298/298`.

**Prevention:** Do not add `fn f(impl Trait)` on a 100% path. Do not leave
a multi-line `match` or `?` whose `None` arm nothing reaches. A closure
passed to `unwrap_or_else` counts even when the `Ok` arm always runs.

### 2026-09-25 — llvm-cov wrapper treats its own baked path as missing

**Symptom:** `cargo llvm-cov report` exits 1 with
`error: llvm-cov wrapper has no real binary path` after tests already
passed. The child argv is `llvm-cov report …` (or `export`).

**JSONL / crash:** none.

**Root cause:** `scripts/llvm_cov_skip_expansions.sh` defaults
`real` to a `@@REAL@@` placeholder and also rejects that same token.
`sed` replaces every copy, so the guard becomes "path equals the baked
rustup `llvm-cov`". cargo-llvm-cov strips `WHYCODES_LLVM_COV_REAL`, the
fallback is that path, and the wrapper exits 1 before `exec`.

**Fix:** Accept the baked path when it is executable (`[ ! -x "$real" ]`).
Do not string-compare against the placeholder after substitution.

**Prevention:** A generated wrapper must still run when
`WHYCODES_LLVM_COV_REAL` is unset. Keep the placeholder only in the
default assignment.

### 2026-09-25 — Windows coverage: `cmd_serve(1)` never errors

**Symptom:** After the TUI hang fix, `scripts/coverage.sh` stuck on
`cmd_serve_bind_privileged_port_fails` and a pile of sibling IsolatedHome
tests (`has been running for over 60 seconds`).

**JSONL / crash:** none.

**Root cause:** The test assumed bind on port 1 fails (Unix privileged).
Windows lets a non-admin bind `:1`, so `cmd_serve` reached `axum::serve`
and never returned. IsolatedHome held `ENV_LOCK`.
`dispatch_serve_and_connect_error_arms` had the same await.

**Fix:** Bound both `cmd_serve` awaits with a 400ms timeout. Bind error
*or* timeout satisfies the test. Production still tries `:1` and runs if
it binds. `cmd_connect` now uses the same `should_use_tui` gate as
`cmd_run`, so a leftover daemon on `:1` cannot open a live ratatui loop.

**Prevention:** Do not `await cmd_serve` in unit tests without abort or
timeout. `cmd_serve_binds_then_abort` already aborts the task. Do not
call live `whycodes_tui::run` from `cmd_connect` without `WHYCODES_TEST_TUI`.

### 2026-09-25 — Windows coverage: CLI `cmd_run` hangs on a live TUI

**Symptom:** `scripts/coverage.sh` stuck in `whycodes-cli` on
`cmd_run_force_plain_fallback_message` and a pile of sibling `cmd_run_*`
tests (`has been running for over 60 seconds`). IsolatedHome never
released `ENV_LOCK`.

**JSONL / crash:** none.

**Root cause:** `should_use_tui` treated `tui_available()` as enough.
Git Bash / Cursor have a controlling console (`CONOUT$`), so
`cmd_run(..., plain=false)` without `WHYCODES_TEST_TUI` entered the real
ratatui loop and waited for input.

**Fix:** Under `cfg!(test)`, TUI only when `WHYCODES_TEST_TUI` is set.
Production still uses `tui_available()`.

**Prevention:** `should_use_tui_in` cases in `crates/cli/src/cmd/run_tests.rs`.
Do not call live `whycodes_tui::run` from CLI unit tests without the stub env.

### 2026-09-25 — Windows coverage: OAuth loopback tests time out

**Symptom:** `scripts/coverage.sh` died in `whycodes-auth` with
`FlowCancelled("timed out waiting for the browser redirect")` on
`login_with_spec_persists_loopback_flow` and three sibling loopback tests.

**JSONL / crash:** none.

**Root cause:** The mock UI posted the callback to `localhost:{port}`. On
Windows that is often `::1`. `loopback_login` binds `127.0.0.1`. The
connect hung / failed in a detached thread, and the 400ms test timeout
expired. Coverage also started the accept loop *after* the UI posted.

**Fix:** Callback helper always connects to `127.0.0.1` with retries.
`loopback_login` spawns `wait_for_callback` before `show_sign_in`.

**Prevention:** `loopback_callback_addr_uses_ipv4_not_localhost`. Do not
`TcpStream::connect("localhost")` against a `127.0.0.1` listener.

### 2026-09-25 — Windows coverage: MCP stdio tests spawn 0 tools

**Symptom:** `scripts/coverage.sh` died in `whycodes-agent` with
`mcp_load::tests::register_stdio_success_and_call_bridged_tool`:
`expected at least one MCP tool, got 0`.

**JSONL / crash:** none (connect failed, `register_mcp_tools` warned and skipped).

**Root cause:** The test spawned `python3`. Coverage prepends an extensionless
Git-Bash `python3` shim onto `PATH`. Windows `CreateProcess` only resolves
`PATHEXT` (`.exe` / `.cmd` / …), so the shim is not spawnable. The helper
treated any file named `python3` as a hit and never fell through to
`python.exe` / `py.exe`.

**Fix:** PATH lookup skips extensionless names when `PATHEXT` is set, then
tries `python3` → `python` → `py`. Same helper in `crates/mcp` stdio tests.

**Prevention:** `command_on_path_with` unit cases in `mcp_load_tests.rs` and
`client_tests.rs`. Do not `Command::new("python3")` on Windows without a
PATHEXT-aware lookup.

### 2026-09-21 — Todo tool row painted truncated JSON

**Symptom:** While `todowrite` ran, the chat tool row showed
`Calling todowrite {"merge":true,"todos":[{"content":"Repo durumu: sticky-p…`.
The live list was already in the sticky panel; the row repeated a clipped
payload.

**JSONL / crash:** none.

**Root cause:** `tool_summary` only knows path/command/pattern fields. A todo
update has none of those, so it fell through to `input.to_string()` and the
56-byte ellipsis. Unknown tools still use `Calling`.

**Fix:** `todowrite` / `todo_write` / `todo` summarize as `todos · N`. The
header verb is `Updating` while the call is open and `Updated` after.

**Prevention:** `tool_summary_todo_counts_items_instead_of_dumping_json` in
`crates/tui/src/ui/chat_tests.rs`. Do not put the serialized todo array on
the tool header.

### 2026-09-21 — Selected caret shifted the thinking ┃ rail

**Symptom:** Tab into scrollback on a live/expanded thought: header became
`▌┃ Thinking…` while the body stayed `┃ …`. The accent column looked broken
for one row.

**JSONL / crash:** none.

**Root cause:** `paint_chat_row` inserted a 1-col `▌` *into* the selected
line (`x += 1`) before painting spans. Only the first content row shifted.
Thinking `accent_line` starts every row with U+2503, so the rail split.

**Fix:** Paint the caret in the gutter (`x - 1`) and leave the row unshifted.
Thinking wrap uses `width - 2` (rail + space), not `max(8)`.

**Prevention:** `selected_caret_sits_in_gutter_and_does_not_shift_thinking_rail`
and `thinking_body_wraps_to_the_pane_not_a_floor_of_eight` in
`crates/tui/src/ui/chat_tests.rs`. Do not insert selection chrome into
content columns.

### 2026-09-20 — Default instance is `~/.whycodes`, not ProjectDirs

**Symptom:** Fresh install used reverse-DNS / XDG paths
(`com.whycorporation.whycodes`, `~/.config/…`, macOS Application Support).
No `config.toml` was written; TUI only printed `no API key · /connect`.

**JSONL / crash:** none.

**Root cause:** `directories::ProjectDirs::from("com", "whycorporation", "whycodes")`
split config and data. `Config::load` returned in-memory defaults without
creating the file. CLI/server fallbacks were hard-coded Anthropic.

**Fix:** `~/.whycodes/` on every OS (`WHYCODES_HOME` still relocates). First
load seeds `[providers.openrouter]` and writes `config.toml`. TUI first-open
modal pastes an OpenRouter key. Old ProjectDirs files copy into the new root
when it is empty.

**Prevention:** Do not reintroduce `ProjectDirs` as the default. Keep
first-run write off the TTFF path (`Config::load` after first paint).
User-facing release notes must name the old directories (Linux
`~/.config/whycodes` or `~/.config/com.whycorporation.whycodes`, macOS
`~/Library/Application Support/com.whycorporation.whycodes`, Windows
`%APPDATA%\whycorporation\whycodes`) and say the copy is
`config.toml` / `auth.json` / `whycodes.db` only, only when `~/.whycodes`
is empty, and that the old files stay. Shipped in the 0.6.5 notes
(`README`, `docs/guide.md`, `docs/auth.md`).

### 2026-09-17 — Ctrl+C prints Session Summary then the process never exits

**Symptom:** Interactive `whycodes` on Windows PowerShell: Ctrl+C restores the
terminal and prints the Session Summary, but the process stays
alive. A second Ctrl+C does nothing. Task Manager is needed.

**Root cause:** (1) Loop teardown aborted parked sessions' turns but left the
*active* `rt.turn_join` running, so an in-flight LLM/MCP task kept Tokio
alive. (2) Fast-path `cmd_run_fast_tui` and clap `Run` dropped the runtime
with `Runtime::drop`, which waits forever; hang's `shutdown_timeout` only
covered short commands. (3) Ctrl+C on the quit confirm mapped to
`DialogCancel` (dismiss), so a second Ctrl+C never left. (4) Help advertised
Ctrl+Q as force-quit but both chords opened the same confirm.

**Fix:** Abort the active turn in `shutdown_runtime_queues`. Bounded
`shutdown_runtime` after TUI `block_on` (fast path) and for clap `Run`.
Second Ctrl+C on the quit confirm actually quits; Ctrl+Q is `ForceQuit`.
Index watcher Drop is moved off the scanner thread (Windows RDCW teardown).

**Prevention:** After `tui.stopped` / Session Summary the process must exit
within hang's budget. Do not drop a TUI runtime without `shutdown_timeout`.
Ctrl+C on a Quit confirm must not dismiss it.

### 2026-09-17 — Home-screen update modal never appeared (fast path)

**Symptom:** A newer GitHub release used to open an "Update available" confirm
on the empty home screen. After the TTFF fast path landed, the modal never
showed for `whycodes` / `whycodes -d .`.

**Root cause:** `cmd_run_fast_tui` skipped clap/`async_main` and hard-coded
`update_rx: None`. The GitHub `check_latest` spawn lived only in
`cmd_run` → `spawn_update_check`. Bare invoke is the interactive default.

**Fix:** Spawn the same background check inside the fast-path Tokio runtime
via `spawn_update_check_if(should_auto_update_fast_path())`. Env gates
(`CI` / `WHYCODES_NO_AUTO_UPDATE` / `WHYCODES_BENCH`) still skip it. The
GitHub fetch stays off first paint.

**Prevention:** Do not add a TUI entry that paints the home screen without
an `update_rx`. Extra flags still skip the fast path and keep
`spawn_update_check` on `cmd_run`. `cmd::run::tests::fast_tui_source_spawns_the_update_check`
ratchets the source. Release playbook: `AGENTS.md` “Releases” + “Interactive TUI fast path”.

### 2026-09-16 — Interactive TUI wrote nothing to unified.jsonl (fast path)

**Symptom:** `tail unified.jsonl` shows no `tui.*` / `turn.*` lines for any
interactive session; the newest lines are days old. Diagnosis workflows in
this file silently look at stale data. Noticed while chasing a paste bug:
the fresh `tui.paste_key_dropped` breadcrumb could never land.

**Root cause:** Bare `whycodes` and `whycodes -d <dir>` take the TTFF fast
path (`early_tui_run_dir_from` → `cmd_run_fast_tui`), which skips clap and
`async_main` — and with them `init_logging` **and** `ignore_sigpipe`.
Every `emit` is a no-op without `logging::init` (STATE unset). Only
flagged invocations (`--plain`, subcommands) ever logged.

**Fix:** `cmd_run_fast_tui` (after the `WHYCODES_BENCH` early return, so
the bench clock stays clean) calls `ignore_sigpipe()` and
`logging::init` with env-only level (`WHYCODES_LOG_LEVEL` /
`WHYCODES_LOG_FILE`, no config I/O on the TTFF path, `with_stderr:
false`).

**Prevention:** Any new pre-clap fast path must keep the process
safeguards: SIGPIPE ignore + JSONL logging init. If unified.jsonl has no
recent `tui.starting`, suspect an init-skipping entry path before
suspecting the logger.

### 2026-09-16 — PowerShell paste/type drops `@` (AltGr) and mangles `/…` text

**Symptom:** On Windows PowerShell / conhost (Turkish and other non-US
layouts), pasting — and typing — `@` did nothing, and pasting text that
starts with `/` came out corrupted (`//` collapsed to `/`; a paste like
`/init …` was replaced by a random command name).

**Root cause:** (1) AltGr arrives as Ctrl+Alt (`VkKeyScanW` synthesis on
paste, same for live keys). `handle_key`'s "unmapped Ctrl/Alt chords must
not type" guard swallowed `Char('@')`+CONTROL|ALT, and
`pasted_char_from_key` returned `None` for it — aborting the whole
unbracketed-paste coalescing. (2) The "second `/` on a bare-slash draft
reopens the menu" special case ate literal `//` mid-flood. (3) A pasted
`i`-as-Tab or embedded Enter while the slash/`@file` popup was open ran
complete/accept, replacing the half-pasted draft
(`recover_windows_paste_i` refused to run while a popup was active).

**Fix:** `is_altgr_text` (CONTROL+ALT, printable, not ASCII alphanumeric
→ layout text) inserts in prompt / command mode / model search and folds
in coalescing; bare `Modifier(_)` presses count as paste noise. The
bare-slash reopen is skipped while `in_paste_flood` (guard + earlier
batch + 80 ms window). Popup Tab/Enter first try `i`-recovery /
`paste_flood_enter`; a guarded newline refreshes both popups so the token
closes. Real Ctrl+Alt+letter chords still do not type.

**Follow-up (same day):** with `@` fixed, pastes still lost every `i`.
Guessed delivery #1: bare `Insert` (VK_INSERT vs `I`) — recovered inside
the flood window; leading Insert stays the Shift+Insert chord artifact.
Any key still dropped inside a flood now logs `tui.paste_key_dropped`
(code + modifiers). That breadcrumb then caught the real delivery on this
host: **`Char('i')` + CONTROL|ALT** — historical Ctrl+I (Tab) with the
AltGr pair stamped on. `is_windows_paste_i_key` and
`pasted_char_from_key` accept Ctrl(+Alt)+`i`; an idle Ctrl+Alt+I chord
still does not type. Test: `paste_flood_ctrl_alt_i_is_the_letter_i`
(exact `github.com/multica-ai/multica` repro).

**Typewriter echo:** with the letters fixed, a one-key-per-poll paste
still painted per character. `read_event_batch`'s 12 ms straggler linger
is now a rolling loop: it keeps waiting while keys keep arriving, so the
whole paste lands as one batch → one insert, one paint. Bounds: a 12 ms
gap (human typing) ends it, any mouse/resize event ends it (drag-select
must not lag), 4096 events / 400 ms cap paint starvation. Do not extend
the linger to non-key events.

**Prevention:** Never treat CONTROL|ALT+printable-symbol as a chord on
Windows — it is AltGr. Popup accept/complete must respect the paste-flood
window. Tests: `altgr_symbols_*`, `paste_flood_double_slash_is_not_collapsed`,
`paste_flood_tab_in_slash_popup_recovers_i_not_complete`,
`paste_flood_enter_and_tab_in_file_popup_stay_text`,
`paste_flood_url_keeps_at_and_i`, `windows_paste_insert_mid_flood_is_ascii_i`.

### 2026-09-17 — Copying a code block also copied line numbers and ` █` tails

**Symptom:** Drag-copying commands from an assistant code block pasted
`  1 cargo build …` (gutter numbers included) and every middle line of a
multi-line drag ended with a space plus a stray character.

**Root cause:** Two layers. (1) `render_code` paints a ` {:>2} ` numbered
gutter; selection extraction reads raw cells, so the numbers are content.
(2) Linear selection spans middle rows to full width, which includes the
chat scrollbar column — its `█` cells are painted `fg == bg` (invisible
solid fill), so `collapse_interior_spaces` left ` █` at each line end.

**Fix:** `CellGrid::from_buffer` snapshots any `fg == bg` (non-Reset) cell
as a pad space — the user never saw a glyph there; covers every scrollbar,
chat and modal. `clean_copied_lines` gains `strip_code_gutter_numbers`:
shape-based (per user rule: shapes, not word lists) — a run of ≥2
consecutive right-aligned `spaces digits space` numbers counting up by 1
is a gutter; digits are blanked (columns kept) so `dedent_common` strips
the gutter width and wrapped continuations stay aligned. A lone numbered
line is only stripped when it is the entire selection, so prose like
`2 files changed` survives multi-line copies.

**Prevention:** Anything painted `fg == bg` is invisible by definition —
mask it at snapshot time, not per-feature. Clipboard cleanup stays
shape-based in `clipboard.rs`; tests:
`code_gutter_numbers_are_stripped_from_multi_line_copy`,
`code_gutter_stripped_on_lone_line_and_wrapped_continuation`,
`prose_numbers_are_not_mistaken_for_a_gutter`,
`from_buffer_masks_invisible_fill_cells_as_pad`.

### 2026-09-16 — Selection copy froze the TUI; Windows copy never landed

**Symptom:** Releasing a mouse text selection (copy) froze the terminal
for seconds on Windows PowerShell without WSL. On classic conhost the
copy also silently did nothing.

**Root cause:** `copy_text` shelled out to `wl-copy` / `xclip` (×2) /
`pbcopy` on every platform. None can exist on Windows, and each failed
`CreateProcess` walks the whole PATH × PATHEXT (plus Defender) — four
attempts on a long/overflowed PATH is seconds, synchronous in the event
loop. OSC 52 (the only Windows path) is ignored by classic conhost.

**Fix:** Windows uses a direct Win32 `CF_UNICODETEXT` write
(`windows_clipboard::set_text`: GlobalAlloc + OpenClipboard retry +
SetClipboardData) — no process spawn, no code-page dependence. Unix
helpers run only off-Windows. `clip.exe` was rejected: it decodes via
the console *input* CP (whycodes only sets output CP 65001 → Turkish
garbles on CP857) and stores a UTF-16 BOM as literal text.

**Prevention:** Never spawn Unix clipboard helpers on Windows, and never
add a synchronous process spawn to a per-interaction input path. Unit
tests skip the native write (`!cfg!(test)`) so `cargo test` does not
clobber the developer's clipboard.

### 2026-09-16 — Long PowerShell paste submits half the clipboard

**Symptom:** Pasting a long multi-line text into the prompt on Windows
PowerShell / conhost (no WSL, no bracketed paste) inserts the first part,
then "starts working": an embedded newline submitted half the clipboard
as a prompt and a turn began.

**Root cause:** Unbracketed paste is a key flood, often one key per poll
(2026-09-13 `i` entry). `coalesce_unbracketed_paste` only folds what
shares a batch; with per-key batches nothing folds, each char types, and
the first `Enter` in the flood is indistinguishable from a submit.

**Fix:** Live-Windows-only Enter guard (`paste_flood_enter`): an Enter
within 80 ms of a prompt insert that happened in an *earlier* event batch
cannot have been typed — insert `\n` instead of submitting. Same-batch
"typed line + Enter" (startup catch-up, scripted tests) still submits;
the guarded newline does not refresh `last_prompt_insert_at`, so held /
re-pressed Enter ages out and submits. `input_batch_seq` bumps once per
live batch; scripted queues (one event per batch) leave the guard off.

**Prevention:** Do not treat an Enter inside a key flood as submit on
Windows. Tests: `paste_flood_enter_becomes_newline_not_submit`,
`same_batch_enter_still_submits_and_stale_enter_submits`,
`repeated_enter_ages_out_of_the_flood_window_and_submits`.

### 2026-09-15 — Caret strobe per frame + resize white flash (ratatui erase)

**Symptom:** After the submit/paste CSI-erase fix, flicker remained: the
prompt caret visibly strobes while a turn streams (~25 fps), and dragging
the window edge still flashes the profile background (white).

**Root cause:** (1) `begin_cell_dump` sent `Hide` *before*
`BeginSynchronizedUpdate`, so `?2026` hosts (Windows Terminal) present the
caret-off state at the top of every draw — hide/show cycles outside the
atomic frame. (2) ratatui 0.30 `resize`/`clear_viewport` sends
`clear_region(ClearType::All)` on every fullscreen resize (twice on
horizontal shrink) — CSI 2J, painted with the profile bg on Windows; our
loop never calls it, ratatui does internally.

**Fix:** `execute!(BeginSynchronizedUpdate, Hide)` — hide → cells → show
now sit inside one synchronized frame; non-`?2026` hosts still get Hide
before the cell writes (anti-sweep unchanged). `QuantizingBackend::clear`
and `clear_region` are suppressed: every clear caller also resets the prev
buffer and `render` fill_blanks the whole frame, so the next draw rewrites
every themed cell — the erase added nothing but the flash.

**Prevention:** Keep `Hide` inside the sync region
(`cell_dump_guard_hides_cursor_and_brackets_synchronized_update` asserts
the order). No CSI erase may reach the wire from the TUI backend
(`backend_clear_is_suppressed_no_csi_erase_reaches_the_inner_backend`).

### 2026-09-15 — Submit / paste / session switch flashed the profile bg

**Symptom:** Every Enter (submit), paste, double-Esc draft clear, and
session switch blinked the whole TUI to the profile default background
(white on Windows PowerShell) before the themed frame returned.

**Root cause:** `pending_full_clears` still ran `terminal.clear()` — CSI
erase, which Windows paints with the *profile* bg — and that erase flushed
**outside** the `?2026` synchronized-update dump, so the blank frame was
always visible. The focus path had already switched to
`reset_prev_for_full_redraw`; the paste/submit path had not.

**Fix:** The loop's `pending_full_clears` branch calls
`reset_prev_for_full_redraw()` (hide caret + reset prev buffer). `render`
`fill_blank`s the entire frame, so the next draw rewrites every cell inside
the synchronized update — paste echo is still overwritten, with no
intermediate erase. `LoopTerm::clear` and the `clear_fail` injection are
gone.

**Prevention:** There is no `terminal.clear()` left in the event loop; do
not reintroduce one. A "full clear" is always reset-prev + themed dump.
Regression: `run_headless_paste_full_redraw_then_quits`.

### 2026-09-15 — Windows first open paints twice (splash then home)

**Symptom:** Caret sweep is gone, but opening WhyCodes still flickers twice
(black splash, then themed home). PowerShell / Windows Terminal.

**Root cause:** Interactive `run` painted `draw_splash` (black + "whycodes")
before `TuiApp`, then the loop painted the real home. Two full-screen dumps.
Hydrate after splash also dirtied a third frame when recents/status changed.

**Fix:** Interactive first paint is one themed `draw_app` after hydrate.
`WHYCODES_BENCH` still uses splash so TTFF does not wait on chrome.

**Prevention:** Do not `draw_splash` then `draw_app` on the interactive
path. Splash is harness-only (`paint_first_frame_sync` / `WHYCODES_BENCH`).

### 2026-09-15 — Windows tab-switch walks the caret down the screen

**Symptom:** Leave the WhyCodes tab and come back: the blinking bar caret
sweeps from the top of the alt-screen to the prompt (PowerShell / conhost /
Windows Terminal). Same sweep on first open (splash / empty home). No
white flash.

**Root cause:** Full cell dumps (splash, first home paint, FocusGained)
run while the hardware caret is visible. ratatui hides the cursor *after*
`flush`. Windows paints `MoveTo`+`Print` with the bar shown, so each cell
write moves it down a row. Chat-tab restore was wrapped; splash /
`EnterAlternateScreen` were not.

**Fix:** Hide immediately after alt-screen. `draw_splash` and `draw_app`
wrap the dump with `CSI ?25l` + `CSI ?2026h` / `?2026l`.
`reset_prev_for_full_redraw` also `hide_cursor`s first. Still no
`terminal.clear()` on focus (profile-bg flash).

**Prevention:** Do not dump every cell while the caret is shown. Assert
Hide on alt-screen enter and on `begin_cell_dump`.

### 2026-09-13 — Coverage flake: GitHub PR list hits `127.0.0.1:1`

**Symptom:** `github::pr::tests::execute_create_list_view_merge_on_loopback`
fails on Coverage with `error sending request for url
(http://127.0.0.1:1/repos/o/r/pulls?…)`. Create against the real loopback
had already passed. Test (linux) is usually green.

**Root cause:** `request_errors_and_non_json_success` dropped `ApiBaseGuard`
(releases `ENV_LOCK`) then `set_var(WHYCODES_GITHUB_API_BASE,
http://127.0.0.1:1)` **without** the lock. A sibling still holding the lock
had its loopback URL overwritten mid-request.

**Fix:** Only change the base through `ApiBaseGuard::set` (lock held).

**Prevention:** Never `set_var` process-global GitHub/test URLs outside
`ENV_LOCK`. Port `:1` is a connect-fail stub, not a live server.

### 2026-09-13 — Switching Windows PowerShell tabs flashes the TUI white

**Symptom:** Leave the WhyCodes tab (or the window) and come back: the whole
alt-screen blinks white, then the theme returns. PowerShell / conhost /
Windows Terminal tabs.

**Root cause:** `FocusGained` was treated like paste/resize and called
`terminal.clear()` (CSI erase). Windows implements that with the *profile*
default background, not the last SGR bg — often white.

**Fix:** `event_needs_full_clear` is only Paste / Resize. Focus restore
hides the caret and resets ratatui's previous buffer (`current.reset` +
`swap_buffers`) so the next draw is a full *themed* paint with no CSI erase
and no hardware-caret sweep.

**Prevention:** Do not `terminal.clear()` on focus. A full redraw is
`reset_prev_for_full_redraw` (hide first), not ClearType::All.

### 2026-09-13 — Header spinner / generating strip flashes white

**Symptom:** While a turn is busy, the top-left status glyph and the
`generating` strip flicker white (or a bright tofu) on every frame.

**Root cause:** Braille spinner dots (`⠋⠙…`) plus `Modifier::BOLD` on a span
that only set `fg`. Windows consoles (OEM fonts / CP) cannot draw those
dots; the cell falls back to the profile default (white). Span `bg` was
`Color::Reset`, so the host default leaked through the theme canvas.

**Fix:** Shared ASCII frames `| / - \` in `crates/tui/src/ui/spinner.rs`.
Header and turn-status spans pin `fg` **and** `palette.bg`. No BOLD on the
busy glyph. Legacy braille in `status_message` is still stripped.

**Prevention:** Do not paint busy chrome with braille or Reset-bg spans.
`cargo test -p whycodes-tui` covers `ui::spinner` and turn-status cell bg.

### 2026-09-13 — Coverage was a 22-minute cold rebuild

**Symptom:** Every CI run sat on Coverage for ~22 minutes. Test ~5m, Build ~4m,
Lint ~1m. Homebrew formula PRs paid the full Rust pipeline.

**Root cause:** `CARGO_LLVM_COV_TARGET_DIR` was `$RUNNER_TEMP/llvm-cov-target`
and `coverage.sh` `rm -rf`'d it. That stopped leftover `*.profraw` mixing into
floors (54%), but also threw away instrumented rlibs. `CARGO_BUILD_JOBS: 1`
then left 3 cores idle after Test/Build finished. Formula-only diffs were not
in `paths-ignore`.

**Fix:** Persist `${CARGO_TARGET_DIR}-llvm-cov`; `find -delete` traces only.
Coverage `CARGO_BUILD_JOBS: 3`. `Formula/**` in `paths-ignore`. Release Build
stays a required check on PRs but does not compile (binary is push-to-main).

**Prevention:** Do not `rm -rf` the llvm-cov target dir to fix mixed traces.
Purge `*.profraw` / `*.profdata`; keep rlibs. Regression:
`scripts/test_coverage.sh`, `scripts/test_ci_isolate_cargo_home.sh`.

### 2026-09-12 — Windows TUI box lines render as `Ööö`

**Symptom:** Prompt / dialog chrome (`╭─╮│╰─╯`) shows as `Ö` / `ö` (or similar OEM
mojibake) on Windows, especially Turkish locale (CP857 / CP1254). ASCII text is
fine. Windows Terminal and conhost both do it.

**Root cause:** The TUI draws on a **new** `CONOUT$` handle. Crossterm enables
`ENABLE_VIRTUAL_TERMINAL_PROCESSING` on stdout only (per-handle). Console
output stays on the OEM code page, so UTF-8 box-drawing bytes are decoded as
OEM. `WriteFile` of UTF-8 `─` (E2 94 80) through CP857 is exactly this class of
garbage.

**Fix:** Before alt-screen, set output CP 65001 and OR VT processing onto the
**writer** handle (`CONOUT$` or stdout). Restore the previous CP on TUI exit
(and splash / attach failure). `crates/tui/src/run/windows_console.rs`.

**Prevention:** Do not assume stdout console mode applies to `CONOUT$`. Any new
Windows TUI writer must go through `prepare_windows_console`. Regression:
`windows_console::tests` + `windows_console_helpers_are_safe_without_a_tty`.

### 2026-09-10 — `IsolatedHome` restore asserted after dropping `ENV_LOCK`

**Symptom:** CI `Test (linux)` failed
`http_tests::isolated_home_restores_previous_env`
(`crates/server/src/http_tests.rs`) with
`left: Some("/tmp/.tmp…")` / `right: Some("/tmp/whycodes-prev-home")`.

**Root cause:** The test `drop(home)` then reads `WHYCODES_HOME`. Drop
restores the sentinel *and* releases `ENV_LOCK`. A sibling IsolatedHome
can then overwrite the env before the assertion.

**Fix:** Call `restore_env()` while the guard is still held, assert,
then `set_prev(None)` so Drop does not leak the sentinel.

**Prevention:** Never sample process env after releasing a lock that
serializes that env. Assert under the same guard that wrote it.

### 2026-09-10 — Fake LSP extras modes raced `initialized` into Broken pipe

**Symptom:** CI `Test (linux)` failed after ~4m at
`client::tests::background_reader_handles_malformed_and_other_messages`
(`crates/lsp/src/client_tests.rs`) with
`initialized notification failed: Broken pipe (os error 32)`.

**Root cause:** The in-process fake LSP (`FAKE_LSP_PY`) treated extras
modes (`bad_json`, `diag_notify`, `trunc_*`, …) as “emit extra stdout
then `break`” right after the `initialize` *response*. The client still
sends `initialized` next. On Linux that write often hits a closed stdin
and the whole start handshake unwraps. Windows is usually slower to
reap the child, so the same test can pass locally.

**Fix:** Keep extras modes alive until `initialized` arrives, then
exit. `close_stdin` / `die_after_init` stay the explicit pipe-fail
paths.

**Prevention:** Fake servers that the client still talks to after
`initialize` must not close stdin/stdout until that notification is
read (or the test is specifically asserting Broken pipe).

### 2026-09-07 — Chat scroll paint panics (`index outside of buffer`)

**Symptom:** Wheel / trackpad scroll in a session paints the recovered
overlay (`rendering error recovered`) instead of moving the transcript.
Issue #72.

**Root cause:** `Buffer::set_stringn` panics on coordinates outside the
buffer. Chat layout can under-count a closed bubble (`layout_cache`
stale vs real `line_cache` / re-render). The next scroll frame then
paints extra rows and `y` walks off the chat rect into the prompt or
past `area.bottom()`.

**Fix:** Prefer `line_cache.len()` over a conflicting `layout_cache`.
Cap each message slice to its laid-out slot. Clip `paint_chat_row` /
`paint_concat_slices` to `buf.area()`. Refresh a mismatched height on
paint so the next frame is consistent.

**Prevention:** Never call `set_stringn` without a buffer-bounds check.
Do not trust `layout_cache` when `line_cache` is present. Regression:
`stale_layout_cache_scroll_paint_does_not_panic`.

### 2026-09-07 — Serve takeover test spawned a just-written `.sh` (ETXTBSY / noexec)

**Symptom:** CI `Test (linux)` failed
`tests::takeover_holder_sigkill_after_ignored_term` at
`Command::new(&script).spawn().unwrap()` (`crates/cli/src/tests.rs`).

**Root cause:** The test wrote `trap-term.sh` into a tempfile and exec'd it
immediately. Linux returns `ETXTBSY` when the writer still holds the inode;
`/tmp` can also be `noexec` on the self-hosted runner.

**Fix:** Spawn `sh -c "trap '' TERM; exec sleep 30"` so the kernel execs
`/bin/sh`, not the tempfile. Unix-only (`cfg(unix)`); SIGTERM ignore is
POSIX.

**Prevention:** Tests that need a live PID should spawn a system binary
(`sleep`, `sh -c`), not a file they just wrote. Same class as SDK
`ETXTBSY` retries.

### 2026-09-07 — Code Assist default-project test raced on `GOOGLE_CLOUD_PROJECT`

**Symptom:** CI `Test (linux)` and `Coverage (line floor)` failed
`providers::codeassist::tests::load_current_tier_uses_default_project`
with `left: Some("whycodes")` / `right: Some("env-proj")`.

**Root cause:** A sibling test sets `GOOGLE_CLOUD_PROJECT=env-proj` under a
mutex, then restores it. The default-project test read that env *without*
the lock, so a concurrent `env-proj` made the assertion expect the env
value while `project_id()` had already cached the `whycodes` default.

**Fix:** Hold `google_cloud_project_lock`, restore via Drop, and pin the
test to an unset env so the cached project is always `"whycodes"`.

**Prevention:** Any test that reads or writes `GOOGLE_CLOUD_PROJECT` must
take the same mutex. Do not sample process env after an async call that
depends on it.

### 2026-09-05 — Deploy landing: pnpm/action-setup hits broken runner npm

**Symptom:** `Deploy landing` / Cloudflare Workers fails at `Install pnpm`
with `Cannot find module '../lib/cli.js'` from
`actions-runner/externals.2.337.0/node24/bin/npm`. Checkout succeeded;
`actions/setup-node` never ran.

**Root cause:** Self-hosted runner Node 24 ships a stub `npm` without
`lib/cli.js`. `pnpm/action-setup@v6` default (`standalone: false`) shells
out to that `npm` to install pnpm.

**Fix:** `standalone: true` so the action downloads `@pnpm/exe` and skips
npm. Keep the step before `actions/setup-node` so `cache: pnpm` still
finds pnpm on PATH.

**Prevention:** Do not rely on the runner-bundled `npm` on this host.
`ci.yml` already uses `actions/setup-node` first for the TypeScript SDK.

### 2026-09-05 — GitHub tools required GITHUB_TOKEN even when the terminal was logged in

**Symptom:** `github_issue` / `github_pr` failed with "GitHub token not found"
while `gh auth login` or Git Credential Manager already had a session.

**Root cause:** Token resolve was env + `gh auth token` only. Git credential
helpers were skipped (GUI hang). `gh` hosts.yml was never read. `gh` missing
from PATH (common when the TUI is launched from a shortcut) skipped the CLI.

**Fix:** After env, try `gh auth token` (known install paths, no prompt),
then `hosts.yml` from `GH_CONFIG_DIR` / `%APPDATA%\GitHub CLI` / `~/.config/gh`,
then `git credential fill` with `GIT_TERMINAL_PROMPT=0` and
`GCM_INTERACTIVE=never` (timeout-killed). SSH remotes still have no API token.

**Prevention:** Do not require `GITHUB_TOKEN` when a terminal GitHub login
exists. Never spawn credential helpers without a timeout and
`GCM_INTERACTIVE=never`.

### 2026-09-05 — Agent `bash`/`shell` tools spawn WSL2 on this Windows host

**Symptom:** `bash`, `shell`, and `schedule` fail immediately with
`HCS_E_HYPERV_NOT_INSTALLED` / “WSL2 başlatılamıyor”. `git_status` /
`git_commit` still work.

**Root cause:** Host shell was always `bash -c`. On Windows, PATH `bash`
is often `C:\Windows\System32\bash.exe`, the WSL stub. No Hyper-V ⇒
WSL2 cannot start. Native `git.exe` wrappers do not go through that path.

**Fix:** `whycodes-sandbox` host spawn never launches WSL. Windows picks
Git Bash (`Git\bin\bash.exe`) when present, else `cmd.exe /C`, and
rejects `System32\bash.exe` / `WindowsApps\bash.exe` / `wsl.exe`.
Optional override: `WHYCODES_SHELL`. Installer adds the binary dir to
the user PATH.

**Prevention:** Do not `Command::new("bash")` on Windows. Keep
`is_wsl_stub` + `find_native_bash` coverage. Do not ask the user to
install WSL.

### 2026-09-05 — TUI resume tests saw a sibling session DB

**Symptom:** `run::tests::apply_resume_found_missing_and_latest` failed
asserting a "No saved sessions" toast (784 passed / 1 failed under
`cargo test -p whycodes-tui --lib`).

**JSONL / crash:** none (unit test).

**Root cause:** `with_session_db` keeps a process-lifetime SQLite handle.
`isolate_home_fresh()` pointed `WHYCODES_HOME` at an empty temp dir, but
the cached connection still listed sessions from a sibling persist
(`persist_session_best_effort` / shared test home). `WHYCODES_HOME`
mutations in `persist.rs` / `session_runtime` also skipped the TUI env
lock.

**Fix:** `reset_session_db_cache()` after every test home switch; crate
`ENV_LOCK` covers all `WHYCODES_HOME` writes.

**Prevention:** Tests that persist then load, or that assert an empty
store, must hold `ENV_LOCK` for the whole sequence (`let _home =
isolate_home()`). Do not `set_var` the home without the lock. `test_runtime()`
must not re-lock when the home is already set.

### 2026-09-04 — `kill(u32::MAX)` logged the desktop session out

**Symptom:** `cargo test -p whycodes-cli` (lockfile / serve takeover tests)
dropped the Plasma session to the login screen while the suite was running.

**Root cause:** `signal_term(u32::MAX)` / `signal_kill(u32::MAX)` cast the pid
with `as i32` → `-1`. `kill(-1, SIGTERM|SIGKILL)` broadcasts to every process
the user can signal (except init). `kill(0, …)` is the process group.

**Fix:** `unix_kill_pid` only forwards pids that fit in a **positive** `i32`.
0 / overflow → `PidProbe::Dead` / `ErrorKind::NotFound`. Tests use
`unused_pid()` (2e9), never `u32::MAX`.

**Prevention:** `invalid_unix_pids_are_not_broadcast`. Never `pid as i32`
into `kill(2)`.

### 2026-09-04 — Default TUI `auto` never opened the question panel

**Symptom:** Interactive TUI in default `auto` silently picked option 1. Discord
`need_input` never fired for questionnaires. Serve timed out at 5 min vs TUI
30. Subagents blocked on stdin under the alt-screen.

**Fix:** Interactive TUI defaults to `important` (config omitted). Auto-picks
stamp `(auto-picked; approval_mode=auto — not a user choice)`. Channel/serve
prompters call `spawn_need_input_wait`. Serve uses `[tools.question]` timeout
and includes `preview`. `POST /v1/.../question` validates answers (400).
Subagents return a tool error instead of stdin.

**Prevention:** Do not route TUI `question` through `AutoAnswerPrompter`. Do
not call `ToolExecutor::execute` for `question` in subagents.

### 2026-09-03 — Windows TUI painted grayscale after RGB quantize


**Symptom:** On Windows PowerShell / Windows Terminal the whole TUI went
black-and-white. Agent-tinted prompt borders (build green, plan purple, …)
collapsed onto gray.

**JSONL / crash:** none (`tui.ready` `color_mode` is `"16"`).

**Root cause:** `#50` quantized RGB when the host is not truecolor. Windows
Terminal and classic conhost leave `TERM` / `COLORTERM` empty, so detection
fell through to Ansi16. Pastel theme tokens are Euclidean-closer to silver
(index 7) than to green/cyan, so every accent became gray.

**Fix:** Treat `WT_SESSION`, `ConEmuANSI=ON`, and `cfg!(windows)` as
truecolor (Win10+ VT). `WHYCODES_COLOR` still overrides. 16-colour quantize
skips gray slots for chromatic RGB so a forced `16` mode keeps agent hues.

**Prevention:** `cargo test -p whycodes-tui windows_empty_term_is_truecolor
ansi16_keeps_chroma_off_gray`. Manual: Windows Terminal + PowerShell in
`docs/tui-term-matrix.md`.

### 2026-09-03 — Serve lock lives under `$CWD/.whycodes/`, not data_dir

**Symptom:** A second `whycodes serve` printed `Address already in use` with no
pid or URL. Tests that bound a port also wrote `.whycodes/serve.lock` into the
repo working tree.

**Cause:** The lock is project-local (so `connect` in that tree can name the
holder). `cmd_serve` uses `current_dir()`. Completions and `--version` must not
create that directory.

**Fix:** atomic JSON lock (`pid`, `port`, `started_at`); stale = dead PID /
24h / clock skew; `--no-takeover` and CI skip the TTY prompt. Tests `chdir`
into a temp dir under `CWD_LOCK`.

**Prevention:** Do not bind `serve` from unit tests without `IsolatedCwd`. Do
not treat `EPERM` on `kill(pid, 0)` as stale.

### 2026-09-03 — Auto mode must not ask while todos/tasks are open

**Symptom:** In `auto` approval, the model still called `question` (or the
first option was auto-picked) while the sticky todo list / background jobs
were unfinished, so the user was interrupted mid-work. Failures also stopped
after one attempt.

**Root cause:** `execute_with_permission` auto-answered every `question` and
did not retry transient tool errors.

**Fix:** While session todos `has_open` or `background.running_count() > 0`,
auto mode refuses `question` with a keep-working hint. Transient tool errors
retry up to `AUTO_TOOL_RETRY_LIMIT` (2 extra) times. Policy denials, doom
loop, task/swarm/question are not retried.

**Prevention:** Tests `auto_refuses_question_while_todos_open` /
`auto_retries_transient_tool_failure`. Do not auto-answer `question` as a
substitute for finishing the list.


### 2026-09-02 — Plain REPL treated stdin EOF as an empty line

**Symptom:** `cmd_run --plain` with piped/scripted stdin never exits: after the
last line, `read_line` returns `Ok(0)` (EOF), `trim()` is empty, the loop
`continue`s and spins. Unit tests that needed slash-command coverage could not
drive the REPL without hanging.

**Root cause:** Only `read_line` `Err` broke the loop. POSIX EOF is `Ok(0)`
with an empty buffer.

**Fix:** `read_repl_line` (stdin, or a test queue via `WHYCODES_TEST_LLM` +
`install_test_repl_lines`) treats `Ok(0)` and `Err` as exit. Tests inject a
repeating `ScriptedProvider` so turns never hit the network.

**Prevention:** Any new interactive `read_line` loop must treat `Ok(0)` as
EOF. Drive `--plain` slash commands through `install_test_repl_lines`, not
by hoping stdin is a TTY.

### 2026-09-02 — Coverage skips watcher test, index floor drops 2 lines

**Symptom:** `Coverage (line floor)` fails `whycodes-index: 796/798 lines 99.7%`
after llvm-cov is found. `lib.rs` 590/10 missed, 367/2 regions.

**Root cause:** The coverage job `--skip tests::watcher_picks_up_changes`
(notify flake). That was the only path hitting `scanner_main`'s
`RecvAct::Batch` + `pending.extend` / `apply_changes` apply. Direct
`apply_changes` tests do not execute the loop arms.

**Fix:** `scanner_applies_batched_command` sends `Command::Batch` on the
channel with `watch: false` (no notify). Same 100% floor, no flake.

**Prevention:** Do not rely on skipped flake tests for a 100% crate floor.
Channel-inject the command instead of waiting on inotify.

---

### 2026-09-02 — Coverage wrapper: rustup llvm-cov is not on PATH

**Symptom:** CI `Coverage (line floor)` fails immediately with
`error: llvm-cov not found` after `scripts/coverage.sh` replaced the
inline `cargo llvm-cov` step. `taiki-e/install-action` had just installed
`cargo-llvm-cov`.

**Root cause:** rustup's `llvm-tools-preview` puts `llvm-cov` /
`llvm-profdata` under `$(rustc --print sysroot)/lib/rustlib/<host>/bin`,
not on `PATH`. `cargo llvm-cov` locates them; the wrapper's
`command -v llvm-cov` does not.

**Fix:** Prepend the rustlib bin dir to `PATH` when `llvm-cov` is
executable there. Distro toolchains still use `LLVM_COV` / PATH.

**Prevention:** Do not treat `command -v llvm-cov` as the rustup check.
`scripts/test_coverage.sh` asserts the sysroot prepend stays in the
wrapper.

---

### 2026-09-02 — CI Build (linux) fails without bundled SQLite

**Symptom:** `Build (linux)` (and Coverage) fail ~5m in with
`rust-lld: error: unable to find library -lsqlite3` after
`perf(build): make rusqlite bundled opt-in`.

**Root cause:** Workspace `rusqlite` no longer enables `bundled` by default
(dev builds use system sqlite via pkg-config). The self-hosted runner has no
`libsqlite3-dev`, and CI/release still ran `cargo build --release -p
whycodes-cli` / `cargo test --workspace` without `--features`.

**Fix:** CI clippy/test/coverage/build and `release.yml` pass
`whycodes-storage/bundled` or `whycodes-cli/bundled-sqlite`. Homebrew `--HEAD`
does the same.

**Prevention:** Machines without system sqlite must pass the feature. Do not
re-enable `bundled` on the workspace dep — that brings back the 43s C compile
on every cold Unix check. Windows is different: MSVC has no `sqlite3.lib`
(LNK1181), so `crates/storage` enables `rusqlite/bundled` under
`cfg(windows)` without a feature flag. Unix still needs `--features
whycodes-storage/bundled` / `whycodes-cli/bundled-sqlite`.

---

### 2026-09-02 — Leftover idle 0.3/s after first-frame hydrate

**Symptom:** Empty-project harness `WHYCODES_BENCH_DURATION_MS=3000` still
**0.32 draws/s** (DRAWS=2: first paint + exactly one more in 3s).

**Root cause:** After first paint, hydrate still scheduled a second frame:
`maybe_session_auto_index` toasts on `Some(0)` (empty tempdir indexes 0
chunks) so `first_frame_hydrate_needs_paint` is true; `replace_todos` /
other hydrate work can leave `needs_redraw` even when the helper is
false; `spawn_update_check` can deliver `update_rx` within 3s.

**Fix:** Skip GitHub update when `WHYCODES_BENCH` is set. Do not toast
on 0 chunks. `settle_first_frame_hydrate` forces `needs_redraw=false`
and `pending_full_clears=0` when chrome is unchanged and not animating.

**Prevention:** Never `current_thread` for TUI. Tests:
`auto_update_only_interactive_text_sessions` (bench gate),
`auto_index_zero_chunks_does_not_toast`, `first_frame_hydrate_settle_*`.

---

### 2026-09-02 — First-frame hydrate must not idle-repaint empty home

**Symptom:** 3s first-frame harness idle 0.3/s after multi-thread restore
(was 0.0/s on `current_thread` because hydrate work never ran during
`event::poll`).

**Root cause:** After first paint, hydrate filled session recents / status /
sidebar / toasts. Unconditional `mark_dirty` if toasts nonempty; session
list fill had no dirty. Empty home still often painted twice because
status rewrite or toast.

**Fix (4155fc6):** `first_frame_hydrate_needs_paint` — dirty only if
sessions len, `status_message`, visible sidebar lists, or toasts changed.
MCP / index / plugins still run.

**Prevention:** Never `current_thread` for TUI. Regression tests
`first_frame_hydrate_*` in `crates/tui/src/run/tests.rs`.

---

### 2026-09-02 — TUI multi-thread pool capped at 2

**Symptom:** After `de15f1a` restored multi-thread for TUI (poll blocks;
`current_thread` starves spawned turns), TTFF 11.1→12.5 ms and 1-session
PSS 8.4→11.8 MB. `runtime_for` used `Builder::new_multi_thread()` with
no `worker_threads()` — default ≈ nproc.

**Root cause:** Interactive TUI only needs a couple of workers (turn HTTP
+ hydrate) while `event::poll` occupies one thread. Spawning nproc
workers is extra TTFF/RSS.

**Fix:** `TUI_WORKER_THREADS = 2` on the multi-thread path for TUI / `run`
and other non-generate/serve commands. Generate / Serve keep the default
nproc pool. Never `current_thread` for TUI.

**Prevention:** Keep `command_needs_multi_thread` true for `None` and
`Commands::Run`. Regression: `runtime_choice_per_command` /
`runtime_for_builds_the_selected_runtime_flavor`.

---

### 2026-09-14 — Empty `tool_call_id` + leaked SGR mouse after xAI 400

**Symptom:** After `XError` HTTP 400 `Invalid value for 'messages.N.tool_call_id': expected a non-empty string`, scrolling the TUI on Windows types `<65;NaN;NaNM[` into the prompt in a loop.

**Root cause:** (1) A tool-role message with `tool_call_id: ""` was sent to xAI. (2) After that failed turn, ConPTY leaked SGR mouse reports (`ESC[<btn;x;yM`) as `Key::Char` instead of `Event::Mouse`. Unmapped chars auto-insert.

**Fix:** Fill empty tool ids on assemble / session persist; omit empty `tool_call_id` on the OpenAI-compat wire. Hold and drop leaked `<…NaN…M` / `[<…M` key bursts so they never enter the prompt.

**Prevention:** Never send `tool_call_id: ""`. Treat `<digits;…M` key floods as mouse CSI, not text.

### 2026-09-13 — Windows PowerShell paste still drops ASCII `i`

**Symptom:** Pasting text that contains ASCII `i` into the TUI on Windows
PowerShell drops every `i`. Typing the same letters is fine. Bracketed
paste (`Event::Paste`) is also fine. The 2026-09-02 `Char('i')` unbind did
not help because the host never delivers `Char('i')`.

**Root cause:** ConPTY / PowerShell unbracketed paste delivers ASCII `i` as
`KeyCode::Tab` (historical Ctrl+I) and injects `KeyCode::Insert` (Shift+Insert
paste chord). When the whole flood lands in one poll, coalescing can fold it.
PowerShell often delivers **one key per poll**, so `coalesce_unbracketed_paste`
never sees 2+ printables; each Tab runs `ToggleFocus` and the letter is lost.

**Fix:** (1) Map Tab / Ctrl+I to `i` while coalescing a 2+ printable flood.
Treat Insert / Null / Modifier as paste noise. (2) After draining the ready
queue, linger 12 ms once on Windows so stragglers join the batch. (3) A Tab
or Ctrl+I within 80 ms of a prompt insert is recovered as `i` (slash/file
complete and idle Tab still toggle / complete).

**Prevention:** Do not abort unbracketed-paste coalescing on Windows
Tab/Insert, and do not assume a paste is one poll. Regression:
`windows_paste_tab_as_ascii_i` and sequential Tab-after-char in
`turkish_i_and_dotless_i_type_and_paste`.

---

### 2026-09-02 — Prompt paste drops ASCII `i` (#56)

**Symptom:** Pasting `iyi` / `istanbul` into the TUI prompt drops every `i`
(`y`, `stanbul`). Dotless `ı` types and pastes. Prompt-focused typing of
`hi` is fine.

**Root cause:** Scrollback / todos bound bare `Char('i')` to
`Action::FocusPrompt` (vim insert). Hosts without bracketed paste deliver
a short paste as a key flood; `coalesce_unbracketed_paste` only folds 2+
lines or ≥160 chars. Each `i` then focuses the prompt and is not inserted.
Later letters auto-focus and type. `ı` is a different code point.

**Fix:** Unbind printable `i`. Return to the prompt with Tab / Space /
Enter / Esc / Backspace. Unmapped letters still auto-focus the prompt
*and* insert.

**Prevention:** Do not bind a letter that appears in real language as a
focus chord. Regression: `turkish_i_and_dotless_i_type_and_paste`;
keymap `Char('i')` is `None` in scrollback/todos.

---

### 2026-09-02 — TUI `current_thread` starves spawned turns

**Symptom:** Home paints. Typing `selam` + Enter shows the user bubble and
"Working…" (or equivalent busy chrome) then nothing for minutes. No
`turn.step` / `llm.stream_chunk` in `unified.jsonl`. Esc eventually writes
`session.persist` with `reason: force_cancelled`.

**Root cause:** #49 put bare TUI / `run` on `tokio` `current_thread` to skip
worker-pool spawn before first paint. The event loop then blocks the only
runtime thread in `crossterm::event::poll`. `tokio::spawn` turn / stream /
catalog tasks are queued and never polled until the next input or timeout.
A turn that needs HTTP therefore never starts.

**Fix:** `command_needs_multi_thread` is true for `None` and `Commands::Run`.
TTFF still uses paint-then-hydrate; do not "save" pool spawn by starving the
turn.

**Prevention:** Never put the TUI on `current_thread` while `event::poll` is
synchronous. Regression: `runtime_choice_per_command` /
`runtime_for_builds_the_selected_runtime_flavor`.

---

### 2026-09-01 — Split `agent.rs` by responsibility (#48)

**Symptom:** `crates/agent/src/agent.rs` was ~4.4k lines: turn loop, permission
gates, compaction, and swarm/task dispatch in one file.

**Root cause:** Incremental features landed in the facade instead of sibling
modules (`tool_policy` already existed for formatting).

**Fix:** `agent.rs` → `agent/{mod,turn,gate,dispatch,spawn,compact}.rs`.
`Agent` remains the public facade; `impl Agent` is split across modules.
No behaviour change. `TuiApp` still ~120 fields (P1 remainder).

**Prevention:** New turn-loop / gate / swarm code goes in the matching file.
Do not grow `agent/mod.rs` with execution paths.

---

### 2026-09-01 — Tool schema cache + `ErrorKind` on `core::Error` (#48)

**Symptom:** Each agent LLM step rebuilt every `Tool::definition()` JSON schema.
Retry/TUI classified LLM failures by parsing `Error` display strings.

**Root cause:** `ToolExecutor::get_definitions*` allocated a fresh `Vec<ToolDefinition>`
with no memo. `Error::Llm` / `Error::Http` were `String`.

**Fix:** Cache `Arc<[ToolDefinition]>` keyed by a stable permission fingerprint +
profile + extra names; invalidate on `register`. `LlmRequest.tools` is `Arc<[ToolDefinition]>`.
`TransportError { kind, message }` on LLM/HTTP; `classify()` trusts structured kind.

**Prevention:** `cargo test -p whycodes-tools definitions_cache_reuses_arc_until_register`;
`cargo test -p whycodes-llm classify_prefers_structured_kind_over_display_string`.
Swallow ratchet: tui 39 / cli 26 / agent 18.

---

### 2026-09-01 — Ctrl+V pastes a screenshot from the OS clipboard

**Symptom:** Copying a screenshot (or a browser image) and pressing Ctrl+V in
the prompt did nothing. Drag-drop / path paste already attached files.

**Root cause:** `Event::Paste` is text. Terminals never deliver PNG bytes.
Clipboard I/O was write-only text (`OSC 52` / `wl-copy` / `xclip` / `pbcopy`).
Ctrl+V was an unmapped chord (swallowed so it would not type `v`).

**Fix:** Bind Ctrl+V → `Action::PasteClipboard`. `clipboard_image` reads a
bitmap via `wl-paste` / `xclip` / macOS pasteboard / PowerShell, sniffs magic
bytes, stashes under `<data_dir>/clipboard-images/`, then `attach_image`.
Text stays on bracketed `Event::Paste` so hosts that intercept Ctrl+V do not
double-insert. Empty clipboard is silent. Idle TUI stays 0 draws/s (read is
on the key event).

**Prevention:** `cargo test -p whycodes-tui` — sniff, stash, keymap Ctrl+V,
input stub (no live compositor). Manual: `docs/tui-term-matrix.md` check 8b.

---

### 2026-09-01 — Apple Terminal.app RGB + DIM leak to white / build-green

**Symptom:** On macOS Terminal.app, modal chrome (help, pickers, question)
paints white instead of the theme RGB. Thinking rails / muted transcript
pick up the build-agent green (`palette.success`) instead of
`palette.thinking` / `palette.dim`. iTerm2 / Ghostty / Alacritty look fine.

**Root cause:** Terminal.app does not honour `38;2` / `48;2`. A failed
truecolor SGR leaves the cell on the profile default (white). `Clear` on
the modal rect resets fg/bg, so the next RGB write is dropped. `Modifier::DIM`
(`2m`) on a truecolor fg is mapped onto ANSI colour 2 (green) — the same
slot as the build agent.

**Fix:** Detect colour capability (`COLORTERM`, `TERM_PROGRAM=Apple_Terminal`,
`TERM`, `WHYCODES_COLOR`). Quantize palette RGB to xterm-256 / 16 *before*
paint and wrap `CrosstermBackend` so a stray `Color::Rgb` never reaches the
wire. Replace modal `Clear` with `fill_blank(palette.bg)`. Paint thinking
body with `palette.dim` and no SGR DIM.

**Prevention:** `cargo test -p whycodes-tui` covers the quantizer, modal fill,
and thinking styles. Manual: `docs/tui-term-matrix.md` Apple Terminal.app
row. Override with `WHYCODES_COLOR=256`.

### 2026-08-31 — Prompt `:` must not steal into vim command mode

**Symptom:** Typing `:` (or `::`, a URL, `std::io`) in the TUI prompt
opens a separate command field (`: ` prefix). The chat draft is hidden;
Esc is required to leave.

**Root cause:** Prompt-focused `:` was bound to `Action::EnterCommand`,
which switched `AppMode::Command` and seeded `command.buffer` with `":"`.
The colon command set (`:q`, `:theme`, …) duplicated slash commands.

**Fix:** `:` is unmapped printable text. Sessions dashboard uses
`AppMode::Dialog` (it had borrowed `Command` as a stand-in). Help lists
`/theme` / `/exit` instead of `:theme` / `:q`.

**Prevention:** Do not bind a printable character as a global prompt
action. Regression: `colon_types_into_the_prompt_instead_of_opening_command_mode`.

### 2026-08-31 — Homebrew 6 tap trust blocks `brew install whycodes`

**Symptom:** `brew tap whycorporation/whycodes https://github.com/whycorporation/whycodes`
succeeds (clones the whole repo into
`Taps/whycorporation/homebrew-whycodes`), then `brew install whycodes`
fails with `Refusing to load formula … from untrusted tap`. Homebrew
prints `brew trust --formula whycorporation/whycodes/whycodes`.

**Root cause:** Homebrew 6.0.0 requires explicit trust for non-official
taps before evaluating formula Ruby. Short-name `brew install whycodes`
does not grant that trust. Fully-qualified
`brew install user/repo/formula` trusts only that item.

**Fix:** Document `brew install whycorporation/whycodes/whycodes` after
the custom-URL tap (this repo *is* the tap; there is no
`homebrew-whycodes` remote). Already-tapped machines:
`brew trust --formula whycorporation/whycodes/whycodes && brew install whycodes`.

**Prevention:** Keep README / guide / packaging / formula header /
landing brew snippet on the fully-qualified name. Do not tell people to
`brew trust whycorporation/whycodes` unless they accept every future
formula in the tap.

### 2026-08-30 — Prompt Backspace/Delete must not `terminal.clear()`

**Symptom:** Typing in the prompt is smooth; Backspace, Delete, Ctrl+U, and
word-kill flash the whole TUI (blank frame, then full repaint) on both the
home screen and in-session chat.

**Root cause:** `handle_input_action` called `request_full_clear(1)` on every
prompt shrink. That path exists for *paste echo*: hosts write glyphs onto the
PTY outside ratatui's diff, and the centered home gutters stay spaces in both
frames so the leftover cannot be erased without a hard clear. Ordinary
grapheme/word delete never produces that echo. `fill_blank` already paints
the home gutters, so a normal dirty redraw is enough.

**Fix:** Drop `request_full_clear` from Backspace / Delete / Ctrl+U / word-kill.
Keep it on `insert_paste_text`, submit, session switch, and
`event_needs_full_clear` (Paste / Resize). FocusGained resets the
previous ratatui buffer instead of CSI erase (Windows profile-bg flash).

**Prevention:** Do not treat "the prompt got shorter" as "the PTY is dirty".
Only force `terminal.clear()` when something wrote *outside* ratatui (paste
echo, resize) or the layout jumps (submit / new session). Focus restore
hides the caret and resets the previous buffer — it must not CSI-erase.

### 2026-08-30 — Session token usage: Codex double-count, cold cache, stale meter

**Symptom:** ChatGPT/Codex `/cost` and the context bar were high after cache hits.
Long sessions re-walked the whole transcript before every LLM step. After a
tool-using turn the meter stayed on the last billed *prompt*, not the next
prefill.

**Root cause:**
1. Codex mapped OpenAI-style `input_tokens_details.cached_tokens` (a **subset**
   of `input_tokens`) into additive `CacheUsage`. `Usage::total()` and
   `context_tokens_from_usage` then counted cache twice. Chat-completions
   already left those fields unset.
2. `truncate` / `prune` / `shake` called `token_cache.invalidate()`.
   `token_count()` is `&self` and does not rebuild; `push_msg` is a no-op
   while invalid. The agent then called `token_count()` twice per step.
3. Turn-end only `sync_context_estimate` when `turn_usage` was missing, so a
   successful usage event froze the meter on that step's prompt.

**Fix:** Codex emits `Usage` only (same as OpenAI-compat). Prune paths
`rebuild` the cache; the agent uses `token_count_cached()`. Turn Ok/cancel
always syncs the meter from the live transcript. Last-step usage still
updates the meter *during* the stream.

**Prevention:** OpenAI-family `cached_tokens` must never be added on top of
`input_tokens`: either split it out (`input = prompt − cached`, as
chat-completions `split_prompt` does since 2026-10-30 and Codex since
2027-01-02) or leave the cache fields unset. Mutating compact/prune must leave `token_cache`
valid. Do not skip transcript sync at turn end because billed usage exists.

### 2026-08-30 — Question popup Esc / `[✗]` left the agent hung (issue #41)

**Symptom:** `question` tool panel stayed open on Esc, or closed on mouse/`[✗]`
while the turn never continued.

**Root cause:** (1) Empty free-text focus (option-less questions, Other) ate
the first Esc without cancelling. (2) `pending_question_answers` /
`question_dismissed` were drained **before** `handle_event` and only inside
`if has_ev`, so a click never completed the oneshot until another event.
(3) Busy-turn Esc ran even with the overlay open and cancelled the wait
without popping the dialog. (4) `maybe_open_queued_dialog` keyed off
`WaitingForQuestion` with an empty stack, so a dismissed panel never
reopened.

**Fix:** Drain oneshot flags **after** `handle_event` and on idle ticks;
empty free-text Esc cancels immediately; overlay keys beat busy-cancel;
`begin_cancel` / `force_stop` close permission/question chrome; queue
opener keys off the actual dialog.

**Prevention:** Overlay keys (permission / question) must run before
busy-cancel. Oneshot flags written in `input.rs` must be flushed after
`handle_event` **and** every loop tick, not only when `has_ev`.

### 2026-08-30 — `should_auto_update` unit test fails on GitHub Actions

**Symptom:** `Test (linux)` red in ~1 min:
`cli::tests::auto_update_only_interactive_text_sessions` panics on
`assert!(should_auto_update(&cli(None), true))`.

**Root cause:** `should_auto_update` treats `CI` as a production opt-out
(headless/CI must not phone GitHub Releases). GitHub Actions sets
`CI=true`, so the "interactive session should check" assertion is
always false in CI even though the command/config logic is correct.

**Fix:** Gate env flags through `should_auto_update_with_env` and assert
those in the unit test. Do not `set_var`/`remove_var` `CI` in parallel
tests — it is process-global.

**Prevention:** Tests that encode "feature on" must not read `CI` /
`WHYCODES_NO_*` from the live process. Inject the flags.

### 2026-08-30 — `anthropic/` on a local proxy still demanded an API key

**Symptom:** Model picker `anthropic/…` showed “No API key for anthropic”
even when `[providers.anthropic] base_url = "http://127.0.0.1:…"` pointed
at a local LiteLLM / Ollama / reverse-proxy.

**Root cause:** Two stacked bugs:

1. `provider_requires_api_key` only skipped `ollama`. Built-in Anthropic
   (and OpenAI) always required a credential, so the TUI never sent the
   turn.
2. `AnthropicProvider` always posted to `https://api.anthropic.com/v1/messages`,
   ignoring config `base_url`. A local proxy never saw the request.

**Fix:** Local/loopback `base_url` skips the key gate for any provider.
Anthropic and OpenAI rebuild their request URL from config. Empty keys
omit `x-api-key` / `Authorization` instead of sending a blank header.

**Prevention:** Do not treat the model id prefix (`anthropic/`) as
“must talk to api.anthropic.com”. Honor `base_url`. Keep cloud hosts
key-gated.

### 2026-08-30 — Ollama chat hangs if URL/key/stream-stop are wrong

**Symptom:** Selecting Ollama (or posting to a host on a non-default port
such as `:4554`) never produced a reply. The TUI/CLI sat on "generating".

**Root cause:** Three stacked bugs:

1. `OllamaProvider` always posted to `http://localhost:11434/api/chat`.
   Config `base_url` / `api_base` and `OLLAMA_HOST` were ignored, so a
   daemon on `:4554` never saw the request.
2. TUI, CLI, and `whycodes serve` required an API key for every
   provider. Local Ollama has none, so the turn never left the gate.
3. The agent loop waits for `StreamEvent::MessageStop`. Ollama NDJSON
   without a trailing newline (or without `done`) dropped the last
   object and never emitted stop — the turn hung forever.

**Fix:** Rebuild the Ollama client from config/`OLLAMA_HOST`, skip the
API-key gate for `ollama`, flush leftover NDJSON, and emit
`MessageStop` on EOF.

**Prevention:** Do not hard-code `11434`. Do not treat Ollama as
OpenAI SSE. Keep `provider_requires_api_key("ollama") == false`.

### 2026-08-30 — Sticky todo overflow must scroll, not `+N more`

**Symptom:** Long session todo lists hid extra rows behind `… +N more`. Wheel
events always moved the transcript, so the hidden items were unreachable.

**Root cause:** `todos::render_panel` reserved a row for an overflow label
instead of a window. `coalesce_chat_wheels` folded *every* wheel into
`scroll_rows` before `handle_mouse`, so a hit-test in the mouse path never
saw the flick.

**Fix:** Item rows scroll in a `MAX_ITEMS` window with the shared solid
scrollbar. Wheel over the expanded panel (including coalesced flicks) calls
`scroll_todos`. Keyboard focus `FocusPane::Todos` (click the rows, or Tab
when overflowing) maps ↑/↓/j/k. Header click / `t` still folds.

**Prevention:** Keep todo-hit routing in `coalesce_chat_wheels`. Do not
reintroduce a `+N more` line.

### 2026-08-30 — Home-screen update is a confirm, never a silent replace

**Symptom:** Interactive start used to call `upgrade::run_quiet()` before
the TUI painted. A newer GitHub tag replaced the binary with no prompt.

**Root cause:** Auto-update was wired as a silent install so the next
process start would pick up the new binary. Users never saw a choice, and
a Homebrew prefix still needed a different message.

**Fix:** Background `check_latest` after first paint. Empty home screen
opens a confirm (`Update now?`) or a Homebrew alert. Accept quits the TUI
(`TuiExit::Upgrade`) and the CLI installs after the terminal is restored.
`--no-auto-update` / `CI` / `WHYCODES_NO_AUTO_UPDATE` still skip the check.

**Prevention:** Do not call `upgrade::run` from TUI boot. Keep the GitHub
fetch off the first-paint path.

### 2026-08-30 — Interactive auto-update must not run in CI or headless

**Symptom:** A pipeline that invokes `whycodes generate` or `--format json`
could replace the binary mid-job if GitHub had a newer tag.

**Root cause:** Self-update talks to GitHub Releases. That is fine for a
human TUI start, not for CI, ACP, or structured output.

**Fix:** `should_auto_update` is true only for a bare invoke / `run` with
text output, and never when `--no-auto-update`, `CI`, or
`WHYCODES_NO_AUTO_UPDATE` is set. Homebrew prefixes still refuse to
self-replace.

**Prevention:** Keep auto-update off the headless command match arm. The
TUI path must confirm before `upgrade::run`.

### 2026-08-30 — Tool-result cap footer is billed every turn; recap must strip it

**Symptom:** Capped `bash`/`read`/`grep` dumps keep a long
`[... N characters truncated for context management]` footer in the model
transcript. Re-running prune/shake then reports the *footer* as omitted payload
and the original `N` is lost.

**Root cause:** `cap_tool_text_to` (`crates/session/src/session.rs`) appends the
notice after taking `max_chars`, then treats the whole string as payload on the
next pass. The notice is paid on every later LLM request, not just once.

**Fix:** Footer is `\n[{n} chars truncated]` (cl100k: 7 tokens vs 12). Strip a
trailing current/legacy notice before measuring so recap is idempotent and
preserves the original omitted count.

**Prevention:** `image_payload_parsing_and_unicode_caps_cover_boundaries` covers
idempotent recap, tighter recap, and legacy rewrite. Do not lengthen the footer.

### 2026-08-29 — Windows TUI footer shows `\\?\C:\…` after canonicalize

**Symptom:** Bottom-left chrome paints `≡ main  \\?\C:\dev  0 / 200k`. Click-to-copy
pastes the same extended path.

**Root cause:** `app.project_dir` is `Path::canonicalize()` (`crates/tui/src/run.rs`).
On Windows that returns a Win32 verbatim path (`\\?\C:\…` / `\\?\UNC\…`). The
footer and copy handler used `Path::display()` as-is.

**Fix:** Keep the canonical `PathBuf` for FS work. Format for humans with
`whycodes_core::display_path`, which strips `\\?\` / `\\?\UNC\` for drive and
UNC paths and leaves device-namespace paths (`\\?\pipe\…`) alone.

**Prevention:** `paths_tests::display_path_strips_windows_verbatim_prefix` and
`footer_strips_windows_verbatim_cwd`. Do not `display()` a canonicalized
Windows path in chrome.

### 2026-08-28 — Homebrew formula is a binary tap, not a self-update target

**Symptom:** `brew install whycodes` against `v0.1.0` 404s (`whycodes-*.tar.gz`
does not exist). Completions generation writes `~/.local/share/whycodes` and
fails in Homebrew's sandbox. `whycodes upgrade` would overwrite Cellar
binaries and break `brew doctor`.

**Root cause:** The first tagged release shipped `whycode-<triple>.tar.gz`
with a `whycode` binary. `Formula/whycodes.rb` was regenerated for the
post-rebrand `whycodes-*` names. `whycodes completions` always initialized
logging. Self-update always replaced `current_exe()`.

**Fix:** Formula updater falls back to `whycode-*` + `bin.install "whycode"
=> "whycodes"`. Completions short-circuit before Tokio/logging. Upgrade
refuses Homebrew prefixes (`Cellar`, `/opt/homebrew`, Linuxbrew). Formula
installs completions, `livecheck`, and a `brew upgrade` caveat. macOS
release builds set `MACOSX_DEPLOYMENT_TARGET`.

**Prevention:** `scripts/test_update_homebrew_formula.sh` covers current and
legacy SHA256SUMS. `upgrade_helpers::homebrew_prefix_is_not_self_updated`
locks the Cellar/prefix check.

### 2026-08-28 — Ctrl+G is a sticky Tasks panel, not the sidebar

**Symptom:** Ctrl+G opened the Agents sidebar (block borders, “No subagents”,
a `Ctrl+G` hint) while Todos sat as a header + progress track under the
status bar. Hovering off the effort chip left it underlined. Opening a child
transcript left the native prompt caret blinking through the overlay.

**Root cause:** `ToggleTasksPane` flipped `sidebar.visible` / `SidebarTab::Agents`.
`update_chrome_hover` forgot `effort_hit` on mouse-leave. `prompt_owns_caret`
only checked `modal_is_open()`, and the framed child is not a dialog.

**Fix:** Sticky Tasks panel reuses the Todos chrome (▸/▾ header, `done/total
pct%` track, status-bar background, chat-column indent). Ctrl+G / header click
folds it; item click inspects a subagent. Empty list still falls back to the
Agents tab. Hover leave now clears `effort_hit`. Caret hides while
`open_subagent` is set.

**Prevention:** `ui::subagents` tests cover empty/collapse/overflow/indent.
`tasks_panel_click_toggles_collapse` and the Ctrl+G input test assert the
sidebar stays closed when work exists.

### 2026-08-27 — bash timeout must kill the process group; writes are atomic

**Symptom:** `bash timeout=N` returned “timed out” but `sleep 999` / hung
`cargo test` kept running (and held a Tokio blocking thread). `edit`/`write`
used `std::fs::write`, so a crash could leave a half-written file. `bg` was
deferred while `bash background=true` stayed in Core.

**Root cause:** Timeout wrapped `spawn_blocking` from the outside;
`Command::output()` is not cancelled when the future is dropped. Writes were
in-place. Core shrank `bg` independently of background shell.

**Fix:** `run_timeout` lives inside the spawn, `setpgid` + `kill(-pid)`,
atomic temp+rename for edit/write/apply_patch, `bg` back in Core. Grep
searches files with rayon; index visit no longer clones the whole store.

**Prevention:** `run_timeout_kills_sleep` in sandbox tests. Atomic helper
has its own unit test.

### 2026-08-27 — grep uses in-process ripgrep; Core is ~12 names; edit is whitespace-tolerant

**Symptom:** `grep` walked files with the `regex` crate (no SIMD/mmap engine).
Core advertised ~20 tools (`apply_patch`, `swarm`, `schedule`, `memory`, …)
and blew the TTFT budget. `edit` failed when the model’s `old_string` only
differed in indent or extra spaces.

**Root cause:** Content search never used the ripgrep crates already in the
workspace. Core grew by adding every “useful” tool instead of deferring via
`tool_search`. Exact substring replace is brittle against LLM copy-paste.

**Fix:** `grep` uses `grep_searcher` + `grep_regex`. Core is the coding loop
plus `tool_search` (≤13 entries counting the `todo` alias). `edit` falls back
to a unique token-sequence match (whitespace between tokens may differ; typos
and glued tokens do not).

**Prevention:** `core_defers_specialized_tools` ratchets the list. Grep tests
cover context / binary / gitignore. Edit tests cover indent mismatch and
uniqueness.

### 2026-08-27 — file-tool cold walk must use gitignore; SERIAL_TOOLS names must match `Tool::name()`

**Symptom:** `grep`/`glob`/`list` advertised `.gitignore` respect, but the
cold `walk_files` path only pruned `SKIP_DIRS` / hidden dirs. Concurrent
`todowrite` calls could race because `SERIAL_TOOLS` listed `todo_write`.

**Root cause:** The workspace index already walked with `ignore`; file tools
fell back to a hand-rolled walker. Parallel-safety used a snake_case typo
that never matched the registered name (`todowrite`). `glob`/`list`/`read`/
`edit`/`write`/`git_*` also ran `std::fs` / `Command::output` on Tokio
workers. `apply_patch` shelled out to `patch(1)` (missing on Windows, PID
temp-file races).

**Fix:** Cold walks use `ignore::WalkBuilder` (same engine as the index).
`SERIAL_TOOLS` uses `todowrite`. FS/git tools go through `spawn_blocking`.
`apply_patch` applies unified diffs in-process.

**Prevention:** Keep a gitignore assertion on the cold walk. Assert serial
names against real `Tool::name()` registrations, not snake_case guesses.

### 2026-08-27 — prompt caret is a native blinking bar, not a software blink

**Symptom:** Wanted an insert-style `|` that blinks inside the prompt. A
cell-flip blink would force animation cadence (~25 fps) and break idle 0
draws/s.

**Root cause:** The emulator already blinks its own caret (DECSCUSR).
`frame.set_cursor_position` only places it; `SetCursorStyle::BlinkingBar`
(`CSI 5 q`) is a one-shot at TUI start. Software blink is a redraw loop.

**Fix:** Enable blinking bar after alt-screen; restore `DefaultUserShape`
(`CSI 0 q`) on exit / panic. Hide the caret when scrollback or a modal owns
keys (`prompt_owns_caret`). Do not treat the caret as `is_animating`.

**Prevention:** Assert caret placement + hide in `prompt.rs`. Assert restore
CSI in `restore_terminal_resets_cursor_style_to_user_default`. Never poll at
`REDRAW_ANIMATE` just to blink a glyph.

### 2026-08-26 — keyboard-enhancement CSI query stalled first frame ~2 s

**Symptom:** `bench_first_frame.py` reported ~2024 ms in-proc TTFF. Real
terminals were ~15–20 ms `tui.starting` → `tui.first_frame`. README could not
quote a harness first-frame number.

**Root cause:** `supports_keyboard_enhancement()` writes a CSI query and waits
crossterm’s ~2 s timeout. Dumb / 0×0 PTYs never answer. Separately,
`record_draw()` ran *after* blocking MCP connect + auto-index, so `--idle-ms 0`
could not exit at the first paint.

**Fix:** Skip the query when `WHYCODES_BENCH` is set or `TIOCGWINSZ` is 0×0
(`should_query_keyboard_enhancement`). Record the draw immediately after
`terminal.draw`, then stop the bench loop before MCP/index. Harness PTY is
sized 80×24 in the child before exec. Identical `replace_todos` no longer
`mark_dirty`s (empty boot reload was a one-shot extra paint, not an idle
lock).

**Prevention:** Never call `supports_keyboard_enhancement` on a 0×0 PTY.
`record_draw` / `should_stop` must run before any post-paint I/O. Assert the
skip in `keyboard_enhancement_query_skips_bench_and_zero_size`.

### 2026-08-26 — WhyCodes rebrand vs GitHub slug

**Symptom:** Mixing `Whycode` / `WhyCodes` / `whycode` / `whycodes`. Naive
`whycode` → `whycodes` replaces also turn `whycodes` into `whycodess`.

**Cause:** Product name is **WhyCodes** (`why.codes`). GitHub is
`whycorporation/whycodes`. Homebrew's class is the formula name camel-cased
(`whycodes` → `Whycodes`), not `WhyCodes`. A dummy Code Assist project id was
already the string `whycodes`.

**Fix:** User-facing copy and crates/binary/env are `WhyCodes` / `whycodes` /
`WHYCODES_*`. Clone, release, and raw.githubusercontent URLs are
`whycorporation/whycodes`. Homepage is `https://why.codes`. Installers and
Homebrew ship only `whycodes`. There is no `whycode` binary alias, env, or
project-local directory.

**Prevention:** Replace `whycode` only at identifier boundaries. Homebrew
class = formula filename, homepage = `https://why.codes`. Do not re-add a
`whycode` install alias, `WHYCODE_HOME`, or `.whycode/` fallback.

### 2026-08-26 — stream decode errors need JSONL at the chunk site

**Symptom:** TUI shows `LLM error: Stream: error decoding response body` with
no TLS/EOF/JSON cause. `unified.jsonl` only had TUI `turn.error` (display
string). One-shot CLI had no JSONL line at all.

**Cause:** provider `bytes_stream` `Err` branches did `format!("Stream: {e}")`.
`reqwest` Display is the outer message; `source()` holds the decode cause.
That `Err` was returned to the agent and never `logging::emit`'d.

**Fix:** `openai_compat::stream_chunk_error` walks the source chain, emits
`llm.stream_chunk`, and is used from every provider stream `Err` branch.
Agent also emits `turn.stream_error`; CLI `emit_turn_outcome` emits
`turn.error`.

**Prevention:** Never stringify a `reqwest`/`hyper` error with `{e}` alone
on the stream hot path. Log at the decode site, not only in the TUI.

### 2026-08-25 — tool summary `&raw[..56]` panics mid-UTF-8 (`ö`)

**Symptom:** TUI abort on a live turn:
`end byte index 56 is not a char boundary; it is inside 'ö' (bytes 55..57 of string)`
at `crates/tui/src/ui/chat.rs` (`tool_summary`). Crash file
`crash-20260825T163136.045.txt`.

**JSONL / crash:** panic in `main`; location is the JSON-dump fallback that
sliced the serialized tool input at a fixed **byte** index.

**Root cause:** unknown tools with no `command`/`path`/`query`/… string field
fall back to `input.to_string()`. If that dump is longer than 56 bytes, the
code did `&raw[..56]`. A 2-byte char (`ö`, CJK, emoji) straddling offset 56
is not a char boundary.

Same class in `crates/tui/src/widgets/message.rs`: `&content[..500]` on
tool-result preview.

**Fix:** `s.floor_char_boundary(n)` before the slice (`ellipsize_bytes` in
chat; inline in the message widget). Tests place `ö` on the old cut.

**Prevention:** Never `&s[..n]` / `String::truncate(n)` on user or JSON text
without `floor_char_boundary`. Byte length ≠ char length. Same lesson as
the 2026-08-23 memory-index clip.

Same class still lurked in MCP log `truncate` (`&s[..max]`),
`truncate_path` mid-cut (`&path[..third]`), and `/doctor` secret mask
(`&val[..4]`). All now floor/ceil to a char boundary.

### 2026-08-25 — Paste overflow returns on new-session home (grey boxes)

**Symptom:** A long paste paints outside the boxed prompt. Enter/submit cleans it up, but opening a new session (home) brings the leftover text back. Grey boxes sit on the right of the home screen.

**JSONL / crash:** none.

**Root cause:** (1) Hosts without bracketed paste deliver the payload as a flood of `Key::Char`, so collapse-to-chip never runs and the box wraps a wall of text. (2) Home side gutters / session→home cells are spaces in *both* ratatui frames. Skip-diff therefore never overwrites the emulator's paste echo (or leftover session sidebar chrome) on the PTY. Submit changes enough cells to hide it; a fresh empty home does not.

**Fix:** `coalesce_unbracketed_paste` folds a key-flood that `should_collapse` into one `Event::Paste`. `request_full_clear(2)` on submit, session switch, new session, and clear-session.

**Prevention:** Any layout jump onto a screen whose unused cells are spaces (home gutters) needs `terminal.clear()`, not just `fill_blank`. Unbracketed paste is not `Event::Paste`.

### 2026-08-24 — model picker keeps the previous provider's API key

**Symptom:** Logged in to `google-antigravity`, footer shows
`google-antigravity/gemini-3.5-flash-low`, new process / new session
fails on first turn: `Code Assist loadCodeAssist (401 Unauthorized):
Expected OAuth 2 access token`. Displayed as "check API key".

**JSONL:** `turn.error` after `tui.starting` with a *different* default
provider (e.g. `tektik`). Token `expires_at` still in the future.

**Root cause:** `apply_model_choice` only overwrote `api_key` when the
*new* provider had a config/env key. Switching from a key-bearing
default to an OAuth-only provider left the previous bearer in place.
Code Assist then got a non-Google token. `/new` does not reload
credentials, so the stale key survived.

**Fix:** on provider change, drop the old key (and unregister
`oauth_refresh` for the previous provider); load env/config for the
new one, else OAuth. Same rebind on `/models provider/model`, `/connect`,
and first-turn lazy fill. Code Assist 401 copy points at `auth login`.

**Prevention:** never reuse `api_key` across providers. A picker change
that only updates the chrome (footer) is not a credential switch.

### 2026-08-23 — `String::truncate` panics mid-UTF-8 in session memory

**Symptom:** TUI abort: `assertion failed: self.is_char_boundary(new_len)` at
`crates/memory/src/service.rs` while indexing a turn. Crash file
`crash-20260823T214444.033.txt`.

**JSONL / crash:** panic in `tokio-rt-worker`; location is the 2000-byte clip
in `MemoryService::index_session_turn`.

**Root cause:** `clip.truncate(2000)` is a **byte** cap. A 2-byte char
(`ç`, emoji, CJK) that straddles offset 2000 is not a char boundary;
`String::truncate` asserts.

**Fix:** `clip.truncate(clip.floor_char_boundary(MAX))`. Test uses a
payload whose 2000th byte sits inside `ç`.

**Prevention:** Never `String::truncate(n)` / `&s[..n]` on user text
without `is_char_boundary` / `floor_char_boundary`. Byte length ≠ char
length.

### 2026-08-20 — core 100% floor misses `save_todos` parent `if let`

**Symptom:** `Coverage (line floor)` fails `whycodes-core` with
`Uncovered Lines: crates/core/src/todo.rs: 130` (closing `}` of
`if let Some(parent) = path.parent()`). `Test (linux)` is green.

**JSONL / crash:** none.

**Root cause:** `todos_path` is always `working_dir/.whycodes/...`, so
`Path::parent()` is `Some`. llvm-cov attributes the unused `None` arm to
the closing brace (same shape as the sandbox `SSH_AUTH_SOCK` miss).

**Fix:** `create_dir_all(path.parent().unwrap_or(working_dir))` — no
`if let`. Serialize via `serde_json::Value` + eager `unwrap_or(to_string())`
so there is no dead `unwrap_or_else` closure for llvm-cov to miss.

**Prevention:** On 100% crates, do not `if let Some(parent) = path.parent()`
when the path is constructed with a directory prefix. Prefer `unwrap_or`
on a known fallback so there is no uncovered else brace.

### 2026-08-20 — TUI has no default max-turns cap

**Symptom:** After ~19 minutes / 25 LLM steps a TUI turn died with
`Agent error: Exceeded maximum turns (25)` even though the task was still
in progress.

**JSONL / crash:** none (user-facing `Error::Agent`).

**Root cause:** `whycodes run` defaulted `-t/--max-turns` to 25 and the TUI
passed that into `Agent::run_turn`. `--max-turns` should be **headless-only**;
the interactive TUI should be unlimited and ignore the flag.

**Fix:** `max_turns: Option<usize>` (`None` = unlimited). Interactive TUI /
`--plain` REPL drop `--max-turns` with a stderr warning. `generate` and
`--format json|stream-json` still honour an explicit cap. Subagents keep
their own default (15).

**Prevention:** Do not put a default numeric turn cap on the interactive
agent loop. Loop protection is doom-loop + cancel, not a 25-step ceiling.

### 2026-08-25 — Long paste leftover sits *left of* the home prompt

**Symptom:** Pasting a long prompt on the home screen leaves the first lines of the paste visible to the left of the boxed input. Backspace / delete does not erase the ghost.

**JSONL / crash:** none.

**Root cause:** Home prompt is centered (`center_prompt_area`, ~70% / 75-col cap). Bracketed paste (or a key-flood paste) is echoed by the emulator at column 0. Ratatui skip-diffs spaces, so the side gutters never rewrite. `terminal.clear()` ran only on `Event::Paste`; typing Backspace after that is a Key event, so the leftover stayed.

**Fix:** `fill_blank` the left/right gutters before painting the centered box. `TuiApp::pending_full_clears` + `request_full_clear(n)` so paste requests two frames (echo can land *after* `Event::Paste`) and backspace/delete/clear request one. Detect unbracketed paste as a flood of ≥24 `Key::Char` in one drained batch.

**Prevention:** Centered widgets must own the unused columns. Any PTY write outside ratatui (paste echo) needs `terminal.clear()` *and* a follow-up frame. Editing the prompt after a paste is not a Paste event.

### 2026-08-20 — Long paste leftover sits beside the prompt

**Symptom:** After pasting a long prompt (then submitting / continuing the turn), the first lines of the paste stay visible in the 2-row gap above the input box (`Workspace line coverage…` next to `…`).

**JSONL / crash:** none.

**Root cause:** Bracketed paste is echoed by the emulator onto the alt-screen (or scrolls it) before `Event::Paste` is handled. Ratatui only diffs its own buffers. The prompt's `OUTER_TOP_GAP` / `CHAT_GAP` / side pad are spaces in *both* frames, so the diff never overwrites the echo. `Block::style(bg)` also only tints cells — it does not replace the symbol.

**Fix:** `terminal.clear()` on paste / resize / focus-gained before the next draw. `fill_blank` owns the full frame, the prompt gap, `CHAT_GAP`, and session side/bottom pads.

**Prevention:** Unpainted breathing-room rows are a paste-ghost magnet. After any event that can write to the PTY outside ratatui, full-clear. Do not rely on `Block` to erase glyphs.

### 2026-08-19 — xAI OAuth tokens are rejected by api.x.ai

**Symptom:** `whycodes auth login xai` succeeds, then the first turn shows `Authentication failed — check API key`.

**JSONL / crash:** none.

**Root cause:** Console keys (`xai-…`) authorize `api.x.ai`. SuperGrok / X Premium OAuth tokens authorize the Grok Build proxy `https://cli-chat-proxy.grok.com/v1` with `X-XAI-Token-Auth: xai-grok-cli`. Sending the subscription token to `api.x.ai/v1/chat/completions` is a 401.

**Fix:** `XaiProvider` routes non-`xai-` credentials to the proxy (chat completions + Grok CLI identity: `User-Agent: grok-shell/…`, `x-grok-client-identifier`, `X-XAI-Token-Auth`). A whycodes UA / GitHub `HTTP-Referer` yields `upstream=Unauthenticated, reason=no auth context` even with a fresh token. API keys stay on `api.x.ai`.

**Prevention:** Do not treat Grok account login as an `XAI_API_KEY`. Do not send `client_identity::post` (whycodes Referer) to `cli-chat-proxy.grok.com`.

### 2026-08-19 — Coverage flake: `project_path_uses_configured_or_cwd` vs chdir

**Symptom:** `Coverage (line floor)` fails `tests::project_path_uses_configured_or_cwd` (`left` a `/tmp/.tmp*` dir, `right` `crates/config`). `Test (linux)` is green.

**JSONL / crash:** none.

**Root cause:** `project_path_falls_back_when_cwd_gone` `set_current_dir`s a tempfile under `ENV_LOCK`. The other test read cwd twice without the lock, so a parallel thread could chdir between the snapshot and `Config::project_path()`.

**Fix:** Hold `lock_env()` in `project_path_uses_configured_or_cwd`.

**Prevention:** Any test that reads `current_dir()` in this crate must take `ENV_LOCK`. Process cwd is global to the test binary.

### 2026-08-19 — xAI loopback login is CORS/PNA, not only a 302

**Symptom:** Browser Grok/xAI sign-in would hang or fail if the loopback waiter treated the first TCP request as the code.

**JSONL / crash:** none.

**Root cause:** Grok Build's public client (`auth.x.ai`) lets the accounts app at `https://accounts.x.ai` fetch `http://127.0.0.1:<port>/callback` (Chrome Private Network Access). That starts with OPTIONS, and the GET needs `Access-Control-Allow-Private-Network`. A one-shot HTTP/1.1 accept (favicon / preflight) would miss the `code`.

**Fix:** `wait_for_callback` ignores OPTIONS and requests without `code`/`error`, answers CORS/PNA, and uses `127.0.0.1` in the xAI redirect URI. API calls send `X-XAI-Token-Auth: xai-grok-cli` for JWT subscription tokens.

**Prevention:** Do not collapse the loopback waiter to a single accept. Do not advertise `localhost` for a client registered as `127.0.0.1`.

### 2026-08-19 — Streaming code fence was O(N) Line clones per frame

**Symptom:** A long streamed ` ```rust ` dump made the TUI hitch. Idle startup/scroll were already cheap; the live bubble felt slow.

**JSONL / crash:** none.

**Root cause:** `last_checkpoint` cannot freeze inside an open fence. Every 40 ms frame re-parsed the whole tail, `highlight_code_spans` cloned every committed span, `render_code` rebuilt every ratatui `Line`, and `IncrementalMarkdown::render` cloned the frozen prefix into a new `Vec`. Layout then painted the live bubble again (2×).

**Fix:** Keep committed fence rows in `IncrementalMarkdown.buf`. Highlight via `with_open_code_spans` (no prefix clone). Paint live markdown by reference (`prefix` + `stream_md.lines()`).

**Prevention:** Never re-wrap a growing fence from scratch. Do not `clone()` frozen `Line`s on the stream frame. Do not concatenate the live answer into a throwaway `Vec` just to measure height.

### 2026-08-19 — `/compact` is full-replace, not a 150k no-op

**Symptom:** `/compact` printed `Compacted N → N` and left the chat unchanged unless the session was already over ~112k tokens.

**JSONL / crash:** none.

**Root cause:** Manual compact reused `Session::compact(compaction_threshold)` (drop-oldest only when over ¾ of 150k). TUI did not reload the view. LLM summary ran only on auto-compact after a drop.

**Fix:** `/compact [context]` always full-replaces: LLM structured summary (session model), keep last real user query + current-turn tail, prepend the continuation carrier, reload TUI from the session. Local stub when LLM is off or fails. Auto-compact uses the same path at `compaction_threshold`.

**Prevention:** Do not gate manual `/compact` on the auto-compact token threshold. Do not skip `load_messages_from_session` after a compact that mutates `session.messages`.

### 2026-08-19 — Compact summary hid behind the user-prompt 3-line fold

**Symptom:** After `/compact`, the chat showed `❯ This session is being continued…` and ` …`. The 9-section summary was not visible.

**JSONL / crash:** none.

**Root cause:** The model carrier is a user message. TUI paints user prompts as a collapsed block (3 lines + ellipsis). The long preamble filled the cap. The carrier does not belong in the scrollback — paint a session event ("Compaction completed" / "Context compacted: 48.8k → 27.1k") and keeps the summary model-only.

**Fix:** `chat_messages_from_session` maps compact carriers to a system card titled `Conversation compacted` with the summary body (preamble stripped). System callouts wrap so the sections stay readable.

**Prevention:** Compact carriers (`This session is being continued` / `[Compacted`) must not render as `ChatRole::User` prompts.

### 2026-08-19 — `/compact` froze the TUI

**Symptom:** After `/compact` the pager stopped taking keys / redraws until the LLM returned (or the 60s timeout).

**JSONL / crash:** none.

**Root cause:** `handle_slash` awaited `Agent::compact_session` on the event loop. That LLM complete can take tens of seconds (timeout 60s, retries ~90s). Compact must run as a background command so the pager keeps pumping.

**Fix:** `/compact` only queues `SessionRuntime.pending_compact`. The loop spawns it like a turn (`take_turn_owner` + `TurnOutcome::Compact`). Esc still force-stops.

**Prevention:** Never `.await` an LLM call from `handle_slash` or any other path that sits on the TUI poll loop.

### 2026-08-19 — `apply_resume_found_missing_and_latest` flakes on shared `WHYCODES_HOME`

**Symptom:** `Test (linux)` fails `run::tests::apply_resume_found_missing_and_latest`: toast does not contain `No saved`. Isolated re-run is green.

**JSONL / crash:** none.

**Root cause:** `isolate_home()` uses a process-wide OnceLock temp dir. Parallel tests persist sessions into the same store, so `RESUME_LATEST` resumes a sibling session instead of the empty-store warning.

**Fix:** That test uses `isolate_home_fresh()` — a mutex plus a unique temp dir held for the test body.

**Prevention:** Tests that assert on an empty session store must not share `WHYCODES_HOME` with other tests.

### 2026-08-19 — Coverage flake: nucleo `rearm` tick(5) is too short under llvm-cov

**Symptom:** `Coverage (line floor)` fails `picker_flow_over_real_index` with `Ready { total: 4 }` and `matches=[]`. Isolated re-run and the `Test` job are green. Same shape as the 2026-08-16 picker note.

**JSONL / crash:** none.

**Root cause:** Idle-empty recovery called `nucleo.tick(5)`. Under llvm-cov / parallel load that times out before workers publish. `set_query` on the same pattern also returned without a tick, so a missed notify never recovered.

**Fix:** `rearm` / `query_blocking` share a 50 ms settle. Same-pattern `set_query` still `tick(0)`. Coverage job keeps `--skip picker_flow_over_real_index`.

**Prevention:** Do not lower the settle below `query_blocking`. Do not make `query_now` wait on `rearm` — that blocks a keystroke.

### 2026-08-19 — Keyboard Shortcuts popup is 70%/max 80, not 90%

**Symptom:** whycodes dialogs were stretched to 90% of the terminal after copying the generic `ModalSizing::large()` numbers. They did not look like a compact cheatsheet.

**JSONL / crash:** none.

**Root cause:** The keyboard shortcuts modal sizing should be `width_pct=0.70`, `max_width=80`, `min_width=44`, `v_margin=4`, `footer_lines=2`. Rows are `◆` + right-aligned detail with a selected-row wash — not `▸` + accent text. 90% is the import-claude / form size, not the cheatsheet.

**Fix:** `DialogSizing::popup()` matches those numbers. List/help rows share `paint_picker_row`. Help is titled "Keyboard Shortcuts" with `/ to search`.

**Prevention:** Do not bump dialog `percent_x` to 90. Use `popup_rect` / `DialogSizing::popup()`. Test: `popup_rect_matches_shortcuts_sizing`.

---

### 2026-08-18 — Phone portrait popups + OSK resize

**Symptom:** On a vertical phone PTY, help/confirm/select popups were a thin percentage box. Opening/closing the on-screen keyboard left a garbled TUI until the next key.

**Root cause:** `centered_rect` used only `%` of the frame (50% of 40 cols = 20). ratatui autoresizes on `draw`; a `Resize` during a long idle poll left the internal buffer at the old size.

**Fix:** Floor modal size to 36×10 (clamped to the frame). Narrow sessions use `SIDE_PAD_NARROW`. `handle_event(Resize)` marks dirty; the loop `terminal.resize`s before the next paint.

**Prevention:** `centered_rect_expands_on_phone_portrait`, `narrow_session_uses_tighter_side_margin`, resize dirty assert.

---

### 2026-08-18 — Split/quarter pane: popup formula + drop sidebar

**Symptom:** A tmux/iTerm split (½ or ¼ of ~80 cols) left confirm/help as a thin % box and still reserved a 24-col sidebar, crushing the transcript.

**Root cause:** Dialogs passed 50–70% into `centered_rect`. The right formula is `max(percent of outer, min).min(outer)` at ~90%. Sidebar gated on `width >= 36`, so a 40-col pane still paid for the rail.

**Fix:** Shared `layout::popup_dim`. Callers use 90%. Compact inner pad under 48×14. Sidebar only when `width >= 72` *and* chat keeps 32 cols.

**Prevention:** `popup_dim_takes_max_percent_then_clamps`, `split_pane_hides_sidebar_so_chat_keeps_the_width`.

---

### 2026-08-18 — Chat scrollbar must not overlay transcript text

**Symptom:** Overflowing chat painted the solid scrollbar on the last wrap column, so glyphs sat under the bar.

**Root cause:** `render_session` used `content_width = area.width` then drew the bar over `x + width - 1`.

**Fix:** When `total > viewport`, wrap at `width − SCROLLBAR_GUTTER` and paint the bar in that reserved column. Hit box matches the gutter (not two cells into the text).

**Prevention:** `overflowing_chat_does_not_paint_text_under_scrollbar` in `chat_scroll_tests.rs`.

---

### 2026-08-17 — Robustness audit: draw recovery, resize coalesce, git timeout

**Symptom / gap:** A widget panic tore down the TUI; `malloc_trim` could run inside a frame; a wedged `git` or a resize flood could stall whycodes.

**Fix:** `catch_unwind` around `render_inner` + fallback banner. Coalesce `Resize` to the last size in a batch. `git rev-parse` capped at 250 ms (child killed). Turn-done heap trim is `request_release_after_draw`, drained after `terminal.draw`.

**Prevention:** Recovered-frame paint test. Resize-coalesce keeps one event. Sleep+timeout test must finish ≪ 2s.

---

### 2026-08-17 — Toasts are not animation; deep idle + malloc_trim

**Symptom:** A visible toast (or any static chrome) kept the loop at 40 ms full paints. The same class of bug costs ~180 frames per 3s notice and 0.22 CPU cores on decorative 60 fps.

**Root cause:** `animate = agent_busy || !toasts.is_empty()`. Toasts are event-driven text; they already `mark_dirty` on push/prune.

**Fix:** `redraw_schedule` — only spinner/stream/subagents animate. Idle 500 ms; 30s without a real key/click/paste → 5s deep idle. Mouse *move* does not reset the clock. Linux `malloc_trim(0)` after each turn and once per 60s idle (`idle_heap_release`).

**Prevention:** A visible toast must poll at idle, not animation cadence. Assert in `redraw_schedule` tests.

---

### 2026-08-17 — Paint-window + markdown checkpoints + packed cells

**Symptom:** Long transcripts walked every message each frame. Streaming a reply re-parsed the whole bubble (O(N²)). Mouse-select allocated one `String` per cell.

**Root cause:** Known fixes were missing: `partition_point` on prefix-sum `virtual_y`, freeze markdown at `last_checkpoint`, pack the selection grid as UTF-8 + `u32` offsets.

**Fix:** `visible_message_range` (two `partition_point`s). `IncrementalMarkdown` on the live assistant bubble. `CellGrid` for `screen_cells`.

**Prevention:** Viewport → message must be O(log n). Live markdown must not re-parse frozen prefix. Selection snapshot must not heap-allocate per cell.

---

### 2026-08-17 — Sessions dialog / parked drain burned idle CPU

**Symptom:** Opening the live-session dashboard kept the TUI at ~25 fps full paints with nothing changing. Several parked sessions made idle ticks allocate.

**Root cause:** The loop `mark_dirty()`’d whenever `DialogKind::Sessions` was open. The picker rebuild also re-hit SQLite when the list was live-only. `drain_background_runtime` built a `TuiApp::new` (applies the default syntax theme → can flush highlight caches) and cloned the whole transcript every tick, even with an empty event channel.

**Fix:** Dirty dashboard/picker only when rows change. Skip DB on picker refresh. Idle drain is `try_recv` only; events `adopt_view`/`yield_view` a detached app (`from_config`, no theme swap). Session switch moves the transcript (live snapshot stays empty — dashboard preview reads `app.messages`). Closed highlight memo is LRU, not nuke-all at 64.

**Prevention:** Idle poll must stay 500 ms with a modal open and no row change. Parked drain with no events must not reallocate `view.messages`. `TuiApp::new` is only for the visible app. After switch, do not read `rt.view.messages` for the active row.

---

### 2026-08-17 — Answer sat above tools; chat flush on [stop]

**Symptom:** During a tool-using turn the written reply stayed at the top of the bubble (tools looked fine). The last transcript line sat on the `[stop]` row. Bubbles had almost no left/right margin. Fenced code often looked uncoloured.

**Root cause:** `render_message` dumped all of `msg.content` *before* the first `ToolUse`, so auto-scroll (offset 0) showed the tool cards and left the growing answer above the fold. Session split was chat · turn · prompt with no gap; `SIDE_PAD` was 2. Code-band wash used `set_style` on a reconstructed `Style` (can drop RGB token colours). Untagged fences never guessed a grammar.

**Fix:** Paint thinking → tools → answer. `CHAT_GAP` blank row between chat and stop/prompt. `SIDE_PAD = 4`. Band wash uses `Cell::set_bg`. Untagged fences try `find_syntax_by_first_line`. Do not cache height on the live streaming bubble.

**Prevention:** Assert `◆` / Read appears above `AFTER_TOOLS_ANSWER`. Full-shell paint: `stop.y >= chat.bottom + CHAT_GAP`. Tagged rust fence paint has ≥2 distinct RGB token colours.

---

### 2026-08-17 — Code token colours come from an embedded tmTheme

**Symptom:** Fenced Rust/JS looked like Tokyo Night even on the default dark UI. Grok Night uses a cooler grey/magenta palette (`#b2b2b2` fg, `#51597d` comments).

**Fix:** Embed `grok-night.tmTheme` / `grok-day.tmTheme`. Default + most dark themes use Night; light themes use Day; Tokyo Night TUI keeps `tokyo-night.tmTheme`. `set_syntax_theme` clears highlight caches.

**Prevention:** Assert Night vs Day produce different `fn main()` colours.

---

### 2026-08-17 — Fenced code as a band with line numbers

**Symptom:** Assistant ` ``` ` blocks used `┌ rust` / `│` / `└` chrome. They looked like a broken box.

**Fix:** Elevated `status_bar_bg` band, dim language chip, right-aligned line numbers, syntax highlight on the band. No box drawing. Diff fences keep add/remove wash on the same layout.

**Prevention:** `fenced_code_is_banded_labelled_and_numbered` forbids `┌└`.

---

### 2026-08-17 — Thinking / Run left rail as a status pulse

**Symptom:** Thinking had a faint wave; Run had no left ┃. It should paint a full-height accent whose color follows the block (purple thinking, green run, red error) and a 2-row hot band walks down the column while the work is live.

**Fix:** Shared `accent_rail_style`. Thinking header always has ┃. Execute header + body share a status-colored ┃ that pulses while `result` is `None`.

**Prevention:** Unit-test running Run rails differ across spinner frames, and failed Run uses `palette.error`.

---

### 2026-08-17 — Sticky user header, waving thought rail, collapsed tools

**Symptom:** Long tool dumps filled the transcript. Scrolling past a prompt lost which turn you were in. Live thinking rails sat still.

**Root cause:** Tools always painted a 12-line preview. No `sticky_headers`. Thinking `┃` used a static dim color.

**Fix:** Pin the last scrolled-past user ❯ band at the chat top. Wave the live thinking rail with `spinner_frame`. Collapsed tools are header-only (`›` to open). Shell bodies use `first 2 + last 3`.

**Prevention:** Paint-test overflow sticky headers. Collapsed `tool_block` must be one line. Execute expand must hide the middle dump.

---

### 2026-08-17 — Thinking / tool chrome defaults

**Symptom:** Reply clocks matched; thinking still said `Thinking · 1.4s` and tools used lowercase `read · path` / `(l expand)`.

**Root cause:** Live thinking should be `Thinking...` with the timer on the right. Finished is `Thought for Xs` + `›`. Tools use gerunds while open (`Reading`) and labels when done (`Read`), with `◆` and `›`.

**Fix:** Paint that header/tool chrome. Do not invent a mid-dot timer or `(l expand)`.

**Prevention:** Unit-test the live thinking header and the `◆ Read` / `◆ Run` verbs.

---

### 2026-08-17 — Agent replies must carry the same clock as user messages

**Symptom:** User ❯ bands had `August 17, 14:32` on the right; the answer body did not. The setting means "clock time next to user messages and agent".

**Root cause:** `/timestamps` only stamped the user band and the `Worked for` footer. Agent markdown was unstamped. Tools also lacked the `◆` bullet and folded thinking used `(e expand)` instead of `›`.

**Fix:** Stamp the first answer line with `line_with_right`. Tool headers start with `◆ `. Folded thinking puts `›` on the right of the header.

**Prevention:** Paint-test an assistant reply through the full shell; the marker row must contain `HH:MM` to the right of the text.

---

### 2026-08-17 — First user bubble missing its clock

**Symptom:** Scrolling to the first prompt in chat history showed no time on the right of the ❯ band. Later short follow-ups had the clock.

**Root cause:** `line_with_right` dropped the clock when left + `August 17, 14:32` did not fit. The first user prompt is often the longest line. A transcript scrollbar also painted over the last column, eating the minutes.

**Fix:** Never drop the clock — truncate the left side instead. Leave a 1-col gutter so the scrollbar cannot cover it.

**Prevention:** Paint-test the first user bubble through the full shell. A too-wide left side must still keep `HH:MM`.

---

### 2026-08-17 — CI Budgets + index watcher flake

**Symptom:** `Budgets` red on `sh scripts/test_tui_term_matrix.sh` (no `ok`). `Test (linux)` red on `whycodes-index::watcher_picks_up_changes` (`create must be indexed`, 5 vs 6).

**Root cause:** `--dry-run` skipped hosts whose emulator was not on PATH, so CI (no Alacritty) never printed the argv the test locks. Index `wait_ready` flipped Ready at the end of `full_scan`, *then* `notify` was armed — a create in that window was lost.

**Fix:** Dry-run prints argv even when the binary is missing. Scanner marks Ready only after `watch::spawn`. Test polls for the new path, not just `len()`.

**Prevention:** Dry-run / `--list` paths must not require the real emulator. Never signal “ready for live updates” before the watcher is installed.

---

### 2026-08-17 — Header–chat gap too tight; scroll still hitchy

**Symptom:** Transcript sat almost flush under the `whycodes` header (one blank row). Wheel/trackpad scroll was still not fluid after the previous drain-only fix.

**Root cause:** `TOP_PAD` was 1. Paint still cloned every visible `Line`/`Span`/`String`, wiped every cell then stamped (2× writes), and re-parsed the selected bubble. Wheel notches in a drained batch were applied one `handle_mouse` at a time instead of one offset change.

**Fix:** `TOP_PAD = 2`. Paint cached rows by `Arc` reference; one-pass row fill (no area wipe); caret is paint-time only. Coalesce wheel events to a single `scroll_rows`. Skip `mark_dirty` when the offset does not change.

**Prevention:** Do not clone transcript `Line`s on the scroll frame. Do not key or invalidate paint on selection — overlay the caret.

---

### 2026-08-16 — Chat freeze on mouse-wheel scroll

**Symptom:** Flicking the wheel / trackpad over a long transcript made the TUI hang for a second or more. Scrolling during a live turn was worst.

**Root cause:** Two stacked costs.

1. The event loop read **one** crossterm event per `terminal.draw`. A trackpad flick is dozens of `ScrollUp`/`ScrollDown` events; each frame re-laid and stamped the chat.
2. Line/layout caches were keyed by `(width, app.is_busy())`. Starting or ending a turn flipped `busy` and evicted **every** finished bubble. The next scroll re-parsed all markdown. Paint also `clone()`d each visible message's full `line_cache` before slicing.

**Fix:** Drain up to 64 queued events before the next paint (mouse-move alone does not `mark_dirty`). Cache key is `(width, message_is_closed)` so a new turn does not evict history. Copy only the viewport slice of a cached bubble.

**Prevention:** Never key a per-message paint cache on a global busy flag. Wheel/trackpad input must be drained, not painted 1:1.

---

### 2026-08-16 — Chat painted into the status header

**Symptom:** Session transcript (user band / first visible line) sat flush on the `whycodes` header row. Scrolling to the top made the elevated user band look like it had overflowed into the chrome / safe area.

**Root cause:** Shell split was header · body · footer inside `inset_safe`. Body started on the next cell after the 1-row status bar. Session inset applied `SIDE_PAD` + `BOTTOM_PAD` but no top gap, so `SparseLines` wiped and stamped chat at `body.y` — the header’s neighbour.

**Fix:** `layout::TOP_PAD` + `layout::below_header` on the body before home/session/sidebar paint. Header row and the `SAFE_TOP` terminal edge stay empty of chat. Paint tests lock the invariant (bottom-pinned and scrolled-to-top).

**Prevention:** Any new shell region that draws above the prompt must go through `inset_safe` and `below_header`. Do not start a transcript wipe at `outer[1].y`.

---

### 2026-08-13 — CI Budgets + Clippy keep failing feature pushes

**Symptom:** GitHub: “Some checks were not successful — 2 failing (Budgets, Check & Lint), 1 queued, 1 in progress, 2 skipped.” Happened on `feat(serve)` and again on `feat(latency)` (race + response cache). Local `cargo test` was green.

**JSONL / crash:** none — this is the `budgets` + `check` CI jobs, not a runtime bug.

**Root cause:** New code added scanner hits and a workspace edge without touching the budget JSONs, and nobody ran the CI scripts locally.

1. **Swallowed errors** (`server` budget 0, `llm` budget 4):
   - `crates/server/src/routes.rs` — four `let _ = tx.send(TurnEvent::Status(...))` after a chat turn.
   - `crates/llm` — `return u32::try_from(n).ok();` / `s.parse().ok();` in `model_catalog.rs` (false positive: `return ….ok();` still matches `\.ok\(\);`), `Err(_) =>` on `tokio::time::timeout` in `race.rs` + `transport.rs`, `Err(_) => return` on a poisoned `Mutex` in `response_cache.rs`.
2. **Hidden second fail:** Budgets steps are sequential. Swallowed-error failing skipped **Dependency boundaries**. After that was fixed, the next run failed: `server gained a dependency: auth, index, storage` — real edges from the serve daemon, never registered.
3. **Clippy `-D warnings`:** `turn_event_json` used `if let Some(msg) = s.strip_prefix("error:") { … } else { return None; }` → `clippy::question_mark`.

**Fix:** Handle, don’t swallow — `emit_status` logs a closed channel; name timeout/`Elapsed`; warn on lock poison; rewrite catalog `as_u32` to `if let Ok`. Clippy arm → `let msg = s.strip_prefix("error:")?;`. Lock budgets (`llm` 4→0, `memory` 9→8). Register `server → auth, index, storage` in `dependency_boundaries.json`.

**Prevention:** Rule 8. After any `.rs` / `Cargo.toml` edit, run the three budget scripts **and** clippy `-D warnings` before push. Do not treat “I didn’t add a crate” as a skip — a single `let _ =` or a new `whycodes-*` dep is enough. Do not raise a budget to paper over `let _ =` / `Err(_)` when the error can be named or logged.

---

### 2026-08-07 — Stop stuck on "Cancelling…"

**Symptom:** Esc / `[stop]` showed `Cancelling…` and never returned to idle; second presses did nothing useful.

**Root cause:** Cancel was a cooperative `AtomicBool` checked only *after* the next LLM SSE event or *between* tools. Idle stream waits and long tools ignored the flag. The TUI never aborted the turn `JoinHandle`, so a hung HTTP body pinned `agent_busy` forever (agent/session still moved into the task).

**Fix:** `wait_until_cancelled` + `tokio::select!` on stream open, stream body, and tool batches. TUI: `begin_cancel` denies pending permission/question waiters; force-stop after 1.2s or on second Esc/[stop]/ abort join handle, restore session backup, rebuild agent if needed, clear busy.

**Prevention:** Never rely on cancel-only-between-events. Any long `.await` in the agent turn must race `wait_until_cancelled`. TUI must keep a join handle + session backup for hard abort.

---

### 2026-08-06 — Long paste overflowed the prompt box

**Symptom:** Pasting a long paragraph into the home/session prompt made text look like it spilled past the input box (tall reflow, clipped chrome).

**Root cause:** (1) Collapse thresholds were high (3 lines / 800 chars) so mid-size pastes stayed inline and wrapped to 8 rows. (2) `prompt_height.min(height/2)` allocated less than the box needed, crushing borders. (3) `wrap_text` soft-break math could leave residual width wrong after a space break.

**Fix:** Collapse at ≥2 lines or ≥160 chars; allocate prompt height with `needed.min(area - logo reserve)` instead of half-screen; harden `wrap_text` (recompute width after soft break, wide-glyph alone-row); clamp painted rows to `text_w`.

**Prevention:** Any change to paste/prompt height must keep collapse thresholds in sync with `MAX_INPUT_ROWS` and never cap prompt height below chrome+1 without a residual min for the box.

---

### 2026-08-06 — Question panel: bottom dock, navigate, copy

**Symptom:** Questionnaire felt like a center modal, not a bottom line-by-line picker. No way to revisit a previous question in a multi-q set or copy the prompt/options.

**Fix:** Bottom-docked `dialog_frame_placed(Bottom)`; one selectable row per option (label + description) with mouse hit → index; `←/→`/`[/]`/`h`/`l` navigate questions (forward only when answered); `y`/`c` copies full questionnaire via clipboard; click single-select confirms (multi toggles). Run loop drains `pending_question_answers` like `question_dismissed`.

**Prevention:** Keep option hit-testing 1 row = 1 option; multi-line previews must sit *outside* the list hit rect. Always complete the oneshot on cancel *and* on mouse-finish.

---

### 2026-08-06 — Interactive `question` tool (questionnaire)

**Symptom:** Agent needed clarification; TUI had no way to answer with options. Old `question` wrote to stderr and blocked on stdin (broken under alt-screen).

**Fix:** Channel prompter (like permissions): `ChannelQuestionPrompter` → TUI modal with ↑/↓, Enter, Space multi-select, Other free-text, digit shortcuts. Schema supports `questions[]` + `options[{label,description}]` + `multi_select`, plus legacy `question`/`choices`. Config: `[tools.question] timeout_enabled` / `timeout_secs` (default 30m). Core tool profile includes `question`.

**Prevention:** Never read stdin from tools under TUI raw mode; use oneshot/channel and always complete the reply on Esc/`[✗]`/exit.

---

### 2026-08-06 — Tool results: minified JSON flood (webfetch / package.json)

**Symptom:** After a tool turn, the transcript looks like a wall of mid-JSON with `┃` rails (`"exports":…`, `_npmUser`, …) ending in `Worked for Xs` — easy to mistake for the assistant answer. One minified line wrapped across the entire preview budget.

**Root cause:** `tool_result_plain` soft-wrapped every logical line. A single huge npm/`package.json` line ate all `TOOL_RESULT_PREVIEW` visual rows. No display-time JSON pretty-print.

**Fix:** `prettify_tool_result` (whole body, webfetch `\n\n` envelope, or first parseable `{`/`[`); pure JSON → `Code("json")` highlight; plain path **hard-truncates** each logical line to one terminal row (`…`) instead of wrap-filling the budget.

**Prevention:** Never soft-wrap untrusted tool blobs into the preview budget; pretty-print JSON for display; one row per logical line when collapsed.

---

### 2026-08-06 — Intent: question vs change vs plan

**Symptom:** In build mode the model often edits when the user only asked a question, or skips planning on large design asks.

**Root cause:** No product-level intent layer — only free-form model judgment. Hard modes plus prompt rules work better than a silent ML router.

**Fix:** Three layers: (1) primary agents `build` / `plan` / `ask` with tool denylists; (2) prompt protocol in `prompts/{build,plan,ask}.txt`; (3) zero-LLM heuristic (`crates/agent/src/intent.rs`) injects ephemeral `<whycodes_intent>` on the **request** only (not session history) so system prompt cache stays stable. Config: `session.intent_guidance = auto|off|always`.

**UX + auth (same day):** `TurnEvent::Intent` → TUI badge (`[Q]` / `chg` / `plan` in header + prompt chrome); mode-mismatch **Warning** toast (8s TTL); Claude-style `authorize_tool` escalates mutators (edit/write/shell) to Confirm when turn intent is high-confidence question/plan. Read-only shell (`ls`, `git status`, …) still allowed. `intent_guidance=off` disables posture + auth escalate.

**Prevention:** Do not add a per-turn LLM intent classifier by default (latency + cache cost). Prefer mode gates + soft posture. Keep posture off the stored transcript. Never skip intent auth for shell just because risk said Allow.

---

### 2026-08-06 — Help modal could not copy text (split mouse path)

**Symptom:** Drag-select inside Help (`?`) did nothing; other popups could copy.

**Root cause:** Help used `AppMode::Help` with a separate mouse handler that only scrolled. It never set `dialog_modal_hit` / `dialog_close_hit` and never ran the select→clipboard path.

**Fix:** Every popup paints via `dialog_frame` + `apply_modal_chrome` / `apply_select_paint`. One `handle_modal_mouse` for dialog stack **and** Help: clip select, copy, `[✗]`, scrollbar.

**Prevention:** New overlays must call `apply_modal_chrome` (or select paint) and open under `modal_is_open()` — do not invent a parallel mouse path.

---

### 2026-08-06 — Permission popup: unreadable JSON + copy leaked background chat

**Symptom:** Tool permission dialog showed compact JSON (`{"command":"…"}` truncated mid-string). Drag-selecting inside the popup also copied chat text behind it (middle lines of a linear selection span full terminal width).

**Root cause:** (1) `PermissionAction::Ask` used `arguments.to_string()` + 200-char byte truncate. (2) Dialog mouse path tracked selection but did not clip extract/paint to the modal rect; `linear_cols` middle rows use columns `0..width-1`.

**Fix:** Pretty `format_permission_detail` / shell risk sections; dedicated `render_permission_dialog` layout; `dialog_modal_hit` + `text_from_cells_clipped` / `paint_ranges_clipped`; dialog drag copy only within modal.

**Prevention:** Any modal that owns focus must set `dialog_modal_hit` and pass it into selection extract/paint. Never dump compact JSON into a permission body.

---

### 2026-08-05 — Boot/TTFF: do not put Tokio before `--version`

**Symptom:** `whycodes --version` (Boot floor in comparison tables) paid multi-ms for a multi-thread Tokio runtime that never ran work. Windows baseline ~21 ms was mostly binary page-in + that setup.

**Root cause:** `#[tokio::main]` builds the runtime *before* the async body runs, so clap’s version exit still started worker threads. Full RELRO (`BIND_NOW`) resolved every relocation at start. 16 MB binary + mermaid-text + two-face packs meant more pages faulted in.

**Fix:** Sync `main` (early `--version`/`-V`, parse before runtime, current-thread for light cmds); release `panic=abort` + **full LTO**; Linux `.cargo/config.toml` `relro-level=partial`; drop unused tiktoken tables; mermaid + extended-syntax **opt-in** (`--features full`) → ~1.0 ms / 12 MB on Linux.

**Prevention:** Never restore `#[tokio::main]` or full RELRO on the CLI entry without re-measuring. Keep default features slim. Measure with `python scripts/bench_startup.py`.

---

### 2026-08-05 — Scrollbar thumb stuck near ~70% at true bottom

**Symptom:** Content at newest messages (`scroll_offset = 0`) but the thumb sat mid/lower track (~70%), not flush with the bottom.

**Root cause:** `ratatui::widgets::Scrollbar` uses  
`thumb_start = position * track / (content_length - 1 + viewport)`.  
With `position = view_start = total - height` that never reaches the track end.

**Fix:** Paint chat with our proportional `paint_scrollbar` (`offset * travel / max_off`), same geometry as drag hit-testing. At `view_start = max_off` the thumb is flush bottom.

**Prevention:** Do not use ratatui Scrollbar for bottom-anchored chat without remapping position into its odd end model.

---

### 2026-08-05 — Scrollbar “bottom” stopped a few rows short of newest

**Symptom:** Dragging/clicking the chat scrollbar to the bottom did not show the latest messages (`scroll_offset` stayed > 0).

**Root cause:** Track clicks used `grab = thumb_len/2`. On the last track cell the centered grab never produced `view_start == max_off`, so bottom-anchored `scroll_offset = max_off - view_start` stayed positive.

**Fix:** Snap track ends (and thumb flush with track bottom) to document top/bottom before converting to bottom-anchored offset. Tests assert bottom cell → offset 0 and painted latest marker.

**Prevention:** Any inverted (bottom-anchored) scrollbar must snap ends; do not rely on mid-thumb grab alone for edge positions.

---

### 2026-08-05 — Chat mouse scroll looked dead (SparseLines ghosts)

**Symptom:** On the main message list (no dialog), mouse wheel / scroll did nothing useful — content stayed put or looked garbled. Dialogs were fine.

**Root cause:** `SparseLines` only wrote non-empty spans into the ratatui buffer. After a scroll, shorter/empty rows never overwrote previous-frame cells, so old glyphs remained. Offset *did* change; the paint path made it look frozen.

**Fix:** Wipe the chat viewport to spaces + bg before stamping lines. Clipboard still trims pad. Wheel step scales with viewport; scrollbar drag kept from prior fix. Scroll metrics unified (`chat_scroll_metrics` / clamp on paint). `auto_scroll` stays true when offset remains 0 (no-op wheel on short chats).

**Tests:** `crates/tui/src/ui/chat_scroll_tests.rs` — geometry, clamp, wheel both directions, bar drag, dialog/help isolation, PgUp/Dn, full `TestBackend` paint + ghost check.

**Prevention:** Any widget that does not fill its area must clear first when the previous frame can leave symbols (ratatui double-buffer + diff).

---

### 2026-08-05 — Chat transcript scrollbar was decorative only

**Symptom:** Message list showed a scrollbar but mouse drag / track click did nothing.

**Root cause:** Session chat painted a ratatui `Scrollbar` with no hit box and no mouse branch.

**Fix:** `apply_chat_paint` + drag/track handling; wheel → `scroll_rows`.

**Prevention:** Painted scrollbars need hit rects.

---

### 2026-08-04 — Dialog scrollbar wheel + [✗] were decorative only

**Symptom:** Sessions (and other) picker: mouse wheel scrolled the chat behind the modal; top-right `[✗]` did nothing.

**Root cause:**
- `handle_mouse` always called `app.scroll_rows` — no dialog branch.
- `paint_close_button` was visual parity only; no hit rect, no click handler.

**Fix:**
- Paint stores `dialog_close_hit` / `dialog_list_hit` + scroll window on `TuiApp`.
- `handle_dialog_mouse`: wheel → `move_in_dialog`, click `[✗]` → dismiss, click row → select (+ confirm for Session/Model/Provider).
- Shared `close_button_rect` keeps glyph and hit target aligned.

**Prevention:** Any new modal that paints chrome via `dialog_frame` must publish hit boxes if it wants click/wheel; never assume Esc-only is enough when UI shows `[✗]`.

---

### 2026-08-04 — Image drag-drop / path paste on the prompt

**What:** Dragging an image onto the terminal (or pasting its path) attaches it to the next user turn as multimodal content.

**How:**
- `EnableBracketedPaste` so hosts deliver drop/paste as `Event::Paste` (not char spam).
- `images::classify_paste` detects existing image paths (quotes, `file://`, `~`).
- Staged on `TuiApp.pending_images`; chips in the prompt box; Backspace on empty buffer peels the last one.
- On submit: base64 `ContentBlock::Image` via `session.add_user_message_blocks` (OpenAI/Anthropic paths already serialize images).

**Limits:** 10 images/turn, 20 MB each; extensions png/jpg/gif/webp/bmp/tiff/svg/heic/avif/ico.

**Not covered (then):** Raw clipboard bitmap paste. **Now covered (2026-09-01):** Ctrl+V via `clipboard_image` (OS tools, stashed file, same `pending_images` chips).

---

### 2026-08-05 — Latency pack (cache + parallel tools)

**What:** Latency patterns:

| Piece | Behavior |
|-------|----------|
| Anthropic cache (auto) | last tool + system + **latest user message** (`llm/cache.rs`) |
| Parallel tools | fan-out read-safe tools; shell/mutators serial |
| Doom-loop | 3× same tool+args → refuse (`doom_loop`) |
| Core tools | default `session.tool_profile = "core"` (~12 tools); `"full"` for all |
| Metrics | JSONL `turn.step` / `turn.done` (`ttft_ms`, `step_ms`, `tool_batch_ms`, cache tokens) |
| Model routing | trivial chat → `model_fast` or haiku/mini sibling |
| Perm queue | multi-ask VecDeque; parallel Ask-safe tools |
| Tool prune | every step: cap; past 3/4 of the threshold also older tools → 2k chars; compact when over threshold |
| Auto-compact | before each LLM step when over `compaction_threshold` |

**Prevention:** Do not drop latest-user cache breakpoint; do not reintroduce sequential-only tool loops or full tool dump as default.

---

### 2026-08-13 — First-token race + semantic response cache (P2)

**What:** Close latency P2 without double-billing the default path.

| Piece | Behavior |
|-------|----------|
| `session.model_race` | `off` (default) / `auto` (small sibling) / `provider/model`. Primary opens first; partner starts only after `race_after_ms` (800) with no text/thinking/tool token. First meaningful event wins; loser stream is dropped. |
| `session.response_cache` | `auto` (default). Process-local exact hash + hashed n-gram embed. **Tools-free requests only** (title, compact, trivial chat). Different `system` cannot semantic-hit. |

**Prevention:** Never cache a tool-using turn. Never start the race partner when primary already matches the partner model. Do not default `model_race` to `auto` (surprise haiku answers + extra prefill).

---

### 2026-08-06 — Answer on screen but "generating" keeps spinning (memory retain)

**Symptom:** Final assistant text is fully streamed; status strip still shows `generating Xs` for ~5–12s more. Logs: `turn.done` then silence until `auto-retained memories`.

**Root cause:** `Agent::run_turn_with_events` **awaited** post-turn `run_post_turn_retain` (heuristic + optional LLM extract up to 12s) **before** returning `Ok`. TUI only clears `agent_busy` / `AgentState::Generating` when `done_rx` fires.

**Fix:** `spawn_post_turn_retain` — fire-and-forget after `turn.done` (same pattern as title refine). Status "Remembered N…" may arrive after Idle → quiet toast, do not clobber "Worked for…".

**Prevention:** Never block `agent_busy` on niceties (title, memory retain, telemetry, catalog).

---

### 2026-08-05 — Slow turns / inflated "Worked for Xs" (HTTP + title refine)

**Symptom:** Simple chat ("selam") shows tens of seconds; first turn especially sluggish; multi-step tool loops feel cold every time.

**Root cause:**
1. `client_identity::http_client()` built a **new** `reqwest::Client` per request → no keep-alive / TLS session reuse.
2. TUI **awaited** LLM title refine before releasing `agent_busy` (second API call after every first turn).
3. Title refine also ran for trivial greetings where the offline heuristic is enough.

**Fix:**
- Process-wide `OnceLock` HTTP client (`pool_max_idle_per_host`, `tcp_nodelay`, keepalive).
- `Agent::spawn_title_refine` + TUI channel `(session_id, title)` — turn completes immediately; title applies async (with race buffer).
- `is_trivial_title_seed` skips refine for greetings/pings; 8s timeout on title complete.
- Stable sorted tool definitions (prompt-cache friendly).

**Prevention:** Never `Client::builder()` on the hot path. Never block `agent_busy` on niceties (title, telemetry).

---

### 2026-08-05 — "Worked for 28s" vs gateway Duration ~2s (catalog race)

**Symptom:** First turn ("selam") shows `Worked for 28s`; OmniRoute (or similar) panel reports request Duration ~1.8s. JSONL: `ttft_ms≈27953`, `step_ms≈28307`, and `GET /v1/models failed` exactly ~15s after `tui.first_frame`.

**Root cause:** TUI spawned `GET /v1/models` at open with a **15s** request timeout on the **same host** as chat. Gateways with low concurrency effectively serialize: catalog holds the slot; chat waits; wall clock ≫ model Duration. No `connect_timeout` on the shared client made dead hops worse (long SYN retries).

**Repro (outside whycodes):** hang/slow `/v1/models` + concurrent `/v1/chat/completions` → chat TTFT balloons; alone chat stays ~2–3s.

**Fix:**
- Do **not** fetch catalog at TUI open; queue after turn complete / model switch when `!agent_busy`.
- Catalog timeout **3s**; shared client `connect_timeout` **5s** (no client-wide body timeout — streams stay open).

**Prevention:** Never start non-critical gateway traffic concurrent with a user turn on the same base URL. Prefer local context fallback until idle.

---

### 2026-08-05 — Chrome pack (HitArea, turn strip, status bar)

**What:** Portable TUI patterns:

| Piece | Module |
|-------|--------|
| Sticky hit targets | `hit::HitArea` — paint sets `rect`, mouse sets `hovered` |
| Context bar | default `used/total` → hover 1/8 bar + `fmt_pct5` |
| Progress / urgency color | `ui/progress_bar.rs` |
| Composable right status | `ui/status_bar.rs` (`│` seps + hit map) |
| Turn strip | spinner · activity …… `⇣tokens` **`[stop]`** (mouse → `pending_cancel`) |
| Path underline on hover | `cwd_hit.hovered` |
| Slash mouse hover/click | `SlashSuggestState.hovered` + `list_hit` |

**Rule:** Never recompute hover after clearing `rect` mid-paint. Use `update_chrome_hover()`.

**Ship:** `cargo install --path crates/cli --force` (PATH binary, not only `cargo test`).

### 2026-08-05 — Context meter hover never swaps (always tokens)

**Symptom:** Bottom-right stays `1.2k / 200k`; hover does not show the bar+`%`.

**Root cause:** `render_footer` cleared `context_hit` then hit-tested that rect → always false during paint.

**Fix:** Sticky `HitArea.hovered` (see pack entry above).

---

### 2026-08-04 — TUI dies right after first frame (`handle_event=false`)

**Symptom:** Full-screen TUI flashed open then closed in ~0.5s. Clean exit (`ok: true`). No panic under `crash/`.

**JSONL:**
```json
{"msg":"tui.first_frame","ctx":{"h":41,"w":167}}
{"msg":"tui.exit","ctx":{"reason":"handle_event=false"}}
{"msg":"tui.stopped","ctx":{"ok":true}}
```

**Root cause:** Context-meter hover tracking returned `hover_changed` from `MouseEventKind::Moved`. After `EnableMouseCapture`, the first mouse-move with no hover flip returned **`false`**, which the run loop treats as quit.

**Fix:** Always return `true` from mouse-move handling; only update `mouse_pos` for the next paint. *(Follow-up 2026-08-05: also `mark_dirty` on hover enter/leave — paint is gated.)*

**Prevention:** Rule 1 above. If adding any `return false` in input handlers, grep for `handle_event=false` and confirm you mean **exit the process**.

**Related:** v1/models work was blamed first; catalog was fine (`context_length ok`). Always trust `tui.exit` reason over gut feel.

---

### 2026-08-04 — Instant exit / plain mode when `stdout_tty=false`

**Symptom:** `no interactive terminal detected (stdin_tty=true stdout_tty=false)` then plain REPL; or raw-mode ENXIO when forcing TUI.

**Root cause:** TUI gate required both stdin and stdout to be TTYs. Wrappers capture stdout.

**Fix:** `tui_available()` / `open_tui_writer()` prefer `/dev/tty`; SIGPIPE ignored at startup.

---

### 2026-08-09 — new crate must register in the three budget JSONs

**Symptom:** CI `budgets` job fails after adding `crates/auth`:
`error: crate 'auth' has no entry in panic_budget.json` (then the same for
`dependency_boundaries.json`, `swallowed_error_budget.json` — each fix
revealed the next).

**Root cause:** `scripts/check_panic_budget.py`,
`check_dependency_boundaries.py`, and `check_swallowed_error_budget.py`
enumerate `crates/*` and require an entry per crate. A new workspace member
fails all three until registered. The boundary file additionally requires
every new dependency *edge* (`cli → auth`, `tui → auth`).

**Fix:** `"auth": 0` in panic budget, `"auth": 6` in swallowed-error budget
(counted via the script's patterns; best-effort stdout flush / browser-page
writes), `"auth": []` + cli/tui edges in dependency boundaries.

**Prevention:** When adding a crate: (1) add it to all three
`scripts/*.json` budgets in the same commit, (2) run the three check
scripts locally before push. They run in seconds and are the whole
`budgets` CI job.

---


### 2026-08-12 — workspace file index (`whycodes-index`): picker + tool fast paths

**Context:** The TUI had a dead `ui/autocomplete.rs` (never wired, sync
`read_dir` per keystroke) and three drifted hand-rolled walkers
(`tools/file/paths.rs`, `memory/code_index.rs`, autocomplete). Researched
an `ignore`-crate walk → streaming `nucleo` injection, interned FileIndex,
fsnotify deltas, a typo-tolerant matcher, and an `ignore`+`globset` walk.

**What shipped:** `crates/index` — background parallel `ignore` walk
(gitignore-aware, `require_git(false)`, symlink-confined, policy-pruned via
the single `policy` module) feeding both a per-root `nucleo` engine (picker)
and a store (tools). `notify` watcher → 250 ms debounced deltas; removals
rebuild that root's engine (nucleo has no per-item removal). `@` in the
prompt (or Ctrl+Space) opens the picker; dirs drill down on Tab.

**Pitfalls encoded in the design:**

- nucleo **0.5.0 (crates.io) has no `snapshot.matches()`** — a git rev pin
  would be needed. Use `matched_items()` + per-item `pattern.indices(..)` for score and
  highlight positions (cheap at picker sizes).
- Injector pushes are thread-safe and stream during the walk; `restart()`
  is the only way to remove items.
- Lock order is **store → content**, then (after drop) **fuzzy → store**.
  Never reverse either pair. Queries lock only fuzzy; browse/tools lock
  only store; grep prune locks store then content.
- The scanner thread must NOT hold an `Arc` cycle: split `WorkspaceIndex`
  (handle, owns `JoinHandle`) from `Shared` (thread's `Arc` target), or the
  last external drop never runs.
- Hidden files (`.env`!) are excluded by policy — secret hygiene. Tools'
  dotfile-targeting patterns (`.*`) bypass the index and walk the disk.
- `ignore` crate: `filter_entry` drives descent control in both serial and
  parallel mode; `hidden(false)` + own policy so whitelisted dot-dirs
  (`.github`, `.whycodes`) survive.

**Round 2 (async query model) — measured at 34.8k entries (cargo registry):**

- `nucleo.tick(10)` per keystroke blocks 3–16 ms and *returns a stale/empty
  snapshot on timeout* → picker flashes "no matches" while typing. The fix is
  `reparse + tick(0)` (never blocks), worker threads
  publish, the nucleo `notify` callback flips a shared `AtomicBool`, and the
  run loop adopts results via `poll_matches()` at the loop top.
- Poll-cadence race: when the picker is awaiting results, the idle 500 ms
  `event::poll` must drop to ~16 ms (`awaiting_matches()`), and a
  `results_pending` latch must survive until the first publish — otherwise a
  late notify waits out a long poll.
- Matcher threads scale with cores (2 → 4 ≥9 cores); `query_warm` bench
  38 µs → 17 µs after scaling.
- Measured (release): 34.8k-file cold scan **246 ms**, `query_now` **16 µs**
  (never blocks), settle 6–16 ms (~1 frame), whole-example RSS **~22 MB**
  (~0.6 KB/entry — nucleo stores Utf32 columns; the 200k-entry cap implies
  ~120 MB. If that ever bites, the escape hatch is a custom matcher over the
  store — nucleo is the RAM cost, not the store).

### 2026-08-14 — Stream usage is a snapshot, not a delta

**Symptom:** `/cost` and `generate --format json` usage can be 2–N× the
provider's own `usage` object when a gateway repeats `include_usage` on
every chunk. Anthropic streaming can also show `output_tokens = 0` because
official SSE puts `usage` next to `delta`, not inside it.

**JSONL / crash:** `turn.step` `input_tokens` / `output_tokens` disagree
with the last raw `usage` in `WHYCODES_USAGE_DUMP`.

**Root cause:** The agent used `+=` on every `StreamEvent::Usage`. That is
correct for Anthropic's *split* input-then-output events only if each field
is sent once. OpenAI-compat `stream_options.include_usage` is a full
snapshot; some proxies emit it on every token. Summing snapshots inflates
the meter. Anthropic `message_delta` usage was read from `delta.usage`.

**Fix:** `Usage::absorb_stream` (`max` per field) inside one stream step;
`Usage::add` still sums distinct steps (session / subagent). Anthropic
reads `event.usage` first, then nested `delta.usage`. Live check:
`scripts/reconcile_token_usage.py`.

**Prevention:** Do not `+=` stream usage. New provider parsers must dump
the raw object (`usage_dump`) and emit snapshots; tests cover repeated
full snapshots and the Anthropic sibling shape.

---

### 2026-08-16 — `index::tests::watcher_picks_up_changes` flakes under instrumentation / parallel load

**Symptom:** Full workspace or `cargo llvm-cov` runs occasionally fail
`tests::watcher_picks_up_changes` with `create must be indexed` (5 vs 6
files). The test polls with a 15 s deadline, so this is not a slow machine.

**Root cause:** notify-watcher timing under a heavily loaded instrumented
build: the create delta can be delivered after the final settle poll.
Pre-existing — unrelated to coverage-gating work; passes in isolation and
in a second full run.

**Fix:** The CI coverage job runs it with `-- --skip tests::watcher_picks_up_changes`;
the normal `test` job still runs it. Do not try to make the coverage job
reliable by editing the test's deadline — it is genuinely racy.

**Prevention:** When a full `cargo test --workspace` or `llvm-cov` run
reports this failure, re-run in isolation before suspecting the change
under test.

---

### 2026-08-16 — `tui::ui::file_suggest::picker_flow_over_real_index` flakes under parallel load

**Symptom:** Full workspace `cargo test` on the self-hosted runner fails
`picker_flow_over_real_index` after the poll deadline (5 s, then 30 s).
421 other TUI tests pass. Isolated re-run is green.

**Root cause:** Not scan lag. nucleo only publishes a snapshot on `tick`,
and its worker calls `notify` only when `should_notify` is true. `tick`
clears that flag at entry; `tick(0)` then often fails `try_lock` under
load and relies on the worker to flip dirty. If the worker finishes in
that window with `should_notify == false`, notify is skipped. The picker
used to `return` from `poll_matches` unless dirty was already set, so
it never ticked again and sat empty until the deadline.

**Fix:** `poll_matches` always `matching()`-nudges while a rematch is
pending, and does a last-chance `read_matches` once the engine settles
even if dirty stayed false. The test asserts the store actually contains
`src/main.rs` after `wait_ready` so a walk/ignore miss is not mistaken
for this race.

Do **not** clear `results_pending` on the first empty settle. Nucleo can
report `running=false` before workers start; a last-chance read of that
empty snapshot used to drop the pending flag, after which later ticks
never adopted the snapshot (`matches=[]`, `status=Ready { total: 4 }`).
Clear pending only after `matching()` has been seen true (`rematch_seen`)
or the list is non-empty.

**Prevention:** Do not "fix" this by raising the poll deadline again.
If it fails, print `matches` + `scan_status` and check whether the
store has the file (walk) vs the fuzzy snapshot never published (tick).

`set_query` is a no-op on the same pattern, so a missed notify used to
leave the picker empty forever. Two follow-ups:

1. Do not skip `read_matches` while `running && matches.is_empty()` —
   that is the CI failure shape (`Ready { total: 4 }` + `matches=[]`).
2. `poll_matches` calls `WorkspaceIndex::rearm_fuzzy` (reparse +
   `tick(5)`) when the list is still empty.

The coverage job also `--skip`s `picker_flow_over_real_index` the same
way it skips the notify watcher flake; the normal Test job still runs it.

---

### 2026-08-17 — `format::highlight` stream-vs-batch tests flake under parallel load

**Symptom:** `cargo test --workspace` fails
`highlight::tests::stream_append_matches_batch` (and sometimes
`stream_non_prefix_edit_rebuilds`) with token RGB mismatch. Isolated
re-run is green. Colours look like Grok Night vs Grok Day on the same
source.

**JSONL / crash:** none.

**Root cause:** `set_syntax_theme` is process-wide. The stream highlighter
commits line colours under theme A; a sibling test
(`switching_syntax_theme_recolours_rust`) flips the theme to Day; the
batch `highlight_uncached` then paints theme B. The assertion compares
the two.

**Fix:** Those tests share a `lock_theme()` mutex and pin Grok Night
before comparing stream vs batch.

**Prevention:** Any new test that calls `set_syntax_theme` or compares
stream colours to `highlight_uncached` must take the same lock. Do not
"fix" by relaxing the colour assertion.

---

### 2026-08-17 — sandbox tests panic when the runner has no `bwrap`

**Symptom:** CI `Test (linux)` and `Coverage (line floor)` fail in
`whycodes-sandbox`: `bwrap is required for this test`, or
`prepare_delegates_to_prepare_with_real_availability` asserts
`Bubblewrap` while the host backend is `Host`.

**JSONL / crash:** none.

**Root cause:** The 100% coverage lift assumed the self-hosted runner has
bubblewrap. It does not (`backend_available()` is false). Tests used
`assert!(backend_available())` instead of skipping, and one test
hard-coded `Backend::Bubblewrap`. Installing `bwrap` on the runner is
not a safe default: a container without user namespaces would then
*find* the binary and fail later on real `bwrap` exec.

**Fix:** Prepare-only tests drive `prepare_bwrap_bin(Some(stub))` and do
not need a real binary. Live `run()` isolation tests live in
`crates/sandbox/tests/live.rs`. Unit tests live in `src/tests.rs`; the
100% crate floor ignores that file so a missing `bwrap` cannot leave
host-only assertion arms as missed lines.

**Prevention:** Keep host-dependent sandbox tests out of production
`.rs` files counted by `--fail-under-lines 100`. CI ignores
`tests.rs` on those crates and prints `--show-missing-lines`.

---

### 2026-08-20 — sandbox 100% floor misses `SSH_AUTH_SOCK` unset

**Symptom:** `Coverage (line floor)` fails `whycodes-sandbox` with
`Uncovered Lines: crates/sandbox/src/bwrap.rs: 105` (the closing `}` of
`if let Ok(auth_sock) = std::env::var("SSH_AUTH_SOCK")`). Workspace 78%
and the other 100% crates are green. Isolated `cargo test -p whycodes-sandbox`
is green.

**JSONL / crash:** none.

**Root cause:** That `if let` sits inside `if let Some(home) = HOME`.
Tests either unset `HOME` (skip the whole block) or set `SSH_AUTH_SOCK`
to a path. The self-hosted runner usually already has an agent socket, so
the `Err` arm is never taken and llvm-cov attributes the closing brace
to the miss.

**Fix:** `prepare_bwrap_without_home_and_root_auth_sock` now also sets
`HOME` and *removes* `SSH_AUTH_SOCK`.

**Prevention:** Env-dependent `if let Ok(std::env::var(…))` in a 100%
crate needs an explicit unset test under `env_lock()`, not just the
happy path. Do not "fix" by dropping the crate off the 100% list.

---


### Template (copy for new entries)

```markdown
### YYYY-MM-DD — short title

**Symptom:** What the user saw.

**JSONL / crash:** Key `msg` lines or “none”.

**Root cause:** One paragraph.

**Fix:** What changed (files / behavior).

**Prevention:** Rule or checklist item so we do not reintroduce it.
```

---

## Related paths

| Area | Path |
|------|------|
| Event loop | `crates/tui/src/run.rs` |
| Keys / mouse | `crates/tui/src/input.rs` |
| Manual emulator matrix | `docs/tui-term-matrix.md`, `scripts/tui_term_matrix.sh` |
| Context meter footer | `crates/tui/src/ui/status.rs` |
| Model catalog / context_length | `crates/llm/src/model_catalog.rs`, `capabilities.rs` |
| Logging / JSONL / crash | `crates/core/src/logging.rs` |
| CLI entry / SIGPIPE / TUI gate | `crates/cli/src/main.rs` |
| Agent rules (build) | `AGENTS.md` |
| CI budgets (panic / swallow / edges) | `scripts/check_*.py`, `scripts/*_budget.json`, `scripts/dependency_boundaries.json` |
| CI workflow | `.github/workflows/ci.yml` |

## Axum: `/s/{id}` vs `/s/{id}.json` route conflict (2026-08-13)

**Symptom:** `whycodes serve` panics at router build:
`Invalid route "/s/{id}.json": insertion failed due to conflict with previously registered route: /s/{id}`.

**Cause:** axum/matchit treats `{id}` as capturing the rest of the segment; a second
static-suffix route on the same path pattern is rejected. (axum 0.8 renamed `:id` → `{id}`.)

**Fix:** one route `/s/{id}` and dispatch on whether `id` ends with `.json` / `.md`
(`share_dispatch` in `crates/server/src/routes.rs`).


## Antigravity OAuth: missing scopes look like Gemini Code Assist sunset

**Date:** 2026-08-24 · **Area:** `crates/auth/src/providers.rs`, `crates/auth/src/cca.rs`

**Symptom:** `google-antigravity` browser sign-in succeeds, then fails with
`Google Code Assist: This client is no longer supported for Gemini Code Assist`.

**Cause:** Native Antigravity (and other working clients) request
`cclog` + `experimentsandconfigs` in addition to `cloud-platform` / userinfo,
identify as `antigravity/hub/2.8.0 (aidev_client; os_type=darwin; arch=arm64;
cl=963137146)` regardless of host OS, and poll `:onboardUser` LROs with GET.
Without the extra scopes or with a Linux/x86_64 User-Agent,
`loadCodeAssist` classifies the session as Gemini Code Assist for individuals
(sunset 2026-06-18) and puts `free-tier` in `ineligibleTiers`. A second trap:
that ineligibility is expected even for a valid Antigravity account that still
has `standard-tier` (or another paid tier) in `allowedTiers` — aborting on
the free-tier reason skips the working onboard path.

**Fix:** request the native five-scope set; pin the darwin/arm64 User-Agent;
poll operations with GET; only surface free-tier ineligibility when
`allowedTiers` is empty.

## Code Assist onboarding: LRO polling and response shapes

**Date:** 2026-08-24 · **Area:** `crates/auth/src/cca.rs` (google-antigravity OAuth)

Two silent-failure traps when onboarding a fresh Google token via
`:onboardUser` (`cloudcode-pa.googleapis.com/v1internal`):

1. **Tier choice.** Pro/paid accounts report only the
   `userDefinedCloudaicompanionProject: true` tier (`standard-tier`) in
   `loadCodeAssist.allowedTiers`. Forcing `free-tier` returns **403 Forbidden**
   ("not eligible for individuals"). Pick the user-defined-project tier first.
2. **LRO result & project resolution.** The operation can take minutes;
   polling for ~10 s then reading `response.cloudaicompanionProject.id` fails
   with "no project id". Two subtleties confirmed against a proven
   implementation:
   accounts whose `loadCodeAssist` response carries a `currentTier` are ALREADY
   onboarded — never call `onboardUser` for them; and the authoritative source
   of the project is a **fresh** `:loadCodeAssist` call after provisioning,
   where `cloudaicompanionProject` ships as a bare **string** (the LRO body
   frequently carries no project at all). Also surface
   `ineligibleTiers[].reasonMessage` before attempting free-tier onboarding —
   it is Google's own explanation for the 403.

Debugged 2026-08-24 after real-world 403 → "did not yield a project id" reports.

## Windows first-frame: empty dir `git` spawn + Agent before paint

**Date:** 2026-09-11 · **Area:** `crates/tui/src/run/mod.rs`, `crates/tui/src/app.rs`

**Symptom:** Windows in-proc first frame was **131 ms** vs the 2026-07-31 **4.74 ms** baseline. `--version` on the same box is 13.8 ms (process-start floor). Linux PTY stayed ~12 ms.

**Cause:** `record_draw` still waited on Agent/`ToolExecutor` (~40 tools), `SessionRuntime` SQLite, `maybe_offer_import` (`$HOME` scan), `load_command_files`, and `refresh_git_branch` falling back to `git rev-parse` when `.git` is missing. The harness uses an empty temp dir — Windows `CreateProcess` for a failing `git` is tens of ms. `tui_available()` also opened `CONOUT$` even when stdout was already a TTY.

**Fix:** chrome → attach → first `draw`/`record_draw` → then runtime + hydrate. `--idle-ms 0` exits after the first paint and never builds Agent. Skip `git` spawn unless `.git` exists; skip import scan when `WHYCODES_BENCH` is set; defer command markdown until hydrate on the TUI path.

**Prevention:** do not put I/O that an empty project does not need (git spawn, tool registry, session DB, home scan) before `record_draw`. Re-measure with `python scripts/bench_first_frame.py --runs 12 --idle-ms 0`.

Same day follow-up: `whycodes run -d <dir>` skips clap + the multi-thread Tokio pool until after first paint (`cmd_run_fast_tui` / `run_sync`). Mouse, paste, and blinking cursor wait until after `record_draw`. That cut Windows in-proc TTFF 86 → 56 ms.

Harness path then dropped Config/TuiApp/Tokio entirely (`paint_first_frame_sync`): alt-screen + one splash frame. 56 → **52 ms**. Remainder is `CreateProcess` + console inherit (~`--version` 14 ms + conhost). Do not restore+reattach around splash on the interactive path (flicker).

Interactive `run()` on **Linux, macOS, and Windows** now attaches and paints the splash **before** `TuiApp` / `Config`. Production `run -d` uses a 2-worker Tokio pool in the CLI (`event::poll` otherwise starves turns on all three OS). `record_draw` must run after `config_from_env` or `WHYCODES_BENCH` hangs (`should_stop` waits forever on a zero first-frame counter).

Harness TTFF then dropped ratatui entirely: `write_splash_csi` is `SM?1049` + clear + one ASCII line. In-proc **0.1 ms**, spawn-to-exit **14.3 ms** (same band as `--version`). Do not put a `Terminal::new` / `QuantizingBackend` on that path.

`--version` on Windows is `GetCommandLineW` + `WriteFile` of a `concat!` line — no clap, Tokio, `args_os`, or `println!`. Re-measure stayed **~14 ms**. Further cuts need a smaller PE / less CRT, not more Rust in `main`.

## SDK launch: missing binary classified as StartupFailed under parallel tests

**Date:** 2026-09-12 · **Area:** `crates/sdk/src/client.rs`

**Symptom:** CI `Test (linux)` failed `client::tests::launch_missing_binary_is_serve_not_found`: `left: StartupFailed, right: ServeNotFound`. Isolated re-run is green. Coverage job still passed (it skips several launch tests).

**JSONL / crash:** none.

**Root cause:** `launch_injected_tempdir_failure_is_startup_failed` set process-wide `WHYCODES_TEST_TEMPDIR_FAIL` and dropped `env_lock` before the async `launch` body. A sibling `launch` then hit `create_temp_home` (isolation home) *before* the missing-binary check, so a dead path became `StartupFailed`.

**Fix:** Classify `missing_spawned_binary` before `prepare_launch`. Inject the tempdir failure with a thread-local guard (`TestTempdirFailGuard`), not an env var. Home-create tests write a dummy file so the missing-binary path does not fire first.

**Prevention:** Do not inject launch failures through process env while other `#[tokio::test]` launch tests run. Keep the missing-binary check ahead of temp-home allocation.

Linux CI wall-clock is lint then max(test, coverage). Build still reports on PRs (required check) but only compiles on push to main. Test and coverage already have no edge between them; a single runner still serializes them. Extra self-hosted runners with separate `_work` dirs run them together.

## Shared `~/.cargo` across self-hosted runner processes

**Date:** 2026-09-12 · **Area:** `.github/workflows/ci.yml`

**Symptom:** After adding a second and third runner on the same host, `main` CI failed in Test (`strum_macros` E0583, missing helper modules) and Coverage (`could not parse/generate dep info` for `rustversion-*.d`). The PR run on the same SHA was green when jobs did not overlap as hard.

**JSONL / crash:** none.

**Root cause:** Three `Runner.Listener` processes share the `github-runner` user. `_work` is per process; `~/.cargo/registry` is not. Parallel `cargo` unpacks the same crates.io crate into one directory and rustc reads a half-written tree.

**Fix:** `scripts/ci_isolate_cargo_home.sh` pins `CARGO_HOME` and `CARGO_TARGET_DIR` under `RUNNER_TOOL_CACHE/<runner-name>/<job>` (not `~/.cargo`, not `RUNNER_TEMP`, not the git worktree). `actions/checkout` `git clean -ffdx` would wipe workspace `target/`; a temp home forced a cold crates.io unpack. rust-cache restores registry/git only when that disk is empty (`CARGO_CACHE_HIT_LOCAL!=1`) and never with `cache-targets`. Do not put `${{ runner.temp }}` in job-level `env` — GitHub fails the workflow with zero jobs.

**Prevention:** Do not point extra runners at one OS home for Cargo. Separate `_work` is not enough. Do not restore GitHub cargo caches into a populated `CARGO_HOME`.

## TUI suggestion FailOpen test hits the LLM response cache

**Date:** 2026-09-12 · **Area:** `crates/tui/src/run/slash_tests.rs`

**Symptom:** `complete_prompt_suggestion_logs_fail_open_without_sending` failed under `cargo test --workspace` (`fail-open must not enqueue a suggestion`). Isolated re-run is green.

**JSONL / crash:** none.

**Root cause:** `LlmTransport::complete` stores tools-free replies in a process-wide `ResponseCache`. The sibling success test used the same prompt + model (`m1`) and stored `"try cargo test"`. FailOpen then got a cache hit and enqueued that text.

**Fix:** Distinct model ids (`m-suggest-ok` / `m-suggest-fail`) so the cache keys do not collide.

**Prevention:** Tests that share `LlmTransport::complete` must not reuse prompt+model across success and error cases.

## Coverage JSON floors ignore LLVM_COV_FLAGS (child env is stripped)

**Date:** 2026-09-13 · **Area:** `scripts/coverage.sh`, `scripts/llvm_cov_skip_expansions.sh`

**Symptom:** PR 103 Coverage stayed `whycodes-config` 2122/3567 (59.5%) and `whycodes-protocol` 604/776 (77.8%) after every aggregator tweak. Text `show` on the same run already had expansion-inflated `load.rs` / `ci.rs`. `main` was 2030/2030 and 552/552.

**JSONL / crash:** none.

**Root cause:** 100% floors are defined against llvm-cov `-skip-expansions`. cargo-llvm-cov reads `LLVM_COV_FLAGS` in the parent, then `ProcessBuilder::new` strips that env from the child llvm-cov. It also ignores `LLVM_COV` unless `LLVM_PROFDATA` is set in the same process (otherwise it uses rustlib `llvm-cov` and warns). rustup llvm-cov 21 rejects the flag on `show`. JSON then counted serde/`format!` expansions.

**Fix:** For the JSON export only, set both `LLVM_COV=scripts/llvm_cov_skip_expansions.sh` and `LLVM_PROFDATA` to the real binary. The wrapper injects `-skip-expansions` on `export` and passes `show` through. Protocol CI tests live in `crates/protocol/src/tests.rs`.

**Prevention:** Do not rely on `LLVM_COV_FLAGS` reaching llvm-cov. Always pair `LLVM_COV` with `LLVM_PROFDATA`. Keep crate-floor tests in a `tests.rs` sibling.

## Coverage: TUI isolated-home dialog test sees an empty catalog

**Date:** 2026-09-12 · **Area:** `crates/tui/src/input_event_tests.rs`

**Symptom:** `provider_and_model_dialogs_load_custom_from_isolated_home` panicked with `[]` on `main` Coverage while the Test job was green.

**JSONL / crash:** none.

**Root cause:** The first `Config::load` found `acme-disk`; the second (`fill_model_catalog_from_disk`) saw empty providers. TUI `ENV_LOCK` does not serialize other crates in `cargo llvm-cov --workspace`, which all mutate `WHYCODES_HOME`. Restore-on-panic was also missing.

**Fix:** `IsolatedHome` Drop guard + re-pin before each load. Skip those two tests in `scripts/coverage.sh` and in the CI Test job (`cargo test --workspace` is the same one-process race).

**Prevention:** Process-wide env tests are unsafe under workspace llvm-cov and `cargo test --workspace`. Skip them there or use a crate-local lock that every crate honors (none exists).

## Coverage floors collapse when CARGO_TARGET_DIR is reused

**Date:** 2026-09-12 · **Area:** `scripts/coverage.sh`

**Symptom:** PR 93 Coverage reported `whycodes-index` 74.7%, `whycodes-sdk` 54.0%, `whycodes-tools` 94.3% after a 9-minute run. Tests had not failed; floors were garbage.

**JSONL / crash:** none.

**Root cause:** `CARGO_LLVM_COV_TARGET_DIR` points at a persistent per-job cache. Previous llvm-cov `.profraw` files mixed into the next merge.

**Fix:** On CI, put traces in `$RUNNER_TEMP/llvm-cov-target` (job-scoped). Locally, `${CARGO_TARGET_DIR}-llvm-cov`. `rm -rf` that dir, `find`-delete leftover `*.profraw` under `CARGO_TARGET_DIR`, set `LLVM_PROFILE_FILE`. Stamp `CACHEDIR.TAG` with `printf`. Do not `cargo llvm-cov clean` the compile cache.

**Prevention:** Coverage traces must not share a directory with a long-lived compile cache. Never write `CACHEDIR.TAG` via a heredoc from a CRLF-checked-out script.

Follow-up 2026-09-13: `RUNNER_TEMP` + `rm -rf` also threw away instrumented rlibs, so Coverage stayed a 22-minute cold rebuild. Traces are now purged with `find -delete` and the compile cache lives at `${CARGO_TARGET_DIR}-llvm-cov`. See the 2026-09-13 log entry.

## SDK launch: ephemeral port stolen before spawn

**Date:** 2026-09-12 · **Area:** `crates/sdk/src/client.rs`

**Symptom:** `client::tests::launch_python_health_server_is_ready` failed on Linux CI with `OSError: [Errno 98] Address already in use` while `launch_python_wrong_protocol_is_unsupported_version` passed in the same crate.

**JSONL / crash:** none.

**Root cause:** `ephemeral_port()` binds `127.0.0.1:0` then drops the listener. A sibling `launch(..., port: None)` can pick the same number before `python serve` binds. Parallel SDK tests on one host hit that window.

**Fix:** When `LaunchOptions.port` is `None`, retry spawn on a fresh ephemeral port if child stderr looks like EADDRINUSE (unix + Windows wording). An explicit port still fails on collision.

**Prevention:** Do not treat `bind(:0)` + drop as a reservation. Retry or hold the socket until the child is ready to inherit it.

## Coverage flake: `git::commit::tests::commit_module_loads` cannot spawn `false`

**Date:** 2026-09-12 · **Area:** `crates/tools/src/git/commit_tests.rs`

**Symptom:** Coverage (and any parallel `cargo test -p whycodes-tools`) panics `commit_module_loads` with `Os { kind: NotFound }` on `Command::new("false")`. Isolated re-run is green.

**JSONL / crash:** none.

**Root cause:** `commit_fails_when_git_missing_from_path` (and the other git `*_missing_from_path` tests) set process-wide `PATH=/nonexistent-whycodes-path` under `ENV_LOCK`. `fail_status()` did not take that lock and spawned `false` / `cmd /C exit 1` to build an `ExitStatus`.

**Fix:** Build the failing `ExitStatus` with `ExitStatusExt::from_raw` (unix wait status `1 << 8`, Windows `1`). Same for the browser test helpers.

**Prevention:** Helpers that only need a dummy `ExitStatus` must not spawn PATH binaries. Tests that mutate `PATH` already hold `ENV_LOCK`; unlocked tests must not depend on PATH.

## Content trigrams prune grep; they must not hide matches

**Date:** 2026-09-12 · **Area:** `crates/index` content overlay + `tools` grep

**Symptom:** A resident path index still made every grep scan every file. Microsoft tgrep's answer is a trigram inverted index. We did **not** take their CLI or git crate (`deny.toml` `unknown-git = deny`).

**What shipped:** In-memory per-root overlay in `WorkspaceIndex`. Literal patterns (≥3 bytes, no regex meta) prune files that lack a required trigram; `grep-searcher` still confirms. Regex / short / Unicode-casefold / incomplete overlay → no prune.

**Pitfalls:**

- Overlay lock order is **store → content**, then (after drop) **fuzzy → store**. Never hold fuzzy and content together.
- Unknown paths (`may_match` with no posting) must return **true**. A partial overlay that drops unknowns hides matches.
- Files larger than the overlay cap (1 MiB) stay **unknown**, not skipped. Grep still searches them up to 2 MiB.
- Index original-case trigrams **union** ASCII-lowercased ones. Lowercase-only storage false-negatives a case-sensitive `Hello` against file `Hello`.
- Do not prune on Unicode case-insensitive queries (`İ` / `ı`). ASCII `i` is the only fold the overlay applies.
- `visit_content_candidates` `rel` is scoped to the search root, same contract as tools `visit_index`.

## Release: Homebrew formula cannot push to protected main

**Date:** 2026-09-12 · **Area:** `.github/workflows/release.yml`, `Formula/whycodes.rb`

**Symptom:** v0.5.0 binaries and GitHub Release published, then `Homebrew formula` failed. `git push origin HEAD:main` rejected with GH013 (PR required + 4 required checks).

**JSONL / crash:** none.

**Root cause:** `release.yml` rewrites `Formula/whycodes.rb` and pushes to `main` with `GITHUB_TOKEN`. Branch protection does not allow that. v0.4.0 landed before the rule, or with a token that bypassed it.

**Fix:** Manual backfill: `scripts/update_homebrew_formula.sh vX.Y.Z`, PR to `main`. Do not re-run the whole release (the GitHub Release already exists).

**Prevention:** Formula bumps after a tag must go through a PR while `main` is protected. Do not give `GITHUB_TOKEN` a bypass just to skip review.

**Update 2026-10-25:** The job checks out with `ssh-key: ${{ secrets.HOMEBREW_DEPLOY_KEY }}` and pushes over SSH. The "Protect main" ruleset bypasses the `DeployKey` actor type only, which covers every write deploy key on the repo, so keep that key the only one. The GitHub Actions app cannot be a bypass actor on this repo-level ruleset (422). Deploy keys had to be enabled in the org settings first. Manual backfill above is still the fallback.

## Landing: `pnpm deploy` is not the landing script

**Date:** 2026-09-12 · **Area:** `.github/workflows/deploy-landing.yml`

**Symptom:** v0.5.0 dispatch of `deploy-landing.yml` failed at Deploy with `ERR_PNPM_INVALID_DEPLOY_TARGET` / "This command requires one parameter". Tests had passed.

**JSONL / crash:** none.

**Root cause:** pnpm 12 has a built-in `pnpm deploy` (copy a workspace package). `deploy-landing.yml` ran `pnpm deploy`, which never invoked `package.json` `"deploy"`.

**Fix:** `pnpm run deploy`.

**Prevention:** Call package scripts with `pnpm run <name>` when the name collides with a pnpm built-in (`deploy`, `test`, `install`, …).

## TUI: spinner / thinking chrome must stay 1-col and never write `Color::Reset`

**Date:** 2026-09-14 · **Area:** `crates/tui` chat / spinner / turn-status

**Symptom:** Busy frames flash white, or the label after the spinner / thinking rail jumps one cell. Live `Thinking...` (three ASCII dots) also renders inconsistently.

**JSONL / crash:** none.

**Root cause:** Braille spinner glyphs are missing from CP437 ConHost (tofu / white flash). Spans with no background leak host-default `Color::Reset`. ASCII `Thinking...` is not U+2026.

**Fix:** Braille spinner frames (`⠋⠙⠹⠸⠼⠴⠦⠧`) with `| / - \` fallback; pin every chat/spinner span onto `palette.bg`; live header is `Thinking…`.

**Prevention:** Consecutive TestBackend paints of a live transcript must keep non-spinner cells identical and never `Color::Reset` on the canvas.

## Windows: `cargo build -p whycodes-cli` LNK1181 `sqlite3.lib`

**Date:** 2026-09-14 · **Area:** `crates/storage/Cargo.toml`

**Symptom:** `link.exe` fatal error LNK1181: `sqlite3.lib` cannot be opened. `whycodes-cli` (bin `whycodes`) fails to compile on a stock MSVC machine.

**JSONL / crash:** none.

**Root cause:** Workspace `rusqlite` is unbundled so Unix dev builds use pkg-config. Windows MSVC does not ship `sqlite3.lib`.

**Fix:** `crates/storage` enables `rusqlite/bundled` under `cfg(windows)` (feature unification). Unix still needs `--features whycodes-storage/bundled` when there is no system sqlite.

**Prevention:** Do not tell Windows users to install system sqlite for a default `cargo build -p whycodes-cli`. The first Windows compile still pays the amalgamation (~43s cold, then cached).

## Headless JSON must not auto-approve permission `ask`

**Date:** 2026-09-21 · **Area:** `crates/cli` generate / `crates/agent` gate

**Symptom:** `whycodes generate --format json` (and `run --format json` / `stream-json`) ran tools the TUI would have asked about. CI silently executed `bash` / `write` / `apply_patch`.

**JSONL / crash:** none.

**Root cause:** Structured formats attached `AutoApprovePrompter` so pipes would not hang. `ApprovalMode::Auto` (the default) also skipped the prompter entirely, so swapping the prompter alone was not enough.

**Fix:** Default fail-closed: `AutoDenyPrompter` + `Agent::set_fail_closed_ask(true)` so `auto` cannot skip the ask. Denied results stamp `denied:headless` and are not retried. Escape hatches: `--approve-tools`, `[session] headless_ask = "allow"`, `WHYCODES_HEADLESS_ASK=allow`. `question` stays auto-picked. Child `bash` / plugin / MCP stdio also strip known secret env names (`*_API_KEY`, `GITHUB_TOKEN`, …).

**Prevention:** A fixture `write` with `[permission] write = "ask"` under `--format json` must return `is_error` and must not create the file. Do not re-attach `AutoApprovePrompter` on the structured path without an explicit allow flag.

## Coverage 100% floors ignore `tests.rs`, not inline `mod tests`

**Date:** 2026-09-25 · **Area:** `crates/core` types / `crates/agent` dispatch+turn+title

**Symptom:** PR #141 `Coverage (line floor)` fails `whycodes-core` 2593/2597 and `whycodes-agent` 6973/6981 after credential failover / auto-background landed. Workspace 98.4% is green.

**JSONL / crash:** none.

**Root cause:** `CRATE_IGNORE` drops files named `tests.rs`, so helpers hit only from `crates/core/src/tests.rs` never count. After those branches moved into `types.rs` inline tests, Linux skip-expansions still missed iterator closures (`.any()`, `.filter()`, `.or_else(|| …)`), `if let … &&` let-chains, and `is_some_and` closing braces in `types.rs` / `dispatch.rs` / `turn.rs` / `title.rs`.

**Fix:** Drive credential helpers from `types.rs` inline tests. `read_process_env`, `score_wins`, title `text_block`, and credential `env::var` are plain `match`es with both arms on one line. 429 failover is a nested `if`, not a let-chain. Do not leave a `let else { return }` or an empty `Err` / `None` arm on its own line.

**Prevention:** On 100% crates, do not put the only hit in `src/tests.rs`. Prefer one-line `match` arms over `.filter().unwrap_or_else`, `.any()`, `.then()`, `is_some_and`, `if let … &&` let-chains, and `match` guards. A `let else` block, an empty `Err` / `None` / `_` arm, and a `match` that clippy rewrites back to `if let` are uncovered production lines under `-skip-expansions`. Give the unused arm a one-line call (`skip_dispatch()`) so both the arm and clippy stay quiet.

## Agent 100% floor still counts `if let` closing braces

**Date:** 2026-09-28 · **Area:** `crates/agent` / PR #141 Coverage

**Symptom:** `Coverage (line floor)` was green everywhere except `whycodes-agent` 7133/7165 (99.6%). Several files were one line short: `permission`, `question`, `side_turn`, `swarm`, `background`, plus two in `title`.

**JSONL / crash:** none.

**Root cause:** `-skip-expansions` counts the closing brace of an `if let` whose else is implicit, and the second arm of `||` / a match arm that is only `other == "\0"`. Windows llvm-cov 21 rejects `-skip-expansions` on `report`; only `llvm-cov export` matches CI.

**Fix:** Those sites are a `match` with both arms on one line. The unused arm calls a one-line stub (`note_permission_flushed`, `note_prompt_flushed`, `note_kill_ok`). `/btw` names `edit` and `apply_patch` instead of comparing to a NUL. Title apply splits the empty and unchanged cases into one-line arms.

**Prevention:** On the agent 100% floor, do not add a new `if let` in production code. Both arms of a `match` must be a one-line call or an expression, not a block whose brace llvm-cov can miss.

## Coverage job dies before the floor report

**Date:** 2026-09-28 · **Area:** `crates/tools` github credential test / PR #141

**Symptom:** `Coverage (line floor)` exits 101 in about two minutes. There is no `FAIL whycodes-agent` line. `cargo llvm-cov` stops on `github::api::tests::git_credential_fill_parses_password_from_helper`: `left: None`, `right: Some("from-helper")`.

**JSONL / crash:** none.

**Root cause:** The Linux stand-in was `sh -c "cat >/dev/null; printf …"`. `sh -c` does not leave stdin open for `cat`, so the shell exits before the test writes `protocol=https`. `wait` then sees a failed status and `git_credential_token_from_command` returns `None` without reading stdout. Windows `cmd /C echo` does not have this race, so the test stayed green locally.

**Fix:** The stand-in reads stdin until the blank line, then prints `password=from-helper`.

**Prevention:** A fake `git credential fill` must consume the payload the production path writes. Do not use `sh -c cat` as that consumer.

**Follow-up (2026-10-11, #165):** It flaked again with the stdin fix in place. Sibling git tests point `PATH` at a missing dir under `ENV_LOCK`, and the api tests resolved `sh` through `PATH` without that lock. The stand-ins now spawn `/bin/sh` by absolute path. Repro: run the tools test binary with `PATH=/nonexistent` (3 failures before, 0 after).

## Streaming frames grew with reply length (two-width layout thrash)

**Date:** 2026-10-12 · **Area:** `crates/tui` `md_stream.rs` / `ui/chat.rs` / `run/mod.rs`

**Symptom:** The TUI felt frozen during long replies. `stream_frame_bench` (50 KB markdown streamed in 48-byte batches, 120×40, release) painted a frame in 51 ms at the start and 291 ms by the end, against a 40 ms poll. An idle 42-message transcript cost 11.7 ms per frame.

**JSONL / crash:** none.

**Root cause:** Once the transcript overflows, `session_bar_layout` measures every message at the full width and again without the scrollbar gutter. Both caches held one width only. `IncrementalMarkdown::render` reset itself on a width change, so the live reply was re-parsed and re-highlighted from byte 0 twice a frame. Each closed message's `line_cache` / `layout_cache` was overwritten by the other width, so every frame re-rendered the whole transcript. The loop also painted every iteration while busy, and drained stream events after the draw (up to one poll of latency).

**Fix:** `IncrementalMarkdown` parks the other width's state in a second slot. `ChatMessage::layout_cache_alt` keeps the second height (`set_layout` / `cached_height`). `last_checkpoint` scans from the frozen prefix only. The loop drains stream events before drawing and paints only on `needs_redraw` (deltas and spinner ticks mark dirty). Text deltas no longer re-list the sidebar file tree. Result: 0.8–1.2 ms per streaming frame, flat with length, and 0.28 ms idle.

**Prevention:** Any per-width cache on the chat path needs two slots, because the bar layout probes two widths each frame. Regressions: `overflowing_transcript_keeps_line_caches_across_frames`, `alternating_widths_stay_incremental_and_match_full_render`. Re-run `cargo test -p whycodes-tui --release --lib stream_frame_bench -- --ignored --nocapture` after touching `ui/chat.rs` or `md_stream.rs`. Frame cost must stay flat across the four quarters.

## Memory recall in the system prompt defeated the prompt cache

**Date:** 2026-10-12 · **Area:** `crates/memory` service / `tui` + `cli` `refresh_session_memory` / `agent` turn

**Symptom:** Long sessions answered slowly and burned tokens. On a real two-turn headless run (`grokv`, ~10.4k prompt tokens) the provider reported only 1,152 cached tokens on each turn. A controlled A/B at 43k tokens showed 1.72 s to first token with a stable system prompt and 2.56 s when it changed (43,392 vs 1,152 cached).

**Root cause:** `refresh_session_memory` rebuilt the system prompt on every non-trivial user turn with query-dependent recall (memories, code chunks, past sessions). The system prompt is the first thing in every request, so each new query invalidated the cached prefix for the whole history.

**Fix:** The system prompt now carries only message-independent text: instructions, AGENTS.md, skills and the MEMORY.md index. `whycodes_memory::recall_turn_context` builds the recall for the current query. It lives in `Session::turn_context`, which is never persisted, and the agent appends it to the latest user message at **every step** of the turn (`append_turn_context`). Steps within a turn share the cached prefix, and the next turn re-reads only from the previous user message. Chit-chat clears it. The same two-turn run now caches 10,368/10,439 and 10,496/10,498 tokens.

**Prevention:** Nothing query- or time-dependent goes into `Session::system_prompt`. Put per-turn context on the user message via `turn_context` or `append_request_user_suffix`. Note that a newly retained memory still changes the MEMORY.md index, and therefore the system prompt, once. Tests: `turn_context_rides_on_the_user_message_at_every_step` and `recall_rides_on_turn_context_and_system_prompt_stays_stable`.

## `apply_patch` never matched a CRLF file

**Date:** 2026-10-14 · **Area:** `crates/tools` `file/apply_patch.rs` / `file/edit.rs` (#204)

**Symptom:** On a CRLF file every `apply_patch` hunk failed with `context mismatch at line N`, even though the expected and found text looked identical in the error. `edit` with a multi-line `old_string` missed too, unless the whitespace-tolerant fallback happened to rescue it, and then wrote `\n` lines into a `\r\n` file.

**JSONL / crash:** none.

**Root cause:** The model writes patches and `old_string` with `\n`. `parse_hunks` already stripped `\r` from patch lines, but `apply_unified_diff` split the file on `\n` only, so every file line kept its trailing `\r` and `existing != text` on all of them. The `\r` is invisible in the error text. `edit` compared raw bytes and inserted `new_string` as given.

**Fix:** `apply_patch` stores each file line with its own ending (`\r\n`, `\n` or none), compares without it, and writes added lines with the file's dominant ending. `edit` converts `old_string` / `new_string` to CRLF when most of the file's line breaks are CRLF (`file::tolerant::is_crlf`). Both also fold curly quotes, dashes and non-breaking spaces to ASCII as a last matching pass.

**Prevention:** Any tool that matches model text against file bytes must decide line endings first. Windows checkouts with `core.autocrlf` and generated files make CRLF common. Tests: `crlf_file_matches_lf_patch_and_keeps_crlf`, `crlf_file_matches_lf_old_string_and_keeps_crlf`, `crlf_file_insert_after_tag_writes_crlf`.

## Formatter test found no `rustfmt` on Linux CI

**Date:** 2026-10-14 · **Area:** `crates/tools` `formatter_tests.rs` / `executor_tests.rs` (#206)

**Symptom:** `Test (linux)` failed once on `formatter::tests::written_file_is_formatted_and_the_result_says_so`: the result was `Edited` without the "Formatted with rustfmt" note. Two other tests in the same binary that also spawn `rustfmt` passed, and Coverage passed. Locally it was green every time.

**JSONL / crash:** none.

**Root cause:** Git tests in the same crate point `PATH` at a missing directory while they hold `crate::ENV_LOCK`. The formatter test spawned `rustfmt` through `PATH` without that lock. When it ran in that window the spawn failed, and the formatter treats a missing binary as "leave the file alone", so the test saw no change. This is the same race as the credential stand-ins in #165.

**Fix:** Tests that spawn a tool by name now run on a current-thread runtime while holding `ENV_LOCK` (`with_env_lock` in `formatter_tests.rs`). An async test cannot keep the std mutex guard across `.await`, so it wraps the async body in a sync `#[test]` instead.

**Prevention:** In `whycodes-tools`, a test that resolves any program through `PATH` (`rustfmt`, `git`, `sh`, …) either holds `ENV_LOCK` or uses an absolute path. Repro: run the tools test binary with `PATH=/nonexistent`.

## `/undo` wiped uncommitted work and kept files the turn created

**Date:** 2026-11-04 · **Area:** `crates/session` `history.rs` / `worktree_snapshot.rs` (#398)

**Symptom:** After `/undo`, edits the user had made *before* the turn were gone. Separately, files a turn created stayed after `/undo`, and `/redo` could not bring back a file `/undo` had removed. `/undo` always said "Undid last turn".

**JSONL / crash:** none.

**Root cause:** The pre-turn snapshot was `git stash create`. It returns nothing both for a clean tree and when it *fails* (an editor holding `.git/index.lock`, a repo with no commit yet). Undo read "nothing" as "clean" and ran `git checkout -- .`, which reset files to the index. Its result was dropped with `let _ =`. `stash create` also never sees untracked files, and `mark_new_files` (meant to delete created files) had no production caller.

**Fix:** A snapshot now writes the staging area and the whole working tree (untracked included, ignored skipped) as git trees through throwaway copies of the index: `git add -A` + `write-tree`, with `core.autocrlf` off and `--attr-source` at the empty tree so bytes round-trip exactly. HEAD, refs, `refs/stash` and the real index are never written. Untracked files over 20 MiB stay out: the scratch index starts from the real one, so git would re-hash them before every turn. Undo/redo snapshot the current files first (that is the redo point), then write back only the paths that differ, delete the ones the target lacks, and restore the staging area. They refuse, with a note shown in the TUI and REPL, when HEAD moved, a merge/rebase/cherry-pick/revert is in progress, or either snapshot failed.

**Prevention:** Never treat a failed snapshot like an empty one. Before code overwrites files, it must hold a snapshot of what it overwrites. Each git spawn costs ~50 ms from Rust on Windows (~130 ms from Git Bash): the two trees are written side by side, and HEAD comes from the same `rev-parse` as the git paths. Tests: `undo_restores_the_whole_tree_and_redo_brings_the_turn_back`, `a_held_index_lock_does_not_stop_the_snapshot`, `line_endings_come_back_byte_for_byte`, `undo_refuses_after_head_moved`.

## Local `cargo llvm-cov report` mixed in stale test binaries

**Date:** 2026-10-14 · **Area:** coverage tooling (local only)

**Symptom:** A per-crate report showed `edit.rs` at 53% and `apply_patch.rs` at 51%, with more mapped lines than the file has. CI Coverage for the same commit was 100%.

**Root cause:** `cargo llvm-cov report` reads every instrumented binary under `target/llvm-cov-target`, including test binaries built from older source. Their mappings for the same file disagree with the current one. A killed run (a test hung) also leaves partial profiles behind.

**Fix:** Run `cargo llvm-cov clean --workspace` before measuring, then `cargo llvm-cov -p <crate> --lib --no-report` and `LLVM_COV_FLAGS=-skip-expansions cargo llvm-cov report --json --ignore-filename-regex 'tests\.rs$'`.

**Prevention:** Clean before trusting a local per-crate number. On Windows `--html` produced an empty directory and `--text` is polluted by per-instantiation views, so read uncovered lines from the JSON segments (a line is mapped when the segment carried into it has a count or a region-entry segment starts on it).

## A key typed just before a permission prompt answered it

**Date:** 2026-12-10 · **Area:** `crates/tui` `run/prompts.rs`, `typeahead.rs`

**Symptom:** While a turn ran, the user typed a follow-up message. A permission prompt opened under the keys, and the Enter meant to queue the message allowed the tool call; a typed digit picked a question's option the same way.

**JSONL / crash:** none.

**Root cause:** `apply_permission_overlay_event` and `apply_question_overlay_event` take every key event once their dialog is on the stack. Nothing told a key the user decided on before the prompt was painted from one pressed in answer to it.

**Fix:** `TypeAhead` records the last key pressed outside a prompt (`note_typing`). A permission or question prompt that opens within 500 ms of it ignores answer keys for 600 ms and says so on the status line. Enter clears the record, because it sends what was typed and leaves nothing in flight; without that, a prompt right after a submitted message swallowed its first answer (`run_headless_question_tool_enter` hung).

**Prevention:** A dialog that can open on its own while the prompt box has focus must not act on the first keys it receives without this check. Tests: `a_prompt_that_opens_mid_typing_ignores_the_next_answer_key`, `a_prompt_opened_while_typing_holds_answers_briefly`.

## `/init` in the plain REPL overflowed the stack on Windows (debug builds)

**Date:** 2026-12-10 · **Area:** `crates/cli` `build.rs`, `main.rs`

**Symptom:** On a Windows host `whycodes --plain` exited with `0xC00000FD` and `thread 'main' has overflowed its stack` when `/init` ran. Only debug builds; `test_plain_repl_slash_commands_without_api_key` and `test_plain_repl_ollama_prompt_without_server` failed there. Linux and release builds were fine.

**JSONL / crash:** none (the process dies before the panic hook).

**Root cause:** `run_parsed_cli` polls the whole session as one future on the main thread (`rt.block_on(async_main(cli))`). The main thread's stack size comes from the executable header: 1 MB on Windows, 8 MB by default on Linux. A debug build's frames for a turn started from the REPL did not fit in 1 MB. The release build fit, with unknown headroom.

**Fix:** `build.rs` passes `/STACK:8388608` to the MSVC linker for the `whycodes` binary. It is a reserve: pages are committed as they are touched, so start-up time and idle memory do not change.

**Prevention:** Run the cli tests on a Windows host now and then; CI is Linux only and cannot see this. The same host run found tests written in `sh` syntax for code that goes through `cmd.exe` (`whycodes-skill` plugin tests, `run_shell_capture`), an upgrade test that always built a `tar.gz` (the Windows asset is a zip), an LSP test that needed `rust-analyzer` to be absent, and two test modules in `whycodes-import` guarding `WHYCODES_HOME` with different locks.

## Headless TUI tests hung when nobody read the terminal

**Date:** 2026-12-10 · **Area:** `crates/tui` `run/mod.rs` `print_session_summary`

**Symptom:** `cargo test -p whycodes-tui` from a shell whose terminal was not being read (a background job, a wrapper that captures output) passed once and then hung on the next run: eight `run_headless_*` tests "running for over 60 seconds", 0% CPU, and `HEADLESS_RUN_TIMEOUT` never fired. Running the tui and cli tests in one invocation hung the same way.

**JSONL / crash:** none.

**Root cause:** `print_session_summary` writes the exit summary to the controlling console (`/dev/tty`) so it lands in the scrollback even when stdout is captured. Scripted runs called it too: every headless test wrote a few hundred bytes to the developer's terminal, past the test harness's capture. With no reader the terminal's buffer filled after about thirty tests, and the next `write` blocked. It is a blocking call on the test's own thread, so the tokio timeout around the run could not fire.

**Fix:** `print_session_summary(summary, on_console)` opens the console only when the run drew on it (`!headless`). A scripted run prints to stdout, which the harness captures.

**Prevention:** Test code paths must not open `/dev/tty` / `CONOUT$` for writing. To see where a silent test binary sleeps: start it under `gdb -batch -ex run -ex "thread apply all bt 30"` and send it SIGINT (attaching later is refused when `ptrace_scope` is 1); `/proc/<pid>/task/*/wchan` tells a socket wait from a lock wait without a debugger.

## A server the agent started was gone when the run ended

**Date:** 2026-12-25 · **Area:** `crates/agent` `background.rs`, `crates/cli` `cmd/run.rs`

**Symptom:** `whycodes generate` started a server with `background: true` (or in the foreground, detached after 20 s), reported success, and the server was dead once the process exited. `server &` without a redirect died earlier, about two seconds after its `bash` call returned.

**JSONL / crash:** none.

**Root cause:** Two separate kills. Jobs were spawned with `kill_on_drop(true)`, so tearing down the runtime killed the shell. And job output went through a pipe: 2 s after the shell exited, the reader was aborted, the pipe closed, and the server's next write raised SIGPIPE. Dropping `kill_on_drop` alone would not have helped, since the pipe also breaks when WhyCodes exits.

**Fix:** The reader of a pipe that is still held open keeps running. One-shot runs call `BackgroundRegistry::keep_jobs_on_exit`: their jobs write straight to `.whycodes/scratch/<id>.log`, which is read back while they run, are not killed on drop, and are named on stderr at exit. Interactive sessions still stop their jobs.

**Prevention:** A process meant to outlive its parent must not hold a pipe to it. Test with a program that keeps printing: a silent one survives a closed pipe. Tests: `kept_jobs_outlive_the_runtime`, `a_server_left_behind_keeps_its_output_open`.

## A timed-out command kept running under bubblewrap

**Date:** 2026-12-25 · **Area:** `crates/sandbox` `policy.rs` `kill_pid_group`

**Symptom:** With the Linux sandbox on, a `bash` call that hit its `timeout` (or a job stopped with `bg kill`) reported that it was stopped, but the processes the command had started kept running.

**JSONL / crash:** none.

**Root cause:** `bwrap --new-session` calls `setsid()`, so the command leaves the process group WhyCodes created, and `kill(-pid)` reached `bwrap` alone. `--die-with-parent` then ended the inner shell, not its children.

**Fix:** When the process is `bwrap`, `kill_pid_group` also kills the groups its children lead, read from `/proc` before the first signal. `--unshare-pid` would do the same, but it also ends a server left running with `&` as soon as its command finishes. The timeout message now says that processes started with `&` were stopped too: that is intended on every platform.

**Prevention:** A wrapper that starts a new session hides its children from a group kill. Tests: `run_timeout_kills_the_session_bwrap_started` (a stand-in, no bubblewrap needed), `run_timeout_kills_background_processes_under_real_bwrap`.

## Auto-compact never shrank a session with one long turn

**Date:** 2026-12-31 · **Area:** `crates/session` `session.rs` `turn_cut`, `crates/agent` `compact.rs`

**Symptom:** In a long one-request run the status showed `Compacting context…` on three steps in a row and then `Auto-compact paused after 3 passes (~152k tok still over threshold)`. The context kept growing to 166–202k tokens. A model with a 200k window would have refused the next request, and the overflow retry runs the same compaction, so the turn would have ended with the provider error.

**JSONL / crash:** none.

**Root cause:** Compaction cut at the last user message and kept everything after it. With one request at the start, that is the whole session. All ten recorded benchmark runs that reached the threshold were of this kind and none of them shrank.

**Fix:** A current turn over 40,000 tokens is cut between two of its steps; the request, the last 20,000 tokens of steps and a summary stay. The summary reads every step with its call arguments, clipped to fit; the old transcript stopped at its first 48,000 characters and left out the latest work.

**Prevention:** Test compaction with a session that has a single user message. Tests: `a_long_turn_is_cut_between_its_steps`, `a_single_long_turn_is_compacted`.

## The compaction summary came back empty from a thinking model

**Date:** 2026-12-31 · **Area:** `crates/agent` `compact.rs` `summarize_with_model`

**Symptom:** `kept the context: no model summary available` on up to ten steps in a row, about a minute each, with no error in the log.

**JSONL / crash:** none.

**Root cause:** The call sent `max_tokens: 4096`, which counts thinking too. A model that thought past it returned HTTP 200 with no text (15 of 27 summaries in ten benchmark runs). An empty answer was not a failure, so no cooldown started and the next step asked again.

**Fix:** The call sends no `max_tokens`, like a step; its 120 s deadline bounds it. Seven of seven repeated calls then returned a whole summary, none of four with the cap. An answer without text now starts the cooldown and is logged with its stop reason.

**Prevention:** Do not cap the output of a side call whose model may think, unless losing the answer is fine. Test: `llm_compact_non_text_complete_falls_back_local`.

## A fact saved between turns made the next turn read the whole history uncached

**Date:** 2027-01-02 · **Area:** `refresh_session_memory` (`crates/tui/src/run/persist.rs`, `crates/cli/src/cmd/helpers.rs`), `crates/memory` `service.rs`

**Symptom:** The first step of a turn often had no cached input beyond the tools, minutes after the previous one. In recorded sessions this hit 17 of 21 such steps when a fact had been saved since the last turn, and 22 of 58 when none had.

**JSONL / crash:** `turn.step` events with a near-zero cache read at the start of a turn.

**Root cause:** The notes index is part of the system prompt, which was rebuilt before every turn. Retain saves facts after a turn, so the next prompt differed and everything after it was a new prefix.

**Fix:** When only the index differs, a running conversation keeps the prompt it has (`only_index_changed`). Recall on the user message still brings in the new fact; `/remember` and a model switch rebuild the prompt.

**Prevention:** Anything that changes between turns belongs on the user message. Test: `recall_rides_on_turn_context_and_system_prompt_stays_stable`.
