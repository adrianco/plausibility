//! The cold path: micro-batches of hot-path output in, threshold tables out
//! (docs/spec/cold-path.md).

use crate::absence::RestartAbsence;
use crate::cluster::VectorClusterer;
use crate::coherence::SheafCoherence;
use crate::context::{Context, Ctx};
use crate::topology::GraphTopology;
use crate::traits::{Absence, Clusterer, Coherence, GapVerdict, SeriesInfo, Sid, Topology};
use plausibility_corpus::output::flags;
use plausibility_corpus::{OutputRecord, SeriesId, SeriesOverride, ThresholdTable, TruthRecord};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

const SEC: i64 = 1_000_000_000;

/// Tunables. Defaults are the values in docs/spec/cold-path.md.
#[derive(Clone, Debug)]
pub struct ColdConfig {
    /// Micro-batch length in stream time.
    pub batch_ns: i64,
    /// `cold_valid_until_ns = now + validity_ns` at publication.
    pub validity_ns: i64,
    /// Republish at least this often while up.
    pub republish_ns: i64,
    /// Extra staleness tolerance around a deploy restart.
    pub deploy_grace_ns: i64,
    /// Baseline samples before a series is judged.
    pub min_samples: u32,
    /// Consecutive zero readings before hazard 2.
    pub zero_run: u32,
    /// Mean edge energy to non-zero neighbours for hazard 2.
    pub zero_energy: f32,
    /// Peer disagreement (decades) for hazard 9.
    pub coord_decades: f32,
    /// Redundant-measure disagreement (decades) for hazard 4.
    pub redundant_decades: f32,
    /// Window for counter rates.
    pub rate_window_ns: i64,
    /// Relearn a flow baseline after this long flagged.
    pub flow_relearn_ns: i64,
    /// A flow disagreement is published only after it has lasted this long
    /// (a counter's rate lags a step in flow by up to `rate_window_ns`).
    pub flow_confirm_ns: i64,
    /// A coordination (value) disagreement is published only after it has
    /// lasted this long (a real change reaches the series' neighbours
    /// within seconds; a unit or scale error never does).
    pub coord_confirm_ns: i64,
    /// Cosine distance for template clusters.
    pub cluster_threshold: f32,
    pub check_zeroed: bool,
    pub check_coordination: bool,
    pub check_metadata: bool,
    pub check_redundant: bool,
    /// Raise staleness tolerance for announced deploys.
    pub deploy_policy: bool,
    /// Hazard 10 (degradation.rs).
    pub h10: crate::degradation::H10Config,
    /// Stuck-at values (stuck.rs).
    pub check_stuck: bool,
    /// Consecutive identical readings before a gauge is stuck.
    pub stuck_run: u32,
    /// A run starting this close to an attribute change is also coordination
    /// (at least two of the series' intervals).
    pub stuck_attrs_window_ns: i64,
    /// Planned drains (drain.rs): explain the cold flags a declared drain
    /// causes instead of raising them.
    pub drain_policy: bool,
    /// Flags stay explained this long after a drain is restored.
    pub drain_settle_ns: i64,
    /// Restore deadline when the drain declares none (`params.deadline_s`).
    pub drain_deadline_ns: i64,
}

impl Default for ColdConfig {
    fn default() -> Self {
        ColdConfig {
            batch_ns: SEC,
            validity_ns: 10 * SEC,
            republish_ns: 5 * SEC,
            deploy_grace_ns: 15 * SEC,
            min_samples: 8,
            zero_run: 2,
            zero_energy: 0.5,
            coord_decades: 1.0,
            redundant_decades: 0.1,
            rate_window_ns: 10 * SEC,
            flow_relearn_ns: 180 * SEC,
            flow_confirm_ns: 10 * SEC,
            coord_confirm_ns: 10 * SEC,
            cluster_threshold: 0.5,
            check_zeroed: true,
            check_coordination: true,
            check_metadata: true,
            check_redundant: true,
            deploy_policy: true,
            h10: crate::degradation::H10Config::default(),
            check_stuck: true,
            stuck_run: 10,
            stuck_attrs_window_ns: 10 * SEC,
            drain_policy: true,
            drain_settle_ns: 30 * SEC,
            drain_deadline_ns: crate::drain::DEFAULT_DEADLINE_NS,
        }
    }
}

/// A gauge measuring traffic through a component.
fn is_flow(s: &SeriesInfo) -> bool {
    s.is_gauge() && (s.name.ends_with(".throughput_rps") || s.name.ends_with(".load_rps"))
}

/// A rolling EWMA baseline that learns only when told to.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Baseline {
    pub(crate) v: f64,
    pub(crate) n: u32,
}

