//! Whole-filter Kani harnesses (ADR 9, acceptance criterion 35): `observe`,
//! `tick`, `flush` and `retire` cannot panic, overflow or index out of
//! bounds. Run with `./kani.sh all` (one harness at a time, each under the
//! 8 GB memory cap and 600 s limit).
//!
//! # Method: induction over a checked invariant, composed by stubs
//!
//! `Core::kani_inv` is a predicate over the whole filter state (series slots,
//! hash index, free lists, summary pool, timer heap). Each harness:
//!
//! 1. builds a filter of one concrete *shape* (`C1`) with every other field
//!    symbolic and *assumes* `kani_inv` (`c1_state`), so it ranges over
//!    every state of that shape satisfying the invariant, not only states
//!    some call sequence reaches;
//! 2. runs one operation or phase with symbolic input; Kani checks every
//!    panic, arithmetic overflow, out-of-bounds index and `debug_assert`,
//!    and `NullSink` checks every emitted verdict is well-formed;
//! 3. *asserts* `kani_inv` (and the operation's postcondition) afterwards.
//!
//! Float NaN is not a panic. `ladder_live_sum*` run with Kani's
//! `--no-overflow-checks` (see `kani.sh`), which there removes only CBMC's
//! "NaN on addition" check on a summary's `sum += v` (+inf + -inf, an IEEE
//! left fold as hot-path.md specifies) and a CBMC division-by-zero check that
//! duplicates rustc's remainder-by-zero panic check; rustc's own integer
//! overflow and bounds panics are still checked.
//!
//! The same predicate is assumed and asserted, the ten shapes partition the
//! invariant states, and `fresh_filter_inv` shows a new filter satisfies it,
//! so by induction no sequence of `observe`, `tick`, `flush`, `retire` and
//! `publish` (which never touches `Core`) panics — at capacity 1 (below).
//! At capacity 2 the same predicate (`kani_inv::<2, 4>`) is assumed and
//! asserted on selected shapes (`C2`, below), which covers the interactions
//! of two series but not every capacity-2 state.
//!
//! `observe` is verified in four pieces. `fire_stale` is `tick`'s body:
//! `tick_*` proves it from every invariant state, establishing `kani_inv` and
//! "no armed timer is due" (`kani_none_due`). The rest of `observe` calls
//! three phases (`Core::window_step`, `Core::check_update`, `Core::ladder`;
//! split out of `observe` for this, `#[inline(always)]`, no behaviour
//! change). `window_*`, `check_*` and `ladder_*` verify each phase from every
//! invariant state with a live series and any inputs the caller can pass
//! (any valid configuration, sample, lag, window count, defined flags).
//! `obs_glue_*` verifies `observe` itself (time, lookup, find-or-create,
//! the cap/overflow path) with `fire_stale` replaced by its postcondition
//! and each phase by a stub that *asserts* the phase's precondition (a live
//! slot, an invariant state, `arrival == now`, defined flags) and returns
//! any result the phase can return.
//!
//! Component stubs (each verified separately):
//! - `Sketch::insert` by a no-op. The filter never reads a sketch: it
//!   creates `Sketch::new()` (valid), passes it to `insert` and copies it
//!   into a `Summary` record; no branch, index or arithmetic depends on its
//!   contents. `sketch_insert_total` proves `insert` cannot panic and keeps
//!   `len <= 64`, for every sketch with `len <= 64` (any bins, sorted or
//!   not) and every value; `sketch_insert_full` checks the merge path.
//! - `config::mix` by the constant 0 (`mix_zero`): at capacity 1 the index
//!   has two slots and at most one key, and probing is cyclic, so both
//!   ideal slots are equivalent up to rotation. At capacity 2 and in the
//!   table-lookup harnesses, by the identity (`mix_identity`): the indexes
//!   use a key only through `mix(key) & mask`, and the identity reaches
//!   every ideal slot, so every collision, probe chain and wrap-around is
//!   explored. `mix_total` proves `mix` total.
//! - `ThresholdTable::lookup` / `resolve` by a fresh arbitrary entry or
//!   valid configuration (`lookup_any`, `resolve_any`);
//!   `lookup_resolve_{0,1}` prove the real functions never panic and
//!   return an entry of the table (all validated by the builder), for tables
//!   with 0 or 1 per-series entries and classes built by the real builder;
//!   `lookup_resolve_direct_{2,3}` prove them functionally correct (the
//!   entry with that id, else the class entry, else the default) on tables
//!   with 2 and 3 entries and classes in the form the builder leaves them
//!   (`kani_stubs::table_with`: sorted, deduplicated, validated, indexed by
//!   the real `build_index`; the builder's own sort is not executed).
//! - `ThresholdTable::rep` (revision 7) by any id (`rep_any`), so the
//!   `obs_glue_*` harnesses reach the lazy retire of a cluster member, which
//!   runs the real `Core::retire`. `rep_lookup_direct_{0,1,2,3}` prove the
//!   real `rep` never panics and returns the representative stored for a
//!   member, else the id itself, so `id` or a smaller id, on cluster
//!   structures of 0 to 3 entries in the form the builder leaves them
//!   (`kani_stubs::table_with_reps`). That the stored representative is the
//!   cluster's smallest id is the builder's grouping loop after two
//!   standard-library sorts; executing it symbolically with even two
//!   mappings ran out of time at 7.8 GB (the deduplicated length is
//!   symbolic, so the unstable sort unrolls its quicksort), so it is
//!   checked by `tests/clusters.rs` and by differential testing against
//!   Lean, not by Kani.
//! - At capacity 2 only, `Core::flush_pending` / `flush_held` by what they
//!   do to a pending run or held run of a live slot with no pending summary
//!   (`kani_flush_pending_run`, `kani_flush_held_run`: clear it and emit
//!   one well-formed run record of that series). The real functions touch
//!   only `series[i]` and the summary pool, which is empty in `C2` shapes,
//!   and run unstubbed in every capacity-1 harness.
//! - The pure helpers `floor_to` (asserting its precondition `w > 0`),
//!   `sat_mul`, `abs` and `lag_ms` by unconstrained results;
//!   `arith_helpers_total` proves them total. No index, allocation or
//!   panic in the filter depends on their exact values.
//! - `<[u32]>::sort_unstable_by_key` in `flush` by an insertion sort with
//!   the same key function (`sort_by_key_small`, selected by `cfg(kani)` at
//!   the call site; Kani's stub attribute cannot match the method).
//! - Tables are built directly (`config::kani_stubs::any_table`): what
//!   `TableBuilder::build` returns with no per-series or class entries.
//!
//! What made the harnesses fit in 8 GB (for the record): concrete vector
//! lengths and slot values (symbolic ones send CBMC down reallocation paths
//! and turn every `series[i]` access into a byte-level multiplexer), a
//! constant hash, not executing the table builder symbolically, and
//! splitting `observe` into phases. MiniSat uses far less memory than the
//! default CaDiCaL on these problems.
//!
//! # Input space covered
//!
//! - Capacity 1 (index of 2 slots): every invariant state, as ten shapes
//!   (`C1`): no slot, a retired slot, or a live series; summary pool empty,
//!   one free slot, or one slot holding the live series' pending summary;
//!   the live series armed or not. Every other field is arbitrary:
//!   counters, timestamps, EWMAs, window counters, `sample_counter`,
//!   `held_suppressed`, run and summary accumulators, rung, pending kind,
//!   flags, floats (including NaN and infinities), `now`, global window,
//!   `overflow_series`, `rejected_tables`.
//! - Any valid configuration per sample, any default configuration (global
//!   window), any cold-path settings, `max_series`, global budget, version.
//! - Samples with every field arbitrary; series ids existing, new, or
//!   rejected at the cap; with `rep_any`, any effective series id, so the
//!   lazy retire of the received id (revision 7) runs before the lookup.
//! - Capacity 2 (index of 4 slots, `mix_identity`), from every invariant
//!   state of the shape with every field symbolic, including the hash-index
//!   contents (every placement of the two entries the invariant allows),
//!   with an empty summary pool:
//!   - `tick` with both series armed, either one on top of the heap, each
//!     timer possibly needing a lazy re-key: both may fire in one sweep,
//!     and `Missing` records come out in strictly ascending
//!     `(deadline_ns, series)` (`c2_tick_armed2_top{0,1}`); one of two
//!     armed (`c2_tick_armed1`). The index is fixed here (tick never reads
//!     it).
//!   - `retire` of either series or an unknown id with backward-shift
//!     deletion over every placement, the remaining entry shifted back or
//!     not, with 0, 1 or 2 timers armed, and next to a retired slot
//!     (`c2_retire_*`).
//!   - `flush` of two live series: run and held records in ascending
//!     series id, nothing left pending (`c2_flush_live2`; index fixed).
//!   - `observe` glue: find-or-create probing past or colliding with the
//!     other entry (one live series), reusing a free slot next to a live
//!     series (either slot retired), rejection at the cap and lazy retire
//!     with two live series (`c2_obs_glue_*`; phases stubbed as at
//!     capacity 1).
//!   - A new capacity-2 filter satisfies the invariant
//!     (`c2_fresh_filter_inv`).
//!
//! # Not covered
//!
//! - Capacity 2 is covered on the shapes above, not as a partition of all
//!   capacity-2 invariant states: not covered there are pending summaries
//!   (a pool of two slots), the observe phases (`window_*`, `check_*`,
//!   `ladder_*`, which act on one slot), `tick`/`flush` on shapes with a
//!   retired slot, and `observe` with no series. Capacities above 2 are not
//!   model-checked; the timer heap alone is verified at 3 entries
//!   (`timer_heap_symbolic`).
//! - `TableBuilder::build` with 2 or more per-series entries, classes or
//!   cluster mappings (its standard-library sorts; see above). The lookup
//!   functions are verified on its output form, not on its execution.
//! - Tables with 4 or more entries, or cluster structures of 4 or more.
//! - Sketch contents in generated states (empty; see above).
//! - The standard library sort and `Vec` growth.
//! - `sync` and `SharedTable` concurrency (loom covers the swap).
//! - Functional correctness: these harnesses prove absence of panics and
//!   preservation of the invariant; behaviour is checked against Lean by
//!   `difftest`.

