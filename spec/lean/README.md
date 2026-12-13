# PlausibilitySpec: Lean 4 model of the hot path

This is the executable specification of `docs/spec/hot-path.md` (revision 7) with proofs of its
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
| `PlausibilitySpec/Proofs/*.lean` | The proofs (see below). `Revision6.lean` holds the statements specific to revisions 6 and 7 (epochs, retire, classes, cluster retire). `Staleness.lean`, `Members.lean` and `Bounds.lean` close the formerly open properties 1, 2, 6, 7 and 8. Proof-only helper definitions there (`State.forget`, `IndexInv`) do not change the model. `observeRest` (cap check and `observeSeries`) and `clusterRetire` moved into `Model.lean` at revision 7, where `observe` is defined from them. |

Notes on the model:

- **Ghost members.** Records, pending runs and summaries, and the held samples carry ghost lists of the samples they account for, each with its hot flags (`members`, `heldMembers`). The lists are never serialised and exist so that properties 5 and 6 can be stated about real outputs. They are bounded by one window's samples, or by the samples dropped between two kept ones.
- **Pass-rung Sample records.** These report and reset `held_suppressed`/`held_flags` exactly as kept samples do. By the spec both are always zero outside the sample rung, because the held run is emitted on leaving it (`held_zero_reachable` proves this for `held_suppressed`), so the output is identical. This keeps the proofs uniform.
- **Staleness order.** `--reference-staleness` computes the due list by scanning and sorting the table. `staleness_index_eq_ref` proves that it emits the same records as the index, and `tests/run.sh` also checks that the outputs are byte-identical.
- **Number conversion.** Lean's own `Float.ofScientific` is not correctly rounded, so decimals are converted exactly. `tests/float_check.py` compares 20,041 inputs (hard cases and random ones) bit for bit with Python's correctly rounded `float()` and finds 0 mismatches.
- **Template clusters (revision 7, 2.2b).** `Config.rep` is defined from the table's `clusters` map directly: the smallest series id with the same cluster id, found by a fold, or the id itself when unmapped. Rust and Go precompute the same map at table build. `observe` is `fireStaleness`, then `clusterRetire` (retire the received id's own state when its representative differs), then `observeRest` on `smp.keyed cfg`, the sample with its series replaced by the representative. The codec rejects a cluster id outside `u32` as a decode error.
- **Table validation.** This follows section 2.3, including the revision 4 rule that a NaN `min`, `max` or `max_step` is invalid. An invalid initial table makes the executable exit with an error. A later table that is invalid or not newer is rejected and counted in `rejectedTables`; the current table stays in force.

## Proof status (hot-path.md section 10)

**Revision audited: 7.** Every theorem below was checked against revision 7, not only rebuilt. The main theorems quantify over every revision-7 input, including tables with `clusters` installed, changed and dissolved mid-stream:

- **Event streams.** `accounting`, `accounting_after_flush`, `no_hidden_hazards`, `summary_exact`, `held_bounded`, `staleness_index_eq_ref`, `member_conservation`, `series_bounded`, `config_valid_reachable` (from a valid initial table) and `held_zero_reachable` hold for any `List (Event V)` from the initial state, so they cover `retire` events and table replacements and rejections.
- **Samples.** `fail_open` and `observe_ok` take any `Sample`, including any `startNs` and `cls`, and any state satisfying the invariant.
- **Configurations.** The flag theorems take an arbitrary `SeriesConfig`, so they cover whichever entry `Config.resolve` picks for the sample (series, class or default). `accounting` and `fail_open` take an arbitrary `Config` that need not be valid.

None of them assumes a hypothesis that excludes revision-6 or revision-7 behaviour. The flag conditions in `Spec` (FlagSoundness.lean) were re-read against hot-path.md 6.1a, 6.2 and 6.4 at revision 6.

All theorems are generic over `ValueOps`, with no IEEE assumptions. `#print axioms` (in `Proofs/Axioms.lean`, printed by every build) shows that each one depends only on `propext`, `Classical.choice` and `Quot.sound` (`mkFlags_only_hot` uses only `propext` and `Quot.sound`). None uses `sorryAx`, `bv_decide` or `native_decide` (`Lean.ofReduceBool`). The source contains no `sorry`, `admit` or `axiom` declaration.

In the Revision column, "≤ 4" means the theorem was first proved at revision 4 or earlier and was re-checked at revisions 6 and 7.

