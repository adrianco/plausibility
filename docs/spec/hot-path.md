# Hot-path specification

Version 1 · 12 December 2026 (revision 7: see changelog at the end)

This is the normative definition of the plausibility filter's hot path. The Lean model in `spec/lean`, the Rust crate `plausibility-core` and the Go package `go/core` implement it, and must produce identical output records for every input stream. Where this document and an implementation disagree, the implementation is wrong; where this document and the Lean model disagree, the Lean model is the tie-breaker and this document is fixed.

Key words MUST, MUST NOT and SHOULD are used as in RFC 2119.

## 1. Arithmetic

- All times are signed 64-bit integers in nanoseconds (`i64`). All counters are unsigned (`u32` or `u64` as stated). Integer arithmetic on times and counters MUST saturate rather than wrap; `sat_add`, `sat_sub` and `sat_mul` below denote saturating operations on the stated type.
- `a / b` on integers with `b > 0` is floor division. `ewma(e, x, s)` is `e + floor((x - e) / 2^s)`, computed in `i64` with saturating subtraction.
- Sample values are IEEE 754 binary64. The hot path MUST NOT do arithmetic on values except the summary `sum` (section 7.3), which is a left fold of `+` in arrival order with no fused multiply-add. It MAY compare values with IEEE `<`, `<=`, `==`, classify them (NaN, infinite, sign), and compare their bit patterns for equality.
- Confidence is a `u8` computed by saturating integer subtraction (section 8).

## 2. Inputs

### 2.1 Sample

| Field | Type | Meaning |
| --- | --- | --- |
| `series` | u64 | Series id (a hash of metric name and attributes, computed upstream) |
| `event_ns` | i64 | Event time, as stated by the source |
| `arrival_ns` | i64 | Time the filter received it |
| `seq` | u64 | Source sequence number; `0` means absent |
| `value` | f64 | The measurement |
| `start_ns` | i64 | Counter epoch (OTLP `startTimeUnixNano` of a cumulative sum); `0` means absent |
| `class` | u32 | Configuration class chosen by the host; `0` means the default |

Arrival times passed to the filter MUST be non-decreasing; the filter is driven only by `arrival_ns` and never reads a clock. An implementation receiving a decreasing arrival time MUST treat it as equal to the previous one (`now = max(now, arrival_ns)`). Everywhere below, `arrival_ns` means this effective arrival time `now` (for lag, the future-timestamp check, windows, deadlines and the times recorded in runs, summaries and held runs); only the echoed `Sample` record keeps the original value.

### 2.2 Tick

`tick(now_ns)` advances time without a sample, so that missing updates are detected when nothing arrives. It sets `now = max(now, now_ns)` and fires staleness (section 6.1).

### 2.2a Retire

`retire(series)` ends a series that the host knows has gone (a pod replaced, a scale-in, a target removed from discovery). It flushes the series' pending record and held run (section 7.5), then deletes its state and its staleness entry, freeing its slot. It emits no `Missing` record. A later sample for the same id creates a new series. Retiring an unknown series does nothing.

### 2.2b Template clusters

The threshold table MAY map series ids to template cluster ids (`u32`), published by the cold path when it finds near-duplicate log or alert templates (docs/spec/cold-path.md, Template clustering). Every series of a cluster is processed as one series, its **representative**: for a series `s` that the table in force maps to cluster `c`, `rep(s)` is the smallest series id `t` with `clusters[t] = c` in that table. A series the table does not map is its own representative, `rep(s) = s`. The **effective series id** of a sample is `rep(sample.series)`, computed with the table in force when the sample is observed (section 5 step 1a). A flood of near-duplicate templates spread over many series therefore meets one budget, one spike ladder and one accounting.

State is keyed by effective series id. When a series that holds state of its own (from before it joined a cluster, or from when it was the representative and a smaller id has since joined) next has a sample whose effective id is another series, that state is retired first, exactly as `retire(series)` (2.2a): pending record and held run flushed, state and staleness entry deleted, no `Missing` record. Until then the state stays, ages and can fire staleness like any other. `retire(s)` and staleness act on state keys as before; retiring a member that holds no state does nothing, retiring a representative ends the cluster's state.