use super::*;
use crate::sketch::Sketch;
use crate::timer::NO_POS;

/// Verdict sink that checks every emitted verdict is well-formed.
struct NullSink;

impl Sink for NullSink {
    fn emit(&mut self, r: &Record) {
        // Records are well-formed: reserved flag bits zero, confidence consistent.
        let v = r.verdict();
        assert_eq!(v.flags & !flags::DEFINED, 0);
        assert_eq!(v.confidence, confidence(v.flags));
    }
}

impl Core {
    /// Structural invariant preserved by every operation.
    ///
    /// Written for the model checker: every vector is read once at concrete
    /// indices into small per-field arrays, and all cross-references
    /// (index -> slot, heap -> slot, free lists) are checked on those arrays.
    /// (Checking them on the vectors directly cost 1.2 million symbolic
    /// execution steps and over 8 GB.)
    pub(crate) fn kani_inv<const C: usize, const S: usize>(&self) -> bool {
        let n = self.series.len();
        let hn = self.timers.len();
        let m = self.summaries.len();
        let nf = self.free_slots.len();
        let nfs = self.free_summaries.len();
        if self.capacity != C || n > C || hn > C || m > C || nf > C || nfs > C {
            return false;
        }
        if self.index.len() != S || self.mask != S - 1 || self.timers.kani_pos_len() != C {
            return false;
        }
        // Snapshots.
        let mut id = [0u64; C];
        let mut live = [false; C];
        let mut summ = [false; C];
        let mut sidx = [0u32; C];
        let mut deadline = [0i64; C];
        let mut missing = [false; C];
        let mut pos = [0u32; C];
        let mut he = [crate::timer::Entry {
            deadline: 0,
            series: 0,
            idx: 0,
        }; C];
        let mut fs = [0u32; C];
        let mut ffs = [0u32; C];
        let mut sflags_ok = [false; C];
        let mut nlive = 0usize;
        for k in 0..C {
            pos[k] = self.timers.kani_pos(k);
            if k < hn {
                he[k] = self.timers.kani_entries()[k];
            }
            if k < nf {
                fs[k] = self.free_slots[k];
            }
            if k < nfs {
                ffs[k] = self.free_summaries[k];
            }
            if k < m {
                sflags_ok[k] = self.summaries[k].flags & !flags::DEFINED == 0;
            }
            if k < n {
                let sr = &self.series[k];
                // Stored flags use only defined bits.
                if sr.held_flags & !flags::DEFINED != 0 || sr.run.flags & !flags::DEFINED != 0 {
                    return false;
                }
                id[k] = sr.id;
                live[k] = sr.live;
                summ[k] = sr.pending == Pending::Summary;
                sidx[k] = sr.summary;
                deadline[k] = sr.deadline_ns;
                missing[k] = sr.missing_reported;
                if sr.live {
                    nlive += 1;
                } else if sr.pending != Pending::None || sr.held_suppressed != 0 || pos[k] != NO_POS
                {
                    // Retired: nothing pending, not armed.
                    return false;
                }
            } else if pos[k] != NO_POS {
                return false;
            }
        }
        if nlive != self.live || nf != n - nlive {
            return false;
        }
        // Free list: exactly the retired slots, each once.
        for a in 0..C {
            if a < nf {
                let k = fs[a] as usize;
                if k >= n || live[k] {
                    return false;
                }
                for b in 0..a {
                    if fs[b] == fs[a] {
                        return false;
                    }
                }
            }
        }
        // Hash index: one entry per live slot, keyed by its id, reachable by
        // linear probing from its ideal slot.
        let mut ix = [[0u64; 2]; S];
        for h in 0..S {
            ix[h] = self.index[h];
        }
        let mut occ = 0u32;
        let mut entries = 0usize;
        for (h, e) in ix.iter().enumerate() {
            if e[1] != 0 {
                occ |= 1 << h;
                entries += 1;
            }
        }
        if entries != nlive {
            return false;
        }
        for h in 0..S {
            let [key, v] = ix[h];
            if v == 0 {
                continue;
            }
            if v - 1 >= n as u64 {
                return false;
            }
            let k = (v - 1) as usize;
            if !live[k] || id[k] != key {
                return false;
            }
            for g in 0..h {
                if ix[g][1] != 0 && (ix[g][1] == v || ix[g][0] == key) {
                    return false;
                }
            }
            // Slots ideal, ideal+1, ..., h-1 (cyclically) are all occupied.
            let ideal = mix(key) as usize & (S - 1);
            let dist = (h + S - ideal) & (S - 1);
            let span = ((1u32 << dist) - 1) << ideal;
            let span = (span | (span >> S)) & ((1 << S) - 1);
            if span & !occ != 0 {
                return false;
            }
        }
        // Summary pool: pending summaries and the free list partition it.
        let mut used = 0usize;
        for k in 0..C {
            if k < n && summ[k] {
                used += 1;
                let s = sidx[k] as usize;
                if s >= m || !sflags_ok[s] {
                    return false;
                }
                for j in 0..k {
                    if summ[j] && sidx[j] == sidx[k] {
                        return false;
                    }
                }
                for a in 0..C {
                    if a < nfs && ffs[a] == sidx[k] {
                        return false;
                    }
                }
            }
        }
        if used + nfs != m {
            return false;
        }
        for a in 0..C {
            if a < nfs {
                if ffs[a] as usize >= m {
                    return false;
                }
                for b in 0..a {
                    if ffs[b] == ffs[a] {
                        return false;
                    }
                }
            }
        }
        // Timer heap: heap order, position index consistent; armed only for
        // live series, keyed by their id, at or before the true deadline, and
        // not after a reported miss.
        for k in 0..C {
            if k < hn {
                let e = he[k];
                let i = e.idx as usize;
                if i >= n || pos[i] as usize != k {
                    return false;
                }
                if k > 0
                    && (e.deadline, e.series) < (he[(k - 1) / 2].deadline, he[(k - 1) / 2].series)
                {
                    return false;
                }
                if !live[i] || e.series != id[i] || e.deadline > deadline[i] || missing[i] {
                    return false;
                }
            }
            let p = pos[k];
            if p != NO_POS && (k >= n || p as usize >= hn || he[p as usize].idx as usize != k) {
                return false;
            }
        }
        true
    }