**Statements changed at revision 7.** With clusters, a sample is received for its *effective* series id (2.2b), computed with the table in force when it arrives, so the statements that count received samples changed meaning, honestly and not by weakening:

- `received` (Basic.lean) is now threaded through the tables a stream installs: `received c s (e :: rest) = received1 c s e + received (c.next e) s rest`, where `received1` counts a sample `x` when `c.rep x.series = s` and `Config.next` is the table `step` leaves in force. The revision 6 count is kept as `receivedRaw`. `accounting` and `accounting_after_flush` now equal `received cfg s evs`.
- `observe_ok` and `fail_open` add one to the accounting of `cfg.rep smp.series` (not `smp.series`) and none to others. The lazy retire inside `observe` conserves accounting (`clusterRetire_ok`).
- `member_conservation` and `members_after_flush` compare with `recvd cfg s evs`, threaded the same way; a member is the keyed sample (`smp.keyed cfg`, the series replaced by its representative, every other field as received).
- `observe_fresh` and `retire_then_fresh` are stated for the effective series (`retire_then_fresh` retires `cfg'.rep smp.series`).
- `accounting_raw` recovers the revision 6 statement word for word (`= receivedRaw s evs`) for any stream in which no table, initial or installed, maps a series (`NoClusters`), through `received_eq_raw`.

