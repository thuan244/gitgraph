#!/usr/bin/env bash
# Refreshing the graph must not cost memory.
#
# A reference cycle between a list item and a gesture on its own child once made
# every refresh leak the rows on screen: about 7 MB a time, so an afternoon of
# work ended with a gigabyte resident. Nothing in the test suite could see it,
# because it only appears with a real widget tree in front of a display.
#
# Usage: scripts/leak-check.sh [repository] [reloads] [budget-kb-per-reload]
set -euo pipefail
cd "$(dirname "$0")/.."

repo=${1:-$PWD}
rounds=${2:-150}
budget=${3:-60}

cargo build --release -p gg-app --features memprobe

log=$(mktemp)
trap 'rm -f "$log"' EXIT
NWGG_SOAK="reload:$rounds" ./target/release/nw-git-graph "$repo" >"$log" 2>&1

python3 - "$log" "$rounds" "$budget" <<'PY'
import re, sys

log, rounds, budget = sys.argv[1], int(sys.argv[2]), float(sys.argv[3])
lines = [l for l in open(log) if l.startswith("memprobe")]
if not lines:
    sys.exit("no memprobe output: was the binary built with --features memprobe?")

def field(line, key):
    return float(re.search(key + r"=([\d.]+)", line).group(1))

first = next(l for l in lines if "baseline" in l)
last = next(l for l in lines if re.search(r"\bend\b", l) and "trim" not in l)
grew = (field(last, "glibc_inuse") - field(first, "glibc_inuse")) * 1024 / rounds
rust = (field(last, "rust_live") - field(first, "rust_live")) * 1024 / rounds

print(f"{rounds} reloads: {grew:.0f} KB/reload allocator, {rust:.1f} KB/reload rust, "
      f"budget {budget:.0f} KB")
if grew > budget:
    sys.exit(f"FAIL: {grew:.0f} KB/reload exceeds the {budget:.0f} KB budget")
print("PASS")
PY
