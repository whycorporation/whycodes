# Coverage

How line coverage is measured, what CI enforces, and the last workspace
breakdown.

## Running it

```bash
scripts/coverage.sh
```

Agents must run this **locally and green** before pushing coverage-related
changes (`AGENTS.md`). Iterating on CI logs instead is not allowed.

Same flags as the CI `Coverage (line floor)` job: the instrumented compile
cache is `${CARGO_TARGET_DIR}-llvm-cov` (or `target/llvm-cov-target`), leftover
`*.profraw` / `*.profdata` under that cache and `CARGO_TARGET_DIR` are deleted
(rlibs stay), then one `cargo llvm-cov --workspace` instrumentation, a JSON
report, and `python3 scripts/check_coverage_floors.py`.

```bash
scripts/coverage.sh --dry-run          # print the cargo/python argv
FAIL_UNDER=90 scripts/coverage.sh      # override the workspace floor
COVERAGE_FEATURES=whycodes-storage/bundled scripts/coverage.sh
REPORT_JSON=/tmp/cov.json scripts/coverage.sh
```

CI sets `COVERAGE_FEATURES=whycodes-storage/bundled,whycodes-tools/ast-tools`:
`bundled` because the self-hosted runners have no `libsqlite3-dev` (locally,
omit it if system sqlite is installed: `pkg-config sqlite3`), and `ast-tools`
so the off-by-default `ast_grep` / `ast_edit` modules count toward the
`whycodes-tools` 100% floor. Keep `ast-tools` in the local run too, or those
modules are not compiled at all.

- `--ignore-filename-regex '/usr/src/|/rustc-'` drops rustc sysroot files that
  leak into totals on Arch / system toolchains.
- Every `--skip` comes from `scripts/coverage_skips.txt`: tests that spawn
  processes, watch files or move `WHYCODES_HOME` / the cwd and flake under
  instrumentation or beside other crates' tests (`picker_flow_over_real_index`
  and `watcher_picks_up_changes` on notify timing, the SDK launch tests, the
  two TUI catalog tests that pin `WHYCODES_HOME`). On pull requests,
  `Test (linux)` runs exactly these, plus doc tests, for the crates the change
  selects (`affected_tests.py --coverage-gaps`), each test binary on its own
  with only those filters. Coverage runs every other test, so no test runs
  twice and none is left out. Add a line there, never a `--skip` in the
  script; `scripts/test_affected_tests.py` checks that each line names one
  test fn in one crate.
- The workspace 98.5% floor is checked on the JSON export (`-skip-expansions`),
  not on `llvm-cov show` (`--fail-under-lines`). `show` counts serde /
  `format!` expansions and dropped the 0.6.2 patch to 81.4%.
- Crate floors at 100% also ignore `tests.rs` so host-only branches cannot
  sink the gate (`CRATE_IGNORE` in the wrapper).
- JSON crate floors inject `-skip-expansions` via
  `scripts/llvm_cov_skip_expansions.sh` on `cargo llvm-cov report --json`
  (`export` only). Pair `LLVM_COV` with `LLVM_PROFDATA` — cargo-llvm-cov
  otherwise ignores the wrapper. `LLVM_COV_FLAGS` is stripped from the
  child llvm-cov process; rustup llvm-cov 21 also rejects the flag on
  text `show`. Without the wrapper, serde/`format!` lines inflate 100%
  floors (config 59%, protocol 78% on 0.6.1).

Needs `cargo-llvm-cov` and `llvm-tools` (`llvm-cov`, `llvm-profdata`):

- rustup clone: `rust-toolchain.toml` lists `llvm-tools-preview`. After
  `rustup show`, `rustup component list --installed` should include it.
  Then `cargo install cargo-llvm-cov --locked`. rustup's `llvm-cov` is
  **not** on `PATH` (it lives under the sysroot `lib/rustlib/<host>/bin`);
  `scripts/coverage.sh` prepends that directory.
- Distro toolchain (no rustup): point at the system binaries:

  ```bash
  export LLVM_COV=$(command -v llvm-cov)
  export LLVM_PROFDATA=$(command -v llvm-profdata)
  ```

### One crate while iterating

The workspace run takes about twenty minutes. To check the crates a change
touches first:

```bash
scripts/coverage_crate.sh whycodes-agent
scripts/coverage_crate.sh whycodes-tui whycodes-cli -- --skip slow_test
```

