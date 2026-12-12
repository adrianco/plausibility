//! Planned drains: expected-zero windows (docs/spec/cold-path.md, "Planned
//! drains", ADR 18).
//!
//! A declared `shift_traffic` (or scale to zero) on `zone.<zone>` or
//! `<component>.<zone>` opens a window on the target's series; a
//! `restore_traffic` (or, for a scale to zero, a `scale_out`) on the same
//! target closes it. Inside the window, and for a settling time after it,
//! the cold flags a drain causes (`ZEROED`, flow `CORRUPT`, `COORDINATION`)
//! are not raised: each is written to `explanations.jsonl` as explained by
//! the drain, as restart gaps are. Each window also runs a
//! `ruvector-perception` `SequenceMonitor` for `drain -> restore` with the
//! declared deadline: a drain not restored in time is reported as an
//! absence (a forgotten drain).

use crate::cold::{ColdPath, GapRecord};
use crate::traits::{Sid, Topology};
use plausibility_corpus::SeriesId;
use plausibility_corpus::output::flags;
use ruvector_perception::SequenceMonitor;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

const SEC: i64 = 1_000_000_000;

/// Cold flags a drain explains on its target's series.
pub const DRAIN_BITS: u16 = flags::ZEROED | flags::CORRUPT | flags::COORDINATION;
/// Cold flags a drain explains on the same component in other zones (the
/// traffic it moved there makes their flow measures disagree).
pub const PEER_BITS: u16 = flags::CORRUPT;

/// How an action relates to drains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrainAction {
    /// Opens a window: `shift_traffic` (weight absent or 0), `scale_to_zero`,
    /// or `scale_in` to 0 replicas.
    Open { scale_to_zero: bool },
    /// Closes windows: `restore_traffic` (any), `scale_out` (scale to zero only).
    Close { scale_out: bool },
}

fn num(p: &Value, k: &str) -> Option<f64> {
    p.get(k).and_then(Value::as_f64)
}

/// Classify a control action (`TruthRecord::Action`'s `action` and `params`).
pub fn classify(action: &str, params: &Value) -> Option<DrainAction> {
    match action {
        "shift_traffic" if num(params, "weight").is_none_or(|w| w <= 0.0) => {
            Some(DrainAction::Open {
                scale_to_zero: false,
            })
        }
        "scale_to_zero" => Some(DrainAction::Open {
            scale_to_zero: true,
        }),
        "scale_in"
            if num(params, "replicas")
                .or_else(|| num(params, "to"))
                .is_some_and(|r| r <= 0.0) =>
        {
            Some(DrainAction::Open {
                scale_to_zero: true,
            })
        }
        "restore_traffic" => Some(DrainAction::Close { scale_out: false }),
        "scale_out" => Some(DrainAction::Close { scale_out: true }),
        _ => None,
    }
}

/// `zone.<z>` -> (None, z); `<component>.<z>` -> (Some(component), z).
pub fn parse_target(target: &str) -> Option<(Option<String>, String)> {
    let (a, z) = target.rsplit_once('.')?;
    if a.is_empty() || z.is_empty() {
        return None;
    }
    Some(((a != "zone").then(|| a.to_string()), z.to_string()))
}

/// One expected-zero window (read-only view: [`crate::ColdPath::drain_windows`]).
#[derive(Clone, Debug, Serialize)]
pub struct DrainWindow {
    /// Index in the window list.
    pub id: usize,
    /// The opening action (`shift_traffic`, `scale_to_zero`, `scale_in`).
    pub action: String,
    /// `zone.<zone>` or `<component>.<zone>`.
    pub target: String,
    pub zone: String,
    /// `None` for a whole-zone drain.
    pub component: Option<String>,
    /// Series of the target, and for a single service also of what it alone
    /// calls in its zone (all [`DRAIN_BITS`] explained).
    pub series: Vec<Sid>,
    /// Series of the other zones, which take the moved traffic
    /// ([`PEER_BITS`] explained while flows settle after the open and after
    /// the restore).
    pub peers: Vec<Sid>,
    pub opened_ns: i64,
    /// When a restore closed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_ns: Option<i64>,
    /// `opened_ns` + declared deadline (`params.deadline_s`, else the default).
    pub deadline_ns: i64,
    /// When the monitor reported the restore overdue (a forgotten drain).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overdue_ns: Option<i64>,
    #[serde(skip)]
    scale_to_zero: bool,
    /// Zero and sample counts of the target's series at the open, restored
    /// at the close: readings while drained are not evidence about how
    /// often a series reads zero.
    #[serde(skip)]
    snap: Vec<(Sid, u32, u32)>,
}

