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
/// replaced by the identity in the whole-filter harnesses.)
#[kani::proof]
fn mix_total() {
    let _ = crate::config::mix(kani::any());
}

/// Real `lookup` and `resolve` on a table with up to two per-series entries
/// and two classes (symbolic ids, classes and configurations, real `mix`):
/// they never panic and return an entry of the table, which is what the
/// stubs `lookup_any` / `resolve_any` allow (they return any entry with
/// cold flags in `COLD_MASK`, and any configuration passing validation).
#[kani::proof]
#[kani::unwind(5)]
fn lookup_resolve_total() {
    let mut b = ThresholdTable::builder(1);
    let ne: u8 = kani::any();
    let nc: u8 = kani::any();
    for k in 0..2u8 {
        if k < ne {
            b = b.series(kani::any(), SeriesConfig { budget: kani::any(), ..SeriesConfig::default() });
        }
        if k < nc {
            b = b.class(kani::any(), SeriesConfig { budget: kani::any(), ..SeriesConfig::default() });
        }
    }
    let Ok(t) = b.build() else { return };
    let id: u64 = kani::any();
    let class: u32 = kani::any();
    let e = t.lookup(id);
    let c = t.resolve(id, class);
    let in_entries = |p: &SeriesEntry| core::ptr::eq(p, t.default_entry()) || t.kani_entries().iter().any(|x| core::ptr::eq(&x.1, p));
    assert!(in_entries(e));
    assert!(
        core::ptr::eq(c, &t.default_entry().config)
            || t.kani_entries().iter().any(|x| core::ptr::eq(&x.1.config, c))
            || t.kani_classes().iter().any(|x| core::ptr::eq(&x.1, c))
    );
    assert_eq!(e.cold_flags & !flags::COLD_MASK, 0);
    let _ = (lookup_any, resolve_any);
}

/// `Sketch::insert` cannot panic and keeps a valid sketch valid, for every
/// valid sketch (any bins, counts and counters) and every value. (Formerly a
/// function contract; the whole-filter harnesses now stub `insert` by a
/// no-op, which Kani does not allow on a function that has a contract.)
#[kani::proof]
#[kani::unwind(66)]
fn sketch_insert_valid() {
    let mut s: Sketch = kani::any();
    kani::assume(s.is_valid());
    s.insert(kani::any());
    assert!(s.is_valid());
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
