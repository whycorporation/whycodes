# Benchmarks

How to measure whycodes.

## Running them

Process level:

```bash
cargo build --release -p whycodes-cli
python scripts/bench_startup.py --runs 20
python scripts/bench_memory.py --runs 5                  # peak RSS + multi-session PSS
python scripts/bench_memory.py --skip-cli --sessions 1 10  # just the 1 / 10 session PSS table
```

Peak RSS needs `psutil`. Multi-session PSS needs Linux (`/proc/.../smaps_rollup`)
and does not need psutil. Both accept `--json out.json` so a run can be recorded.

Function level, for the two paths that run on a hot loop:

```bash
cargo bench -p whycodes-format        # markdown + highlighting, per frame
cargo bench -p whycodes-command-risk  # shell risk gate, per tool call
cargo bench -p whycodes-index         # workspace walk + @-picker query path
```

These use criterion. They are not run in CI — criterion's own comparison against
the previous run is per machine, and a shared runner would report noise as a
regression. They are for changing the code in these paths and checking the
before and after on one machine.

Context sent to the model, per request, over a scripted two-turn session
(local mock model, throwaway `WHYCODES_HOME`, nothing billed):

```bash
python scripts/bench_tokens.py --binary target/release/whycodes     --compare path/to/previous/whycodes   # optional side by side
python scripts/bench_tokens.py --workload dev   # three-turn edit loop: edits, a rustc-style build, wide grep/glob
```

Counts use tiktoken's o200k encoding when `tiktoken` is installed, chars/4
otherwise. Use a release build (a Windows debug build overflows the stack in
`--plain`). See [Context tokens per session](#context-tokens-per-session-2026-11-07).

Optional process-level JSON for ceilings:

```bash
python scripts/bench_startup.py --runs 20 --json /tmp/startup.json
python scripts/bench_memory.py --runs 5 --json /tmp/memory.json
# merge into docs/bench-results.json, then:
python scripts/check_bench_ceilings.py --results docs/bench-results.json
```

## Method

**Startup** (`bench_startup.py`) times the binary end to end, N times, and
reports the median and p95. The first run is discarded: it pays for reading the
binary off disk and every run after it does not, so including it measures the
filesystem cache rather than the program.

**Memory** (`bench_memory.py`) has two modes:

1. **Peak RSS** of short CLI subcommands. Samples RSS every millisecond while
   the process runs and takes the peak. A tight loop is necessary because these
   processes live for tens of milliseconds; a slower sample misses the peak.
2. **Multi-session PSS** of concurrent idle TUI sessions. Spawns N
   `whycodes run` processes under ptys, answers terminal capability probes so
   the first frame actually paints, settles, then sums Proportional Set Size
   from `/proc/<pid>/smaps_rollup` across each process tree. PSS is what the
   comparison table uses for "10 session" figures (shared pages are not
   counted N times). Default counts are 1 and 10; override with
   `--sessions 1 5 10`. Linux only.

Both refuse to guess: they require an existing binary and say which profile it
came from, because a debug number is not worth quoting.

## First measurements

Taken 2026-07-31 on Windows 11, AMD64, release profile, whycodes 0.1.0
(pre-optimisation baseline).

| Case | Startup median | Startup p95 | Peak RSS |
|---|---|---|---|
| `--version` | 20.9 ms | 22.6 ms | 9.6 MB |
| `--help` | 21.4 ms | 27.0 ms | — |
| `config show` | 25.6 ms | 30.3 ms | 11.7 MB |
| `session list` | — | — | 12.3 MB |

### Re-measure, 2026-08-05 (Linux x86_64, release)

**Pass 1** (Tokio deferral + `panic=abort`): early `--version`/`-V`, parse
before runtime, current-thread for light cmds → ~1.3 ms / 14 MB.

**Pass 2** (size + linker): full LTO, partial RELRO (no `BIND_NOW`), drop
tiktoken BPE tables, mermaid + two-face off by default (`--features full` to
restore), optional `server` / `self-update` features.

| Case | Startup median | Startup p95 | notes |
|---|---|---|---|
| `--version` | **1.0 ms** | 1.2 ms | was ~2.1 ms → 1.3 ms → **1.0 ms** |
| `--help` | **1.5 ms** | 2.1 ms | |
| `config show` | **2.1 ms** | 2.6 ms | current-thread runtime |
| binary size | **12 MB** | — | was 16 MB → 14 MB → **12 MB** |

`--version` is still the floor: process start + enough of the binary to print a
string. Everything else sits above it. The Windows ~21 ms figure above was
dominated by paging a larger binary; re-run `bench_startup.py` there after a
release rebuild to refresh that row.

Slim extras: `cargo build --release -p whycodes-cli --features full` re-enables
Unicode mermaid + bat/two-face languages.

These are single-machine numbers on a developer laptop, not a controlled
environment. They are useful as a baseline to compare future runs against, not
as a published claim.

### Re-measure, 2026-08-13 (Linux x86_64, release, HEAD `ad7b82c`)

Machine: Intel Core i5-4200H @ 2.80 GHz, CachyOS, release binary **13.7 MB**
(unstripped size on disk after thin LTO profile; comparable to the 12–15 MB
band from earlier passes). Recorded JSON: [`bench-results.json`](bench-results.json).

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **1.2 ms** | 2.7 ms | **0.5 MB** |
| `--help` | **1.9 ms** | 2.7 ms | — |
| `config show` | **2.6 ms** | 3.8 ms | **5.5 MB** |
| `session list` | — | — | **9.4 MB** |
| binary size | **13.7 MB** | — | — |

Startup is in the same band as 2026-08-05 (median ~1–3 ms). p95 is a little
noisier on this laptop under load; still far under the loose CI ceiling
(50 ms / 40 MB in `check_bench_ceilings.py`).

**Multi-session PSS** (idle TUI, 2 s settle, 5 runs, median):

| Sessions | Median PSS | Notes |
|---|---|---|
| 1 | **6.7 MB** | was 4.1 MB on 2026-08-04 |
| 10 | **26.5 MB** | was 16.8 MB |
| per added session | **~2.2 MB** | was ~1.4 MB |

Higher than the 08-04 row: workspace file index + later TUI/session chrome are
on the path now. Still a lower bound (idle, no agent turn).

### Re-measure, 2026-08-17 (Linux x86_64, release, HEAD `cd4961f`)

Same machine as 2026-08-13 (Intel Core i5-4200H @ 2.80 GHz, CachyOS). Release
binary **14.9 MB** (unstripped size on disk). Recorded JSON:
[`bench-results.json`](bench-results.json).

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **1.8 ms** | 7.0 ms | **0.6 MB** |
| `--help` | **2.0 ms** | 3.6 ms | — |
| `config show` | **2.9 ms** | 3.5 ms | **5.5 MB** |
| `session list` | — | — | **9.7 MB** |
| binary size | **14.9 MB** | — | — |

Startup medians stay in the 1–3 ms band. Version p95 (7.0 ms) is one noisy
sample on a loaded laptop; the other 19 runs sit near the median.

**Multi-session PSS** (idle TUI, 2 s settle, 5 runs, median):

| Sessions | Median PSS | Notes |
|---|---|---|
| 1 | **11.8 MB** | was 6.7 MB on 2026-08-13 |
| 10 | **33.0 MB** | was 26.5 MB |
| per added session | **~2.4 MB** | was ~2.2 MB |

Higher than 08-13 after later TUI work (paint window, packed cells, thinking
restore, draw recovery). Incremental cost per extra session is almost
unchanged.

**First frame / idle** (`bench_first_frame.py`, same 0×0 PTY caveat as 08-13):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **2024 ms** median | 0.0/s | 0×0 PTY + ~2 s keyboard-enhancement timeout |
| Harness `--idle-ms 3000` (10 runs) | **2023 ms** median | **0.0/s** | was ~16.6/s on 2026-08-13 |

Idle redraws hitting **zero** on the harness is the dirty-draw + redraw cadence
work landing: toasts no longer keep the short poll alive, and a settled
session does not paint. Do not quote the ~2 s first-frame number as TTFF.

### Re-measure, 2026-08-26 (Linux x86_64, release)

Same machine (Intel Core i5-4200H @ 2.80 GHz, CachyOS). Release binary
**16.1 MB**. Recorded JSON: [`bench-results.json`](bench-results.json).

Two TTFF bugs were still on the path:

1. `supports_keyboard_enhancement()` writes a CSI query and waits ~2 s. Dumb
   / 0×0 PTYs never reply, so the first-frame harness paid that timeout every
   run. Skip the query when `WHYCODES_BENCH` is set or `TIOCGWINSZ` is 0×0.
2. `record_draw()` ran *after* MCP connect + code RAG auto-index, so
   `--idle-ms 0` could not exit at the first paint and the in-proc clock
   included blocking work that is not “time to first frame”.

The harness PTY is also sized to **80×24** before exec (was 0×0).

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **1.5 ms** | 1.7 ms | **0.6 MB** |
| `--help` | **1.9 ms** | 3.2 ms | — |
| `config show` | **2.6 ms** | 3.0 ms | **5.1 MB** |
| `session list` | — | — | **10.3 MB** |
| binary size | **16.1 MB** | — | — |

**Multi-session PSS** (idle TUI, 1.5 s settle, 5 runs, median):

| Sessions | Median PSS | Notes |
|---|---|---|
| 1 | **11.6 MB** | was 11.8 MB on 2026-08-17 |
| 10 | **30.7 MB** | was 33.0 MB |
| per added session | **~2.1 MB** | was ~2.4 MB |

**First frame / idle** (`bench_first_frame.py`, empty project):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **18.4 ms** median | 0.0/s | was ~2024 ms |
| Harness `--idle-ms 3000` (10 runs) | **18.1 ms** median | **0.0/s** | still zero idle paints |

The ~18 ms in-proc figure is now a real TTFF (config + first paint), not a
capability-query timeout. Spawn-to-exit at `--idle-ms 0` is **26.2 ms**.

### Re-measure, 2026-08-31 (Linux x86_64, release, HEAD `4bbdf35`)

Same machine (Intel Core i5-4200H @ 2.80 GHz, CachyOS). Release binary
**16.0 MB**. Recorded JSON: [`bench-results.json`](bench-results.json).
Taken immediately before the **v0.3.0** tag.

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **1.5 ms** | 2.3 ms | **0.6 MB** |
| `--help` | **2.0 ms** | 2.6 ms | — |
| `config show` | **2.6 ms** | 3.5 ms | **5.1 MB** |
| `session list` | — | — | **11.8 MB** |
| binary size | **16.0 MB** | — | — |

Startup is in the same 1–3 ms band as 2026-08-26. p95 is a little noisier
on this laptop; still far under the loose CI ceiling (50 ms / 40 MB).

**Multi-session PSS** (idle TUI, 1.5 s settle, 5 runs, median):

| Sessions | Median PSS | Notes |
|---|---|---|
| 1 | **8.4 MB** | was 11.6 MB on 2026-08-26 |
| 10 | **34.5 MB** | was 30.7 MB |
| per added session | **~2.9 MB** | was ~2.1 MB |

One idle session is lighter; ten concurrent sessions cost more per extra
process than the 08-26 row. Still a lower bound (idle, no agent turn).

**First frame / idle** (`bench_first_frame.py`, empty project):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **22.6 ms** median | 0.0/s | was 18.4 ms |
| Harness `--idle-ms 3000` (10 runs) | **27.8 ms** median | **0.0/s** | still zero idle paints |

Spawn-to-exit at `--idle-ms 0` is **29.9 ms**. Idle redraws remain the
product claim: **0.0 /s**.

### Re-measure, 2026-09-01 (Linux x86_64, release, HEAD `6fe4b1d`)

Same machine (Intel Core i5-4200H @ 2.80 GHz, CachyOS). Release binary
**16.0 MB**. Recorded JSON: [`bench-results.json`](bench-results.json).
Paint-then-hydrate for issue #49.

Deferred from before first paint: syntect theme (cold ~2 ms), session DB +
title backfill, memory SQLite, shell plugins, workspace index
`canonicalize` + scan, auth plugin dir walk, and `auth.json` / token read.
TUI boot uses a current-thread Tokio runtime (was multi-thread pool spawn
before any paint) and a fast `.git/HEAD` read instead of `git rev-parse`.
`cmd/run.rs` no longer double-loads `commands/*.md`; `TuiApp::new` no longer
applies the syntax theme before the first frame. Full prompt (AGENTS.md +
memory), plugins, real file index, and session list are hydrated after
`record_draw()` — same pattern as MCP / auto-index.

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **1.5 ms** | 2.3 ms | **0.6 MB** |
| `--help` | **2.0 ms** | 2.6 ms | — |
| `config show` | **2.6 ms** | 3.5 ms | **5.1 MB** |
| `session list` | — | — | **11.8 MB** |
| binary size | **16.0 MB** | — | — |

Startup is in the same 1–3 ms band as 2026-08-31. No CSI-query timeout
regression (`should_query_keyboard_enhancement` still skips bench / 0×0).

**First frame / idle** (`bench_first_frame.py`, empty project):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **11.1 ms** median | 0.0/s | was 22.6 ms |
| Harness `--idle-ms 3000` (10 runs) | **12.4 ms** median | **0.0/s** | still zero idle paints |

Spawn-to-exit at `--idle-ms 0` is **~18 ms**. Idle redraws remain **0.0 /s**.
MCP / auto-index still start after first paint; no new work was added before it.

### Re-measure, 2026-09-02 (Linux x86_64, release, HEAD `5f6849e`)

Same machine (Intel Core i5-4200H @ 2.80 GHz, CachyOS, kernel 7.2.2-1-cachyos).
Release binary **16.1 MB** (unstripped size on disk). Recorded JSON:
[`bench-results.json`](bench-results.json). Process-level only — criterion
hot paths / index were not re-run; the 2026-08-31 block is still the last
function-level snapshot.

TUI `run` is **multi-thread Tokio again** (`de15f1a`). Issue #49 had switched
boot to `current_thread`, which starved agent turns on `event::poll`.
Paint-then-hydrate from #49 is still in place (deferred syntect, session DB,
memory SQLite, plugins, index scan, git spawn). First-frame may regress vs
the 2026-09-01 ~11 ms paint-then-hydrate number; these are the honest
numbers from this HEAD.

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **1.8 ms** | 2.9 ms | **0.5 MB** |
| `--help` | **2.2 ms** | 3.2 ms | — |
| `config show` | **3.2 ms** | 3.9 ms | **8.2 MB** |
| `session list` | — | — | **12.2 MB** |
| binary size | **16.1 MB** | — | — |

