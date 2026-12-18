# Cold path design (M5)

Version 5 · 12 December 2026 · crate `plausibility-memory` (version 1: M5; version 2 adds hazard 10, M6; version 3 adds planned drains and generated absent rules, issue #1, ADR 18; version 4 removes most false positives, ADR 19, and adds held-out results; version 5 adds the gRPC service and the Go client, ADR 8 amendment)

Non-normative design note for the cold path: what it reads, what it decides, what it publishes, and which ruVector crate does each part. The interface to the hot path is fixed by ADR 8 and by `hot-path.md` section 8 (cold-path flags); nothing here changes hot-path semantics.

## Sources consulted (criterion 30)

The ruVector brain (`search_ruvnet`) was asked how `ruvector-graph`, `prime-radiant`, `ruvector-perception`, `ruvector-core` and the cluster crates are meant to be used. It returned the crates' `GROUND_TRUTH.md` summaries (exports, dependencies, stub markers), which were then checked against source at the pinned commit `36563ff`:

| Crate | Source relied on | What it offers |
| --- | --- | --- |
| `ruvector-graph` 2.3.5 | `crates/ruvector-graph/src/graph.rs` (`GraphDB::create_node`, `create_edge`, `get_outgoing_edges`, `get_incoming_edges`, `get_nodes_by_label`), `node.rs` (`NodeBuilder`), `edge.rs` (`EdgeBuilder`), `types.rs` (`PropertyValue`) | In-memory property graph with label and adjacency indexes. Builds with default features off (no storage, async or SIMD). |
| `prime-radiant` 0.1.0 | `crates/prime-radiant/src/coherence/engine.rs` (`CoherenceEngine::add_node`, `update_node`, `add_edge`, `add_edge_with_maps`, `compute_energy`), `RestrictionMap` (matrix and bias), `energy.rs` (`CoherenceEnergy`, `EdgeEnergy`) | Sheaf-Laplacian residual energy `w·|ρ_u(x_u) − ρ_v(x_v)|²` per edge and in total, cached by fingerprint. Default features (none) suffice; it pulls `ruvector-core` without default features. |
| `ruvector-perception` | `crates/ruvector-perception/src/absence.rs` (`SequenceMonitor`, `Absence`), `state.rs` (`WorldState`, `Reading`), `engine.rs` (`DeltaEngine`), `modality.rs` | Contrastive absence (an expected continuation that does not arrive by a deadline), and a delta engine keyed by a fixed set of six physical modalities. |
| `ruvector-core` 2.5.2 | `crates/ruvector-core/src/vector_db.rs` (`VectorDB::new`, `insert`, `search`), `types.rs` (`DbOptions`, `SearchQuery`, `VectorEntry`), `embeddings.rs` (`HashEmbedding`) | Vector store and nearest-neighbour search; `memory-only` feature with a `memory://` path avoids files. `HashEmbedding` is documented as a non-semantic placeholder. |
| `ruvector-cluster`, `ruvector-cluster-rag` | `crates/ruvector-cluster/README.md`, `crates/ruvector-cluster-rag/src/lib.rs` | Shard placement across nodes, and batch k-means retrieval benchmarks. Neither clusters a stream of templates online; not used. |

## Inputs

The cold path consumes, in stream-time order:

1. **Hot-path output records** (`sample`, `run`, `summary`, `missing`), copied off the hot path in micro-batches (default 1 s of stream time) through a bounded ring that drops the oldest batch when full and counts it (ADR 8). Values come from these records, never from the input stream directly.
2. **Declared topology and context** from the simulator's truth file (ADR 12): `series` (name, zone, component, kind, interval, attributes), `edge` (component graph), `action` and the deploy-system events `rolling_deploy`, `process_restart` and `pod_replace`, control `action` records of the real controllers (autoscaler, AI agent, operator; never the simulator's `chaos` injector), `log` (template bodies), and `attrs` (attribute changes, a new extension, see below). Each record is released to the cold path only when stream time reaches its start, and only facts a real system would know at that moment are used (for example the start of a restart, never its recorded end). `injection` records are never read.

## Components (traits, ADR 10)

| Trait | Job | Backed by |
| --- | --- | --- |
| `Topology` | Series and component nodes, `measures` and `calls` edges; neighbour and peer queries | `ruvector-graph` `GraphDB` |
| `Coherence` | Residual energy between related measurements | `prime-radiant` `CoherenceEngine` |
| `Absence` | Expected restart gaps: a stop that should be followed by a resume within a deadline | `ruvector-perception` `SequenceMonitor` |
| `Clusterer` | Near-duplicate template clustering | `ruvector-core` `VectorDB` (flat, in memory) with a token and character n-gram hashing embedder of our own |

## Checks

All three cross-signal checks use the same shape: each measurement becomes a node in a `prime-radiant` sheaf graph whose state is the measurement relative to its own learned baseline, and related measurements are joined by edges. A change shared by related signals (diurnal load, a real outage) leaves edge residuals small; a change in one signal alone makes every edge around it incoherent. A signal is flagged only when it is the odd one out: its edges are incoherent and its neighbours agree with each other. Baselines learn only while a signal is coherent, so a persistent fault is not absorbed into the baseline.

