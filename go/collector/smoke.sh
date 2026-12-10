#!/usr/bin/env bash
# Smoke test: build otelcol-plausibility with ocb, start it with
# collector.yaml, play simulator traffic into it over OTLP gRPC, and show the
# verdict attributes coming out of the debug exporter.
#
#   go/collector/smoke.sh [SCENARIO] [SECONDS]
#
# SCENARIO defaults to single-overflow, SECONDS (simulated seconds played) to
# 60. Needs Go and Cargo; downloads ocb and Go modules on first run. Work
# files go to $SMOKE_DIR (default: a new temporary directory).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
scenario=${1:-single-overflow}
seconds=${2:-60}
work=${SMOKE_DIR:-$(mktemp -d)}
mkdir -p "$work"
OCB_VERSION=v0.166.0 # must match go.opentelemetry.io/collector versions in go/processor/go.mod

# 1. ocb, installed into the work directory (not on PATH).
if [ ! -x "$work/bin/builder" ]; then
  GOBIN="$work/bin" go install "go.opentelemetry.io/collector/cmd/builder@$OCB_VERSION"
fi

# 2. Build the Collector distribution (go/collector/_build/otelcol-plausibility).
(cd "$here" && "$work/bin/builder" --config builder-config.yaml)

# 3. Simulator traffic: OTLP/JSON for the scenario, cut to the first SECONDS
#    requests (one request per simulated second of arrival time).
(cd "$repo" && cargo build --release -p plausibility-sim --features grpc)
sim="$repo/target/release/plausibility-sim"
"$sim" run --scenario "$repo/scenarios/$scenario.toml" --seed 1 --out "$work/sim" --otlp-file "$work/sim/otlp.jsonl"
head -n "$seconds" "$work/sim/otlp.jsonl" >"$work/otlp-head.jsonl"

# 4. Start the Collector: exact replay of the simulator's arrival times and
#    threshold table, detailed debug output to a log file.
export PLAUSIBILITY_REPLAY=true
export PLAUSIBILITY_TABLE="$work/sim/input.jsonl"
export PLAUSIBILITY_DEBUG_VERBOSITY=detailed
"$here/_build/otelcol-plausibility" --config "$here/collector.yaml" >"$work/collector.log" 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null || true' EXIT
for _ in $(seq 50); do
  grep -q "Everything is ready" "$work/collector.log" && break
  sleep 0.2
done

# 5. Play it over OTLP gRPC as fast as possible.
"$sim" play --otlp-file "$work/otlp-head.jsonl" --otlp-grpc http://127.0.0.1:4317 --speed 0
sleep 2
kill -TERM $pid
wait $pid 2>/dev/null || true
trap - EXIT

# 6. Verdict attributes in the output.
log="$work/collector.log"
echo "collector log: $log"
echo "data points out (debug exporter): $(grep -o '"data points": [0-9]*' "$log" | awk '{s+=$3} END{print s}')"
for a in confidence flags action rung threshold_version; do
  printf '  plausibility.%-18s %s\n' "$a" "$(grep -c "plausibility.$a:" "$log")"
done
echo "points by plausibility.action:"
grep -o 'plausibility.action: Str([a-z]*)' "$log" | sort | uniq -c
echo "points by plausibility.flags:"
grep -o 'plausibility.flags: Int([0-9]*)' "$log" | sort | uniq -c
echo "one annotated point:"
grep -m1 -B8 -A6 'plausibility.action: Str(annotate)' "$log" || true
test "$(grep -c 'plausibility.confidence:' "$log")" -gt 0
