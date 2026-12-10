# PlausibilitySpec: Lean 4 model of the hot path

This is the executable specification of `docs/spec/hot-path.md` (revision 6) with proofs of its
section 10 properties. Following ADR 9 and the AWS Cedar approach, the model is the tie-breaker
between the prose and the Rust and Go implementations. It compiles to a native binary,
`plausibility-lean`, which produces `expected.jsonl` for the golden corpus and is the reference in
differential testing (ADR 4).

Core Lean 4.36 and its `Std` library only. There are no Mathlib or Batteries dependencies.

## Build and run

```sh
export PATH="$HOME/.elan/bin:$PATH"      # toolchain pinned in lean-toolchain (v4.36.0)
cd spec/lean
lake build                                # model, codec, all proofs, the executable
.lake/build/bin/plausibility-lean input.jsonl > output.jsonl     # or read stdin
.lake/build/bin/plausibility-lean --reference-staleness input.jsonl   # slow reference staleness
.lake/build/bin/plausibility-lean --selftest-arith                 # Int64 ops against Int references
tests/run.sh                              # all tests
```

`lake build` checks every proof. A failing proof fails the build.

**Batch mode, for differential testing.** A line `{"kind":"end"}` ends one stream. It is echoed to the output, and the next line starts a new stream with its own config. One process can therefore run any number of streams, avoiding about 7 ms of process start-up per stream.

**Throughput** (development Mac, output written to a file):

| Input | Samples/s |
| --- | --- |
| 420k samples, 2,000 series | 240k |
| 1M samples, 100k series, short decimal values | 215k |
| 1M samples, 100k series, random 17-digit values | 167k |

Times are native `Int64` with saturating operations. Sample lines in the formats.md key order take a fast decoder path; any other layout falls back to the general JSON reader. Input value text is echoed on output (see `FVal`). Seventeen-digit values cost more because their correctly rounded conversion needs big-integer arithmetic.

## Model structure

| File | Contents |
| --- | --- |
| `PlausibilitySpec/Arith.lean` | Native saturating `Int64` `satAdd`/`satSub`/`satMul`, `ewma3`, `floorTo` and `lagMs`. `Ref` holds the reference meaning: the exact `Int` result clamped to the `i64` range. |
| `PlausibilitySpec/Value.lean` | `ValueOps`: only the value operations the spec permits. The core is generic over it and no laws are assumed. The executable uses the instance `FVal`, a `Float` plus the JSON text it was read from, so input values are echoed exactly. |
| `PlausibilitySpec/Flags.lean`, `Sketch.lean` | Flags, rungs, actions and confidence (section 8); the sketch (7.4). |
| `PlausibilitySpec/Types.lean` | Samples, config, per-series state (including the held-run fields), global state, records and events. The series table is a `Std.HashMap`; staleness uses a `Std.TreeSet` index of `(deadline_ns, series)`. |
| `PlausibilitySpec/Model.lean` | `observe`, `tick`, `flush`, `step` and `runEvents` as pure functions `Config → State → input → State × List Record`. Each section of the spec maps to a named function, among them `Config.valid`, `fireStaleness`, `rollWindow`, `leaveSample`, `escalate`, `setRung`, `hotFlags`, `updateState`, `ladder`, `emitSample`, `holdSample`, `emitHeld` and `processSeries`. |
| `PlausibilitySpec/Decimal.lean` | Correctly rounded decimal-to-binary64 conversion and round-tripping output. |
| `PlausibilitySpec/Json.lean`, `Codec.lean`, `Main.lean` | The JSON Lines reader and writer for formats.md, and the CLI. |
| `PlausibilitySpec/Proofs/*.lean` | The proofs (see below). |

Notes on the model:

- **Ghost members.** Records, pending runs and summaries, and the held samples carry ghost lists of the samples they account for, each with its hot flags (`members`, `heldMembers`). The lists are never serialised and exist so that properties 5 and 6 can be stated about real outputs. They are bounded by one window's samples, or by the samples dropped between two kept ones.
- **Pass-rung Sample records.** These report and reset `held_suppressed`/`held_flags` exactly as kept samples do. By the spec both are always zero outside the sample rung, because the held run is emitted on leaving it, so the output is identical. This keeps the proofs uniform.
- **Staleness order.** `--reference-staleness` computes the due list by scanning and sorting the table. `tests/run.sh` checks that it gives byte-identical output to the index.
- **Number conversion.** Lean's own `Float.ofScientific` is not correctly rounded, so decimals are converted exactly. `tests/float_check.py` compares 20,041 inputs (hard cases and random ones) bit for bit with Python's correctly rounded `float()` and finds 0 mismatches.
- **Table validation.** This follows section 2.3, including the revision 4 rule that a NaN `min`, `max` or `max_step` is invalid. An invalid initial table makes the executable exit with an error. A later table that is invalid or not newer is rejected and counted in `rejectedTables`; the current table stays in force.