Implementations precompute the series-to-representative map when the table is built, so that the lookup on the hot path is constant time and allocation-free. A table with no clusters behaves exactly as revision 6.

### 2.3 Series configuration

Configuration is resolved for each sample, most specific first: the table's per-series entry for the series id, else the class entry for the sample's `class`, else the table's default. Each entry overrides only the fields it names, on top of the default. A `class` with no entry uses the default. Classes let a host configure new series (from metric-name and attribute rules it owns) without republishing the table. The table is immutable once published and carries a `u16` version.

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `kind` | enum | gauge | `gauge`, `counter` (monotonic cumulative) or `delta` |
| `min`, `max` | f64 | -inf, +inf | Plausible value range |
| `max_step` | f64 | +inf | Largest plausible change between consecutive gauge values; compared as `|v - last| > max_step`, the one permitted value subtraction besides the sum |
| `expected_interval_ns` | i64 | 10 s | Nominal reporting interval |
| `stale_factor` | u32 | 3 | Missing after `stale_factor × expected_interval_ns` without arrival |
| `infrequent_factor` | u32 | 2 | Infrequent when the smoothed interval exceeds `infrequent_factor × expected_interval_ns` |
| `lag_floor_ns` | i64 | 2 s | Lag never flagged below this |
| `lag_factor` | u32 | 4 | Delayed when lag exceeds `max(lag_floor_ns, lag_factor × lag_baseline)` |
| `future_tolerance_ns` | i64 | 1 s | Event time this far after arrival is a corrupt timestamp |
| `budget` | u32 | 100 | Samples per window before the series is over budget |
| `window_ns` | i64 | 1 s | Spike-ladder window length |
| `sample_keep` | u32 | 16 | At rung `sample`, keep one in `sample_keep` |
| `warmup` | u32 | 4 | Samples before rate-based checks (infrequent, delayed) apply |

Note on `max_step`: the subtraction `v - last` is an IEEE operation, which is deterministic across conforming implementations; it is the only value arithmetic in the checks.

The table also holds global settings: `max_series` (cardinality cap, default 1 048 576) and `global_budget` (samples per window across all series, default `u32::MAX`, meaning off). The global window length is the default configuration's `window_ns`.

**Clusters.** The table's optional `clusters` map (2.2b) holds a `u32` cluster id per series id. A cluster id outside the `u32` range is malformed input, like any other out-of-range field (formats.md); it is not a validation rule.

**Validation.** A table is invalid if any resolved series configuration has `window_ns <= 0`, `expected_interval_ns <= 0`, `sample_keep == 0`, `budget == 0`, `min`, `max` or `max_step` NaN, or `min > max`, or if `max_series == 0`. An invalid initial table is a construction error. A table published later that is invalid, or whose `threshold_version` is not greater than the current one, is rejected: the current table stays in force and a `rejected_tables` counter increments.

## 3. State

Per series, created on first sample:

| Field | Type | Initial |
| --- | --- | --- |
| `count` | u64 | 0 |
| `last_event_ns` | i64 | `i64::MIN` |
| `last_arrival_ns` | i64 | first arrival |
| `last_seq` | u64 | 0 |
| `last_start_ns` | i64 | 0 |
| `last_value` | f64 | NaN (no previous value) |
| `has_value` | bool | false |
| `interval_ewma_ns` | i64 | `expected_interval_ns` |
| `lag_ewma_ns` | i64 | 0 |
| `deadline_ns` | i64 | arrival + stale_factor × expected_interval_ns |
| `missing_reported` | bool | false |
| `window_start_ns` | i64 | first arrival floored to `window_ns` |
| `window_count` | u32 | 0 |
| `prev_window_count` | u32 | 0 |
| `rung` | enum | pass |
| `pending` | optional run or summary, with the rung it was built at | none |
| `held_flags` | u16 | 0 |
| `held_value` | f64 | NaN |
| `held_first_ns`, `held_last_ns` | i64 | 0 |
| `held_lag_ms` | u32 | 0 |
| `sample_counter` | u32 | 0 |
| `held_suppressed` | u32 | 0 |

