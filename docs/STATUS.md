# Status and handoff

**Feature complete · 17 December 2026.** Milestones 0 to 8 are done to the acceptance criteria, with the caveats below. Release v0.1.0 packages it: Collector and cold-path images for amd64 and arm64 on GHCR, `otelcol-plausibility` and `plausibility-cold-grpc` binaries, and Kubernetes manifests and Helm values pinned to the version ([installation guide](../deploy/kubernetes/README.md), [ADR 21](adr/0021-kubernetes-packaging-and-release.md)). Ten public incidents are replayed through every layer ([incidents](https://adrianco.github.io/plausibility/incidents.html)), with a step-by-step [explainer](https://adrianco.github.io/plausibility/explainer.html). What remains is optional further work (below): more proofs, more incident features, and upstreaming to ruVector.

History: written 10 December 2026 for moving development to a new machine after two host crashes; updated 11 December 2026 after milestones 5 to 8, 12 December 2026 after the incident scenarios, cold-path false-positive work (ADR 19) and criterion 15 (spec revision 7, ADR 20), and 16 to 17 December 2026 after the canary fixes, the held-out incident set, Kubernetes packaging, the explainer and the filter-overhead display.

Everything below is committed and pushed.

## Summary

| Milestone | State |
| --- | --- |
| M0 Product definition | Done: PRFAQ, acceptance criteria, ADRs 1 to 20, hot-path spec (revision 7), formats spec |
| M1 Simulator | Done: 23 scenarios; golden corpus as a hash manifest (`corpus/golden.tsv`, `scripts/golden.sh`, ADR 4 amendment), verified in CI on Linux |
| M2 Rust reference core | Done: 87 Kani harnesses (capacity 1, and capacity 2 on selected shapes), loom, 41 ns mean / 83 ns p99 at 100k series, 0 allocations |
| M2 Lean model and proofs | Done to revision 7, proofs audited and extended for epochs, retire, classes and template clusters. 10-million-stream three-way campaign complete (Lean = Rust = Go, 0 divergences, 4.86 billion records, 11 December 2026) |
| M3 Go port and Collector processor | Done: matches Lean on the golden corpus and 10 million random streams; ocb Collector smoke test; 0 allocations per sample; 128 to 139 ns p99 at 100k series on a quiet machine |
| M4 Visualisation | Done for all four layers (hot, cold, control, model), live, replay and export (criterion 27). Demo live at https://adrianco.github.io/plausibility/zone-failure-demo.html |
| M5 Cold path on ruVector | Done: `plausibility-memory`; hazards 2 (80%), 4 cross-signal (100%), 9 (100%) over 5 seeds; cold-path-down fail-open tested; restart gaps explained (`docs/spec/cold-path.md`) |
| M6 State memory, canaries | Done: canaries, CUSUM drift (`ruvector-cusum`), proof-gated thresholds, state memory (off by default: adds no detection), operator feedback; hazard 10 detected 15/15 slow-leak, 20/20 single-degradation, 5/5 pipeline-degradation |
| M7 Control filter | Done: contract schema and importers (HPA, OpenSLO), `plausibility-control` MCP proxy on `mcp-gate`; 60/60 control hazards on tuning and held-out seeds; gate kernel under wazero 317 ns per decision (`docs/spec/control-filter.md`) |
| M8 Model filter | Done: `plausibility-model`; wrong-bottleneck detected on 10 of 10 seeds; model hazards 5/5 on tuning seeds, 5/5 held-out except degradation 4/5 (`docs/spec/model-filter.md`) |
| Grafana and Prometheus validation | Done: `deploy/check.sh`, per-flag Prometheus counts equal the reference on 9 scenarios; provisioned dashboard |
| Basic simulation (ADR 17, issue #2) | Done 12 December 2026: `plausibility-basic` runs 14 cases (clean, hazards 1 to 10, canary, stuck after relabel, planned drain) through the production loop and records traces with `inspect` snapshots of the hot path and the ruVector-backed cold path; `docs/index.html` replays them and is the site's front page. All cases behave as expected except the planned drain (issue #1). New cold-path stuck-at check (`stuck.rs`) |
| Absent rules and planned drains (issue #1, ADR 18) | Done: generated `absent()` and drain rules (`deploy/prometheus/rules`, `plausibility-control rules`), promtool tests on `never-appears`, `planned-drain`, `forgotten-drain` (`deploy/check.sh --rules-only`); cold-path drain windows, gauges and forgotten-drain monitor; processor staleness markers on `MISSING` |
| Incident scenarios and held-out cold path (next steps 1 and 2) | Done 12 December 2026: six scenarios from public incident reports (`scenarios/incidents/`, `docs/spec/incident-scenarios.md`), expectations committed before running; held-out seeds 6 to 10 for M5 and M6; cold-path false positives traced to their causes and mostly removed (ADR 19), detection unchanged |
| Template clusters in the hot path (criterion 15, ADR 20) | Done 12 December 2026: spec revision 7. The table's `clusters` map makes every series of a cluster one series, its representative (smallest member id), in Lean, Rust and Go; lazy retire of a member's own state; accounting per effective series id. Tables without clusters behave exactly as revision 6 (the 26 golden runs are byte-identical). New golden fixture `fixture:clusters-flood`. The cold path publishes cluster ids scoped per zone and component. The Kani `obs_glue_*` harnesses reach the lazy retire and verify (re-run 12 December 2026); `rep` is verified on the builder's output form |
| Kubernetes and Karpenter (ADR 22, criteria 38 to 49) | In progress, 20 December 2026. Done: contract schema version 2 and the NodePool importer (38, 40), the simulator capacity layer (41) and 13 new scenarios in the golden corpus, 40 runs, Lean = Rust = Go (42). Control hazards 17/17 on seeds 1 to 3. The model filter over-flags the surge twins (2 to 10%). Details in `docs/spec/kubernetes.md`, "As built". Step-by-step [Kubernetes explainer](https://adrianco.github.io/plausibility/kubernetes-explainer.html). Not started: the control service (39), `plausibility-kube` (43 to 48), EKS (49) |
| ruVector fork and PRs | Fork `adrianco/RuVector`; eleven draft PRs, none reviewed or merged yet, CI awaiting maintainer approval: ruvnet/RuVector#1574 (CUSUM), #1575 (quantile sketch), #1576 (prime-radiant deadlock), #1577 (sona features), #1578 (sona pattern bound), #1579 (gate decision reasons), #1580 (TileZero key and clock), #1581 (n-gram embedding), #1587 (replay recomputes decisions), #1588 (per-action evidence), #1589 (`ruvector-drain`); see ADR 16 status |

## Verified results

Measured on the new machine (M5 Pro, 18 cores, 64 GB, macOS arm64) on 10 and 11 December 2026 unless noted.

**Conformance (criteria 8, 10, 34).**

- Golden corpus: 26 scenario runs, seed 1, plus the hand-designed fixture `clusters-flood` (template clusters published mid-stream, `corpus/fixtures/`), as a hash manifest (`corpus/golden.tsv`); `scripts/golden.sh verify` regenerates every input, checks the simulator is deterministic, and checks Lean, Rust and Go byte for byte. Passes locally and in CI on Linux (`.github/workflows/conformance.yml`).
- Random streams: two complete 10-million-stream three-way campaigns, 0 divergences each (`spec/lean/campaign.log`): seed 8000001 (4.86 billion records, Go before the bounded timer heap) and seed 11000001 (4.86 billion records, current Go). Plus 100 000 to 200 000-stream checks after each merge that touched the hot path.
- The Collector processor, replayed through OTLP, matches Lean on every sample verdict of all 19 original scenarios; the Prometheus per-flag counts equal the reference on 9 scenarios (`deploy/check.sh`).

**Detection (criteria 12, 16, 19, 23, 26).** Best-case numbers: injectors and most scenarios were written from the checks' own definitions. Held-out seeds were run for M5 to M8, and ten scenarios were written from public incident reports (below): the first six, held out at first, are now used for tuning; four more were held out on 17 December 2026. Cold-path numbers are after ADR 19 (12 December 2026).

- Hot path: 100 percent of hot-path injections. False positives 0 on clean-run; 2.3e-4 on `messy-clean` (restart `MISSING`), all explained by deploy events once the cold path runs.
- Cold path (M5, seeds 1 to 5 and held-out 6 to 10, identical): zeroed 20/25 (the 5 misses are one injection on a queue the model holds at 0), coordination 20/20 and 15/15, cross-signal corrupt 25/25.
- Hazard 10 (M6, seeds 1 to 5 and held-out 6 to 10, identical): slow-leak 15/15, single-degradation 20/20, pipeline-degradation 5/5.
- Cold-path false-positive samples, seeds 1 to 5 (before ADR 19 in brackets): clean-run 14 (14), messy-clean 68 (261), zone-failure-retry-storm 4 (50), planned-drain 0 (133), forgotten-drain 0 (16), slow-leak 35 (586), single-degradation 15 (540), pipeline-degradation 9 (13), never-appears, single-zeroed, single-coordination and canary-version-mismatch 7 each (7), single-corrupt 32 (32), single-corrupt-redundant 43 (43). Held-out seeds 6 to 10: messy-clean 111 (343), zone-failure 7 (61), slow-leak 6 (550), planned-drain 53 (835), clean-run 45 (45). Causes and fixes in `docs/spec/cold-path.md`, "False positives, December 2026". The slow-leak 586 against the recorded 68 came from `9d531fd` (saturating arithmetic changed which peers counted on a series' first sample, which moved one baseline in seed 4 into a drift); the underlying fault, a drift's end read as a new drift, is fixed.
- Incident scenarios (held out, 5 seeds): every labelled hazard detected except the predicted `zeroed` miss when nothing reports (facebook-2021, 0/15). Cold-path false positives 5e-5 to 1.9e-2: canary `lost` after a long silence or delay flags whole paths (facebook-2021 6 532, aws-kinesis-2020 2 093 samples), a weakness the check-derived scenarios did not show; not fixed, to keep the scenarios held out.
- Control (M7): 60/60 control-hazard injections on tuning seeds and on held-out seeds 6 to 10; false positives on clean actions 0/90 tuning, 1/90 held-out (zone-failure).
- Model (M8): wrong-bottleneck 10/10 seeds; model hazards 5/5 on tuning seeds and 5/5 held-out except degradation 4/5. False positives (flagged/clean verdicts, held-out): messy-clean 0/60, zone-failure 5/89, control-hazards 10/95 as first recorded; rerun 12 December 2026 (before and after ADR 19, the same): zone-failure 0/84, control-hazards 5/90, messy-clean 0/60 (the zone-failure ones were cold-path flow flags after the restore, explained since ADR 18). Incident scenarios: control filter 6/165 and model filter 17/174 flagged clean verdicts on cloudflare-waf-2019 (holding futile scale-outs during CPU saturation; arguably right, not labelled), 0 elsewhere.
- `infrequent` worst case of 2 minutes is inherent: about 10 samples for the averaged interval to cross a factor-2 threshold at 2.4 times a 5 s interval. A faster rule would be a spec change (not made).

**Performance (criterion 11).** Quiet machine, 11 December 2026, 100 000 active series:

| | Mean | p99 | Allocations per sample |
| --- | --- | --- | --- |
| Rust `observe` (batches of 64) | 41 ns | 83 ns | 0 |
| Rust `observe` (batches of 8) | 41 ns | 94 ns | 0 |
| Go `observe` | 104 ns | 128 to 139 ns | 0 |
| Go staleness, flush, cap path, retire churn | 22 to 75 ns | 28 to 103 ns | 0 |

Under heavy load (other builds running) Go `observe` p99 reached 1.7 to 3.6 µs, so measure on a quiet machine. The gate kernel in WASM under wazero: 317 ns per decision (busy machine; native 115 ns).

**Proofs (criteria 33, 35, 36).**

- Lean: all properties in `spec/lean/README.md` proved with no `sorry`, audited at revision 7 and extended for counter epochs, retire, classes and template clusters (`Proofs/Revision6.lean`; accounting and member conservation are per effective series id since revision 7, with `accounting_raw` giving the revision 6 statement when no table has clusters). Formerly open properties now proved: staleness firing order, index = reference over any stream (`Proofs/Staleness.lean`); member conservation as a multiset (`Proofs/Members.lean`); series count bound, valid-table installation, held state zero outside the sample rung (`Proofs/Bounds.lean`); `satMul`, `ewma3`, `floorTo`, `lagMs` against their `Int` references (`Proofs/Arith.lean`). 69 theorems axiom-checked (`propext`, `Classical.choice`, `Quot.sound`). Open: decimal conversion and the JSON codec (tested).
- Kani: 87 harnesses verify (12 December 2026, at spec revision 7), each alone under 8 GB and 10 minutes (largest: 444 s, 3.8 GB), covering `observe` (glue, including the lazy retire of a cluster member, and each phase), `tick`, `flush`, `retire`, `publish` and the components, from a checked invariant at capacity 1 over ten state shapes (`src/filter_kani.rs` header). At capacity 2 (13 harnesses, selected shapes, every hash placement): two timers firing in one sweep in `(deadline, series)` order, backward-shift deletion past a neighbour, `flush` sorting two series, find-or-create with collisions. `lookup`/`resolve` are functionally correct on tables of 2 and 3 entries and classes, and `rep` on cluster structures of 0 to 3 entries, in the form the builder leaves them. Not covered: the builder itself with 2 or more entries or cluster mappings (its standard-library sorts time out; so "the representative is the smallest member" is tested and difftested, not model-checked), capacity 2 with pending summaries or for the observe phases, capacity 3 or more, sketch sortedness (checked by differential testing). NaN from `+inf + -inf` in summary sums is spec-defined IEEE behaviour, not a panic.
- loom: threshold-table swap passes; it found a use-after-free in the first version.

## What the spec revisions changed, and why

Each revision came from an independent reader of the spec finding a problem before it shipped. The changelog at the end of `docs/spec/hot-path.md` has details.

| Revision | Found by | Main change |
| --- | --- | --- |
| 2 | Simulator | Future timestamps no longer poison `last_event_ns`; held-back counter samples are out of order, not overflow |
| 3 | Lean model | Flags of samples dropped at the sample rung were lost (a real "hidden hazard" bug); 16 ambiguities settled |
| 4 | Lean model | NaN bounds invalid; held count never saturates |
| 5 | Rust core | Nine clarifications, each checked against Lean |
| 6 | `messy-clean` simulation | Counter epochs (`start_ns`), `retire` (fixes state leaking under pod churn), configuration classes |
| 7 | Criterion 15 | Template clusters: series of one cluster are processed as their representative (ADR 20) |

## Setting up the new machine

```sh
git clone https://github.com/adrianco/plausibility && cd plausibility

# Rust (stable with edition 2024; built with 1.99.1)
cargo test --workspace --release
cargo run --release -p plausibility-sim -- all --scenarios scenarios --seed 1 --out out   # regenerates every scenario (out/ is gitignored, ~250 MB)

# Lean (elan; toolchain pinned in spec/lean/lean-toolchain, v4.36.0)
curl -sSf https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh | sh -s -- -y
(cd spec/lean && lake build && tests/run.sh)

# Go (built with 1.27; go.mod minimum 1.24)
(cd go && go vet ./... && go test ./...)
(cd go/processor && go test ./...)

# Visualiser
(cd viz && npm ci && npm run build)
cargo run --release -p plausibility-viz -- serve --port 8077      # then ?mode=replay&run=zone-failure-retry-storm-1

# Kani (optional, slow)
crates/plausibility-core/kani.sh setup && crates/plausibility-core/kani.sh all

# For M4 validation and M5 onward
brew install prometheus grafana
git clone https://github.com/ruvnet/ruvector ../ruvector && git -C ../ruvector checkout 36563ff
```

**Three-way conformance check** (Lean, Rust, Go on every scenario):

```sh
cargo build --release -p plausibility-difftest
(cd go && go build -o bin/ ./cmd/...)
L=spec/lean/.lake/build/bin/plausibility-lean
for d in out/*-1; do
  $L $d/input.jsonl > /tmp/l.jsonl
  target/release/plausibility-run $d/input.jsonl /tmp/r.jsonl
  go/bin/plausibility-run-go $d/input.jsonl > /tmp/g.jsonl
  echo "$d rust: $(go/bin/plausibility-compare /tmp/l.jsonl /tmp/r.jsonl 1 | tail -1) go: $(go/bin/plausibility-compare /tmp/l.jsonl /tmp/g.jsonl 1 | tail -1)"
done
```

**Random-stream campaign** (criterion 34; resume from the log's seed or start fresh):

```sh
target/release/difftest gen 3000 777 /tmp/r.jsonl                       # 3 000 streams, Rust vs Lean
target/release/difftest campaign 10000000 2000 6000001 6 /tmp/campaign   # full campaign, ~4 h at 6 jobs
```

**ruflo / RuPro MCP.** RuPro normally passes its two MCP servers to Claude Code when it launches a session. A session started any other way needs them registered locally (not committed), using the paths in `/Applications/RuPro.app/Contents/Resources/runtime/launcher/bundled-console-mcp.mjs`:

```sh
R=/Applications/RuPro.app/Contents/Resources/runtime
N=$R/$(python3 -c "import json;print(json.load(open('$R/manifest.json'))['node'])")
claude mcp add --scope local rupro-bundled-ruflo -- "$N" "$R/ruflo/node_modules/ruflo/bin/ruflo.js" mcp start --transport stdio
claude mcp add --scope local rupro-bundled-desktop -- "$N" "$R/launcher/ui-control-mcp.mjs"
```

The ruflo swarm and task board state lived in RuPro's own store on the old machine and is not in this repository; this file and `docs/ACCEPTANCE.md` are the record.

## Memory: what crashed the hosts, and the rules now

Measured 10 December 2026 after a third lockup (64 GB M5 Pro, rebooted 14:33 with no panic or jetsam report). Each tool was run alone under a process-tree RSS watchdog.

| Tool | Peak memory | Verdict |
| --- | --- | --- |
| Kani whole-filter harness (`observe_existing_sample`) | 12.7 GB after 89 s and still rising about 140 MB/s, killed | **Main cause.** Two at once with a 20-minute limit fill 64 GB; the earlier crash had the same harnesses running to their 25-minute limit |
| `difftest campaign`, 6 jobs (before `15d1d82`) | 5.4 GB after one chunk, 17 GB after 60 chunks; 137 GB of temporary files in 20 minutes | **Contributor.** Buffered each chunk's whole output. Fixed: streams through pipes, flat at about 150 MB for 6 jobs, no files |
| Lean model, largest scenario (slow-leak, 64 MB) | 6 MB | Streams, constant memory |
| Lean proof files (`lake env lean`) | 0.4 to 0.7 GB each | Fine; `lake build` runs them in parallel |
| Lean `tests/run.sh` | 63 MB | Fine |
| Simulator, all 19 scenarios | 7 MB | Streams |
| Rust `plausibility-run` | 10 to 12 MB | Fine |
| Go `plausibility-run-go`, slow-leak | 300 MB | Buffers a whole stream before processing, about 5 times the input; fine at this size, worth streaming |
| `cargo test --workspace` | 1.1 GB | Fine |

No true leak was found: the `leaks` tool reports 0 leaked bytes for the campaign driver, and a single job levels off.

Rules:

- Kani runs only through `kani.sh`, which wraps every harness in `scripts/memcap.sh` (`KANI_MEM_MB`, default 8000; `KANI_TIMEOUT`, default 600 s). One harness at a time, never alongside another heavy job.
- Wrap any long or unfamiliar heavy command in `scripts/memcap.sh <MB> ...`.
- Budget for concurrent work on a 64 GB machine: at most 32 GB committed across all jobs, leaving the rest for the OS and apps.

## Further work

The product is feature complete; these are improvements, in rough priority:

1. **Canary loss after a long gap** (found by the incident scenarios), done; and **more incident scenarios**. Rule fixed 16 December 2026 (`canary.rs`, `degradation.rs`): a resume after a reported silence, or across a gap longer than the silence threshold, counts its lost numbers once; the resume clears the silence's outcomes and ends the path hold it armed; only a new failure arms or extends a path hold, and a full window of clean deliveries ends it. Also fixed: `silent` never fired for a canary that had not failed before (`now - i64::MIN` wrapped in release builds). Cold-path false positives, seeds 1 to 5: facebook-2021 6 532 to 53, aws-kinesis-2020 2 093 to 147; detection and false positives on the other four incidents and on nine golden scenarios (seeds 1 to 10) unchanged. These six are now tuning scenarios. Held-out set 2 (17 December 2026: fastly-2021, cloudflare-analytics-2023, gcp-network-2019, aws-us-east-1-2021; `docs/spec/incident-scenarios.md`): every detectable injection detected, cold-path false positives 0 to 5.2e-4, no clean control action held; residuals are the path hold outlasting the scorer's grace and log-series lag. Still to do: more incidents worth modelling need small simulator features: GitHub 21 October 2018 (two primaries, split brain), Roblox October 2021 (monitoring that depends on the failing system).
2. **Remaining cold-path false positives**: ~~lag `DEGRADATION` on log series~~ fixed 17 December 2026 (ADR 19 amendment: a 200 ms lag sigma floor for log series; golden false positives 414 to 279 over seeds 1 to 10, clean-run 59 to 0, detection unchanged). Path holds now end after 3 clean canaries (ADR 19 amendment; aws-kinesis-2020 147 to 15). Still open: per-series drift holds after a two-zone degradation (gcp-network-2019, 62); `MISSING` at a deploy announced at the moment it stops (a hot-path staleness deadline already armed); flags held a few seconds past the scorer's 3-interval grace after redundant-corruption injections. The simulated autoscaler did not act under the incidents' load surges, so acting on stale or misleading metrics (Kinesis, Slack) is untested.
3. ~~**Processor retention** shorter than a gap loses the `MISSING` flag (8 against 10 on single-missing in Prometheus)~~ Done 12 December 2026: the Missing records were emitted; the returning samples of the two series silent longer than their retention (30 s) came back as new series without the flag. Retire-by-timeout now waits for the Missing record and remembers the series, so its return carries `MISSING`: 10 of 10 on single-missing replayed through the processor with retention 10 (`TestRetentionKeepsMissing`, `TestReplayRetentionMissing`), and 10 against 10 in Prometheus (`CHECK_RETENTION_FACTOR=10 deploy/check.sh single-missing`).
4. **Kani**: ~~beyond capacity 1, and lookup with two or more table entries under the 8 GB cap~~ Done 12 December 2026 (ADR 9 amendment): all 87 harnesses verify at revision 7; capacity 2 on selected shapes; lookup with 2 and 3 entries and `rep` with up to 3 cluster entries on the builder's output form. Remaining: the table builder with 2 or more entries (needs its sorts replaced or stubbed under `cfg(kani)`), capacity 2 with pending summaries and for the observe phases, capacity 3.
5. **Lean**: the one open property, decimal conversion and the JSON codec (tested against Python and by differential testing, not proved).
6. ~~**Go cold-path client** (gRPC) for the Collector processor~~ Done 12 December 2026 (ADR 8 amendment, cold-path.md "gRPC service"): `plausibility-cold-grpc` (feature `grpc`) and the processor's `cold.endpoint` client. Over gRPC, single-zeroed gives 116 `ZEROED` records and single-coordination 695 `COORDINATION`, the same as in-process (`scripts/cold-grpc-e2e.sh`, in CI). The processor also exposes the drain gauges (`plausibility_drain_active`, `plausibility_drain_overdue`), and its logs pipeline has a client that gets template clusters (`planned-drain`, `forgotten-drain` and `zone-failure-retry-storm` in the same script). Cluster ids in the hot path are done too (spec revision 7, ADR 20).
7. **ruVector**: eleven draft PRs open (#1574 to #1581, #1587 to #1589; ADR 16 status, 12 December 2026), all mergeable, none reviewed, CI waiting for a maintainer to approve first-time-contributor workflows; evidence added to #1587 and #1588. Upstream `main` has not moved since `36563ff`. Still to do: rebase the four `TileZero::decide` PRs as they land, move `plausibility-memory`, `-control` and `-model` to merged versions (and onto #1588's per-action evidence in `gate.rs`), and the skipped follow-ups (OTLP ingestion after #1581, Go bindings via a C ABI).

## Repository map

| Path | Contents |
| --- | --- |
| `docs/` | Design, PRFAQ, acceptance criteria, ADRs, specs, this file, the published site: basic simulation (`index.html`, traces in `basic/traces/`), `zone-failure-demo.html`, incident replays (`incidents.html`, `incidents/`, built by `scripts/incidents.sh`), the step-by-step explainer (`explainer.html`, frames in `explainer/frames/`), `about.html`, README images (`images/`) |
| `crates/plausibility-basic` | Basic simulation (ADR 17): cases, runner, trace writer; `--check` in CI |
| `crates/plausibility-core` | Rust hot path (no dependencies, `no_std`), loom tests, Kani harnesses, benches |
| `crates/plausibility-corpus` | JSONL formats (including `latency.jsonl`, hot-path timings), comparison by bit pattern |
| `crates/plausibility-sim` | Simulator, scorer, OTLP export (`--features grpc` for live playback) |
| `crates/plausibility-difftest` | `difftest` (Rust vs Lean, random streams, campaign) and `plausibility-run` |
| `crates/plausibility-viz` | Visualiser server: live, replay, export |
| `spec/lean` | Lean 4 executable model, proofs, tests, campaign log |
| `go/` | Go core, `plausibility-run-go`, `plausibility-compare`, Collector processor (separate module), `ocb` config |
| `viz/` | Web app (TypeScript, esbuild) |
| `crates/plausibility-memory` | Cold path (M5, M6): `plausibility-cold` (also records hot-path `observe()` timings), `plausibility-cold-grpc` |
| `crates/plausibility-control` | Control filter (M7): MCP proxy on `mcp-gate` |
| `crates/plausibility-model` | Model filter (M8) |
| `schemas/`, `contracts/` | Control contract schema and simulated controllers' contracts |
| `corpus/`, `scripts/` | Golden manifest; `golden.sh`, `memcap.sh` |
| `deploy/` | Prometheus and Grafana validation; `deploy/kubernetes/`: Dockerfiles, kustomize manifests, Helm values, kind test (ADR 21) |
| `scenarios/` | 26 scenario files (all in the golden manifest); `scenarios/incidents/`: 10 incident scenarios (6 tuning, 4 held out on 17 December 2026), outside the golden manifest |

## Branches

`main` is the only long-lived branch. `mission/plausibility` was the working branch; its last commit (`d585064`) is in `main`, and it is no longer updated. GitHub Pages serves `main` `/docs`. Releases are built from `v*` tags (`.github/workflows/release.yml`).
