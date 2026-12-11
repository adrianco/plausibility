//! Whole-filter Kani harnesses (ADR 9, acceptance criterion 35): `observe`,
//! `tick`, `flush` and `retire` cannot panic, overflow or index out of bounds.
//!
//! # Method: induction over a checked invariant, composed by stubs
//!
//! `Core::kani_inv` is a predicate over the whole filter state (series table,
//! hash index, free lists, summary pool, timer heap). Each harness:
//!
//! 1. builds a state with every field symbolic and *assumes* `kani_inv`
//!    (`kani_any`), so it ranges over every state of that shape satisfying
//!    the invariant, not only states some construction sequence reaches;
//! 2. runs one operation with symbolic input; Kani checks every panic,
//!    arithmetic overflow, out-of-bounds index and `debug_assert` on the way,
//!    and `NullSink` checks every emitted verdict is well-formed;
//! 3. *asserts* `kani_inv` (and the operation's postcondition) afterwards.
//!
//! The same predicate is assumed and asserted, and `fresh_filter_inv` shows a
//! new filter satisfies it, so by induction no sequence of `observe`, `tick`,
//! `flush`, `retire` and `publish` (which leaves `Core` untouched) panics.
//!
//! `observe` is `now = max(now, arrival); fire_stale; <rest>`. `fire_stale`
//! is exactly `tick`'s body, so `tick_any_state` proves it from every
//! invariant state, establishing `kani_inv` and "no armed timer is due"
//! (`kani_none_due`). The observe harnesses stub `fire_stale` by
//! `kani_fire_stale_post`, which assumes that postcondition: the rest of
//! `observe` is then verified from every invariant state with nothing due,
//! a superset of the states `fire_stale` can produce. This split, plus the
//! component stubs below, is what brings each harness under 10 minutes.
//!
//! Component stubs (each verified separately in `kani_proofs.rs`):
//! - `Sketch::insert` by a no-op. The filter never reads a sketch: it
//!   creates `Sketch::new()` (valid), passes it to `insert` and copies it
//!   into a `Summary` record; no branch, index or arithmetic depends on its
//!   contents. `sketch_insert_valid` proves `insert` cannot panic and
//!   keeps a valid sketch valid, for every valid sketch and every value, so
//!   by induction every real call meets its precondition and cannot panic.
//!   (Using the contract itself as the stub havocs a 384-byte sketch at a
//!   symbolic offset in the summary pool, which alone took CBMC past 8 GB.)
//! - `config::mix` by the identity: index code uses keys only through
//!   equality, `hash & mask` and key order; symbolic keys under the identity
//!   still reach every combination of these (justified at `mix_identity`).
//!   `mix_total` proves `mix` itself cannot panic.
//! - `ThresholdTable::lookup` / `resolve` by "any entry of the table"
//!   (`lookup_any`, `resolve_any`); `lookup_resolve_total` proves the real
//!   functions never panic and return one of those entries.
//! - `<[u32]>::sort_unstable_by_key` in `flush` by an insertion sort with the
//!   same key function (`sort_by_key_small`, selected by `cfg(kani)` at the
//!   call site). The real sort is the standard
//!   library's; only its symbolic unrolling was intractable. The key
//!   closure (which indexes `series`) is still executed on every element.
//!
//! # Input space covered
//!
//! - Filter capacity `CAP = 2` series, hence 4 index slots. Every invariant
//!   state of that size: 0 to 2 series slots, each live or retired, any
//!   order of the free list, any valid hash-index layout (including
//!   collisions and wrap-around), 0 to 2 summary-pool slots with any free
//!   list, any timer heap whose keys are at or below the true deadlines.
//!   Every per-series field (counts, timestamps, EWMAs, window counters,
//!   `sample_counter`, `held_suppressed`, run and summary accumulators,
//!   rung, pending kind, floats including NaN and infinities) is arbitrary.
//! - Tables: any valid default configuration, one per-series entry and one
//!   class entry with any valid configurations and cold-path settings, any
//!   `max_series` (including below the capacity), global budget, version.
//! - Samples: every field arbitrary (`i64`/`u64` extremes, NaN, infinities,
//!   decreasing arrival, future events, `start_ns`, `seq`, `class`).
//! - `observe` is split by the sampled series: existing series at each of
//!   the four rungs (`observe_existing_{pass,dedup,summarise,sample}`) and a
//!   series not in the table (`observe_new_series`: creation, slot reuse and
//!   the cap/overflow path). Together these cover every sample.
//!
//! # Not covered
//!
//! - Capacities above 2. The code has no capacity-dependent arithmetic
//!   beyond index masks and `Vec` bounds checked here; the argument that 2
//!   suffices (every operation touches one series plus heap/index neighbours)
//!   is informal. The timer heap alone is verified at 3 (`timer_heap_symbolic`).
//! - Summary sketches in generated states are empty. A sketch is only
//!   passed to `Sketch::insert` (contract: any valid sketch in, valid sketch
//!   out) or copied into a record, so its contents cannot cause a panic.
//! - The standard library sort and `Vec` growth (pushes stay within the
//!   capacity reserved at construction but are not checked to avoid
//!   reallocation; that is a performance property, not a safety one).
//! - `sync` (an atomic load then `publish`) and `Shared` concurrency (loom).
//! - Functional correctness: these harnesses prove absence of panics and
//!   preservation of the invariant; behaviour is checked against Lean by
//!   `difftest`.

