# PlausibilitySpec: Lean 4 model of the hot path

This is the executable specification of `docs/spec/hot-path.md` (revision 2) with proofs of its
section 10 properties. Following ADR 9 and the AWS Cedar approach, the model is the tie-breaker
between the prose and the Rust and Go implementations. It compiles to a native binary,
`plausibility-lean`, which produces `expected.jsonl` for the golden corpus and is the reference in
differential testing (ADR 4).

Core Lean 4.36 and its `Std` library only. There are no Mathlib or Batteries dependencies.

## Build and run

```sh
export PATH="$HOME/.elan/bin:$PATH"      # toolchain pinned in lean-toolchain (v4.36.0)
cd spec/lean
lake build                                # model, codec, all proofs, and the executable (~10 s clean)
.lake/build/bin/plausibility-lean input.jsonl > output.jsonl   # or read stdin
.lake/build/bin/plausibility-lean --reference-staleness input.jsonl   # slow reference staleness
tests/run.sh                              # all tests
```

`lake build` checks every proof. A failing proof fails the build.

Throughput: about 42,000 samples/s, which is 1 M samples (100k series, every rung, staleness ticks) in 24 s with 45 MB RSS on the development Mac. Times are modelled as unbounded `Int` clamped to the `i64` range, so values above 2^31 use GMP. Most of the remaining cost is bignum time arithmetic and exact float formatting. Neither affects correctness.

## Model structure

| File | Contents |
| --- | --- |
| `PlausibilitySpec/Arith.lean` | Saturating `i64`/`u32`/`u64` arithmetic: `Int`/`Nat` clamped after every operation. Also `ewma`, floor division and `lag_ms` (section 1). |
| `PlausibilitySpec/Value.lean` | `ValueOps`: the only value operations the spec permits (IEEE `<`, `==`, bit equality, NaN/inf/sign classification, the `max_step` subtraction and `abs`, the summary `+`, and bits for the sketch). It also defines the `Float` instance. The core is generic over it and no laws are assumed. |
| `PlausibilitySpec/Flags.lean` | Flag bits, actions, rungs and confidence (section 8). |
| `PlausibilitySpec/Sketch.lean` | The 64-bin bit-indexed sketch (7.4). |
| `PlausibilitySpec/Types.lean` | Sample, config, per-series and global state, records and events. The series table is a `Std.HashMap`; staleness uses a `Std.TreeSet` index of `(deadline_ns, series)`. |
| `PlausibilitySpec/Model.lean` | `observe`, `tick`, `flush`, `step`, `runEvents` as pure functions `Config → State → input → State × List Record`. Each section of the spec maps to a named function: `fireStaleness`, `rollWindow`, `escalate`, `hotFlags`, `updateState`, `ladder` and `processSeries`. |
| `PlausibilitySpec/Decimal.lean` | Correctly rounded decimal to binary64 conversion (exact rational, round half to even, subnormals, overflow) and round-tripping output. |
| `PlausibilitySpec/Json.lean`, `Codec.lean`, `Main.lean` | The JSON Lines reader and writer for `docs/spec/formats.md`, and the CLI. |
| `PlausibilitySpec/Proofs/*.lean` | The proofs (see below). |

Notes on the model:

- **Staleness order.** Due series are popped from the `TreeSet` index in ascending `(deadline_ns, series)` order. `--reference-staleness` instead computes the reference definition by scanning the table, filtering and sorting. `tests/run.sh` checks that the two give byte-identical output.
- **Ghost members.** Pending runs and summaries carry a list of the samples folded into them, with their flags (`members`). The list is never serialised. It is bounded by one window's samples and exists only so that properties 5 and 6 can be stated about real outputs.
- **Number conversion.** Lean's own `Float.ofScientific` is *not* correctly rounded on hard inputs, so decimal input is parsed exactly. `tests/float_check.py` compares 20,041 inputs (hard cases and random ones) bit for bit against Python's correctly rounded `float()`, with 0 mismatches, and checks that every formatted output parses back to the same bits. Output uses the shortest of 15, 16 or 17 significant digits that round-trips, so it is not always the shortest form.
- **Config validation.** A config with `window_ns <= 0` or `sample_keep == 0` is rejected (see ambiguity A13).

## Proof status (hot-path.md section 10)

Every theorem is generic over `ValueOps`, with no IEEE assumptions. `#print axioms` (in `Proofs/Axioms.lean`, printed by every build) shows that each one depends only on `propext`, `Classical.choice` and `Quot.sound`. None uses `sorryAx`, and none uses `bv_decide` or `native_decide` (`Lean.ofReduceBool`). The source contains no `sorry`.

