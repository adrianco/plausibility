# 17. Basic simulation: one filter, ten hazards, visible state

Status: proposed · 12 December 2026 · issue #2

## Context

The simulator (ADR 12) models a multi-zone system with controllers, retries and load shedding, and the visualizer (ADR 11) draws all of it. That makes it good for scoring and demos, but too much for seeing what the filter does with one bad sample, or why the cold path reached a verdict. Nothing at present shows the internal state of the ruVector components while they work.

The existing simulator and visualizer stay as they are. This ADR adds a second, minimal setup beside them.

## Decision

**Scope.** One filter: a single `ClosedLoop` (`plausibility-memory/src/closed_loop.rs`), which owns one hot-path `Filter` and one `ColdPath`. Each of the ten sensor-metric hazards can be generated on its own, plus a clean baseline and two compound cases: a metric stuck after a relabel, and a planned drain. The run shows, at every step, the samples going in, the records coming out, and the state behind them.

**Real code only.** Input is fed through `ClosedLoop::step` as `InputRecord`s (the ADR 4 stream format), so the hot/cold sequence, micro-batch boundaries and table publication are the production ones. There is no reimplementation of any check, and no mock behind any of the `plausibility-memory` traits: the ruVector-backed implementations (`GraphTopology`, `SheafCoherence`, `RestartAbsence`, `VectorClusterer`, the `ruvector-cusum` drift) are the ones in use.

**Packaging.** A new crate, `crates/plausibility-basic`, with one binary. It depends on `plausibility-core` and `plausibility-memory`, **not** on `plausibility-sim`, so it brings in none of the model system, zones, PRNG or scorer. The cases are plain Rust functions that return a `Vec<InputRecord>`, one function per hazard, readable in one file.

**Topology and context.** Seven hazards need only the subject signal. Hazards 2, 4 and 9 cannot be detected without relationships, so every case declares the same smallest topology. It is passed to `ClosedLoop::new` as a hand-written list of `TruthRecord`s holding only what the cold path's `Context` reads: series, edges, attributes (versions and labels), deploy events and control actions. There are no `injection` records, which `Context` ignores anyway (ADR 12, "Topology"):

| Series | Role |
| --- | --- |
| `up.rps` | upstream neighbour of the subject |
| `svc.rps` | the subject: every fault is injected here |
| `down.rps` | downstream neighbour |
| `svc.rps.twin` | redundant measure of the subject (hazard 4) |
| `canary.value` | synthetic canary with a known value (hazard 10) |
| `svc.rps` (relabelled) | the subject's data under its new label set; appears only in case 11 |

The neighbours run clean in every case. The hot-path cases show them only as context.

**Cases.** Values are scripted, not random: one sample per second per series, with fixed values and fixed small offsets. Same input, same output, on every machine.

| # | Hazard | Script on `svc.rps` (or as noted) |
| --- | --- | --- |
| 0 | Clean | All series steady; expect no flags |
| 1 | Missing updates | Stop sending; ticks carry time past the deadline |
| 2 | Zeroed | Value goes to 0 while `up` and `down` stay non-zero |
| 3 | Overflowed | Counter wraps past its type bound, then a sign flip |
| 4 | Corrupted | One out-of-bounds value, then an in-bounds value that disagrees with the twin |
| 5 | Out of order | Sequence number and event time step backwards |
| 6 | Updates too rapid | A burst over the per-series token bucket, enough to move up the ladder |
| 7 | Updates infrequent | Interval stretched while the value keeps changing quickly |
| 8 | Updates delayed | Event-to-arrival lag rises over the per-hop baseline |
| 9 | Coordination problems | `down.rps` reports a different schema or unit version |
| 10 | Degradation over time | Learned baseline, then a slow ramp that CUSUM picks up; variant: canary off its known value |
| 11 | Stuck after relabel | A relabel changes the subject's labels. The live data moves to a new series, and the old series keeps reporting its last value at its normal interval |
| 12 | Planned drain | A declared `shift_traffic` takes the subject and `down.rps` to zero while `up.rps` keeps its traffic, then a `restore_traffic` brings them back |