impl Baseline {
    fn learn(&mut self, x: f64, shift: f64) {
        if !x.is_finite() {
            return;
        }
        if self.n == 0 {
            self.v = x;
        } else {
            self.v += (x - self.v) / shift;
        }
        self.n = self.n.saturating_add(1);
    }
}

pub(crate) struct St {
    pub(crate) info: SeriesInfo,
    pub(crate) class: Option<u32>,
    pub(crate) last_v: f64,
    pub(crate) last_t: i64,
    pub(crate) has: bool,
    /// Consecutive zero readings.
    pub(crate) zero_run: u32,
    pub(crate) samples: u32,
    pub(crate) zeros: u32,
    /// Mean of non-zero readings (hazard 2).
    pub(crate) zb: Baseline,
    /// Mean of log10 of positive readings (hazard 9).
    pub(crate) lb: Baseline,
    /// Mean of log10 of the flow measure (hazard 4).
    pub(crate) rb: Baseline,
    /// Counter history for rates.
    pub(crate) hist: VecDeque<(i64, f64)>,
    pub(crate) flags: u16,
    pub(crate) deploy_until: i64,
    pub(crate) ended: bool,
    /// A host retire at this time: a later sample starts the series again.
    pub(crate) revive_after: i64,
    pub(crate) last_gap: Option<i64>,
    /// Since when the flow check has flagged this series.
    pub(crate) flow_flag_since: Option<i64>,
    /// Since when the coordination (value) check has found this series the
    /// odd one out.
    pub(crate) coord_since: Option<i64>,
    /// Hazard 10 state (degradation.rs).
    pub(crate) h10: crate::degradation::H10Series,
    /// Stuck-at state (stuck.rs).
    pub(crate) stuck: crate::stuck::StuckState,
}

impl St {
    fn new(info: SeriesInfo) -> Self {
        St {
            info,
            class: None,
            last_v: f64::NAN,
            last_t: i64::MIN,
            has: false,
            zero_run: 0,
            samples: 0,
            zeros: 0,
            zb: Baseline::default(),
            lb: Baseline::default(),
            rb: Baseline::default(),
            hist: VecDeque::new(),
            flags: 0,
            deploy_until: i64::MIN,
            ended: false,
            revive_after: i64::MAX,
            last_gap: None,
            flow_flag_since: None,
            coord_since: None,
            h10: crate::degradation::H10Series::default(),
            stuck: crate::stuck::StuckState::default(),
        }
    }
    pub(crate) fn active(&self, now: i64) -> bool {
        self.has
            && !self.ended
            && now.saturating_sub(self.last_t) <= 3 * self.info.interval_ns + 2 * SEC
    }
    fn rate(&self, window: i64) -> Option<f64> {
        let &(t1, v1) = self.hist.back()?;
        let &(t0, v0) = self.hist.iter().find(|(t, _)| t1 - t <= window)?;
        if t1 - t0 < window * 8 / 10 || v1 < v0 {
            return None;
        }
        Some((v1 - v0) / ((t1 - t0) as f64 / SEC as f64))
    }
}

/// One reported gap (a `missing` record, or the flagged sample after it).
#[derive(Clone, Debug, Serialize)]
pub struct GapRecord {
    pub series: SeriesId,
    pub name: String,
    pub record: &'static str,
    pub at_ns: i64,
    pub gap_ns: i64,
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause_event: Option<u64>,
    /// A declared control action (a planned drain, drain.rs), as
    /// `<action> <target>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause_action: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ColdStats {
    pub batches: u64,
    pub records: u64,
    pub tables: u64,
    pub series_flagged: BTreeMap<String, u64>,
    pub gaps_explained: u64,
    pub gaps_overdue: u64,
    pub gaps_unexpected: u64,
    pub template_clusters: u64,
    pub templates: u64,
    pub topology_nodes: u64,
    pub topology_edges: u64,
}

