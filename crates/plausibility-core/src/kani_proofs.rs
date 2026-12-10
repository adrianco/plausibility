//! Kani proof harnesses (ADR 9): `observe`, `tick`, `flush` and `publish`
//! cannot panic, overflow or index out of bounds.
//!
//! Method: an inductive argument over a structural invariant rather than
//! long call sequences (which CBMC cannot unwind in reasonable time).
//! `Filter::kani_any` builds an arbitrary filter state satisfying the
//! invariant (`Filter::kani_check_invariant`): up to `CAP` series with every
//! per-series field symbolic, a consistent timer heap with keys at or below
//! the true deadlines, and valid summary slots. Each harness runs one
//! operation with symbolic input from such a state and checks that it does
//! not panic and that the invariant still holds. A fresh filter satisfies the
//! invariant (`fresh_filter_satisfies_invariant`), so by induction no sequence
//! of operations panics. `Sketch::insert` is verified against its contract
//! (`sketch_insert_contract`) and replaced by that contract elsewhere.
//!
//! Run from the crate directory:
//! `cargo kani -Z function-contracts -Z stubbing --harness <name>` (or no `--harness` for all).

use crate::*;

/// Series-table capacity used by the harnesses.
const CAP: usize = 2;

struct NullSink {
    records: u32,
}

impl Sink for NullSink {
    fn emit(&mut self, r: &Record) {
        // Records are well-formed: reserved flag bits zero, confidence consistent.
        let v = r.verdict();
        assert_eq!(v.flags & !flags::DEFINED, 0);
        assert_eq!(v.confidence, confidence(v.flags));
        self.records = self.records.saturating_add(1);
    }
}

fn any_sample(ids: &[u64]) -> Sample {
    // Either an existing series id or a fresh symbolic one.
    let pick: u8 = kani::any();
    let series = if (pick as usize) < ids.len() { ids[pick as usize] } else { kani::any() };
    Sample { series, event_ns: kani::any(), arrival_ns: kani::any(), seq: kani::any(), value: kani::any(), start_ns: kani::any(), class: kani::any() }
}