impl DrainWindow {
    /// Open (not yet restored) at `t`.
    pub fn open_at(&self, t: i64) -> bool {
        t >= self.opened_ns && self.closed_ns.is_none_or(|c| t < c)
    }
    /// Explains flags at `t`: open, or closed less than `settle_ns` ago.
    pub fn explains_at(&self, t: i64, settle_ns: i64) -> bool {
        t >= self.opened_ns && self.closed_ns.is_none_or(|c| t < c + settle_ns)
    }
    pub fn cause(&self) -> String {
        format!("{} {}", self.action, self.target)
    }
}

/// The drain gauge for one component instance (`plausibility_drain_active`,
/// `plausibility_drain_overdue`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DrainGauge {
    pub component: String,
    pub zone: String,
    pub active: bool,
    pub overdue: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct DrainStats {
    pub opened: u64,
    pub closed: u64,
    pub overdue: u64,
    /// Cold flags not raised because a drain explains them.
    pub flags_explained: BTreeMap<String, u64>,
    pub gaps_explained: u64,
}

#[derive(Default)]
pub struct Drains {
    pub windows: Vec<DrainWindow>,
    monitors: Vec<SequenceMonitor>,
    by_series: HashMap<Sid, Vec<usize>>,
    /// Bits explained in the current episode, per series (one explanation
    /// per flag episode).
    episode: HashMap<Sid, u16>,
    pub stats: DrainStats,
}

fn t(ns: i64) -> u64 {
    ns.max(0) as u64
}