pub struct ColdPath {
    pub cfg: ColdConfig,
    /// Hazard 10: canaries, baselines and drift, state memory, feedback.
    pub h10: crate::degradation::Hazard10,
    ctx: Context,
    pub(crate) topo: GraphTopology,
    pub(crate) zero_eng: SheafCoherence,
    pub(crate) coord_eng: SheafCoherence,
    pub(crate) flow_eng: SheafCoherence,
    pub(crate) absence: RestartAbsence,
    pub(crate) clusterer: VectorClusterer,
    pub(crate) series: HashMap<Sid, St>,
    /// Planned drains (drain.rs).
    pub(crate) drains: crate::drain::Drains,
    /// Cached neighbour lists, cleared when the topology changes.
    zero_nbrs: HashMap<Sid, Vec<Sid>>,
    peers: HashMap<Sid, Vec<Sid>>,
    triads: Option<Vec<(Sid, Sid, Sid)>>,
    pub(crate) clusters: BTreeMap<SeriesId, u32>,
    /// Cluster ids published in the threshold table, one per (zone,
    /// component, template cluster): the hot path merges the series of one
    /// published cluster into one (hot-path.md section 2.2b), so
    /// near-duplicate templates are merged only within one source, never
    /// across zones or components.
    hot_clusters: BTreeMap<SeriesId, u32>,
    scoped_clusters: HashMap<(String, String, u32), u32>,
    base: Option<ThresholdTable>,
    base_changed: bool,
    pub(crate) version: u16,
    pub(crate) last_pub_ns: i64,
    /// Per series: cold flags, raised stale factor, `max_step` lifted.
    published: HashMap<Sid, (u16, Option<u32>, bool)>,
    pending_gaps: Vec<(Sid, &'static str, i64, i64)>,
    pub gaps: Vec<GapRecord>,
    pub stats: ColdStats,
}

impl ColdPath {
    pub fn new(cfg: ColdConfig, truth: &[TruthRecord]) -> Self {
        let threshold = cfg.cluster_threshold;
        ColdPath {
            h10: crate::degradation::Hazard10::new(&cfg),
            cfg,
            ctx: Context::from_truth(truth),
            topo: GraphTopology::default(),
            zero_eng: SheafCoherence::default(),
            coord_eng: SheafCoherence::default(),
            flow_eng: SheafCoherence::default(),
            absence: RestartAbsence::default(),
            clusterer: VectorClusterer::new(threshold),
            series: HashMap::new(),
            drains: crate::drain::Drains::default(),
            zero_nbrs: HashMap::new(),
            peers: HashMap::new(),
            triads: None,
            clusters: BTreeMap::new(),
            hot_clusters: BTreeMap::new(),
            scoped_clusters: HashMap::new(),
            base: None,
            base_changed: false,
            version: 0,
            last_pub_ns: i64::MIN,
            published: HashMap::new(),
            pending_gaps: Vec::new(),
            gaps: Vec::new(),
            stats: ColdStats::default(),
        }
    }

    /// A threshold table from the host (the input stream's `config` line).
    /// Returns the table to start the hot path with (cold path enabled).
    pub fn set_base(&mut self, t: &ThresholdTable) -> ThresholdTable {
        self.version = self.version.max(t.threshold_version);
        let mut b = t.clone();
        b.cold_enabled = true;
        b.threshold_version = self.version;
        self.base = Some(b.clone());
        self.base_changed = true;
        b
    }

    /// Context (topology, deploy events, control actions, attributes)
    /// learned after the start, as truth records (cold-path.md, "Inputs").
    pub fn add_context(&mut self, truth: &[TruthRecord]) {
        self.ctx.extend(truth);
    }

    /// The host's configuration class for a series (from its samples).
    /// Returns whether the series is known (declared in the topology); the
    /// class of an unknown series is not kept.
    pub fn note_class(&mut self, series: Sid, class: u32) -> bool {
        match self.series.get_mut(&series) {
            Some(s) => {
                if s.class.is_none() {
                    s.class = Some(class);
                }
                true
            }
            None => false,
        }
    }

    /// The host retired a series.
    pub fn retire(&mut self, series: Sid) {
        self.end_series(series);
    }

    /// The host retired a series at stream time `now`; a sample arriving
    /// later starts it again (as in the hot path, e.g. a component scaled
    /// to zero and back).
    pub fn retire_at(&mut self, series: Sid, now: i64) {
        self.end_series(series);
        if let Some(s) = self.series.get_mut(&series) {
            s.revive_after = now;
        }
    }

    fn end_series(&mut self, id: Sid) {
        if let Some(s) = self.series.get_mut(&id) {
            s.ended = true;
        }
        self.zero_eng.remove(id);
        self.coord_eng.remove(id);
        self.flow_eng.remove(id);
    }

    fn topology_changed(&mut self) {
        self.zero_nbrs.clear();
        self.peers.clear();
        self.triads = None;
    }