| # | Property | Status | Theorem (file) |
| --- | --- | --- | --- |
| 1 | Accounting: per series, the sum over Sample/Run/Summary records of `1 + suppressed`, plus what is pending (run/summary count + `held_suppressed`), equals the samples received, over any event stream including config replacements | **Proved** | `accounting` (Accounting.lean) |
| 1 | After `flush()`, emitted alone equals received | **Proved** | `accounting_after_flush` |
| 2 | Fail-open: every `observe` adds exactly one to its series' accounting and none to others. This includes the cardinality-cap `UNCHECKED` path, staleness firing, roll and escalation flushes, and every rung. `tick` and `flush` conserve it. | **Proved** | `fail_open`, `observe_ok`, `tick_ok`, `flush_ok` |
| 3 | Determinism: output is a function of the input sequence and table, with no clock, I/O or randomness | **Proved** (trivial for a pure total function) | `determinism`, `runEvents_cons` (Determinism.lean) |
| 4 | Flag soundness and completeness: for each hot flag, flag ∈ `hotFlags` ↔ its section 6 condition, transcribed independently as a `Prop` in `Spec` | **Proved** for MISSING, OVERFLOW, CORRUPT, OUT_OF_ORDER, TOO_RAPID, INFREQUENT and DELAYED | `missing_iff` … `delayed_iff` (FlagSoundness.lean) |
| 4 | …and the checks in `observe` see the pre-sample state; the window count used is the post-roll, post-increment count; `observe` attaches exactly `hotFlags` | **Proved** | `checkFields_pre`, `windowCount_pre`, `processSeries_flags`, `mkFlags_only_hot` |
| 5 | No hidden hazards: every emitted Run/Summary has `SUMMARISED`, and every flag of every sample folded into it is in its verdict | **Proved** | `no_hidden_hazards` (Hazards.lean) |
| 5 | What is folded is the observed sample with its computed flags | **Proved** | `ladder_folds` |
| 6 | Summary exactness: `count` = samples added; `sum` = left fold of `+` from `+0.0` over non-NaN values in arrival order | **Proved** | `summary_exact` |

### Open properties

These are not proved. They are recorded here and never removed (ADR 9).

1. **Staleness index = reference.** The model does not prove that the `TreeSet` index yields exactly the series with `deadline_ns <= now` and `missing_reported = false` in ascending `(deadline_ns, series)` order. That needs an invariant linking the index to the table, maintained by `observeSeries` and `fireOne`. The accounting, fail-open and hazard proofs hold for any firing order, because they quantify over the due list. The order is checked differentially (`--reference-staleness`) on random streams by `tests/run.sh`. Remaining work: state `index = {(ss.deadline, s) | table[s] = ss, ¬ss.missingReported}` as an invariant and prove that `collectDue` returns its sorted prefix. Sortedness of `refDue` (via `List.sorted_mergeSort`) is also unproved.
2. **Property 5 for samples dropped at the sample rung** is false for the specification as written (ambiguity A3). The hazard flags of a dropped sample are not carried by the record that accounts for it. `tests/cases/hidden_hazard_sample_rung` demonstrates this. The theorem proved is property 5 for runs and summaries.
3. **Decimal conversion and JSON codec correctness** are tested, not proved.
4. **Unbounded `held_suppressed`.** It is modelled as `Nat` and clamped to `u32` on output. This differs from a saturating `u32` only after 2^32-1 consecutive dropped samples, where the flush `Run` count would differ.
5. **Bounded state** (`series_count <= max_series`) is not proved. It is false when a config replacement lowers `max_series` (ambiguity A9).

## Tests

`tests/run.sh` runs these checks:

- `tests/cases/*.input.jsonl`: hand-written inputs. Their `*.expected.jsonl` outputs were worked out by hand from the specification: one per check and per ladder rung, plus the cardinality cap, cold flags with a mid-stream table replacement, JSON number forms, and flush of held samples. Outputs are compared field by field, with f64 compared by bit pattern (`tests/compare.py`).
  `missing`, `overflow`, `corrupt`, `out_of_order` and `delayed_infrequent` cover the checks. `ladder` goes pass → dedup (extend, differing value) → summarise (with NaN, sum/min/max/sketch) → sample (keep 1 in 2, visible `suppressed`), then de-escalates one rung per window. `held_flush`, `hidden_hazard_sample_rung`, `unchecked`, `cold` and `numbers` cover the remaining cases.
- `tests/float_check.py`: decimal conversion against Python.
- Random streams (`tests/gen_stream.py`): index staleness against reference staleness, and the accounting invariant checked on the output (`tests/check_accounting.py`).

## Specification ambiguities and issues

The model takes the most literal reading in each case. Each entry gives the proposed fix.