impl Drains {
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &mut self,
        action: &str,
        target: &str,
        zone: String,
        component: Option<String>,
        series: Vec<Sid>,
        peers: Vec<Sid>,
        at: i64,
        deadline_ns: i64,
        scale_to_zero: bool,
    ) {
        // A repeated announcement of an open drain is the same drain.
        if self
            .windows
            .iter()
            .any(|w| w.target == target && w.closed_ns.is_none())
        {
            return;
        }
        let id = self.windows.len();
        for &s in series.iter().chain(&peers) {
            self.by_series.entry(s).or_default().push(id);
        }
        let mut mon = SequenceMonitor::new(vec!["drain".into(), "restore".into()], t(deadline_ns));
        mon.observe_zone("drain", t(at));
        self.monitors.push(mon);
        self.windows.push(DrainWindow {
            id,
            action: action.to_string(),
            target: target.to_string(),
            zone,
            component,
            series,
            peers,
            opened_ns: at,
            closed_ns: None,
            deadline_ns: at.saturating_add(deadline_ns),
            overdue_ns: None,
            scale_to_zero,
            snap: Vec::new(),
        });
        self.stats.opened += 1;
    }

    /// Close the open windows a restore of `target` ends. Returns their ids.
    pub fn close(&mut self, target: &str, scale_out: bool, at: i64) -> Vec<usize> {
        let Some((comp, zone)) = parse_target(target) else {
            return Vec::new();
        };
        let mut closed = Vec::new();
        for (w, mon) in self.windows.iter_mut().zip(&mut self.monitors) {
            if w.closed_ns.is_some() || (scale_out && !w.scale_to_zero) {
                continue;
            }
            // A zone restore also ends drains of single services in it.
            let hit = w.target == target || (comp.is_none() && w.zone == zone);
            if !hit {
                continue;
            }
            if w.overdue_ns.is_none() && mon.check(t(at)).is_some() {
                w.overdue_ns = Some(at);
                self.stats.overdue += 1;
            }
            mon.observe_zone("restore", t(at));
            w.closed_ns = Some(at);
            self.stats.closed += 1;
            closed.push(w.id);
        }
        closed
    }

    /// Check open windows' monitors. Returns windows newly overdue.
    pub fn check(&mut self, now: i64) -> Vec<usize> {
        let mut out = Vec::new();
        for (w, mon) in self.windows.iter_mut().zip(&self.monitors) {
            if w.closed_ns.is_none() && w.overdue_ns.is_none() && mon.check(t(now)).is_some() {
                w.overdue_ns = Some(now);
                self.stats.overdue += 1;
                out.push(w.id);
            }
        }
        out
    }

    /// The window explaining flags of `series` at `at`, if any, and the
    /// bits it explains: all of them up to `settle.0` after the restore,
    /// flow `CORRUPT` up to `settle.1` (flows take a relearn to agree again).
    pub fn explaining(
        &self,
        series: Sid,
        at: i64,
        settle: (i64, i64),
    ) -> Option<(&DrainWindow, u16)> {
        let ids = self.by_series.get(&series)?;
        ids.iter().rev().find_map(|&i| {
            let w = &self.windows[i];
            if !w.series.contains(&series) {
                // Peers: only while flows settle after the open and the restore.
                let near = |e: i64| at >= e && at < e.saturating_add(settle.1);
                return (near(w.opened_ns) || w.closed_ns.is_some_and(near))
                    .then_some((w, PEER_BITS));
            }
            if !w.explains_at(at, settle.0.max(settle.1)) {
                return None;
            }
            let mut bits = DRAIN_BITS;
            if !w.explains_at(at, settle.0) {
                bits &= flags::CORRUPT;
            }
            Some((w, bits))
        })
    }

    /// Whether `series` is inside an open drain window at `at` (as target).
    pub fn in_window(&self, series: Sid, at: i64) -> bool {
        self.by_series.get(&series).is_some_and(|ids| {
            ids.iter().any(|&i| {
                let w = &self.windows[i];
                w.open_at(at) && w.series.contains(&series)
            })
        })
    }

    /// Mask the explained bits out of `flags` for `series`; returns
    /// (window id, bits newly explained in this episode).
    pub fn mask(
        &mut self,
        series: Sid,
        f: &mut u16,
        now: i64,
        settle: (i64, i64),
    ) -> Option<(usize, u16)> {
        let Some((w, bits)) = self.explaining(series, now, settle) else {
            self.episode.remove(&series);
            return None;
        };
        let id = w.id;
        let hit = *f & bits;
        *f &= !bits;
        let ep = self.episode.entry(series).or_default();
        let new = hit & !*ep;
        *ep = hit;
        Some((id, new))
    }

    /// Gauges per component instance touched by any window, at `now`.
    /// `instances` lists the component instances of each zone (from the
    /// topology) so that a whole-zone drain sets every component's gauge.
    pub fn gauges(&self, now: i64, instances: &[(String, String)]) -> Vec<DrainGauge> {
        let mut g: BTreeMap<(String, String), (bool, bool)> = BTreeMap::new();
        for w in &self.windows {
            if now < w.opened_ns {
                continue;
            }
            let comps: Vec<String> = match &w.component {
                Some(c) => vec![c.clone()],
                None => instances
                    .iter()
                    .filter(|(_, z)| *z == w.zone)
                    .map(|(c, _)| c.clone())
                    .collect(),
            };
            let open = w.open_at(now);
            let overdue = open && w.overdue_ns.is_some_and(|o| now >= o);
            for c in comps {
                let e = g.entry((c, w.zone.clone())).or_default();
                e.0 |= open;
                e.1 |= overdue;
            }
        }
        g.into_iter()
            .map(|((component, zone), (active, overdue))| DrainGauge {
                component,
                zone,
                active,
                overdue,
            })
            .collect()
    }
}

impl Drains {
    /// Series with any window (targets and peers).
    pub(crate) fn tracked(&self) -> Vec<Sid> {
        let mut v: Vec<Sid> = self.by_series.keys().copied().collect();
        v.sort_unstable();
        v
    }
}

const FLAG_NAMES: [(u16, &str); 3] = [
    (flags::ZEROED, "zeroed"),
    (flags::CORRUPT, "corrupt"),
    (flags::COORDINATION, "coordination"),
];

impl ColdPath {
    fn series_label(&self, id: Sid) -> String {
        self.series
            .get(&id)
            .map(|s| format!("{}{{zone={}}}", s.info.name, s.info.zone))
            .unwrap_or_default()
    }