    fn apply_ctx(&mut self, c: Ctx) {
        match c {
            Ctx::Series(info) => {
                self.h10_series(&info);
                self.topo.add_series(&info);
                self.series.entry(info.id).or_insert_with(|| St::new(info));
                self.topology_changed();
            }
            Ctx::Edge { from, to, relation } => {
                self.topo.add_relation(&from, &to, &relation);
                self.topology_changed();
            }
            Ctx::Attrs {
                series,
                attrs,
                at_ns,
            } => {
                for id in series {
                    if let Some(s) = self.series.get_mut(&id) {
                        s.info.attrs.extend(attrs.clone());
                        s.stuck.attrs_changed_ns = Some(at_ns);
                    }
                }
            }
            Ctx::Deploy {
                id,
                event,
                series,
                start_ns,
                planned_end_ns,
            } => {
                let g = self.cfg.deploy_grace_ns;
                for sid in series {
                    let Some(s) = self.series.get_mut(&sid) else {
                        continue;
                    };
                    let e = s.info.interval_ns;
                    let until = match planned_end_ns {
                        Some(end) => end + g,
                        None => start_ns + g + 2 * e,
                    };
                    if event != "pod_replace" {
                        s.deploy_until = s.deploy_until.max(until);
                    }
                    if event == "process_restart" {
                        self.absence.expect(sid, start_ns, g + 2 * e, id);
                    }
                }
            }
            Ctx::Log { series, body } => {
                let c = self.clusterer.assign(&body);
                self.stats.templates += 1;
                let (zone, component) = match self.series.get(&series) {
                    Some(s) => (s.info.zone.clone(), s.info.component.clone()),
                    // Unknown source: a cluster of its own.
                    None => (format!("#{series}"), String::new()),
                };
                let next = self.scoped_clusters.len() as u32 + 1;
                let id = *self
                    .scoped_clusters
                    .entry((zone, component, c))
                    .or_insert(next);
                self.clusters.insert(SeriesId(series), c);
                self.hot_clusters.insert(SeriesId(series), id);
            }
            Ctx::SeriesEnd { series } => self.end_series(series),
            Ctx::Control {
                action,
                target,
                at_ns,
                params,
            } => {
                self.drain_control(&action, &target, at_ns, &params);
                self.h10_control(&action, &target);
            }
        }
    }

    fn observe(&mut self, id: Sid, t: i64, v: f64) {
        self.absence.observed(id, t);
        let Some(s) = self.series.get_mut(&id) else {
            return;
        };
        if !v.is_finite() {
            return;
        }
        s.samples = s.samples.saturating_add(1);
        if s.info.is_gauge() {
            s.stuck.observe(s.has.then_some(s.last_v), v, t);
        }
        if v == 0.0 {
            s.zeros = s.zeros.saturating_add(1);
            s.zero_run = s.zero_run.saturating_add(1);
        } else {
            s.zero_run = 0;
        }
        if s.info.is_counter() {
            if s.has && v < s.last_v {
                s.hist.clear();
            }
            s.hist.push_back((t, v));
            while s.hist.len() > 2 && t - s.hist[1].0 >= self.cfg.rate_window_ns {
                s.hist.pop_front();
            }
        }
        // Baselines learn only while the series is coherent.
        if v != 0.0 && s.flags & flags::ZEROED == 0 {
            s.zb.learn(v, 32.0);
        }
        if v > 0.0 && s.flags & flags::COORDINATION == 0 {
            s.lb.learn(v.log10(), 32.0);
        }
        s.last_v = v;
        s.last_t = t;
        s.has = true;
    }

    fn ingest(&mut self, r: &OutputRecord) {
        self.stats.records += 1;
        match r {
            OutputRecord::Sample {
                series,
                event_ns,
                arrival_ns,
                seq,
                value,
                verdict,
            } => {
                self.h10_sample(
                    series.0,
                    *event_ns,
                    *arrival_ns,
                    *seq,
                    *value,
                    verdict.flags,
                );
                if let Some(s) = self.series.get_mut(&series.0)
                    && s.ended
                    && *arrival_ns > s.revive_after
                {
                    s.ended = false;
                    s.revive_after = i64::MAX;
                }
                if verdict.flags & flags::MISSING != 0 {
                    let gap = self.series.get(&series.0).and_then(|s| s.last_gap);
                    self.pending_gaps.push((
                        series.0,
                        "sample",
                        *arrival_ns,
                        gap.unwrap_or(*arrival_ns),
                    ));
                }
                self.observe(series.0, *arrival_ns, *value);
            }
            OutputRecord::Run {
                series,
                value,
                last_ns,
                verdict,
                ..
            } => {
                self.h10_flags(series.0, verdict.flags);
                self.observe(series.0, *last_ns, *value)
            }
            OutputRecord::Summary {
                series,
                last,
                last_ns,
                verdict,
                ..
            } => {
                self.h10_flags(series.0, verdict.flags);
                self.observe(series.0, *last_ns, *last)
            }
            OutputRecord::Missing {
                series,
                deadline_ns,
                ..
            } => {
                self.absence.gap(series.0, *deadline_ns);
                if let Some(s) = self.series.get_mut(&series.0) {
                    s.last_gap = Some(*deadline_ns);
                }
                self.pending_gaps
                    .push((series.0, "missing", *deadline_ns, *deadline_ns));
            }
        }
    }