## Proof status (hot-path.md section 10)

All theorems are generic over `ValueOps`, with no IEEE assumptions. `#print axioms` (in `Proofs/Axioms.lean`, printed by every build) shows that each one depends only on `propext`, `Classical.choice` and `Quot.sound`. None uses `sorryAx`, `bv_decide` or `native_decide` (`Lean.ofReduceBool`). The source contains no `sorry`.

| # | Property | Status | Theorem (file) |
| --- | --- | --- | --- |
| 1 | Accounting: per series, the sum over Sample/Run/Summary records (held runs included) of `1 + suppressed`, plus what is still pending (run/summary count and `held_suppressed`), equals the samples received. This holds over any stream, including table replacements and rejections and `retire`. | **Proved** | `accounting` (Accounting.lean) |
| 1 | After `flush()`, emitted alone equals received | **Proved** | `accounting_after_flush` |
| 2 | Fail-open: every `observe` adds exactly one to its series' accounting and none to others. This holds on every path: cap/`UNCHECKED`, staleness (pending and held runs), roll and escalation flushes, leaving the sample rung, and every rung. `tick`, `flush` and `retire` conserve it. Retire flushes the pending record and held run, then deletes the series, leaving nothing pending. | **Proved** | `fail_open`, `observe_ok`, `tick_ok`, `flush_ok`, `retire_ok` |
| 3 | Determinism | **Proved** (trivial for a pure total function) | `determinism`, `runEvents_cons` |
| 4 | Flag soundness and completeness: flag ∈ `hotFlags` ↔ its section 6 condition, transcribed independently as a `Prop`. Covers MISSING, OVERFLOW (counter rule only when not out of order and not a counter-epoch change), CORRUPT (−inf excluded from the `min` rule), OUT_OF_ORDER (seq rule suppressed by an epoch change, old epochs out of order, duplicate rule guarded by `has_value`), TOO_RAPID, INFREQUENT and DELAYED | **Proved** | `missing_iff` … `delayed_iff` (FlagSoundness.lean) |
| 4 | …and the checks see the pre-sample state; the window count is the post-roll, post-increment count; `observe` attaches exactly `hotFlags` | **Proved** | `checkFields_pre`, `windowCount_pre`, `processSeries_flags`, `mkFlags_only_hot` |
| 5 | No hidden hazards, **including the sample rung**. Every emitted record accounts for exactly its members (`1 + suppressed` = their number), and every flag on any member is in its verdict. Members are: a Sample record, itself plus the dropped samples it reports; a Run or Summary, its folded samples; a held run, the dropped samples. Every Run and Summary is `SUMMARISED`. | **Proved** | `no_hidden_hazards` (Hazards.lean) |
| 5 | Each observed sample, with its computed flags, becomes a member of an emitted record, the pending run/summary, or the held samples | **Proved** | `ladder_accounts` |
| 6 | Summary exactness: `count` = samples added; `sum` = left fold of `+` from `+0.0` over non-NaN values in arrival order | **Proved** | `summary_exact` |
| – | Native `Int64` saturating add and subtract equal clamp(exact result) | **Proved** | `satAdd_toInt`, `satSub_toInt` (Proofs/Arith.lean) |
| – | Every emitted and pending Run/Summary `count` is at most `u32::MAX` (revision 5 size limit: a full run or summary is flushed before the next sample), so `suppressed` is exact | **Proved** | `no_hidden_hazards`, `RunOK`/`SumOK` in the invariant |
| – | `held_suppressed` never exceeds `u32::MAX` in any reachable state (revision 4: the held run is emitted before a drop would saturate it), so the accounting above holds with the spec's `u32` | **Proved** | `held_bounded`, `drop_stage` |

### Open properties

These are not proved. They are recorded here and never removed (ADR 9).

