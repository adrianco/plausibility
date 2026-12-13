#!/usr/bin/env bash
# End-to-end check of the hot/cold interface over gRPC (ADR 8):
#
#   scripts/cold-grpc-e2e.sh [SCENARIO [FLAG]]     (default single-zeroed ZEROED)
#
# 1. the simulator writes SCENARIO (seed 1): input.jsonl, truth.jsonl and the
#    OTLP/JSON the Collector would receive;
# 2. the in-process loop (plausibility-cold run) gives the reference: how
#    many output records carry FLAG with the cold path in the loop;
# 3. plausibility-cold-grpc (feature grpc) starts with truth.jsonl, shifted by
#    the simulator's epoch to the Collector's Unix-time stream;
# 4. the Go processor test TestColdGRPCEndToEnd replays the OTLP through the
#    processor in exact replay mode with cold.endpoint set, and asserts FLAG
#    reaches the hot path's verdicts with no failed calls or rejected tables.
# Needs cargo and go only (no Docker, no protoc).
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
sc=${1:-single-zeroed}
flag=${2:-ZEROED}
work=${CHECK_DIR:-$(mktemp -d)}
mkdir -p "$work"
echo "work directory: $work"
EPOCH=1796860800000000000 # simulator DEFAULT_EPOCH_UNIX_NS

(cd "$repo" && cargo build -q --release -p plausibility-sim -p plausibility-memory --bins &&
  cargo build -q --release -p plausibility-memory --features grpc --bin plausibility-cold-grpc)
bin="$repo/target/release"
d="$work/$sc"
"$bin/plausibility-sim" run --scenario "$repo/scenarios/$sc.toml" --seed 1 --out "$d" --otlp-file "$d/otlp.jsonl" >"$d.sim.log"
"$bin/plausibility-cold" run --input "$d/input.jsonl" --truth "$d/truth.jsonl" --out "$d/inproc" >"$d.inproc.log" 2>&1
bit=$(python3 -c "import sys; names=['missing','zeroed','overflow','corrupt','out_of_order','too_rapid','infrequent','delayed','coordination','degradation','unchecked','summarised']; print(1<<names.index(sys.argv[1].lower()))" "$flag")
ref=$(python3 -c "import json,sys; print(sum(1 for l in open(sys.argv[1]) if json.loads(l)['verdict']['flags'] & int(sys.argv[2])))" "$d/inproc/output.jsonl" "$bit")
echo "in-process reference: $ref output records with $flag"

port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
"$bin/plausibility-cold-grpc" --listen "127.0.0.1:$port" --truth "$d/truth.jsonl" --epoch-ns $EPOCH >"$d.cold.log" 2>&1 &
cold=$!
trap 'kill $cold 2>/dev/null || true; wait $cold 2>/dev/null || true' EXIT
for _ in $(seq 100); do grep -q '^listening' "$d.cold.log" && break; sleep 0.1; done
grep -q '^listening' "$d.cold.log" || { echo "cold path did not start"; cat "$d.cold.log"; exit 1; }

cd "$repo/go/processor"
PLAUSIBILITY_COLD_DIR="$d" PLAUSIBILITY_COLD_ENDPOINT="127.0.0.1:$port" PLAUSIBILITY_COLD_FLAG="$flag" \
  go test -count=1 -run TestColdGRPCEndToEnd -v ./plausibilityprocessor/ | grep -E 'cold_e2e_test|^(--- |ok|FAIL|PASS)'
kill -INT $cold
wait $cold 2>/dev/null || true
trap - EXIT
tail -1 "$d.cold.log"