    /// At a drain's open, remember its target's zero counts; at its close,
    /// restore them (zeros read while drained do not make a series one that
    /// is often zero, which would disable hazard 2 on it for hours).
    fn drain_counts(&mut self, ids: &[usize], restored: bool) {
        for &i in ids {
            if restored {
                for &(sid, zeros, samples) in &self.drains.windows[i].snap {
                    if let Some(s) = self.series.get_mut(&sid) {
                        s.zeros = zeros;
                        s.samples = samples;
                        s.zero_run = 0;
                    }
                }
            } else {
                let snap = self.drains.windows[i]
                    .series
                    .iter()
                    .filter_map(|sid| self.series.get(sid).map(|s| (*sid, s.zeros, s.samples)))
                    .collect();
                self.drains.windows[i].snap = snap;
            }
        }
    }

    /// A control action from the context (Ctx::Control).
    pub(crate) fn drain_control(&mut self, action: &str, target: &str, at: i64, params: &Value) {
        let Some(kind) = classify(action, params) else {
            return;
        };
        match kind {
            DrainAction::Open { scale_to_zero } => {
                let Some((comp, zone)) = parse_target(target) else {
                    return;
                };
                // A single service's drain also empties what it alone
                // calls in its zone (downstream instances whose callers in
                // the zone are all drained).
                let mut drained: Vec<String> = comp.iter().cloned().collect();
                if comp.is_some() {
                    let mut comps: Vec<String> = self
                        .series
                        .values()
                        .filter(|s| s.info.zone == zone)
                        .map(|s| s.info.component.clone())
                        .collect();
                    comps.sort();
                    comps.dedup();
                    loop {
                        let before = drained.len();
                        for c in &comps {
                            if drained.contains(c) {
                                continue;
                            }
                            let callers = self.topo.callers(&format!("{c}.{zone}"));
                            let local: Vec<&String> = callers
                                .iter()
                                .filter(|i| i.ends_with(&format!(".{zone}")))
                                .collect();
                            if !local.is_empty()
                                && local
                                    .iter()
                                    .all(|i| drained.iter().any(|d| **i == format!("{d}.{zone}")))
                            {
                                drained.push(c.clone());
                            }
                        }
                        if drained.len() == before {
                            break;
                        }
                    }
                }
                let mut series = Vec::new();
                let mut peers = Vec::new();
                for (&id, s) in &self.series {
                    if s.ended || s.info.zone == "global" {
                        continue;
                    }
                    if s.info.zone != zone {
                        peers.push(id);
                    } else if comp.is_none() || drained.contains(&s.info.component) {
                        series.push(id);
                    }
                }
                series.sort_unstable();
                peers.sort_unstable();
                let deadline = num(params, "deadline_s")
                    .filter(|d| d.is_finite() && *d > 0.0)
                    .map_or(self.cfg.drain_deadline_ns, |d| (d * 1e9) as i64);
                let n = self.drains.windows.len();
                self.drains.open(
                    action,
                    target,
                    zone,
                    comp,
                    series,
                    peers,
                    at,
                    deadline,
                    scale_to_zero,
                );
                if self.drains.windows.len() > n {
                    self.drain_counts(&[n], false);
                }
            }
            DrainAction::Close { scale_out } => {
                let ids = self.drains.close(target, scale_out, at);
                self.drain_counts(&ids, true);
            }
        }
    }

    /// Per batch: report forgotten drains, and take the flags drains
    /// explain out of `out`, writing each to the explanations.
    pub(crate) fn drain_batch(&mut self, now: i64, out: &mut HashMap<Sid, u16>) {
        for i in self.drains.check(now) {
            let w = &self.drains.windows[i];
            let first = w.series.first().copied().unwrap_or(0);
            let rec = GapRecord {
                series: SeriesId(first),
                name: w.target.clone(),
                record: "drain",
                at_ns: now,
                gap_ns: w.opened_ns,
                verdict: "overdue".into(),
                cause_event: None,
                cause_action: Some(w.cause()),
            };
            self.gaps.push(rec);
        }
        if !self.cfg.drain_policy {
            return;
        }
        let settle = self.drain_settle();
        for sid in self.drains.tracked() {
            let mut f = out.get(&sid).copied().unwrap_or(0);
            let Some((wid, new)) = self.drains.mask(sid, &mut f, now, settle) else {
                continue;
            };
            if f == 0 {
                out.remove(&sid);
            } else {
                out.insert(sid, f);
            }
            for (bit, name) in FLAG_NAMES {
                if new & bit == 0 {
                    continue;
                }
                *self
                    .drains
                    .stats
                    .flags_explained
                    .entry(name.into())
                    .or_default() += 1;
                let w = &self.drains.windows[wid];
                let rec = GapRecord {
                    series: SeriesId(sid),
                    name: self.series_label(sid),
                    record: name,
                    at_ns: now,
                    gap_ns: w.opened_ns,
                    verdict: "explained".into(),
                    cause_event: None,
                    cause_action: Some(w.cause()),
                };
                self.gaps.push(rec);
            }
        }
    }