use super::*;
use crate::sketch::Sketch;
use crate::timer::NO_POS;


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
        let mut he = [crate::timer::Entry { deadline: 0, series: 0, idx: 0 }; C];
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
                } else if sr.pending != Pending::None || sr.held_suppressed != 0 || pos[k] != NO_POS {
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
                if k > 0 && (e.deadline, e.series) < (he[(k - 1) / 2].deadline, he[(k - 1) / 2].series) {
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

    /// Precondition shared by the observe phases: `i` is a live slot of an
    /// invariant state and `arrival` is the current time.
    fn kani_phase_pre(&self, i: usize, arrival: i64) {
        assert!(i < self.series.len() && self.series[i].live);
        assert!(arrival == self.now);
        assert!(self.kani_inv::<1, 2>());
    }

    #[allow(dead_code)] // used only through `kani::stub`
    fn kani_window_step_pre<S: Sink + ?Sized>(&mut self, i: usize, _t: &ThresholdTable, _e: &crate::config::SeriesEntry, _c: &SeriesConfig, arrival: i64, _out: &mut S) -> u32 {
        self.kani_phase_pre(i, arrival);
        let wc: u32 = kani::any();
        kani::assume(wc >= 1);
        wc
    }

    #[allow(dead_code)] // used only through `kani::stub`
    #[allow(clippy::too_many_arguments)]
    fn kani_check_update_pre(&mut self, i: usize, _t: &ThresholdTable, _s: &Sample, _c: &SeriesConfig, arrival: i64, _lag: i64, _wc: u32) -> (u16, u32) {
        self.kani_phase_pre(i, arrival);
        let f: u16 = kani::any();
        kani::assume(f & !flags::DEFINED == 0);
        (f, kani::any())
    }

    #[allow(dead_code)] // used only through `kani::stub`
    #[allow(clippy::too_many_arguments)]
    fn kani_ladder_pre<S: Sink + ?Sized>(&mut self, i: usize, _t: &ThresholdTable, _e: &crate::config::SeriesEntry, _c: &SeriesConfig, _s: &Sample, f: u16, _lms: u32, arrival: i64, now: i64, _out: &mut S) {
        self.kani_phase_pre(i, arrival);
        assert!(now == arrival && f & !flags::DEFINED == 0);
    }

    #[allow(dead_code)] // used only through `kani::stub`
    /// Stub for `fire_stale` in the observe harnesses: assume its verified
    /// postcondition (`tick_any_state`) instead of running it.
    fn kani_fire_stale_post<S: Sink + ?Sized>(&mut self, _t: &ThresholdTable, _out: &mut S) {
        kani::assume(self.kani_none_due());
    }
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
    let wc = f.core.window_step(0, &t, entry, cfg, arrival, &mut NullSink);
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
    let (fl, _lms) = f.core.check_update(0, &t, &s, cfg, arrival, kani::any(), kani::any());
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
    f.core.ladder(0, &t, entry, cfg, &s, fl, kani::any(), now, now, &mut NullSink);
    assert!(f.core.kani_inv::<1, 2>());
}

/// The glue of observe (time, lookup, find-or-create, the overflow path)
/// with the three phases replaced by stubs that assert their preconditions
/// (`kani_*_pre`) and `fire_stale` by its postcondition. Any series id:
/// existing, new, or rejected at the cap.
fn op_observe_glue(sh: C1) {
    let Some(mut f) = c1_state(sh) else { return };
    let id: u64 = if kani::any() && sh.series == 2 { f.core.series[0].id } else { kani::any() };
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
        #[kani::stub(Core::fire_stale, Core::kani_fire_stale_post)]
        #[kani::stub(Core::window_step, Core::kani_window_step_pre)]
        #[kani::stub(Core::check_update, Core::kani_check_update_pre)]
        #[kani::stub(Core::ladder, Core::kani_ladder_pre)]
        fn $name() {
            $op($shape);
        }
    )* };
}

const EMPTY: C1 = C1 { series: 0, pool: (0, 0), armed: false };
const EMPTY_SFREE: C1 = C1 { series: 0, pool: (1, 1), armed: false };
const DEAD: C1 = C1 { series: 1, pool: (0, 0), armed: false };
const DEAD_SFREE: C1 = C1 { series: 1, pool: (1, 1), armed: false };
const LIVE: C1 = C1 { series: 2, pool: (0, 0), armed: false };
const LIVE_ARMED: C1 = C1 { series: 2, pool: (0, 0), armed: true };
const LIVE_SFREE: C1 = C1 { series: 2, pool: (1, 1), armed: false };
const LIVE_SFREE_ARMED: C1 = C1 { series: 2, pool: (1, 1), armed: true };
const LIVE_SUM: C1 = C1 { series: 2, pool: (1, 0), armed: false };
const LIVE_SUM_ARMED: C1 = C1 { series: 2, pool: (1, 0), armed: true };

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
