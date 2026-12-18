//! Hot-path overhead records: `latency.jsonl`.
//!
//! The runner that computes a run's verdicts (`plausibility-cold run`)
//! times every `observe()` call and writes one [`LatencyWindow`] per
//! [`WINDOW_NS`] of stream time that had samples. A viewer adds up the
//! windows up to its clock to show the overhead so far.
//!
//! Buckets are eighth-octaves: bucket `i` holds durations `d` (ns) with
//! `floor(8 * log2(d)) == i` (0 ns counts as 1 ns), so a quantile read from
//! the histogram is within about 4.5 % of the true value. Count, sum, min
//! and max are exact.

use serde::{Deserialize, Serialize};

/// Window length in stream time.
pub const WINDOW_NS: i64 = 10_000_000_000;
/// Sub-buckets per octave.
pub const PER_OCTAVE: u32 = 8;

/// Bucket index of a duration in ns.
pub fn bucket(ns: u64) -> u16 {
    let d = ns.max(1) as f64;
    (d.log2() * PER_OCTAVE as f64).floor() as u16
}

/// Representative duration of a bucket (its geometric midpoint), in ns.
pub fn bucket_mid_ns(i: u16) -> f64 {
    2f64.powf((i as f64 + 0.5) / PER_OCTAVE as f64)
}

/// One window of `observe()` timings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LatencyWindow {
    /// Window start in stream time (a multiple of [`WINDOW_NS`]).
    pub t_ns: i64,
    pub count: u64,
    pub sum_ns: u64,
    pub min_ns: u64,
    pub max_ns: u64,
    /// Non-empty buckets as `(bucket, count)`, in bucket order.
    pub buckets: Vec<(u16, u64)>,
    /// Smallest step of the clock used, in ns: readings below it are 0.
    #[serde(default)]
    pub res_ns: u64,
}

/// Smallest non-zero step of `std::time::Instant` on this machine, in ns
/// (41.7 ns on Apple silicon, typically tens of ns or less on x86).
pub fn clock_resolution_ns() -> u64 {
    let mut best = u64::MAX;
    for _ in 0..200 {
        let a = std::time::Instant::now();
        let mut b = std::time::Instant::now();
        while b == a {
            b = std::time::Instant::now();
        }
        best = best.min((b - a).as_nanos() as u64);
    }
    best.max(1)
}

/// An accumulating histogram, mergeable from windows.
#[derive(Clone, Debug, Default)]
pub struct LatencyHist {
    pub count: u64,
    pub sum_ns: u64,
    pub min_ns: u64,
    pub max_ns: u64,
    pub buckets: std::collections::BTreeMap<u16, u64>,
    pub res_ns: u64,
}

impl LatencyHist {
    pub fn add(&mut self, ns: u64) {
        self.min_ns = if self.count == 0 {
            ns
        } else {
            self.min_ns.min(ns)
        };
        self.max_ns = self.max_ns.max(ns);
        self.count += 1;
        self.sum_ns += ns;
        *self.buckets.entry(bucket(ns)).or_default() += 1;
    }

    pub fn merge(&mut self, w: &LatencyWindow) {
        if w.count == 0 {
            return;
        }
        self.min_ns = if self.count == 0 {
            w.min_ns
        } else {
            self.min_ns.min(w.min_ns)
        };
        self.res_ns = self.res_ns.max(w.res_ns);
        self.max_ns = self.max_ns.max(w.max_ns);
        self.count += w.count;
        self.sum_ns += w.sum_ns;
        for &(b, c) in &w.buckets {
            *self.buckets.entry(b).or_default() += c;
        }
    }

    pub fn mean_ns(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.sum_ns as f64 / self.count as f64
        }
    }

    /// Quantile `q` in (0, 1], clamped to the exact min and max.
    pub fn quantile_ns(&self, q: f64) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        let target = ((self.count as f64) * q).ceil().max(1.0) as u64;
        let mut acc = 0;
        for (&b, &c) in &self.buckets {
            acc += c;
            if acc >= target {
                return bucket_mid_ns(b).clamp(self.min_ns as f64, self.max_ns as f64);
            }
        }
        self.max_ns as f64
    }

    /// Counts per octave (`[2^i, 2^(i+1))` ns), `octaves` long; longer
    /// durations land in the last.
    pub fn octaves(&self, octaves: usize) -> Vec<u64> {
        let mut v = vec![0; octaves];
        for (&b, &c) in &self.buckets {
            v[((b as u32 / PER_OCTAVE) as usize).min(octaves - 1)] += c;
        }
        v
    }

    /// Close the current contents as a window starting at `t_ns`.
    pub fn window(&self, t_ns: i64) -> LatencyWindow {
        LatencyWindow {
            t_ns,
            count: self.count,
            sum_ns: self.sum_ns,
            min_ns: self.min_ns,
            max_ns: self.max_ns,
            buckets: self.buckets.iter().map(|(&b, &c)| (b, c)).collect(),
            res_ns: self.res_ns,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_and_quantiles() {
        assert_eq!(bucket(0), 0);
        assert_eq!(bucket(1), 0);
        assert_eq!(bucket(2), 8);
        assert_eq!(bucket(1024), 80);
        let mut h = LatencyHist::default();
        for ns in 1..=1000u64 {
            h.add(ns);
        }
        assert_eq!((h.count, h.min_ns, h.max_ns), (1000, 1, 1000));
        assert!((h.mean_ns() - 500.5).abs() < 1e-9);
        let p50 = h.quantile_ns(0.5);
        assert!((p50 / 500.0 - 1.0).abs() < 0.05, "{p50}");
        let p99 = h.quantile_ns(0.99);
        assert!((p99 / 990.0 - 1.0).abs() < 0.05, "{p99}");
        // Windows merge to the same histogram.
        let mut a = LatencyHist::default();
        let mut b = LatencyHist::default();
        for ns in 1..=500u64 {
            a.add(ns);
        }
        for ns in 501..=1000u64 {
            b.add(ns);
        }
        let mut m = LatencyHist::default();
        m.merge(&a.window(0));
        m.merge(&b.window(WINDOW_NS));
        assert_eq!(
            (m.count, m.sum_ns, m.min_ns, m.max_ns),
            (h.count, h.sum_ns, h.min_ns, h.max_ns)
        );
        assert_eq!(m.buckets, h.buckets);
        assert_eq!(h.octaves(11).iter().sum::<u64>(), 1000);
    }
}
