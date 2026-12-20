# Acceptance criteria

Agreed 10 December 2026 for the mission "Build and optimize plausibility tooling", starting from [DESIGN.md](DESIGN.md). Scope is milestones 1 to 8.

## A. Product definition

1. `docs/PRFAQ.md` defines the released product: press release, customer and internal FAQ, and explicit in-scope and out-of-scope lists that the build is checked against.
2. `docs/adr/NNNN-*.md` records each hard-to-reverse decision: verdict wire format, Rust reference with native Go port, golden-corpus conformance, spike ladder, fail-open behaviour, hot/cold path interface, ruVector crate selection (after verifying each builds), visualizer stack, control contract schema, and each DESIGN.md open question that gets resolved.
3. `docs/spec/` specifies the verdict format and threshold rules precisely enough to implement from.

## B. Simulator (M1)

4. Payment system model (customer, API, fraud gateway, payment service) across three zones, with one injector per sensor-metric hazard.
5. All scenarios from DESIGN.md: ten single-hazard, zone failure with retry storm, stale dashboard, canary version mismatch, slow leak, clean run; plus control and model hazard scenarios (conflicting action, stale runbook, wrong bottleneck assumption).
6. Deterministic from a seed (byte-identical output across runs) and faster than real time.
7. Emits OTLP (live or to file) and a ground-truth log; scores verdicts as detection rate, false-positive rate and time to detect per hazard.
8. Recorded runs are checked in as the golden corpus.

## C. Hot path (M2, M3)

9. `plausibility-core` (Rust, no dependencies): the seven hot-path checks, timer wheel, and four-rung spike ladder with visible suppression and preserved counts.
10. Native Go port passes the same golden corpus with identical verdicts, packaged as an OpenTelemetry Collector processor that builds with `ocb` and runs against simulator traffic.
11. p99 under 1 µs per sample at 100k series, and zero allocations per sample in steady state, in both Rust (counting allocator) and Go (`testing.AllocsPerRun == 0`), measured on the development Mac.
12. At least 95% detection for each hot-path hazard (1, 3, 5, 6, 7, 8, and the bounds part of 4); at most 0.1% false-positive samples on the clean run.
13. Fail-open is tested: internal error, overload and cardinality cap all pass samples with the `unchecked` flag.

## D. Cold path (M5)

14. Topology graph on `ruvector-graph`; cross-signal checks for hazards 2, 4 and 9 on `prime-radiant` and `ruvector-perception`, or an ADR recording why a crate could not be used and what replaced it.
15. Similarity clustering of near-duplicate error and alert templates, with cluster ids fed back to the hot path.
16. At least 80% detection for hazards 2, 4 and 9 in their scenarios.
17. With the cold path down, the hot path continues and sets `unchecked` for hazards 2, 4, 9 and 10 (tested).

## E. State memory and canaries (M6)

18. Synthetic canary signals injected by the simulator and verified on arrival.
19. Learned per-series baselines and drift detection; hazard 10 detected in the slow-leak scenario with at least 80% detection.
20. Operator feedback recorded and used to adjust confidence, via ruVector learning components where they work.

## F. Control filter (M7)

21. Control contract schema (JSON Schema) with simulated autoscaler, AI controller and operator declaring contracts.
22. Control filter built on ruVector's coherence gate (`cognitum-gate-kernel`, `mcp-gate`) returning allow, hold or deny with a flag per control hazard, placed as a proxy in front of AI agent MCP tool calls.
23. At least 80% detection on the control-hazard scenarios.
24. Measured answer to whether `cognitum-gate-kernel` runs in-process in Go through a WASM runtime, and at what latency.

## G. Model filter (M8)

25. Expected-effect tracking and prediction error per controller from action and outcome history, flagging the model hazards in DESIGN.md.
26. The wrong-bottleneck-assumption scenario is detected.

## H. Visualization (M4, extended through M8)

27. Local web view for development: topology, signal timeline, spike ladder, scoreboard and filter health, live over WebSocket and in replay from a recorded run. Control and model verdicts shown once M7 and M8 land.
28. Grafana and Prometheus validation: the Collector with the plausibility processor exports to Prometheus, and a provisioned Grafana dashboard shows confidence and hazard flags from verdict attributes, agreeing with the simulator scoreboard.

