//! [`Absence`] on `ruvector-perception`'s contrastive absence monitor
//! (`SequenceMonitor`, crates/ruvector-perception/src/absence.rs).
//!
//! A restart is the expected sequence `stop -> gap -> resume`, each step
//! within a deadline. A gap the hot path reports inside that sequence is
//! explained once the series resumes in time; if the next step overruns
//! its deadline the monitor reports an `Absence`, and the gap is a real one.

use crate::traits::{Absence, GapVerdict, Sid};
use ruvector_perception::SequenceMonitor;
use std::collections::HashMap;

struct Expectation {
    stop: i64,
    deadline: i64,
    cause: u64,
    mon: SequenceMonitor,
    gaps: Vec<i64>,
    overdue: bool,
}

#[derive(Default)]
pub struct RestartAbsence {
    by_series: HashMap<Sid, Vec<Expectation>>,
}

fn t(ns: i64) -> u64 {
    ns.max(0) as u64
}

impl RestartAbsence {
    /// Every expectation: `(series, stop, deadline, cause, gaps, overdue)`.
    pub fn expectations(&self) -> Vec<(Sid, i64, i64, u64, Vec<i64>, bool)> {
        let mut v: Vec<_> = self
            .by_series
            .iter()
            .flat_map(|(&s, es)| {
                es.iter()
                    .map(move |e| (s, e.stop, e.deadline, e.cause, e.gaps.clone(), e.overdue))
            })
            .collect();
        v.sort_by_key(|x| (x.0, x.1, x.3));
        v
    }

    fn covering(&mut self, series: Sid, at: i64) -> Option<&mut Expectation> {
        self.by_series
            .get_mut(&series)?
            .iter_mut()
            .rev()
            .find(|e| at >= e.stop && (e.gaps.contains(&at) || at <= e.stop + 2 * e.deadline))
    }
}

impl Absence for RestartAbsence {
    fn expect(&mut self, series: Sid, stop_ns: i64, deadline_ns: i64, cause: u64) {
        let v = self.by_series.entry(series).or_default();
        if v.iter().any(|e| e.cause == cause) {
            return;
        }
        let mut mon = SequenceMonitor::new(
            vec!["stop".into(), "gap".into(), "resume".into()],
            t(deadline_ns),
        );
        mon.observe_zone("stop", t(stop_ns));
        v.push(Expectation {
            stop: stop_ns,
            deadline: deadline_ns,
            cause,
            mon,
            gaps: Vec::new(),
            overdue: false,
        });
    }

    fn gap(&mut self, series: Sid, gap_ns: i64) {
        if let Some(e) = self.covering(series, gap_ns) {
            e.mon.observe_zone("gap", t(gap_ns));
            e.gaps.push(gap_ns);
        }
    }

    fn observed(&mut self, series: Sid, at: i64) {
        if let Some(v) = self.by_series.get_mut(&series) {
            for e in v.iter_mut().filter(|e| !e.gaps.is_empty()) {
                // A resume only counts after the reported gap.
                if e.gaps.iter().any(|&g| at >= g) {
                    if e.mon.check(t(at)).is_some() {
                        e.overdue = true;
                    }
                    e.mon.observe_zone("resume", t(at));
                }
            }
        }
    }

    fn judge(&mut self, series: Sid, gap_ns: i64, now: i64) -> GapVerdict {
        let Some(e) = self.covering(series, gap_ns) else {
            return GapVerdict::Unexpected;
        };
        if !e.overdue && e.mon.check(t(now)).is_some() {
            e.overdue = true;
        }
        if e.overdue {
            GapVerdict::Overdue { cause: e.cause }
        } else if e.mon.complete() {
            GapVerdict::Explained { cause: e.cause }
        } else {
            GapVerdict::Pending
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const S: i64 = 1_000_000_000;

    #[test]
    fn restart_explained_or_overdue() {
        let mut a = RestartAbsence::default();
        a.expect(7, 100 * S, 15 * S, 1);
        a.gap(7, 103 * S);
        assert_eq!(a.judge(7, 103 * S, 104 * S), GapVerdict::Pending);
        a.observed(7, 108 * S);
        assert_eq!(
            a.judge(7, 103 * S, 109 * S),
            GapVerdict::Explained { cause: 1 }
        );

        a.expect(8, 100 * S, 15 * S, 2);
        a.gap(8, 103 * S);
        assert_eq!(
            a.judge(8, 103 * S, 130 * S),
            GapVerdict::Overdue { cause: 2 }
        );
        a.observed(8, 131 * S);
        assert_eq!(
            a.judge(8, 103 * S, 131 * S),
            GapVerdict::Overdue { cause: 2 }
        );

        assert_eq!(a.judge(9, 103 * S, 131 * S), GapVerdict::Unexpected);
        a.gap(8, 500 * S);
        assert_eq!(a.judge(8, 500 * S, 501 * S), GapVerdict::Unexpected);
    }
}
