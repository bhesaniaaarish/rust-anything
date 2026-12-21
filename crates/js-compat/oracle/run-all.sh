#!/bin/bash
# Every generator of the published run, in order:
#   MASKITO=<checkout> oracle/run-all.sh <out dir> [oracle binary]
# Writes one summary line per generator to <out dir>/summary.jsonl and the cases that differ to
# <out dir>/<name>.dis.jsonl. The oracle binary defaults to target/release/examples/oracle.
set -u
if [ $# -lt 1 ] || [ ! -d "$1" ]; then echo "usage: MASKITO=<checkout> oracle/run-all.sh <existing out dir> [oracle binary]" >&2; exit 2; fi
: "${MASKITO:?set MASKITO to a Maskito checkout with node_modules}"
OUT=$(cd "$1" && pwd)
if [ $# -ge 2 ]; then JSRE_ORACLE=$(cd "$(dirname "$2")" && pwd)/$(basename "$2"); export JSRE_ORACLE; fi
cd "$(dirname "$0")/.." || exit 1
: > "$OUT/summary.jsonl"
run() { # name, generator args...
  local name=$1; shift
  node oracle/gen.js "$@" > "$OUT/$name.jsonl" || { echo "{\"file\":\"$name\",\"gen_failed\":true}" >> "$OUT/summary.jsonl"; return; }
  node oracle/diff.js "$OUT/$name.jsonl" --out "$OUT/$name.dis.jsonl" --chunk 1000 --jobs 3 2>/dev/null >> "$OUT/summary.jsonl"
  rm -f "$OUT/$name.jsonl"
}
run fixed fixed
run maskito maskito
for seed in $(seq 1 15); do run "r$seed" random 20000 "$seed"; done
for seed in $(seq 1 12); do run "d$seed" dense 20000 "$seed"; done
for seed in 1 2; do run "s$seed" str 50000 "$seed"; done
for seed in 1 2; do run "c$seed" classes 3000 "$seed"; done
for seed in 1 2 3; do run "u$seed" unicode 20000 "$seed"; done
for seed in 1 2 3; do run "ud$seed" udense 20000 "$seed"; done
echo done >> "$OUT/summary.jsonl"