| # | Property | Status | Revision | Theorem (file) |
| --- | --- | --- | --- | --- |
| 1 | Accounting: per series, the sum over Sample/Run/Summary records (held runs included) of `1 + suppressed`, plus what is still pending (run/summary count and `held_suppressed`), equals the samples received. This holds over any event stream: samples with any epoch and class, ticks, flushes, table replacements and rejections, and `retire`. | **Proved** | ≤ 4; covers `retire` since 6 | `accounting` (Accounting.lean) |
| 1 | After `flush()`, emitted alone equals received | **Proved** | ≤ 4, 6 | `accounting_after_flush` |
| 1 | Revision 7: the counts above are per effective series id (`received` follows the table in force). With no clusters in any table they equal the revision 6 count of samples carrying the id. | **Proved** (new) | 7 | `accounting`, `received_eq_raw`, `accounting_raw`, `step_fst` (Accounting.lean) |
| 2 | Fail-open: every `observe` adds exactly one to its series' accounting and none to others. This holds on every path: cap/`UNCHECKED`, staleness (pending and held runs), roll and escalation flushes, leaving the sample rung, every rung, and a new series created with the class-resolved config. `tick`, `flush` and `retire` conserve accounting. `retire` moves the retired series' pending count into emitted records, leaving 0 pending. | **Proved** | ≤ 4; `retire_ok` 6 | `fail_open`, `observe_ok`, `tick_ok`, `flush_ok`, `retire_ok` (Accounting.lean) |
| 2a | Retire (2.2a): retiring an unknown series does nothing. Retire deletes the series' state and leaves every other series' state unchanged. It emits only that series' pending run or summary and held run, never a `Missing`. After `retire k` in any stream, `k` has no state and nothing pending. A later sample for `k` is either passed `UNCHECKED` at the cap or starts a fresh series: its state is `processSeries` over `initSeries` for the newly resolved config, so nothing of the retired state survives. | **Proved** (new) | 6 | `retire_unknown`, `retire_table`, `retire_out`, `retire_frees`, `observe_fresh`, `retire_then_fresh` (Revision6.lean) |
| 2b | Template clusters (2.2b, revision 7): the lazy retire changes only the received id's state, and after a sample whose representative differs from its id, that id holds no state. | **Proved** (new) | 7 | `clusterRetire_table`, `observe_member_retired` (Revision6.lean) |
| 3 | Determinism | **Proved** (trivial for a pure total function) | 6 | `determinism`, `runEvents_cons` |
| 4 | Flag soundness and completeness: flag ∈ `hotFlags` ↔ its section 6 condition, transcribed independently as a `Prop`, for any config, pre-state and sample (`startNs` included). Covers MISSING, OVERFLOW (counter rule only when not out of order and not a counter-epoch change), CORRUPT (−inf excluded from the `min` rule), OUT_OF_ORDER (seq rule suppressed by an epoch change, old epochs out of order, duplicate rule guarded by `has_value`), TOO_RAPID, INFREQUENT and DELAYED | **Proved** | 6 (epoch terms added at 6) | `missing_iff` … `delayed_iff` (FlagSoundness.lean) |
| 4 | …and the checks see the pre-sample state (including `last_start_ns`). The window count is the post-roll, post-increment count. `observe` attaches exactly `hotFlags`, with no other bits. | **Proved** | 6 | `checkFields_pre`, `windowCount_pre`, `processSeries_flags`, `mkFlags_only_hot` |
| 4a | Counter epochs (6.1a, 6.2, 6.4), stated directly, which is where the Go port diverged. (1) A counter that decreases across `epoch_change` is not OVERFLOW when its value is in range. (2) Without `epoch_change`, a counter decrease that is not out of order is OVERFLOW. (3) Across `epoch_change`, a lower or zero `seq` is not OUT_OF_ORDER unless the event time goes back or the sample is a duplicate. (4) `old_epoch` is OUT_OF_ORDER, and its in-range counter decrease is not OVERFLOW. | **Proved** (new) | 6 | `epoch_change_no_overflow`, `counter_decrease_overflow`, `epoch_change_seq_not_ooo`, `old_epoch_ooo`, `old_epoch_no_overflow` (Revision6.lean) |
| 4a | 6.8 step 3: after a sample with `epoch_change` that is not OUT_OF_ORDER, `last_seq = seq` and `last_start_ns = start_ns` | **Proved** (new) | 6 | `epoch_change_resets` |
| 4b | Configuration classes (2.3): `resolve` gives the series entry, else the class entry, else the default. `observe` checks each sample against the config resolved for its own id and class. | **Proved** (new) | 6 | `resolve_series`, `resolve_class`, `resolve_default`, `observeSeries_resolved` |
| 5 | No hidden hazards, **including the sample rung**, over any stream (including `retire`). Every emitted record accounts for exactly its members (`1 + suppressed` = their number), and every flag on any member is in its verdict. Members are: a Sample record, itself plus the dropped samples it reports; a Run or Summary, its folded samples; a held run, the dropped samples. Every Run and Summary is `SUMMARISED`. | **Proved** | ≤ 4, 6 | `no_hidden_hazards` (Hazards.lean) |
| 5 | Each observed sample, with its computed flags, becomes a member of an emitted record, the pending run/summary, or the held samples | **Proved** | ≤ 4, 6 | `ladder_accounts` |
| 6 | Summary exactness: `count` = samples added; `sum` = left fold of `+` from `+0.0` over non-NaN values in arrival order | **Proved** | ≤ 4, 6 | `summary_exact` |
| – | Native `Int64` saturating add and subtract equal clamp(exact result) | **Proved** | ≤ 4 | `satAdd_toInt`, `satSub_toInt` (Proofs/Arith.lean) |
| – | Native `satMul` equals clamp(exact product); `ewma3 e x` = clamp(e + floor(clamp(x − e) / 8)); `floorTo a w` = clamp(floor(a / w) · w) for `w > 0`; `lagMs` = clamp(floor(lag / 10⁶), 0, `u32::MAX`). These are the references `--selftest-arith` checks (formerly open property 3). | **Proved** (new) | 6 | `satMul_toInt`, `ewma3_toInt`, `floorTo_toInt`, `lagMs_eq` (Proofs/Arith.lean) |
| – | Every emitted and pending Run/Summary `count` is at most `u32::MAX` (revision 5 size limit: a full run or summary is flushed before the next sample), so `suppressed` is exact | **Proved** | 5, 6 | `no_hidden_hazards`, `RunOK`/`SumOK` in the invariant |
| – | `held_suppressed` never exceeds `u32::MAX` in any reachable state, including after `retire` (revision 4: the held run is emitted before a drop would saturate it), so the accounting above holds with the spec's `u32` | **Proved** | 4, 6 | `held_bounded`, `drop_stage` |
| – | Staleness firing order (6.1) (formerly open property 1). `cmpDeadline` is a lawful transitive order (`TransCmp`, `LawfulEqCmp` instances). `collectDue` pops exactly the index entries `<= now`, strictly ascending. `refDue` is the strictly ascending list of due `(deadline_ns, series)`. In index mode the index holds exactly `(deadline_ns, s)` for each live series not reported missing (`IndexInv`), in every reachable state. Under it, `fireStaleness` fires exactly `refDue`, in order. Runs with `referenceStaleness` true and false emit identical records over any event stream. After `retire k` no index entry for `k` remains. | **Proved** (new) | 6 | `collectDue_spec`, `refDue_spec`, `fireStaleness_index`, `fireStaleness_reachable`, `index_inv_reachable`, `staleness_index_eq_ref`, `retire_no_stale`, `retire_no_stale_reachable` (Staleness.lean) |
| 1, 5 | Member conservation (formerly open property 2). For each series, over any event stream, the samples carried by the members of its emitted records, plus its pending and held members, are a permutation of the samples received for it. After a final `flush()` the emitted members alone are. Each stage of the per-sample procedure moves members without creating, losing or altering any, and the ladder adds the observed sample exactly once. | **Proved** (new) | 6 | `member_conservation`, `members_after_flush`, `processSeries_m` (Members.lean) |
| – | Valid tables (2.3; formerly open property 8). After any event the table in force is the previous one, or a valid table with a greater version. From a valid initial table, every table in force is valid and the version never decreases. | **Proved** (new) | 6 | `step_config`, `config_valid_reachable` (Bounds.lean) |
| – | Bounded state (5 step 2, 9; formerly open property 7). A sample creates at most one series, and only while the count is below the current `max_series`. Staleness, `tick` and `flush` leave the count unchanged. `retire` of a live series lowers it by exactly one. The count never exceeds the largest `max_series` of the initial table and of any table event in the stream (a later table that lowers `max_series` does not evict series, section 9). With no table raising `max_series`, `series_count <= max_series`. | **Proved** (new) | 6 | `observe_size`, `tick_size`, `flush_size`, `retire_size`, `retire_size_live`, `series_bounded`, `series_bounded_fixed` (Bounds.lean) |
| – | Held state is zero outside the sample rung (formerly open property 6). In every reachable state, a series not at the sample rung has `held_suppressed = 0`. | **Proved** (new) | 6 | `held_zero_reachable` (Bounds.lean) |