    /// Postcondition of `fire_stale`: no armed timer is due.
    pub(crate) fn kani_none_due(&self) -> bool {
        match self.timers.peek() {
            None => true,
            Some(e) => e.deadline > self.now,
        }
    }

    /// `kani_inv` at the filter's (concrete) capacity: 1 or 2.
    pub(crate) fn kani_inv_any(&self) -> bool {
        match self.capacity {
            1 => self.kani_inv::<1, 2>(),
            2 => self.kani_inv::<2, 4>(),
            _ => false,
        }
    }

    /// Precondition shared by the observe phases: `i` is a live slot of an
    /// invariant state and `arrival` is the current time.
    fn kani_phase_pre(&self, i: usize, arrival: i64) {
        assert!(i < self.series.len() && self.series[i].live);
        assert!(arrival == self.now);
        assert!(self.kani_inv_any());
    }

    #[allow(dead_code)] // used only through `kani::stub`
    fn kani_window_step_pre<S: Sink + ?Sized>(
        &mut self,
        i: usize,
        _t: &ThresholdTable,
        _e: &crate::config::SeriesEntry,
        _c: &SeriesConfig,
        arrival: i64,
        _out: &mut S,
    ) -> u32 {
        self.kani_phase_pre(i, arrival);
        let wc: u32 = kani::any();
        kani::assume(wc >= 1);
        wc
    }

    #[allow(dead_code)] // used only through `kani::stub`
    #[allow(clippy::too_many_arguments)]
    fn kani_check_update_pre(
        &mut self,
        i: usize,
        _t: &ThresholdTable,
        _s: &Sample,
        _c: &SeriesConfig,
        arrival: i64,
        _lag: i64,
        _wc: u32,
    ) -> (u16, u32) {
        self.kani_phase_pre(i, arrival);
        let f: u16 = kani::any();
        kani::assume(f & !flags::DEFINED == 0);
        (f, kani::any())
    }

    #[allow(dead_code)] // used only through `kani::stub`
    #[allow(clippy::too_many_arguments)]
    fn kani_ladder_pre<S: Sink + ?Sized>(
        &mut self,
        i: usize,
        _t: &ThresholdTable,
        _e: &crate::config::SeriesEntry,
        _c: &SeriesConfig,
        _s: &Sample,
        f: u16,
        _lms: u32,
        arrival: i64,
        now: i64,
        _out: &mut S,
    ) {
        self.kani_phase_pre(i, arrival);
        assert!(now == arrival && f & !flags::DEFINED == 0);
    }