## I. Optimization and process

29. Benchmarks before and after every optimization, with profiler evidence.
30. Work is coordinated through a ruflo swarm, with tasks, ownership and memory recorded there; the ruVector brain is consulted before each design phase.
31. ruVector contributions are developed in a fork of `ruvnet/ruvector` under `adrianco`, with simulator evidence, and opened as draft PRs only after confirmation for each.
32. Work happens on a feature branch with a commit per milestone; nothing is pushed to a remote without asking.

## J. Verification

33. A Lean 4 executable model of the hot-path specification in `spec/lean`, with machine-checked proofs of: suppression accounting (emitted plus suppressed equals received), counts and sums preserved by summaries, fail-open (no sample dropped without a verdict), determinism, and soundness and completeness of each hot-path hazard check against its definition. Any property not yet proven is listed as such, never silently dropped.
34. Differential testing: the Lean model, Rust and Go produce identical verdicts on the golden corpus and on at least 10 million randomly generated streams.
35. Kani proofs that the Rust `observe()` cannot panic, overflow or index out of bounds.
36. loom tests for the threshold swap and the sharded series map.
37. An ADR choosing integer or fixed-point arithmetic for the hot path, so that verdicts are provable and bit-identical across languages.

## K. Kubernetes and Karpenter (M9 to M14, ADR 22)

Added 20 December 2026. Design in [spec/kubernetes.md](spec/kubernetes.md).

38. Contract schema version 2: `enforcement` (report by default, per contract and per action) and `blast_radius.schedules`. Version 1 contracts stay valid and mean report.
39. `plausibility-control serve`: a gRPC service with `Evaluate`, `RecordExecuted`, `PushSignals`, `Advance` and `ApplyContract`. Zones are discovered from signals, not hard-coded. The golden corpus is unchanged by the refactor.
40. A Karpenter NodePool importer (`karpenter.sh/v1`): limits, disruption budgets with reasons and schedules, `consolidateAfter`, `expireAfter`, and the plan version from `karpenter.sh/nodepool-hash`. Tested on fixtures, including a NodePool with no limits and overlapping NodePools.
41. Simulator capacity layer, opt-in by `[cluster]`: nodes, pod requests, scheduler, pending pods, a simulated Karpenter, and `hpa_reads = "telemetry"`. The existing 26 golden runs stay byte-identical (Lean = Rust = Go).
42. The eight new scenarios in the spec, each with a clean twin, are added to the golden corpus. Each injected control or model hazard is detected, and the clean twins raise no control-hazard flags.
43. `plausibility-kube` `watch` and `scrape` roles: the Kubernetes signals and Karpenter metrics in the spec, judged by `go/core`, with verdict metrics carrying the five labels. Topology for the cold path is derived from the object graph. Leader election with one standby.
44. Admission webhook: report mode returns warnings, audit annotations and Events, and never denies; enforce mode (opt-in) denies; involuntary disruptions are always allowed. It fails open (`failurePolicy: Ignore`, control-service deadline) and this is tested with the control service stopped.
45. Metrics adapter proxy for `custom.metrics.k8s.io` and `external.metrics.k8s.io`: passes through in report mode; `hold` returns an error for the flagged metric and `fallback` serves the last plausible value; it passes through with no verdict. Install saves and restores the existing APIService.
46. Image `plausibility-kube` and `deploy/kubernetes/kube` (report overlay as default, adapter overlay), built by the release workflow.
47. The kind end-to-end test covers the webhook (report and one enforce denial), Events, verdict metrics and the adapter proxy, with Karpenter CRDs installed and no Karpenter controller. It runs in CI.
48. Fail-open and overhead: webhook p99 latency under 50 ms in the kind test; the adapter adds under 10 ms p99 to a metric read.
49. EKS (owner's account, owner's go-ahead per session): experiments E0 to E6 from the spec run with Karpenter's AWS provider, results recorded in an ADR 22 amendment, and every session ends with the teardown check showing no tagged resources left.