### Open properties

These are recorded here and never removed (ADR 9). A property that has since been proved is marked closed, with the revision and the theorems. Open now: 4 only.

1. ~~Staleness index = reference (6.1 firing order)~~ **Closed at revision 6** (`Proofs/Staleness.lean`). The three parts listed below are `index_inv_reachable` (with `observeSeries_inv`, `fireStaleness_inv`, `flush_inv`, `retire_inv`), `collectDue_spec`, and `refDue_spec` with `eq_of_strict_of_mem_iff`; `fireStaleness_index` combines them. The simulation is `staleness_index_eq_ref`, and the related claim is `retire_no_stale_reachable`. The invariant is stated for index mode only. In reference mode the index is still updated by `observe` and `retire` but never popped, so it keeps entries for series already reported missing; it is never read in that mode. The differential test in `tests/run.sh` is kept. Original text: It is not proved that the `TreeSet` index yields exactly the due series in ascending `(deadline_ns, series)` order, so the claim that the staleness index fires in exactly the reference order is **tested, not proved**. All accounting, fail-open and hazard proofs hold for any firing order. `tests/run.sh` checks the order differentially (`--reference-staleness`) on random streams that include `retire`, `start_ns` and classes. A proof needs three parts:
   - an index invariant: entries are exactly `(deadline_ns, s)` for live, not-yet-missing series, preserved by `observe`, `fireOne`, `retire` and `flush`;
   - `collectDue` returns the index's entries `<= now` in order (Std `TreeSet.min?`/`erase` lemmas, and a `TransCmp` instance for `cmpDeadline`);
   - `refDue`'s `HashMap.fold` plus `mergeSort` gives the same strictly sorted list.

   It also needs a simulation showing that runs with `referenceStaleness` true and false emit identical records. Related and also unproved: after `retire` no stale index entry for the series remains, because `retire` erases only `(deadline_ns, s)` of the current state. A stale entry could only change firing order, never accounting.