Startup stays in the 1–3 ms band. Version p95 (2.9 ms) is still far under
the loose CI ceiling (50 ms / 40 MB).

**Multi-session PSS** (idle TUI, 1.5 s settle, 5 runs, median):

| Sessions | Median PSS | Notes |
|---|---|---|
| 1 | **11.8 MB** | was 8.4 MB on 2026-09-01 |
| 10 | **30.2 MB** | was 34.5 MB |
| per added session | **~2.0 MB** | was ~2.9 MB |

One idle session is heavier than the 09-01 row (back toward the 08-17 /
08-26 band). Ten concurrent sessions are **lighter** than 09-01, so the
incremental cost per extra process dropped (~2.0 MB vs ~2.9 MB). Still a
lower bound (idle, no agent turn).

**First frame / idle** (`bench_first_frame.py`, empty project):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **12.5 ms** median | 0.0/s | was 11.1 ms |
| Harness `--idle-ms 3000` (10 runs) | **14.4 ms** median | **0.3/s** | was 0.0/s |

Spawn-to-exit at `--idle-ms 0` is **53.7 ms** (noisy: min 20.3, max 109.7).
In-proc TTFF is a small regression vs 09-01 (12.5 vs 11.1 ms), still well
under the 08-31 **22.6 ms** figure. Idle is no longer a hard zero over the
3 s window (~one extra paint after hydrate with the worker pool); the
product claim remains “paint only when something changed,” not a
frames-per-second race.


### Re-measure, 2026-09-02 (Linux x86_64, release, HEAD `50e05d8`)

Same machine (Intel Core i5-4200H @ 2.80 GHz, CachyOS, kernel 7.2.2-1-cachyos).
Release binary **16.1 MB** (unstripped size on disk). Recorded JSON:
[`bench-results.json`](bench-results.json). Process-level only — criterion
hot paths / index were not re-run; the 2026-08-31 block is still the last
function-level snapshot.

TUI `run` is still **multi-thread Tokio** (never `current_thread`; turns must
not starve on `event::poll`). The pool is now **capped at 2 workers**
(`2e31576`; Generate/Serve keep nproc). Empty-home hydrate is gated so a
no-op first-frame hydrate must not idle-repaint (`4155fc6`). Compared with
the same-day `5f6849e` row (default nproc pool, no hydrate dirty gate) and
the 2026-09-01 `current_thread` row.

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **1.7 ms** | 2.4 ms | **0.5 MB** |
| `--help` | **3.8 ms** | 10.2 ms | — |
| `config show` | **3.6 ms** | 6.0 ms | **7.8 MB** |
| `session list` | — | — | **12.3 MB** |
| binary size | **16.1 MB** | — | — |

`--version` stays in the 1–3 ms band (1.7 vs 1.8 ms on `5f6849e`, 1.5 ms on
09-01). Version p95 (2.4 ms) is still far under the loose CI ceiling
(50 ms / 40 MB). `--help` p95 is noisier this run (10.2 ms) than the
same-day 3.2 ms; treat it as process-start jitter, not a floor change.

**Multi-session PSS** (idle TUI, 1.5 s settle, 5 runs, median):

| Sessions | Median PSS | Notes |
|---|---|---|
| 1 | **11.8 MB** | same as `5f6849e`; was 8.4 MB on 2026-09-01 |
| 10 | **30.5 MB** | was 30.2 MB on `5f6849e`, 34.5 MB on 09-01 |
| per added session | **~2.1 MB** | was ~2.0 MB on `5f6849e`, ~2.9 MB on 09-01 |

One idle session matches the same-day `5f6849e` row (still heavier than
09-01). Ten concurrent sessions are in the same ~30 MB band as `5f6849e`
and still lighter than 09-01. Incremental cost per extra process is ~2.1 MB
(was ~2.0 / ~2.9). Still a lower bound (idle, no agent turn).

**First frame / idle** (`bench_first_frame.py`, empty project):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **13.0 ms** median | 0.0/s | was 12.5 ms on `5f6849e`, 11.1 ms on 09-01 |
| Harness `--idle-ms 3000` (10 runs) | **12.1 ms** median | **0.3/s** | same 0.3/s as `5f6849e`; was 0.0/s on 09-01 |

Spawn-to-exit at `--idle-ms 0` is **19.9 ms** (min 16.5, max 23.8) —
recovered from `5f6849e`'s noisy **53.7 ms** toward the 09-01 **~18 ms**
band. In-proc TTFF is 13.0 ms vs 12.5 (`5f6849e`) / 11.1 (09-01), still
well under the 08-31 **22.6 ms** figure. The 3 s idle window is still
**0.3 /s** (hydrate dirty gate did not restore a hard zero on this
machine); the product claim remains “paint only when something changed,”
not a frames-per-second race.


### Re-measure, 2026-09-02 (Linux x86_64, release, HEAD `ea098af`)

Same machine (Intel Core i5-4200H @ 2.80 GHz, CachyOS, kernel 7.2.2-1-cachyos).
Release binary **16.1 MB** (unstripped size on disk). Recorded JSON:
[`bench-results.json`](bench-results.json). Process-level only — criterion
hot paths / index were not re-run; the 2026-08-31 block is still the last
function-level snapshot.

TUI `run` is still **multi-thread Tokio** (never `current_thread`; turns must
not starve on `event::poll`), **2 workers** (`2e31576`; Generate/Serve keep
nproc). `ea098af` idle gates on top of the earlier hydrate dirty gate
(`4155fc6`): skip GitHub auto-update when `WHYCODES_BENCH` is set, Indexed-0
toasts only if `n>0`, and `settle_first_frame_hydrate` clears leftover dirty
on empty home. Compared with the same-day `50e05d8` row (2-worker pool +
hydrate dirty gate, before these idle-zero patches) and the 2026-09-01
`current_thread` row.

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **2.0 ms** | 3.6 ms | **0.5 MB** |
| `--help` | **2.8 ms** | 6.3 ms | — |
| `config show` | **4.2 ms** | 6.0 ms | **5.7 MB** |
| `session list` | — | — | **12.3 MB** |
| binary size | **16.1 MB** | — | — |

`--version` stays in the 1–3 ms band (2.0 vs 1.7 ms on `50e05d8`, 1.8 ms on
`5f6849e`, 1.5 ms on 09-01). Version p95 (3.6 ms) is still far under the
loose CI ceiling (50 ms / 40 MB). `--help` is quieter than `50e05d8`'s
noisy 10.2 ms p95 (now 6.3 ms).

**Multi-session PSS** (idle TUI, 1.5 s settle, 5 runs, median):

| Sessions | Median PSS | Notes |
|---|---|---|
| 1 | **12.1 MB** | was 11.8 MB on `50e05d8` / `5f6849e`; 8.4 MB on 2026-09-01 |
| 10 | **30.4 MB** | was 30.5 MB on `50e05d8`, 30.2 MB on `5f6849e`, 34.5 MB on 09-01 |
| per added session | **~2.0 MB** | was ~2.1 MB on `50e05d8`, ~2.0 MB on `5f6849e`, ~2.9 MB on 09-01 |