Global: `now`, `series_count`, `overflow_series` (count of samples passed unchecked because the table was full), `global_window_start_ns`, `global_window_count`.

The smoothing shift is `s = 3` for both EWMAs.

## 4. Outputs

Every call returns zero or more output records, in a defined order. Each record carries a verdict (section 8). Every record carries the series id of the state it was built from: for a sample, its effective series id (2.2b).

| Record | Fields | Emitted when |
| --- | --- | --- |
| `Sample` | the sample, verdict | A sample passes, or is kept at the sample rung |
| `Run` | series, value, count, first_ns, last_ns, verdict | A deduplicated run ends |
| `Summary` | series, count, sum, min, max, last, first_ns, last_ns, sketch, verdict | A summarise window ends |
| `Missing` | series, deadline_ns, verdict | A series misses its deadline |

`count` in `Run` and `Summary` is the number of samples the record stands for; its verdict `suppressed` is `count - 1`. A `Sample` record's `suppressed` is `held_suppressed`, the number of samples dropped at the sample rung since the last record that accounted for them (zero except at the sample rung). A `Missing` record stands for no sample and has `suppressed = 0`.

A `Sample` record echoes the sample's fields as received, including its original `arrival_ns` even if that was earlier than `now` (section 2.1), except `series`, which is the sample's effective series id (2.2b; the id received when the table does not map it).

**Held run.** Samples dropped at the sample rung are accounted for by a `Run` record with `action = sample`, `rung = sample`, `count = held_suppressed`, `value = held_value` (the last dropped sample's value), `first_ns`/`last_ns` = `held_first_ns`/`held_last_ns` (arrival times of the first and last dropped samples), `lag_ms = held_lag_ms` (the last dropped sample's), and flags `held_flags | SUMMARISED`. It is emitted when the series leaves the sample rung, when it fires as missing, and on `flush()`, and it resets `held_suppressed`, `held_flags` to 0.

**Lag.** A `Run` or `Summary` takes `lag_ms` of the last sample folded into it. A `Missing` record has `lag_ms = 0`.

**Rung.** Every record carries the rung at which it was built (for `Run` and `Summary`, the rung when the pending record was created); a `Missing` record carries the series' current rung. A `Run` built at the sample rung (the held run) has `action = sample`; any other `Run` has `action = dedup`.

**Accounting invariant.** Over any input, for each effective series id, the sum over its emitted `Sample`, `Run` and `Summary` records of `1 + suppressed` equals the number of samples received for it, once all pending runs and summaries are flushed (section 7.5). A sample is received for its effective series id under the table in force when it arrives (2.2b); without clusters that is the id it carries. Samples dropped at the sample rung and not yet accounted for are reported by the next kept `Sample` for that series or by a held run.

## 5. Per-sample procedure

`observe(sample)`:

1. `now = max(now, arrival_ns)`. Fire staleness for all series with `deadline_ns <= now` (section 6.1). Their `Missing` records come first in the output.
1a. Let `e = rep(sample.series)` in the table in force (2.2b). If `e != sample.series` and state exists for `sample.series`, retire it exactly as `retire(sample.series)` (2.2a); its records follow the `Missing` records of step 1 and precede this sample's. From here on the sample is processed in every respect as a sample of series `e`: configuration resolution (the per-series entry of `e`, else the class entry for the sample's `class`, else the default), state, checks, spike ladder, cold-path bits of `e`'s entry, and the cap check.
2. Look up the series (the effective series `e`). If absent and `series_count >= max_series`, emit `Sample` with only `UNCHECKED` set and `action = pass`, `overflow_series += 1`, and stop. Such samples are not counted in the global window. If absent otherwise, create it.
3. Compute flags (section 6.2 to 6.7) against the state **before** this sample.
4. Update state (section 6.8).
5. Apply the spike ladder (section 7), which decides which records to emit.

Steps 3 and 4 always run for every sample, at every rung, so that checks see the full stream even when output is reduced.

## 6. Checks

Flag bits are listed in section 8.

