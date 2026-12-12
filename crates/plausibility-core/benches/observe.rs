//! observe() latency at 100k active series with mixed traffic.
//!
//! Prints per-sample mean and tail latency from a manual timing loop (batches
//! of 64 samples timed with `Instant`), then runs criterion for the mean.
//!
//! `cargo bench -p plausibility-core --bench observe`

use std::hint::black_box;
use std::time::Instant;

use criterion::{Criterion, Throughput};
use plausibility_core::*;

const SERIES: usize = 100_000;
const ROUNDS: usize = 20; // one round = 1 s of stream time
const SLOT_NS: i64 = 1_000_000_000 / SERIES as i64; // 10 µs between series slots
const MS: i64 = 1_000_000;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

/// Mixed traffic: ~93% steady gauges and counters at 1/s, 1% bursty series
/// (40 samples within 40 µs, reaching the dedup..sample rungs), ~2% NaN or out-of-range,
/// ~1% out of order, ~1% delayed, 0.5% of series skipping rounds (staleness fires).
fn workload() -> (Arc<ThresholdTable>, Vec<Sample>, i64) {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let ids: Vec<u64> = (0..SERIES).map(|_| rng.next()).collect();
    let gauge = SeriesConfig {
        expected_interval_ns: 1_000 * MS,
        min: 0.0,
        max: 1e6,
        max_step: 1e5,
        budget: 10,
        ..SeriesConfig::default()
    };
    let counter = SeriesConfig {
        kind: Kind::Counter,
        ..gauge
    };
    let mut b = ThresholdTable::builder(1)
        .default_config(gauge)
        .max_series(SERIES + SERIES / 10);
    for id in ids.iter().step_by(20) {
        b = b.series(*id, counter);
    }
    let table = Arc::new(b.build().unwrap());

    let mut samples = Vec::new();
    let mut seq = vec![0u64; SERIES];
    let mut cval = vec![0f64; SERIES];
    let mut t: i64 = 0;
    for _round in 0..ROUNDS {
        for (k, &id) in ids.iter().enumerate() {
            t += SLOT_NS;
            let r = rng.next();
            if k % 200 == 7 && r.is_multiple_of(3) {
                continue; // skipped update
            }
            let bursty = k % 100 == 13;
            let n = if bursty { 40 } else { 1 };
            for j in 0..n {
                let arrival = t + j as i64 * 1_000;
                let r = rng.next();
                seq[k] += 1;
                let mut value = if k % 20 == 0 {
                    cval[k] += (r % 100) as f64;
                    cval[k]
                } else if bursty {
                    (r % 3) as f64
                } else {
                    (r % 10_000) as f64 * 0.25
                };
                let mut event = arrival - (r % 5) as i64 * MS;
                let mut s = seq[k];
                match r % 1000 {
                    0..=9 => value = f64::NAN,
                    10..=19 => value = -1.0,
                    20..=29 => {
                        event -= 5_000 * MS; // delayed
                    }
                    30..=39 => {
                        s = s.saturating_sub(3); // out of order
                    }
                    _ => {}
                }
                samples.push(Sample::new(id, event, arrival, s, value));
            }
        }
    }
    (table, samples, t)
}

/// Replays the workload with all times shifted by `offset` each pass, so the
/// stream stays non-decreasing and every series stays active.
struct Replay {
    samples: Vec<Sample>,
    period: i64,
    pass: i64,
    pos: usize,
}

impl Replay {
    #[inline]
    fn next(&mut self) -> Sample {
        if self.pos == self.samples.len() {
            self.pos = 0;
            self.pass += 1;
        }
        let mut s = self.samples[self.pos];
        self.pos += 1;
        let off = self.pass * self.period;
        s.event_ns += off;
        s.arrival_ns += off;
        s
    }
}

fn setup() -> (Filter, Replay) {
    let (table, samples, end) = workload();
    let mut f = Filter::new(table);
    let mut r = Replay {
        samples,
        period: end + SLOT_NS,
        pass: 0,
        pos: 0,
    };
    let mut sink = CountingSink::default();
    // Warm up: two full passes (creates every series, fills the timer heap and pools).
    for _ in 0..2 * r.samples.len() {
        let s = r.next();
        f.observe(&s, &mut sink);
    }
    (f, r)
}

fn manual_tail<const BATCH: usize>() {
    let (mut f, mut r) = setup();
    let batches = 12_800_000 / BATCH;
    let mut sink = CountingSink::default();
    let mut buf = [Sample::new(0, 0, 0, 0, 0.0); BATCH];
    let mut ns: Vec<f64> = Vec::with_capacity(batches);
    for _ in 0..batches {
        for b in buf.iter_mut() {
            *b = r.next();
        }
        let t0 = Instant::now();
        for s in &buf {
            f.observe(s, &mut sink);
        }
        let dt = t0.elapsed();
        ns.push(dt.as_nanos() as f64 / BATCH as f64);
    }
    black_box(&sink);
    let mean = ns.iter().sum::<f64>() / ns.len() as f64;
    ns.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |p: f64| ns[((ns.len() as f64 * p) as usize).min(ns.len() - 1)];
    let st = f.stats();
    println!(
        "observe @ {} series ({} active, {} armed timers): per-sample mean {:.1} ns; per-{}-batch-mean p50 {:.1} ns, p99 {:.1} ns, p99.9 {:.1} ns, max {:.1} ns; {} records / {} samples",
        SERIES,
        st.series_count,
        st.armed_timers,
        mean,
        BATCH,
        q(0.5),
        q(0.99),
        q(0.999),
        ns[ns.len() - 1],
        sink.records,
        batches * BATCH
    );
}

fn criterion_mean(c: &mut Criterion) {
    let (mut f, mut r) = setup();
    let mut sink = CountingSink::default();
    let mut g = c.benchmark_group("observe");
    g.throughput(Throughput::Elements(1));
    g.bench_function("100k_series_mixed", |b| {
        b.iter(|| {
            let s = r.next();
            f.observe(black_box(&s), &mut sink);
        })
    });
    g.finish();
    black_box(&sink);
}

fn main() {
    manual_tail::<64>();
    manual_tail::<8>();
    let mut c = Criterion::default().configure_from_args();
    criterion_mean(&mut c);
    c.final_summary();
}
