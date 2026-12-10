//! Kani proof harnesses (ADR 9): `observe`, `tick` and `flush` cannot panic,
//! overflow or index out of bounds on a tiny table with symbolic inputs.
//!
//! Run from the crate directory: `cargo kani --harness <name>` (needs
//! `cargo kani setup`, which uses rustup).
//!
//! Status (Kani 0.68, CBMC 6.11, development Mac): `sketch_insert_full`,
//! `timer_heap_symbolic` and `verdict_round_trip` verify in seconds. The three
//! whole-filter harnesses (`observe_tick_flush_symbolic`,
//! `observe_symbolic_config`, `summarise_path_symbolic_value`) do not finish
//! within 25 minutes even at unwind 3: CBMC symbolic execution does not
//! constant-propagate `Vec` lengths through the filter's tables, so every
//! loop is unwound to the bound on every path. They are kept as the target
//! for a follow-up (fixed-size arrays under `cfg(kani)`, or contracts).

use crate::*;

struct NullSink {
    accounted: u64,
}

impl Sink for NullSink {
    fn emit(&mut self, r: &Record) {
        // Exercise the byte encoding on every record.
        let b = r.verdict().to_bytes();
        assert!(Verdict::from_bytes(&b).is_ok());
        self.accounted += r.accounts_for();
    }
}

fn any_sample(series_mod: u8) -> Sample {
    let series: u8 = kani::any();
    kani::assume(series < series_mod);
    Sample { series: series as u64, event_ns: kani::any(), arrival_ns: kani::any(), seq: kani::any(), value: kani::any() }
}

/// Tiny filter; None if the configuration is invalid (rejected by `build`).
fn tiny(cfg: SeriesConfig, max_series: usize, cold: bool) -> Option<Filter> {
    let t = ThresholdTable::builder(1)
        .default_config(cfg)
        .max_series(max_series)
        .global_budget(2)
        .cold_enabled(cold)
        .default_cold(flags::ZEROED, kani::any())
        .build()
        .ok()?;
    Some(Filter::with_capacity(Arc::new(t), max_series))
}

/// Fully symbolic samples (times, seq, values incl. NaN/inf) over two series
/// with a cap of one: covers creation, the cap path, every check, the
/// pass and dedup rungs, staleness and flush.
#[kani::proof]
#[kani::unwind(3)]
fn observe_tick_flush_symbolic() {
    // budget 1: the second sample of a series in a window is at the dedup rung.
    let cfg = SeriesConfig { budget: 1, sample_keep: 2, warmup: 1, ..SeriesConfig::default() };
    let mut f = tiny(cfg, 1, kani::any()).unwrap();
    let mut sink = NullSink { accounted: 0 };
    for _ in 0..2 {
        let s = any_sample(2);
        f.observe(&s, &mut sink);
    }
    f.tick(kani::any(), &mut sink);
    f.flush(&mut sink);
    // Accounting invariant (section 4) for this bounded input.
    assert_eq!(sink.accounted, 2);
}

/// Symbolic configuration (all integer fields free, window and sample_keep > 0)
/// with symbolic samples on one series.
#[kani::proof]
#[kani::unwind(3)]
fn observe_symbolic_config() {
    let window_ns: i64 = kani::any();
    let sample_keep: u32 = kani::any();
    let cfg = SeriesConfig {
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
        window_ns,
        sample_keep,
        warmup: kani::any(),
    };
    // Every valid configuration (invalid ones are rejected by `build`).
    let Some(mut f) = tiny(cfg, 1, kani::any()) else { return };
    let mut sink = NullSink { accounted: 0 };
    for _ in 0..2 {
        let s = any_sample(1);
        f.observe(&s, &mut sink);
    }
    f.tick(kani::any(), &mut sink);
    f.flush(&mut sink);
    assert_eq!(sink.accounted, 2);
}

/// Reach the summarise rung with a concrete prefix (budget 1: samples 5..=16
/// of a window are summarised), then add a symbolic value (sum, min/max, sketch).
#[kani::proof]
#[kani::unwind(3)]
fn summarise_path_symbolic_value() {
    let cfg = SeriesConfig { budget: 1, window_ns: 1_000_000_000, ..SeriesConfig::default() };
    let mut f = tiny(cfg, 1, false).unwrap();
    let mut sink = NullSink { accounted: 0 };
    for k in 0..5 {
        f.observe(&Sample { series: 0, event_ns: k, arrival_ns: k, seq: 0, value: 1.0 }, &mut sink);
    }
    let v: f64 = kani::any();
    f.observe(&Sample { series: 0, event_ns: 5, arrival_ns: 5, seq: 0, value: v }, &mut sink);
    f.flush(&mut sink);
    assert_eq!(sink.accounted, 6);
}

/// Sketch insertion into a full sketch with a symbolic value never indexes
/// out of bounds and keeps bins sorted and the count exact.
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
    let mut prev: Option<u16> = None;
    for (ix, _) in s.bins() {
        if let Some(p) = prev {
            assert!(p < ix);
        }
        prev = Some(ix);
    }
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
    let top = *h.peek().unwrap();
    let later: i64 = kani::any();
    kani::assume(later >= top.deadline);
    h.rekey_top(later);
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
    let c = confidence(f);
    assert!(f & 0x0fff != 0 || c == 255);
}