    #[allow(dead_code)] // used only through `kani::stub`
    /// Stub for `fire_stale` in the observe harnesses: assume its verified
    /// postcondition (`tick_any_state`) instead of running it.
    fn kani_fire_stale_post<S: Sink + ?Sized>(&mut self, _t: &ThresholdTable, _out: &mut S) {
        kani::assume(self.kani_none_due());
    }

    #[allow(dead_code)] // used only through `kani::stub`
    /// Stub for `flush_pending` in the capacity-2 harnesses whose summary
    /// pool is empty: asserts the slot is live and holds no pending summary,
    /// then does what the real function does to a pending run (clear it and
    /// emit one run record of that series), without building the record's
    /// contents. The real function touches only `series[i]` and the summary
    /// pool, and runs unstubbed in every capacity-1 harness.
    fn kani_flush_pending_run<S: Sink + ?Sized>(
        &mut self,
        i: usize,
        t: &ThresholdTable,
        e: &crate::config::SeriesEntry,
        out: &mut S,
    ) {
        let now = self.now;
        let sr = &mut self.series[i];
        assert!(sr.live && sr.pending != Pending::Summary);
        if sr.pending == Pending::Run {
            sr.pending = Pending::None;
            kani_emit_run(t, e, now, sr.id, out);
        }
    }

    #[allow(dead_code)] // used only through `kani::stub`
    /// Stub for `flush_held` in the capacity-2 harnesses: what the real
    /// function does (clear the held run and emit one run record of that
    /// series if `held_suppressed > 0`), without building the record's
    /// contents. The real function touches only `series[i]` and runs
    /// unstubbed in every capacity-1 harness.
    fn kani_flush_held_run<S: Sink + ?Sized>(
        &mut self,
        i: usize,
        t: &ThresholdTable,
        e: &crate::config::SeriesEntry,
        out: &mut S,
    ) {
        let now = self.now;
        let sr = &mut self.series[i];
        assert!(sr.live);
        if sr.held_suppressed != 0 {
            sr.held_suppressed = 0;
            sr.held_flags = 0;
            kani_emit_run(t, e, now, sr.id, out);
        }
    }
}

/// A well-formed run record of `series` (for the flush stubs above).
fn kani_emit_run<S: Sink + ?Sized>(
    t: &ThresholdTable,
    e: &crate::config::SeriesEntry,
    now: i64,
    series: u64,
    out: &mut S,
) {
    out.emit(&Record::Run(RunRecord {
        series,
        value: 0.0,
        count: 1,
        first_ns: 0,
        last_ns: 0,
        verdict: verdict(
            t,
            e,
            now,
            flags::SUMMARISED,
            Action::Dedup,
            0,
            0,
            Rung::Pass,
        ),
    }));
}

/// Stub for `floor_to`: its only panic conditions are `w == 0` and
/// `i64::MIN / -1`, both excluded by `w > 0`, which the stub asserts; the
/// result is over-approximated by any value (`arith_helpers_total`).
#[allow(dead_code)] // used only through `kani::stub`
fn floor_to_model(_t: i64, w: i64) -> i64 {
    assert!(w > 0);
    kani::any()
}

/// Stub for `sat_mul`: saturating, so total; result over-approximated.
#[allow(dead_code)] // used only through `kani::stub`
fn sat_mul_model(_a: i64, _f: u32) -> i64 {
    kani::any()
}

/// Stub for `abs` (an f64 bit operation): result over-approximated.
#[allow(dead_code)] // used only through `kani::stub`
fn abs_model(_v: f64) -> f64 {
    kani::any()
}

/// Stub for `lag_ms` (a clamped division): result over-approximated.
#[allow(dead_code)] // used only through `kani::stub`
fn lag_ms_model(_lag: i64) -> u32 {
    kani::any()
}

/// The pure arithmetic helpers cannot panic (with `w > 0` for `floor_to`).
#[kani::proof]
fn arith_helpers_total() {
    let w: i64 = kani::any();
    kani::assume(w > 0);
    let _ = super::floor_to(kani::any(), w);
    let _ = super::sat_mul(kani::any(), kani::any());
    let _ = super::ewma(kani::any(), kani::any());
    let _ = super::lag_ms(kani::any());
    let _ = super::target(kani::any(), kani::any());
    let _ = super::suppressed_of(kani::any());
    let _ = super::abs(kani::any());
}

/// Stub for `Sketch::insert` (see "Component stubs" above).
#[allow(dead_code)] // used only through `kani::stub`
fn sketch_insert_noop(_s: &mut Sketch, _v: f64) {}

/// Replaces `<[T]>::sort_unstable_by_key` in `flush` under `cfg(kani)`
/// (Kani's stub attribute cannot match that method's generics): insertion
/// sort with the same key function.
pub(super) fn sort_by_key_small<T, K: Ord, F: FnMut(&T) -> K>(v: &mut [T], mut f: F) {
    for i in 1..v.len() {
        let mut j = i;
        while j > 0 && f(&v[j]) < f(&v[j - 1]) {
            v.swap(j, j - 1);
            j -= 1;
        }
    }
}

/// A valid table (`config::kani_stubs::any_table`). Per-series and class
/// entries are not needed: under `lookup_any` and `resolve_any` every series
/// gets an arbitrary valid configuration and arbitrary cold-path settings,
/// independent of the default (whose `window_ns` sets the global window).
fn any_table() -> Option<Arc<ThresholdTable>> {
    Some(Arc::new(crate::config::kani_stubs::any_table()))
}

fn any_sample(series: u64) -> Sample {
    Sample {
        series,
        event_ns: kani::any(),
        arrival_ns: kani::any(),
        seq: kani::any(),
        value: kani::any(),
        start_ns: kani::any(),
        class: kani::any(),
    }
}

