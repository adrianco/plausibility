//! Per-series baselines and drift (ADR 14 step 2) on `ruvector-cusum`
//! (fork branch `plausibility/cusum`, `crates/ruvector-cusum/src/lib.rs`:
//! `Cusum::with_target`, `Cusum::update`, `Alarm::direction`).
//!
//! A baseline is learned from the first `min_n` eligible observations, must
//! pass the [`Gate`] (minimum evidence, then a witness receipt), and only
//! then becomes the CUSUM target. Observations are winsorised to
//! `mean ± clip × sigma` before the update, so one wild value (a network
//! blip, a restart) adds at most `clip - k` sigmas: only a sustained shift
//! reaches `h`.

use crate::traits::{Admission, Drift, Evidence, Gate, Sid};
use ruvector_cusum::{Cusum, CusumConfig, Direction};
use serde::Serialize;

/// Two-sided CUSUM against an admitted baseline.
pub struct CusumDrift {
    c: Cusum,
    mean: f64,
    sigma: f64,
    k: f64,
    clip: f64,
    up_only: bool,
}

impl CusumDrift {
    pub fn new(mean: f64, sigma: f64, k: f64, h: f64, clip: f64, up_only: bool) -> Self {
        let cfg = CusumConfig {
            k,
            h,
            warmup: 2,
            min_sigma: 1e-12,
            min_relative_sigma: 0.0,
            reset_on_alarm: true,
        };
        CusumDrift {
            c: Cusum::with_target(cfg, mean, sigma),
            mean,
            sigma,
            k,
            clip,
            up_only,
        }
    }

    /// The same baseline with a new decision interval (sums restart).
    pub fn with_h(&self, h: f64) -> Self {
        CusumDrift::new(self.mean, self.sigma, self.k, h, self.clip, self.up_only)
    }

    /// Baseline mean and sigma.
    pub fn target(&self) -> (f64, f64) {
        (self.mean, self.sigma)
    }
    /// Upper and lower CUSUM sums, and the decision interval.
    pub fn sums(&self) -> (f64, f64, f64) {
        (self.c.upper(), self.c.lower(), self.c.config().h)
    }

    /// Standardised deviation of `x` from the baseline.
    pub fn z(&self, x: f64) -> f64 {
        (x - self.mean) / self.sigma
    }
}

impl Drift for CusumDrift {
    fn update(&mut self, x: f64) -> Option<(i8, u64)> {
        if !x.is_finite() {
            return None;
        }
        let lo = self.mean - self.clip * self.sigma;
        let hi = self.mean + self.clip * self.sigma;
        let a = self.c.update(x.clamp(lo, hi))?;
        let run = a.index + 1 - a.onset.min(a.index + 1);
        match a.direction {
            Direction::Up => Some((1, run)),
            Direction::Down if !self.up_only => Some((-1, run)),
            Direction::Down => None,
        }
    }
}

/// How one metric is tracked.
#[derive(Clone, Copy, Debug)]
pub struct MetricSpec {
    pub name: &'static str,
    /// Absolute floor on sigma, in the metric's units.
    pub min_sigma: f64,
    /// Floor on sigma relative to `|mean|`.
    pub rel_sigma: f64,
    /// Only an upward shift is degradation (lag, interval, hazard rate).
    pub up_only: bool,
}

/// An admitted baseline, as written to `baselines.jsonl`.
#[derive(Clone, Debug, Serialize)]
pub struct BaselineRecord {
    pub series: u64,
    pub metric: &'static str,
    pub mean: f64,
    pub sigma: f64,
    pub n: u32,
    pub at_ns: i64,
    pub receipt: u64,
    pub commitment: String,
}

/// Learner then detector for one series and metric.
pub struct Tracker {
    pub spec: MetricSpec,
    learn: Vec<f64>,
    pub det: Option<CusumDrift>,
    pub admission: Option<Admission>,
    pub alarms: u32,
    pub last_alarm_ns: i64,
    /// Last observation's standardised deviation (0 before a baseline).
    pub last_z: f64,
    episode_until: i64,
    /// Consecutive observations at or beyond `clip - 0.5` sigmas, signed.
    extreme_run: i32,
}

/// Parameters shared by all trackers.
#[derive(Clone, Copy, Debug)]
pub struct DriftParams {
    pub k: f64,
    pub h: f64,
    pub clip: f64,
    pub min_n: u32,
    /// An episode whose first alarm came within this many observations of
    /// the shift's onset is a step, not a drift.
    pub step_len: u64,
    /// Alarms within this long of the previous one belong to one episode.
    pub episode_ns: i64,
}

/// What one observation did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A drift alarm (direction): degradation over time.
    Drift(i8),
    /// A step change: not degradation over time; the baseline is relearned
    /// (and must pass the gate again).
    Step(i8),
}

impl Tracker {
    pub fn new(spec: MetricSpec) -> Self {
        Tracker {
            spec,
            learn: Vec::new(),
            det: None,
            admission: None,
            alarms: 0,
            last_alarm_ns: i64::MIN,
            last_z: 0.0,
            episode_until: i64::MIN,
            extreme_run: 0,
        }
    }