    /// A reported gap no restart explains: explained if a drain of the
    /// series covers it.
    pub(crate) fn drain_gap(&mut self, id: Sid, record: &'static str, at: i64, gap: i64) -> bool {
        if !self.cfg.drain_policy {
            return false;
        }
        let Some((w, _)) = self
            .drains
            .explaining(id, gap, self.drain_settle())
            .filter(|(w, _)| w.series.contains(&id))
        else {
            return false;
        };
        let cause = w.cause();
        self.stats.gaps_explained += 1;
        self.drains.stats.gaps_explained += 1;
        self.gaps.push(GapRecord {
            series: SeriesId(id),
            name: self.series_label(id),
            record,
            at_ns: at,
            gap_ns: gap,
            verdict: "explained".into(),
            cause_event: None,
            cause_action: Some(cause),
        });
        true
    }

    fn drain_settle(&self) -> (i64, i64) {
        (
            self.cfg.drain_settle_ns,
            // A flow disagreement starts within a rate window of the change
            // and ends at the relearn, `flow_relearn_ns` later.
            self.cfg.flow_relearn_ns + 2 * self.cfg.rate_window_ns,
        )
    }

    /// A staleness factor for a series scaled to zero by a drain (it stops
    /// reporting): covers the window up to its declared deadline plus the
    /// settling time, so the gap raises no `MISSING`; past the deadline,
    /// `MISSING` is raised again.
    pub(crate) fn drain_stale(&self, id: Sid, interval_ns: i64, now: i64) -> Option<u32> {
        if !self.cfg.drain_policy {
            return None;
        }
        let settle = self.cfg.drain_settle_ns;
        let w = self
            .drains
            .by_series
            .get(&id)?
            .iter()
            .map(|&i| &self.drains.windows[i])
            .find(|w| w.scale_to_zero && w.series.contains(&id) && w.explains_at(now, settle))?;
        let e = interval_ns.max(1);
        let span = w.deadline_ns - w.opened_ns + settle + 2 * e;
        Some(((span + e - 1) / e).clamp(1, u32::MAX as i64) as u32)
    }

    /// Whether a declared drain explains `id` at `now` (open, or within the
    /// settle time after its restore). The cold path then lifts the
    /// series' `max_step` in the published table: the step to zero and the
    /// step back are what a drain does, not corruption. Range bounds stay.
    pub(crate) fn drain_step(&self, id: Sid, now: i64) -> bool {
        if !self.cfg.drain_policy {
            return false;
        }
        let settle = self.cfg.drain_settle_ns;
        self.drains.by_series.get(&id).is_some_and(|ws| {
            ws.iter()
                .map(|&i| &self.drains.windows[i])
                .any(|w| w.series.contains(&id) && w.explains_at(now, settle))
        })
    }

    /// Every drain window declared so far, in order (read-only).
    pub fn drain_windows(&self) -> &[DrainWindow] {
        &self.drains.windows
    }

    /// Whether `series` is the target of a drain open at `now`.
    pub fn in_drain_window(&self, series: Sid, now: i64) -> bool {
        self.drains.in_window(series, now)
    }

    /// Drain gauges per component instance touched by a drain, at `now`.
    pub fn drain_gauges(&self, now: i64) -> Vec<DrainGauge> {
        let mut inst: Vec<(String, String)> = self
            .series
            .values()
            .filter(|s| s.info.zone != "global")
            .map(|s| (s.info.component.clone(), s.info.zone.clone()))
            .collect();
        inst.sort();
        inst.dedup();
        self.drains.gauges(now, &inst)
    }

    /// The drain gauges at `now` in Prometheus text exposition format
    /// (`plausibility_drain_active`, `plausibility_drain_overdue`).
    pub fn drain_exposition(&self, now: i64) -> String {
        exposition(&self.drain_gauges(now))
    }

    pub fn drain_stats(&self) -> &DrainStats {
        &self.drains.stats
    }
}