/// Capacity-1 state shape. At capacity 1 the invariant forces every
/// slot-valued field: the only series slot, free-list entry, summary-pool
/// slot and heap `idx` are 0, `pos` is 0 or `NO_POS`, and (with the hash
/// stubbed to 0, see `mix_zero`) the series' index entry is `[id, 1]` in
/// slot 0. `c1_state` writes these concretely, so every vector access has a
/// constant offset for CBMC; every other field stays symbolic and
/// `kani_inv` is assumed. Every capacity-1 invariant state is an instance of
/// exactly one shape (up to the hash-slot symmetry of `mix_zero`).
#[derive(Clone, Copy)]
struct C1 {
    /// 0: no series slot; 1: one retired slot; 2: one live series.
    series: u8,
    /// Summary pool length and free-list length: `(0, 0)`, `(1, 1)`, or
    /// `(1, 0)` (the live series' summary pending).
    pool: (usize, usize),
    /// Live series armed in the timer heap.
    armed: bool,
}

fn c1_state(sh: C1) -> Option<Filter> {
    let t = any_table()?;
    let mut f = Filter::with_capacity(t, 1);
    f.rejected_tables = kani::any();
    let c = &mut f.core;
    c.now = kani::any();
    c.overflow_series = kani::any();
    c.gw_started = kani::any();
    c.gw_start = kani::any();
    c.gw_count = kani::any();
    if sh.series > 0 {
        let mut sr: Series = kani::any();
        sr.summary = 0;
        sr.live = sh.series == 2;
        if sr.live {
            c.index[0] = [sr.id, 1];
            c.live = 1;
            if sh.armed {
                c.timers.push(0, sr.id, kani::any());
            }
        } else {
            c.free_slots.push(0);
        }
        c.series.push(sr);
    }
    if sh.pool.0 == 1 {
        c.summaries.push(SummaryAcc {
            count: kani::any(),
            sum: kani::any(),
            min: kani::any(),
            max: kani::any(),
            last: kani::any(),
            first_ns: kani::any(),
            last_ns: kani::any(),
            flags: kani::any(),
            lag_ms: kani::any(),
            rung: kani::any(),
            sketch: Sketch::new(),
        });
    }
    if sh.pool.1 == 1 {
        c.free_summaries.push(0);
    }
    kani::assume(c.kani_inv::<1, 2>());
    Some(f)
}

/// Phase 1 of observe on the live series (slot 0): window roll, global
/// window, escalation. `arrival` equals `now`, as in `observe`.
fn op_window(sh: C1) {
    let Some(mut f) = c1_state(sh) else { return };
    let t = f.table.clone();
    let entry = t.lookup(0);
    let cfg = t.resolve(0, 0);
    let arrival = f.core.now;
    let wc = f
        .core
        .window_step(0, &t, entry, cfg, arrival, &mut NullSink);
    assert!(wc >= 1);
    assert!(f.core.kani_inv::<1, 2>());
}

/// Phase 2: checks, state update and timer arming, for any sample, any lag
/// and any window count.
fn op_check(sh: C1) {
    let Some(mut f) = c1_state(sh) else { return };
    let t = f.table.clone();
    let cfg = t.resolve(0, 0);
    let s = any_sample(f.core.series[0].id);
    let arrival = f.core.now;
    let (fl, _lms) = f
        .core
        .check_update(0, &t, &s, cfg, arrival, kani::any(), kani::any());
    assert_eq!(fl & !flags::DEFINED, 0);
    assert!(f.core.kani_inv::<1, 2>());
}

/// Phase 3: the spike ladder at the series' rung, for any defined flags and
/// any lag.
fn op_ladder(sh: C1) {
    let Some(mut f) = c1_state(sh) else { return };
    let t = f.table.clone();
    let entry = t.lookup(0);
    let cfg = t.resolve(0, 0);
    let s = any_sample(f.core.series[0].id);
    let fl: u16 = kani::any();
    kani::assume(fl & !flags::DEFINED == 0);
    let now = f.core.now;
    f.core.ladder(
        0,
        &t,
        entry,
        cfg,
        &s,
        fl,
        kani::any(),
        now,
        now,
        &mut NullSink,
    );
    assert!(f.core.kani_inv::<1, 2>());
}

/// The glue of observe (time, lookup, find-or-create, the overflow path)
/// with the three phases replaced by stubs that assert their preconditions
/// (`kani_*_pre`) and `fire_stale` by its postcondition. Any series id:
/// existing, new, or rejected at the cap. `ThresholdTable::rep` is replaced by
/// any id (`rep_any`), so the effective series may differ from the received
/// one and the lazy retire of section 5 step 1a (revision 7) runs for real.
fn op_observe_glue(sh: C1) {
    let Some(mut f) = c1_state(sh) else { return };
    let id: u64 = if kani::any() && sh.series == 2 {
        f.core.series[0].id
    } else {
        kani::any()
    };
    f.observe(&any_sample(id), &mut NullSink);
    assert!(f.core.kani_inv::<1, 2>());
    kani::cover!(f.core.overflow_series > 0, "overflow path");
}

/// tick (the staleness sweep that also starts every observe): preserves the
/// invariant and leaves no armed timer due.
fn op_tick(sh: C1) {
    let Some(mut f) = c1_state(sh) else { return };
    f.tick(kani::any(), &mut NullSink);
    assert!(f.core.kani_inv::<1, 2>());
    assert!(f.core.kani_none_due());
    if sh.armed {
        kani::cover!(f.core.timers.len() == 0, "the series fired");
    }
}

/// flush: preserves the invariant and leaves nothing pending.
fn op_flush(sh: C1) {
    let Some(mut f) = c1_state(sh) else { return };
    f.flush(&mut NullSink);
    assert!(f.core.kani_inv::<1, 2>());
    for sr in f.core.series.iter() {
        assert!(sr.pending == Pending::None && sr.held_suppressed == 0);
    }
}

/// retire of the existing series or an unknown id.
fn op_retire(sh: C1) {
    let Some(mut f) = c1_state(sh) else { return };
    let before = f.core.live;
    f.retire(kani::any(), &mut NullSink);
    assert!(f.core.kani_inv::<1, 2>());
    assert!(f.core.live <= before);
    if sh.series == 2 {
        kani::cover!(f.core.live == 0, "the series was retired");
    }
}