One idle session is 0.3 MB heavier than the same-day `50e05d8` row (still
heavier than 09-01). Ten concurrent sessions stay in the same ~30 MB band.
Incremental cost per extra process is ~2.0 MB. Still a lower bound (idle,
no agent turn).

**First frame / idle** (`bench_first_frame.py`, empty project):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **13.1 ms** median | 0.0/s | was 13.0 ms on `50e05d8`, 12.5 ms on `5f6849e`, 11.1 ms on 09-01 |
| Harness `--idle-ms 3000` (10 runs) | **12.6 ms** median | **0.3/s** | same 0.3/s as `50e05d8` / `5f6849e`; was 0.0/s on 09-01 |

Spawn-to-exit at `--idle-ms 0` is **20.6 ms** (min 19.5, max 21.8) — same
band as `50e05d8`'s **19.9 ms** and the 09-01 **~18 ms** figure. In-proc
TTFF is 13.1 ms vs 13.0 (`50e05d8`) / 12.5 (`5f6849e`) / 11.1 (09-01),
still well under the 08-31 **22.6 ms** figure. The 3 s idle window is still
**0.3 /s** — the `ea098af` idle-zero hydrate gates (no 0-chunk toast, no
bench GitHub update, settle leftover dirty) did not restore a hard zero on
this machine. The product claim remains “paint only when something
changed,” not a frames-per-second race.


### Re-measure, 2026-09-02 (Linux x86_64, release, HEAD `56f2e43`)

Same machine (Intel Core i5-4200H @ 2.80 GHz, CachyOS, kernel 7.2.2-1-cachyos).
Release binary **14.8 MB** (`ls` 15M; `st_size / 1e6`). Recorded JSON:
[`bench-results.json`](bench-results.json). Process-level **and** criterion
hot paths / index (sample-size 15) — first function-level snapshot since
2026-08-31.

HEAD is test-coverage local-mod work (`#63`–`#66`) on top of the `ea098af`
idle gates. TUI `run` is still **multi-thread Tokio** (never
`current_thread`; turns must not starve on `event::poll`), **2 workers**
(`2e31576`; Generate/Serve keep nproc). Production TUI/boot path is
unchanged vs the earlier same-day `ea098af` row.

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **1.4 ms** | 2.0 ms | **0.5 MB** |
| `--help` | **1.9 ms** | 2.1 ms | — |
| `config show` | **2.5 ms** | 3.2 ms | **5.3 MB** |
| `session list` | — | — | **11.5 MB** |
| binary size | **14.8 MB** | — | — |

`--version` stays in the 1–3 ms band (1.4 vs 2.0 ms on `ea098af`, 1.7 ms
on `50e05d8`, 1.5 ms on 09-01). Version p95 (2.0 ms) is still far under
the loose CI ceiling (50 ms / 40 MB). `--help` / `config show` are
quieter than the `ea098af` row (p95 2.1 / 3.2 vs 6.3 / 6.0). Short-lived
`--version` RSS sampling is noisy (isolated 10-run median 0.54 MB; most
samples 0.44–0.64 MB, one 15.6 MB miss) — report the median, not the
miss.

**Multi-session PSS** (idle TUI, 1.5 s settle, 5 runs, median):

| Sessions | Median PSS | Notes |
|---|---|---|
| 1 | **10.5 MB** | was 12.1 MB on `ea098af`; 11.8 MB on `50e05d8` / `5f6849e`; 8.4 MB on 2026-09-01 |
| 10 | **32.0 MB** | was 30.4 MB on `ea098af`, 30.5 MB on `50e05d8`, 34.5 MB on 09-01 |
| per added session | **~2.4 MB** | was ~2.0 MB on `ea098af`, ~2.1 MB on `50e05d8`, ~2.9 MB on 09-01 |

One idle session is **1.6 MB lighter** than the same-day `ea098af` row
(still heavier than 09-01). Ten concurrent sessions are ~1.6 MB heavier
than `ea098af`, so the incremental cost per extra process is ~2.4 MB
(was ~2.0). Still a lower bound (idle, no agent turn).

**First frame / idle** (`bench_first_frame.py`, empty project):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **12.0 ms** median | 0.0/s | was 13.1 ms on `ea098af`, 13.0 ms on `50e05d8`, 12.5 ms on `5f6849e`, 11.1 ms on 09-01 |
| Harness `--idle-ms 3000` (10 runs) | **11.7 ms** median | **0.3/s** | same 0.3/s as `ea098af` / `50e05d8` / `5f6849e`; was 0.0/s on 09-01 |

Spawn-to-exit at `--idle-ms 0` is **16.0 ms** (min 15.2, max 17.8) —
quieter than `ea098af`'s **20.6 ms** and `50e05d8`'s **19.9 ms**, toward
the 09-01 **~18 ms** band. In-proc TTFF is 12.0 ms vs 13.1 (`ea098af`) /
13.0 (`50e05d8`) / 12.5 (`5f6849e`) / 11.1 (09-01), still well under the
08-31 **22.6 ms** figure. The 3 s idle window is still **0.3 /s** — the
`ea098af` idle-zero hydrate gates did not restore a hard zero on this
machine. The product claim remains “paint only when something changed,”
not a frames-per-second race.


### Re-measure, 2026-09-11 (Windows AMD64, release, HEAD `f5686a9`)

Machine: AMD Ryzen 7 3800X 8-Core, Windows 11 Pro 10.0.26200. Release
binary **16.5 MB** (`st_size / 1e6`), built with `--features bundled-sqlite`
(system `sqlite3.lib` is not on PATH). Recorded JSON:
[`bench-results.json`](bench-results.json). Process-level **and** criterion
hot paths / index (sample-size 15). First Windows re-measure since the
2026-07-31 pre-optimisation baseline; last Linux snapshot remains
2026-09-02 `56f2e43`.

Do not compare these startup / TTFF numbers to the Linux 1–3 ms / ~12 ms
rows. Windows process creation and the console-inherit first-frame harness
(no stdlib ConPTY) sit in a different band. `--version` is still the
floor on this OS.

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **13.8 ms** | 14.4 ms | **7.6 MB** |
| `--help` | **43.2 ms** | 65.2 ms | — |
| `config show` | **50.2 ms** | 54.5 ms | **12.9 MB** |
| `session list` | — | — | **12.9 MB** |
| binary size | **16.5 MB** | — | — |

`--version` improved vs the 2026-07-31 Windows baseline (20.9 / 22.6 ms,
9.6 MB RSS). Version p95 (14.4 ms) is still far under the loose CI
ceiling (50 ms / 40 MB).

Same-day follow-up: `--version` scans `GetCommandLineW` (no
`CommandLineToArgvW`) and writes with `WriteFile` (no `println!` locale).
Re-measure median **14.1 ms** (p95 15.6, min 13.2) — same band as 13.8 ms.
The floor on this OS is PE load / `CreateProcess`, not clap or Tokio. `--help` and `config show` are slower than that
pre-opt row (21.4 / 25.6 ms): more work now sits on those paths (config
layering, session DB). Peak RSS for the short CLI cases is in the 8–13 MB
band.

**Multi-session PSS:** skipped (needs Linux `/proc/.../smaps_rollup`).

**First frame / idle** (`bench_first_frame.py`, empty project; child
inherits this console):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **131.4 ms** median | 0.0/s | Linux PTY was 12.0 ms |
| Harness `--idle-ms 3000` (10 runs) | **129.0 ms** median | **0.6/s** | Linux was 0.3/s |

Spawn-to-exit at `--idle-ms 0` is **158.8 ms** (min 150.2, max 171.4).
In-proc TTFF (~131 ms) includes Windows process start plus first paint
on an inherited console; do not quote it against the Linux ~12 ms PTY
figure. Idle redraws stay near zero (0.6/s over 3 s). The product claim
remains “paint only when something changed.”

### Re-measure, 2026-09-11 (Windows AMD64, issue #85)

Same machine as the morning row (Ryzen 7 3800X). Chrome → attach → first
`draw` / `record_draw` → then Agent / SQLite / `git` spawn / import scan.
`--idle-ms 0` exits before ToolExecutor. Empty dirs no longer spawn `git`.
`WHYCODES_BENCH` skips JSONL logging and uses a current-thread runtime.

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **86.2 ms** median | 0.0/s | was 131.4 ms same day |
| Harness `--idle-ms 3000` (10 runs) | **87.3 ms** median | **0.0/s** | was 0.6/s |

Spawn-to-exit at `--idle-ms 0` is **103.6 ms** (min 102.0, max 108.5).
Remainder vs Linux ~12 ms is Windows console inherit (no stdlib ConPTY)
plus clap + process start (~14 ms `--version` floor).

Same day, clap-free `whycodes run -d` (skip clap + nproc Tokio until after
paint; mouse/paste/cursor after first frame):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **55.8 ms** median | 0.0/s | was 86.2 ms |
| Harness `--idle-ms 3000` (10 runs) | **55.0 ms** median | **0.0/s** | still zero |

Spawn-to-exit at `--idle-ms 0` is **70.9 ms** (min 65.3, max 78.5).
Remainder is Windows console inherit + `--version` floor (~14 ms).

Tokio-free splash (`paint_first_frame_sync`: no Config, no TuiApp, no
runtime — alt-screen + one ratatui frame):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **52.1 ms** median | 0.0/s | min 48.2 |
| Harness `--idle-ms 3000` (8 runs) | **53.1 ms** median | **0.0/s** | still zero |

Spawn-to-exit at `--idle-ms 0` is **66.3 ms** (min 62.6, max 68.9).
`--version` floor is 13.8 ms; the rest is Windows console inherit
(no stdlib ConPTY).

Interactive `run()` (not only `WHYCODES_BENCH`) now paints the splash
before `TuiApp` / `Config` on **Linux, macOS, and Windows**. Production
`whycodes run -d` uses a 2-worker Tokio pool in the CLI so
`crossterm::event::poll` cannot starve turns on any of those OS.
Re-measure Windows `--idle-ms 0`: **53.1 ms** median (min 45.9).
Linux PTY ~12 ms and macOS remain host-console limited; same code path.

Harness splash is now a single CSI burst (no ratatui `Terminal`):

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **0.1 ms** in-proc | 0.0/s | spawn-to-exit **14.3 ms** |

That spawn-to-exit matches `--version` on this box. Interactive `run()`
still attaches crossterm after the splash and hydrates Agent/SQLite.

### Re-measure, 2026-10-11 (Windows AMD64, release, HEAD `fe41214`)