### 6.1 Missing updates (hot, timer)

A series is stale when `deadline_ns <= now` and `missing_reported` is false. Firing emits `Missing(series, deadline_ns)` with flag `MISSING`, sets `missing_reported = true`, and flushes the series' pending run or summary **before** the `Missing` record (so that suppression is visible before the gap is reported).

When several series fire at once, they are emitted in ascending `(deadline_ns, series)` order. An implementation MAY use a timer wheel, but MUST produce this order.

A sample arriving after its series was reported missing carries the `MISSING` flag too (the gap is visible on the first sample after it), and clears `missing_reported`.

### 6.1a Counter epochs

Let `epoch_change` be `start_ns != 0` and `last_start_ns != 0` and `start_ns > last_start_ns`: the source restarted and its cumulative counters and sequence numbers began again. Let `old_epoch` be `start_ns != 0` and `last_start_ns != 0` and `start_ns < last_start_ns`: a sample from before the restart.

### 6.2 Overflowed

`OVERFLOW` is set when any of:

- `value > max` (and `value` is not NaN), or `value` is `+inf` or `-inf` and the corresponding bound is finite. Infinity is overflow, not corruption.
- `kind == counter` and `has_value` and `value < last_value` and `OUT_OF_ORDER` is not set and not `epoch_change` (counter reset or wrap without a declared restart; a held-back counter sample is out of order, not overflowed).
- `kind == counter` and `value < 0` (sign flip).

### 6.3 Corrupted (hot part)

`CORRUPT` is set when any of:

- `value` is NaN.
- `value < min` and `kind != counter` and `value` is not infinite (infinities are overflow, 6.2).
- `kind == gauge` and `has_value` and `last_value` is finite and `value` is finite and `|value - last_value| > max_step`.
- `event_ns > arrival_ns + future_tolerance_ns` (a timestamp from the future).

### 6.4 Out of order

`OUT_OF_ORDER` is set when either:

- `seq != 0` and `last_seq != 0` and `seq <= last_seq` and not `epoch_change`, or
- `old_epoch`, or
- `event_ns < last_event_ns`.

A sample with `event_ns == last_event_ns` and `has_value` and value bits equal to `last_value` is also out of order (an exact duplicate), whether or not it has a sequence number.

### 6.5 Updates too rapid

`TOO_RAPID` is set when this sample makes `window_count` exceed `budget` in the current window (after the window roll in section 7.1), or the global window count exceed `global_budget`.

### 6.5a Counting convention

In every check, `count` means the number of samples received for the series **before** this one (its value before step 6.8.5 increments it).

### 6.6 Updates infrequent

`INFREQUENT` is set when `count >= warmup` and the updated `interval_ewma_ns` (after section 6.8 step 1) exceeds `infrequent_factor × expected_interval_ns`.

This flag is computed after the EWMA update so that a single long gap moves the estimate before it is judged; both implementations compute it at the same point.

### 6.7 Updates delayed

Let `lag = arrival_ns - event_ns`. `DELAYED` is set when `count >= warmup` and `lag > max(lag_floor_ns, lag_factor × lag_ewma_ns)`.

The verdict's `lag_ms` is `clamp(lag / 1_000_000, 0, u32::MAX)`.

### 6.8 State update

In this order:

1. `dt = arrival_ns - last_arrival_ns`. If `count > 0` and the series was not reported missing (`missing_reported` is false before this sample), `interval_ewma_ns = ewma(interval_ewma_ns, dt, 3)`. A gap already reported as `MISSING` is not fed into the interval estimate, so it does not also raise `INFREQUENT` for many samples afterwards.
2. If `DELAYED` is not set: `lag_ewma_ns = ewma(lag_ewma_ns, max(lag, 0), 3)` (the baseline learns only from undelayed samples).
3. If `OUT_OF_ORDER` is not set and the future-timestamp condition of 6.3 does not hold: `last_event_ns = event_ns`. If `OUT_OF_ORDER` is not set and (`seq != 0` or `epoch_change`): `last_seq = seq`. If `OUT_OF_ORDER` is not set and `start_ns != 0`: `last_start_ns = start_ns`. (A corrupt future timestamp must not make every following good sample look out of order.)
4. If `value` is not NaN and `OUT_OF_ORDER` is not set: `last_value = value`, `has_value = true`. (A held-back sample does not replace the newer value.)
5. `last_arrival_ns = arrival_ns`; `count += 1`; `deadline_ns = sat_add(arrival_ns, stale_factor × expected_interval_ns)`; `missing_reported = false`.

