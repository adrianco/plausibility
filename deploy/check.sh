#!/usr/bin/env bash
# Grafana and Prometheus validation (ACCEPTANCE.md criterion 28).
#
#   deploy/check.sh [--keep] [SCENARIO ...]
#
# Starts Prometheus (deploy/prometheus/prometheus.yml) and Grafana (provisioned
# from deploy/grafana), then for each scenario (default: clean-run,
# messy-clean and seven single hot-path hazards, seed 1):
#   1. the simulator writes input.jsonl, truth.jsonl and OTLP/JSON;
#   2. the reference filter (Rust plausibility-run) judges input.jsonl, and the
#      simulator's scorer scores it against the ground truth (scoreboard);
#   3. otelcol-plausibility starts with go/collector/collector.yaml in exact
#      replay mode, the simulator plays the scenario into it over OTLP gRPC,
#      and Prometheus scrapes it;
#   4. check_counts.py compares Prometheus with the reference output and the
#      scoreboard, per hazard, and fails on any disagreement.
# The Collector's pending runs are flushed only at shutdown, after which
# Prometheus can no longer scrape it, so the reference for step 4 is run on
# input.jsonl up to its last sample (no final ticks or flush).
#
# Grafana's dashboard shows the last scenario (every panel must return data:
# end with a flagged scenario); --keep leaves Prometheus,
# Grafana and the last Collector running (http://127.0.0.1:3000, dashboard
# "Plausibility filter"); otherwise everything started is stopped.
# Needs: go, cargo, prometheus and grafana (brew install prometheus grafana).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/.." && pwd)
keep=0
if [ "${1:-}" = "--keep" ]; then keep=1; shift; fi
scenarios=("$@")
if [ ${#scenarios[@]} -eq 0 ]; then
  # A flagged scenario last, so that every dashboard panel has data.
  scenarios=(clean-run messy-clean single-corrupt single-out_of_order single-too_rapid
    single-infrequent single-delayed single-missing single-overflow)
fi
work=${CHECK_DIR:-$(mktemp -d)}
mkdir -p "$work"
echo "work directory: $work"
OCB_VERSION=v0.166.0
PROM=http://127.0.0.1:9090
GRAFANA=http://127.0.0.1:3000

# Build: Collector (ocb), simulator with gRPC, reference filter.
if [ ! -x "$work/bin/builder" ]; then
  GOBIN="$work/bin" go install "go.opentelemetry.io/collector/cmd/builder@$OCB_VERSION"
fi
(cd "$repo/go/collector" && "$work/bin/builder" --config builder-config.yaml >"$work/build.log" 2>&1)
(cd "$repo" && cargo build --release -p plausibility-sim --features grpc 2>>"$work/build.log" &&
  cargo build --release -p plausibility-difftest --bin plausibility-run 2>>"$work/build.log")
sim="$repo/target/release/plausibility-sim"
run="$repo/target/release/plausibility-run"
otelcol="$repo/go/collector/_build/otelcol-plausibility"

pids=()
cleanup() {
  if [ $keep -eq 0 ]; then
    for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
    wait 2>/dev/null || true
  fi
}
trap cleanup EXIT

wait_http() { # URL
  for _ in $(seq 100); do curl -sf -o /dev/null "$1" && return 0; sleep 0.2; done
  echo "timeout waiting for $1" >&2; return 1
}

# Prometheus and Grafana.
prometheus --config.file="$here/prometheus/prometheus.yml" --storage.tsdb.path="$work/prometheus" \
  --web.listen-address=127.0.0.1:9090 >"$work/prometheus.log" 2>&1 &
pids+=($!)
grafana_home=$(brew --prefix grafana)/share/grafana
PLAUSIBILITY_PROMETHEUS_URL=$PROM PLAUSIBILITY_DASHBOARDS="$here/grafana/dashboards" \
  grafana server --homepath "$grafana_home" \
  cfg:default.paths.data="$work/grafana" cfg:default.paths.logs="$work/grafana" \
  cfg:default.paths.plugins="$work/grafana/plugins" cfg:default.paths.provisioning="$here/grafana/provisioning" \
  cfg:server.http_addr=127.0.0.1 cfg:server.http_port=3000 \
  cfg:auth.anonymous.enabled=true cfg:auth.anonymous.org_role=Viewer cfg:analytics.reporting_enabled=false \
  >"$work/grafana.log" 2>&1 &
pids+=($!)
wait_http "$PROM/-/ready"
wait_http "$GRAFANA/api/health"

fail=0
collector=""
for sc in "${scenarios[@]}"; do
  d="$work/$sc"
  "$sim" run --scenario "$repo/scenarios/$sc.toml" --seed 1 --out "$d" --otlp-file "$d/otlp.jsonl" >"$d.sim.log"
  "$run" "$d/input.jsonl" "$d/output.jsonl"
  "$sim" score --truth "$d/truth.jsonl" --output "$d/output.jsonl" --out "$d/score.json"
  python3 "$here/check_counts.py" truncate "$d/input.jsonl" "$d/input-cut.jsonl"
  "$run" "$d/input-cut.jsonl" "$d/expected.jsonl"
  samples=$(grep -c '"kind":"sample"' "$d/input.jsonl")

  if [ -n "$collector" ]; then kill "$collector"; wait "$collector" 2>/dev/null || true; fi
  # Retention (a host policy, not part of the reference) is off: a gap longer
  # than it would make the returning series new, without its MISSING flag.
  PLAUSIBILITY_REPLAY=true PLAUSIBILITY_RETENTION_FACTOR=0 PLAUSIBILITY_TABLE="$d/input.jsonl" "$otelcol" --config "$repo/go/collector/collector.yaml" \
    >"$d.collector.log" 2>&1 &
  collector=$!
  pids+=("$collector")
  wait_http http://127.0.0.1:8888/metrics
  "$sim" play --otlp-file "$d/otlp.jsonl" --otlp-grpc http://127.0.0.1:4317 --speed 0
  played_at=$(date +%s)
  # Wait until Prometheus has scraped this Collector after all samples were
  # judged (a scrape newer than the end of playback, with every sample).
  for _ in $(seq 60); do
    sleep 1
    n=$(curl -sf "$PROM/api/v1/query" --data-urlencode \
      'query=max(timestamp(otelcol_processor_plausibility_samples{signal="metrics"})) and on() (sum(otelcol_processor_plausibility_samples{signal="metrics"}) == '"$samples"')' |
      python3 -c 'import json,sys; r=json.load(sys.stdin)["data"]["result"]; print(int(float(r[0]["value"][1])) if r else 0)')
    [ "$n" -gt "$played_at" ] && break
  done
  sleep 2 # one more scrape of the exporter
  python3 "$here/check_counts.py" compare --prom "$PROM" --expected "$d/expected.jsonl" \
    --score "$d/score.json" --samples "$samples" --name "$sc" || fail=1
done

# The provisioned dashboard exists and its panels return data.
uid=$(curl -sf "$GRAFANA/api/dashboards/uid/plausibility" | python3 -c 'import json,sys; print(json.load(sys.stdin)["dashboard"]["uid"])') || uid=""
if [ "$uid" != plausibility ]; then echo "Grafana: dashboard not provisioned"; fail=1; fi
python3 - "$GRAFANA" "$here/grafana/dashboards/plausibility.json" <<'EOF' || fail=1
import json, sys, time, urllib.request
grafana, path = sys.argv[1], sys.argv[2]
dash = json.load(open(path))
now = int(time.time() * 1000)
bad = 0
for p in dash["panels"]:
    for t in p["targets"]:
        q = {"queries": [{"refId": "A", "datasource": {"type": "prometheus", "uid": "prometheus"},
                          "expr": t["expr"], "instant": t.get("instant", False), "range": not t.get("instant", False),
                          "intervalMs": 1000, "maxDataPoints": 500}],
             "from": str(now - 300_000), "to": str(now)}
        req = urllib.request.Request(grafana + "/api/ds/query", data=json.dumps(q).encode(),
                                     headers={"Content-Type": "application/json"})
        res = json.load(urllib.request.urlopen(req, timeout=10))["results"]["A"]
        if res.get("error"):
            print(f"Grafana panel {p['title']!r}: {res['error']}")
            bad += 1
        frames = res.get("frames", [])
        rows = sum(len(f["data"]["values"][0]) if f["data"]["values"] else 0 for f in frames)
        print(f"Grafana panel {p['title']!r}: {len(frames)} frames, {rows} rows")
        bad += rows == 0
sys.exit(1 if bad else 0)
EOF

if [ $fail -eq 0 ]; then echo "check: PASS (${#scenarios[@]} scenarios)"; else echo "check: FAIL"; fi
if [ $keep -eq 1 ]; then echo "left running: Prometheus $PROM, Grafana $GRAFANA (pids ${pids[*]})"; fi
exit $fail