Same machine (AMD Ryzen 7 3800X), Windows 11 Pro 10.0.26300. Release binary
**16.9 MB**, `--features bundled-sqlite`. Process level only; the criterion
hot paths / index in [`bench-results.json`](bench-results.json) are still the
2026-09-11 run.

| Case | Startup median | Startup p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **14.8 ms** | 18.7 ms | **8.1 MB** |
| `--help` | **41.1 ms** | 58.1 ms | — |
| `config show` | **51.6 ms** | 60.3 ms | **13.6 MB** |
| `session list` | — | — | **13.6 MB** |
| binary size | **16.9 MB** | — | — |

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **0.3 ms** in-proc | 0.0/s | spawn-to-exit **15.1 ms** (min 13.9, max 22.4) |
| Harness `--idle-ms 3000` (10 runs) | **0.3 ms** in-proc | **0.0/s** | still zero |

This single run looked slower than 2026-09-11 (`--version` 13.8 ms,
7.6 MB), so both binaries were re-built and compared **interleaved** on the
same boot (10 rounds × 20 runs each, alternating, 3 RSS samples per round):

| Binary | `--version` median | p95 | min | Peak RSS median |
|---|---|---|---|---|
| `f5686a9` (2026-09-11 row) | 13.98 ms | 20.53 ms | 11.83 ms | 8.56 MB |
| `fe41214` (this row) | **13.68 ms** | 17.54 ms | 11.91 ms | 8.51 MB |

No regression. The 0.5 MB RSS step is the host, not the binary: the
2026-09-11 build also measures **8.1 MB** with `bench_memory.py` today
(Windows 11 moved from 10.0.26200 to 10.0.26300 in between). A 20-run
p95 is the slowest run and swings by several ms between back-to-back
invocations (19.5 vs 23.3 ms here), so quote medians across days.
`config show` is +0.3 MB (13.3 → 13.6 MB) on the same boot; more work
sits on that path now. Still far under the CI ceiling (50 ms / 40 MB). **Multi-session PSS:**
skipped (Linux only); the Linux column in the README stays 2026-09-02.


### Re-measure, 2026-10-16 (Windows AMD64 and Linux x86_64, release, HEAD `9a756f2`)

Same machine (AMD Ryzen 7 3800X). Windows 11 Pro 10.0.26300 natively;
Linux is Arch on WSL2 (kernel 6.18), so its column is not comparable to the
earlier native Linux rows (Intel i5-4200H, CachyOS). Release binaries,
`--features bundled-sqlite` on Windows.

| Case | Windows median | Windows p95 | Linux median | Linux p95 |
|---|---|---|---|---|
| `--version` | **12.9 ms** | 17.4 ms | **1.4 ms** | 2.1 ms |
| `--help` | **29.9 ms** | 39.3 ms | **4.5 ms** | 5.6 ms |
| `config show` | **41.3 ms** | 46.9 ms | **5.1 ms** | 6.5 ms |

| Peak RSS | Windows | Linux |
|---|---|---|
| `--version` | **8.1 MB** | 0.4 MB (exits before most samples) |
| `config show` | **13.8 MB** | **9.8 MB** |
| `session list` | **13.8 MB** | **11.2 MB** |
| binary size | **18.5 MB** | 18.3 MB |

`--help` and `config show` are 11 and 10 ms faster on Windows than on
2026-10-11. The binary grew 1.6 MB over the 104 commits since then; this
run did not break that down by crate.

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Windows harness `--idle-ms 0` (12 runs) | **0.25 ms** in-proc | 0.0/s | spawn-to-exit **13.8 ms** |
| Windows harness `--idle-ms 3000` (10 runs) | **0.29 ms** in-proc | **0.0/s** | |
| Linux harness `--idle-ms 0` (12 runs) | **0.08 ms** in-proc | 0.0/s | spawn-to-exit **3.1 ms** |
| Linux harness `--idle-ms 3000` (10 runs) | **0.08 ms** in-proc | **0.0/s** | |