Then evaluate 6.6 (infrequent) with the updated EWMA.

## 7. Spike ladder

### 7.1 Windows

Before checks, if `arrival_ns >= window_start_ns + window_ns`, the window rolls, in this order:

1. Let `new_start = floor(arrival_ns / window_ns) × window_ns`. `prev_window_count = window_count` if `new_start == window_start_ns + window_ns` (exactly one window elapsed), else `0`.
2. `window_count = 0`; `window_start_ns = new_start`.
3. Flush any pending run or summary (7.5); it keeps the rung it was built at.
4. Re-choose the rung by de-escalation (7.2). If the rung changes from `sample`, emit the held run if `held_suppressed > 0`.

Then `window_count += 1`. The global window rolls the same way on `global_window_start_ns`, which starts at the first counted sample's arrival floored to the global window length. When a new table changes a window length, the existing window keeps its start and the new length applies from then on, for both series and global windows.

### 7.2 Choosing the rung

Rungs are ordered `pass < dedup < summarise < sample`. Let `target(c)` be:

| Window count `c` | Target |
| --- | --- |
| `c <= budget` | pass |
| `c <= 4 × budget` | dedup |
| `c <= 16 × budget` | summarise |
| otherwise | sample |

- **Escalation within a window:** after incrementing `window_count`, if `target(window_count) > rung`, flush any pending record of the old rung first, then set `rung = target(window_count)` immediately.
- **Entering the sample rung**, by escalation or by de-escalation onto it, sets `sample_counter = 0`.
- **De-escalation at a window roll:** `rung = max(target(prev_window_count), rung - 1)` (step down at most one rung per window).
- **Action of a pass-rung sample** is `annotate` if any hazard flag (bits 0 to 9) is set in its final flags, including cold-path bits applied at emission, else `pass`; `UNCHECKED` alone does not make it `annotate`.

### 7.3 Records per rung

- **pass:** emit `Sample` with `action = pass`, or `annotate` if any hazard flag is set.
- **Size limit:** a pending run or summary whose `count` reaches `u32::MAX` is flushed before the next sample is added, so `suppressed` never saturates.
- **dedup:** if a pending run exists and the value bit pattern equals the run's value, extend it (`count += 1`, `last_ns = arrival_ns`, OR the flags into the run's flags). Otherwise flush the pending run and start a new run with this sample. Runs are emitted only when flushed.
- **summarise:** add the sample to the pending summary (create one if none): `count += 1`, `sum = sum + value` (skipping NaN), `min`/`max` by IEEE comparison skipping NaN, `last = value`, `last_ns = arrival_ns`, sketch insert, flags OR-ed. Emitted only when flushed.
- **sample:** `sample_counter += 1`; if `sample_counter mod sample_keep == 1` (or `sample_keep == 1`), emit `Sample` with `action = sample`, `suppressed = held_suppressed` and flags OR-ed with `held_flags`, then set `held_suppressed = 0`, `held_flags = 0`; `sample_counter` wraps modulo 2^32 (the keep pattern continues). Otherwise drop it: if `held_suppressed == u32::MAX`, first emit the held run (so the count never saturates and accounting stays exact); then `held_suppressed += 1`, `held_flags |= flags`, `held_value = value`, `held_last_ns = arrival_ns`, `held_first_ns = arrival_ns` if `held_suppressed` was 0, `held_lag_ms` = its lag, and emit nothing.

Flags that are set on any sample in a run, summary or held run are OR-ed into it, and flags of dropped samples are carried by the next kept sample or the held run, so a hazard is never hidden by load shedding. Every `Run` and `Summary` has `SUMMARISED` set, meaning it is an aggregate record, even when it happens to stand for one sample.