/// Prometheus text exposition of the drain gauges.
pub fn exposition(gauges: &[DrainGauge]) -> String {
    let mut s = String::new();
    s.push_str("# HELP plausibility_drain_active 1 while a declared drain (shift_traffic, scale to zero) of the component instance is open.\n");
    s.push_str("# TYPE plausibility_drain_active gauge\n");
    for g in gauges {
        s.push_str(&format!(
            "plausibility_drain_active{{component=\"{}\",zone=\"{}\"}} {}\n",
            g.component,
            g.zone,
            u8::from(g.active)
        ));
    }
    s.push_str("# HELP plausibility_drain_overdue 1 while an open drain is past its declared restore deadline.\n");
    s.push_str("# TYPE plausibility_drain_overdue gauge\n");
    for g in gauges {
        s.push_str(&format!(
            "plausibility_drain_overdue{{component=\"{}\",zone=\"{}\"}} {}\n",
            g.component,
            g.zone,
            u8::from(g.overdue)
        ));
    }
    s
}

/// Default restore deadline: the AI SRE contract's `max_duration_s` for
/// `shift_traffic` (contracts/sim/ai_sre.json).
pub const DEFAULT_DEADLINE_NS: i64 = 7200 * SEC;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classify_actions() {
        assert_eq!(
            classify("shift_traffic", &json!({"weight": 0.0})),
            Some(DrainAction::Open {
                scale_to_zero: false
            })
        );
        assert_eq!(classify("shift_traffic", &json!({"weight": 0.5})), None);
        assert_eq!(
            classify("shift_traffic", &Value::Null),
            Some(DrainAction::Open {
                scale_to_zero: false
            })
        );
        assert_eq!(
            classify("scale_in", &json!({"replicas": 0})),
            Some(DrainAction::Open {
                scale_to_zero: true
            })
        );
        assert_eq!(classify("scale_in", &json!({"by": 1})), None);
        assert_eq!(
            classify("restore_traffic", &Value::Null),
            Some(DrainAction::Close { scale_out: false })
        );
        assert_eq!(parse_target("zone.a"), Some((None, "a".into())));
        assert_eq!(
            parse_target("payment.b"),
            Some((Some("payment".into()), "b".into()))
        );
        assert_eq!(parse_target("nonsense"), None);
    }

    #[test]
    fn window_deadline_and_restore() {
        let mut d = Drains::default();
        d.open(
            "shift_traffic",
            "payment.a",
            "a".into(),
            Some("payment".into()),
            vec![1, 2],
            vec![3],
            100 * SEC,
            60 * SEC,
            false,
        );
        assert!(d.in_window(1, 120 * SEC));
        assert!(!d.in_window(3, 120 * SEC)); // a peer, not a target
        assert!(d.check(150 * SEC).is_empty());
        assert_eq!(d.check(170 * SEC), vec![0]);
        assert!(d.check(180 * SEC).is_empty()); // reported once
        let inst = [("payment".to_string(), "a".to_string())];
        assert_eq!(
            d.gauges(180 * SEC, &inst),
            vec![DrainGauge {
                component: "payment".into(),
                zone: "a".into(),
                active: true,
                overdue: true
            }]
        );
        assert_eq!(d.close("payment.a", false, 200 * SEC), vec![0]);
        assert!(!d.in_window(1, 200 * SEC));
        // Explained for the settling time after the restore.
        let mut f = flags::ZEROED | flags::MISSING;
        assert_eq!(
            d.mask(1, &mut f, 210 * SEC, (30 * SEC, 30 * SEC)),
            Some((0, flags::ZEROED))
        );
        assert_eq!(f, flags::MISSING);
        let mut f = flags::ZEROED;
        assert_eq!(
            d.mask(1, &mut f, 211 * SEC, (30 * SEC, 30 * SEC)),
            Some((0, 0))
        ); // same episode
        let mut f = flags::ZEROED | flags::COORDINATION | flags::CORRUPT;
        d.mask(3, &mut f, 210 * SEC, (30 * SEC, 30 * SEC));
        assert_eq!(f, flags::ZEROED | flags::COORDINATION); // peer: CORRUPT only
        let mut f = flags::CORRUPT;
        assert_eq!(d.mask(3, &mut f, 160 * SEC, (30 * SEC, 30 * SEC)), None); // peer: mid-drain
        assert_eq!(f, flags::CORRUPT);
        let mut f = flags::ZEROED;
        assert_eq!(d.mask(1, &mut f, 231 * SEC, (30 * SEC, 30 * SEC)), None);
        assert_eq!(f, flags::ZEROED);
        assert!(!d.gauges(300 * SEC, &inst)[0].active);
    }

    /// The interface a simulation uses: hand-written truth records only.
    #[test]
    fn drain_from_truth_actions() {
        use crate::{ColdConfig, ColdPath};
        use plausibility_corpus::{SeriesId, TruthRecord};
        let series = |id: u64, name: &str, zone: &str, comp: &str| TruthRecord::Series {
            series: SeriesId(id),
            name: name.into(),
            zone: zone.into(),
            component: comp.into(),
            signal: "metric".into(),
            metric_kind: "gauge".into(),
            expected_interval_ns: SEC,
            attrs: Default::default(),
        };
        let action = |action: &str, target: &str, at: i64, params: Value| TruthRecord::Action {
            controller: "operator".into(),
            action: action.into(),
            target: target.into(),
            at_ns: at,
            params,
        };
        let truth = vec![
            series(1, "payment.throughput_rps", "a", "payment"),
            series(2, "payment.throughput_rps", "b", "payment"),
            series(3, "fraud.throughput_rps", "a", "fraud"),
            action(
                "shift_traffic",
                "payment.a",
                10 * SEC,
                json!({"weight": 0.0, "deadline_s": 30}),
            ),
            action(
                "restore_traffic",
                "payment.a",
                60 * SEC,
                json!({"weight": 1.0}),
            ),
            action("shift_traffic", "zone.b", 70 * SEC, Value::Null),
        ];
        let mut cold = ColdPath::new(ColdConfig::default(), &truth);
        for t in 1..=100 {
            cold.batch(&[], t * SEC);
            let w = cold.drain_windows();
            match t {
                5 => assert!(w.is_empty() && !cold.in_drain_window(1, t * SEC)),
                20 => {
                    assert!(cold.in_drain_window(1, t * SEC));
                    assert!(!cold.in_drain_window(2, t * SEC) && !cold.in_drain_window(3, t * SEC));
                    assert_eq!(w[0].target, "payment.a");
                    assert_eq!(w[0].series, vec![1]);
                    assert_eq!(w[0].deadline_ns, 40 * SEC);
                }
                45 => assert_eq!(w[0].overdue_ns, Some(41 * SEC)),
                65 => {
                    assert!(!cold.in_drain_window(1, t * SEC));
                    assert_eq!(w[0].closed_ns, Some(60 * SEC));
                }
                80 => {
                    assert!(cold.in_drain_window(2, t * SEC));
                    assert_eq!(w[1].deadline_ns, 70 * SEC + DEFAULT_DEADLINE_NS);
                    let g = cold.drain_gauges(t * SEC);
                    assert!(
                        g.iter()
                            .any(|g| g.component == "payment" && g.zone == "b" && g.active)
                    );
                    assert!(
                        g.iter()
                            .any(|g| g.component == "payment" && g.zone == "a" && !g.active)
                    );
                }
                _ => {}
            }
        }
        assert_eq!(cold.drain_stats().overdue, 1);
        assert!(
            cold.gaps
                .iter()
                .any(|g| g.record == "drain" && g.verdict == "overdue")
        );
    }

    #[test]
    fn zone_restore_closes_service_drains() {
        let mut d = Drains::default();
        d.open(
            "shift_traffic",
            "zone.b",
            "b".into(),
            None,
            vec![1],
            vec![],
            0,
            600 * SEC,
            false,
        );
        d.open(
            "scale_to_zero",
            "fraud.b",
            "b".into(),
            Some("fraud".into()),
            vec![2],
            vec![],
            0,
            600 * SEC,
            true,
        );
        assert_eq!(d.close("fraud.b", true, 10 * SEC), vec![1]); // scale_out ends scale to zero only
        assert_eq!(d.close("zone.b", false, 20 * SEC), vec![0]);
        let inst = [
            ("api".to_string(), "b".to_string()),
            ("fraud".to_string(), "b".to_string()),
        ];
        let g = d.gauges(5 * SEC, &inst);
        assert!(g.iter().all(|g| g.active));
        let text = exposition(&g);
        assert!(text.contains("plausibility_drain_active{component=\"api\",zone=\"b\"} 1"));
    }
}
