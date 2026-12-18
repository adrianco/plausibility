# Installing plausibility on Kubernetes

Plausibility runs as an OpenTelemetry Collector **gateway**. Your applications and your existing collector agents send OTLP to it. It attaches a verdict to every metric point and log record, then passes the data on. A separate **cold path** service learns baselines and context off the hot path and sends threshold tables back to the gateway.

```
apps / SDKs ─┐
             ├─ OTLP ─▶ plausibility-collector ─▶ Prometheus (verdicts as labels), your OTLP backend
agents ──────┘          (hot path: every point)
                              │  ▲
                     batches  ▼  │ threshold tables
                        plausibility-cold
                    (cold path, one replica)
```

Status: released as v0.1.0, tested end to end on kind (not yet on a production cluster). The images are built by [`release.yml`](../../.github/workflows/release.yml) and tested on kind by [`kubernetes.yml`](../../.github/workflows/kubernetes.yml) on every change.

## What is installed

| Object | Image | Ports |
| --- | --- | --- |
| Deployment and Service `plausibility-collector` | `ghcr.io/adrianco/plausibility-collector`: the Collector distribution built from [`go/collector/builder-config.yaml`](../../go/collector/builder-config.yaml) (OTLP receiver, plausibility, memory_limiter and batch processors, OTLP, OTLP/HTTP, Prometheus and debug exporters, health_check) | 4317 OTLP gRPC, 4318 OTLP HTTP, 8889 judged metrics for Prometheus, 8888 collector telemetry, 13133 health |
| Deployment and Service `plausibility-cold` | `ghcr.io/adrianco/plausibility-cold`: `plausibility-cold-grpc` | 4319 gRPC |
| ConfigMaps | `plausibility-collector-config` ([`base/collector-config.yaml`](base/collector-config.yaml)) and `plausibility-topology` ([`cold/topology.jsonl`](cold/topology.jsonl)) | |

Everything goes in the `plausibility` namespace. Both containers run as non-root with a read-only root filesystem.

## Install

From a release (manifests pinned to that version):

```sh
kubectl apply -f https://github.com/adrianco/plausibility/releases/latest/download/install.yaml
```

From `main` (images tagged `main`), or from a checkout:

```sh
kubectl apply -k 'github.com/adrianco/plausibility/deploy/kubernetes/base?ref=main'
kubectl apply -k deploy/kubernetes/base
```

Check it:

```sh
kubectl -n plausibility rollout status deploy/plausibility-collector
kubectl -n plausibility port-forward svc/plausibility-collector 8889 &
curl -s localhost:8889/metrics | grep plausibility_confidence | head
```

### With the OpenTelemetry Helm chart