2. ~~Member conservation~~ **Closed at revision 6** (`Proofs/Members.lean`). The multiset statement is `member_conservation`, with `members_after_flush` for a stream ending in `flush()`. It compares the members' samples with the received samples. The members' flags are the hot flags `observe` computed for them, and their correctness is property 4 (`processSeries_flags`). Original text: The model does not prove that members, once pending or held, reach an emitted record unchanged. It is true by construction (records copy the pending/held lists), and its counting form follows from properties 1 and 5 together. The multiset statement is not proved.
3. ~~`satMul`, `floorTo`, `ewma3` and `lagMs`~~ **Closed at revision 6**: `satMul_toInt`, `ewma3_toInt`, `floorTo_toInt` and `lagMs_eq` (`Proofs/Arith.lean`) prove each against the reference `--selftest-arith` uses, which is kept as a test. Original text: `satMul`, `floorTo`, `ewma3` and `lagMs` are checked against their `Int` references by `--selftest-arith` on about 1.5 M operand pairs, edge values included. They are not proved.
4. **Decimal conversion and the JSON codec** (still open), including the fast sample-line decoder, are tested, not proved. That includes the merging of partial series and class entries over the default (2.3 "overrides only the fields it names"), which the codec performs before the model sees a resolved `SeriesConfig`.
5. ~~Unbounded `held_suppressed`~~ **Closed in revision 4.** The model emits the held run before a drop would take `held_suppressed` past `u32::MAX`, and `held_bounded` proves the bound. The `Nat` field is therefore exactly the spec's `u32`.
6. ~~Held state is zero outside the sample rung~~ **Closed at revision 6**: `held_zero_reachable` (`Proofs/Bounds.lean`). Original text: The model does not prove that `held_suppressed = 0` whenever the rung is not `sample`. Outputs are identical either way (see the notes above).
7. ~~Bounded state~~ **Closed at revision 6**: `series_bounded`, `series_bounded_fixed`, `observe_size` and `retire_size_live` (`Proofs/Bounds.lean`). The bound is the largest `max_series` of any table seen, not the current one, because a table that lowers `max_series` does not evict series (section 9: the effective cap only stops new series). Original text: `series_count <= max_series` is not proved, nor that `retire` decreases the series count by one. `retire_table` proves the entry is gone, but there is no statement about the table's `size`.
8. ~~Table validity~~ **Closed at revision 6**: `step_config` and `config_valid_reachable` (`Proofs/Bounds.lean`). No other proof depends on validity. Original text: That `step` only installs valid tables (`Config.valid`) is true by the definition of `step`, but no theorem states it, and no proof depends on validity.

## Tests

`tests/run.sh` runs the following.

- **Hand-written cases.** `tests/cases/*.input.jsonl` inputs, with `*.expected.jsonl` outputs worked out by hand from the specification and compared field by field, f64 by bit pattern (`tests/compare.py`). The cases are:
  - Checks: `missing`, `overflow`, `corrupt`, `out_of_order`, `duplicate_guard`, `delayed_infrequent`.
  - Ladder: `ladder` (pass → dedup → summarise → sample, then de-escalation, with records carrying the rung they were built at), `sample_counter_reset`.
  - Held runs: `held_flush`, `held_leave` (held run on leaving the sample rung), `held_stale` (held run before `Missing`), `hidden_hazard_sample_rung` (a dropped CORRUPT sample's flag carried by the next kept sample).
  - Tables and cap: `global`, `tables` (rejected tables), `unchecked`, `cold`.
  - Revision 6: `epochs` (restart without OVERFLOW/OUT_OF_ORDER, old epoch out of order, `last_seq` reset), `retire` (pending run emitted, no Missing, a fresh series afterwards), `classes` (series entry over class entry over default, per sample).
  - Revision 7: `clusters` (two members collapse into the representative; a later table adds a smaller id, so the representative changes and the old representative's state is retired lazily with its pending run).
  - Input formats: `numbers` (JSON number forms).
- **Batch mode** over all the cases in one process.
- **Rejection of invalid initial tables** (`tests/invalid_initial.jsonl`, and `tests/invalid_nan.jsonl` for a NaN bound). The `tables` case also rejects a later table with a NaN `max_step`.
- **Decimal conversion** against Python (`tests/float_check.py`).
- **`--selftest-arith`.**
- **Random streams** (`tests/gen_stream.py`): index staleness against reference staleness, and the accounting invariant checked on the output (`tests/check_accounting.py`). Since revision 7 the streams install tables with clusters at a third, a half and three quarters of the stream, and `check_accounting.py` counts each sample for its effective id under the table in force.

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

And revision 7:

- **Template clusters.** `Config.rep`, `clusterRetire` and `Sample.keyed` (see the notes above).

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