**Cases 11 and 12** combine hazards, so each case names the flags it expects and the summary line reports what the current code actually does. A miss or a false flag here is a finding to record, not a reason to change the case.

- *Stuck after relabel.* This is a stuck-at fault. Like hazard 2 it is a value that stops tracking its neighbours, except the value is the last good one, not zero. It arrives on time and in bounds, so no hot-path check fires. Expected:
  - `COORDINATION` at the relabel, because the subject's label attributes now differ from the series it relates to;
  - `DEGRADATION` as the flat line persists, from drift against the learned baseline and growing coherence energy on the subject's edges while `up` and `down` keep moving;
  - the relabelled series is seen as a new series with no history.

  The step table shows the `prime-radiant` edge energies and the `ruvector-perception` score beside the zeroed case, so the two can be compared directly. Nothing in the code checks for stuck-at values today (12 December 2026). If neither flag fires, a stuck-at check (zero variance while related signals vary) becomes a follow-up issue.
- *Planned drain.* The drain is announced, so the correct result is **no unexplained flag**: the zeros are expected, and baselines are learned again on restore (`h10_control` already does this for `shift_traffic` and `restore_traffic`). Today a drain has no expected-zero window (issue #1), so `ZEROED` and flow-coherence flags are likely during it. The case records that gap as its baseline, and becomes the regression test once issue #1 lands. A variant with no `restore_traffic` is the forgotten drain, which should eventually be reported as overdue.

Case 10 needs a long baseline. The output therefore collapses runs of identical steps into one line with a count.

**State inspection.** Add read-only snapshot methods, compiled only with a new `inspect` cargo feature:

- `Filter`: per-series state (last value, last sequence and event time, staleness deadline, token bucket level, lag baseline, ladder rung) and `Stats`.
- `ColdPath` and the trait implementations behind it:
  - topology nodes and edges (`ruvector-graph`);
  - energy per edge from each `SheafCoherence` engine, using the existing `energies()` (`prime-radiant`);
  - per-series absence expectations and the last `GapVerdict` (`ruvector-perception`);
  - cluster count and assignments (`ruvector-core` HNSW);
  - CUSUM statistics and baselines per series (`ruvector-cusum`);
  - the last published threshold table and its version.
- `ClosedLoop`: accessors for the above, plus the next micro-batch boundary.

Snapshots are taken only between steps and allocate freely. With the feature off, the hot path compiles to what it is today, so the latency targets, zero-allocation tests, Kani proofs and loom models are unaffected.

**Output.**

1. A terminal step table: time, input, output records (confidence and flags), and the state that changed in that step. A summary line per case says which flag was expected, when it first appeared, and on which path.
2. `--json`: one JSON object per step with the same content, described by a schema in `schemas/`.
3. Later, and not part of this decision's first delivery: one static HTML page with no build step, which replays the JSON. It is separate from `viz/`.

**Tests.** The terminal and JSON output of every case is committed as an expected file and compared in CI, so the cases are documentation and regression tests at once. A further test runs the same input through `closed_loop::run` and asserts identical output records, so the basic run cannot drift from the production loop.

## Alternatives considered

- **A small scenario file for the existing simulator.** It would still bring in the model system, zones, noise and scorer, which is what makes the current setup hard to follow.
- **Extending the visualizer.** It is already the most complex part. The basic setup should be readable without it.
- **Debug logging in the cold path.** Unstructured, mixed with production code, and it can't be compared in CI.

## Consequences

- There is a second way to drive the filter, small enough to read in one sitting and to use when explaining a verdict.
- The `inspect` feature adds API surface on `Filter`, `ColdPath` and the ruVector adapters. It is a debugging interface, not a stable one, and the expected files will change when internals change.
- Cold-path verdicts arrive at the next micro-batch boundary, after the hot-path record for the same sample. The step table shows that delay openly, which is accurate and worth explaining, but means the cold-path cases read over several steps.
- Cases 11 and 12 may show misses or false flags against current code. They are kept as written, with their current results in the expected files, so a later fix appears as a reviewed change to those files.
- If a ruVector crate exposes no read access to the state we want to show, the adapter keeps its own copy of the inputs it passed in. Where that is not enough, it is a candidate upstream contribution (ADR 16).