    /// Process one micro-batch ending at `now`. Returns a table to publish,
    /// if any.
    pub fn batch(&mut self, records: &[OutputRecord], now: i64) -> Option<ThresholdTable> {
        self.stats.batches += 1;
        for c in self.ctx.release(now) {
            self.apply_ctx(c);
        }
        for r in records {
            self.ingest(r);
        }
        let mut new_flags: HashMap<Sid, u16> = HashMap::new();
        if self.cfg.check_zeroed {
            self.check_zeroed(now, &mut new_flags);
        }
        if self.cfg.check_coordination {
            self.check_coordination(now, &mut new_flags);
        }
        if self.cfg.check_metadata {
            self.check_metadata(now, &mut new_flags);
        }
        if self.cfg.check_redundant {
            self.check_redundant(now, &mut new_flags);
        }
        self.check_degradation(now, &mut new_flags);
        if self.cfg.check_stuck {
            self.check_stuck(now, &mut new_flags);
        }
        self.drain_batch(now, &mut new_flags);
        for (id, s) in self.series.iter_mut() {
            let f = new_flags.get(id).copied().unwrap_or(0);
            if f & !s.flags != 0 {
                for (bit, name) in [
                    (flags::ZEROED, "zeroed"),
                    (flags::CORRUPT, "corrupt"),
                    (flags::COORDINATION, "coordination"),
                    (flags::DEGRADATION, "degradation"),
                ] {
                    if f & bit != 0 && s.flags & bit == 0 {
                        *self.stats.series_flagged.entry(name.into()).or_default() += 1;
                    }
                }
            }
            s.flags = f;
        }
        self.judge_gaps(now, false);
        self.publish(now)
    }

    fn check_zeroed(&mut self, now: i64, out: &mut HashMap<Sid, u16>) {
        let min = self.cfg.min_samples;
        let eligible = |s: &St| s.info.is_gauge() && s.active(now) && s.zb.n >= min && s.zb.v > 0.0;
        let ids: Vec<Sid> = self
            .series
            .iter()
            .filter(|(_, s)| eligible(s))
            .map(|(&id, _)| id)
            .collect();
        for &id in &ids {
            let s = &self.series[&id];
            self.zero_eng.set_state(id, (s.last_v / s.zb.v) as f32);
        }
        for &id in &ids {
            if !self.zero_nbrs.contains_key(&id) {
                // Upstream and downstream, not other zones: a zone whose
                // traffic was shifted away reads zero everywhere, rightly.
                let mut n: Vec<Sid> = self
                    .topo
                    .colocated(id)
                    .into_iter()
                    .filter(|x| self.series.get(x).is_some_and(|s| s.info.is_gauge()))
                    .collect();
                n.extend(
                    self.topo
                        .adjacent(id)
                        .into_iter()
                        .filter(|x| self.series.get(x).is_some_and(|s| is_flow(&s.info))),
                );
                n.sort_unstable();
                n.dedup();
                self.zero_nbrs.insert(id, n);
            }
            for &n in &self.zero_nbrs[&id] {
                self.zero_eng.relate(id, n);
            }
        }
        let candidates: Vec<Sid> = ids
            .iter()
            .copied()
            .filter(|id| {
                let s = &self.series[id];
                s.last_v == 0.0
                    && s.zero_run >= self.cfg.zero_run
                    && (s.zeros - s.zero_run.min(s.zeros)) * 20 < s.samples
            })
            .collect();
        if candidates.is_empty() {
            return;
        }
        let e = self.zero_eng.energies();
        let key = |a: Sid, b: Sid| if a <= b { (a, b) } else { (b, a) };
        for id in candidates {
            let (mut sum, mut k, mut flowing) = (0.0f32, 0u32, false);
            for &n in &self.zero_nbrs[&id] {
                let Some(ns) = self.series.get(&n) else {
                    continue;
                };
                if !eligible(ns) || ns.last_v / ns.zb.v < 0.5 {
                    continue;
                }
                if let Some(en) = e.get(&key(id, n)) {
                    sum += en;
                    k += 1;
                    flowing |= is_flow(&ns.info);
                }
            }
            // Traffic still flows through here (a non-zero flow neighbour)
            // and the neighbours disagree with the zero.
            if flowing && k >= 1 && sum / k as f32 >= self.cfg.zero_energy {
                *out.entry(id).or_default() |= flags::ZEROED;
            }
        }
    }

    pub(crate) fn peer_list(&mut self, id: Sid) -> Vec<Sid> {
        if let Some(p) = self.peers.get(&id) {
            return p.clone();
        }
        let p = self.topo.peers(id);
        self.peers.insert(id, p.clone());
        p
    }

