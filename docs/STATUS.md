# Status and handoff

10 December 2026 · written for moving development to a new machine after two host crashes; updated 11 December 2026 after milestones 5 to 8

Everything below is committed and pushed. `main` and `mission/plausibility` point at the same commit. Nothing was lost in the crashes: uncommitted agent work was recovered and committed, marked WIP where it was not verified.

## Summary

| Milestone | State |
| --- | --- |
| M0 Product definition | Done: PRFAQ, acceptance criteria, ADRs 1 to 16, hot-path spec (revision 6), formats spec |
| M1 Simulator | Done: 23 scenarios; golden corpus as a hash manifest (`corpus/golden.tsv`, `scripts/golden.sh`, ADR 4 amendment), verified in CI on Linux |
| M2 Rust reference core | Done except complete Kani whole-filter proofs (in progress, under an 8 GB cap) |
| M2 Lean model and proofs | Done to revision 6, proofs audited and extended for epochs, retire and classes. 10-million-stream three-way campaign complete (Lean = Rust = Go, 0 divergences, 4.86 billion records, 11 December 2026) |
| M3 Go port and Collector processor | Done: matches Lean on the golden corpus and 10 million random streams; ocb Collector smoke test; 0 allocations per sample; p99 not yet shown under 1 µs on a quiet machine |
| M4 Visualisation | Done for all four layers (hot, cold, control, model), live, replay and export (criterion 27). Demo live at https://adrianco.github.io/plausibility/zone-failure-demo.html |
| M5 Cold path on ruVector | Done: `plausibility-memory`; hazards 2 (80%), 4 cross-signal (100%), 9 (100%) over 5 seeds; cold-path-down fail-open tested; restart gaps explained (`docs/spec/cold-path.md`) |
| M6 State memory, canaries | Done: canaries, CUSUM drift (`ruvector-cusum`), proof-gated thresholds, state memory (off by default: adds no detection), operator feedback; hazard 10 detected 15/15 slow-leak, 20/20 single-degradation, 5/5 pipeline-degradation |
| M7 Control filter | Done: contract schema and importers (HPA, OpenSLO), `plausibility-control` MCP proxy on `mcp-gate`; 60/60 control hazards on tuning and held-out seeds; gate kernel under wazero 317 ns per decision (`docs/spec/control-filter.md`) |
| M8 Model filter | Done: `plausibility-model`; wrong-bottleneck detected on 10 of 10 seeds; model hazards 5/5 on tuning seeds, 5/5 held-out except degradation 4/5 (`docs/spec/model-filter.md`) |
| Grafana and Prometheus validation | Done: `deploy/check.sh`, per-flag Prometheus counts equal the reference on 9 scenarios; provisioned dashboard |
| ruVector fork and PRs | Fork `adrianco/RuVector`; draft PRs ruvnet/RuVector#1574 (CUSUM), #1575 (quantile sketch), #1576 (prime-radiant deadlock), #1577 (sona features) |

## Verified results

All measured on the original machine (macOS arm64), at the commits noted.

**Conformance (criteria 10, 34).**

- Rust and Lean produce identical output on all 19 scenarios at revision 6 (about 2.2 million records), on 3 000 random revision-6 streams (1.48 million records), and on 400 000 random revision-6 streams (194 million records) in the interrupted campaign (`spec/lean/campaign.log`). Zero divergences.
- Go matches Lean on all 19 scenarios at revision 6, but diverges on 1 077 of 3 000 random revision-6 streams: Go sets `OVERFLOW` on a counter decrease across a counter-epoch change where Lean does not (spec section 6.1a, 6.2). The Go agent was fixing this when the host crashed; its last changes (`go/core/config.go`, `go/processor/plausibilityprocessor/factory.go`) are committed as WIP in 55aeeb8 and unverified.

**Detection (criteria 12, 16).** With the spec's own model (Lean) and the Rust core:

- Hot-path hazards: 320 of 320 injections detected over 10 seeds of the seven single-hazard scenarios (revision 4), and 100 percent in every scenario at revision 6. Worst time to detect: corrupt 4.9 s, overflow 9.3 s, too rapid 10.1 s, out of order 12.3 s, delayed 20.1 s, missing 29.6 s, infrequent 122.7 s.
- False positives: 0 in 6.6 million clean samples (clean-run, 10 seeds). On `messy-clean` (deploy restarts, pod churn, scaling, network blips, clock skew, jitter), 2.3e-4 at revision 6, all of them `MISSING` across the few seconds of a process restart: an honest flag that the cold path is meant to explain from deploy events.
- Caveat: injectors were written from the spec's definitions, so these are best-case numbers. `messy-clean` is the first realism check; more is needed.
- Cold-path hazards (zeroed, coordination, degradation) and control and model hazards score 0: not implemented yet.