**Summary arithmetic.** `sum` starts at `+0.0`. When every value in a summary is NaN, `min`, `max` and `last` are NaN. In the sketch, `-0.0` counts as zero.

### 7.4 Sketch

The summary sketch is a fixed-size log-bucket histogram over positive values with relative accuracy about 3 percent, indexed from the bit pattern so that it needs no logarithm:

- For a finite `v > 0`, let `b` be its 64-bit pattern, `e = (b >> 52) & 0x7ff`, `m = (b >> 47) & 0x1f` (top 5 mantissa bits). The index is `e × 32 + m`.
- Zero, negative and non-finite values are counted in separate `zero`, `negative` and `nonfinite` counters (`u32`).
- The sketch holds 64 bins `(index: u16, count: u32)`, sorted by index. When a new index would make 65 bins, the two lowest bins merge into the lower index (collapsing the low end, as DDSketch does), so the high quantiles stay accurate.

### 7.5 Flush

Flushing a pending run or summary emits it and clears it. Flush happens at window roll, rung change, staleness firing, a differing value at dedup, and on an explicit `flush()` call. Staleness firing and `flush()` also emit the held run if `held_suppressed > 0`, after the pending record. `flush()` processes all series in ascending series order.

## 8. Verdict

16 bytes, little-endian when serialised:

| Offset | Field | Type | Meaning |
| --- | --- | --- | --- |
| 0 | `confidence` | u8 | 0 to 255 |
| 1 | `action` | u8 | 0 pass, 1 annotate, 2 dedup, 3 summarise, 4 sample, 5 missing |
| 2 | `flags` | u16 | Bits below |
| 4 | `suppressed` | u32 | Samples this record stands for beyond itself |
| 8 | `lag_ms` | u32 | Event-to-arrival delay of the last sample |
| 12 | `format_version` | u8 | 1 |
| 13 | `rung` | u8 | Rung the record was built at: 0 pass, 1 dedup, 2 summarise, 3 sample |
| 14 | `threshold_version` | u16 | Version of the threshold table in force |

| Bit | Flag | Hazard | Path |
| --- | --- | --- | --- |
| 0 | `MISSING` | 1 Missing updates | hot |
| 1 | `ZEROED` | 2 Zeroed | cold |
| 2 | `OVERFLOW` | 3 Overflowed | hot |
| 3 | `CORRUPT` | 4 Corrupted | hot + cold |
| 4 | `OUT_OF_ORDER` | 5 Out of order | hot |
| 5 | `TOO_RAPID` | 6 Updates too rapid | hot |
| 6 | `INFREQUENT` | 7 Updates infrequent | hot |
| 7 | `DELAYED` | 8 Updates delayed | hot |
| 8 | `COORDINATION` | 9 Coordination problems | cold |
| 9 | `DEGRADATION` | 10 Degradation over time | cold |
| 10 | `UNCHECKED` | Some applicable check was not performed | |
| 11 | `SUMMARISED` | Aggregate record (run, summary or held run) | |
| 12 to 15 | reserved, zero | | |

**Cold-path flags.** (Applied at emission time, using `now` at emission, to every record including `Missing`, except a `Sample` passed unchecked because the series table is full, which carries only `UNCHECKED`; the mask is bits 1, 3, 8 and 9. A series with no `cold_valid_until_ns` entry is treated as `i64::MIN`, so when the cold path is enabled a series it has not judged is `UNCHECKED`.) The threshold table MAY carry, per series, a `cold_flags` mask (bits 1, 3, 8, 9) and a `cold_valid_until_ns`. These are OR-ed into every verdict for that series while `now < cold_valid_until_ns`. If the table declares the cold path enabled and `now >= cold_valid_until_ns`, `UNCHECKED` is set instead: the cold checks are stale, and the filter says so rather than claiming they passed.

**Confidence.** `confidence = 255` minus the sum of penalties for the flags set, saturating at 0.