    /// Feed one observation. Returns an alarm direction.
    #[allow(clippy::too_many_arguments)]
    pub fn observe(
        &mut self,
        series: Sid,
        x: f64,
        t: i64,
        p: DriftParams,
        h: f64,
        gate: &mut dyn Gate,
        published: &mut Vec<BaselineRecord>,
    ) -> Option<Outcome> {
        if !x.is_finite() {
            return None;
        }
        if let Some(d) = self.det.as_mut() {
            let z = d.z(x);
            self.last_z = z;
            let edge = p.clip - 0.5;
            self.extreme_run = if z >= edge {
                self.extreme_run.max(0) + 1
            } else if z <= -edge {
                self.extreme_run.min(0) - 1
            } else {
                0
            };
            let (dir, run) = d.update(x)?;
            let new_episode = t > self.episode_until;
            self.episode_until = t.saturating_add(p.episode_ns);
            // A step: the alarm came straight after the onset, or the last
            // `step_len - 1` observations were all far out on the alarm's
            // side (a drift alarms before it gets that far).
            let jumped = i64::from(self.extreme_run) * i64::from(dir) >= p.step_len as i64 - 1;
            if new_episode && (run <= p.step_len || jumped) {
                self.relearn();
                return Some(Outcome::Step(dir));
            }
            self.alarms += 1;
            self.last_alarm_ns = t;
            return Some(Outcome::Drift(dir));
        }
        self.learn.push(x);
        if self.learn.len() < p.min_n as usize {
            return None;
        }
        let n = self.learn.len();
        let mean = self.learn.iter().sum::<f64>() / n as f64;
        let var = self.learn.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
        let sigma = var
            .sqrt()
            .max(self.spec.min_sigma)
            .max(self.spec.rel_sigma * mean.abs());
        let half = n / 2;
        let third = n / 3;
        let m = |s: &[f64]| s.iter().sum::<f64>() / s.len() as f64;
        let e = Evidence {
            series,
            metric: self.spec.name,
            mean,
            sigma,
            n: n as u32,
            thirds: [
                m(&self.learn[..third]),
                m(&self.learn[third..n - third]),
                m(&self.learn[n - third..]),
            ],
            at_ns: t,
        };
        match gate.admit(&e) {
            Some(a) => {
                published.push(BaselineRecord {
                    series,
                    metric: self.spec.name,
                    mean,
                    sigma,
                    n: n as u32,
                    at_ns: t,
                    receipt: a.sequence,
                    commitment: a.commitment.iter().map(|b| format!("{b:02x}")).collect(),
                });
                self.det = Some(CusumDrift::new(
                    mean,
                    sigma,
                    p.k,
                    h,
                    p.clip,
                    self.spec.up_only,
                ));
                self.admission = Some(a);
                self.learn = Vec::new();
            }
            None => {
                // Not enough evidence yet: slide the window by half.
                self.learn.drain(..half);
            }
        }
        None
    }

    /// Forget the baseline and learn a new one (after a restart or a step).
    /// Observations collected towards a new baseline.
    pub fn learning(&self) -> usize {
        self.learn.len()
    }

    pub fn relearn(&mut self) {
        self.det = None;
        self.admission = None;
        self.learn.clear();
        self.last_z = 0.0;
        self.episode_until = i64::MIN;
        self.extreme_run = 0;
    }

    /// Change the decision interval (operator feedback), keeping the baseline.
    pub fn set_h(&mut self, h: f64) {
        if let Some(d) = &self.det {
            self.det = Some(d.with_h(h));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{EvidenceRule, ProofGate};

    #[test]
    fn slow_drift_alarms_blip_does_not() {
        let spec = MetricSpec {
            name: "lag",
            min_sigma: 1.0,
            rel_sigma: 0.0,
            up_only: true,
        };
        let p = DriftParams {
            k: 1.0,
            h: 10.0,
            clip: 3.0,
            min_n: 20,
            step_len: 6,
            episode_ns: 50,
        };
        let mut g = ProofGate::new(EvidenceRule::default());
        let mut pubd = Vec::new();
        let mut t = Tracker::new(spec);
        let noise = |i: i64| ((i * 7919) % 11) as f64 - 5.0;
        for i in 0..200 {
            assert!(
                t.observe(1, 100.0 + noise(i), i, p, p.h, &mut g, &mut pubd)
                    .is_none()
            );
        }
        assert_eq!(pubd.len(), 1);
        // A blip: two wild values.
        for i in 200..202 {
            assert!(t.observe(1, 1e6, i, p, p.h, &mut g, &mut pubd).is_none());
        }
        for i in 202..400 {
            assert!(
                t.observe(1, 100.0 + noise(i), i, p, p.h, &mut g, &mut pubd)
                    .is_none()
            );
        }
        // A slow ramp alarms.
        let hit = (0..2000).find_map(|i| {
            t.observe(
                1,
                100.0 + noise(i) + i as f64 * 0.05,
                400 + i,
                p,
                p.h,
                &mut g,
                &mut pubd,
            )
        });
        assert_eq!(hit, Some(Outcome::Drift(1)));
        // A step is relearned, not flagged.
        let mut t2 = Tracker::new(spec);
        for i in 0..40 {
            t2.observe(2, 100.0 + noise(i), i, p, p.h, &mut g, &mut pubd);
        }
        let hit = (0..50)
            .find_map(|i| t2.observe(2, 200.0 + noise(i), 40 + i, p, p.h, &mut g, &mut pubd));
        assert_eq!(hit, Some(Outcome::Step(1)));
        assert!(t2.det.is_none());
    }
}
