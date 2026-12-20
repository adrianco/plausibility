//! Stuck-at values (docs/spec/cold-path.md, "Stuck-at values"; ADR 17,
//! case 11): a gauge that normally varies keeps reporting exactly the same
//! value, on time and in range, while related series keep moving. Typical
//! cause: a relabel or agent change leaves the old series emitting its last
//! value while the live data goes elsewhere.
//!
//! It is the sibling of hazard 2 (zeroed) for a non-zero value. It raises
//! `DEGRADATION` (the sensor no longer tracks what it measures), and also
//! `COORDINATION` when the run began together with a change to the series'
//! own attributes (the change and the series' consumers disagree).

use crate::cold::ColdPath;
use crate::traits::{Sid, Topology};
use plausibility_corpus::output::flags;
use std::collections::HashMap;

/// Per-series bookkeeping, held in the cold path's series table.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StuckState {
    /// Consecutive readings equal to the one before.
    pub(crate) same_run: u32,
    /// Readings equal to the one before, in total.
    pub(crate) same_total: u32,
    /// Readings compared.
    pub(crate) compared: u32,
    /// When the current run of equal readings began.
    pub(crate) run_start_ns: i64,
    /// When the series' attributes last changed (`Attrs` context).
    pub(crate) attrs_changed_ns: Option<i64>,
}

impl StuckState {
    pub(crate) fn observe(&mut self, prev: Option<f64>, v: f64, t: i64) {
        let Some(p) = prev else {
            self.run_start_ns = t;
            return;
        };
        self.compared = self.compared.saturating_add(1);
        if p.to_bits() == v.to_bits() {
            if self.same_run == 0 {
                self.run_start_ns = t;
            }
            self.same_run = self.same_run.saturating_add(1);
            self.same_total = self.same_total.saturating_add(1);
        } else {
            self.same_run = 0;
        }
    }

    /// The series normally varies: under 5% of its readings outside the
    /// current run repeated the one before.
    fn varies(&self, min: u32) -> bool {
        let before = self.compared.saturating_sub(self.same_run);
        let repeats = self.same_total.saturating_sub(self.same_run);
        before >= min && repeats * 20 < before
    }

    fn moving(&self) -> bool {
        self.same_run == 0
    }
}

impl ColdPath {
    pub(crate) fn check_stuck(&mut self, now: i64, out: &mut HashMap<Sid, u16>) {
        let min = self.cfg.min_samples;
        let run = self.cfg.stuck_run;
        let candidates: Vec<Sid> = self
            .series
            .iter()
            .filter(|(_, s)| {
                s.info.is_gauge()
                    && s.info.signal == "metric"
                    && s.active(now)
                    // Zero is hazard 2's: a zero run is judged by the zeroed check.
                    && s.last_v != 0.0
                    && s.stuck.same_run >= run
                    && s.stuck.varies(min)
            })
            .map(|(&id, _)| id)
            .collect();
        for id in candidates {
            let mut related = self.topo.colocated(id);
            related.extend(self.topo.adjacent(id));
            related.extend(self.peer_list(id));
            related.retain(|&n| n != id);
            let moving = related.iter().any(|n| {
                self.series.get(n).is_some_and(|ns| {
                    ns.info.is_gauge()
                        && ns.active(now)
                        && ns.stuck.varies(min)
                        && ns.stuck.moving()
                })
            });
            if !moving {
                continue;
            }
            let s = &self.series[&id];
            let mut f = flags::DEGRADATION;
            // A run is first seen at its second equal reading, one interval
            // after the change: the window is at least two intervals.
            let window = self.cfg.stuck_attrs_window_ns.max(2 * s.info.interval_ns);
            if s.stuck
                .attrs_changed_ns
                .is_some_and(|a| (s.stuck.run_start_ns - a).abs() <= window)
            {
                f |= flags::COORDINATION;
            }
            *out.entry(id).or_default() |= f;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_and_variation() {
        let mut s = StuckState::default();
        let mut prev = None;
        for (i, v) in [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0]
            .into_iter()
            .enumerate()
        {
            s.observe(prev, v, i as i64);
            prev = Some(v);
        }
        assert!(s.varies(8) && s.moving());
        for i in 10..20 {
            s.observe(prev, 10.0, i);
        }
        assert_eq!(s.same_run, 10);
        assert_eq!(s.run_start_ns, 10);
        assert!(s.varies(8), "a run does not count against variation");
        assert!(!s.moving());
    }

    #[test]
    fn constant_series_never_varies() {
        let mut s = StuckState::default();
        for i in 0..40 {
            s.observe((i > 0).then_some(3.0), 3.0, i);
        }
        assert!(!s.varies(8));
    }
}
