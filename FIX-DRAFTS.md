# Critical and High fix drafts

Audit commit from `.audit-commit` is `75b164a`. Finding 6 was the only FAILS TODAY item in REGRESSION-TESTS.md. Findings 1–5, 7 and 8 were PARTLY, based on source checks, and fell outside the requested fix scope.

| Finding | Fix status | Application files touched | Lines changed | Risk |
|---|---|---|---|---|
| 6. Deleted session text remains searchable | DONE for the reproduced deletion defect | `crates/storage/src/db.rs` | +8 / −3 | LOW |

The shared storage deletion method now removes messages, recall chunks and the session row in one SQLite transaction. A failed statement rolls the deletion back. Matching chunks by session ID preserves other sessions in the same project. This fixes subsequent deletions. The change does not purge historical orphan rows, whose origin cannot be determined from the missing session row alone.

## Local verification

| Command | Result |
|---|---|
| `python3 scripts/test_review_regressions.py Review.test_06` | Before the fix, recall returned `['fixture']`. After the fix, the test passed against in-memory SQLite using the production SQL. |
| `python3 scripts/test_review_regressions.py -v` | 8 tests ran. Finding 6 passed. The seven PARTLY findings still produced their nine recorded assertion failures. |
| `cargo fmt --all --check` | Passed. |
| `cargo check -p whycodes-storage`, `cargo test -p whycodes-storage`, `cargo build -p whycodes-storage`, `cargo clippy -p whycodes-storage --all-targets -- -D warnings` | Each exited 101 during dependency resolution. The offline registry lacks chrono. Rust compilation, crate tests and linting remain unverified. |
| `python3 scripts/check_panic_budget.py`, `python3 scripts/check_swallowed_error_budget.py`, `python3 scripts/check_dependency_boundaries.py` | All passed. |
| `python3 scripts/check_tracked_secrets.py` | Could not enumerate tracked files because the snapshot lacks Git metadata. |

Cargo ran with the installed 1.98.1 toolchain and offline dependency resolution.
