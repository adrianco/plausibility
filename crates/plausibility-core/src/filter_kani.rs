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
//! - `Sketch::insert` by its contract (`sketch_insert_contract`).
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
use crate::config::SeriesEntry;
use crate::sketch::Sketch;

pub(crate) const CAP: usize = 2;
const SLOTS: usize = 4;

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
    pub(crate) fn kani_inv(&self) -> bool {
        let n = self.series.len();
        if self.capacity != CAP || n > CAP || self.index.len() != SLOTS || self.mask != SLOTS - 1 || self.timers.kani_pos_len() != CAP {
            return false;
        }
        // Series slots: retired ones hold nothing pending and are not armed;
        // stored flags use only defined bits.
        let mut live = 0usize;
        for k in 0..n {
            let sr = &self.series[k];
            if sr.held_flags & !flags::DEFINED != 0 || sr.run.flags & !flags::DEFINED != 0 {
                return false;
            }
            if sr.live {
                live += 1;
            } else if sr.pending != Pending::None || sr.held_suppressed != 0 || self.timers.scheduled(k as u32).is_some() {
                return false;
            }
        }
        if live != self.live || self.free_slots.len() != n - live {
            return false;
        }
        // Free list: exactly the retired slots, each once.
        for a in 0..self.free_slots.len() {
            let k = self.free_slots[a] as usize;
            if k >= n || self.series[k].live {
                return false;
            }
            for b in 0..a {
                if self.free_slots[b] as usize == k {
                    return false;
                }
            }
        }
        // Hash index: one entry per live slot, keyed by its id, reachable by
        // linear probing from its ideal slot.
        let ix = [self.index[0], self.index[1], self.index[2], self.index[3]];
        let mut occ = 0u32;
        let mut entries = 0usize;
        for (h, e) in ix.iter().enumerate() {
            if e[1] != 0 {
                occ |= 1 << h;
                entries += 1;
            }
        }
        for h in 0..SLOTS {
            let [key, v] = ix[h];
            if v == 0 {
                continue;
            }
            if v - 1 >= n as u64 {
                return false;
            }
            let sr = &self.series[(v - 1) as usize];
            if !sr.live || sr.id != key {
                return false;
            }
            for g in 0..h {
                if ix[g][1] != 0 && (ix[g][1] == v || ix[g][0] == key) {
                    return false;
                }
            }
            // Slots ideal, ideal+1, ..., h-1 (cyclically) are all occupied.
            let ideal = mix(key) as usize & (SLOTS - 1);
            let dist = (h + SLOTS - ideal) & (SLOTS - 1);
            let span = ((1u32 << dist) - 1) << ideal;
            let span = (span | (span >> SLOTS)) & ((1 << SLOTS) - 1);
            if span & !occ != 0 {
                return false;
            }
        }
        if entries != live {
            return false;
        }
        // Summary pool: pending summaries and the free list partition it.
        let m = self.summaries.len();
        let mut used = 0usize;
        for k in 0..n {
            let sr = &self.series[k];
            if sr.pending != Pending::Summary {
                continue;
            }
            used += 1;
            let s = sr.summary;
            if s as usize >= m || self.summaries[s as usize].flags & !flags::DEFINED != 0 {
                return false;
            }
            for j in 0..k {
                if self.series[j].pending == Pending::Summary && self.series[j].summary == s {
                    return false;
                }
            }
            for &fs in self.free_summaries.iter() {
                if fs == s {
                    return false;
                }
            }
        }
        if m > CAP || used + self.free_summaries.len() != m {
            return false;
        }
        for a in 0..self.free_summaries.len() {
            let fs = self.free_summaries[a];
            if fs as usize >= m {
                return false;
            }
            for b in 0..a {
                if self.free_summaries[b] == fs {
                    return false;
                }
            }
        }
        // Timer heap: well-formed; armed only for live series, keyed by their
        // id, at or before the true deadline, and not after a reported miss.
        if !self.timers.kani_ok(n) {
            return false;
        }
        for e in self.timers.kani_entries() {
            let sr = &self.series[e.idx as usize];
            if !sr.live || e.series != sr.id || e.deadline > sr.deadline_ns || sr.missing_reported {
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

    #[allow(dead_code)] // used only through `kani::stub`
    /// Stub for `fire_stale` in the observe harnesses: assume its verified
    /// postcondition (`tick_any_state`) instead of running it.
    fn kani_fire_stale_post<S: Sink + ?Sized>(&mut self, _t: &ThresholdTable, _out: &mut S) {
        kani::assume(self.kani_none_due());
    }
}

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

/// Arbitrary valid configuration (`None` if invalid).
pub(crate) fn any_config() -> SeriesConfig {
    SeriesConfig {
        kind: kani::any(),
        min: kani::any(),
        max: kani::any(),
        max_step: kani::any(),
        expected_interval_ns: kani::any(),
        stale_factor: kani::any(),
        infrequent_factor: kani::any(),
        lag_floor_ns: kani::any(),
        lag_factor: kani::any(),
        future_tolerance_ns: kani::any(),
        budget: kani::any(),
        window_ns: kani::any(),
        sample_keep: kani::any(),
        warmup: kani::any(),
    }
}

/// A valid table with symbolic default, one per-series entry and one class
/// entry (all configurations symbolic), symbolic cold-path settings,
/// `max_series`, global budget and version. Lengths are fixed at one entry
/// each so that the builder's sorts unroll concretely; under `lookup_any` /
/// `resolve_any` the default is still reachable for every series.
fn any_table() -> Option<Arc<ThresholdTable>> {
    let t = ThresholdTable::builder(kani::any())
        .default_config(any_config())
        .max_series(kani::any())
        .global_budget(kani::any())
        .cold_enabled(kani::any())
        .default_cold(kani::any(), kani::any())
        .series_entry(kani::any(), SeriesEntry { config: any_config(), cold_flags: kani::any(), cold_valid_until_ns: kani::any() })
        .class(kani::any(), any_config())
        .build()
        .ok()?;
    Some(Arc::new(t))
}

/// A filter in an arbitrary state satisfying `kani_inv`.
fn kani_any(table: Arc<ThresholdTable>) -> Filter {
    let mut f = Filter::with_capacity(table, CAP);
    f.rejected_tables = kani::any();
    let c = &mut f.core;
    c.now = kani::any();
    c.overflow_series = kani::any();
    c.gw_started = kani::any();
    c.gw_start = kani::any();
    c.gw_count = kani::any();
    let n: usize = kani::any();
    kani::assume(n <= CAP);
    for k in 0..CAP {
        if k < n {
            c.series.push(kani::any());
        }
    }
    c.live = kani::any();
    let nf: usize = kani::any();
    kani::assume(nf <= CAP);
    for k in 0..CAP {
        if k < nf {
            c.free_slots.push(kani::any());
        }
    }
    for h in 0..SLOTS {
        c.index[h] = [kani::any(), kani::any()];
    }
    let m: usize = kani::any();
    kani::assume(m <= CAP);
    for k in 0..CAP {
        if k < m {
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
    }
    let nfs: usize = kani::any();
    kani::assume(nfs <= CAP);
    for k in 0..CAP {
        if k < nfs {
            c.free_summaries.push(kani::any());
        }
    }
    // Timer heap built by `push` from symbolic keys: with at most two entries
    // and distinct series ids there are no key ties, so the heap layout is
    // determined by the keys and every valid heap is produced.
    for k in 0..CAP {
        if k < n && kani::any() {
            let id = c.series[k].id;
            c.timers.push(k as u32, id, kani::any());
        }
    }
    kani::assume(c.kani_inv());
    f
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

/// observe on an existing live series currently at `rung`.
fn observe_existing(rung: Rung) {
    let Some(t) = any_table() else { return };
    let mut f = kani_any(t);
    let j: usize = kani::any();
    kani::assume(j < f.core.series.len());
    let sr = f.core.series[j];
    kani::assume(sr.live && sr.rung == rung);
    f.observe(&any_sample(sr.id), &mut NullSink);
    assert!(f.core.kani_inv());
    kani::cover!(f.core.live == 2, "observe on an existing series with two live series");
}

#[kani::proof]
#[kani::unwind(5)]
#[kani::stub_verified(Sketch::insert)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
#[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
#[kani::stub(crate::config::ThresholdTable::resolve, crate::config::kani_stubs::resolve_any)]
#[kani::stub(Core::fire_stale, Core::kani_fire_stale_post)]
fn observe_existing_pass() {
    observe_existing(Rung::Pass);
}

#[kani::proof]
#[kani::unwind(5)]
#[kani::stub_verified(Sketch::insert)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
#[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
#[kani::stub(crate::config::ThresholdTable::resolve, crate::config::kani_stubs::resolve_any)]
#[kani::stub(Core::fire_stale, Core::kani_fire_stale_post)]
fn observe_existing_dedup() {
    observe_existing(Rung::Dedup);
}

#[kani::proof]
#[kani::unwind(5)]
#[kani::stub_verified(Sketch::insert)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
#[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
#[kani::stub(crate::config::ThresholdTable::resolve, crate::config::kani_stubs::resolve_any)]
#[kani::stub(Core::fire_stale, Core::kani_fire_stale_post)]
fn observe_existing_summarise() {
    observe_existing(Rung::Summarise);
}

#[kani::proof]
#[kani::unwind(5)]
#[kani::stub_verified(Sketch::insert)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
#[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
#[kani::stub(crate::config::ThresholdTable::resolve, crate::config::kani_stubs::resolve_any)]
#[kani::stub(Core::fire_stale, Core::kani_fire_stale_post)]
fn observe_existing_sample() {
    observe_existing(Rung::Sample);
}

/// observe on a series not in the table: creation (fresh or reused slot) or,
/// when the table is at its cap, the unchecked overflow path.
#[kani::proof]
#[kani::unwind(5)]
#[kani::stub_verified(Sketch::insert)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
#[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
#[kani::stub(crate::config::ThresholdTable::resolve, crate::config::kani_stubs::resolve_any)]
#[kani::stub(Core::fire_stale, Core::kani_fire_stale_post)]
fn observe_new_series() {
    let Some(t) = any_table() else { return };
    let mut f = kani_any(t);
    let id: u64 = kani::any();
    for k in 0..CAP {
        if k < f.core.series.len() && f.core.series[k].live {
            kani::assume(f.core.series[k].id != id);
        }
    }
    let before = f.core.live;
    f.observe(&any_sample(id), &mut NullSink);
    assert!(f.core.kani_inv());
    kani::cover!(f.core.live == before + 1 && f.core.series.len() == before + 1, "new series appended");
    kani::cover!(f.core.live == before + 1 && f.core.series.len() == 2 && before == 1, "retired slot reused");
    kani::cover!(f.core.live == before && f.core.overflow_series > 0, "series cap reached");
}

/// tick (the staleness sweep that also starts every observe) from any state:
/// preserves the invariant and leaves no armed timer due.
#[kani::proof]
#[kani::unwind(5)]
#[kani::stub_verified(Sketch::insert)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
#[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
fn tick_any_state() {
    let Some(t) = any_table() else { return };
    let mut f = kani_any(t);
    f.tick(kani::any(), &mut NullSink);
    assert!(f.core.kani_inv());
    assert!(f.core.kani_none_due());
    kani::cover!(f.core.series.len() == 2 && f.core.timers.len() == 0 && f.core.series[0].missing_reported && f.core.series[1].missing_reported, "two series fire");
}

/// The generated states are not vacuous: each shape below is reachable.
#[kani::proof]
#[kani::unwind(5)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn kani_any_shapes() {
    let Some(t) = any_table() else { return };
    let f = kani_any(t);
    let c = &f.core;
    let collide = c.live == 2 && (c.series[0].id & 3) == (c.series[1].id & 3);
    kani::cover!(collide, "two live series with the same ideal index slot");
    kani::cover!(collide && c.index[3][1] != 0 && c.index[0][1] != 0 && (c.index[0][0] & 3) == 3, "probe chain wraps around");
    kani::cover!(c.live == 1 && c.series.len() == 2 && c.free_slots[0] == 0, "slot 0 retired, slot 1 live");
    kani::cover!(c.series.len() == 2 && c.live == 0, "both slots retired");
    kani::cover!(c.summaries.len() == 2 && c.free_summaries.len() == 1 && c.free_summaries[0] == 0, "summary in slot 1, slot 0 free");
    kani::cover!(c.timers.len() == 2, "two armed timers");
    kani::cover!(c.timers.len() == 1 && c.timers.kani_entries()[0].deadline < c.series[c.timers.kani_entries()[0].idx as usize].deadline_ns, "lazily scheduled timer");
}

/// flush from any state: preserves the invariant and leaves nothing pending.
#[kani::proof]
#[kani::unwind(5)]
#[kani::stub_verified(Sketch::insert)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
#[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
fn flush_any_state() {
    let Some(t) = any_table() else { return };
    let mut f = kani_any(t);
    f.flush(&mut NullSink);
    assert!(f.core.kani_inv());
    for sr in f.core.series.iter() {
        assert!(sr.pending == Pending::None && sr.held_suppressed == 0);
    }
}

/// retire of an existing or unknown series from any state.
#[kani::proof]
#[kani::unwind(5)]
#[kani::stub_verified(Sketch::insert)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
#[kani::stub(crate::config::ThresholdTable::lookup, crate::config::kani_stubs::lookup_any)]
fn retire_any_state() {
    let Some(t) = any_table() else { return };
    let mut f = kani_any(t);
    let before = f.core.live;
    f.retire(kani::any(), &mut NullSink);
    assert!(f.core.kani_inv());
    assert!(f.core.live <= before);
}

/// publish leaves `Core` untouched, so it preserves the invariant trivially;
/// this checks the version rule from any state.
#[kani::proof]
#[kani::unwind(5)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn publish_any_table() {
    let Some(t) = any_table() else { return };
    let v0 = t.version();
    let mut f = kani_any(t);
    let Some(t2) = any_table() else { return };
    let v1 = t2.version();
    let r = f.publish(t2);
    assert_eq!(r.is_ok(), v1 > v0);
    assert_eq!(f.table().version(), if v1 > v0 { v1 } else { v0 });
    assert!(f.core.kani_inv());
}

/// The initial state satisfies the invariant (base case of the induction).
#[kani::proof]
#[kani::unwind(5)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn fresh_filter_inv() {
    let Some(t) = any_table() else { return };
    let f = Filter::with_capacity(t, CAP);
    assert!(f.core.kani_inv());
}

/// Temporary: cost of the generator plus one invariant check.
#[kani::proof]
#[kani::unwind(5)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn zz_inv_only() {
    let Some(t) = any_table() else { return };
    let f = kani_any(t);
    assert!(f.core.kani_inv());
}

#[kani::proof]
#[kani::unwind(5)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn zz_table_only() {
    let Some(t) = any_table() else { return };
    assert!(t.max_series() > 0);
}

#[kani::proof]
#[kani::unwind(5)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn zz_state_only() {
    let f = kani_any(Arc::new(ThresholdTable::default()));
    assert!(f.core.kani_inv());
}