It prints covered/total lines per crate and the missed line numbers per
file, with the same flags as the gate (`-skip-expansions`, `tests.rs`
ignored). Three things it does for you, each of which has produced wrong
numbers by hand:

- It removes instrumented binaries left by another branch before
  measuring. cargo-llvm-cov reports every binary it finds, and one built
  from other sources maps them at its own line numbers: the total grows and
  unrelated lines (comments, struct fields) look missed.
- It retries without `--features whycodes-storage/bundled` when the crate
  set does not depend on storage (cargo rejects the feature before any test
  runs).
- It prints `json <file>: covered/total` when the JSON summary CI checks
  disagrees with the line view. That is a closure that never ran on a line
  that did, such as `.map_err(|e| …)` after an `.await`; the line view
  calls the line covered and CI does not.

A per-crate run also reports lines that only another crate's tests cover.
Run it on `main` for the same crate before blaming your change, and run
`scripts/coverage.sh` before pushing when a 100% floor is involved.

Do **not** loop `cargo llvm-cov -p <crate>` for each floor — that
re-instruments the workspace (~12×). The Python script reads one JSON
report.

[#82](https://github.com/whycorporation/whycodes/issues/82) closed with
ratchets instead of a 100% workspace gate: `tui` and `cli` keep live TTY,
OAuth, and download paths that CI cannot drive without a real terminal or
network. Move `whycodes-tui` / `whycodes-cli` to `FULL_COVER_CRATES` only
after a Linux skip-expansions run prints `covered == total` for them.

## Floors

| Gate | Floor | What it covers |
|---|---|---|
| Workspace | **98.5%** lines | Every crate (`tests.rs` ignored) |
| `function`, `schema`, `skill`, `sandbox`, `protocol`, `plugin`, `command-risk`, `storage`, `core`, `config`, `index`, `session`, `memory`, `llm`, `auth`, `agent`, `lsp`, `mcp`, `sdk`, `server`, `format`, `import`, `slop`, `tools` | **100%** lines, exact | Production files only (`tests.rs` ignored). `covered == total`; one missed line fails even though it rounds to 100.0% |
| `tui` | **97.0%** lines | Production files only |
| `cli` | **95.5%** lines | Production files only |
| `shell` | **97.0%** lines | Production files only; misses are third-party utility error paths |

Every floor is a ratchet: CI fails below it. When a run lands comfortably
above a floor, raise it — `FAIL_UNDER` default in `scripts/coverage.sh` and
`check_coverage_floors.py` for the workspace, `FLOORS` for `tui` / `cli`.

## Last measurement

Linux x86_64, 2026-11-07, CI Coverage job on the v0.6.36 push to `main`
([run 42411600518](https://github.com/whycorporation/whycodes/actions/runs/42411600518)).
Workspace **98.9%** (`99198/100252`). `tui` is **97.3%** (`26214/26955`),
`cli` is **95.7%** (`6753/7054`) and `shell` is **98.3%** (`708/720`). The
checker prints their uncovered files on every run.

`core` 100% floor covers `ErrorKind` / `TransportError` via `crates/core/src/tests.rs`
(#48). Production modules also have local `#[cfg(test)]` next to the code (`error`,
`network`, `paths`, `sandbox`, `todo`, `tool`, `types`, `panel`, `file_claims`,
`swarm_hub`, `logging`, `tokens`) so a new branch is reviewable without opening the
sibling file (#60). `config` mirrors that in `load` / `merge` / `types` / `validate`.
Swallow-budget numbers live in `scripts/swallowed_error_budget.json`, not in these
line floors.

Line coverage is the number CI gates on. Function and region rates are
informational.

### Crate breakdown

| Crate | Lines |
|---|---|
| function, schema, skill, sandbox, protocol, plugin, command-risk, storage, core, config, index | **100%** |
| session, memory, llm, auth, agent, lsp, mcp, sdk, server, format, import, slop, tools | **100%** (`tools` `11188/11188`) |
| tui | floor 97.0% (**97.3%**, `26214/26955`) |
| cli | floor 95.5% (**95.7%**, `6753/7054`) |
| shell | floor 97.0% (**98.3%**, `708/720`) |

When re-measuring, update this breakdown and the dated workspace total here,
then copy only the workspace percent into any README claim if it is mentioned.