/// Capacity-1 harnesses with every component stub; `fire_stale` is real
/// (`tick_*`) or replaced by its postcondition (`obs_*`, `new_*`).
macro_rules! c1_harnesses {
    ($( $name:ident => $op:ident $shape:expr; )*) => { $(
        #[kani::proof]
        #[kani::unwind(5)]
        #[kani::solver(minisat)]
        #[kani::stub(Sketch::insert, sketch_insert_noop)]
        #[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_zero)]
        #[kani::stub(super::floor_to, floor_to_model)]
        #[kani::stub(super::sat_mul, sat_mul_model)]
        #[kani::stub(super::abs, abs_model)]
        #[kani::stub(super::lag_ms, lag_ms_model)]
        #[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
        #[kani::stub(crate::config::ThresholdTable::resolve, crate::config::kani_stubs::resolve_any)]
        fn $name() {
            $op($shape);
        }
    )* };
}

macro_rules! c1_observe_harnesses {
    ($( $name:ident => $op:ident $shape:expr; )*) => { $(
        #[kani::proof]
        #[kani::unwind(5)]
        #[kani::solver(minisat)]
        #[kani::stub(Sketch::insert, sketch_insert_noop)]
        #[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_zero)]
        #[kani::stub(super::floor_to, floor_to_model)]
        #[kani::stub(super::sat_mul, sat_mul_model)]
        #[kani::stub(super::abs, abs_model)]
        #[kani::stub(super::lag_ms, lag_ms_model)]
        #[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
        #[kani::stub(crate::config::ThresholdTable::resolve, crate::config::kani_stubs::resolve_any)]
        #[kani::stub(crate::config::ThresholdTable::rep, crate::config::kani_stubs::rep_any)]
        #[kani::stub(Core::fire_stale, Core::kani_fire_stale_post)]
        #[kani::stub(Core::window_step, Core::kani_window_step_pre)]
        #[kani::stub(Core::check_update, Core::kani_check_update_pre)]
        #[kani::stub(Core::ladder, Core::kani_ladder_pre)]
        fn $name() {
            $op($shape);
        }
    )* };
}

const EMPTY: C1 = C1 {
    series: 0,
    pool: (0, 0),
    armed: false,
};
const EMPTY_SFREE: C1 = C1 {
    series: 0,
    pool: (1, 1),
    armed: false,
};
const DEAD: C1 = C1 {
    series: 1,
    pool: (0, 0),
    armed: false,
};
const DEAD_SFREE: C1 = C1 {
    series: 1,
    pool: (1, 1),
    armed: false,
};
const LIVE: C1 = C1 {
    series: 2,
    pool: (0, 0),
    armed: false,
};
const LIVE_ARMED: C1 = C1 {
    series: 2,
    pool: (0, 0),
    armed: true,
};
const LIVE_SFREE: C1 = C1 {
    series: 2,
    pool: (1, 1),
    armed: false,
};
const LIVE_SFREE_ARMED: C1 = C1 {
    series: 2,
    pool: (1, 1),
    armed: true,
};
const LIVE_SUM: C1 = C1 {
    series: 2,
    pool: (1, 0),
    armed: false,
};
const LIVE_SUM_ARMED: C1 = C1 {
    series: 2,
    pool: (1, 0),
    armed: true,
};

// observe: the glue on all ten capacity-1 shapes; each phase on the six
// shapes with a live series (the phases run only on a live slot).
c1_observe_harnesses! {
    obs_glue_empty => op_observe_glue EMPTY;
    obs_glue_empty_sfree => op_observe_glue EMPTY_SFREE;
    obs_glue_dead => op_observe_glue DEAD;
    obs_glue_dead_sfree => op_observe_glue DEAD_SFREE;
    obs_glue_live => op_observe_glue LIVE;
    obs_glue_live_armed => op_observe_glue LIVE_ARMED;
    obs_glue_live_sfree => op_observe_glue LIVE_SFREE;
    obs_glue_live_sfree_armed => op_observe_glue LIVE_SFREE_ARMED;
    obs_glue_live_sum => op_observe_glue LIVE_SUM;
    obs_glue_live_sum_armed => op_observe_glue LIVE_SUM_ARMED;
}

c1_harnesses! {
    window_live => op_window LIVE;
    window_live_armed => op_window LIVE_ARMED;
    window_live_sfree => op_window LIVE_SFREE;
    window_live_sfree_armed => op_window LIVE_SFREE_ARMED;
    window_live_sum => op_window LIVE_SUM;
    window_live_sum_armed => op_window LIVE_SUM_ARMED;
    check_live => op_check LIVE;
    check_live_armed => op_check LIVE_ARMED;
    check_live_sfree => op_check LIVE_SFREE;
    check_live_sfree_armed => op_check LIVE_SFREE_ARMED;
    check_live_sum => op_check LIVE_SUM;
    check_live_sum_armed => op_check LIVE_SUM_ARMED;
    ladder_live => op_ladder LIVE;
    ladder_live_armed => op_ladder LIVE_ARMED;
    ladder_live_sfree => op_ladder LIVE_SFREE;
    ladder_live_sfree_armed => op_ladder LIVE_SFREE_ARMED;
    ladder_live_sum => op_ladder LIVE_SUM;
    ladder_live_sum_armed => op_ladder LIVE_SUM_ARMED;
}

c1_harnesses! {
    tick_empty => op_tick EMPTY;
    tick_empty_sfree => op_tick EMPTY_SFREE;
    tick_dead => op_tick DEAD;
    tick_dead_sfree => op_tick DEAD_SFREE;
    tick_live => op_tick LIVE;
    tick_live_armed => op_tick LIVE_ARMED;
    tick_live_sfree => op_tick LIVE_SFREE;
    tick_live_sfree_armed => op_tick LIVE_SFREE_ARMED;
    tick_live_sum => op_tick LIVE_SUM;
    tick_live_sum_armed => op_tick LIVE_SUM_ARMED;
    flush_empty => op_flush EMPTY;
    flush_empty_sfree => op_flush EMPTY_SFREE;
    flush_dead => op_flush DEAD;
    flush_dead_sfree => op_flush DEAD_SFREE;
    flush_live => op_flush LIVE;
    flush_live_armed => op_flush LIVE_ARMED;
    flush_live_sfree => op_flush LIVE_SFREE;
    flush_live_sfree_armed => op_flush LIVE_SFREE_ARMED;
    flush_live_sum => op_flush LIVE_SUM;
    flush_live_sum_armed => op_flush LIVE_SUM_ARMED;
    retire_empty => op_retire EMPTY;
    retire_empty_sfree => op_retire EMPTY_SFREE;
    retire_dead => op_retire DEAD;
    retire_dead_sfree => op_retire DEAD_SFREE;
    retire_live => op_retire LIVE;
    retire_live_armed => op_retire LIVE_ARMED;
    retire_live_sfree => op_retire LIVE_SFREE;
    retire_live_sfree_armed => op_retire LIVE_SFREE_ARMED;
    retire_live_sum => op_retire LIVE_SUM;
    retire_live_sum_armed => op_retire LIVE_SUM_ARMED;
}

