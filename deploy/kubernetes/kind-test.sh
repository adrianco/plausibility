#!/usr/bin/env bash
# End-to-end test on a local Kubernetes cluster (kind): build both images,
# deploy, play simulator traffic into the collector over OTLP, and check
# verdicts come out as Prometheus labels and the cold path is connected.
#
#   deploy/kubernetes/kind-test.sh          # kustomize install (deploy/kubernetes/base)
#   deploy/kubernetes/kind-test.sh helm     # OpenTelemetry Helm chart + cold path
#
# Needs docker, kind, kubectl, cargo (and helm for the helm variant). Reuses
# the kind cluster named $KIND_CLUSTER (default plausibility), creating it if
# needed; KEEP=1 leaves the deployment running.
set -euo pipefail
mode=${1:-kustomize}
repo=$(cd "$(dirname "$0")/../.." && pwd)
cd "$repo"
cluster=${KIND_CLUSTER:-plausibility}
ns=plausibility
work=$(mktemp -d)

docker build -f deploy/kubernetes/Dockerfile.collector -t ghcr.io/adrianco/plausibility-collector:local .
docker build -f deploy/kubernetes/Dockerfile.cold -t ghcr.io/adrianco/plausibility-cold:local .
kind get clusters | grep -qx "$cluster" || kind create cluster --name "$cluster" --wait 120s
kind load docker-image --name "$cluster" ghcr.io/adrianco/plausibility-collector:local ghcr.io/adrianco/plausibility-cold:local

if [ "$mode" = helm ]; then
  kubectl apply -k deploy/kubernetes/overlays/local-cold
  helm repo add open-telemetry https://open-telemetry.github.io/opentelemetry-helm-charts >/dev/null
  helm repo update open-telemetry >/dev/null
  helm upgrade --install plausibility open-telemetry/opentelemetry-collector -n "$ns" \
    -f deploy/kubernetes/helm/values.yaml --set image.tag=local --set image.pullPolicy=IfNotPresent --wait --timeout 5m
  svc=$(kubectl -n "$ns" get svc -l app.kubernetes.io/instance=plausibility -o name | grep -v headless | head -1)
  deploy=$(kubectl -n "$ns" get deploy -l app.kubernetes.io/instance=plausibility -o name | head -1)
else
  kubectl apply -k deploy/kubernetes/overlays/local
  svc=svc/plausibility-collector
  deploy=deploy/plausibility-collector
fi
kubectl -n "$ns" rollout status deploy/plausibility-cold --timeout=180s
kubectl -n "$ns" rollout status "$deploy" --timeout=180s

kubectl -n "$ns" port-forward "$svc" 14317:4317 18889:8889 >"$work/pf.log" 2>&1 &
pf=$!
cleanup() {
  status=$?
  kill $pf 2>/dev/null || true
  [ $status = 0 ] || { echo "port-forward log:"; cat "$work/pf.log"; }
  if [ "${KEEP:-0}" != 1 ]; then
    if [ "$mode" = helm ]; then helm -n "$ns" uninstall plausibility >/dev/null || true; kubectl delete -k deploy/kubernetes/overlays/local-cold --wait=false >/dev/null || true
    else kubectl delete -k deploy/kubernetes/overlays/local --wait=false >/dev/null || true; fi
  fi
}
trap cleanup EXIT
for _ in $(seq 50); do grep -q "Forwarding from 127.0.0.1:18889" "$work/pf.log" && break; sleep 0.2; done

# The cold path prints its counters when it stops: follow its log now.
kubectl -n "$ns" logs -f deploy/plausibility-cold >"$work/cold.log" 2>&1 &
logs=$!

cargo build -q --release -p plausibility-sim --features grpc
sim=target/release/plausibility-sim
"$sim" run --scenario scenarios/single-overflow.toml --seed 1 --out "$work/sim" --otlp-file "$work/sim/otlp.jsonl" >/dev/null
head -n 120 "$work/sim/otlp.jsonl" >"$work/otlp.jsonl"
"$sim" play --otlp-file "$work/otlp.jsonl" --otlp-grpc http://127.0.0.1:14317 --speed 0
sleep 5
curl -fsS http://127.0.0.1:18889/metrics >"$work/metrics.txt"

fail=0
for label in confidence flags action rung threshold_version; do
  n=$(grep -c "${label}=\"" "$work/metrics.txt" || true)
  echo "series with label $label: $n"
  [ "$n" -gt 0 ] || fail=1
done
# The collector sent its batches to the cold path: stop the cold path and
# read the counters it prints on SIGTERM.
kubectl -n "$ns" scale deploy/plausibility-cold --replicas=0 >/dev/null
for _ in $(seq 100); do kill -0 $logs 2>/dev/null || break; sleep 0.3; done
kill $logs 2>/dev/null || true
records=$(grep -o '"records":[0-9]*' "$work/cold.log" | head -1 | cut -d: -f2)
echo "cold path: ${records:-0} records received"
[ "${records:-0}" -gt 0 ] || { cat "$work/cold.log"; fail=1; }
kubectl -n "$ns" scale deploy/plausibility-cold --replicas=1 >/dev/null
kubectl -n "$ns" logs "$deploy" --tail=200 | grep -iE "error|cold" | tail -5 || true
[ $fail = 0 ] && echo "PASS ($mode)" || { echo "FAIL ($mode); metrics in $work/metrics.txt"; exit 1; }
