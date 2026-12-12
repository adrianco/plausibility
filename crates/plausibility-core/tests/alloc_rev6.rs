//! Zero allocations per sample for the revision 6 paths (ACCEPTANCE.md C.11):
//! counter epochs (`start_ns` resets and stale epochs), configuration classes,
//! and `retire` with the series re-created afterwards (pod churn). A separate
//! test binary from `alloc.rs` so the counting allocator sees only this test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};

use plausibility_core::*;

struct Counting;
static ALLOCS: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(p, l, n) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

const MS: i64 = 1_000_000;
const SERIES: u64 = 4_000;

/// One round per series: counters (every 4th series) restart their epoch every
/// 9 rounds and occasionally replay a sample from the previous epoch; a tenth
/// of the series use class 7; every 5th round retires 2% of the series, which
/// come back in the next round as new state.
fn traffic(f: &mut Filter, sink: &mut CountingSink, rounds: u64, t0: i64, r0: u64) -> i64 {
    let mut t = t0;
    let mut x = 0x0bad_cafe_f00d_d00du64;
    for r in r0..r0 + rounds {
        for s in 0..SERIES {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            t += 10_000; // 10 µs apart
            let counter = s % 4 == 0;
            let epoch = (2 + (r / 9) as i64) * 1_000_000 * MS;
            let (value, start_ns) = if counter {
                let v = ((r % 9) * 10 + x % 10) as f64;
                if x.is_multiple_of(41) {
                    (v + 1e3, epoch - 1_000_000 * MS)
                } else {
                    (v, epoch)
                }
            } else {
                (((x >> 8) % 100) as f64, 0)
            };
            let class = if s % 10 == 3 { 7 } else { 0 };
            let sample = Sample {
                series: s,
                event_ns: t,
                arrival_ns: t,
                seq: r + 1,
                value,
                start_ns,
                class,
            };
            f.observe(&sample, sink);
        }
        if r % 5 == 4 {
            for s in (0..SERIES).step_by(50) {
                f.retire(s, sink);
            }
        }
        if r % 7 == 3 {
            f.tick(t + 300 * MS, sink);
            t += 300 * MS;
        }
    }
    t
}

#[test]
fn zero_allocations_with_epochs_classes_and_retire() {
    let cfg = SeriesConfig {
        expected_interval_ns: 50 * MS,
        budget: 4,
        window_ns: 100 * MS,
        ..SeriesConfig::default()
    };
    let counter = SeriesConfig {
        kind: Kind::Counter,
        ..cfg
    };
    let mut b = ThresholdTable::builder(1)
        .default_config(cfg)
        .class(
            7,
            SeriesConfig {
                expected_interval_ns: 20 * MS,
                ..cfg
            },
        )
        .max_series(SERIES as usize + 64);
    for s in (0..SERIES).step_by(4) {
        b = b.series(s, counter);
    }
    let table = std::sync::Arc::new(b.build().unwrap());
    let mut f = Filter::new(table);
    let mut sink = CountingSink::default();
    // Warm-up: create every series and fill the pools (excluded).
    let t = traffic(&mut f, &mut sink, 10, 0, 0);
    let before = ALLOCS.load(Ordering::SeqCst);
    let records0 = sink.records;
    let t = traffic(&mut f, &mut sink, 60, t, 10);
    f.flush(&mut sink);
    traffic(&mut f, &mut sink, 5, t, 70);
    let after = ALLOCS.load(Ordering::SeqCst);
    assert!(f.stats().series_count > SERIES as usize / 2);
    assert!(sink.records - records0 > 200_000);
    assert_eq!(
        after - before,
        0,
        "allocations during {} records",
        sink.records - records0
    );
}
