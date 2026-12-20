# Plausibility

A plausibility filter for observability data: it attaches a confidence verdict to every telemetry sample so that controllers (automated, AI and human) can refuse to act on data that does not make sense. It automates STPA's ten sensor-metric hazards, starting with the OpenTelemetry Collector.

**Status: feature complete.** Install it from the [v0.1.0 release](https://github.com/adrianco/plausibility/releases) on any OpenTelemetry-based system, such as a Kubernetes cluster ([below](#install-on-kubernetes-opentelemetry-collector)). Progress and handoff notes: [docs/STATUS.md](docs/STATUS.md).

## See it work

**[What happens to monitoring when everything goes dark →](https://adrianco.github.io/plausibility/explainer.html)** A step-by-step tour of the Facebook backbone outage of October 2021, rebuilt in the simulator: what the monitoring shows, what an AI SRE agent tries to do about it, and what changes with the plausibility filter in place. Eighteen short steps, with a glossary for every term.

[![Replay of the simulated Facebook 2021 outage at 16:40: every service in all three zones is missing, the canaries are silent, and the AI SRE agent's traffic shift is held](docs/images/replay-facebook-2021.jpg)](https://adrianco.github.io/plausibility/explainer.html)

*Sixteen minutes into the replay. The network is down, so every service in all three zones has been flagged `MISSING` and its canary path `DEGRADATION`. The AI SRE agent, still seeing 99.9 % error rates, has tried to shift traffic away from all three zones at once. The control filter has held it (`‖ hold shift_traffic`) because the agent is acting on error rates that are 48 seconds old.*

**[When the autoscalers act on what they think they see →](https://adrianco.github.io/plausibility/kubernetes-explainer.html)** The Kubernetes simulator, step by step: pods and nodes scaled by the Horizontal Pod Autoscaler and Karpenter, eight things that go wrong, and what the filter makes of each, drawn from recorded runs.

More to explore:

- **[Ten real incidents, replayed](https://adrianco.github.io/plausibility/incidents.html)**: public outages from Facebook, AWS, Datadog, Slack, Fastly, Google Cloud and Cloudflare, rebuilt in the simulator and run through every layer of the filter. Each is a single page that runs offline in your browser.
- **[Basic simulation](https://adrianco.github.io/plausibility/)**: one filter, each hazard on its own, replayed from traces of the real Rust hot and cold path, with ruVector's internal state at every step.
- **[Zone-failure retry storm](https://adrianco.github.io/plausibility/zone-failure-demo.html)**: simulated data, runs in the browser.

## Install on Kubernetes (OpenTelemetry Collector)

Plausibility runs as an OpenTelemetry Collector gateway. Applications and collector agents send it OTLP; it attaches a verdict to every metric point and log record and passes the data on. A cold-path service beside it learns baselines and context and sends threshold tables back.

```sh
# From a release: manifests pinned to that version
kubectl apply -f https://github.com/adrianco/plausibility/releases/latest/download/install.yaml
# Or from main
kubectl apply -k 'github.com/adrianco/plausibility/deploy/kubernetes/base?ref=main'
```

Then point your telemetry at it, with `OTEL_EXPORTER_OTLP_ENDPOINT=http://plausibility-collector.plausibility:4317` in your applications or an `otlp` exporter in your agents. Read the verdicts as Prometheus labels on port 8889: `plausibility_confidence` (0 to 255), `plausibility_flags` (hazard bits) and `plausibility_action`.

The release package contains:

- the images `ghcr.io/adrianco/plausibility-collector` (a Collector distribution with the plausibility processor) and `ghcr.io/adrianco/plausibility-cold`, for amd64 and arm64
- `install.yaml`
- values for the OpenTelemetry Helm chart
- `otelcol-plausibility` and `plausibility-cold-grpc` binaries for running without Kubernetes

**[Installation guide](deploy/kubernetes/README.md)**: what gets installed, the Helm chart and Operator, sending judged data on to your backend, configuration, topology for the cold path, scaling out, and testing on kind.

## Documents

- [Status and handoff](docs/STATUS.md)

- [Design](docs/DESIGN.md): research, architecture and milestones
- [PRFAQ](docs/PRFAQ.md): the product as released, and its scope
- [Acceptance criteria](docs/ACCEPTANCE.md)
- [Hot-path specification](docs/spec/hot-path.md): verdict format and threshold rules
- [Architecture decision records](docs/adr/)

## How it is verified

A filter that sits in front of every controller must not crash, lose samples or disagree with itself, so the hot path is specified once ([hot-path.md](docs/spec/hot-path.md)) and checked in several independent ways. CI runs the Lean build and tests, the golden corpus, the Rust and Go test suites, the cold path over gRPC end to end, and the basic-simulation trace check on pushes to main and on pull requests. Kani, loom, the differential-testing campaigns, simulator assessment and the Collector replay are run locally (see [STATUS](docs/STATUS.md) for the latest numbers).

| Layer | What it shows | Where |
| --- | --- | --- |
| **Kani** model checking | The Rust hot path cannot panic, overflow or index out of bounds for *any* input: 87 harnesses prove it by induction over a structural invariant, at capacity 1 and on selected capacity-2 shapes | [`filter_kani.rs`](crates/plausibility-core/src/filter_kani.rs), [ADR 9](docs/adr/0009-formal-verification.md) |
| **Lean 4** proofs | An executable model of the spec, with machine-checked proofs of per-series accounting (every sample is passed or counted as suppressed), staleness firing order, member conservation, bounded state, valid tables and fail-open; 69 theorems use no axioms beyond Lean's standard three | [`spec/lean`](spec/lean/README.md) |
| **Golden corpus** | Lean, Rust and Go produce byte-identical output on 27 runs (26 simulator scenarios plus a template-cluster fixture) | `scripts/golden.sh verify`, [`corpus/golden.tsv`](corpus/golden.tsv) |
| **Differential testing** | Random streams compared across the three implementations: 10 million streams (4.86 billion records) with no divergence at spec revision 6, and 100 000 more at revision 7 | [`plausibility-difftest`](crates/plausibility-difftest) |
| **loom** | The lock-free threshold-table swap is safe under every interleaving (it found a use-after-free in the first version) | `crates/plausibility-core` loom tests |
| **Simulator scoring** | Detection and false positives per hazard for the hot path, cold path, control and model filters, on tuning seeds, held-out seeds and scenarios taken from public incident reports | [`plausibility-sim`](crates/plausibility-sim), [incident scenarios](docs/spec/incident-scenarios.md) |
| **Collector replay** | The Go OpenTelemetry Collector processor, fed the simulator's OTLP, matches Lean on every verdict; Prometheus flag counts and generated alert rules are checked with promtool | [`deploy/check.sh`](deploy/check.sh) |

Kani proves the code cannot crash, Lean proves the spec means what it says, and the golden corpus and differential tests tie the Rust, Go and Lean implementations to each other. Detection quality is measured separately by the simulator, and its numbers are best case because most scenarios were written from the checks' own definitions; the incident scenarios are the first step away from that.

## Layout

| Path | Contents |
| --- | --- |
| `crates/plausibility-core` | Rust reference hot path (`no_std`, no dependencies), Kani harnesses, loom tests, benches |
| `crates/plausibility-memory` | Cold path on ruVector, and its gRPC service (`plausibility-cold-grpc`) |
| `crates/plausibility-control`, `crates/plausibility-model` | Control and model filters |
| `crates/plausibility-sim` | Deterministic simulator and scorer |
| `crates/plausibility-basic` | Basic simulation: one filter, each hazard on its own, traces for the live demo |
| `crates/plausibility-corpus`, `crates/plausibility-difftest` | Corpus formats; three-way differential testing |
| `crates/plausibility-viz` | Development visualisation server: live and replay over WebSocket, HTML export |
| `go/` | Go hot path and OpenTelemetry Collector processor (with the cold-path gRPC client) |
| `spec/lean` | Lean 4 executable model and proofs |
| `proto/` | Cold-path gRPC protocol |
| `deploy/` | Kubernetes manifests, images and Helm values (`deploy/kubernetes`); Prometheus and Grafana check, generated alert rules |
| `viz/` | Web visualisation |
| `corpus/`, `scenarios/` | Golden corpus and simulator scenarios |
| `docs/` | Design, specs, ADRs, status, and the published site |

## License

MIT
