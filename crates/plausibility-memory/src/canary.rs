//! Canary verification (ADR 14 step 1, hazard 10).
//!
//! A canary emitter publishes a contract: sample `seq` (from 1) carries the
//! value `base + (seq - 1) mod period`, one sample every expected interval,
//! numbered without gaps, and delivered within a lag bound. The cold path
//! checks every canary on arrival against the contract alone, with nothing
//! learned: value, lag, interval, order, and sequence gaps (a canary sent
//! but never received). Each failure is recorded against the path the
//! canary travelled.

use crate::traits::Sid;
use serde::Serialize;
use std::collections::VecDeque;

/// The canary emitter's published contract.
#[derive(Clone, Debug)]
pub struct CanaryContract {
    pub base: f64,
    pub period: u64,
    /// Lag (arrival minus event time) must lie in `[min_lag_ns, max_lag_ns]`.
    pub min_lag_ns: i64,
    pub max_lag_ns: i64,
    /// Event-time spacing may differ from the expected interval by this much.
    pub interval_tol_ns: i64,
}

impl Default for CanaryContract {
    fn default() -> Self {
        // The simulator's canary (crates/plausibility-sim/src/sim.rs,
        // `Source::Canary`): 40 + k mod 10. Normal lag is 15 to 270 ms (agent
        // flush 200 ms plus gateway); network blips hold batches up to
        // 1.2 s and a stepped agent clock moves event times by 350 ms, both
        // benign, so the bounds leave room for them.
        CanaryContract {
            base: 40.0,
            period: 10,
            min_lag_ns: -500_000_000,
            max_lag_ns: 2_000_000_000,
            interval_tol_ns: 500_000_000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CanaryFailure {
    Value,
    Lag,
    Interval,
    Order,
    Lost,
    Silent,
}

#[derive(Clone, Debug, Serialize)]
pub struct CanaryEvent {
    pub series: u64,
    pub path: String,
    pub at_ns: i64,
    pub seq: u64,
    pub failure: CanaryFailure,
}

/// State of one canary series.
pub struct Canary {
    pub series: Sid,
    /// The path it travels (the zone's agent, then the gateway).
    pub path: String,
    pub interval_ns: i64,
    pub(crate) last_seq: u64,
    last_event: i64,
    last_arrival: i64,
    /// Recent outcomes `(arrival time, delivery failed)`, newest last.
    recent: VecDeque<(i64, bool)>,
    pub last_failure_ns: i64,
    /// A `silent` failure was recorded since the last canary arrived.
    silent_reported: bool,
    /// Set when the canary resumes after a reported silence; taken by the
    /// path check, which then ends a path hold armed by that silence.
    pub(crate) resumed_after_silence: bool,
    /// Consecutive clean deliveries, newest last.
    pub(crate) clean_streak: usize,
}

impl Canary {
    /// Silence longer than this many expected intervals is a failure.
    pub const SILENT_INTERVALS: i64 = 3;

    pub fn new(series: Sid, path: String, interval_ns: i64) -> Self {
        Canary {
            series,
            path,
            interval_ns,
            last_seq: 0,
            last_event: i64::MIN,
            last_arrival: i64::MIN,
            recent: VecDeque::new(),
            last_failure_ns: i64::MIN,
            silent_reported: false,
            resumed_after_silence: false,
            clean_streak: 0,
        }
    }

    fn outcome(&mut self, t: i64, failed: bool, window: usize) {
        self.recent.push_back((t, failed));
        while self.recent.len() > window {
            self.recent.pop_front();
        }
        if failed {
            self.last_failure_ns = self.last_failure_ns.max(t);
            self.clean_streak = 0;
        } else {
            self.clean_streak += 1;
        }
    }

    /// Whether the newest outcome was a delivery failure.
    pub fn newest_failed(&self) -> bool {
        self.recent.back().is_some_and(|(_, f)| *f)
    }

    /// Delivery failures among the last `window` canaries expected.
    pub fn recent_failures(&self) -> usize {
        self.recent.iter().filter(|(_, f)| *f).count()
    }

    /// Check one received canary sample.
    #[allow(clippy::too_many_arguments)]
    pub fn check(
        &mut self,
        c: &CanaryContract,
        event_ns: i64,
        arrival_ns: i64,
        seq: u64,
        value: f64,
        window: usize,
        out: &mut Vec<CanaryEvent>,
    ) {
        let fail = |f: CanaryFailure, out: &mut Vec<CanaryEvent>| {
            out.push(CanaryEvent {
                series: self.series,
                path: self.path.clone(),
                at_ns: arrival_ns,
                seq,
                failure: f,
            })
        };
        let n0 = out.len();
        if seq > self.last_seq && self.silent_reported {
            // The silence was reported while it lasted; its outcomes say
            // nothing about the path now that canaries arrive again.
            self.recent.clear();
            self.resumed_after_silence = true;
        }
        if seq == 0 || seq <= self.last_seq {
            fail(CanaryFailure::Order, out);
        } else {
            let expect = c.base + ((seq - 1) % c.period) as f64;
            if value != expect {
                fail(CanaryFailure::Value, out);
            }
            if self.last_seq > 0 {
                let lost = seq - self.last_seq - 1;
                let gap = event_ns - self.last_event;
                // A resume after a silence already reported, or across a gap
                // longer than the silence threshold, is one disturbance: its
                // lost numbers count once, not one failure each (otherwise a
                // single outage flags the whole path again after it ends).
                let long_gap = gap > Self::SILENT_INTERVALS * self.interval_ns;
                let n = if lost > 0 && (self.silent_reported || long_gap) {
                    1
                } else {
                    lost.min(window as u64)
                };
                for _ in 0..n {
                    fail(CanaryFailure::Lost, out);
                }
                let want = self.interval_ns * (seq - self.last_seq) as i64;
                if (gap - want).abs() > c.interval_tol_ns {
                    fail(CanaryFailure::Interval, out);
                }
            }
        }
        let lag = arrival_ns - event_ns;
        if lag < c.min_lag_ns || lag > c.max_lag_ns {
            fail(CanaryFailure::Lag, out);
        }
        // Delivery failures (lost, late, early, out of order, mis-spaced)
        // implicate the path; a wrong value alone may be the emitter's own
        // fault, so it flags the canary but does not count against the path.
        let evs = &out[n0..];
        if !evs.is_empty() {
            self.last_failure_ns = self.last_failure_ns.max(arrival_ns);
        }
        let delivery = evs
            .iter()
            .filter(|e| e.failure != CanaryFailure::Value)
            .count();
        // Lost canaries count as outcomes of their own.
        for _ in 1..delivery.max(1) {
            self.outcome(arrival_ns, true, window);
        }
        self.outcome(arrival_ns, delivery > 0, window);
        if seq > self.last_seq {
            self.last_seq = seq;
            self.last_event = event_ns;
            self.silent_reported = false;
        }
        self.last_arrival = self.last_arrival.max(arrival_ns);
    }

    /// At a batch boundary: a canary that has stopped arriving is a failure
    /// (once per expected interval of silence).
    pub fn tick(&mut self, now: i64, window: usize, out: &mut Vec<CanaryEvent>) {
        if self.last_arrival == i64::MIN {
            return;
        }
        let silent_for = now - self.last_arrival;
        let limit = Self::SILENT_INTERVALS * self.interval_ns;
        if silent_for > limit && now.saturating_sub(self.last_failure_ns) >= self.interval_ns {
            out.push(CanaryEvent {
                series: self.series,
                path: self.path.clone(),
                at_ns: now,
                seq: self.last_seq,
                failure: CanaryFailure::Silent,
            });
            self.outcome(now, true, window);
            self.silent_reported = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const S: i64 = 1_000_000_000;

    #[test]
    fn contract_checks() {
        let c = CanaryContract::default();
        let mut k = Canary::new(1, "agent.a".into(), 5 * S);
        let mut ev = Vec::new();
        for seq in 1..=10u64 {
            let t = seq as i64 * 5 * S;
            k.check(
                &c,
                t,
                t + 100_000_000,
                seq,
                40.0 + ((seq - 1) % 10) as f64,
                6,
                &mut ev,
            );
        }
        assert!(ev.is_empty(), "{ev:?}");
        // Wrong value, then a lost canary, then late, then a replay.
        k.check(&c, 55 * S, 55 * S + 100_000_000, 11, 41.0, 6, &mut ev);
        k.check(&c, 65 * S, 65 * S + 100_000_000, 13, 42.0, 6, &mut ev);
        k.check(&c, 70 * S, 73 * S, 14, 43.0, 6, &mut ev);
        k.check(&c, 70 * S, 73 * S, 14, 43.0, 6, &mut ev);
        let kinds: Vec<CanaryFailure> = ev.iter().map(|e| e.failure).collect();
        assert_eq!(
            kinds,
            [
                CanaryFailure::Value,
                CanaryFailure::Lost,
                CanaryFailure::Lag,
                CanaryFailure::Order,
                CanaryFailure::Lag
            ]
        );
        // Lost, late, and the replay (order and lag): the value failure
        // does not count against the path.
        assert_eq!(k.recent_failures(), 4);
        k.tick(100 * S, 6, &mut ev);
        assert_eq!(ev.last().unwrap().failure, CanaryFailure::Silent);
    }

    fn run(
        k: &mut Canary,
        c: &CanaryContract,
        seqs: impl Iterator<Item = u64>,
        ev: &mut Vec<CanaryEvent>,
    ) {
        for seq in seqs {
            let t = seq as i64 * 5 * S;
            k.tick(t, 6, ev);
            k.check(
                c,
                t,
                t + 100_000_000,
                seq,
                40.0 + ((seq - 1) % 10) as f64,
                6,
                ev,
            );
        }
    }

    #[test]
    fn resume_after_reported_silence_counts_once() {
        let c = CanaryContract::default();
        let mut k = Canary::new(1, "agent.a".into(), 5 * S);
        let mut ev = Vec::new();
        run(&mut k, &c, 1..=10, &mut ev);
        // Silent from seq 11 to 40: ticks report it, then the canary resumes.
        for i in 11..=40 {
            k.tick(i * 5 * S, 6, &mut ev);
        }
        assert!(ev.iter().any(|e| e.failure == CanaryFailure::Silent));
        ev.clear();
        run(&mut k, &c, 41..=60, &mut ev);
        let lost = ev
            .iter()
            .filter(|e| e.failure == CanaryFailure::Lost)
            .count();
        assert_eq!(lost, 1, "{ev:?}");
        // One failed outcome, then clean ones: the path recovers.
        assert_eq!(k.recent_failures(), 0);
    }

    #[test]
    fn long_gap_without_ticks_counts_once() {
        let c = CanaryContract::default();
        let mut k = Canary::new(1, "agent.a".into(), 5 * S);
        let mut ev = Vec::new();
        k.check(&c, 5 * S, 5 * S + 100_000_000, 1, 40.0, 6, &mut ev);
        k.check(&c, 100 * S, 100 * S + 100_000_000, 20, 49.0, 6, &mut ev);
        let lost = ev
            .iter()
            .filter(|e| e.failure == CanaryFailure::Lost)
            .count();
        assert_eq!(lost, 1, "{ev:?}");
        assert_eq!(k.recent_failures(), 1);
    }

    #[test]
    fn short_losses_still_count_each() {
        let c = CanaryContract::default();
        let mut k = Canary::new(1, "agent.a".into(), 5 * S);
        let mut ev = Vec::new();
        run(&mut k, &c, 1..=5, &mut ev);
        // Two canaries dropped (a 15 s gap, at the silence threshold): each counts.
        run(&mut k, &c, 8..=8, &mut ev);
        let lost = ev
            .iter()
            .filter(|e| e.failure == CanaryFailure::Lost)
            .count();
        assert_eq!(lost, 2, "{ev:?}");
        assert_eq!(k.recent_failures(), 2);
    }
}