    fn check_coordination(&mut self, now: i64, out: &mut HashMap<Sid, u16>) {
        let min = self.cfg.min_samples;
        let ok = |s: &St| {
            // Gauges only: cumulative counters differ across zones by
            // their start time and reset at restarts, so their absolute
            // levels say nothing about units.
            s.active(now) && s.info.is_gauge() && s.lb.n >= min && s.last_v > 0.0
        };
        let ids: Vec<Sid> = self
            .series
            .iter()
            .filter(|(_, s)| ok(s))
            .map(|(&id, _)| id)
            .collect();
        for &id in &ids {
            let s = &self.series[&id];
            self.coord_eng
                .set_state(id, (s.last_v.log10() - s.lb.v) as f32);
        }
        let mut groups: Vec<(Sid, Vec<Sid>)> = Vec::new();
        for &id in &ids {
            let p: Vec<Sid> = self
                .peer_list(id)
                .into_iter()
                .filter(|p| self.series.get(p).is_some_and(ok))
                .collect();
            for &q in &p {
                self.coord_eng.relate(id, q);
            }
            if p.len() >= 2 {
                groups.push((id, p));
            }
        }
        let mut odd = HashSet::new();
        if groups.is_empty() {
            for s in self.series.values_mut() {
                s.coord_since = None;
            }
            return;
        }
        let e = self.coord_eng.energies();
        let key = |a: Sid, b: Sid| if a <= b { (a, b) } else { (b, a) };
        let far = self.cfg.coord_decades * self.cfg.coord_decades;
        let near = far / 4.0;
        for (id, p) in groups {
            let all_far = p
                .iter()
                .all(|&q| e.get(&key(id, q)).is_some_and(|&x| x >= far));
            let peers_agree = p.iter().enumerate().any(|(i, &a)| {
                p[i + 1..]
                    .iter()
                    .any(|&b| e.get(&key(a, b)).is_some_and(|&x| x < near))
            });
            // A unit or scale error moves one series alone; a real change
            // (an outage) moves its component's other signals too.
            // At least one colocated gauge must be judged, and every judged
            // one must sit near its own baseline (a gauge that fell to zero
            // is not quiet).
            let local_quiet = || {
                let mut judged = 0;
                for n in self.topo.colocated(id) {
                    let Some(s) = self.series.get(&n) else {
                        continue;
                    };
                    if !(s.active(now) && s.info.is_gauge() && s.lb.n >= min) {
                        continue;
                    }
                    if s.last_v <= 0.0 || (s.last_v.log10() - s.lb.v).abs() >= 0.3 {
                        return false;
                    }
                    judged += 1;
                }
                judged > 0
            };
            if all_far && peers_agree && local_quiet() {
                odd.insert(id);
            }
        }
        // Published once the series has been the odd one out for
        // `coord_confirm_ns`: at an outage's onset one signal (latency)
        // moves first and its neighbours follow within seconds.
        let confirm = self.cfg.coord_confirm_ns;
        for (&id, s) in self.series.iter_mut() {
            if odd.contains(&id) {
                let since = *s.coord_since.get_or_insert(now);
                if now - since >= confirm {
                    *out.entry(id).or_default() |= flags::COORDINATION;
                }
            } else {
                s.coord_since = None;
            }
        }
    }

    fn check_metadata(&mut self, now: i64, out: &mut HashMap<Sid, u16>) {
        let mut by_name: HashMap<&str, Vec<Sid>> = HashMap::new();
        for (&id, s) in &self.series {
            if s.active(now) {
                by_name.entry(s.info.name.as_str()).or_default().push(id);
            }
        }
        for ids in by_name.values() {
            if ids.len() < 3 {
                continue;
            }
            for key in ["agent_version", "schema_version", "unit"] {
                let mut count: HashMap<&str, usize> = HashMap::new();
                for id in ids {
                    if let Some(v) = self.series[id].info.attrs.get(key) {
                        *count.entry(v.as_str()).or_default() += 1;
                    }
                }
                let Some((&maj, &n)) = count
                    .iter()
                    .max_by_key(|(v, n)| (**n, std::cmp::Reverse(**v)))
                else {
                    continue;
                };
                if n < 2 || n * 2 <= ids.len() {
                    continue;
                }
                for id in ids {
                    if self.series[id]
                        .info
                        .attrs
                        .get(key)
                        .is_some_and(|v| v != maj)
                    {
                        *out.entry(*id).or_default() |= flags::COORDINATION;
                    }
                }
            }
        }
    }