- **Hazard 2, zeroed.** Gauges only (counters reset to zero legitimately at a declared epoch; deltas are often zero). Node state `v / baseline`. A gauge is zeroed when it reads exactly 0 for at least two consecutive samples, its baseline is established (at least 8 non-zero samples, under 5 % zeros), and the mean energy of its edges to non-zero neighbours is at least 0.5 with at least two such neighbours. Neighbours (from the topology graph): other gauges of the same component and zone, and flow gauges (`throughput_rps`, `load_rps`) of components it `calls` or is called by in the same zone; at least one of them must be a non-zero flow. Not the same metric in other zones: a zone whose traffic was shifted away reads zero everywhere, rightly (version 2 of this note listed other zones; the code never used them, and ADR 18 keeps the code's rule).
- **Hazard 9, coordination.** Two checks. *Values:* node state `log10(v / baseline)` for every positive gauge reading (cumulative counters are excluded: their levels differ by start time and reset at restarts); edges join the same metric of the same component across zones and pods. A series is flagged when all its peer edges differ by at least one decade (a unit or scale mismatch) while at least one pair of its peers agrees. *Metadata:* a series whose agent version, schema version or unit differs from the majority of its peers is flagged.
- **Hazard 4, corrupted (cold part).** Redundant measures of the same flow through a component in a zone: the rate of `requests_total` (over at least 10 s), the component's `throughput_rps`, and the upstream component's `throughput_rps`. Node state `log10(rate / baseline)`. The odd one out by more than 0.1 decade (26 %) is flagged. The hot path already flags bounds, steps, NaN and future timestamps.

Flags are published per series as `cold_flags` with `cold_valid_until_ns = now + 10 s`. Tables are republished at a batch boundary when any series' flags or configuration change, and at least every 5 s so validity never lapses while the cold path is up.

## Stuck-at values

A series that keeps reporting the same value, on time and in range, while what it measures moves: typically after a relabel or agent change has moved the live data to a new series and left the old one emitting its last value. It is hazard 2's sibling for a non-zero value, and every hot-path check passes it. Found with the basic simulation's case 11 (ADR 17), where the earlier checks flagged it weakly: `COORDINATION` on one record at the relabel, `DEGRADATION` from value drift 49 s later.

`plausibility-memory/src/stuck.rs`. Per gauge, the cold path counts readings exactly equal to the one before (`same_run`, reset on any change) and in total. A gauge is **stuck** when:

- its current run of equal readings is at least `stuck_run` (10) long, its value is not zero (zero is hazard 2's), and it is a `metric` gauge, active;
- it normally varies: at least `min_samples` (8) readings compared before the run, under 5 % of them repeats (gauges that are often constant, such as instance counts, never qualify);
- at least one related series (colocated, adjacent by `calls`, or a peer in another zone or pod) that normally varies changed at its latest reading.

A stuck series gets `DEGRADATION` (the sensor has stopped tracking what it measures), and also `COORDINATION` when the run began within `stuck_attrs_window_ns` (10 s) of a change to the series' own attributes (`attrs` context: a relabel rule, agent, schema or unit change), since the change and the series' consumers then disagree. The flag holds while the run lasts and clears at the next changed reading. `--checks` accepts `stuck`.

On the scenarios in "Results" (11 scenarios × 5 seeds) the check changes nothing: detections and false-positive counts are identical with and without it (12 December 2026). On basic-simulation case 11 it flags `COORDINATION` from the relabel and `DEGRADATION` 10 s after the freeze.

Measured on the same day, slow-leak's false-positive count was 586 samples (3.75e-4) with or without the stuck check, and also at `934dd72`, not the 68 recorded under "Hazard 10" below. The cause was found later the same day: see "False positives, December 2026" (version 4).

## Restart gaps

The hot path cannot clear a flag the cold path dislikes, so restart gaps are handled in two ways:

1. **Prevention (configuration).** When a deploy is announced (`rolling_deploy` at its start, or a `deploy` action or `process_restart` at the moment the process stops), the cold path republishes the affected series with `stale_factor` raised so that `stale_factor × expected_interval ≥ 15 s + 2 × expected_interval`, for the planned rollout window plus 15 s. Only configuration changes; the hot path's rules do not. The cost is that a genuinely missing series of the deploying component is detected up to 15 s later during the rollout.
2. **Explanation.** Every `missing` record that still occurs is matched against a `SequenceMonitor` (`stop → resume`, deadline 15 s + 2 intervals) opened for the series at the stop. A gap whose series resumed within the deadline is written to `explanations.jsonl` as explained by that event; a gap the monitor reports as an `Absence` is left unexplained (a real outage during a deploy).

## Planned drains

A planned drain to zero is announced as a control action, like a deploy. It opens an expected-zero window on its target's series (`drain.rs`, ADR 18).

### Action format

The window is driven only by `TruthRecord::Action` records, which reach the cold path through `Context` as `Ctx::Control` at `at_ns`. A simulation can therefore open and close windows with hand-written truth records passed to `ClosedLoop::new` (or `ColdPath::new`), with no other input:

```json
{"kind":"action","controller":"operator","action":"shift_traffic","target":"payment.a","at_ns":800000000000,"params":{"weight":0.0,"deadline_s":900}}
{"kind":"action","controller":"operator","action":"restore_traffic","target":"payment.a","at_ns":1100000000000,"params":{"weight":1.0}}
```

| Field | Values |
| --- | --- |
| `controller` | Any real controller. `chaos` (the simulator's fault injector) is never read. |
| `action` (opens) | `shift_traffic` when `params.weight` is absent or ≤ 0 (a partial shift opens nothing); `scale_to_zero`; `scale_in` with `params.replicas` (or `params.to`) ≤ 0 |
| `action` (closes) | `restore_traffic` closes any open window on the target; `scale_out` closes only scale-to-zero windows |
| `target` | `zone.<zone>` for the whole zone, or `<component>.<zone>` for one service. A zone restore also closes service windows in that zone. |
| `params.deadline_s` | Restore deadline in seconds after the open (default 7200 s, the contracts' `shift_traffic` `max_duration_s`) |

A repeated open of a target that is already open is the same drain.

### What the window does

The window's series are the target's series. For a single service, they also include the series of components it alone calls in its zone (draining `fraud.c` also empties `payment.c`). Its peers are the other zones' series, which take the moved traffic.

- **Explained flags.** `ZEROED`, `COORDINATION` and flow `CORRUPT` on the window's series are not published while it is open, nor for `drain_settle_ns` (30 s) after the restore. Flow `CORRUPT` stays unpublished until `flow_relearn_ns + 2 × rate_window_ns` (200 s) after the restore. On peers, flow `CORRUPT` is not published for 200 s after the open and after the restore. Each flag episode is written once to `explanations.jsonl` with `verdict: "explained"` and `cause_action` (`"shift_traffic payment.a"`), as restart gaps are. The checks keep running, and baselines are not reset.
- **Step to zero and back.** While the drain explains a series (open, or within `drain_settle_ns` after the restore), the published table sets that series' `max_step` to +inf. The step to zero and the step back would otherwise be hot-path `CORRUPT` (a gauge moving further than `max_step` in one reading); the range bounds still apply. Found with the basic simulation's case 12 (ADR 17).
- **Gaps.** A `missing` record of a window's series that no restart explains is written as explained by the drain.
- **Staleness.** For a scale-to-zero window, the target's `stale_factor` is raised to cover the window up to its declared deadline. Past the deadline, `MISSING` is raised again. If the host retires the series (its pods are gone), a later sample starts it again in the cold path, as in the hot path.
- **Zero counts.** Zero readings and samples counted while drained are discarded at the restore, so a drain does not disable hazard 2 on the series for hours afterwards.
- **Forgotten drains.** Each window runs a `ruvector-perception` `SequenceMonitor` (`drain -> restore`, the declared deadline). An overdue restore is reported as an absence: the window's `overdue_ns` is set, a record with `record: "drain"`, `verdict: "overdue"` is written to `explanations.jsonl`, and the overdue gauge goes to 1. The flags stay explained, because the target is still drained; the alert is about the missing restore.
- **Read-only access.** `ColdPath::drain_windows()` returns every window in order (`target`, `zone`, `component`, `series`, `peers`, `opened_ns`, `closed_ns`, `deadline_ns`, `overdue_ns`). `ColdPath::in_drain_window(series, now)` says whether a series is the target of a window open at `now`. `ColdPath::drain_gauges(now)`, `drain_exposition(now)` and `drain_stats()` cover the gauges and statistics.
- **Gauges.** `plausibility_drain_active{component,zone}` and `plausibility_drain_overdue{component,zone}` are 0 or 1. A whole-zone drain sets every component of the zone. `plausibility-cold run` writes `drains.jsonl` and `drain-metrics.prom` (the gauges at the end of the run). `--no-drain-policy` raises the flags instead of explaining them; windows, gauges and the monitor still run.

### Generated absent rules

`plausibility-control rules --contracts contracts/sim --scenario scenarios/clean-run.toml --out deploy/prometheus/rules/plausibility-absent.yml` expands each contract signal (`{component}` and `*` as globs; non-metric reads such as `dashboard:payments` skipped) over the declared topology. Per-pod series are left out. It writes:

| Alert | Expression | `for` |
| --- | --- | --- |
| `PlausibilitySignalAbsent` (33) | `absent_over_time({__name__=~"<name>(_[a-z]+)?",zone="z"}[max(3 intervals, 60 s)]) unless on(zone) (max by (zone) (plausibility_drain_active{component="c",zone="z"}) == 1)` | 60 s |
| `PlausibilityCanaryAbsent` (3) | `absent_over_time` of each zone's `canary.value` | 60 s |
| `PlausibilityFilterDown` | `absent(otelcol_processor_plausibility_samples{signal="metrics"})` | 60 s |
| `PlausibilityDrainOverdue` | `max by (component, zone) (plausibility_drain_overdue) == 1` | 60 s |
| `PlausibilityDrainTooLong` | `max by (component, zone) (plausibility_drain_active) == 1` | 7200 s |

With `--test-out`, it also writes a `promtool test rules` file for a simulated run. The input series are the expected series sampled every 15 s: present from a sample until a `missing` record or a retire (the Collector's staleness marker), plus the cold path's drain gauges. At each `--eval` or `--expect` time, exactly the expected alerts must fire. `deploy/check.sh` (and `deploy/check.sh --rules-only`) checks the committed rules against the generator, runs `promtool check rules`, and runs these tests for the three scenarios below.

The Collector processor emits a `NoRecordedValue` point on a series' exported points when `MISSING` fires (`stale_markers`, default on), so Prometheus drops it at once instead of after the exporter's five-minute `metric_expiration`.

### Results (5 seeds each, `plausibility-cold assess --seeds 1-5`)

Detection and false-positive samples with the full cold path, default checks. In the "no drain policy" column, `--no-drain-policy` is set: windows are tracked but flags are raised.

| Scenario | Expected | Cold path, drain policy | No drain policy |
| --- | --- | --- | --- |
| never-appears | no `MISSING`; absent rules fire | `missing` 0/10 detected by the hot path, as designed; 0 `MISSING` flags; 7 false-positive samples (2.0e-5, one seed's `DEGRADATION` on a log series, as in clean-run) | same |
| planned-drain | no unexplained flags | 133 (3.8e-4): 83 are `DEGRADATION` value drift on payment latency in the zone that took the moved load (hazard 10 is not among the flags a drain explains; its value baselines are relearned only for the drained component), and 50 are one flow `CORRUPT` in seed 4 outlasting the 200 s settle after the scale-out of `fraud.c`. 0 `ZEROED`, `COORDINATION` or `MISSING` | 4 693 (1.3e-2): `ZEROED` on the drained `payment.a` throughput (the single-service gap the issue names), flow `CORRUPT` after every restore until the relearn, and the scale-to-zero gaps |
| forgotten-drain | overdue alert | 16 (4.5e-5), `DEGRADATION` on a log series; the overdue absence reported in 5/5 seeds, 600 s after the drain | 1 227 (3.5e-3) |
| zone-failure-retry-storm | (existing) | zeroed 5/5, too_rapid 10/10; 50 (1.4e-4) | 309 (8.7e-4) |

On `planned-drain`, 5 seeds, the drain explains 115 `CORRUPT`, 11 `ZEROED` and 11 `COORDINATION` episodes and raises none of them. The AI SRE agent's `shift_traffic zone.a` in `zone-failure-retry-storm` is a declared drain too. Its flow transients after the restore (the "flow disagreement after traffic is restored until the 180 s relearn" above) are now explained: 316 false-positive samples become 50 (the base commit, rerun, gives 316). Its zeroed detection is unchanged at 5/5, because the zeroing starts before the agent shifts traffic.

Alerts (`deploy/check.sh --rules-only`, promtool, seed 1):

- **never-appears:** `PlausibilitySignalAbsent{signal="payment.latency_ms",zone="c"}` and `PlausibilityCanaryAbsent{zone="c"}` fire from the first minute (asserted at 600 s and 1700 s), and nothing fires at 30 s.
- **planned-drain:** nothing fires at 200, 450, 950, 1400, 1450, 1530 or 1750 s. With the drain gauge removed from the rules, three `PlausibilitySignalAbsent` alerts for `fraud.c` fire at 1450 and 1530 s (checked by hand).
- **forgotten-drain:** nothing at 900 or 1210 s; `PlausibilityDrainOverdue{component="fraud",zone="c"}` at 1500 and 1750 s.

The existing scenarios' numbers in this note are unchanged by this version, rerun on 12 December 2026 with 5 seeds each. That covers detection (zeroed 20/25, coordination 20/20 and 15/15, corrupt 25/25, hazard 10 15/15, 20/20 and 5/5) and false-positive samples: clean-run 14, messy-clean 261, single-zeroed 7, single-coordination 7, canary-version-mismatch 7, single-corrupt 32, single-corrupt-redundant 43, single-degradation 540, pipeline-degradation 13. The one change is zone-failure-retry-storm, 316 to 50, explained above. slow-leak gives 586 here and also at the base commit `934dd72`, not the 68 in the hazard 10 table below; the cause is in "False positives, December 2026". Version 4 changes these numbers (planned-drain 133 to 0, zone-failure-retry-storm 50 to 4).

## False positives, December 2026 (version 4, ADR 19)

Each remaining false-positive group was traced to one check, series and time with the run outputs (`output.jsonl`, `drift.jsonl`, `canaries.jsonl`) and a temporary trace of the flow check's triad states.

| Scenario (5 seeds) | Before | After | Where they were | Cause | Fix |
| --- | --- | --- | --- | --- | --- |
| slow-leak | 586 | 35 | 518 in seed 4: `payment.latency_ms` zone b, `DEGRADATION` from the injection's end (10 200 s) to the end of the run | Value drift: the latency's baseline had been relearned (as a step) during the 40 % drift; when the injection ended the value stepped back to agreement with its peers, which read as a drift the other way, inside the same alarm episode, so it was never classified as a step | A value alarm towards agreement (0), with the reading nearer 0 than the baseline, is a recovery: relearned as a step, not flagged |
| slow-leak, 68 against 586 | | | | Commit `9d531fd` (between M6 and `934dd72`) made `St::active` use `saturating_sub` to fix a debug-build overflow. `h10_peer_relative` judged peers active at the series' previous sample time, `i64::MIN` on its first sample: the old release build wrapped (peers inactive), the new one saturated (peers active). One extra value observation per series moved a baseline's learning window in seed 4 so that it was relearned mid-drift (the cause above). Restoring the wrapping arithmetic gives 9 in seed 4 and 68 in all | Peers are now judged at the current sample's arrival time |
| single-degradation | 540 | 15 | 461 in seed 3: `payment.latency_ms` zone c from the injection's end (3 000 s), `DEGRADATION` | As slow-leak | As slow-leak |
| messy-clean | 261 | 68 | 181 in seed 4: two zone-c pod series (`payment.pod.cpu_pct`, `payment.pod.errors_total`), lag `DEGRADATION` from 2 460 s to the end; 26 on log series (interval drift) | After the clock correction at 2 400 s most zone-c series' lag stepped and was relearned; these pods' lag sigma was larger, so the 350 ms shift was 2 to 3 sigma, not a step | Path steps: a lag drift alarm is a step when 3 or more other series on the agent's path stepped the same way within 60 s (or `step_len + 4` intervals). No interval baseline for log series (their spacing follows what they log) |
| messy-clean, remaining 68 | | | 60 `MISSING` at the first zone of each rollout, 1 `INFREQUENT`, 7 lag `DEGRADATION` on a log series in seed 3 | `MISSING`: the hot path keeps the staleness deadline armed by the sample before the deploy announcement, so a stop announced at the moment it happens is reported (all explained in `explanations.jsonl`, as in version 1). Changing that is a hot-path change | Not fixed |
| zone-failure-retry-storm | 50 | 4 | At the outage's onset (600 s): `COORDINATION` on `api.latency_ms` zone a (20), flow `CORRUPT` on zone-a `requests_total` (17); interval `DEGRADATION` on zone-a error logs after recovery (12) | Latency (1 s interval) jumps tenfold before the colocated CPU, queue and throughput (2 to 10 s) move, so it is briefly the odd one out in a quiet neighbourhood; a counter's 10 s rate lags the gauges after a step in flow; error logs stop after recovery | `coord_confirm_ns` and `flow_confirm_ns` (10 s each): published only once the disagreement has lasted that long; no interval baseline for logs |
| planned-drain | 133 | 0 | 83: value `DEGRADATION` on `payment.latency_ms` in the zones that took `payment.c`'s load after `fraud.c` was scaled out; 50: flow `CORRUPT` on `fraud.requests_total` zone c from 1 750 s (seed 4) | Value: `scale_to_zero` did not relearn, and a drain of `fraud.c` relearned only fraud, though it also moves payment's load. Flow: the request counter's baseline learned while its triad partners had stopped (1 300 to 1 315 s), absorbing the decaying rate (baseline 2.18 against 2.34 decades); after the scale-out the three measures agreed but the counter disagreed with its own baseline | `scale_to_zero` relearns, and so do the components a target calls in its zone; a flow baseline learns only while a whole triad is reporting |
| forgotten-drain | 16 | 0 | log series interval `DEGRADATION` | as above | as above |
| pipeline-degradation | 13 | 9 | | | |

Unchanged: clean-run 14, never-appears 7, single-zeroed 7, single-coordination 7, canary-version-mismatch 7 (all one log series' lag in seed 3, about 2 sigma for 11 samples), single-corrupt 32 and single-corrupt-redundant 43 (flags on the injected series in the seconds after the scorer's grace of 3 intervals ends: a 10 s rate and the 8-interval hold outlast it).

Detection is unchanged on every scenario and seed: zeroed 20/25, coordination 20/20 and 15/15, corrupt 25/25 and 25/25, hazard 10 15/15, 20/20 and 5/5, zone-failure zeroed 5/5 and too_rapid 10/10. Times to detect are unchanged except redundant corruption, about 10 s later (worst per seed 19 to 20 s, was 9 to 10 s). Without the metadata check, value coordination detects 5/15 in canary-version-mismatch (was 10/15): those five were seen only in the first seconds of a zone-wide rescale, before the colocated CPU (10 s interval, also rescaled) reported, the same onset transient that caused the zone-failure false positives. With the default checks metadata finds all 15. The basic simulation's 14 cases still pass and its traces were regenerated: in the overflow case a cold `COORDINATION` side effect (3 records) is gone; in the corrupt case the flag is on 54 records rather than 64 (the cold flow flag starts after the 10 s confirmation); in the degradation case a cold flow `CORRUPT` side effect starts 10 s later; the coordination case's hot `CORRUPT` side effect covers 112 records rather than 121. The control filter (60/60, false positives 0/90 and 1/90) and the model filter (all detections, false positives unchanged) give the same results before and after on seeds 1 to 10.

New `ColdConfig` fields: `flow_confirm_ns`, `coord_confirm_ns` (10 s each); `H10Config`: `path_step_min` (3), `path_step_window_ns` (60 s).

### Held-out seeds 6 to 10

Run on seeds not used while tuning the cold path (`plausibility-cold assess --seeds 6-10`), before and after version 4. Detection is identical before and after and equal to seeds 1 to 5 on every scenario (zeroed 20/25, coordination 20/20 and 15/15, corrupt 25/25 and 25/25, hazard 10 15/15, 20/20 and 5/5, zone-failure 5/5 and 10/10).

| False-positive samples, seeds 6 to 10 | Before version 4 | After |
| --- | --- | --- |
| clean-run | 45 | 45 |
| messy-clean | 343 | 111 |
| zone-failure-retry-storm | 61 | 7 |
| slow-leak | 550 | 6 |
| planned-drain | 835 | 53 |
| forgotten-drain | 8 | 0 |
| pipeline-degradation | 8 | 2 |
| single-corrupt, single-corrupt-redundant | 25, 41 | 25, 41 |
| others | 0 | 0 |

The fixes were found on seeds 1 to 5 and carry over to seeds 6 to 10. Held-out scenarios written from public incidents are in `docs/spec/incident-scenarios.md`.

## Template clustering

Novel log templates are embedded once (token unigrams and bigrams plus character trigrams, feature-hashed to 256 dimensions, L2-normalised) and searched in a `ruvector-core` `VectorDB`. A template within cosine distance 0.5 (measured: near-duplicates 0.16 to 0.33, distinct templates 0.97 to 1.14) of an existing one joins its cluster; otherwise it starts a new cluster. Cluster ids are published in the threshold table as an optional `clusters` map from series id to cluster id. Since hot-path.md revision 7 (section 2.2b, ADR 20) the hot path itself treats the whole cluster as one template: every series of a cluster is processed as its representative, the smallest series id of the cluster, so a flood of near-duplicates meets one budget and one spike ladder and is deduplicated, summarised or sampled as one series. Output records carry the representative's id. State a member held before it joined (or from when it was the representative) is retired, exactly as `retire`, on its next sample. Lean, Rust and Go implement this identically (golden fixture `clusters-flood`).

The published cluster id is scoped to one source: the cold path numbers clusters per (zone, component, template cluster), so near-duplicate templates are merged only among the log series of one component in one zone. An unscoped template cluster would merge, for example, the same `upstream timeout` template logged by every component in every zone into one hot-path series, hiding a zone that stopped logging and making the merged rate look too rapid. `inspect` still reports the unscoped template cluster per series. The simulator's two log templates per component are distinct, so in the existing scenarios no two series share a published cluster and no hot-path record changes.

## Wiring

`plausibility-cold run` drives the Rust hot path in-process (ADR 8; for the Collector over gRPC see "gRPC service" below): it reads `input.jsonl` and `truth.jsonl`, runs `plausibility-core`, hands each micro-batch of output records to the cold path, and publishes the cold path's tables back into the filter before the next input record. It writes `output.jsonl` (scored by `plausibility-sim score`), `input-cold.jsonl` (the input with the published tables interleaved, so that any implementation can replay the run), `explanations.jsonl` and `score.json`. Input `config` lines from the simulator (republished tables after pod churn) are merged into the cold path's base table and republished with a higher version. `--cold-down-at S` stops the cold path at stream time S to exercise fail-open.

## gRPC service

The Collector processor reaches the cold path over gRPC (ADR 8, amendment of 12 December 2026). The service is `plausibility.cold.v1.ColdPath` in `proto/plausibility/cold/v1/cold.proto`, with one unary call:

- **`Batch(BatchRequest) returns (BatchResponse)`.** A request carries one or more micro-batches, oldest first. A client that could not reach the cold path resends what its ring kept.
- **`pipeline`** (`BatchRequest`): the host pipeline the batches come from, `""` or `"metrics"`, or `"logs"`. Each pipeline has its own threshold table (host table and versions), so the server keeps one cold path per pipeline. Template clustering runs in the logs cold path; the drain gauges come from the metrics one.
- **A micro-batch** (`MicroBatch`) holds:
  - `boundary_ns`, the end of the batch in the hot path's stream time;
  - `records`, the hot path's output records as `output.jsonl` lines;
  - `classes`, the configuration class of each series first seen in the batch;
  - `retired`, the series the host retired;
  - `base_table`, the host's threshold table as a `config` line. It is sent with the first batch and whenever the cold path asks for it (`need_base`, after a restart). Its `threshold_version` is that of the table the hot path has installed, so the cold path publishes newer ones;
  - optional `context`, `truth.jsonl` lines (topology, deploy events, control actions, attributes), released in stream-time order like the declared topology.
- **The reply** (`BatchResponse`) carries `table`, the newest table published at the request's boundaries (a `config` line, empty if none), its `version`, and the planned-drain gauges in Prometheus text format (`drain_exposition`, once a drain has been declared).

Records and tables travel in the `formats.md` JSON encodings. Both sides reuse the codecs the conformance suite checks, so floats stay bit-exact and ids stay decimal strings. The cost is JSON encoding on the hot path's side for every record, paid only when the client is on.

**Server.** `plausibility-cold-grpc` (feature `grpc` of `plausibility-memory`; `--listen`, `--truth`, `--epoch-ns`) wraps one `ColdPath` behind a lock (`grpc.rs`, `ColdState::handle`), and a second one for the logs pipeline (`ColdService::with_logs`), built from the same truth file without its `log` lines: it learns templates only from what the host sends, in the host's series ids. Each micro-batch goes through the same steps as in `closed_loop.rs`: set the host table, note classes, retire, then `ColdPath::batch` at the boundary. Classes reported before the topology naming their series has been released are kept and applied once it is. `--epoch-ns` shifts the truth file's stream times to the Collector's Unix-time stream, for simulated scenarios played into a Collector.

**Client.** The Go processor's `cold` settings (`endpoint`, off when empty; `batch_interval`, default 1 s; `timeout`, 5 s; `ring_batches`, 64) are in `go/processor/plausibilityprocessor/cold.go`. Under the filter lock it copies every output record into the current micro-batch. A batch closes when the arrival time of a sample, or a tick, crosses a boundary, before that sample is judged, as in `closed_loop.rs`. Closed batches go into a bounded ring; when the ring is full the oldest batch is dropped and counted. A sender goroutine makes the calls, so the hot path never waits on the network. A returned table is validated and installed only if its version is newer (`engine.install`, the core's `Publish`). Self-metrics: `otelcol_processor_plausibility_cold_calls`, `_cold_errors`, `_cold_tables` and `_cold_dropped_batches` (attribute `signal`, metrics or logs).

**Drain gauges** (`drain.go`). The metrics processor parses each reply's `drain_exposition` and appends the gauges to its output once per reply, at the reply's boundary, as OTLP gauges named exactly `plausibility_drain_active` and `plausibility_drain_overdue`, attributes `component` and `zone`, no unit, on a resource with `service.name` `plausibility`. The Collector's Prometheus exporter keeps an underscore name without unit as it is (no unit or `_total` suffix) and turns the attributes into labels, so Prometheus gets the series the generated absent rules query (ADR 18). The values are the cold path's: 1 while the drain of that instance is open (overdue: and past its restore deadline), 0 after. Collector self-telemetry is not used for them, since it would add the `otelcol_` prefix. If the cold path stops replying, no more points come and the exporter drops the series after its `metric_expiration` (default 5 minutes). The absent rules are then no longer held back by a drain (fail-open). To see them live, start `plausibility-cold-grpc --truth truth.jsonl --epoch-ns 1796860800000000000` and set `PLAUSIBILITY_COLD_ENDPOINT` for `go/collector/collector.yaml`; they appear on the exporter's port 8889 (job `plausibility`). `deploy/check.sh` does not start a cold path.

**Logs pipeline.** With `cold.endpoint` set, the logs processor has its own client (`pipeline = "logs"`, its own ring and the logs host table) and ships its output records like the metrics one. For each new log series it adds two `context` lines: a `series` line (signal `log`, kind `delta`, component from the resource's `service.name`, zone from `zone` or `cloud.availability_zone`, else `global`; the shape the simulator declares its log-template series in) and a `log` line whose body is the series' template. The first makes the cold path check the series, so it gets cold flags and validity in the published table instead of `UNCHECKED`. The second is embedded and clustered (see "Template clustering"). Tables, with their `clusters` map keyed by the processor's log series ids, are installed in the logs engine. The core uses the map once it honours `clusters` (spec revision 7); until then the map is carried in the table but has no effect.

**Timing.** A table reaches the hot path one micro-batch later than in-process. The batch that closes at boundary b is sent once b has passed, and its table applies from the next request on. Cold flags are valid for 10 s, so this costs nothing in detection.

**End to end** (`scripts/cold-grpc-e2e.sh`, in CI). The script simulates a scenario and starts the Rust server with its truth file. It then replays the OTLP through the Go processor in exact replay mode, with the client on, waiting for each reply before the next request. On `single-zeroed`, seed 1: 116 records carry `ZEROED`, the same as the in-process loop. 68 of 70 730 points carry `UNCHECKED` (in-process: 126). There are 1 800 calls, no errors and no rejected tables. On `single-coordination`: 695 records with `COORDINATION`, the same as in-process. Drain gauges: on `planned-drain`, `plausibility_drain_active` is 1 for payment.a from 800 to 1 099 s, api.b from 300 to 599 s and fraud.c (scaled to zero) from 1 300 to 1 549 s, and 0 otherwise. On `forgotten-drain`, `plausibility_drain_active` for fraud.c is 1 from 600 s and `plausibility_drain_overdue` from 1 201 s (its deadline is 1 200 s). Logs: the log lines of `zone-failure-retry-storm` become OTLP log records, with the timeout template's callee varied (payment, fraud, ledger) to give near-duplicates. Through the logs pipeline that is 91 231 records and 12 series. The logs cold path learns 12 templates in 2 clusters, and the tables installed carry them (336 tables, no errors). Also tested: `tests/grpc.rs` (a tonic round trip, `need_base`, malformed records, the logs pipeline's clusters) and the processor's `cold_test.go` and `cold_logs_test.go` (fake servers; fail-open with nothing listening; drain gauges parsed and emitted once per reply; the logs client's context lines and its installed table).

**Limits.** The cold path's table version is 16 bits and it stops publishing at 65 535 (fail-open: `UNCHECKED` once validity lapses). At one table per 5 s that is about 3.8 days of continuous running. A restarted cold path asks for the host table again (`need_base`), and because that table carries the installed version, its tables are accepted at once. One cold path serves one hot path: two clients would interleave their stream times. A host's metrics and logs clients are not two clients in this sense, because each pipeline has its own cold path in the server.

## Fail-open (criterion 17)

Nothing new is needed in the hot path: when a table declares `cold_enabled`, a series whose `cold_valid_until_ns` has passed gets `UNCHECKED` (hot-path.md section 8), which covers hazards 2, 4, 9 and 10 together. With the cold path stopped, tables stop arriving, validity lapses within 10 s, every record carries `UNCHECKED`, hot-path flags continue, and no sample is lost. One `UNCHECKED` bit cannot say which cold hazards were checked; since M6 all four (2, 4, 9, 10) are, so clearing it while the cold path is up is now true. `DEGRADATION` is a cold flag like the others: it expires with `cold_valid_until_ns`, so no degradation verdict outlives the cold path (tested in `cold_path_down_fails_open`).

## Formats extensions

- Threshold table: optional `clusters` (`{"<series id>": <cluster id>}`), omitted when empty; a hot-path field since revision 7 (formats.md).
- Truth: `{"kind":"attrs","series":["…"],"at_ns":…,"attrs":{"agent_version":"1.9.0",…}}`, written by the simulator when an injection changes a series' agent, schema or unit attributes, and again when it ends.

## Results (5 seeds each, `plausibility-cold assess --seeds 1-5`)

| Scenario | Hazard | Hot path alone | With cold path |
| --- | --- | --- | --- |
| single-zeroed | zeroed (2) | 0/25 | 20/25 (all 20 detectable; see below) |
| single-coordination | coordination (9) | 0/20 | 20/20 (15/20 without metadata) |
| canary-version-mismatch | coordination (9) | 0/15 | 15/15 (10/15 without metadata) |
| single-corrupt-redundant | corrupt (4, cold part) | 0/25 | 25/25 |
| single-corrupt | corrupt (4, hot part) | 25/25 | 25/25 |
| zone-failure-retry-storm | zeroed (derived) | 0/5 | 5/5 |

The five zeroed misses are the same injection in each seed: `payment.queue_depth` in zone c reads 0 throughout the model, so zeroing it changes no value. Without metadata the `canary.value` injections (scale 1.0, version change only) cannot be seen in values.

False-positive samples (hot path alone, then with cold path): clean-run 0 and 0 of 708 k; messy-clean 226 (2.35e-4) and 61 (6.3e-5); single-corrupt-redundant 0 and 36 (1.0e-4); zone-failure-retry-storm 0 and 304 (8.6e-4: coordination on zone-a latency and CPU in the first seconds of the outage, and a flow disagreement after traffic is restored until the 180 s relearn); the single-hazard scenarios 0.

Restart gaps in messy-clean: without the deploy policy all 226 `MISSING` flags remain and all 226 are explained by their `process_restart` events (none overdue, none unexpected). With it, 60 remain (the first zone of each rollout, where the announcement and the stop coincide), all explained; one `INFREQUENT` flag in seed 2 is new. The cold path's cost: about 3.5 s of CPU per simulated hour of messy-clean (338 series), single-threaded.

## Hazard 10, degradation over time (M6)

ADR 14's four mechanisms, in its order of reliance, in `degradation.rs` with one module per crate (`canary.rs`, `drift.rs`, `gate.rs`, `state.rs`, `feedback.rs`, each behind a trait in `traits.rs`). All four raise the same cold flag, `DEGRADATION`, through the threshold table; nothing in the hot path changes.

### Sources consulted (criterion 30)

The ruVector brain (`search_ruvnet`) was asked about `ruvector-proof-gate`, `ruvector-temporal-coherence`, `ruvector-sona`, `ruvector-timesfm` and HNSW in `ruvector-core`. It returned each crate's `GROUND_TRUTH.md` (exports and dependencies; the HNSW query returned only npm platform packages), which were then checked in source at `36563ff`:

| Crate | Source relied on | Finding |
| --- | --- | --- |
| `ruvector-cusum` 0.1.0 (fork `adrianco/RuVector`, branch `plausibility/cusum`, rev `c4532c0`) | `crates/ruvector-cusum/src/lib.rs`: `Cusum::with_target`, `update`, `Alarm { direction, index, onset }` | Two-sided tabular CUSUM. Used with `k = 1`, `h = 10` (the upstream PR's evidence) and `reset_on_alarm`. `onset` is what tells a step from a drift (below). |
| `ruvector-proof-gate` 0.1.0 | `crates/ruvector-proof-gate/src/gate.rs`: `WriteGate::admit`, `verify_receipt`, `HashChainGate`; `payload.rs`: `WritePayload::with_metadata`, `with_timestamp`, `WriteReceipt` | A witness log, not an evidence check: it admits every well-formed write and returns a hash-chained receipt. The minimum-evidence rule is ours and runs first; the receipt makes every baseline in use auditable. |
| `ruvector-core` 2.5.2, feature `hnsw` | `crates/ruvector-core/src/vector_db.rs` (`VectorDB::new` with `DbOptions::hnsw_config`), `src/index/hnsw.rs`, `src/types.rs` (`HnswConfig`, `SearchQuery`) | HNSW builds with `memory-only` plus `hnsw`. It takes `hnsw_rs` 0.3 from crates.io: ruVector's workspace `[patch]` of it does not apply to a dependent crate. |
| `ruvector-temporal-coherence` 0.1.0 | `src/decay.rs` (`DecayConfig::exponential`, `factor`), `src/search.rs` (`TemporalSearch`, `CoherenceSearch`), `src/graph.rs` (`CoherenceGraph::build`, an O(n²) scan) | Used for its decay factor, applied to HNSW hits; its own search classes are flat scans over its own `MemoryStore`. |
| `ruvector-sona` 0.2.5 (`crates/sona`) | `src/engine.rs` (`SonaEngine::begin_trajectory`, `end_trajectory`, `force_learn`, `stats`), `src/trajectory.rs` (`TrajectoryBuilder::add_step`), `src/loops/coordinator.rs` | Records trajectories and clusters them into patterns. Needs its default `serde-support` feature: `loops/coordinator.rs` uses `serde_json` unconditionally, so it does not compile with default features off. |
| `ruvector-timesfm` 2.2.4 | `src/forecaster.rs` (`Forecaster::load` needs a converted TimesFM 1.0 200M `safetensors` file), `crates/timesfm` | Not used: no weights are available offline on the development machine (none in the ruVector checkout or the Hugging Face cache). Recorded in ADR 14. |

### 1. Canaries (criterion 18)

Each zone's `canary.value` series is a canary with a published contract (the simulator's `Source::Canary`): sample `seq` carries `40 + (seq - 1) mod 10`, one per expected interval, numbered without gaps. Every canary is checked on arrival against the contract alone, with nothing learned:

| Check | Failure |
| --- | --- |
| value | not the contract value for its `seq` |
| lag | `arrival - event` outside `[-0.5 s, 2 s]` (normal lag is 15 to 270 ms; benign network blips reach 1.45 s and a stepped clock moves it 350 ms) |
| interval | event spacing more than 0.5 s from `interval × (seq - last seq)` |
| order | `seq` not above the last one |
| lost | each missing `seq` (sent, never received) |
| silent | nothing for 3 intervals (once per interval of silence) |

Any failure flags the canary for 8 intervals. Three delivery failures (lost, lag, interval, order, silent) among its last six outcomes flag its whole path, every series its zone's agent carries (`canary.<z> -observed_by-> agent.<z>`), for 8 intervals. Only a new failure arms or extends a path hold (the newest outcome must be a failure), and the hold ends early after 3 consecutive clean deliveries (`canary_path_failures`), the number of failures that arms it (ADR 19 amendments, 16 and 17 December 2026).

A gap is reported once. When a canary resumes after a silence it already reported, or after a gap longer than 3 intervals without ticks, its missing sequence numbers count as one `lost` outcome, not one per number; the resume clears the silence's outcomes from the window and ends the path hold the silence armed. Without this, a canary returning from a long outage flagged its whole path again for 8 intervals (facebook-2021: 6 532 false-positive samples over seeds 1 to 5, 53 after). A wrong value alone flags only the canary: it may be the emitter's own fault, and counting it against the path cost 3 903 false positives in `single-corrupt` (a NaN injected into a canary) before this rule. `canaries.jsonl` lists every failure.

New scenario `pipeline-degradation`: zone b's agent path degrades over 15 minutes (lag up to 4 s, up to 30 % of samples dropped) while the sources stay healthy. With canaries alone (drift and state memory off): 5 of 5 seeds detected, 0 false positives, time to detect 38 to 238 s, and the path flag reaches the zone's other series (test `canaries_catch_pipeline_degradation`). With drift as well: 12 to 14 s.

### 2. Baselines and drift (criterion 19)

Per series, four baselines:

| Metric | Observation | Sigma floor | Shift that counts |
| --- | --- | --- | --- |
| lag | `arrival - event` in ms, per sample | 20 ms | up |
| interval | mean event spacing over 6 samples, in expected intervals (lost samples stretch it) | 0.02 | up |
| value | `log10(v)` minus the median of `log10` over the series and its peers (same metric, other zones or pods); positive gauges with at least two peers, excluding small whole numbers (queue depths, instance counts) | 0.02 decades | both |
| hazard rate | fraction of 6 samples with a hot-path hazard flag (missing, overflow, out of order, too rapid, infrequent, delayed) | 0.05 | up |

A baseline is learned from 30 samples (12 windows for the windowed metrics) that the hot path did not flag, outside deploy windows. It is used, and published to `baselines.jsonl`, only after the gate: at least 20 observations, finite positive sigma, and the means of the first, middle and last thirds within one sigma of each other (a baseline learned across a trend or a step is rejected, and learning slides on by half); then a `ruvector-proof-gate` `HashChainGate` receipt. Each record carries its receipt sequence and chain commitment; `cold-stats.json` carries the chain root.

Detection is `ruvector-cusum` against the admitted baseline, `k = 1`, `h = 10`, on observations winsorised to `mean ± 3 sigma`, so one wild value (a blip, a restart) adds at most 2 to a sum that must pass 10. Two refinements keep it to degradation *over time*:

- **Steps are relearned, not flagged.** An episode whose first alarm comes within 6 observations of the shift's onset (`Alarm::onset`), or after 5 consecutive observations beyond 2.5 sigma, is a step: a restart's new scrape phase, a stepped clock, a unit change, a scale-out. The baseline is relearned and gated again. Sudden changes belong to the hot path (`DELAYED`, steps, bounds) and to the canaries.
- **Known causes relearn.** A deploy restart relearns every baseline of the series afterwards (a restarted process scrapes at a new phase against the agent flush); a control action (scale, shift or restore traffic) relearns the value baselines of the components it touches.

A lag, interval or hazard-rate alarm flags the series for 8 intervals. A value alarm flags it only when its component's other gauges have no value alarm: a real change moves them together, as in coordination's quiet-neighbourhood rule. `drift.jsonl` lists every alarm and step.

`ruvector-timesfm` forecast bands are not used (no weights offline; ADR 14 amendment).

### 3. State memory

Every 60 s, each path's window is embedded deterministically in 16 dimensions: the median and 90th percentile, over the path's series, of the largest standardised deviation of lag, interval and value (clipped to `[0, 6]`, divided by 6), then the fraction of the path's series that raised each of seven hot-path hazards. Windows of the first 15 minutes are stored as `healthy`; four labelled incident prototypes (path lag, path loss, both, value drift) are stored at start. A window is recalled through HNSW (`ruvector-core`, Euclidean, k = 8), each hit scored `1 / (1 + d)` times `ruvector-temporal-coherence`'s exponential decay of the stored state's age (half-life 1 h; prototypes do not decay). Two incident windows in a row flag the path's series whose deviation reached 3 sigma.

Result (5 seeds): it adds no detection beyond steps 1 and 2 and adds false positives, so it is off by default (`--checks ...,state` turns it on).

| Checks | slow-leak | single-degradation | FP pipeline-degradation | FP slow-leak |
| --- | --- | --- | --- | --- |
| canary | 10/15 | 0/20 | 0 | 0 |
| canary, state | 10/15 | 0/20 | 992 | 1 020 |
| canary, drift, state | 15/15 | 20/20 | 999 | 1 064 |
| canary, drift (default) | 15/15 | 20/20 | 13 | 68 |

Its windows are built from the same per-series deviations the drift detectors use, so it cannot see what they miss; it fires later (two 60 s windows) and its flags outlast the incident by a window. For this simulator that answers DESIGN.md's open question: simple baselines are not exhausted, and embeddings have not earned their place.

### 4. Operator feedback (criterion 20)

`ColdPath::feedback(series, flag, Confirm | Dismiss, t)` records the judgement as a `ruvector-sona` trajectory (query and step embedding: the series' current state window; reward +1 or -1; quality 1 or 0) and as a causal edge `operator -[confirmed|dismissed {flag, at_ns}]-> series` in a `ruvector-graph` `GraphDB`. The penalty that acts is a bounded count, not a learned weight: each dismissal adds 0.25, each confirmation subtracts 0.25, clamped to `[-1, 1]`, and the series' drift decision interval becomes `h × 2^penalty`, within `[5, 20]` for `h = 10`. Canary checks are contracts and are never relaxed. Test `operator_feedback_adjusts_within_bounds`: ten dismissals of the drifting `payment.latency_ms` double its `h` (and no more) and delay its first `DEGRADATION`; ten confirmations of another series halve its `h`; 20 trajectories and 20 edges are recorded. Sona's patterns are not read back into penalties: with tens of feedback events there is nothing for it to generalise, and a bounded count is auditable.

### Results (5 seeds each, `plausibility-cold assess --seeds 1-5`)

Hazard 10 detection (hot path alone: 0 in each):

| Scenario | Detected | Worst time to detect, per seed |
| --- | --- | --- |
| slow-leak | 15/15 | 176 to 219 s |
| single-degradation | 20/20 | 551 to 866 s |
| pipeline-degradation | 5/5 | 12 to 14 s (canaries alone: 38 to 238 s) |

False-positive samples with the full cold path (M5 cold path in brackets): clean-run 14, 2.0e-5 (0); messy-clean 261, 2.7e-4 (61), of which 200 are `DEGRADATION`, mostly in one seed where a pod's lag baseline was learned during the 350 ms clock skew and the correction moved it by about 2 sigma, too little to read as a step; zone-failure-retry-storm 316, 8.9e-4 (304). Single-hazard scenarios: single-zeroed 7, single-coordination 7, canary-version-mismatch 7, single-corrupt 32, single-corrupt-redundant 43, slow-leak 68, single-degradation 540 (flags held up to 8 intervals past an injection's end). The M5 detections are unchanged (zeroed 20/25, coordination 20/20 and 15/15, corrupt 25/25). CPU: no measurable change (3.5 s per simulated hour of messy-clean).

Run outputs added: `canaries.jsonl`, `baselines.jsonl`, `drift.jsonl`; `cold-stats.json` gains `hazard10` and `witness_root`.