/// publish replaces only the table (never `Core`), so it preserves the
/// invariant trivially; this checks the version rule.
#[kani::proof]
#[kani::unwind(5)]
#[kani::solver(minisat)]
fn publish_any_table() {
    let Some(t) = any_table() else { return };
    let v0 = t.version();
    let mut f = Filter::with_capacity(t, 1);
    let Some(t2) = any_table() else { return };
    let v1 = t2.version();
    let r = f.publish(t2);
    assert_eq!(r.is_ok(), v1 > v0);
    assert_eq!(f.table().version(), if v1 > v0 { v1 } else { v0 });
}

/// A new filter satisfies the invariant (base case of the induction).
#[kani::proof]
#[kani::unwind(5)]
#[kani::solver(minisat)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_zero)]
fn fresh_filter_inv() {
    let Some(t) = any_table() else { return };
    let f = Filter::with_capacity(t, 1);
    assert!(f.core.kani_inv::<1, 2>());
}

// ---------------------------------------------------------------------------
// Capacity 2 (index of 4 slots): two series interacting through the hash
// index, the timer heap, the free list and `flush`'s sort.

/// Verdict sink for the capacity-2 harnesses: checks every verdict is
/// well-formed (as `NullSink`), that `Missing` records come in strictly
/// ascending `(deadline_ns, series)` order (section 6.1), and that run and
/// summary records come in ascending series order when `sorted` is set
/// (`flush`, section 7.5).
struct OrderSink {
    sorted: bool,
    last_missing: Option<(i64, u64)>,
    last_series: Option<u64>,
    missing: u32,
}

impl OrderSink {
    fn new(sorted: bool) -> Self {
        OrderSink {
            sorted,
            last_missing: None,
            last_series: None,
            missing: 0,
        }
    }
}

impl Sink for OrderSink {
    fn emit(&mut self, r: &Record) {
        NullSink.emit(r);
        match r {
            Record::Missing(m) => {
                let key = (m.deadline_ns, m.series);
                assert!(self.last_missing.is_none_or(|p| p < key));
                self.last_missing = Some(key);
                self.missing += 1;
            }
            Record::Run(_) | Record::Summary(_) if self.sorted => {
                assert!(self.last_series.is_none_or(|p| p <= r.series()));
                self.last_series = Some(r.series());
            }
            _ => {}
        }
    }
}

/// Capacity-2 state shape. Unlike `C1`, the hash-index contents are fully
/// symbolic when `index` is set (`kani_inv` places each live series' entry
/// anywhere its probe chain allows), the heap order is fixed by `top` with
/// symbolic deadlines, and `mix` is the identity (`mix_identity`), so the two
/// series' ideal slots range over all 16 combinations: collisions, probe
/// chains, wrap-around and backward-shift deletion past a neighbour. The
/// summary pool is empty (pending runs and held runs only; summaries are
/// covered at capacity 1).
#[derive(Clone, Copy)]
struct C2 {
    /// Per slot: 0 absent, 1 retired, 2 live; an absent slot is last.
    series: [u8; 2],
    /// Per slot: armed in the timer heap (live slots only).
    armed: [bool; 2],
    /// Hash-index contents symbolic (every placement `kani_inv` allows);
    /// else each live series at the next index slot from 0, in slot order
    /// (for `tick` and `flush`, which never read the index).
    index: bool,
    /// The slot whose timer is on top of the heap when both are armed.
    top: usize,
}

fn c2_state(sh: C2) -> Option<Filter> {
    let t = any_table()?;
    let mut f = Filter::with_capacity(t, 2);
    f.rejected_tables = kani::any();
    let c = &mut f.core;
    c.now = kani::any();
    c.overflow_series = kani::any();
    c.gw_started = kani::any();
    c.gw_start = kani::any();
    c.gw_count = kani::any();
    let mut armed = [None; 2];
    for k in 0..2 {
        if sh.series[k] == 0 {
            continue;
        }
        let mut sr: Series = kani::any();
        sr.summary = 0;
        sr.live = sh.series[k] == 2;
        if sr.live {
            c.live += 1;
            if sh.armed[k] {
                armed[k] = Some(crate::timer::Entry {
                    // At or before the series' deadline (`kani_inv`), so
                    // the sweep may re-key it first.
                    deadline: kani::any(),
                    series: sr.id,
                    idx: k as u32,
                });
            }
        } else {
            c.free_slots.push(k as u32);
        }
        c.series.push(sr);
    }
    // Heap in a fixed order (`top` first); `kani_inv` assumes heap order.
    match (armed[sh.top], armed[1 - sh.top]) {
        (Some(a), Some(b)) => c.timers.kani_set(&[a, b]),
        (Some(a), None) | (None, Some(a)) => c.timers.kani_set(&[a]),
        (None, None) => {}
    }
    if sh.index {
        for h in 0..4 {
            let v: u8 = kani::any();
            c.index[h] = [kani::any(), v as u64];
        }
    } else {
        let mut h = 0;
        for k in 0..c.series.len() {
            if c.series[k].live {
                c.index[h] = [c.series[k].id, k as u64 + 1];
                h += 1;
            }
        }
    }
    kani::assume(c.kani_inv::<2, 4>());
    Some(f)
}

/// tick with up to two armed timers: both may fire in one sweep (in heap
/// order, each possibly re-keyed first), and `Missing` records come out in
/// ascending `(deadline_ns, series)`.
fn op_c2_tick(sh: C2) {
    let Some(mut f) = c2_state(sh) else { return };
    let mut out = OrderSink::new(false);
    f.tick(kani::any(), &mut out);
    assert!(f.core.kani_inv::<2, 4>());
    assert!(f.core.kani_none_due());
    if sh.armed[0] && sh.armed[1] {
        kani::cover!(out.missing == 2, "both series fired in one sweep");
    }
}

