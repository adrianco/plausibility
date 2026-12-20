# 22. Kubernetes and Karpenter: plausibility without an OpenTelemetry pipeline

Status: proposed · 20 December 2026 · design in docs/spec/kubernetes.md; acceptance criteria 38 to 49

## Context

The filter's first target is the OpenTelemetry Collector (ADR 3), packaged for Kubernetes as a gateway (ADR 21). That reaches telemetry only after someone has built an OTLP pipeline. The controllers that matter most on Kubernetes do not read OTLP. The HorizontalPodAutoscaler reads the metrics APIs (`metrics.k8s.io`, `custom.metrics.k8s.io`, `external.metrics.k8s.io`). Karpenter reads pending pods and node utilisation from the API server. Both act on whatever those sources say.

DESIGN.md lists Kubernetes admission control and audit events as control-filter choke points, but only the MCP proxy was built (ADR 13). An HPA importer exists, but only as an offline file conversion.

What exists today and constrains the design (from reading the code):

- The control filter (`plausibility-control`) has no network service. Its only server is an MCP proxy over stdio. Signal confidence comes from a JSONL file loaded once at startup. Zones are hard-coded to `a`, `b`, `c` (filter.rs:283, :674).
- Signals are matched to series by the string pair (name, zone). There is no mapping from Kubernetes identities (namespace, workload, pod, node) to series.
- The simulator models replicas as a number per component. It has no nodes, pods, scheduler or pending pods. Its autoscaler reads true utilisation from the model, not telemetry, so bad data cannot mislead it.
- Nothing in `go/` uses a Kubernetes client.
- The contract has no notion of report versus enforce.

## Decision

**1. A new Go component, `plausibility-kube`,** in a new module `go/kube`. It owns every interaction with the Kubernetes API and embeds the Go hot path (`go/core`) in-process. One binary has four roles, each enabled by a flag:

| Role | What it does |
| --- | --- |
| `watch` | Informers on pods, nodes, events, HPAs, Deployments/StatefulSets, and (when the CRDs exist) Karpenter NodePools and NodeClaims. Derives signals such as pending-pod count and age per zone, node readiness, desired versus ready replicas, HPA condition changes, and event lag. Builds the topology (workload → pod → node → zone) for the cold path from the object graph, instead of a hand-written `topology.jsonl`. |
| `scrape` | Pulls kube-state-metrics, kubelet resource metrics and cAdvisor (through the API server's node proxy), metrics-server, and Karpenter's `/metrics`. Judges each series with the hot path. |
| `webhook` | Validating admission webhook on scale changes (`deployments/scale`, `statefulsets/scale`), HPA edits, and Karpenter NodeClaim create and delete, NodePool update and pod eviction. Each request becomes a control-filter `Call`. |
| `adapter` | Serves `custom.metrics.k8s.io` and/or `external.metrics.k8s.io` as a proxy in front of the adapter already there (prometheus-adapter, KEDA, Datadog). Each value HPA reads carries a verdict. |

`watch` and `scrape` keep per-series state, so they run in one leader-elected replica. `webhook` and `adapter` run in two or more replicas and do not judge series themselves: they look up the leader's latest verdicts. This avoids splitting a series' samples across replicas, which would create false `MISSING` and `INFREQUENT` verdicts.

**2. The control and model filters stay in Rust,** behind a new gRPC service, `plausibility-control serve`, using the same tonic versions as the cold path (ADR 8). Its calls are `Evaluate` (one action, returns the `ControlVerdict`), `PushSignals` (a stream of signal confidences from `plausibility-kube`, replacing the startup JSONL file), `Advance` (timer checks), and `ApplyContract`. The importers stay in Rust: `plausibility-kube` sends the raw HPA or NodePool object, and the service derives the contract. This keeps one implementation of each importer. Contracts are re-derived whenever the object's `resourceVersion` changes, so edits to an HPA or NodePool reach the model filter as plan-version changes.

**3. Report by default, enforce by opt-in.** Contract schema version 2 adds `enforcement: report | enforce` (default `report`), settable per contract and per action. `plausibility-kube --max-enforcement=report` caps the whole cluster. In report mode:
- the webhook always allows, and returns admission warnings and audit annotations;
- the adapter returns values unchanged;
- every verdict becomes a Kubernetes Event on the object and a Prometheus metric.

In enforce mode the contract's existing `low_confidence.policy` decides the outcome:
- **Webhook:** deny becomes `allowed: false`. Hold also becomes a denial, with a message saying to retry, because admission has no hold; HPA and Karpenter retry on their next loop.
- **Adapter, `hold`:** returns an error for the flagged metric. Kubernetes documents that HPA then skips scale-down but can still scale up on its other metrics, which is the safe direction.
- **Adapter, `fallback`:** serves the last plausible value.

Involuntary disruptions (spot interruption, node failure, kubelet eviction under pressure) are never denied.

**4. Fail open everywhere** (ADR 7):
- The webhook uses `failurePolicy: Ignore` with a 2 s timeout, and its call to the control service has a 200 ms deadline. If the service can't be reached, the request is allowed and `control_unavailable` is recorded.
- The adapter passes upstream values through when there is no verdict.
- Resource metrics (`metrics.k8s.io`) are judged by scraping and reported only. Proxying them would mean taking over metrics-server's API registration, which also serves `kubectl top` and VPA, so that is a separate opt-in.

**5. Signal identity.**
- Kubernetes signals are named `k8s.<kind>.<metric>`, with the component written `namespace/name` and the zone taken from the node's `topology.kubernetes.io/zone` label.
- The control filter discovers zones from the signals it receives instead of a fixed list.
- `split_target` splits on the last `.`; zone values containing a dot are rejected at import.
- Simulator signals keep their current names, so existing contracts and the golden corpus are unchanged.

**6. A Karpenter NodePool importer** (`plausibility-control import nodepool`) for `karpenter.sh/v1`:

| Contract field | From the NodePool |
| --- | --- |
| Controller id, versions | `karpenter/<nodepool>`; Karpenter's version from its Deployment image; plan version from the `karpenter.sh/nodepool-hash` annotation, or the generation |
| Actions | `provision`, `consolidate`, `drift`, `expire` |
| Blast radius | `provision`: remaining room under `limits` (cpu, memory, nodes). The other actions: disruption `budgets`, per `reasons` |
| Readiness | `consolidate`: `consolidateAfter` as settle time after pod churn |
| Conflicts | `provision` and `consolidate` on one pool within a window (churn); HPA `scale_out` against `consolidate` in the same zone |
| Triggers | Pods unschedulable for 30 s → expect `provision` within 60 s ("not provided") |
| Expected effect | `provision`: pending pods fall and a node is Ready within the launch deadline (default 300 s, learned per zone and instance family by the model filter) |

Budgets with `schedule` and `duration` need time-varying blast radius, so schema version 2 adds `blast_radius.schedules[] {cron, duration_s, max_amount, max_fraction}`.

**7. Simulator capacity layer, opt-in.** A `[cluster]` section in a scenario turns on:
- nodes per zone with allocatable CPU and memory;
- pods with requests;
- a bin-packing scheduler and pending pods;
- a simulated Karpenter: batching window, launch latency, consolidation after `consolidateAfter`, budgets and limits.

`hpa_reads = "telemetry"` makes the simulated HPA read the judged telemetry instead of the true model, so stale or corrupt metrics can mislead it the way they mislead a real one. Scenarios without `[cluster]` run exactly as before, and the 26 golden runs must stay byte-identical. New faults: launch failures in a zone, spot interruption, metrics-server stale or down, consolidation churn, NodePool limit reached, and zone-label mismatch. The new scenarios join the golden corpus.

**8. Packaging** extends ADR 21:
- a third image, `plausibility-kube`;
- `deploy/kubernetes/kube` (RBAC, Deployment, webhook configuration, optional APIService), with the `report` overlay as the default;
- webhook TLS from cert-manager when present, otherwise a self-signed certificate generated at start-up, with the CA bundle patched into the webhook configuration;
- verdicts go to Prometheus (the same five labels as the processor) and optionally to the Collector over OTLP.

**9. Testing in stages.**
- Unit tests, plus envtest for the webhook and adapter.
- The kind end-to-end test (ADR 21) is extended. It installs metrics-server, a sample workload with an HPA, and Karpenter's CRDs with no Karpenter controller; the test creates NodePools and NodeClaims itself. It checks the webhook, Events, verdict metrics, the adapter proxy, and one enforce-mode denial.
- Live Karpenter is not run on kind in this round.

**10. EKS later.** A real EKS cluster with Karpenter's AWS provider is a separate, final milestone. It needs the owner's AWS account and their go-ahead for each session. It covers what kind and the simulator cannot: real launch latency, insufficient capacity, spot interruptions sent by AWS Fault Injection Service, real metrics-server behaviour, and audit logs, which EKS delivers only through CloudWatch Logs. The plan, experiments and cost controls are in the spec.

## Consequences

- Plausibility can guard HPA and Karpenter without an OTLP pipeline, and it reports by default, so it is safe to install on a live cluster.
- The adapter proxy puts `plausibility-kube` in HPA's metric path. Running two replicas and passing values through when there is no verdict limit the risk, but an outage of the `adapter` role still stops HPA reading those metrics until the APIService is removed. This is why the role is off by default.
- Contract schema version 2 is additive. Version 1 contracts remain valid and mean `enforcement: report`.
- The control filter becomes a long-running service. Receipts are already signed with a key generated per process (ADR 13), so a restart starts a new receipt chain. That is acceptable for now and noted in the spec.
- Generalising the zones and the target splitting in `plausibility-control` touches code the golden corpus covers. Corpus equality is the check.
- Kubernetes gives the cold path a topology for free, which partly answers DESIGN.md's open question on where topology comes from.