    /// Flow triads (requests counter, own throughput, upstream throughput).
    fn flow_triads(&mut self) -> Vec<(Sid, Sid, Sid)> {
        if let Some(t) = &self.triads {
            return t.clone();
        }
        let mut instances: Vec<(String, String)> = self
            .series
            .values()
            .filter(|s| !s.ended)
            .map(|s| (s.info.instance(), s.info.component.clone()))
            .collect();
        instances.sort();
        instances.dedup();
        let mut v = Vec::new();
        for (inst, comp) in instances {
            let req = self
                .topo
                .series_of(&inst, &format!("{comp}.requests_total"));
            let thr = self
                .topo
                .series_of(&inst, &format!("{comp}.throughput_rps"));
            let (Some(&r), Some(&t)) = (req.first(), thr.first()) else {
                continue;
            };
            let up = self.topo.callers(&inst).into_iter().find_map(|c| {
                let cc = c.split('.').next().unwrap_or_default().to_string();
                self.topo
                    .series_of(&c, &format!("{cc}.throughput_rps"))
                    .first()
                    .copied()
                    .or_else(|| {
                        self.topo
                            .series_of(&c, &format!("{cc}.load_rps"))
                            .first()
                            .copied()
                    })
            });
            if let Some(u) = up {
                v.push((r, t, u));
            }
        }
        self.triads = Some(v.clone());
        v
    }

    fn check_redundant(&mut self, now: i64, out: &mut HashMap<Sid, u16>) {
        let triads = self.flow_triads();
        if triads.is_empty() {
            return;
        }
        let window = self.cfg.rate_window_ns;
        // Current flow measure per node: a counter's rate, a gauge's value.
        let mut flow: HashMap<Sid, f64> = HashMap::new();
        for &(r, t, u) in &triads {
            for id in [r, t, u] {
                if flow.contains_key(&id) {
                    continue;
                }
                let Some(s) = self.series.get(&id) else {
                    continue;
                };
                if !s.active(now) {
                    continue;
                }
                let x = if s.info.is_counter() {
                    s.rate(window)
                } else {
                    Some(s.last_v)
                };
                if let Some(x) = x.filter(|x| *x > 0.0 && x.is_finite()) {
                    flow.insert(id, x.log10());
                }
            }
        }
        let min = self.cfg.min_samples;
        let ready = |id: &Sid, series: &HashMap<Sid, St>, flow: &HashMap<Sid, f64>| {
            flow.contains_key(id) && series.get(id).is_some_and(|s| s.rb.n >= min)
        };
        for (&id, &x) in &flow {
            let s = &self.series[&id];
            if s.rb.n >= min {
                self.flow_eng.set_state(id, (x - s.rb.v) as f32);
            }
        }
        let mut judged = Vec::new();
        for &(r, t, u) in &triads {
            if [r, t, u].iter().all(|id| ready(id, &self.series, &flow)) {
                self.flow_eng.relate(r, t);
                self.flow_eng.relate(r, u);
                self.flow_eng.relate(t, u);
                judged.push((r, t, u));
            }
        }
        let mut flagged = HashSet::new();
        if !judged.is_empty() {
            let e = self.flow_eng.energies();
            let key = |a: Sid, b: Sid| if a <= b { (a, b) } else { (b, a) };
            let far = self.cfg.redundant_decades * self.cfg.redundant_decades;
            let near = far / 4.0;
            let en = |a, b| e.get(&key(a, b)).copied().unwrap_or(0.0);
            for (r, t, u) in judged {
                let (rt, ru, tu) = (en(r, t), en(r, u), en(t, u));
                if rt >= far && ru >= far && tu < near {
                    flagged.insert(r);
                } else if rt >= far && tu >= far && ru < near {
                    flagged.insert(t);
                }
            }
        }
        // Published once the disagreement has lasted `flow_confirm_ns`: a
        // step in flow (an outage's onset, a restore) shows first in the
        // gauges and reaches a counter's rate over the next rate window,
        // which is not corruption.
        // A disagreement that lasts longer than `flow_relearn_ns` is taken
        // as a new normal: the baseline starts again (bounds the cost of a
        // lasting change in how flows relate, e.g. after a traffic shift).
        for (&id, s) in self.series.iter_mut() {
            if flagged.contains(&id) {
                let since = *s.flow_flag_since.get_or_insert(now);
                if now - since >= self.cfg.flow_confirm_ns {
                    *out.entry(id).or_default() |= flags::CORRUPT;
                }
                if now - since >= self.cfg.flow_relearn_ns {
                    s.rb = Baseline::default();
                    s.flow_flag_since = None;
                }
            } else {
                s.flow_flag_since = None;
            }
        }
        // Learn flow baselines while coherent (once per batch): only a
        // measure whose whole triad is reporting, so that a rate decaying
        // after its partners stopped (a scale to zero) is not learned.
        let complete: HashSet<Sid> = triads
            .iter()
            .filter(|(r, t, u)| [r, t, u].iter().all(|id| flow.contains_key(id)))
            .flat_map(|&(r, t, u)| [r, t, u])
            .collect();
        for (id, x) in flow {
            if !flagged.contains(&id)
                && complete.contains(&id)
                && let Some(s) = self.series.get_mut(&id)
            {
                s.rb.learn(x, 16.0);
            }
        }
    }