If you already manage collectors with the [OpenTelemetry Collector chart](https://github.com/open-telemetry/opentelemetry-helm-charts), use the plausibility image with it, and install the cold path beside it:

```sh
kubectl apply -k deploy/kubernetes/cold
helm repo add open-telemetry https://open-telemetry.github.io/opentelemetry-helm-charts
helm install plausibility open-telemetry/opentelemetry-collector \
  -n plausibility -f deploy/kubernetes/helm/values.yaml
```

[`helm/values.yaml`](helm/values.yaml) removes the receivers this distribution does not contain from the chart's default configuration (jaeger, zipkin, prometheus) and adds the plausibility processor to the metrics and logs pipelines.

The OpenTelemetry Operator works the same way: set `spec.image` to `ghcr.io/adrianco/plausibility-collector` and use the configuration in `base/collector-config.yaml`.

## Send telemetry to it

Applications using an OpenTelemetry SDK:

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=http://plausibility-collector.plausibility:4317
```

Existing collector agents (a DaemonSet of `otelcol-contrib`, for example) add it as an exporter:

```yaml
exporters:
  otlp/plausibility:
    endpoint: plausibility-collector.plausibility:4317
    tls: { insecure: true }
service:
  pipelines:
    metrics: { exporters: [otlp/plausibility] }
    logs:    { exporters: [otlp/plausibility] }
```

## Read the verdicts

Every judged point carries these attributes. In Prometheus they become labels.

| Label | Meaning |
| --- | --- |
| `plausibility_confidence` | 0 to 255; 255 means no reason for doubt |
| `plausibility_flags` | Bit set of what was found ([hot-path spec](../../docs/spec/hot-path.md), section 8): bit 0 missing, 1 zeroed, 2 overflow, 3 corrupt, 4 out of order, 5 too rapid, 6 infrequent, 7 delayed, 8 coordination, 9 degradation, 10 unchecked, 11 summarised (the point stands for a run or summary) |
| `plausibility_action` | `pass`; `annotate` (a hazard flag is set); or the spike-ladder action that folded points: `dedup`, `summarise`, `sample`; `missing` on the record emitted when a series goes stale |
| `plausibility_rung`, `plausibility_threshold_version` | Load-shedding rung and the threshold table in force |

The pod is annotated for Prometheus scraping on port 8889. A Grafana dashboard is in [`deploy/grafana`](../grafana/dashboards/plausibility.json) and generated `absent()` alert rules are in [`deploy/prometheus/rules`](../prometheus/rules/plausibility-absent.yml). A controller that acts on metrics can ignore any point where `plausibility_confidence` is below its threshold, or where `plausibility_flags` is not 0.

## Configure

- **Expected interval.** Staleness (`MISSING`) and `INFREQUENT` are judged against how often a series should report. The default of 60 s matches the SDK's export interval. Set `PLAUSIBILITY_EXPECTED_INTERVAL` in `base/collector.yaml` to your export or scrape interval, or add per-metric rules under `processors.plausibility.metrics` in `base/collector-config.yaml`.
- **Topology for the cold path.** The cold path checks zeroed signals against their neighbours (hazard 2), redundant measures against each other (hazard 4) and coordinated changes (hazard 9). It can do that only for the relationships it is told about. Put series, edges, deploys and planned drains in `cold/topology.jsonl` ([formats spec](../../docs/spec/formats.md), truth records; injection records are never read). Left empty, the cold path still checks canaries, drift and lag from the data alone.
- **Sending judged data on.** Add an exporter to `base/collector-config.yaml` and list it in the pipelines. For example:

  ```yaml
  exporters:
    otlp/backend:
      endpoint: my-backend.observability:4317
  service:
    pipelines:
      metrics: { exporters: [prometheus, otlp/backend] }
  ```

  Keep your own copy of the configuration in an overlay with a `configMapGenerator` that uses `behavior: replace` for `plausibility-collector-config`.
- **Memory.** The gateway's limit is 2 GiB, `memory_limiter` is set to 1500 MiB and `GOMEMLIMIT` follows the pod limit. Hot-path state is bounded by `max_series` (default 100 000). Raise all of these together.

## Scaling out

The hot path keeps state for each series, so every point of a series must reach the same gateway replica. Each replica holds up to `max_series` series. The filter costs about 0.1 µs per point in Go (p99 128 to 139 ns at 100 000 series, [STATUS](../../docs/STATUS.md)), so a replica's limit is usually OTLP decoding and the network rather than the filter.

To run more than one replica, put a load-balancing tier in front of the gateways. Your agents use the contrib `loadbalancing` exporter with `routing_key: streamID`, pointed at a headless Service for the gateway pods. A series is a metric with its resource and point attributes, so a stream always maps to one replica. All replicas share the one cold path.

## Fail-open

If the cold path is down, the gateway keeps judging with its last threshold table. If the gateway is overloaded, the spike ladder folds points into runs and summaries and reports how many it folded; it never drops a point silently ([ADR 7](../../docs/adr/0007-fail-open-and-bounded-state.md)).

## Without Kubernetes

Each release has `otelcol-plausibility` binaries for Linux, macOS and Windows, with the default configuration, and `plausibility-cold-grpc` binaries for Linux and macOS:

```sh
plausibility-cold-grpc --listen 127.0.0.1:4319 &
PLAUSIBILITY_COLD_ENDPOINT=127.0.0.1:4319 otelcol-plausibility --config collector-config.yaml
```

To build the distribution yourself, see [`go/collector/builder-config.yaml`](../../go/collector/builder-config.yaml).

## Test it locally

[`kind-test.sh`](kind-test.sh) builds both images, deploys them to a kind cluster (`kind-test.sh` for the manifests, `kind-test.sh helm` for the chart), plays simulator traffic over OTLP, and checks that the verdict labels come out and that the cold path received batches. It needs Docker, kind, kubectl, Cargo and, for the chart, Helm.
