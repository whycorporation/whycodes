#!/usr/bin/env sh
# Line coverage of one or more crates while iterating, counted the way the
# CI `Coverage (line floor)` job counts it. The workspace run
# (scripts/coverage.sh) is still the gate; this is the fast local check.
#
# Usage:
#   scripts/coverage_crate.sh whycodes-agent
#   scripts/coverage_crate.sh whycodes-tui whycodes-cli -- --skip slow_test
#   scripts/coverage_crate.sh --help
#
# Prints, per crate, covered/total lines and the missed line numbers of each
# file. A line of `json <file>: covered/total` means the JSON summary CI
# checks disagrees with the line view: a closure that never ran on a line
# that did. Lines only another crate's tests cover show up here too, so
# compare against the same run on `main` before blaming a change.
#
# Linux, macOS or WSL. Needs cargo-llvm-cov, llvm-tools and python3.

set -eu

ROOT="$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

usage() {
    sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'
}

packages=""
names=""
while [ $# -gt 0 ]; do
    case "$1" in
        --help|-h)
            usage
            exit 0
            ;;
        --)
            shift
            break
            ;;
        -*)
            printf 'error: unknown argument: %s\n' "$1" >&2
            usage >&2
            exit 2
            ;;
        *)
            packages="$packages -p $1"
            names="$names $1"
            shift
            ;;
    esac
done
if [ -z "$packages" ]; then
    printf 'error: name at least one crate, for example whycodes-agent\n' >&2
    usage >&2
    exit 2
fi

IGNORE='/usr/src/|/rustc-|tests\.rs$'
cov_root="${CARGO_LLVM_COV_TARGET_DIR:-$ROOT/target/llvm-cov-target}"
export CARGO_LLVM_COV_TARGET_DIR="$cov_root"
mkdir -p "$cov_root"

# cargo-llvm-cov reports every instrumented binary it finds. One left by
# another branch (a test binary, or the linked `whycodes`) maps the sources
# at that branch's line numbers: totals grow and unrelated lines look
# missed. Drop traces and linked binaries; compiled dependencies stay.
find "$cov_root" \( -name '*.profraw' -o -name '*.profdata' \) -delete 2>/dev/null || true
cargo llvm-cov clean --workspace >/dev/null 2>&1 || true
if [ -d "$cov_root/debug" ]; then
    find "$cov_root/debug" -maxdepth 2 -type f -perm -u+x ! -name '*.so' ! -name '*.dylib' -delete 2>/dev/null || true
fi

log="$cov_root/coverage-crate-test.log"
run_tests() {
    # shellcheck disable=SC2086
    cargo llvm-cov $packages "$@" --no-report -- \
        --skip tests::watcher_picks_up_changes \
        --skip picker_flow_over_real_index \
        --skip git_log_status_diff_blame_and_commit_on_repo \
        $EXTRA >"$log" 2>&1
}
EXTRA="$*"
features="whycodes-storage/bundled"
case " $names " in
    *" whycodes-tools "*) features="$features,whycodes-tools/ast-tools" ;;
esac
status=0
run_tests --features "$features" || status=$?
# A crate set that does not depend on whycodes-storage rejects its feature
# before any test runs: measure it without.
if [ "$status" -ne 0 ] && ! grep -q '^running ' "$log"; then
    status=0
    run_tests || status=$?
fi
if [ "$status" -ne 0 ]; then
    grep -E '^test result|FAILED|panicked at|^error' "$log" | tail -20 >&2
    printf 'error: tests failed (full log: %s)\n' "$log" >&2
    exit "$status"
fi

# shellcheck disable=SC2086
LLVM_COV_FLAGS=-skip-expansions cargo llvm-cov report $packages --json --summary-only \
    --ignore-filename-regex "$IGNORE" >"$cov_root/coverage-crate.json" 2>/dev/null
# shellcheck disable=SC2086
LLVM_COV_FLAGS=-skip-expansions cargo llvm-cov report $packages --lcov \
    --ignore-filename-regex "$IGNORE" >"$cov_root/coverage-crate.lcov" 2>/dev/null

# shellcheck disable=SC2086
python3 - "$cov_root/coverage-crate.json" "$cov_root/coverage-crate.lcov" "$ROOT" $names <<'EOF'
import json
import sys

summary_path, lcov_path, root = sys.argv[1], sys.argv[2], sys.argv[3].rstrip("/") + "/"
crates = [name.replace("whycodes-", "") for name in sys.argv[4:]]


def relative(path):
    return path.replace("\\", "/").replace(root, "")


missed, total = {}, {}
current = None
for line in open(lcov_path, encoding="utf-8"):
    line = line.strip()
    if line.startswith("SF:"):
        current = relative(line[3:])
        missed[current], total[current] = [], 0
    elif line.startswith("DA:") and current:
        number, count = line[3:].split(",")[:2]
        total[current] += 1
        if count == "0":
            missed[current].append(int(number))

summary = {}
for entry in json.load(open(summary_path, encoding="utf-8"))["data"][0]["files"]:
    lines = entry["summary"]["lines"]
    summary[relative(entry["filename"])] = (lines["covered"], lines["count"])

for crate in crates:
    prefix = f"crates/{crate}/"
    files = sorted(f for f in total if f.startswith(prefix))
    lines = sum(total[f] for f in files)
    gone = sum(len(missed[f]) for f in files)
    share = 100 * (lines - gone) / lines if lines else 0
    print(f"{crate}: {lines - gone}/{lines} lines ({share:.2f}%)")
    for name in files:
        if missed[name]:
            print(f"  {name}: {missed[name][:40]}")
    for name, (covered, count) in sorted(summary.items()):
        if name.startswith(prefix) and covered != count and not missed.get(name):
            print(f"  json {name}: {covered}/{count}")
EOF