fn any_config() -> SeriesConfig {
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

/// A valid table with a symbolic (or default) configuration, cold-path
/// settings and version; `None` if the symbolic configuration is invalid.
fn any_table(symbolic_config: bool) -> Option<Arc<ThresholdTable>> {
    let cfg = if symbolic_config { any_config() } else { SeriesConfig::default() };
    let t = ThresholdTable::builder(kani::any())
        .default_config(cfg)
        .max_series(kani::any())
        .global_budget(kani::any())
        .cold_enabled(kani::any())
        .default_cold(kani::any(), kani::any())
        .build()
        .ok()?;
    Some(Arc::new(t))
}

fn ids(f: &Filter) -> [u64; CAP] {
    let mut out = [0u64; CAP];
    for (k, o) in out.iter_mut().enumerate() {
        *o = f.kani_series_id(k).unwrap_or(0);
    }
    out
}

fn observe_case(rung: Option<Rung>, symbolic_config: bool) {
    let Some(t) = any_table(symbolic_config) else { return };
    let mut f = Filter::kani_any(t, CAP, rung);
    let known = ids(&f);
    let n = f.stats().series_count;
    let s = any_sample(&known[..n]);
    let mut sink = NullSink { records: 0 };
    f.observe(&s, &mut sink);
    f.kani_check_invariant();
}

/// observe from any state, all series at the pass rung (default config).
#[kani::proof]
#[kani::stub_verified(Sketch::insert)]
#[kani::unwind(4)]
fn observe_pass_rung() {
    observe_case(Some(Rung::Pass), false);
}

/// observe from any state, all series at the dedup rung.
#[kani::proof]
#[kani::stub_verified(Sketch::insert)]
#[kani::unwind(4)]
fn observe_dedup_rung() {
    observe_case(Some(Rung::Dedup), false);
}

/// observe from any state, all series at the summarise rung.
#[kani::proof]
#[kani::stub_verified(Sketch::insert)]
#[kani::unwind(4)]
fn observe_summarise_rung() {
    observe_case(Some(Rung::Summarise), false);
}

/// observe from any state, all series at the sample rung.
#[kani::proof]
#[kani::stub_verified(Sketch::insert)]
#[kani::unwind(4)]
fn observe_sample_rung() {
    observe_case(Some(Rung::Sample), false);
}

/// observe from any state and any rung with an arbitrary valid configuration.
#[kani::proof]
#[kani::stub_verified(Sketch::insert)]
#[kani::unwind(4)]
fn observe_any_config() {
    observe_case(None, true);
}

/// tick from any state with an arbitrary valid configuration.
#[kani::proof]
#[kani::stub_verified(Sketch::insert)]
#[kani::unwind(4)]
fn tick_any_state() {
    let Some(t) = any_table(true) else { return };
    let mut f = Filter::kani_any(t, CAP, None);
    let mut sink = NullSink { records: 0 };
    f.tick(kani::any(), &mut sink);
    f.kani_check_invariant();
}

/// flush from any state with an arbitrary valid configuration.
#[kani::proof]
#[kani::stub_verified(Sketch::insert)]
#[kani::unwind(4)]
fn flush_any_state() {
    let Some(t) = any_table(true) else { return };
    let mut f = Filter::kani_any(t, CAP, None);
    let mut sink = NullSink { records: 0 };
    f.flush(&mut sink);
    f.kani_check_invariant();
    // flush leaves nothing pending.
    let mut again = NullSink { records: 0 };
    f.flush(&mut again);
    assert_eq!(again.records, 0);
}

/// publish of any valid table from any state; accepted iff the version increases.
#[kani::proof]
#[kani::unwind(4)]
fn publish_any_table() {
    let Some(t) = any_table(true) else { return };
    let v0 = t.version();
    let mut f = Filter::kani_any(t, CAP, None);
    let Some(t2) = any_table(true) else { return };
    let v1 = t2.version();
    let r = f.publish(t2);
    assert_eq!(r.is_ok(), v1 > v0);
    assert_eq!(f.table().version(), if v1 > v0 { v1 } else { v0 });
    f.kani_check_invariant();
}

/// retire of an existing or unknown series from any state.
#[kani::proof]
#[kani::stub_verified(Sketch::insert)]
#[kani::unwind(4)]
fn retire_any_state() {
    let Some(t) = any_table(false) else { return };
    let mut f = Filter::kani_any(t, CAP, None);
    let known = ids(&f);
    let n = f.stats().series_count;
    let before = n;
    let pick: u8 = kani::any();
    let id = if (pick as usize) < CAP { known[pick as usize] } else { kani::any() };
    let mut sink = NullSink { records: 0 };
    f.retire(id, &mut sink);
    f.kani_check_invariant();
    assert!(f.stats().series_count <= before);
}

/// The initial state satisfies the invariant (base case of the induction).
#[kani::proof]
#[kani::unwind(4)]
fn fresh_filter_satisfies_invariant() {
    let Some(t) = any_table(true) else { return };
    let f = Filter::with_capacity(t, CAP);
    f.kani_check_invariant();
}

/// Sketch::insert meets its contract for every valid sketch and value.
#[kani::proof_for_contract(Sketch::insert)]
#[kani::unwind(66)]
fn sketch_insert_contract() {
    let mut s: Sketch = kani::any();
    kani::assume(s.is_valid());
    s.insert(kani::any());
}

/// Sketch insertion into a full sketch keeps the count exact.
#[kani::proof]
#[kani::unwind(70)]
fn sketch_insert_full() {
    let mut s = Sketch::new();
    for k in 0..64u64 {
        s.insert(f64::from_bits((1000 + 2 * k) << 52));
    }
    let v: f64 = kani::any();
    s.insert(v);
    assert_eq!(s.total(), 65);
    assert_eq!(s.len(), 64);
    assert!(s.is_valid());
}

/// Timer heap: symbolic pushes, decreases, re-keys and pops on a 3-entry
/// heap never index out of bounds and pop in `(deadline, series)` order.
#[kani::proof]
#[kani::unwind(5)]
fn timer_heap_symbolic() {
    use crate::timer::TimerHeap;
    let mut h = TimerHeap::with_capacity(3);
    for i in 0..3u32 {
        h.push(i, kani::any(), kani::any());
    }
    let j: u32 = kani::any();
    kani::assume(j < 3);
    let d: i64 = kani::any();
    if let Some(cur) = h.scheduled(j) {
        if d < cur {
            h.decrease(j, d);
        }
    }
    h.kani_check(3);
    let top = *h.peek().unwrap();
    let later: i64 = kani::any();
    kani::assume(later >= top.deadline);
    h.rekey_top(later);
    h.kani_check(3);
    let a = h.pop().unwrap();
    let b = h.pop().unwrap();
    let c = h.pop().unwrap();
    assert!((a.deadline, a.series) <= (b.deadline, b.series));
    assert!((b.deadline, b.series) <= (c.deadline, c.series));
    assert!(h.pop().is_none());
}

/// Verdict wire format round-trips for every valid verdict.
#[kani::proof]
fn verdict_round_trip() {
    let b: [u8; 16] = kani::any();
    if let Ok(v) = Verdict::from_bytes(&b) {
        assert_eq!(v.to_bytes(), b);
    }
    let f: u16 = kani::any();
    assert!(f & 0x0fff != 0 || confidence(f) == 255);
}
