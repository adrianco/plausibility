# Kubernetes and Karpenter design (ADR 22)

Status: proposed · 20 December 2026

This spec covers how plausibility runs on Kubernetes without an OpenTelemetry pipeline, and how it guards the HorizontalPodAutoscaler (HPA) and Karpenter. The decisions are in ADR 22; this document has the detail. Facts about Kubernetes and Karpenter were checked against their documentation on 20 December 2026 (Karpenter v1.15, `karpenter.sh/v1`).

## Components

```
                       ┌──────────────── plausibility-kube (Go) ────────────────┐
 API server ──watch──▶ │ watch ─┐                                               │
 kube-state-metrics ─▶ │ scrape ┼─▶ go/core hot path ─▶ verdicts ─┬─▶ /metrics   │
 kubelet, metrics-srv  │        │   (one leader)                  ├─▶ Events     │
 Karpenter /metrics ─▶ │        └─▶ topology + signals ──┐        └─▶ OTLP (opt) │
                       │                                 │                       │
 admission requests ─▶ │ webhook (≥2 replicas) ── Call ──┼──┐                    │
 HPA metric reads ───▶ │ adapter (≥2 replicas) ─▶ upstream adapter (proxy)       │
                       └─────────────────────────────────┼──┼────────────────────┘
                                         PushSignals     │  │ Evaluate
                                                         ▼  ▼
                           plausibility-control serve (Rust, gRPC)
                           control filter + model filter + importers
                                                         │
                           plausibility-cold-grpc (Rust) ◀ topology, batches (ADR 8)
```

- **`plausibility-kube`** (`go/kube`, Go): client-go informers, scraping, `sigs.k8s.io/custom-metrics-apiserver` for the adapter, and controller-runtime's webhook server. The hot path is `go/core`, unchanged.
- **`plausibility-control serve`** (Rust): a tonic service wrapping `ControlFilter` and `ModelFilter`. One replica. Receipts stay per process (ADR 13): a restart starts a new chain, and the first receipt after a restart records the previous chain's last hash when the service can read it from its own Events.
- **`plausibility-cold-grpc`** (Rust, existing): receives topology and batches from `plausibility-kube` over the existing interface (ADR 8).

### Replicas and state

