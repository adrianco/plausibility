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
/// past a colliding entry is checked on the builder's output form instead
/// (`lookup_resolve_direct`).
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

/// Real `lookup` and `resolve` on a table with `N` per-series entries and
/// `N` classes as the builder leaves it (`kani_stubs::table_with`: sorted,
/// deduplicated, validated, indexed by the real `build_index`), with `mix`
/// replaced by the identity (`mix_identity`: the index uses a key only
/// through `mix(key) & mask`, and the identity reaches every ideal slot, so
/// every probe chain, collision and wrap-around of the index is explored).
/// Functional: `lookup(id)` is the entry with key `id` if there is one, else
/// the default; `resolve(id, class)` is that entry's configuration, else the
/// class entry for `class`, else the default configuration.
fn lookup_resolve_direct<const N: usize>() {
    let t = crate::config::kani_stubs::table_with::<N>();
    let id: u64 = kani::any();
    let class: u32 = kani::any();
    let e = t.lookup(id);
    let c = t.resolve(id, class);
    let es = t.kani_entries();
    let cs = t.kani_classes();
    let mut hit = None;
    let mut chit = None;
    for k in 0..N {
        if es[k].0 == id {
            hit = Some(k);
        }
        if cs[k].0 == class {
            chit = Some(k);
        }
    }
    match hit {
        Some(k) => {
            assert!(core::ptr::eq(e, &es[k].1));
            assert!(core::ptr::eq(c, &es[k].1.config));
        }
        None => {
            assert!(core::ptr::eq(e, t.default_entry()));
            match chit {
                Some(k) => assert!(core::ptr::eq(c, &cs[k].1)),
                None => assert!(core::ptr::eq(c, &t.default_entry().config)),
            }
        }
    }
    assert_eq!(e.cold_flags & !flags::COLD_MASK, 0);
    if N >= 2 {
        // The probe for the second key passes the first (same ideal slot),
        // also from the last slot round to slot 0.
        let mask = (N * 2).next_power_of_two() as u64 - 1;
        let collide = es[0].0 & mask == es[1].0 & mask;
        kani::cover!(collide && hit == Some(1), "probe past a collision");
        kani::cover!(
            collide && hit == Some(1) && es[1].0 & mask == mask,
            "probe wraps around"
        );
        kani::cover!(hit.is_none() && chit == Some(1), "class entry");
    }
}

#[kani::proof]
#[kani::unwind(9)]
#[kani::solver(minisat)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn lookup_resolve_direct_2() {
    lookup_resolve_direct::<2>();
}

#[kani::proof]
#[kani::unwind(9)]
#[kani::solver(minisat)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn lookup_resolve_direct_3() {
    lookup_resolve_direct::<3>();
}

/// Real `rep` on a cluster structure of `N` entries as the builder leaves
/// it (`kani_stubs::table_with_reps`: symbolic distinct members, symbolic
/// smaller representatives, index by the real `build_index`), any query id,
/// `mix` the identity (every ideal slot, collision and wrap-around of the
/// representative index): never panics; `rep(id)` is the representative
/// stored for `id` if `id` is a member, else `id`; so it is `id` or a
/// smaller id.
fn rep_lookup_direct<const N: usize>() {
    let t = crate::config::kani_stubs::table_with_reps::<N>();
    let id: u64 = kani::any();
    let r = t.rep(id);
    let mut want = id;
    for &(m, rr) in t.kani_reps() {
        if m == id {
            want = rr;
        }
    }
    assert_eq!(r, want);
    assert!(r <= id);
    if N >= 2 {
        let reps = t.kani_reps();
        let mask = (N * 2).next_power_of_two() as u64 - 1;
        kani::cover!(
            reps[0].0 & mask == reps[1].0 & mask && id == reps[1].0,
            "probe past a collision"
        );
    }
}

#[kani::proof]
#[kani::unwind(9)]
#[kani::solver(minisat)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn rep_lookup_direct_0() {
    rep_lookup_direct::<0>();
}

#[kani::proof]
#[kani::unwind(9)]
#[kani::solver(minisat)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn rep_lookup_direct_1() {
    rep_lookup_direct::<1>();
}

#[kani::proof]
#[kani::unwind(9)]
#[kani::solver(minisat)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn rep_lookup_direct_2() {
    rep_lookup_direct::<2>();
}

#[kani::proof]
#[kani::unwind(9)]
#[kani::solver(minisat)]
#[kani::stub(crate::config::mix, crate::config::kani_stubs::mix_identity)]
fn rep_lookup_direct_3() {
    rep_lookup_direct::<3>();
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
