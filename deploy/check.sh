#!/usr/bin/env bash
# Grafana and Prometheus validation (ACCEPTANCE.md criterion 28).
#
#   deploy/check.sh [--keep] [SCENARIO ...]
#   deploy/check.sh --rules-only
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
# Then the generated alerting rules (issue #1, ADR 18): deploy/prometheus/rules
# must equal what `plausibility-control rules` generates from contracts/sim and
# the declared topology, pass `promtool check rules`, and pass a `promtool test
# rules` file per rules scenario (never-appears, planned-drain, forgotten-drain,
# seed 1), which asserts at each evaluation time exactly which alerts fire. The
# live Prometheus also loads the rules (prometheus.yml rule_files); the alerts
# firing at the end are printed (the absent rules need a minute of wall time,
# so they are asserted by the promtool tests, not live). --rules-only runs
# only this step (needs cargo and promtool).
#
# Grafana's dashboard shows the last scenario (every panel must return data:
# end with a flagged scenario); --keep leaves Prometheus,
# Grafana and the last Collector running (http://127.0.0.1:3000, dashboard
# "Plausibility filter"); otherwise everything started is stopped.
# CHECK_RETENTION_FACTOR sets the Collector's retention_factor (default 0, off).
# Needs: go, cargo, prometheus and grafana (brew install prometheus grafana).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/.." && pwd)
keep=0
rules_only=0
if [ "${1:-}" = "--keep" ]; then keep=1; shift; fi
if [ "${1:-}" = "--rules-only" ]; then rules_only=1; shift; fi
scenarios=("$@")
if [ ${#scenarios[@]} -eq 0 ]; then
  # A flagged scenario last, so that every dashboard panel has data.
  scenarios=(clean-run messy-clean single-corrupt single-out_of_order single-too_rapid
    single-infrequent single-delayed single-missing single-overflow)
fi
work=${CHECK_DIR:-$(mktemp -d)}
mkdir -p "$work"
echo "work directory: $work"

# The generated rules and their promtool tests. Prints FAIL lines; returns 1
# on any failure.
check_rules() {
  local bad=0 ctl="$repo/target/release/plausibility-control" committed="$here/prometheus/rules/plausibility-absent.yml"
  (cd "$repo" && cargo build --release -p plausibility-control 2>>"$work/build.log")
  mkdir -p "$work/rules"
  "$ctl" rules --contracts "$repo/contracts/sim" --scenario "$repo/scenarios/clean-run.toml" \
    --out "$work/rules/generated.yml" 2>>"$work/rules/rules.log"
  # The header names the source paths, which differ by working directory.
  if ! diff <(grep -v '^#' "$committed") <(grep -v '^#' "$work/rules/generated.yml") >"$work/rules/diff.txt"; then
    echo "rules: FAIL deploy/prometheus/rules/plausibility-absent.yml is stale (see $work/rules/diff.txt); regenerate with"
    echo "  cargo run --release -p plausibility-control -- rules --contracts contracts/sim --scenario scenarios/clean-run.toml --out deploy/prometheus/rules/plausibility-absent.yml"
    bad=1
  fi
  promtool check rules "$committed" || bad=1
  # scenario|evaluation times with nothing firing|expected alerts NAME[:labels]@S ...
  local cases=(
    "never-appears|30|PlausibilitySignalAbsent:signal=payment.latency_ms,zone=c@600 PlausibilityCanaryAbsent:zone=c@600 PlausibilitySignalAbsent:signal=payment.latency_ms,zone=c@1700 PlausibilityCanaryAbsent:zone=c@1700"
    "planned-drain|200,450,950,1400,1450,1530,1750|"
    "forgotten-drain|900,1210|PlausibilityDrainOverdue:component=fraud,zone=c@1500 PlausibilityDrainOverdue:component=fraud,zone=c@1750"
  )
  local c sc evals exp args e
  for c in "${cases[@]}"; do
    IFS='|' read -r sc evals exp <<<"$c"
    args=()
    for e in $exp; do args+=(--expect "$e"); done
    cp "$committed" "$work/rules/$sc-rules.yml"
    "$ctl" rules --contracts "$repo/contracts/sim" --scenario "$repo/scenarios/$sc.toml" \
      --out "$work/rules/$sc-generated.yml" --rules-path "$sc-rules.yml" \
      --test-out "$work/rules/$sc-test.yml" --eval "$evals" ${args[@]+"${args[@]}"} 2>>"$work/rules/rules.log"
    if (cd "$work/rules" && promtool test rules "$sc-test.yml" >"$sc-promtool.log" 2>&1); then
      echo "rules: $sc: PASS (firing as expected: ${exp:-none})"
    else
      echo "rules: $sc: FAIL (see $work/rules/$sc-promtool.log)"
      cat "$work/rules/$sc-promtool.log"
      bad=1
    fi
  done
  return $bad
}

if [ $rules_only -eq 1 ]; then
  if check_rules; then echo "check: PASS (rules)"; exit 0; else echo "check: FAIL (rules)"; exit 1; fi
fi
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
  # Retention (a host policy, not part of the reference) is off by default
  # (CHECK_RETENTION_FACTOR): a series retired during a gap longer than it
  # comes back as a new series (the processor keeps its MISSING flag, but
  # warmup and history restart).
  PLAUSIBILITY_REPLAY=true PLAUSIBILITY_RETENTION_FACTOR=${CHECK_RETENTION_FACTOR:-0} PLAUSIBILITY_TABLE="$d/input.jsonl" "$otelcol" --config "$repo/go/collector/collector.yaml" \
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

# Rules loaded by the live Prometheus, and the alerts firing now.
curl -sf "$PROM/api/v1/rules" | python3 -c 'import json,sys; g=json.load(sys.stdin)["data"]["groups"]; print("Prometheus rules loaded:", sum(len(x["rules"]) for x in g), "in", [x["name"] for x in g])' || fail=1
curl -sf "$PROM/api/v1/alerts" | python3 -c 'import json,sys; a=json.load(sys.stdin)["data"]["alerts"]; print("Prometheus alerts firing:", sorted({(x["labels"]["alertname"], x["labels"].get("signal",""), x["labels"].get("zone","")) for x in a if x["state"]=="firing"}) or "none")' || true
check_rules || fail=1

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