| Role | Replicas | Per-series state | Why |
| --- | --- | --- | --- |
| watch, scrape | 1 active (Lease-based leader election), 1 standby | Yes | Every sample of a series must reach one hot-path instance (ADR 21's gateway reasoning). |
| webhook | 2 or more | No | Looks up verdicts and signal confidence held by the leader; stateless per request. |
| adapter | 2 or more | No | Proxies the upstream adapter; attaches the leader's verdict for the series. |

On failover the new leader starts with empty series state. The hot path's fail-open rules (ADR 7) apply: new series are judged permissively until their windows fill, and the gap is reported as `control_unavailable` / `MISSING` on the self-monitoring series, never as hazards on the user's series.

## Signals from Kubernetes

Signal names are `k8s.<kind>.<metric>`. The component is `namespace/name` of the owning workload (or the node name for node signals), and the zone is the node's `topology.kubernetes.io/zone` label.

| Signal | Source | Expected interval | Notes |
| --- | --- | --- | --- |
| `k8s.workload.cpu_pct`, `memory_pct` | metrics-server via `metrics.k8s.io` | 15 s (metrics-server resolution) | What HPA's Resource metrics read |
| `k8s.workload.replicas_desired`, `replicas_ready` | Deployment/StatefulSet status (watch) | on change | Event-driven series: `INFREQUENT` disabled, `MISSING` by resync (10 min) |
| `k8s.hpa.desired_replicas`, `current_metric` | HPA status (watch) | 15 s (HPA sync period) | HPA's view of its metric, compared with the scraped value |
| `k8s.hpa.condition` | HPA conditions `ScalingActive`, `AbleToScale` | on change | `FailedGetResourceMetric` marks HPA running blind |
| `k8s.pods.pending`, `pending_age_p99` | pods with `PodScheduled=False` (watch), per zone | 10 s (derived) | Karpenter's trigger |
| `k8s.node.ready`, `allocatable_cpu`, `requested_cpu` | Node status and pods (watch) | on change / 10 s | Basis for consolidation decisions |
| `k8s.event.lag` | Event `eventTime`/`lastTimestamp` vs. watch arrival | per event | Delayed hazard for the control plane itself |
| kube-state-metrics, kubelet `/metrics/resource`, cAdvisor | scrape | the scrape interval, 15 s default | Judged as ordinary Prometheus series |
| `karpenter_*` | Karpenter `/metrics` | the scrape interval | The ones below |

Karpenter metrics used (names from the v1.15 metrics reference):

| Metric | Type | Used for |
| --- | --- | --- |
| `karpenter_scheduler_unschedulable_pods_count`, `karpenter_scheduler_queue_depth` | gauge | Karpenter's view of pending work, compared with `k8s.pods.pending` |
| `karpenter_nodeclaims_created_total{reason,nodepool}`, `karpenter_nodeclaims_disrupted_total{reason,nodepool}` | counter | Action evidence when the webhook isn't installed |
| `karpenter_nodepools_usage`, `karpenter_nodepools_limit` | gauge | Room under `limits` for the blast-radius check |
| `karpenter_nodepools_allowed_disruptions{reason}` | gauge | Budget state, compared with the importer's reading of `budgets` |
| `karpenter_cloudprovider_instance_launch_failures_total{zone,capacity_type,reason}`, `karpenter_cloudprovider_errors_total` | counter | Launch failures: "stopped too soon", "not provided" |
| `karpenter_pods_provisioning_unbound_time_seconds` | gauge | Expected-effect deadline for `provision` |
| `karpenter_voluntary_disruption_decisions_total{decision,reason}` | counter | Disruption decisions, for churn and "applied too long" |
| `karpenter_interruption_received_messages_total{message_type}` | counter | Involuntary disruption: these actions are never denied |

### The ten sensor hazards on Kubernetes data

| Hazard | Kubernetes example | Check |
| --- | --- | --- |
| 1 Missing | metrics-server down; HPA reports `FailedGetResourceMetric` | Hot path `MISSING` on `k8s.workload.cpu_pct`; HPA condition signal |
| 2 Zeroed | New pods report 0 CPU before the first metrics window; a container restart reads as idle | Cold path zeroed check across the pods of a workload |
| 3 Overflow | cAdvisor counter reset on container restart read as a huge rate | Hot path overflow and counter-reset handling |
| 4 Corrupt | Custom metric served in the wrong unit (millicores as cores, ms as s) | Hot path `max_step` and bounds; cold path cross-signal ratio to CPU |
| 5 Out of order | Metrics-server window timestamps going backwards after failover between replicas | Hot path sequence and timestamp checks |
| 6 Too rapid | Scrape interval misconfigured, or two Prometheus replicas both feeding the adapter | Hot path rate check |
| 7 Infrequent | kubelet stats lagging under node pressure | Hot path `INFREQUENT` |
| 8 Delayed | Events or metrics arriving long after their timestamps; HPA acting on a window that is minutes old | Hot path delay; `k8s.event.lag` |
| 9 Coordination | Pod zone label differs from its node's after a node relabel; the adapter's value differs from the scraped value of the same series | Cold path topology from the object graph |
| 10 Degradation | metrics-server scrape latency rising; a stuck kubelet reporting a frozen value | Cold path drift and the stuck-at check (`stuck.rs`) |

## Admission webhook

| Resource | Operations | Becomes |
| --- | --- | --- |
| `deployments/scale`, `statefulsets/scale` | UPDATE | `scale_out` / `scale_in` by the change in `spec.replicas`; controller from `userInfo` (the HPA controller's service account, a person, a CI identity) |
| `horizontalpodautoscalers` | CREATE, UPDATE | Contract re-import (plan-version change) for the model filter; no decision |
| `nodeclaims.karpenter.sh` | CREATE | `provision` by Karpenter, target `nodepool.zone` |
| `nodeclaims.karpenter.sh`, `nodes` | DELETE | `consolidate`, `drift` or `expire`, from the disruption reason Karpenter records on the NodeClaim's status conditions (exact condition to be confirmed against v1.15 in M12), with `karpenter_voluntary_disruption_decisions_total` as a cross-check; interruption and unhealthy-node deletes are involuntary and always allowed |
| `nodepools.karpenter.sh` | UPDATE | Contract re-import; a change during an active disruption raises coordination |
| `pods/eviction` | CREATE | Counted against the action that caused it (consolidation drain), for blast radius |

- **Settings:** `failurePolicy: Ignore`, `timeoutSeconds: 2`, `sideEffects: None`, and a namespace selector that excludes `kube-system` and plausibility's own namespace.
- **Report mode response:** `allowed: true`, a warning such as `plausibility: hold (applied_too_long: 7 scale_out in 600 s, limit 6)`, an audit annotation `plausibility.dev/verdict` with the full verdict JSON, and an Event on the target.
- **Enforce mode response:** `allowed: false` with the same message. A hold says to retry after a stated time.

## Metrics adapter (proxy)

Only one server can be registered per metrics API group and version. If prometheus-adapter or KEDA already serves `external.metrics.k8s.io`, plausibility takes over the APIService and forwards to the existing server's Service. Install and uninstall scripts save and restore the original APIService object.

- **Per request:** forward to upstream; look up the leader's verdict for each returned series (metric name and selector → series id); return the values.
- **Report mode:** values unchanged; verdict metrics and Events.
- **Enforce mode:** the contract's `low_confidence.policy` for the HPA that reads the metric:
  - **`hold`:** return an error for that metric. Kubernetes documents: "If any of these metrics cannot be converted into a desired replica count (e.g. due to an error fetching the metrics from the metrics APIs) and a scale down is suggested by the metrics which can be fetched, scaling is skipped. This means that the HPA is still capable of scaling up…"
  - **`fallback`:** serve the last value with confidence above the contract's `min_confidence`, until it is older than the HPA's downscale stabilisation window (300 s by default). After that, `hold`.
- **No verdict** (leader down, series unknown): pass through, and count it.
- **`metrics.k8s.io`** (resource metrics from metrics-server) is not proxied by default.

## Control service (gRPC)

```proto
service Control {
  rpc Evaluate(Call) returns (ControlVerdict);            // one action; executed=false for admission
  rpc RecordExecuted(Call) returns (Empty);               // after admission allowed and the object changed
  rpc PushSignals(stream SignalPoint) returns (Empty);    // name, zone, at_ns, value, confidence, counter
  rpc Advance(Tick) returns (stream ControlVerdict);      // timer checks: not provided, applied too long
  rpc ApplyContract(ContractSource) returns (Contract);   // kind=hpa|nodepool|openslo|contract, raw object bytes
}
```

`Call` and `ControlVerdict` are the existing Rust types (`filter.rs:34`, `control.rs:82`) as protobuf messages. `plausibility-kube` calls `Advance` once a second. Changes in the Rust code:

- zones are discovered from signals, not hard-coded;
- `split_target` splits on the last `.`;
- `SignalStore` takes pushed points, and keeps its 120 s staleness rule.

## Karpenter

### Contract from a NodePool

```yaml
# input                                   # derived contract (abridged)
apiVersion: karpenter.sh/v1               controller: {id: karpenter/default, kind: automated,
kind: NodePool                                         version: "1.15.0",
metadata: {name: default}                              plan: {kind: nodepool, version: <nodepool-hash>}}
spec:                                     signals: [k8s.pods.pending (zone, min 0.6),
  disruption:                                       k8s.node.requested_cpu (zone, min 0.6)]
    consolidationPolicy:                  actions:
      WhenEmptyOrUnderutilized              - provision: {direction: up,
    consolidateAfter: 1m                        blast_radius: {max_amount: <room under limits.nodes>},
    budgets:                                    expected_effect: {signal: k8s.pods.pending, down,
      - nodes: 10%                                deadline_s: 300}}
      - nodes: "0"                          - consolidate: {direction: down,
        schedule: "0 9 * * mon-fri"             blast_radius: {max_fraction: 0.10,
        duration: 8h                              schedules: [{cron: "0 9 * * mon-fri",
        reasons: [Underutilized]                    duration_s: 28800, max_amount: 0}]},
  limits: {cpu: "1000", nodes: "50"}            readiness: {settle_s: 60},
                                                conflicts_with: [provision], conflict_window_s: 300}
                                            triggers: [{condition: k8s.pods.pending > 0 for 30 s,
                                                        expect: provision within 60 s}]
                                            enforcement: report
```

- **Budget reasons:** a budget with `reasons` applies only to the actions they name: `Underutilized` and `Empty` → `consolidate`, `Drifted` → `drift`. A budget without `reasons` applies to all disruption actions.
- **Expiry:** `expireAfter` and `terminationGracePeriod` give `expire` its useful window and `max_duration_s`.
- **Limits without `nodes`:** the room is computed from `cpu` and `memory`, using `karpenter_nodepools_usage`.
- **No limits:** the blast radius is unset and the contract notes it.

### The ten control hazards for Karpenter

| Hazard | Karpenter case | Evidence |
| --- | --- | --- |
| Not provided | Pods pending, no NodeClaim: limits reached, requirements unsatisfiable, Karpenter down | `k8s.pods.pending` trigger; `karpenter_nodepools_usage` vs. `limit` |
| Unsafe action | Consolidation beyond the budget; provisioning past limits; provisioning for pods that are pending for a non-capacity reason (unbound PVC, affinity), judged on low-confidence pending data | Webhook blast radius; confidence of `k8s.pods.pending` |
| Too early | Consolidating before `consolidateAfter`, or while a rollout of pods on the node is in progress | Readiness `settle_s`; rollout status from watch |
| Too late | A node becomes Ready after HPA has already scaled down and the pods are gone, leaving an empty node | `useful_window_s`; pending count at Ready time |
| Wrong sequence | A replace consolidation deletes the old node before the replacement is Ready | `requires_prior` on `consolidate` (replacement Ready) |
| Stopped too soon | A NodeClaim launched but never registered, and was removed after Karpenter's registration timeout | Expected effect unmet; launch-failure counter |
| Applied too long | Provision–consolidate loops on one pool | `max_repeats` per window across both actions |
| Conflicts | HPA scales out in a zone while Karpenter consolidates there; Cluster Autoscaler and Karpenter both managing nodes; two NodePools matching the same pods without distinct weights | `conflicts_with` across controllers; importer check across NodePools |
| Coordination | NodePool edited (hash changed) during a disruption; Karpenter version skew against its CRDs | Plan version at decision time vs. in-flight actions |
| Degradation | Drift and expiry never exercised; scheduled budgets never in force | `exercise.max_age_days` |

### Model filter for Karpenter and HPA

- **Model mismatch:** time from `provision` to node Ready, and to pods bound, per zone and instance family, is learned from history; a run of launches far outside it is a mismatch. For HPA, the expected fall in per-pod CPU after `scale_out`.
- **Missing updates:** the EC2NodeClass AMI or the cluster version changed while the NodePool did not (drift expected but not seen).
- **Updates too rapid:** NodePool or HPA edited faster than their effects can be seen (`time_constant_s`).
- **Coordination:** HPA `behavior` and NodePool `consolidateAfter` that fight each other: HPA scales in after 300 s, then Karpenter consolidates after 60 s, then HPA scales out. This is flagged as a model hazard on both controllers.

## Simulator

`[cluster]` in a scenario turns on the capacity layer. Without it nothing changes, and the 26 golden runs stay byte-identical.

```toml
[cluster]
node_cpu = 4.0                  # allocatable per node
pod_cpu = 0.5                   # request per instance of each component
nodes_per_zone = 3
hpa_reads = "telemetry"         # or "model" (today's behaviour)

[cluster.karpenter]
batch_s = 10                    # Karpenter's batching window
launch_s = { median = 45, p99 = 120 }
consolidate_after_s = 60
budget_nodes = "10%"
limit_nodes = 30
```

- **Model:**
  - pods are the existing component instances, each with a request;
  - a first-fit-decreasing scheduler places them;
  - unplaced pods are pending;
  - the simulated Karpenter launches nodes for pending pods after the batching window and consolidates under-used nodes within budgets.
- **New truth records:** `node` (create, ready, delete) and `pod_pending`. Actions are logged as today, with `controller = "karpenter"`.
- **New faults:** `launch_failure` (zone, duration), `spot_interruption` (count), `metrics_stale` (metrics-server keeps serving a frozen window), `metrics_down`, `nodepool_limit`, `zone_label_mismatch`.
- **New scenarios,** each with a clean twin for false positives:
  - `k8s-metrics-stale`: HPA scales in on frozen CPU;
  - `karpenter-ice`: zone b cannot launch;
  - `karpenter-churn`;
  - `karpenter-budget`;
  - `hpa-karpenter-conflict`;
  - `spot-interruption`;
  - `nodepool-limit`;
  - `zone-label-mismatch`.

## Packaging and tests

- **Image and manifests:** image `ghcr.io/adrianco/plausibility-kube`, distroless static, amd64 and arm64. `deploy/kubernetes/kube/` holds the namespace, RBAC, Deployment, Service, ValidatingWebhookConfiguration and Lease.
  - RBAC: read pods, nodes, events, HPAs, Deployments, StatefulSets, NodePools and NodeClaims; create Events; patch its own webhook configuration's `caBundle`.
  - Overlays: `report` (the default: watch, scrape, webhook) and `adapter` (adds the APIService proxy; it saves and restores the existing APIService).
- **Unit tests:** importers (NodePool fixtures, including budgets with schedules and reasons); signal derivation from informer fixtures; adapter proxy against a fake upstream; webhook handlers.
- **envtest:** a real API server with webhook registration, scale-subresource requests, and Karpenter CRDs installed.
- **kind,** extending `kind-test.sh`: metrics-server, a sample Deployment with an HPA, Karpenter CRDs but no controller, and NodePools and NodeClaims created by the test. It checks:
  - verdict metrics carry the five labels;
  - Events appear on the HPA target;
  - admission warnings appear in report mode;
  - one enforce-mode contract denies a scale beyond its blast radius;
  - the adapter proxies a value from a fake upstream adapter.

## EKS (later milestone)

Run only with the owner's AWS account and go-ahead for each session. Purpose: what kind and the simulator cannot reproduce.

- **Cluster** (`deploy/eks/`):
  - an eksctl `ClusterConfig`;
  - a managed node group of two small instances for system pods;
  - Karpenter with the AWS provider and its SQS interruption queue, installed with its Helm chart following Karpenter's getting-started guide;
  - metrics-server and kube-state-metrics;
  - plausibility in report mode;
  - a sample HTTP service with an HPA on CPU and on a custom throughput metric, driven by a load generator.
- **Webhook reachability:** the EKS control plane must reach the webhook port. Serve on 443, or open the port where nodes do not use the cluster security group.
- **Audit logs:** EKS writes audit logs only to CloudWatch Logs. `plausibility-kube --audit-source=cloudwatch` reads them with `FilterLogEvents` under EKS Pod Identity. This is the only AWS-specific code.

| Experiment | How | Expected |
| --- | --- | --- |
| E0 Clean | 24 h of diurnal load | False positives within ACCEPTANCE criterion 12's bound (at most 0.1% of samples) and no control-hazard flags |
| E1 Insufficient capacity | NodePool restricted to one scarce instance type in one zone | Not provided / stopped too soon on `provision`; launch-failure evidence |
| E2 Spot interruption | AWS Fault Injection Service `aws:ec2:send-spot-instance-interruptions` | Involuntary: allowed, not flagged as a control hazard; replacement timing learned |
| E3 Metrics outage | metrics-server scaled to 0 for 10 min, then frozen | `MISSING` and HPA blind; adapter hold in an enforce namespace prevents the scale-in |
| E4 Churn | Load oscillating at about `consolidateAfter` | Applied too long / conflicts between HPA and Karpenter |
| E5 Limit | Load beyond `limits` | Not provided, attributed to the limit |
| E6 Edit during disruption | NodePool edited mid-consolidation | Coordination |

- **Cost controls:**
  - every resource tagged `plausibility-test`;
  - a teardown script, run at the end of every session and checked by listing tagged resources;
  - an AWS Budgets alarm;
  - Karpenter `limits` set low;
  - spot capacity for experiment nodes.
- **Before each session:** the owner is given an estimate.