1. **Staleness index = reference.** The model does not prove that the `TreeSet` index yields exactly the due series in ascending `(deadline_ns, series)` order. All accounting and hazard proofs hold for any firing order, and the order is checked differentially (`--reference-staleness`) by `tests/run.sh`.
2. **Member conservation.** The model does not prove that members, once pending or held, reach an emitted record unchanged. It is true by construction (records copy the pending/held lists), and its counting form follows from properties 1 and 5 together. The multiset statement is not proved.
3. **`satMul`, `floorTo`, `ewma3` and `lagMs`** are checked against their `Int` references by `--selftest-arith` on about 1.5 M operand pairs, edge values included. They are not proved.
4. **Decimal conversion and the JSON codec**, including the fast sample-line decoder, are tested, not proved.
5. ~~Unbounded `held_suppressed`~~ **Closed in revision 4.** The model emits the held run before a drop would take `held_suppressed` past `u32::MAX`, and `held_bounded` proves the bound. The `Nat` field is therefore exactly the spec's `u32`.
6. **Held state is zero outside the sample rung.** The model does not prove that `held_suppressed = 0` whenever the rung is not `sample`. Outputs are identical either way (see the notes above).
7. **Bounded state** (`series_count <= max_series`) is not proved.

## Tests

`tests/run.sh` runs the following.

- **Hand-written cases.** `tests/cases/*.input.jsonl` inputs, with `*.expected.jsonl` outputs worked out by hand from the specification and compared field by field, f64 by bit pattern (`tests/compare.py`). The cases are:
  - Checks: `missing`, `overflow`, `corrupt`, `out_of_order`, `duplicate_guard`, `delayed_infrequent`.
  - Ladder: `ladder` (pass → dedup → summarise → sample, then de-escalation, with records carrying the rung they were built at), `sample_counter_reset`.
  - Held runs: `held_flush`, `held_leave` (held run on leaving the sample rung), `held_stale` (held run before `Missing`), `hidden_hazard_sample_rung` (a dropped CORRUPT sample's flag carried by the next kept sample).
  - Tables and cap: `global`, `tables` (rejected tables), `unchecked`, `cold`.
  - Revision 6: `epochs` (restart without OVERFLOW/OUT_OF_ORDER, old epoch out of order, `last_seq` reset), `retire` (pending run emitted, no Missing, a fresh series afterwards), `classes` (series entry over class entry over default, per sample).
  - Input formats: `numbers` (JSON number forms).
- **Batch mode** over all the cases in one process.
- **Rejection of invalid initial tables** (`tests/invalid_initial.jsonl`, and `tests/invalid_nan.jsonl` for a NaN bound). The `tables` case also rejects a later table with a NaN `max_step`.
- **Decimal conversion** against Python (`tests/float_check.py`).
- **`--selftest-arith`.**
- **Random streams** (`tests/gen_stream.py`): index staleness against reference staleness, and the accounting invariant checked on the output (`tests/check_accounting.py`).

## Specification issues

Revisions 3 to 5 resolved every issue raised by this model and by the Rust implementation. The model follows revision 5:

- `sample_counter` resets on any entry to the sample rung, whether by escalation or by de-escalation onto it after a table swap (`setRung`), and wraps modulo 2^32.
- Runs and summaries are flushed before a sample is added once their `count` has reached `u32::MAX`.
- The duplicate rule is independent of `seq`.
- Pass/annotate is decided on the final flags, including cold bits.
- Cap-overflow samples carry no cold bits.
- Effective arrival time is used everywhere except in the echoed sample.

It also follows revision 6:

- **Counter epochs.** Sample `start_ns` is compared with the state's `last_start_ns` (`epochChangeB`, `oldEpochB`).
- **Retire.** `retire` flushes the series' pending record and held run, then deletes its state and staleness index entry, without a `Missing` record.
- **Configuration classes.** `Config.resolve` takes the per-series entry, else the class entry, else the default, and is resolved for each sample. Class entries are validated like series entries.

New questions from revision 6, each modelled as stated:

- **C1 Cold flags.** Cold-path flags stay per series. They come from the per-series entry, else the default, never from a class entry, because Missing and flushed records have no sample class. *Proposed:* state that class entries carry no cold fields.
- **C2 Output.** The output `Sample` record does not echo `start_ns` or `class`, because formats.md lists only the input fields. *Proposed:* confirm.
- **C3 Retire timing.** `retire` does not fire staleness or advance `now` (it has no time). *Proposed:* confirm.

## Differential testing (acceptance criterion 34)

The Rust crate `plausibility-difftest` generates random edge-biased streams and runs this executable in batch mode. Its `campaign` subcommand runs parallel chunks, deletes its temporary files, and delta-minimises the first divergences:

```sh
cargo build --release -p plausibility-difftest
target/release/difftest campaign <streams> <chunk> <odd seed> <jobs> <tmpdir>
```