**Performance (criterion 11).** Rust `observe` at 100 000 active series: 77 ns mean, 156 ns p99 (batches of 64), zero allocations per sample across all rungs, staleness, flush and the cap path. Measured at revision 4; re-measure at revision 6. Go benchmarks were not reported before the crash.

**Proofs (criteria 33, 35, 36).**

- Lean: accounting, fail-open, determinism, flag soundness and completeness for the seven hot-path flags, no hidden hazards (including samples dropped at the sample rung), summary exactness, and the `held_suppressed` bound, all proved with no `sorry`; axioms are only `propext`, `Classical.choice`, `Quot.sound`. Proved through revision 4 by report; revision 6 builds clean and passes tests, but check `spec/lean/README.md`'s proof table covers retire and counter epochs. Open properties are listed there (main one: the staleness index fires in exactly the reference order is tested, not proved).
- loom: threshold-table swap passes; it found a use-after-free in the first version.
- Kani: `sketch_insert_full`, `timer_heap_symbolic` and `verdict_round_trip` verify. The whole-filter harnesses (`observe`/`tick`/`flush`) timed out at 25 minutes; restructuring them was in progress at the crash. `crates/plausibility-core/kani.sh setup` installs a private toolchain under `~/.local/share/plausibility-kani` without touching the shell profile.

## What the spec revisions changed, and why

Each revision came from an independent reader of the spec finding a problem before it shipped. The changelog at the end of `docs/spec/hot-path.md` has details.

| Revision | Found by | Main change |
| --- | --- | --- |
| 2 | Simulator | Future timestamps no longer poison `last_event_ns`; held-back counter samples are out of order, not overflow |
| 3 | Lean model | Flags of samples dropped at the sample rung were lost (a real "hidden hazard" bug); 16 ambiguities settled |
| 4 | Lean model | NaN bounds invalid; held count never saturates |
| 5 | Rust core | Nine clarifications, each checked against Lean |
| 6 | `messy-clean` simulation | Counter epochs (`start_ns`), `retire` (fixes state leaking under pod churn), configuration classes |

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

## Next steps, in order

1. **Go revision 6 divergence.** Reproduce with the random streams above, compare `go/core` against `crates/plausibility-core/src/filter.rs` on the epoch rules, fix until zero divergences on at least 100 000 random streams. Then Go benchmarks (p99, zero allocations), the processor's `start_ns`, `class` and `retire` handling, and the `ocb` Collector build in `go/collector/` with a smoke run.
2. **Finish the 10-million-stream campaign** (Lean vs Rust, then add Go).
3. **Kani whole-filter proofs**: fixed-size storage under `cfg(kani)` or per-path harnesses, each under 10 minutes.
4. **Golden corpus** (criterion 8): inputs are 9 to 54 MB per scenario, too large for git. Proposed: check in a manifest of scenario, seed and SHA-256 of `input.jsonl` and of the Lean `expected.jsonl`, and regenerate in CI (the simulator is deterministic). Record this as an amendment to ADR 4.
5. **Grafana validation** (criterion 28): Collector with the processor, Prometheus exporter, provisioned dashboard, check script against the simulator scoreboard, using `plausibility-sim run --otlp-grpc` playback.
6. **M5 cold path** on ruVector (ADR 8, 10): topology graph, hazards 2, 4 and 9, restart-gap explanation from deploy events, near-duplicate clustering. Then M6 to M8 per ADRs 13 to 15.
7. **ruVector fork and draft PRs** (ADR 16), each confirmed before opening.
8. Re-measure Rust latency at revision 6; investigate the 2-minute worst case for `infrequent`.

## Repository map

| Path | Contents |
| --- | --- |
| `docs/` | Design, PRFAQ, acceptance criteria, ADRs, specs, this file, the published demo (`index.html`, `zone-failure-demo.html`) |
| `crates/plausibility-core` | Rust hot path (no dependencies, `no_std`), loom tests, Kani harnesses, benches |
| `crates/plausibility-corpus` | JSONL formats, comparison by bit pattern |
| `crates/plausibility-sim` | Simulator, scorer, OTLP export (`--features grpc` for live playback) |
| `crates/plausibility-difftest` | `difftest` (Rust vs Lean, random streams, campaign) and `plausibility-run` |
| `crates/plausibility-viz` | Visualiser server: live, replay, export |
| `spec/lean` | Lean 4 executable model, proofs, tests, campaign log |
| `go/` | Go core, `plausibility-run-go`, `plausibility-compare`, Collector processor (separate module), `ocb` config |
| `viz/` | Web app (TypeScript, esbuild) |
| `scenarios/` | 19 scenario files |

## Branches

`main` is the only long-lived branch; `mission/plausibility` was the working branch and is identical to it at handoff. GitHub Pages serves `main` `/docs`.
