//! Zero allocations per sample in steady state, measured with a counting
//! global allocator (ACCEPTANCE.md C.11).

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

fn traffic(f: &mut Filter, sink: &mut CountingSink, n_series: u64, rounds: u64, t0: i64) -> i64 {
    let mut t = t0;
    let mut x = 0x1234_5678_9abc_def0u64;
    for r in 0..rounds {
        for s in 0..n_series {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            t += 1000; // 1 µs apart
            // series 0..10 burst (hit every rung); others steady; some NaN / OOO.
            let reps = if s < 10 { 40 } else { 1 };
            for k in 0..reps {
                let v = match x % 50 {
                    0 => f64::NAN,
                    1 => -1.0,
                    _ => ((x >> 8) % 4) as f64,
                };
                let ev = if x.is_multiple_of(97) {
                    t - 5000 * MS
                } else {
                    t
                };
                f.observe(&Sample::new(s, ev, t + k, r * 64 + k as u64 + 1, v), sink);
            }
        }
        if r % 7 == 3 {
            f.tick(t + 400 * MS, sink); // fire some staleness
            t += 400 * MS;
        }
    }
    t
}

#[test]
fn zero_allocations_per_sample_in_steady_state() {
    let cfg = SeriesConfig {
        expected_interval_ns: 50 * MS,
        budget: 2,
        sample_keep: 4,
        window_ns: 100 * MS,
        ..SeriesConfig::default()
    };
    let table = Arc::new(
        ThresholdTable::builder(1)
            .default_config(cfg)
            .max_series(5_000)
            .build()
            .unwrap(),
    );
    let mut f = Filter::new(table);
    let mut sink = CountingSink::default();
    // Warm-up: create every series (still allocation-free by construction, but excluded).
    let t = traffic(&mut f, &mut sink, 6_000, 3, 0);
    let before = ALLOCS.load(Ordering::SeqCst);
    let t = traffic(&mut f, &mut sink, 6_000, 40, t);
    f.flush(&mut sink);
    traffic(&mut f, &mut sink, 6_000, 5, t);
    let after = ALLOCS.load(Ordering::SeqCst);
    let st = f.stats();
    assert_eq!(st.series_count, 5_000);
    assert!(st.overflow_series > 0);
    assert!(sink.records > 100_000);
    assert_eq!(
        after - before,
        0,
        "allocations during {} records",
        sink.records
    );
}
