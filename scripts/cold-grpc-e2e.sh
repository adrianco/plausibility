#!/usr/bin/env bash
# End-to-end check of the hot/cold interface over gRPC (ADR 8):
#
#   scripts/cold-grpc-e2e.sh                     (every case below)
#   scripts/cold-grpc-e2e.sh SCENARIO [FLAG]     (one metrics case, FLAG default ZEROED)
#
# For each case:
# 1. the simulator writes SCENARIO (seed 1): input.jsonl, truth.jsonl and the
#    OTLP/JSON the Collector would receive;
# 2. the in-process loop (plausibility-cold run) gives the reference: how
#    many output records carry FLAG with the cold path in the loop;
# 3. plausibility-cold-grpc (feature grpc) starts with truth.jsonl, shifted by
#    the simulator's epoch to the Collector's Unix-time stream;
# 4. the Go processor test TestColdGRPCEndToEnd replays the OTLP through the
#    processor in exact replay mode with cold.endpoint set, and asserts FLAG
#    reaches the hot path's verdicts with no failed calls or rejected tables,
#    and that the drain gauges the processor appends to its metrics output
#    (plausibility_drain_active, plausibility_drain_overdue; ADR 18) are 1
#    for the declared drains, in their windows.
# Cases:
#   single-zeroed    ZEROED reaches the hot path;
#   planned-drain    drain_active = 1 for payment.a (800-1100 s), api.b (zone b
#                    evacuated, 300-600 s) and fraud.c (scale to zero,
#                    1300-1550 s), and only then;
#   forgotten-drain  drain_active = 1 for fraud.c from 600 s, drain_overdue = 1
#                    from its deadline at 1200 s;
#   zone-failure-retry-storm (logs)  TestColdGRPCLogsEndToEnd replays the
#                    scenario's log lines through the logs pipeline (pipeline
#                    "logs"), the near-duplicate templates are clustered, and
#                    the tables installed carry fewer clusters than series;
#                    the cold path's `logs:` line reports templates and
#                    template_clusters.
# Needs cargo and go only (no Docker, no protoc).
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
work=${CHECK_DIR:-$(mktemp -d)}
mkdir -p "$work"
echo "work directory: $work"
EPOCH=1796860800000000000 # simulator DEFAULT_EPOCH_UNIX_NS

(cd "$repo" && cargo build -q --release -p plausibility-sim -p plausibility-memory --bins &&
  cargo build -q --release -p plausibility-memory --features grpc --bin plausibility-cold-grpc)
bin="$repo/target/release"
cold=""
trap 'if [ -n "$cold" ]; then kill $cold 2>/dev/null || true; wait $cold 2>/dev/null || true; fi' EXIT

# run_case SCENARIO FLAG TEST [VAR=VALUE ...]: FLAG "none" skips the flag
# check; TEST is the Go test to run; the variables go to the Go test.
run_case() {
  local sc=$1 flag=$2 test=$3
  shift 3
  local d="$work/$sc"
  echo "== $sc ($test, flag $flag${*:+, $*})"
  "$bin/plausibility-sim" run --scenario "$repo/scenarios/$sc.toml" --seed 1 --out "$d" --otlp-file "$d/otlp.jsonl" >"$d.sim.log"
  if [ "$flag" != none ]; then
    "$bin/plausibility-cold" run --input "$d/input.jsonl" --truth "$d/truth.jsonl" --out "$d/inproc" >"$d.inproc.log" 2>&1
    local bit ref
    bit=$(python3 -c "import sys; names=['missing','zeroed','overflow','corrupt','out_of_order','too_rapid','infrequent','delayed','coordination','degradation','unchecked','summarised']; print(1<<names.index(sys.argv[1].lower()))" "$flag")
    ref=$(python3 -c "import json,sys; print(sum(1 for l in open(sys.argv[1]) if json.loads(l)['verdict']['flags'] & int(sys.argv[2])))" "$d/inproc/output.jsonl" "$bit")
    echo "in-process reference: $ref output records with $flag"
  fi

  local port
  port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
  "$bin/plausibility-cold-grpc" --listen "127.0.0.1:$port" --truth "$d/truth.jsonl" --epoch-ns $EPOCH >"$d.cold.log" 2>&1 &
  cold=$!
  for _ in $(seq 100); do grep -q '^listening' "$d.cold.log" && break; sleep 0.1; done
  grep -q '^listening' "$d.cold.log" || { echo "cold path did not start"; cat "$d.cold.log"; exit 1; }

  (cd "$repo/go/processor" &&
    env PLAUSIBILITY_COLD_DIR="$d" PLAUSIBILITY_COLD_ENDPOINT="127.0.0.1:$port" PLAUSIBILITY_COLD_FLAG="$flag" "$@" \
      go test -count=1 -run "^$test\$" -v ./plausibilityprocessor/ >"$d.test.log" 2>&1) || true
  grep -E 'cold_e2e_test|^(--- |ok|FAIL|PASS)' "$d.test.log"
  kill -INT $cold
  wait $cold 2>/dev/null || true
  cold=""
  grep '^plausibility-cold-grpc' "$d.cold.log" | tail -2
  grep -q '^--- PASS' "$d.test.log" || { echo "FAIL: $sc"; exit 1; }
}

if [ $# -gt 0 ]; then
  run_case "$1" "${2:-ZEROED}" TestColdGRPCEndToEnd
  exit 0
fi
run_case single-zeroed ZEROED TestColdGRPCEndToEnd
run_case planned-drain none TestColdGRPCEndToEnd \
  PLAUSIBILITY_COLD_DRAIN="payment/a/800/1100 api/b/300/600 fraud/c/1300/1550"
run_case forgotten-drain none TestColdGRPCEndToEnd \
  PLAUSIBILITY_COLD_DRAIN="fraud/c/600/1800" PLAUSIBILITY_COLD_OVERDUE="fraud/c/1200"
run_case zone-failure-retry-storm none TestColdGRPCLogsEndToEnd PLAUSIBILITY_COLD_LOGS=1
echo "cold-grpc-e2e: PASS"