/// retire of either series or an unknown id, with backward-shift deletion
/// over every placement of the two index entries.
fn op_c2_retire(sh: C2) {
    let Some(mut f) = c2_state(sh) else { return };
    let before = f.core.live;
    let id: u64 = kani::any();
    let other = f.core.index.iter().position(|e| e[1] != 0 && e[0] != id);
    f.retire(id, &mut NullSink);
    assert!(f.core.kani_inv::<2, 4>());
    assert!(f.core.live <= before);
    kani::cover!(
        f.core.live < before && other.is_some_and(|h| f.core.index[h][1] == 0),
        "the remaining entry was shifted back"
    );
}

/// flush of two series: in ascending series id, nothing left pending.
fn op_c2_flush(sh: C2) {
    let Some(mut f) = c2_state(sh) else { return };
    let mut out = OrderSink::new(true);
    f.flush(&mut out);
    assert!(f.core.kani_inv::<2, 4>());
    for sr in f.core.series.iter() {
        assert!(sr.pending == Pending::None && sr.held_suppressed == 0);
    }
}

/// The observe glue at capacity 2: find-or-create probing past (or
/// colliding with) the other series' entry, slot reuse from the free list,
/// rejection at the cap, and the lazy retire of a cluster member (`rep_any`).
fn op_c2_observe_glue(sh: C2) {
    let Some(mut f) = c2_state(sh) else { return };
    let before = f.core.live;
    f.observe(&any_sample(kani::any()), &mut NullSink);
    assert!(f.core.kani_inv::<2, 4>());
    kani::cover!(f.core.live > before, "a series was created");
    kani::cover!(
        (0..4).any(|h| f.core.index[h][1] != 0 && (f.core.index[h][0] & 3) as usize != h),
        "an index entry sits past its ideal slot"
    );
}

macro_rules! c2_harnesses {
    ($( $name:ident => $op:ident $shape:expr; )*) => { $(
        #[kani::proof]
        #[kani::unwind(5)]
        #[kani::solver(minisat)]
        #[kani::stub(Sketch::insert, sketch_insert_noop)]
        #[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
        #[kani::stub(super::floor_to, floor_to_model)]
        #[kani::stub(super::sat_mul, sat_mul_model)]
        #[kani::stub(super::abs, abs_model)]
        #[kani::stub(super::lag_ms, lag_ms_model)]
        #[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
        #[kani::stub(crate::config::ThresholdTable::resolve, crate::config::kani_stubs::resolve_any)]
        #[kani::stub(Core::flush_pending, Core::kani_flush_pending_run)]
        #[kani::stub(Core::flush_held, Core::kani_flush_held_run)]
        fn $name() {
            $op($shape);
        }
    )* };
}

macro_rules! c2_observe_harnesses {
    ($( $name:ident => $op:ident $shape:expr; )*) => { $(
        #[kani::proof]
        #[kani::unwind(5)]
        #[kani::solver(minisat)]
        #[kani::stub(Sketch::insert, sketch_insert_noop)]
        #[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
        #[kani::stub(super::floor_to, floor_to_model)]
        #[kani::stub(super::sat_mul, sat_mul_model)]
        #[kani::stub(super::abs, abs_model)]
        #[kani::stub(super::lag_ms, lag_ms_model)]
        #[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
        #[kani::stub(crate::config::ThresholdTable::resolve, crate::config::kani_stubs::resolve_any)]
        #[kani::stub(Core::flush_pending, Core::kani_flush_pending_run)]
        #[kani::stub(Core::flush_held, Core::kani_flush_held_run)]
        #[kani::stub(crate::config::ThresholdTable::rep, crate::config::kani_stubs::rep_any)]
        #[kani::stub(Core::fire_stale, Core::kani_fire_stale_post)]
        #[kani::stub(Core::window_step, Core::kani_window_step_pre)]
        #[kani::stub(Core::check_update, Core::kani_check_update_pre)]
        #[kani::stub(Core::ladder, Core::kani_ladder_pre)]
        fn $name() {
            $op($shape);
        }
    )* };
}

/// Two live series, nothing armed, symbolic index.
const LIVE2: C2 = C2 {
    series: [2, 2],
    armed: [false, false],
    index: true,
    top: 0,
};
const LIVE2_ARMED1: C2 = C2 {
    armed: [true, false],
    ..LIVE2
};
const LIVE2_ARMED2: C2 = C2 {
    armed: [true, true],
    ..LIVE2
};
const LIVE_DEAD: C2 = C2 {
    series: [2, 1],
    armed: [true, false],
    ..LIVE2
};
const DEAD_LIVE: C2 = C2 {
    series: [1, 2],
    armed: [false, true],
    ..LIVE2
};
const LIVE1: C2 = C2 {
    series: [2, 0],
    armed: [true, false],
    ..LIVE2
};
/// Both armed, fixed index (tick never reads it), slot 0's timer on top.
const TICK2: C2 = C2 {
    index: false,
    ..LIVE2_ARMED2
};

c2_harnesses! {
    c2_tick_armed2_top0 => op_c2_tick TICK2;
    c2_tick_armed2_top1 => op_c2_tick C2 { top: 1, ..TICK2 };
    c2_tick_armed1 => op_c2_tick C2 { armed: [true, false], ..TICK2 };
    c2_retire_live2 => op_c2_retire LIVE2;
    c2_retire_live2_armed1 => op_c2_retire LIVE2_ARMED1;
    c2_retire_live2_armed2 => op_c2_retire LIVE2_ARMED2;
    c2_retire_live_dead => op_c2_retire LIVE_DEAD;
    c2_flush_live2 => op_c2_flush C2 { index: false, ..LIVE2 };
}

c2_observe_harnesses! {
    c2_obs_glue_live1 => op_c2_observe_glue LIVE1;
    c2_obs_glue_live_dead => op_c2_observe_glue LIVE_DEAD;
    c2_obs_glue_dead_live => op_c2_observe_glue DEAD_LIVE;
    c2_obs_glue_live2 => op_c2_observe_glue LIVE2_ARMED1;
}

/// A new capacity-2 filter satisfies the invariant.
#[kani::proof]
#[kani::unwind(5)]
#[kani::solver(minisat)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn c2_fresh_filter_inv() {
    let Some(t) = any_table() else { return };
    let f = Filter::with_capacity(t, 2);
    assert!(f.core.kani_inv::<2, 4>());
}
