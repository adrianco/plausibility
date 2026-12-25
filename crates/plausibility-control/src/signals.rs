//! What the observability filter says about the signals controllers read:
//! recent values and confidences per series, from its output records
//! (hot path and cold path, ADR 8). Only records the filter has emitted by
//! the time of a call are used.

use plausibility_corpus::{OutputRecord, SeriesId, TruthRecord};
use std::collections::{HashMap, VecDeque};

/// How long samples are kept per series.
pub const KEEP_NS: i64 = 15 * 60 * 1_000_000_000;
/// A latest record older than this does not count as the signal's state.
pub const STALE_NS: i64 = 120 * 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub at_ns: i64,
    pub value: f64,
    /// 0 to 255; `missing` records carry no value (NaN).
    pub confidence: u8,
}

#[derive(Clone, Debug, Default)]
struct Series {
    counter: bool,
    points: VecDeque<Point>,
}

#[derive(Clone, Debug, Default)]
pub struct SignalStore {
    by_name: HashMap<(String, String), SeriesId>,
    series: HashMap<SeriesId, Series>,
    next_id: u64,
}

impl SignalStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Declare a series (name and zone) and whether it is a counter.
    pub fn declare(&mut self, id: SeriesId, name: &str, zone: &str, counter: bool) {
        self.by_name
            .insert((name.to_string(), zone.to_string()), id);
        self.series.entry(id).or_default().counter = counter;
    }

    /// Declare every series in a truth file.
    pub fn declare_truth(&mut self, truth: &[TruthRecord]) {
        for r in truth {
            if let TruthRecord::Series {
                series,
                name,
                zone,
                metric_kind,
                ..
            } = r
            {
                self.declare(*series, name, zone, metric_kind == "counter");
            }
        }
    }

    pub fn id(&self, name: &str, zone: &str) -> Option<SeriesId> {
        self.by_name
            .get(&(name.to_string(), zone.to_string()))
            .copied()
    }

    /// Record a point by name (declaring the series if new). For callers
    /// without a truth file (the MCP proxy's `--signals` feed).
    pub fn push_named(&mut self, name: &str, zone: &str, counter: bool, p: Point) {
        let id = match self.id(name, zone) {
            Some(id) => id,
            None => {
                self.next_id += 1;
                let id = SeriesId(u64::MAX - self.next_id);
                self.declare(id, name, zone, counter);
                id
            }
        };
        self.push(id, p);
    }

    pub fn push(&mut self, id: SeriesId, p: Point) {
        let s = self.series.entry(id).or_default();
        s.points.push_back(p);
        while s
            .points
            .front()
            .is_some_and(|f| f.at_ns < p.at_ns - KEEP_NS)
        {
            s.points.pop_front();
        }
    }

    /// Feed one output record of the observability filter.
    pub fn observe(&mut self, rec: &OutputRecord) {
        let v = rec.verdict();
        let (at_ns, value) = match rec {
            OutputRecord::Sample {
                arrival_ns, value, ..
            } => (*arrival_ns, *value),
            OutputRecord::Run { last_ns, value, .. } => (*last_ns, *value),
            OutputRecord::Summary { last_ns, last, .. } => (*last_ns, *last),
            OutputRecord::Missing { deadline_ns, .. } => (*deadline_ns, f64::NAN),
        };
        self.push(
            rec.series(),
            Point {
                at_ns,
                value,
                confidence: v.confidence,
            },
        );
    }

    fn get(&self, name: &str, zone: &str) -> Option<&Series> {
        self.id(name, zone).and_then(|id| self.series.get(&id))
    }

    /// Confidence of the latest record at or before `now`, if recent.
    pub fn confidence(&self, name: &str, zone: &str, now: i64) -> Option<u8> {
        let s = self.get(name, zone)?;
        let p = s.points.iter().rev().find(|p| p.at_ns <= now)?;
        (now - p.at_ns <= STALE_NS).then_some(p.confidence)
    }

    /// Mean of confident values (confidence >= `min_conf`) in `[from, to]`
    /// and how many there were.
    pub fn mean(
        &self,
        name: &str,
        zone: &str,
        from: i64,
        to: i64,
        min_conf: u8,
    ) -> Option<(f64, usize)> {
        let s = self.get(name, zone)?;
        let (sum, n) = s
            .points
            .iter()
            .filter(|p| {
                p.at_ns >= from && p.at_ns <= to && p.confidence >= min_conf && p.value.is_finite()
            })
            .fold((0.0, 0usize), |(a, n), p| (a + p.value, n + 1));
        (n > 0).then_some((sum / n as f64, n))
    }

    /// Confidence-weighted mean of values with confidence at least
    /// `min_conf` in `[from, to]` (each value weighted by its confidence),
    /// with the sum of weights (in units of full confidence) and the count.
    pub fn weighted_mean(
        &self,
        name: &str,
        zone: &str,
        from: i64,
        to: i64,
        min_conf: u8,
    ) -> Option<(f64, f64, usize)> {
        let s = self.get(name, zone)?;
        let (sum, w, n) = s
            .points
            .iter()
            .filter(|p| {
                p.at_ns >= from && p.at_ns <= to && p.confidence >= min_conf && p.value.is_finite()
            })
            .fold((0.0, 0.0, 0usize), |(a, w, n), p| {
                let c = f64::from(p.confidence) / 255.0;
                (a + c * p.value, w + c, n + 1)
            });
        (n > 0 && w > 0.0).then_some((sum / w, w, n))
    }

    /// Records at or before `now` and after `now - window`: (count, count
    /// with confidence below `min_conf`, latest record time).
    pub fn health(
        &self,
        name: &str,
        zone: &str,
        now: i64,
        window_ns: i64,
        min_conf: u8,
    ) -> Option<(usize, usize, Option<i64>)> {
        let s = self.get(name, zone)?;
        let mut n = 0;
        let mut low = 0;
        let mut last = None;
        for p in s.points.iter().rev() {
            if p.at_ns > now {
                continue;
            }
            last = last.or(Some(p.at_ns));
            if p.at_ns <= now - window_ns {
                break;
            }
            n += 1;
            if p.confidence < min_conf {
                low += 1;
            }
        }
        Some((n, low, last))
    }

    /// Latest finite value at or before `now`.
    pub fn latest(&self, name: &str, zone: &str, now: i64) -> Option<f64> {
        let s = self.get(name, zone)?;
        s.points
            .iter()
            .rev()
            .find(|p| p.at_ns <= now && p.value.is_finite())
            .map(|p| p.value)
    }

    /// Sum over every zone of the latest finite value of `name` at or
    /// before `now` (a pool-wide count from per-zone series). `None` when no
    /// zone has a value.
    pub fn latest_all_zones(&self, name: &str, now: i64) -> Option<f64> {
        let mut zones: Vec<&String> = self
            .by_name
            .keys()
            .filter(|(n, _)| n == name)
            .map(|(_, z)| z)
            .collect();
        zones.sort();
        let vals: Vec<f64> = zones
            .into_iter()
            .filter_map(|z| self.latest(name, z, now))
            .collect();
        (!vals.is_empty()).then(|| vals.iter().sum())
    }

    /// Rate per second of a counter over `[now - window, now]` (first to last
    /// point, increases only, so a counter reset does not count as negative).
    /// For a gauge, the mean value instead.
    pub fn rate(&self, name: &str, zone: &str, now: i64, window_ns: i64) -> Option<f64> {
        let s = self.get(name, zone)?;
        if !s.counter {
            return self
                .mean(name, zone, now - window_ns, now, 0)
                .map(|(m, _)| m);
        }
        let pts: Vec<&Point> = s
            .points
            .iter()
            .filter(|p| p.at_ns > now - window_ns && p.at_ns <= now && p.value.is_finite())
            .collect();
        if pts.len() < 2 {
            return None;
        }
        let mut inc = 0.0;
        for w in pts.windows(2) {
            let d = w[1].value - w[0].value;
            if d > 0.0 {
                inc += d;
            }
        }
        let dt = (pts[pts.len() - 1].at_ns - pts[0].at_ns) as f64 / 1e9;
        (dt > 0.0).then_some(inc / dt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_and_confidence() {
        let mut s = SignalStore::new();
        for k in 0..10 {
            s.push_named(
                "api.requests_total",
                "a",
                true,
                Point {
                    at_ns: k * 1_000_000_000,
                    value: 100.0 * k as f64,
                    confidence: 255,
                },
            );
            s.push_named(
                "api.errors_total",
                "a",
                true,
                Point {
                    at_ns: k * 1_000_000_000,
                    value: 30.0 * k as f64,
                    confidence: 255,
                },
            );
        }
        let r = s
            .rate("api.errors_total", "a", 9_000_000_000, 15_000_000_000)
            .unwrap()
            / s.rate("api.requests_total", "a", 9_000_000_000, 15_000_000_000)
                .unwrap();
        assert!((r - 0.3).abs() < 1e-9);
        assert_eq!(
            s.confidence("api.errors_total", "a", 9_000_000_000),
            Some(255)
        );
        assert_eq!(
            s.confidence("api.errors_total", "a", 9_000_000_000 + STALE_NS + 1),
            None
        );
        assert_eq!(s.confidence("api.errors_total", "b", 0), None);
    }
}