| Flag | Penalty |
| --- | --- |
| `CORRUPT` | 200 |
| `OVERFLOW` | 160 |
| `ZEROED` | 160 |
| `MISSING` | 128 |
| `OUT_OF_ORDER` | 96 |
| `COORDINATION` | 96 |
| `DELAYED` | 64 |
| `DEGRADATION` | 64 |
| `INFREQUENT` | 48 |
| `UNCHECKED` | 32 |
| `TOO_RAPID` | 16 |
| `SUMMARISED` | 0 |

Penalties are uncalibrated in version 1; calibration is an open question in DESIGN.md and will change only the table, not the rule.

## 9. Failure behaviour

- The hot path performs no I/O and, after warm-up, no allocation: series state lives in a table whose capacity is fixed at construction. The effective cap is `min(capacity, current max_series)`; hosts size the capacity for the largest `max_series` they will publish.
- A sample for a new series beyond `max_series` passes with `UNCHECKED` (section 5 step 2).
- Implementations embedding the core in a host (the Collector processor) MUST catch any internal failure and pass the affected samples with `UNCHECKED` rather than drop them.

## 10. Properties

The Lean model proves, and the differential tests check, the following:

1. **Accounting.** The invariant in section 4 (per effective series id, revision 7).
2. **Fail-open.** Every sample contributes to exactly one emitted record's `1 + suppressed`, or to `held_suppressed`; none is lost.
3. **Determinism.** Output is a function of the input sequence and the threshold table.
4. **Flag soundness and completeness.** Each hot-path flag is set if and only if its condition in section 6 holds.
5. **No hidden hazards.** If a sample's flags include a hazard bit, every record that accounts for that sample has that bit.
6. **Summary exactness.** A summary's `count` equals the number of samples added; its `sum` equals the left fold of `+` over their non-NaN values in arrival order.

## Changelog

- **Revision 2 (10 December 2026).** From simulator review: a future-timestamped sample no longer advances `last_event_ns` (6.8.3); an out-of-order sample neither updates `last_value` (6.8.4) nor triggers the counter-decrease overflow rule (6.2); a gap already reported as missing is not fed into the interval EWMA (6.8.1); `count` in checks is defined as the pre-sample count (6.5a).
- **Revision 3 (10 December 2026).** From the Lean model: flags of samples dropped at the sample rung are carried in `held_flags` (bug, broke property 5); the held run is fully specified; records carry the rung they were built at and window rolls flush before re-choosing the rung; `-inf` is overflow only; cap uses `>=`; `sample_counter` resets on entering the sample rung; duplicate rule guarded by `has_value`; global window, exact-one-window test, lag of aggregate records, summary arithmetic, cold-flag application, pass/annotate for `UNCHECKED`, and table validation are specified.
- **Revision 4 (10 December 2026).** NaN bounds are invalid; the held run is emitted early rather than let `held_suppressed` saturate; action and rung of `Run` and `Missing` records, and window-length changes on table replacement, are stated.
- **Revision 5 (10 December 2026).** From the Rust implementation, each matched against the Lean model: effective arrival time used everywhere except the echoed sample; duplicate rule independent of `seq`; `sample_counter` reset on any entry to the sample rung and wraps; pass/annotate uses final flags including cold bits; runs and summaries flush before `count` saturates; rung byte encoding; cap-overflow samples carry no cold bits; capacity versus `max_series`.
- **Revision 6 (10 December 2026).** From the messy-clean simulation (restarts, pod churn, scaling): counter epochs (`start_ns`) so a declared restart resets counters and sequence numbers without `OVERFLOW` or `OUT_OF_ORDER`, and samples from an older epoch are out of order; `retire` frees a series without a `Missing` record (fixes state leaking under pod churn until the cap); configuration classes resolve config for new series without republishing the table.
- **Revision 7 (12 December 2026).** Acceptance criterion 15: template clusters return to the hot path (2.2b). The table's optional `clusters` map (until now ignored by the core) makes every series of a cluster one series, its representative (the smallest member id): a new step 1a in section 5 computes the effective series id and lazily retires state the received id still holds; records carry the effective series id, the echoed `Sample` included; the accounting invariant (section 4, property 1) is per effective series id. Tables without clusters behave exactly as revision 6.
