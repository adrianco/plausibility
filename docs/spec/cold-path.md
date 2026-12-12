# Cold path design (M5)

Version 2 · 10 December 2026 · crate `plausibility-memory` (version 1: M5; version 2 adds hazard 10, M6)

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

- **Hazard 2, zeroed.** Gauges only (counters reset to zero legitimately at a declared epoch; deltas are often zero). Node state `v / baseline`. A gauge is zeroed when it reads exactly 0 for at least two consecutive samples, its baseline is established (at least 8 non-zero samples, under 5 % zeros), and the mean energy of its edges to non-zero neighbours is at least 0.5 with at least two such neighbours. Neighbours (from the topology graph): other gauges of the same component and zone, gauges of components it `calls` or is called by in the same zone, and the same metric in other zones.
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

Measured on the same day, slow-leak's false-positive count is 586 samples (3.75e-4) with or without the stuck check, and also on the code before it (`934dd72`), not the 68 recorded under "Hazard 10" below; that figure predates a later change and has not been re-derived.

## Restart gaps

The hot path cannot clear a flag the cold path dislikes, so restart gaps are handled in two ways:

1. **Prevention (configuration).** When a deploy is announced (`rolling_deploy` at its start, or a `deploy` action or `process_restart` at the moment the process stops), the cold path republishes the affected series with `stale_factor` raised so that `stale_factor × expected_interval ≥ 15 s + 2 × expected_interval`, for the planned rollout window plus 15 s. Only configuration changes; the hot path's rules do not. The cost is that a genuinely missing series of the deploying component is detected up to 15 s later during the rollout.
2. **Explanation.** Every `missing` record that still occurs is matched against a `SequenceMonitor` (`stop → resume`, deadline 15 s + 2 intervals) opened for the series at the stop. A gap whose series resumed within the deadline is written to `explanations.jsonl` as explained by that event; a gap the monitor reports as an `Absence` is left unexplained (a real outage during a deploy).

## Template clustering

Novel log templates are embedded once (token unigrams and bigrams plus character trigrams, feature-hashed to 256 dimensions, L2-normalised) and searched in a `ruvector-core` `VectorDB`. A template within cosine distance 0.5 (measured: near-duplicates 0.16 to 0.33, distinct templates 0.97 to 1.14) of an existing one joins its cluster; otherwise it starts a new cluster. Cluster ids are published in the threshold table as an optional `clusters` map from series id to cluster id. The hot-path core ignores this field (the spec has no use for it yet); it is for the host's template stage, which re-keys log series of one cluster to one series, so that a flood of near-duplicates is deduplicated as one template. Making the core itself group by cluster would be a hot-path change (Lean, Rust and Go together) and is not done.

## Wiring

`plausibility-cold run` drives the Rust hot path in-process (ADR 8): it reads `input.jsonl` and `truth.jsonl`, runs `plausibility-core`, hands each micro-batch of output records to the cold path, and publishes the cold path's tables back into the filter before the next input record. It writes `output.jsonl` (scored by `plausibility-sim score`), `input-cold.jsonl` (the input with the published tables interleaved, so that any implementation can replay the run), `explanations.jsonl` and `score.json`. Input `config` lines from the simulator (republished tables after pod churn) are merged into the cold path's base table and republished with a higher version. `--cold-down-at S` stops the cold path at stream time S to exercise fail-open.

## Fail-open (criterion 17)

Nothing new is needed in the hot path: when a table declares `cold_enabled`, a series whose `cold_valid_until_ns` has passed gets `UNCHECKED` (hot-path.md section 8), which covers hazards 2, 4, 9 and 10 together. With the cold path stopped, tables stop arriving, validity lapses within 10 s, every record carries `UNCHECKED`, hot-path flags continue, and no sample is lost. One `UNCHECKED` bit cannot say which cold hazards were checked; since M6 all four (2, 4, 9, 10) are, so clearing it while the cold path is up is now true. `DEGRADATION` is a cold flag like the others: it expires with `cold_valid_until_ns`, so no degradation verdict outlives the cold path (tested in `cold_path_down_fails_open`).

## Formats extensions

- Threshold table: optional `clusters` (`{"<series id>": <cluster id>}`), omitted when empty.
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

Any failure flags the canary for 8 intervals. Three delivery failures (lost, lag, interval, order, silent) among its last six outcomes flag its whole path, every series its zone's agent carries (`canary.<z> -observed_by-> agent.<z>`), for 8 intervals. A wrong value alone flags only the canary: it may be the emitter's own fault, and counting it against the path cost 3 903 false positives in `single-corrupt` (a NaN injected into a canary) before this rule. `canaries.jsonl` lists every failure.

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
