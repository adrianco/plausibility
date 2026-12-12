//! Component Kani harnesses (ADR 9). The whole-filter harnesses for
//! `observe`, `tick`, `flush`, `retire` and `publish` are in
//! `filter_kani.rs`, which explains the method and coverage; they stub the
//! components verified here.
//!
//! Run from the crate directory: `./kani.sh all`, or
//! `./kani.sh -Z function-contracts -Z stubbing --harness <name>`.

use crate::config::kani_stubs::{lookup_any, resolve_any};
use crate::*;

/// `mix` (splitmix64) is straight-line wrapping arithmetic: total. (It is
/// replaced by a constant in the whole-filter harnesses.)
#[kani::proof]
fn mix_total() {
    let _ = crate::config::mix(kani::any());
}

/// Real `lookup` and `resolve` on a table with `n` per-series entries and
/// `n` classes (symbolic ids, classes and budgets, real `mix`): they never
/// panic and return an entry of the table (every one validated by the
/// builder), which is what the stubs `lookup_any` / `resolve_any` allow
/// (any entry with cold flags in `COLD_MASK`, any valid configuration).
/// The counts are fixed per harness so that the builder's sort and dedup
/// unroll over concrete lengths. With two entries the builder's sort
/// (byte-chunk swaps of entries) exceeds the 8 GB memory cap, so probing
/// past a colliding entry is not model-checked here.
fn lookup_resolve(n: u8) {
    let mut b = ThresholdTable::builder(1);
    for _ in 0..n {
        b = b.series(
            kani::any(),
            SeriesConfig {
                budget: kani::any(),
                ..SeriesConfig::default()
            },
        );
        b = b.class(
            kani::any(),
            SeriesConfig {
                budget: kani::any(),
                ..SeriesConfig::default()
            },
        );
    }
    let Ok(t) = b.build() else { return };
    let id: u64 = kani::any();
    let class: u32 = kani::any();
    let e = t.lookup(id);
    let c = t.resolve(id, class);
    assert!(
        core::ptr::eq(e, t.default_entry())
            || t.kani_entries().iter().any(|x| core::ptr::eq(&x.1, e))
    );
    assert!(
        core::ptr::eq(c, &t.default_entry().config)
            || t.kani_entries()
                .iter()
                .any(|x| core::ptr::eq(&x.1.config, c))
            || t.kani_classes().iter().any(|x| core::ptr::eq(&x.1, c))
    );
    assert_eq!(e.cold_flags & !flags::COLD_MASK, 0);
    let _ = (lookup_any, resolve_any);
}

#[kani::proof]
#[kani::unwind(5)]
#[kani::solver(minisat)]
fn lookup_resolve_0() {
    lookup_resolve(0);
}

#[kani::proof]
#[kani::unwind(5)]
#[kani::solver(minisat)]
fn lookup_resolve_1() {
    lookup_resolve(1);
}

/// `Sketch::insert` cannot panic, and keeps `len <= 64`, for every sketch
/// with `len <= 64` (any bins and counters, sorted or not: no index in
/// `insert` depends on the order) and every value. This is what the
/// whole-filter harnesses rely on when they stub `insert` by a no-op.
/// (Formerly a function contract also preserving sortedness; that version,
/// over 64 symbolic bins, did not finish within 10 minutes. Sketch contents,
/// bins included, are compared with the Lean model by `difftest`.)
#[kani::proof]
#[kani::unwind(66)]
#[kani::solver(minisat)]
fn sketch_insert_total() {
    let mut s: Sketch = kani::any();
    kani::assume(s.len() <= sketch::MAX_BINS);
    s.insert(kani::any());
    assert!(s.len() <= sketch::MAX_BINS);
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
