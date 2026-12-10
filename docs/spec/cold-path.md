# Cold path design (M5)

Version 1 · 10 December 2026 · crate `plausibility-memory`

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
2. **Declared topology and context** from the simulator's truth file (ADR 12): `series` (name, zone, component, kind, interval, attributes), `edge` (component graph), `action` and the deploy-system events `rolling_deploy`, `process_restart` and `pod_replace`, `log` (template bodies), and `attrs` (attribute changes, a new extension, see below). Each record is released to the cold path only when stream time reaches its start, and only facts a real system would know at that moment are used (for example the start of a restart, never its recorded end). `injection` records are never read.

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

## Restart gaps

The hot path cannot clear a flag the cold path dislikes, so restart gaps are handled in two ways:

1. **Prevention (configuration).** When a deploy is announced (`rolling_deploy` at its start, or a `deploy` action or `process_restart` at the moment the process stops), the cold path republishes the affected series with `stale_factor` raised so that `stale_factor × expected_interval ≥ 15 s + 2 × expected_interval`, for the planned rollout window plus 15 s. Only configuration changes; the hot path's rules do not. The cost is that a genuinely missing series of the deploying component is detected up to 15 s later during the rollout.
2. **Explanation.** Every `missing` record that still occurs is matched against a `SequenceMonitor` (`stop → resume`, deadline 15 s + 2 intervals) opened for the series at the stop. A gap whose series resumed within the deadline is written to `explanations.jsonl` as explained by that event; a gap the monitor reports as an `Absence` is left unexplained (a real outage during a deploy).

## Template clustering

Novel log templates are embedded once (token unigrams and bigrams plus character trigrams, feature-hashed to 256 dimensions, L2-normalised) and searched in a `ruvector-core` `VectorDB`. A template within cosine distance 0.5 (measured: near-duplicates 0.16 to 0.33, distinct templates 0.97 to 1.14) of an existing one joins its cluster; otherwise it starts a new cluster. Cluster ids are published in the threshold table as an optional `clusters` map from series id to cluster id. The hot-path core ignores this field (the spec has no use for it yet); it is for the host's template stage, which re-keys log series of one cluster to one series, so that a flood of near-duplicates is deduplicated as one template. Making the core itself group by cluster would be a hot-path change (Lean, Rust and Go together) and is not done.

## Wiring

`plausibility-cold run` drives the Rust hot path in-process (ADR 8): it reads `input.jsonl` and `truth.jsonl`, runs `plausibility-core`, hands each micro-batch of output records to the cold path, and publishes the cold path's tables back into the filter before the next input record. It writes `output.jsonl` (scored by `plausibility-sim score`), `input-cold.jsonl` (the input with the published tables interleaved, so that any implementation can replay the run), `explanations.jsonl` and `score.json`. Input `config` lines from the simulator (republished tables after pod churn) are merged into the cold path's base table and republished with a higher version. `--cold-down-at S` stops the cold path at stream time S to exercise fail-open.

## Fail-open (criterion 17)

Nothing new is needed in the hot path: when a table declares `cold_enabled`, a series whose `cold_valid_until_ns` has passed gets `UNCHECKED` (hot-path.md section 8), which covers hazards 2, 4, 9 and 10 together. With the cold path stopped, tables stop arriving, validity lapses within 10 s, every record carries `UNCHECKED`, hot-path flags continue, and no sample is lost. One `UNCHECKED` bit cannot say which cold hazards were checked: while the cold path is up it clears `UNCHECKED` although hazard 10 (M6) is not implemented yet.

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