**Multi-session PSS** (Linux, idle TUI, 5 s settle, 3 runs, median):
**13.6 MB** (1) / **41.9 MB** (10) / **~3.1 MB** per added session. This is
the first run since the harness was fixed to measure a real TUI (see
[Multi-session PSS](#multi-session-pss)). The 5 s settle samples after the
TUI finished loading, so it is not comparable to the 2 s rows below it.

**Resumed long session** (3000 messages, Linux, 3 runs, median): PSS
**34.7 MB** both right after the first paint and after 75 s idle, against
76.0 MB / 35.0 MB on 2026-10-15. The open figure now matches the idle one.

### Re-measure and startup fixes, 2026-11-07 (Windows AMD64, release, HEAD `334b5ae`)

Same machine (AMD Ryzen 7 3800X), Windows 11 Pro 10.0.26300, release,
`--features bundled-sqlite`. Linux was not re-measured.

The first run found `--version` at **17 ms** against 12.9 ms on 2026-10-16,
and the binary at **28.8 MB** against 18.5 MB. The size is the Windows-only
`embedded-shell` default (bundled bash + coreutils); a build without it is
20.3 MB but starts no faster (16.6 vs 15.8–17.8 ms, interleaved), so the
size did not cost startup. An empty Rust `main` starts in **9.6 ms** on this
host, so whycodes spent about 7 ms before printing one line. Three causes:

1. **System DLLs loaded at process start.** `user32`, `shell32`, `combase`,
   `oleaut32`, `ws2_32`, `bcrypt`, `userenv` and `advapi32` cost ~6 ms
   whether used or not: the empty `main` linked against the same eight DLLs
   starts in 15.9 ms. They are now `/DELAYLOAD`ed (`crates/cli/build.rs`,
   MSVC only) and load on first call.
2. **clap built possible-value lists on every parse** (~8 ms). clap asks
   each argument's value parser for its values while it decides whether long
   help exists, and the `--provider` / `--model` / `--resume` / session-id
   parsers read `config.toml` and opened the session database to answer.
   They now set `hide_possible_values`; shell completion reads the parsers
   directly and its scripts are byte-identical. `--help` no longer prints
   the model list or local session ids.
3. **Legacy install migration resolved known folders on every load**
   (~9 ms, once (1) deferred the DLLs it needs). `Config::load` asked
   Windows for the pre-0.7 `ProjectDirs` paths before checking whether
   `~/.whycodes` already holds a config, which it does on every settled
   install. The check now comes first.

Before and after, same boot, interleaved, 40 runs each (median):

| Case | Before | After | Change |
|---|---|---|---|
| `--version` | 17.5 ms | **10.5 ms** | −40% |
| `--help` | 26.1 ms | **10.8 ms** | −58% |
| `config show` | 42.2 ms | **23.2 ms** | −45% |
| `session list` | 44.1 ms | **25.8 ms** | −41% |
| `stats` | 40.1 ms | **24.6 ms** | −39% |

| Peak RSS (5 runs, median) | Before | After |
|---|---|---|
| `--version` | 8.4 MB | **4.6 MB** |
| `config show` | 14.2 MB | **7.6 MB** |
| `session list` | 14.4 MB | **8.6 MB** |

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs) | **0.35 ms** in-proc | 0.0/s | spawn-to-exit **12.5 ms** (was 20.0 ms before the fixes) |
| Harness `--idle-ms 3000` (10 runs) | **0.35 ms** in-proc | **0.0/s** | |

`--version` is now within 1 ms of an empty Rust executable on this host.

### macOS, 2026-11-07 (Apple M2, release v0.6.35)

MacBook Air, Apple M2 (8 cores, 8 GB), macOS 26.5.2. This is the released
`aarch64-apple-darwin` binary from GitHub, not a local build. Multi-session
PSS needs Linux `/proc` and was skipped.

| Case | Median | p95 | Peak RSS median |
|---|---|---|---|
| `--version` | **4.0 ms** | 4.8 ms | **0.8 MB** |
| `--help` | **4.2 ms** | 4.9 ms | — |
| `config show` | **5.4 ms** | 5.7 ms | **8.8 MB** |
| `session list` | — | — | **7.8 MB** |

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness `--idle-ms 0` (12 runs, pty) | **0.04 ms** in-proc | 0.0/s | spawn-to-exit **4.8 ms** |
| Harness `--idle-ms 3000` (10 runs) | **0.18 ms** in-proc | **0.0/s** | |

The Windows start-up fixes of this release target DLL loading, which macOS
does not have. The clap fix shows here as well: on the same Mac, v0.6.33 to
v0.6.34 took `--help` from 4.6 to 4.0 ms and `config show` from 5.4 to 5.0 ms.

### macOS start-up without CoreFoundation, 2026-11-07 (Apple M2)

On the same Mac, an empty Rust `main` starts in 2.08 ms, and v0.6.35's
`--version` took 3.74 ms. `otool -L` lists only three libraries: libSystem,
libiconv and CoreFoundation. Built into an empty `main` one at a time,
CoreFoundation alone added 0.9 ms and libiconv 0.03 ms. dyld loads a linked
framework at launch whether or not the program calls it.

CoreFoundation came from chrono's `clock` feature: `Local` finds the zone
through `iana-time-zone`, which asks CoreFoundation. whycodes reads local time
in two places (the Environment date and the TUI clocks). Those now go through
`whycodes_core::local_time`, which uses `localtime_r` on Unix (libSystem /
libc, already loaded) and chrono's `Local` on Windows only. The workspace
`chrono` dependency drops `clock`, so neither macOS nor Linux links
`iana-time-zone`.

Two smaller fixes followed. First, the arm64 release now targets macOS 13
(`MACOSX_DEPLOYMENT_TARGET`). From 13.0 the linker emits chained fixups,
which the kernel applies lazily as pages fault in, instead of dyld rebasing
the binary's ~29,000 pointers before `main`. Second, `-dead_strip_dylibs`
drops libiconv, which the `libc` crate links on Apple targets and nothing
calls. `otool -L` now lists libSystem only.

Interleaved, 150 runs each, median (empty `main` built for 13.0 as well):

| | v0.6.35 | after | change |
|---|---|---|---|
| empty Rust exe | 2.15 ms | — | floor |
| `--version` | 3.81 ms | **2.64 ms** | −31% |
| `--help` | 4.04 ms | **2.95 ms** | −27% |
| `config show` | 4.96 ms | **3.87 ms** | −22% |

Measured one at a time: dropping CoreFoundation gave −0.9 ms and chained fixups
−0.23 ms. The remaining 0.49 ms over the floor is the 17 MB binary itself
(page-ins of the code that runs), with no library or fix-up left to drop.

### Windows static CRT, 2026-11-09 (x86_64, release)

After #416 the eight system DLLs are delay-loaded, and `--version` sat
~0.2 ms above an empty Rust `main` (6.75 ms on this boot). What still loaded
before `main` was the dynamic C runtime: `VCRUNTIME140` plus nine
`api-ms-win-crt-*` DLLs, which the empty `main` loads too. Linking the CRT
statically (`+crt-static`, `.cargo/config.toml`, MSVC only) removes them;
the empty `main` alone drops from 6.7 to 6.3 ms.

Released v0.6.36 vs the same tree built with `+crt-static`, `--version`,
interleaved, 2 rounds of 300 runs each:

| Build | Median | p95 |
|---|---|---|
| v0.6.36 (dynamic CRT) | 6.88 ms | 7.75 ms |
| static CRT | **6.43 ms** | **7.07 ms** |

The binary grows 0.2 MB and no longer needs the VC++ redistributable.
`config show`, `session list` (bundled SQLite, now `/MT`) and the embedded
shell were smoke-tested on the static build.

Released v0.6.37 (`x86_64-pc-windows-msvc` zip from GitHub, no CRT imports
in `dumpbin /dependents`) vs installed v0.6.36, interleaved, 300 runs each,
on a busier boot: **6.96 ms** vs 7.46 ms. A second round on the same boot
gave 7.61 vs 8.07 ms. README's Windows `--version` row uses 7.0 ms; the
10.5 ms it replaced was measured on a boot where an empty `main` took 9.6 ms.

## Hot paths

Added 2026-07-31 after the process-level numbers, for the two functions that do
not run once per invocation.

`highlight_code_spans` and `parse_markdown` are called from the TUI render loop,
so their cost is paid **per frame, per visible message** — not once per
response. `assess` runs before every `bash` tool call.

Both benchmarks found a defect on their first run, which is the argument for
having them at all.

| | before | after | |
|---|---|---|---|
| `assess` on `cargo test --workspace --no-fail-fast` | 39.8 µs | 2.11 µs | 18.8× |
| `assess` on `ls -la` | 6.12 µs | 780 ns | 7.8× |
| `highlight_code_spans`, 100 lines of Rust (2026-07-31) | 5.83 ms | 92 µs | 63× |
| `highlight_code_spans`, 500 lines (2026-07-31) | 29.3 ms | 468 µs | 63× |

### Re-measure, 2026-08-04 (Linux, release)

Criterion on this machine after FxHash + **Arc closed memo** (cache hit no
longer deep-clones every span). Cold = first paint of a new body; warm =
closed-memo hit (idle/scroll frames for a finished fence).

**`highlight_code_spans`**

| Case | cold | warm |
|---|---|---|
| Rust, 10 lines | 1.54 ms | **55 ns** |
| Rust, 100 lines | 13.2 ms | **261 ns** |
| Rust, 500 lines | 51.3 ms | **1.26 µs** |
| untagged, 100 lines (warm) | — | 213 ns |

Compared with the 2026-07-31 “after memo” warm path (~84–92 µs for 100 lines),
warm is ~**300×** cheaper: the remaining cost was cloning `Vec<Vec<CodeSpan>>`
every frame, not re-highlighting. Arc clone + FxHash of the source is enough.

Cold is higher than the old combined figure because the old bench hit the memo
on every sample after the first; cold here forces a unique body each iteration
so it measures syntect only.

**`parse_markdown`**

| Case | time |
|---|---|
| typical response | 4.67 µs |
| streaming prefix 200 / 1000 / 4000 chars | 2.55 / 10.9 / 45.0 µs |

**`assess` (command-risk)**

| Case | time |
|---|---|
| safe short (`ls -la` class) | 496 ns |
| safe build (`cargo test …`) | 1.84 µs |
| caution / destructive / catastrophic | 2.15 / 2.27 / 1.23 µs |
| pipeline | 4.40 µs |

**`render_markdown` (ANSI, uncached per call)**

| Case | time |
|---|---|
| typical response | 1.29 ms |
| 200-line Rust fence | 41.5 ms |

Still paid once per response on the CLI/`--plain` path, not per TUI frame.

### Re-measure, 2026-08-13 (Linux, criterion sample-size 15–20)

Same machine as the process-level re-measure above. Warm highlight and parse
are stable; cold highlight is noisier (syntect + memo seed).

**`highlight_code_spans`**

| Case | cold | warm |
|---|---|---|
| Rust, 10 lines | ~1.8 ms | **50 ns** |
| Rust, 100 lines | ~1.9 ms | **266 ns** |
| Rust, 500 lines | (noisy) | **1.27 µs** |
| untagged, 100 lines (warm) | — | 222 ns |

**`parse_markdown`**

| Case | time |
|---|---|
| typical response | 5.7 µs |
| streaming prefix 200 / 1000 / 4000 chars | 2.7 / 10.0 / 45.1 µs |

**`assess` (command-risk)**

| Case | time |
|---|---|
| safe short (`ls -la` class) | 575 ns |
| safe build (`cargo test …`) | 2.06 µs |
| caution / destructive / catastrophic | 2.32 / 2.44 / 1.33 µs |
| pipeline | 5.08 µs |

**`render_markdown` (ANSI, uncached per call)**

| Case | time |
|---|---|
| typical response | 1.36 ms |
| 200-line Rust fence | 43.2 ms |

### Index (`whycodes-index`, 2026-08-13)

Workspace file index powers the `@`-picker and tool fast paths. Criterion
target: `cargo bench -p whycodes-index --bench scan`.

| Case | time |
|---|---|
| walk root (1 / 4 / 8 threads) | ~4.9 / 5.1 / 4.8 ms |
| query warm | **14 µs** |
| browse top | 29 µs |
| entries snapshot | 128 µs |
| 20k query_now (non-blocking) | **15 µs** |
| 20k query_settle | 15 µs |

Walk time is for the bench fixture tree, not a multi-GB monorepo.

### Re-measure, 2026-08-31 (Linux, criterion sample-size 15)

Same machine as the process-level re-measure above. Warm highlight, parse,
and index query stay in the same band; cold highlight and ANSI render are
noisier (syntect + this laptop under load).

**`highlight_code_spans`**

| Case | cold | warm |
|---|---|---|
| Rust, 10 lines | ~2.3 ms | **106 ns** |
| Rust, 100 lines | ~2.2 ms | **331 ns** |
| Rust, 500 lines | (noisy) | **1.47 µs** |
| untagged, 100 lines (warm) | — | 293 ns |

**`parse_markdown`**

| Case | time |
|---|---|
| typical response | 6.7 µs |
| streaming prefix 200 / 1000 / 4000 chars | 3.2 / 12.3 / 56.1 µs |

**`assess` (command-risk)**

| Case | time |
|---|---|
| safe short (`ls -la` class) | 583 ns |
| safe build (`cargo test …`) | 2.18 µs |
| caution / destructive / catastrophic | 2.38 / 2.61 / 1.45 µs |
| pipeline | 5.47 µs |

**`render_markdown` (ANSI, uncached per call)**

| Case | time |
|---|---|
| typical response | 1.74 ms |
| 200-line Rust fence | 57.1 ms |

**Index (`whycodes-index`)**

| Case | time |
|---|---|
| walk root (1 / 4 / 8 threads) | ~8.3 / 5.4 / 5.4 ms |
| query warm | **14 µs** |
| browse top | 33 µs |
| entries snapshot | 124 µs |
| 20k query_now (non-blocking) | **14 µs** |
| 20k query_settle | 14 µs |

### Re-measure, 2026-09-02 (Linux, criterion sample-size 15)

Same machine as the process-level re-measure above (`56f2e43`). Warm
highlight, parse, assess, and index query stay in the same band as
2026-08-31; cold highlight is still noisy (syntect + this laptop). ANSI
render of a 200-line fence is cheaper this run (43 ms vs 57 ms).

**`highlight_code_spans`**

| Case | cold | warm |
|---|---|---|
| Rust, 10 lines | ~2.0 ms | **87 ns** |
| Rust, 100 lines | ~1.9 ms | **309 ns** |
| Rust, 500 lines | (noisy) | **1.32 µs** |
| untagged, 100 lines (warm) | — | 272 ns |

**`parse_markdown`**

| Case | time |
|---|---|
| typical response | 4.4 µs |
| streaming prefix 200 / 1000 / 4000 chars | 2.3 / 7.9 / 35.2 µs |

**`assess` (command-risk)**

| Case | time |
|---|---|
| safe short (`ls -la` class) | 544 ns |
| safe build (`cargo test …`) | 2.09 µs |
| caution / destructive / catastrophic | 2.23 / 2.49 / 1.42 µs |
| pipeline | 5.29 µs |

**`render_markdown` (ANSI, uncached per call)**

| Case | time |
|---|---|
| typical response | 1.31 ms |
| 200-line Rust fence | 43.3 ms |

**Index (`whycodes-index`)**

| Case | time |
|---|---|
| walk root (1 / 4 / 8 threads) | ~5.2 / 5.1 / 5.0 ms |
| query warm | **13 µs** |
| browse top | 25 µs |
| entries snapshot | 116 µs |
| 20k query_now (non-blocking) | **13 µs** |
| 20k query_settle | 13 µs |

### Re-measure, 2026-09-11 (Windows, criterion sample-size 15)

Same machine as the process-level re-measure above (`f5686a9`). Warm
highlight is in the same nanosecond band as Linux 2026-09-02; parse and
assess are a bit slower on this Windows run. Cold highlight of 500 lines
is still noisy (syntect + memo seed). Index **walk** is the standout
Windows cost: NTFS + antivirus on a ~2k-file fixture is ~5× the Linux
serial walk; parallel (4 / 8 threads) recovers most of it. Query stays
in the tens of microseconds.

**`highlight_code_spans`**

| Case | cold | warm |
|---|---|---|
| Rust, 10 lines | ~2.0 ms | **83 ns** |
| Rust, 100 lines | ~1.9 ms | **248 ns** |
| Rust, 500 lines | (noisy) | **1.03 µs** |
| untagged, 100 lines (warm) | — | 215 ns |

**`parse_markdown`**

| Case | time |
|---|---|
| typical response | 7.4 µs |
| streaming prefix 200 / 1000 / 4000 chars | 3.7 / 13.7 / 53.4 µs |

**`assess` (command-risk)**

| Case | time |
|---|---|
| safe short (`ls -la` class) | 890 ns |
| safe build (`cargo test …`) | 2.63 µs |
| caution / destructive / catastrophic | 4.49 / 4.94 / 2.84 µs |
| pipeline | 9.04 µs |

**`render_markdown` (ANSI, uncached per call)**

| Case | time |
|---|---|
| typical response | 1.26 ms |
| 200-line Rust fence | 40.9 ms |

**Index (`whycodes-index`)**

| Case | time |
|---|---|
| walk root (1 / 4 / 8 threads) | ~24.0 / 10.0 / 8.5 ms |
| query warm | **18 µs** |
| browse top | 46 µs |
| entries snapshot | 128 µs |
| 20k query_now (non-blocking) | **17 µs** |
| 20k query_settle | 17 µs |

**The tokeniser allocated per character.** `match_operator` collected each of
its fifteen candidate operators into a `Vec<char>` at every character position,
so cost scaled with input length times candidate count. The measured ratio
between the two commands matched their character-count ratio exactly, which is
what pointed at it. Fixed by comparing char by char.

**Highlighting ran every frame.** 5.8 ms for a 100-line Rust block, against
17 µs for the same text untagged — syntect is roughly 350× the cost of not
highlighting, and the TUI was paying it on every redraw. A visible 500-line
block would have cost 29 ms per frame. Fixed with a bounded memo on
`(code, language)`; the block is identical between frames, so it is computed
once.

The ANSI path (`render_markdown`, used by `--plain` and the CLI) still
highlights uncached at ~3.8 ms for a typical response. That one runs once per
response rather than once per frame, so it is left alone.

### Re-measure, 2026-11-07 (Windows, criterion sample-size 15)

Same machine as 2026-09-11, HEAD `334b5ae`. Run each bench target by name
(`cargo bench -p whycodes-format --bench render -- --sample-size 15`): the
crate's libtest harness rejects criterion flags when the target is not named.

| Case | 2026-09-11 | 2026-11-07 |
|---|---|---|
| `parse_markdown` typical | 7.4 µs | **6.1 µs** |
| `parse_markdown` streaming 200 / 1000 / 4000 | 3.7 / 13.7 / 53.4 µs | **3.0 / 11.9 / 40.3 µs** |
| highlight warm Rust 10 / 100 / 500 | 83 ns / 248 ns / 1.03 µs | **58 ns / 224 ns / 1.00 µs** |
| highlight warm untagged 100 | 215 ns | **194 ns** |
| `render_markdown` ANSI typical | 1.26 ms | **558 µs** |
| `render_markdown` ANSI 200-line Rust | 40.9 ms | **14.2 ms** |
| `assess` safe short | 890 ns | 1.92 µs |
| `assess` safe build | 2.63 µs | 3.19 µs |
| `assess` caution / destructive / catastrophic | 4.49 / 4.94 / 2.84 µs | 4.82 / 4.97 / 3.61 µs |
| `assess` pipeline | 9.04 µs | 9.49 µs |
| `assess` typical 200 chars / assignment + heredoc | — | 23.8 / 19.4 µs |
| `assess_chain` 1 / 10 / 50 segments | — | 8.6 / 73 / 378 µs |
| index walk 1 / 4 / 8 threads | 24.0 / 10.0 / 8.5 ms | **21.0 / 9.5 / 7.7 ms** |
| index query warm / browse top / snapshot | 18 / 46 / 128 µs | **15 / 44 / 116 µs** |
| index 20k query_now / settle | 17 / 17 µs | **16 / 15 µs** |

Cold highlight (0.7 ms for 10 lines, 3.1 ms for 100, 3.8 ms for 500) stays
too noisy to compare. The only slower rows are `assess` on short commands:
the in-crate shell parser (#294) builds variants, substitution bodies and
here-document scripts for every line, about 1 µs of fixed cost. It runs
once per `bash` call, ahead of a process spawn of ~10 ms, and the 200-char
case is 40× under its 1 ms budget, so it is left as is.

### Re-measure, 2026-12-10: `assess` after the stricter risk rules

Same Windows machine, default criterion settings, `cargo bench -p
whycodes-command-risk`. Between v0.6.41 and this run the gate learned to
follow `cd`, to read commands handed to PowerShell and `cmd`, to look
through more wrappers, and to check writes to account and system
configuration (#566, #576 to #584). #585 then took the allocations those
rules added off the common path.

| Case | v0.6.41 | before #585 | after #585 |
|---|---|---|---|
| safe short (`ls -la`) | 2.21 µs | 2.80 µs | **1.93 µs** |
| safe build (`cargo test …`) | 3.18 µs | 3.62 µs | 3.60 µs |
| caution / destructive / catastrophic | 4.49 / 5.13 / 3.57 µs | 5.05 / 5.65 / 3.85 µs | 5.12 / **4.77** / 3.58 µs |
| pipeline with a redirect | 8.96 µs | 12.2 µs | 10.1 µs |
| typical 200 chars (starts with `cd`) | 17.8 µs | 28.7 µs | 24.7 µs |
| assignment + heredoc | 15.3 µs | 20.7 µs | 16.3 µs |
| `assess_chain` 1 / 10 / 50 segments | 6.06 / 57.4 / 284 µs | 7.32 / 67.0 / 350 µs | 6.48 / 59.8 / 301 µs |

Short commands are back at or under v0.6.41. The 200-character case stays
about 40% above it: it starts with `cd`, so every later segment that names
a path, redirects or runs `git` is now read from the new directory. That
is the work the rule exists to do, and the case is 40× under the 1 ms
budget its benchmark states.

The same session, release build on Windows (`scripts/bench_startup.py
--runs 20`): `--version` 7.8 ms median / 9.5 ms p95, `--help` 8.3 ms,
`config show` 19.9 ms. The binary is 29.70 MB against 30.11 MB for
v0.6.41 built on the same machine: the stricter rules cost no size, and
dropping four unused dependencies (#571) gave 0.4 MB back.

## Time to first frame, and idle redraws

Added 2026-07-31. These are the two numbers a process-level benchmark cannot
reach: timing a process that has exited says nothing about when it drew, and a
loop that repaints an unchanged screen is invisible without a counter.

```bash
python scripts/bench_first_frame.py --runs 12 --idle-ms 0      # first frame
python scripts/bench_first_frame.py --runs 10 --idle-ms 3000   # idle redraws
```

The binary reports on itself when `WHYCODES_BENCH` is set — see
`crates/tui/src/bench.rs`. It is inert otherwise: two atomic loads per frame.
The harness allocates a pty on Unix; Windows has no stdlib ConPTY, so the child
inherits the console and the screen flickers briefly during a run.

| | median | min | max |
|---|---|---|---|
| First frame, from the first statement of `main` | **4.74 ms** | 4.29 ms | 4.98 ms |
| Spawn to exit, `--idle-ms 0` | 27.4 ms | 26.5 ms | 28.8 ms |
| Idle redraws per second | **1.96** | 1.95 | 1.97 |

### Update, 2026-08-04 — dirty-draw + context economy

After this work the event loop only paints when `needs_redraw` is set, the agent is busy (spinner),
or a toast is live. Idle sessions with no input should report **~0 draws/s**
after the first frame (re-measure with
`python scripts/bench_first_frame.py --runs 10 --idle-ms 3000`). The previous
~2/s figure came from repainting on every 500 ms poll timeout.

### Re-measure, 2026-08-13 — harness vs real terminal

**Do not quote the bare-pty harness as TTFF.** On this machine
`scripts/bench_first_frame.py` allocates a pty that reports **0×0** size.
`crossterm` then runs a keyboard-enhancement capability query that times out
at ~**2.0 s** before the first draw. Logs show a fixed
`tui.starting` → `tui.size_fallback` → `tui.first_frame` gap of ~2000 ms and
`first_frame` area `0×0`. That is an artifact of the harness PTY, not the
interactive path.

| Source | First frame | Idle draws/s | Notes |
|---|---|---|---|
| Harness (`bench_first_frame.py`, empty project) | **~2049 ms** median | **~16.6/s** over 3 s | 0×0 PTY + enhancement timeout; idle poll falls to 40 ms / 16 ms when `file_suggest` is active |
| Real terminal (unified.jsonl, e.g. 2026-08-12 41×167) | **~15–20 ms** `tui.starting`→`tui.first_frame` | expected ~0 when fully idle | authentic user path |

So the 2026-07-31 **~4.7 ms** in-proc number is the right *shape* for a
working terminal (process already past config, first paint); the 2026-08-13
harness row is only useful as a regression detector for “did the PTY path get
worse?” and must be labelled as such.

Idle ~16.6/s under the harness is also not the dirty-draw regression story:
with a zero-size / capability-probing PTY the loop stays on the short poll
path more often. On a real idle session the 2026-08-04 dirty-draw design still
targets **~0 draws/s** after the first frame.

**2026-08-26:** the harness now sets `TIOCSWINSZ` to 80×24 and the TUI skips
the keyboard-enhancement CSI query on bench / 0×0 PTYs. Harness TTFF is
**~18 ms** (was ~2 s). Quote that number; the 08-13 ~2 s row is historical.

Also landed in the same pass:

- **Token-budget compact** — drops oldest messages until under `¾ · max_tokens`
  (heuristic chars/4), keeps ≥4 tail messages, caps tool bodies at 32 768 chars.
- **Layout height cache** — scroll/selection reuses per-message row counts
  instead of full `render_message` for every bubble.
- **Stream delta coalesce** — consecutive `TextDelta` / `ThinkingDelta` events
  in one channel drain become a single append.

The two timings decompose the wait. Inside the process, config loading through
to a painted screen is 4.7 ms. Externally the same run takes 27.4 ms, so
roughly 22 ms is process creation, dynamic linking and teardown — cost a user
pays that the process cannot see. That figure cross-checks against `--version`
at 23.8 ms, which does nothing but start, parse and exit.

**Idle redraws were 21.4 per second.** The loop draws once per iteration and
polled for input with a fixed 40 ms timeout, so with nobody typing it repainted
an unchanged screen twenty-one times a second. The timeout is now 500 ms when
nothing is live, and stays at 40 ms while the agent is streaming or a toast is
counting down — the things that do not arrive as terminal events and so need
the loop to come round. Input latency is unaffected either way, because `poll`
returns the moment a key arrives.

That took idle redraws from 21.44/s to 1.96/s, a 91% reduction, with first-frame
time unchanged at 4.74 ms.

Zero is still the right target and this is not zero. Reaching it means only
drawing when something changed, which means tracking invalidation across every
state mutation — and a missed one leaves a stale screen, which is a worse
failure than a wasted repaint. The timeout change gets most of the benefit
without that risk.

## Streaming frame cost (2026-10-12)

`stream_frame_bench` paints the whole TUI after every 48-byte batch of a
50 KB markdown reply (60 sections of prose, lists and 12-line Rust fences),
on top of 20 finished exchanges, into a 120×40 `TestBackend`. It covers what
the first-frame harness cannot: the cost of a frame while a long reply grows.

```bash
cargo test -p whycodes-tui --release --lib stream_frame_bench -- --ignored --nocapture
```

Windows AMD64, release. Mean per frame, by quarter of the reply:

| | Q1 | Q2 | Q3 | Q4 | idle frame after the turn |
|---|---|---|---|---|---|
| before | 50.9 ms | 131.6 ms | 212.0 ms | 291.2 ms | 11.7 ms |
| after | 1.18 ms | 1.01 ms | 0.89 ms | 0.78 ms | 0.28 ms |

Before, the frame cost grew with the reply, and by the end one frame took
seven poll intervals. The scrollbar layout measures each message at two widths
per frame, and every cache held only one, so each width evicted the other (see
`docs/knowhow.md`, "Streaming frames grew with reply length"). The loop
changes that ship with it are not in the table, because a `TestBackend`
cannot see them: busy turns now paint only when dirty, not every 40 ms
iteration, and tokens are drained before the draw instead of after.

## Multi-session PSS

Taken 2026-08-04 on Linux x86_64, release profile. Idle TUI sessions (no
provider key, no user input), 2 s settle after spawn, 3 runs, median:

| Sessions | Median PSS | Notes |
|---|---|---|
| 1 | **4.1 MB** | one idle TUI |
| 10 | **16.8 MB** | ten concurrent idle TUIs |
| per added session | **~1.4 MB** | (10 − 1) / 9 |

**2026-08-13 re-measure** (same method, 5 runs, after workspace index + later
TUI chrome): **6.7 MB** (1) / **26.5 MB** (10) / **~2.2 MB** per added
session.

**2026-08-17 re-measure** (HEAD `cd4961f`, 5 runs, 2 s settle): **11.8 MB**
(1) / **33.0 MB** (10) / **~2.4 MB** per added session. See the process-level
table above.

From 2026-09-11 to 2026-10-16 this harness measured the wrong thing: it set
`WHYCODES_BENCH`, which since #85 makes `run` paint the first-frame splash
and stop, so the sampled process was the splash, not a TUI. No number on this
page came from that window (the Linux rows stop at 2026-09-02). The harness now launches the real TUI
and waits 5 s by default, because the TUI paints first and loads the rest
(session store, memory, plugins, index) over the next few seconds.

Method: N live interactive processes, PSS
from `smaps_rollup`, not RSS. These are idle sessions (prompt drawn, no
agent turn), so they are a lower bound on a working multi-session desk — a
turn with tool output will cost more private memory per session.

Reproduce:

```bash
cargo build --release -p whycodes-cli
python scripts/bench_memory.py --skip-cli --sessions 1 10 --runs 3
```

These numbers are the measured side of memory. The bounds that decide how far a
long session can grow past them (cache entries, retained output, live sessions)
are recorded in [`scripts/memory_budget.json`](../scripts/memory_budget.json) and
checked on every PR by `check_memory_budget.py` ([budgets.md](budgets.md#memory)).
A PR that raises one of those bounds should re-run this table.

## Resumed long session (2026-10-15)

An idle, empty TUI says little about a working one. `bench_resume_memory.py`
imports a synthetic transcript (user/assistant pairs, each answer with prose
and a fenced block in one of 16 languages), resumes it in the TUI under a
120×40 PTY, and samples PSS and `RssAnon` after the first paint (8 s) and
after 75 s idle. No provider key or network.

Linux x86_64 (WSL2), release builds, 3 runs, median.

300 messages (196 KiB):

| Build | PSS open | RssAnon open |
|---|---:|---:|
| before (`89ed870`) | 171.9 MB | 158.9 MB |
| Oniguruma highlighting (#220) | 32.0 MB | 18.8 MB |
| all of #220–#224 | 31.7 MB | 18.6 MB |

3000 messages (1.9 MiB):

| Build | PSS open | PSS idle | RssAnon idle |
|---|---:|---:|---:|
| before (`89ed870`) | 216.4 MB | 216.6 MB | 203.7 MB |
| Oniguruma highlighting (#220) | 76.5 MB | 75.8 MB | 63.7 MB |
| all of #220–#224 | 76.0 MB | **35.0 MB** | **22.5 MB** |
| 2026-10-16 (`9a756f2`) | **34.7 MB** | **34.7 MB** | **22.4 MB** |

- fancy-regex grammars compiled for 16 languages were most of the "before"
  figure, and they were live memory, so no trim could return them.
- In the long session, rendered lines of every message were the next largest
  item. #222 drops them away from the viewport, and #224's idle trim gives
  the freed pages back, which is why that gain shows only in the idle column.

Reproduce:

```bash
cargo build --release -p whycodes-cli
python scripts/bench_resume_memory.py --binary target/release/whycodes --turns 1500
```

## What is deliberately not measured yet

Being explicit, because a benchmark page that quietly omits things reads as
though it covered them.

- **Memory during a turn.** A resumed long transcript is measured above
  (`bench_resume_memory.py`), but a live turn with streaming and tool output
  is not (it would need a provider key or a scripted provider).

## Context tokens per session (2026-11-07)

`scripts/bench_tokens.py` runs one fixed session against the repository. In
turn 1 it reads a large file (`session.rs`, returned as an outline) and a small
one, greps, writes a 60-line file, and runs a failing test that prints 4,000
lines. In turn 2 it reads and greps again. A local mock plays the model and
records every request. For each request the script counts the input and the
part that repeats the previous request byte for byte from the start, which is
what a provider prompt cache can serve. `uncached` is what has to be processed
again, the figure behind cost and latency.

v0.6.33 against v0.6.34 (the token-efficiency PRs #418–#428), Windows, o200k:

| Request | v0.6.33 total | v0.6.33 uncached | v0.6.34 total | v0.6.34 uncached |
|---|---|---|---|---|
| 1 prompt | 8,471 | 8,471 | 8,319 | 8,319 |
| 2 after large read | 13,217 | 4,746 | 12,651 | 4,332 |
| 3 after small read | 14,145 | 928 | 13,473 | 822 |
| 4 after grep | 14,895 | 750 | 14,223 | 750 |
| 5 after write | 17,785 | 2,890 | 15,906 | 1,683 |
| 6 after failing test | 58,161 | 40,376 | 29,437 | 13,531 |
| 7 turn 1 answer → turn 2 | 58,971 | 810 | 29,975 | 538 |
| 8 turn 2 after read | 60,290 | **47,018** | 31,733 | **1,758** |
| 9 turn 2 after grep | 59,893 | 46,367 | 31,336 | 17,803 |
| **Session** | **305,828** | **152,356** | **187,053 (−39%)** | **49,536 (−67%)** |

Where it comes from:

- **Request 1:** the build prompt no longer repeats the tool descriptions or the
  Environment section (#421).
- **Requests 2–3:** read lines lost their column padding (#424).
- **Request 5:** `write` no longer echoes the file back (#422).
- **Request 6:** a failed command's output was in context twice: once capped,
  and once uncapped in a recovery note. It is now once, with head and tail kept
  so the `failures:` line survives (#418).
- **Request 8:** in v0.6.33 the turn-1 prompt was re-sent without its recall
  and intent suffix, so the cached prefix ended right after the tools and
  system prompt. Now the suffix stays pinned to that prompt (#419).

Request 9 missed the cache from the first tool result onward. Spill and prune
had just shrunk old results in place (#420 keeps unseen ones whole). That was
the price of a smaller context, but the passes ran every step and shrank one
result at a time, so a long session paid that miss again and again.

A longer capture settled it: six turns, 25 requests, each extra turn reading
two more modules and grepping. Cost is in base-rate units with prompt-cache
pricing (cache read 0.1×, write 1.25×). "Never" replays the v0.6.34 requests
with every shrunk result swapped back to its full text:

| Shrinking old results | Total input | Uncached | Cache misses | Cost with cache | Last request |
|---|---|---|---|---|---|
| v0.6.33 | 1,120,750 | 287,390 | 14 | 442,574 | 51,902 |
| v0.6.34, every step | 586,193 | 98,900 | 8 | 172,354 | 26,747 |
| never | 828,982 | 48,811 | 0 | 139,031 | 48,811 |
| **in batches of ≥ 16 KiB** | 610,840 | 62,463 | 2 | **132,916** | 29,609 |

Shrinking every step kept the context smallest, but with a prompt cache it cost
more than never shrinking. Never shrinking is the most expensive without a
cache and lets the context grow without bound. Batching sits close to the best
of both: spill and prune now run only once they can free at least
`SHRINK_BATCH_CHARS` (16 KiB, `Session::old_tool_results_due`). Thresholds of
4–64 KiB were replayed on the same requests first: 16 KiB gave the lowest
cache cost for a small rise in total input. On the two-turn script above, it
cuts uncached tokens a further 35% (49,657 → 32,401) for 2% more input.

The threshold was then checked on two more workloads, captured the same way
(each "every step" row is v0.6.34, each replay row uses the same requests, and
"actual" is a v0.6.35 build), to rule out tuning to one session:

| Workload | Policy | Total input | Uncached | Misses | Cost with cache | Last request |
|---|---|---|---|---|---|---|
| bash-heavy, 7 turns (1,500- and 600-line command output) | every step | 1,103,531 | 411,789 | 11 | 583,910 | 47,234 |
| | **≥ 16 KiB (actual)** | 1,128,605 | 301,537 | 6 | **459,628** | 47,241 |
| | never | 2,463,561 | 162,724 | 0 | 433,489 | 162,724 |
| small reads, 8 turns (files under 2 KiB) | every step | 565,486 | 99,642 | 13 | 171,137 | 20,946 |
| | **≥ 16 KiB (actual)** | 616,708 | 62,140 | 3 | **133,132** | 23,334 |
| | ≥ 32 KiB (replay) | 716,464 | 61,211 | 2 | 142,039 | 20,946 |
| | never | 901,227 | 45,107 | 0 | 141,996 | 45,107 |

16 KiB cuts cache cost 21–23% against shrinking every step on all three
workloads. It is the cheapest policy on the small-read session and within 5%
of the cheapest on the other two. The only cheaper alternative, never
shrinking the bash-heavy session, ends with a 163k-token request, which would
trigger compaction long before. The actual builds match the replays to 0.1%.

Reproduced on macOS 26.5 (Apple M2, release builds of v0.6.33, v0.6.34 and
this change): two-turn uncached 151,711 → 49,723 → 32,418; six-turn cache
misses 14 → 8 → 2 and cost with cache 441,571 → 172,007 → 132,675, within
0.5% of the Windows figures. Start-up on the same Mac: `--version` 3.8 ms,
`--help` 4.6 → 4.0 ms, `config show` 5.4 → 5.0 ms (v0.6.33 → v0.6.34).

**Old results stay whole while the context has room (2026-12-27).** Replays
cannot show what a model does after its context was cut: it reads the file
again. On real refactoring tasks 49% of the tool output was text the model had
already seen more than four tool calls earlier. Spill and prune now wait until
the conversation passes half of what it may grow to (75k tokens by default).

Measured on 11 SWE-Bench-ProMax v2 tasks (six languages, DeepSeek V4.1 Flash,
high effort, 60-minute limit, no internet in the container), both builds on the
same day, six of the tasks twice: 17 pairs.

| | Before | After | Change |
|---|---|---|---|
| Tasks passed | 5 | 5 (the same) | none |
| Tool output already seen | 49% | 43% | |
| Tool calls | 5,127 | 3,801 | −26% |
| Steps | 2,333 | 1,950 | −16% |
| Uncached input | 15.4M | 11.8M | −23% |
| Cached input | 189.1M | 163.8M | −13% |
| Cost of input, cache read at 0.1× | 34.3M | 28.2M | −18% |

Per task the input cost falls 23% (two standard errors: 12% to 32%). Single runs
vary a lot: 13 of 17 pairs got cheaper, and the worst read 32% more, then 1%
less in the second round. Run time fell 12% in the first round and 4% in the
second, so no speed claim. The pass rate did not change.

**Shrinking at three quarters instead of half (2026-12-28).** With the half-way
rule, 28% of the tool output on the same tasks was still text the model read
again after a shrink pass had cut it; only 3% repeated a result that was whole
in the context. Spill and prune now wait for 3/4 of what the conversation may
grow to (112k tokens by default), and the harder shake for 7/8. Same 11 tasks,
model and limits as above, both builds side by side, every task twice: 22 pairs.

| | At half | At 3/4 | Change |
|---|---|---|---|
| Tasks passed | 6 | 9 | +3 |
| Tool output read again after a cut | 30% | 26% | |
| Tool calls | 5,519 | 4,005 | −27% |
| Steps | 2,748 | 2,256 | −18% |
| Uncached input | 18.3M | 13.7M | −25% |
| Cached input | 243.2M | 221.3M | −9% |
| Cost of input, cache read at 0.1× | 42.6M | 35.9M | −16% |
| Run time | 16.5 h | 14.7 h | −11% |

Per task the input cost falls 16% (two standard errors: 3% to 28%), the
uncached part 26% (15% to 37%) and run time 12% (6% to 19%); 15 of 22 pairs got
cheaper. The gain is uneven: two tasks read more in both rounds. The first round
alone (11 pairs, −15%) did not exclude zero, so the second was added. Without a
cache discount the saving is 10% and not proven (−23% to +6%). The three extra
passes are too few for a claim about the pass rate. Shrinking even later, at
150k tokens, cost the same as 112k on six tasks: fewer uncached tokens, but a
larger context to carry in every request.

**No extra cut near the compaction threshold (2026-12-31).** From 7/8 of the
threshold on, every step also cut old results from 2,048 to 512 characters.
The pass had no batch rule, so it missed the cache on most steps up there, and
the compaction it was meant to put off came anyway. Replaying 33 recorded runs
of the same 11 tasks through the session code, once as single tasks and once
joined to sessions of three tasks (cache read at 0.1×, same model behaviour,
summary calls included):

| Sessions that reached 7/8 | Input cost without the cut | Compactions |
|---|---|---|
| single tasks (5) | −7.0% (−8.7% to −4.9%) | 2 → 3 of all 33 |
| three tasks in one session (10) | −5.4% (−13.0% to −1.9%) | 11 → 12 in nine sessions |

All 15 got cheaper; shorter sessions never reached the cut. It was removed.
This is a replay with the model's behaviour held fixed. A live run of nine of
the tasks, threshold at 60k, passed the same two tasks with and without the
cut; the cost difference (−3%, two standard errors −17% to +14%) proves nothing
by itself.

**One path per run of search hits (2027-01-02).** `grep -n` and the search
tools repeat the path on every hit. The request copy now states it once, above
the hits, and the stored transcript keeps the full lines. Running the tool
output of 33 recorded benchmark runs through the real code:

| Recorded set (11 runs each) | Tool output tokens | Whole bill |
|---|---|---|
| default threshold, round 1 | −5.0% | −1.5% |
| default threshold, later build | −4.7% | −1.7% |
| 60k threshold | −4.9% | −2.3% |

The bill counts cached input at 0.1 and output at 5 times the input price.
1,174 of 6,164 results changed, none got longer, and every original line could
be rebuilt from the new text. It takes about 3 ms for 1.2 MB of tool output. This is a
replay: it does not show whether the model works differently.

**Similar-line collapse (2026-11-24).** Request 6's failing test prints 4,000
`test case_N ... ok` lines, and every later request carried them. Command
output now keeps the first and last line of a run of eight or more lines that
differ only in their numbers, with a `[N similar lines; only the numbers
differ]` note between; a line that breaks the shape (`FAILED`) is kept. Lines
of bare numbers are left alone. Same two-turn script, Windows, o200k:

| | Request 6 total | Request 6 uncached | Session total | Session uncached |
|---|---|---|---|---|
| before | 29,521 | 13,531 | 188,396 | 31,994 |
| after | 16,199 | 209 | **135,092 (−28%)** | **18,668 (−42%)** |

**Test modules out of the outline (2026-11-25).** Request 2 reads
`session.rs` as an outline, and most of its declarations were test names.
Declarations inside an inline `#[cfg(test)] mod … { }` are now counted in the
header (`+N in test modules, not listed`) instead of listed; the `mod` line
stays so a range read can reach them. Request 2 total 12,736 → 10,975
(uncached 4,390 → 2,629); session total 135,092 → **120,950 (−10%)**,
uncached 18,668 → 16,889.

**Waiting for a background job (2026-12-26).** In a 28-task agent benchmark
run, 6.6M of 34.1M input tokens (19%) went to steps that only polled a job:
`bg read` again and again, or `sleep 30`, which is itself moved to the
background after 20 s. The `wait` tool existed but is deferred, so the model
never saw it. `bg` now has a `wait` action (59 tokens more schema per request)
and the "moved to the background" note names it. Same task on a live model,
three runs each: run a 75-second script and write the code it prints to a file.

| | Input tokens (mean) | Range | Steps | Finished |
|---|---|---|---|---|
| v0.6.45 | 207,908 | 163,831–262,330 | 34–52 | 2 of 3 |
| `bg` `wait` | **20,000 (−90%)** | 12,547–27,708 | 5–9 | 3 of 3 |

The same data showed that the fixed part of a request (system prompt and tool
schemas, about 4.2k tokens) was 9–19% of the input on the two largest runs and
is nearly always read from the cache, so trimming it is worth much less.

**Telling the model about the time limit (2026-12-26).** Most unsolved tasks in
the same benchmark data were killed at their time limit, many before the
requested file existed. Two open-ended tasks (a 300-city tour, packing 120
items), each run killed after 100 s on a live model, six runs per cell:

| | Tour: valid file | Packing: valid file | Killed |
|---|---|---|---|
| no limit given | 0 of 6 | 3 of 6 | 6 of 12 |
| `generate --time-limit 90` | **5 of 6** | **6 of 6** | 0 of 12 |

All six packings with the limit reached the proven optimum (44 bins). One of
the five tours was valid but poor (length 163,818 against 13,015–16,005). Two
prompt rules tried first ("write a first version early", "delete build
leftovers") made no clear difference and were not added.

On real benchmark tasks the gain is not shown. Eight tasks that had timed out
before, one run each on a slow free model: 4 of 8 solved with `--time-limit
840`, 3 of 8 without. The extra one ended by itself well before the limit, and
none of the three runs that reached the limit was solved. Six tasks on a fast
model: 2 of 6 either way, with no run near its limit.

Also tried on real tasks and not added:

- One "check the request against what is on disk" note at the first stop: 8 of
  20 solved with and without it, runs 1.5 times as long.
- A note when the same file change is made for the third time: seen in 2 of 290
  runs; with it the model still went on by hand in 16 of 24 replays (21 of 24
  without).

## Token accounting reconciliation (2026-08-14)

Providers report usage; we persist those numbers (not the char/4 heuristic)
on the session and surface them in `/info`, `/cost`, and `whycodes stats`.

Live check: last raw `usage` object vs stored session usage, ≤1%.

```bash
cargo build -p whycodes-cli
python scripts/reconcile_token_usage.py --self-test
python scripts/reconcile_token_usage.py --live --whycodes target/debug/whycodes
```

`--live` needs a configured provider. It dumps raw objects via
`WHYCODES_USAGE_DUMP` and compares them to `generate --format json`. A single
no-tool turn (`-t 1`, ask agent) is the intended shape — multi-step totals
are the sum of per-step snapshots.

Recorded 2026-08-14 (OpenAI-compat stream, ask agent, one turn): provider
`prompt_tokens=1552` / `completion_tokens=12`; session stored the same
(delta 0).

In-stream fold is `Usage::absorb_stream` (`max` of snapshots), not `+=`.
Session / subagent totals across steps still `add`.

## Comparison with other tools

Not attempted, on purpose. Publishing a comparison means reproducing the other
tool's numbers fairly — same machine, same terminal, same definition of
"started" — which is a separate and much larger commitment than measuring
ourselves.

## Regression gating

Not wired into CI. First frame and idle draws are now measurable, which removes
the original blocker, but they need a terminal — and CI has none. The pty path
would work on the Linux runner; the Windows and macOS jobs would not.

A gate that runs on one of three platforms is still worth having for a
regression as large as the 21-to-2 change above, and that is the shape to build
if this is wired up: Linux only, on idle draws and first frame, with a ceiling
loose enough to survive a shared runner. Startup and RSS stay ungated — a
ceiling loose enough not to flap at a 20 ms measurement catches almost nothing,
and a gate that catches nothing reads as assurance while providing none.

## Binary size, hashing, and token heuristics (2026-08-04)

**Release profile.** Workspace `[profile.release]` now sets `strip = true`,
`lto = "thin"`, and `codegen-units = 1`. On Linux x86_64 (2026-08-04):

| Binary | Size | Notes |
|--------|------|--------|
| Before (no profile) | **23 MB** | unstripped |
| Manual `strip` only | **18 MB** | same build, symbols dropped |
| After profile + thin LTO | **15 MB** | already stripped |

Roughly **~35% smaller** than the old unstripped release, **~17%** smaller than
strip-only.

**Hashing.** Two different jobs, two different hashes:

| Use | Hash | Why |
|-----|------|-----|
| `whycodes upgrade` integrity (`SHA256SUMS`) | **SHA-256** (`sha2`) | Cryptographic; do not replace |
| Highlight / mermaid memo keys; tool & provider registries | **FxHash** (`rustc-hash`) | Trusted local keys; SipHash was paying DoS resistance every TUI frame |

Memo keys are hashed on every render of a visible code/mermaid block even when
the cache hits, so the hasher cost is on the frame budget.

**Math / token heuristics.** `chars_to_tokens_fallback` uses
`chars.div_ceil(4).max(1)` so short Unicode strings are not under-counted as
zero. Tiktoken uses the crate's process-wide BPE singletons
(`cl100k_base_singleton` / `o200k_base_singleton`) so vocab load is paid once.
`token_counter` is exported from `whycodes-llm` (it was previously orphaned).