- **A1 Decreasing arrival.** All computation (lag, dt, windows, run `first_ns`/`last_ns`, deadlines) uses the effective arrival `now = max(now, arrival_ns)`, but the emitted `Sample` record echoes the original `arrival_ns`. *Fix:* state this explicitly.
- **A2 Record `rung`.** The rung is the series rung at emission. At a window roll, 7.1 re-chooses the rung *before* flushing, so a Run or Summary flushed at a roll carries the new rung (for example a Run with rung `pass`, as in the `ladder` test). At escalation the flush precedes the change, so the record carries the old rung. *Fix:* a Run/Summary carries the rung it was built at, or the roll flushes before re-choosing.
- **A3 Hidden hazards at the sample rung (bug against property 5).** Dropped samples are accounted for by the next `Sample` record's `suppressed`, or by the flush Run, but their flags are not carried, so a dropped CORRUPT sample disappears. *Fix:* add `held_flags: u16`, OR each dropped sample's flags into it, OR it into the next kept Sample verdict and the flush Run, and reset it with `held_suppressed`.
- **A4 `-inf` with a finite `min`** sets OVERFLOW (6.2) and also CORRUPT (6.3 `value < min`), which gives confidence 0 and contradicts "infinity is overflow, not corruption". *Fix:* exclude infinities from the `value < min` corrupt rule.
- **A5 `held_suppressed`.** Section 4 says every `Sample` record reports `held_suppressed`, but 7.3 resets it only at the sample rung. The model reports and resets it on every Sample record, including `pass` and `annotate`. The flush Run uses value = state `last_value` (possibly NaN), `first_ns = last_ns = last_arrival_ns`, `lag_ms` 0 and the current rung, and it is emitted after that series' pending record. *Fix:* specify all of this, or track the held first/last time and value.
- **A6 `lag_ms` of records not derived from one sample.** Missing gets 0, the flush Run gets 0, and a Run or Summary gets the lag of the last sample folded in. *Fix:* specify.
- **A7 Global window.** Its length is unspecified, so the model uses the default config's `window_ns`. The start is initialised to `i64::MIN`, so the first checked sample rolls it to `floor(arrival)`. Cardinality-cap `UNCHECKED` samples are not counted. *Fix:* add `global_window_ns` or name the default.
- **A8 "Exactly one window elapsed".** The model uses `start + w <= arrival < start + 2w` (saturating). This is the same as `floor(arrival, w) == start + w` for aligned windows, but the two differ after a config replacement changes `window_ns`. *Fix:* pick one.
- **A9 Cardinality cap uses `series_count == max_series`.** If a config replacement lowers `max_series` below `series_count`, new series are created anyway. *Fix:* use `>=`.
- **A10 Cold flags.** The model ORs them, masked to bits 1, 3, 8 and 9, into every verdict of the series at emission time, including Missing, Run, Summary and the flush Run. It uses `now` at emission, so a run emitted after expiry gets `UNCHECKED`, not the flags that were valid when its samples arrived. The cardinality-cap record gets only `UNCHECKED`. An absent `cold_valid_until_ns` is `i64::MIN`, so with `cold_enabled` every series without a cold entry is `UNCHECKED`. *Fix:* confirm, or OR cold flags into the sample's flags at observe time.
- **A11 Action with only `UNCHECKED`.** The action is `pass`, because `UNCHECKED` is not a hazard bit (0 to 9). *Fix:* confirm.
- **A12 Summary details.** The sum starts at `+0.0`, so a summary of only `-0.0` values sums to `+0.0`. *Fix:* specify `+0.0` or `-0.0`. With no non-NaN values, min and max are NaN. Ties keep the first value (`-0.0` against `+0.0`). The sketch classifies non-finite, then zero (`== 0`, so `-0.0` counts as zero), then negative, then positive. The width of Run/Summary `count` is unspecified; `suppressed` is clamped to `u32`.
- **A13 Config validation.** `window_ns <= 0` makes floor division undefined and `sample_keep == 0` makes the modulo undefined, so the model rejects both. "The version must increase" is not enforced. *Fix:* specify rejection.
- **A14 `SUMMARISED` on a count-1 Run.** "Stands for more than one sample" conflicts with "every Run and Summary has SUMMARISED". The model always sets it. *Fix:* reword the bit's meaning.
- **A15 `sample_counter`** never resets: it persists across windows and ladder episodes, saturating at `u32`. *Fix:* confirm, or reset it when entering the sample rung.
- **A16 Duplicate rule (6.4)** compares `bits(value)` with `last_value`. That is not always the value of the sample that set `last_event_ns`: a NaN sample advances `last_event_ns` but not `last_value`, and the initial `last_value` is the canonical NaN `0x7ff8000000000000`. *Fix:* add a `has_value` guard, or state that `last_value` is compared as is.
- **A17 Section 6.6 cross-reference.** The text says "after step 4's update", but the EWMA is updated in 6.8 step 1. *Fix:* the reference.
- **A18 Revision 2 is modelled.** The changes are: 6.2 counter decrease only when not OUT_OF_ORDER; 6.8.1 no EWMA update when `missing_reported` was true; 6.8.3 no `last_event_ns` update on a future timestamp; 6.8.4 no `last_value` update when OUT_OF_ORDER; 6.5a pre-sample `count` in both warmup comparisons, including INFREQUENT. All are covered by the soundness theorems and by the `corrupt`, `overflow`, `out_of_order` and `missing` tests.