    fn judge_gaps(&mut self, now: i64, last: bool) {
        let pending = std::mem::take(&mut self.pending_gaps);
        for (id, record, at, gap) in pending {
            let v = self.absence.judge(id, gap, now);
            if v == GapVerdict::Unexpected && self.drain_gap(id, record, at, gap) {
                continue;
            }
            let (verdict, cause) = match v {
                GapVerdict::Pending if !last => {
                    self.pending_gaps.push((id, record, at, gap));
                    continue;
                }
                GapVerdict::Pending => ("pending", None),
                GapVerdict::Explained { cause } => ("explained", Some(cause)),
                GapVerdict::Overdue { cause } => ("overdue", Some(cause)),
                GapVerdict::Unexpected => ("unexpected", None),
            };
            match verdict {
                "explained" => self.stats.gaps_explained += 1,
                "overdue" => self.stats.gaps_overdue += 1,
                _ => self.stats.gaps_unexpected += 1,
            }
            self.gaps.push(GapRecord {
                series: SeriesId(id),
                name: self
                    .series
                    .get(&id)
                    .map(|s| format!("{}{{zone={}}}", s.info.name, s.info.zone))
                    .unwrap_or_default(),
                record,
                at_ns: at,
                gap_ns: gap,
                verdict: verdict.into(),
                cause_event: cause,
                cause_action: None,
            });
        }
    }

    /// Close out: judge remaining gaps and fill in statistics.
    pub fn finish(&mut self, now: i64) {
        self.judge_gaps(now, true);
        self.stats.template_clusters = self.clusterer.cluster_count() as u64;
        self.stats.topology_nodes = self.topo.node_count() as u64;
        self.stats.topology_edges = self.topo.edge_count() as u64;
    }

    fn stale_override(&self, s: &St, now: i64) -> Option<u32> {
        if let Some(f) = self.drain_stale(s.info.id, s.info.interval_ns, now) {
            return Some(f);
        }
        if !self.cfg.deploy_policy || now >= s.deploy_until {
            return None;
        }
        let e = s.info.interval_ns.max(1);
        let need = (self.cfg.deploy_grace_ns + 2 * e + e - 1) / e;
        Some(need.clamp(1, u32::MAX as i64) as u32)
    }

    fn publish(&mut self, now: i64) -> Option<ThresholdTable> {
        let base = self.base.as_ref()?;
        let mut desired: HashMap<Sid, (u16, Option<u32>, bool)> = HashMap::new();
        for (&id, s) in &self.series {
            if s.ended || s.class.is_none() {
                continue;
            }
            desired.insert(
                id,
                (
                    s.flags,
                    self.stale_override(s, now),
                    self.drain_step(id, now),
                ),
            );
        }
        let due = self.last_pub_ns == i64::MIN || now - self.last_pub_ns >= self.cfg.republish_ns;
        if !due && !self.base_changed && desired == self.published {
            return None;
        }
        if self.version == u16::MAX {
            // Out of versions: stop publishing; the hot path will report
            // the cold checks as UNCHECKED once validity lapses (fail-open).
            return None;
        }
        self.version += 1;
        let mut t = base.clone();
        t.threshold_version = self.version;
        t.cold_enabled = true;
        let until = now + self.cfg.validity_ns;
        for (&id, &(f, sf, lift_step)) in &desired {
            let s = &self.series[&id];
            let class = s.class.unwrap_or(0);
            let mut o = base
                .series
                .get(&SeriesId(id))
                .or_else(|| base.classes.get(&plausibility_corpus::ClassId(class)))
                .cloned()
                .unwrap_or_else(SeriesOverride::default);
            if let Some(sf) = sf {
                let cur = o.stale_factor.unwrap_or(base.default.stale_factor);
                o.stale_factor = Some(cur.max(sf));
            }
            if lift_step {
                o.max_step = Some(f64::INFINITY);
            }
            o.cold_flags = Some(f);
            o.cold_valid_until_ns = Some(until);
            t.series.insert(SeriesId(id), o);
        }
        t.clusters = self.hot_clusters.clone();
        self.published = desired;
        self.last_pub_ns = now;
        self.base_changed = false;
        self.stats.tables += 1;
        Some(t)
    }
}
