//! Zero allocations per sample for the revision 7 path (ACCEPTANCE.md C.11):
//! template clusters, with the representative lookup on every sample and the
//! lazy retire of members' pre-cluster state after a table swap. A separate
//! test binary so the counting allocator sees only this test.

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

fn traffic(f: &mut Filter, sink: &mut CountingSink, rounds: u64, t0: i64) -> i64 {
    let mut t = t0;
    let mut x = 0x0bad_cafe_f00d_d00du64;
    for r in 0..rounds {
        for s in 0..SERIES {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            t += 10_000;
            let sample = Sample::new(s, t, t, r + 1, (x % 3) as f64);
            f.observe(&sample, sink);
        }
    }
    t
}

/// Clusters of `k` consecutive series ids (a log-template flood across
/// near-duplicate series), offset by `off`.
fn table(version: u16, k: u64, off: u64) -> std::sync::Arc<ThresholdTable> {
    let cfg = SeriesConfig {
        expected_interval_ns: 50 * MS,
        budget: 4,
        window_ns: 100 * MS,
        ..SeriesConfig::default()
    };
    let mut b = ThresholdTable::builder(version)
        .default_config(cfg)
        .max_series(SERIES as usize + 64);
    for s in 0..SERIES {
        b = b.cluster(s, ((s + off) / k) as u32);
    }
    std::sync::Arc::new(b.build().unwrap())
}

#[test]
fn zero_allocations_with_clusters_and_lazy_retire() {
    let mut f = Filter::new(table(1, 1, 0)); // clusters of one: every series is its own
    let mut sink = CountingSink::default();
    let t = traffic(&mut f, &mut sink, 5, 0);
    let t2 = table(2, 8, 0);
    let t3 = table(3, 8, 4);
    let before = ALLOCS.load(Ordering::SeqCst);
    let records0 = sink.records;
    f.publish(t2).unwrap(); // members of 8-series clusters retire lazily
    let t = traffic(&mut f, &mut sink, 20, t);
    f.publish(t3).unwrap(); // representatives change
    let t = traffic(&mut f, &mut sink, 20, t);
    f.flush(&mut sink);
    traffic(&mut f, &mut sink, 2, t);
    let after = ALLOCS.load(Ordering::SeqCst);
    assert!(f.stats().series_count <= SERIES as usize / 8 + 1);
    assert!(sink.records - records0 > 10_000);
    assert_eq!(
        after - before,
        0,
        "allocations during {} records",
        sink.records - records0
    );
}
