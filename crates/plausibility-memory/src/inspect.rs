//! Read-only snapshots of the cold path and the ruVector state behind it
//! (feature `inspect`, ADR 17). Taken between steps; allocate freely.

use crate::cold::ColdPath;
use crate::traits::{Clusterer, Coherence, Sid, Topology};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize)]
pub struct ColdView {
    /// Last threshold table published by the cold path, and when.
    pub table_version: u16,
    pub last_publish_ns: Option<i64>,
    pub series: Vec<SeriesState>,
    /// `ruvector-graph`: node and edge counts, and each series' relations.
    pub topology: TopologyView,
    /// `prime-radiant`: one sheaf coherence engine per check.
    pub coherence: BTreeMap<&'static str, EngineView>,
    /// `ruvector-perception`: restart expectations (`stop -> gap -> resume`).
    pub absence: Vec<ExpectationView>,
    /// `ruvector-core` HNSW template clusters.
    pub clusters: ClusterView,
    /// Hazard 10: canaries and paths flagged through them.
    pub canaries: Vec<CanaryView>,
    pub paths_flagged: BTreeMap<String, i64>,
    /// Gap verdicts so far.
    pub gaps: Vec<crate::cold::GapRecord>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SeriesState {
    pub id: String,
    pub name: String,
    pub zone: String,
    pub attrs: BTreeMap<String, String>,
    /// Cold-path flags as last decided.
    pub flags: u16,
    pub samples: u32,
    pub last_value: Option<f64>,
    pub zero_run: u32,
    /// Learned baselines: mean of non-zero readings (hazard 2), mean log10
    /// (hazard 9), mean log10 of the flow measure (hazard 4).
    pub zero_baseline: Baseline,
    pub level_baseline: Baseline,
    pub flow_baseline: Baseline,
    /// Explained-gap window from an announced deploy.
    pub deploy_until_ns: Option<i64>,
    /// `ruvector-cusum` drift trackers (hazard 10), by metric.
    pub drift: Vec<DriftView>,
    pub drift_flag_until_ns: Option<i64>,
    pub value_alarm_ns: Option<i64>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Baseline {
    pub mean: f64,
    pub n: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct DriftView {
    pub metric: &'static str,
    /// `learning` until a baseline is admitted, then `tracking`.
    pub phase: &'static str,
    pub learning_samples: usize,
    pub mean: Option<f64>,
    pub sigma: Option<f64>,
    pub upper: Option<f64>,
    pub lower: Option<f64>,
    pub h: Option<f64>,
    pub last_z: f64,
    pub alarms: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct TopologyView {
    pub nodes: usize,
    pub edges: usize,
    pub relations: Vec<Relations>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Relations {
    pub id: String,
    pub colocated: Vec<String>,
    pub adjacent: Vec<String>,
    pub peers: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EngineView {
    pub nodes: Vec<(String, f32)>,
    /// `(a, b, energy)`; energy is `(x_a - x_b)^2` on identity restrictions.
    pub edges: Vec<(String, String, f32)>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExpectationView {
    pub series: String,
    pub stop_ns: i64,
    pub deadline_ns: i64,
    pub cause: u64,
    pub gaps_ns: Vec<i64>,
    pub overdue: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ClusterView {
    pub count: usize,
    pub by_series: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CanaryView {
    pub series: String,
    pub path: String,
    pub last_seq: u64,
    pub recent_failures: usize,
    pub last_failure_ns: Option<i64>,
}

fn opt(t: i64) -> Option<i64> {
    (t != i64::MIN).then_some(t)
}

fn ids(v: Vec<Sid>) -> Vec<String> {
    v.into_iter().map(|s| s.to_string()).collect()
}

fn engine(e: &mut crate::coherence::SheafCoherence) -> EngineView {
    let mut nodes: Vec<(String, f32)> = e
        .node_states()
        .iter()
        .map(|(k, v)| (k.to_string(), *v))
        .collect();
    nodes.sort_by(|a, b| a.0.cmp(&b.0));
    let mut edges: Vec<(String, String, f32)> = e
        .energies()
        .into_iter()
        .map(|((a, b), x)| (a.to_string(), b.to_string(), x))
        .collect();
    edges.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    EngineView { nodes, edges }
}

impl ColdPath {
    /// A snapshot of the cold path's state. `&mut` because `prime-radiant`
    /// computes energies on request.
    pub fn inspect(&mut self) -> ColdView {
        let mut sids: Vec<Sid> = self.series.keys().copied().collect();
        sids.sort_unstable();
        let series = sids
            .iter()
            .map(|id| {
                let s = &self.series[id];
                SeriesState {
                    id: id.to_string(),
                    name: s.info.name.clone(),
                    zone: s.info.zone.clone(),
                    attrs: s.info.attrs.clone(),
                    flags: s.flags,
                    samples: s.samples,
                    last_value: s.has.then_some(s.last_v),
                    zero_run: s.zero_run,
                    zero_baseline: Baseline {
                        mean: s.zb.v,
                        n: s.zb.n,
                    },
                    level_baseline: Baseline {
                        mean: s.lb.v,
                        n: s.lb.n,
                    },
                    flow_baseline: Baseline {
                        mean: s.rb.v,
                        n: s.rb.n,
                    },
                    deploy_until_ns: opt(s.deploy_until),
                    drift: s
                        .h10
                        .trk
                        .iter()
                        .map(|t| {
                            let (mean, sigma, upper, lower, h) = match &t.det {
                                Some(d) => {
                                    let (m, sg) = d.target();
                                    let (u, l, h) = d.sums();
                                    (Some(m), Some(sg), Some(u), Some(l), Some(h))
                                }
                                None => (None, None, None, None, None),
                            };
                            DriftView {
                                metric: t.spec.name,
                                phase: if t.det.is_some() {
                                    "tracking"
                                } else {
                                    "learning"
                                },
                                learning_samples: t.learning(),
                                mean,
                                sigma,
                                upper,
                                lower,
                                h,
                                last_z: t.last_z,
                                alarms: t.alarms,
                            }
                        })
                        .collect(),
                    drift_flag_until_ns: opt(s.h10.drift_until),
                    value_alarm_ns: opt(s.h10.value_alarm_ns),
                }
            })
            .collect();
        let relations = sids
            .iter()
            .map(|&id| Relations {
                id: id.to_string(),
                colocated: ids(self.topo.colocated(id)),
                adjacent: ids(self.topo.adjacent(id)),
                peers: ids(self.topo.peers(id)),
            })
            .collect();
        let topology = TopologyView {
            nodes: self.topo.node_count(),
            edges: self.topo.edge_count(),
            relations,
        };
        let mut coherence = BTreeMap::new();
        coherence.insert("zeroed", engine(&mut self.zero_eng));
        coherence.insert("coordination", engine(&mut self.coord_eng));
        coherence.insert("redundant", engine(&mut self.flow_eng));
        let absence = self
            .absence
            .expectations()
            .into_iter()
            .map(
                |(s, stop, deadline, cause, gaps, overdue)| ExpectationView {
                    series: s.to_string(),
                    stop_ns: stop,
                    deadline_ns: deadline,
                    cause,
                    gaps_ns: gaps,
                    overdue,
                },
            )
            .collect();
        let clusters = ClusterView {
            count: self.clusterer.cluster_count(),
            by_series: self
                .clusters
                .iter()
                .map(|(k, v)| (k.0.to_string(), *v))
                .collect(),
        };
        let mut canaries: Vec<CanaryView> = self
            .h10
            .canaries
            .values()
            .map(|c| CanaryView {
                series: c.series.to_string(),
                path: c.path.clone(),
                last_seq: c.last_seq,
                recent_failures: c.recent_failures(),
                last_failure_ns: opt(c.last_failure_ns),
            })
            .collect();
        canaries.sort_by(|a, b| a.series.cmp(&b.series));
        ColdView {
            table_version: self.version,
            last_publish_ns: opt(self.last_pub_ns),
            series,
            topology,
            coherence,
            absence,
            clusters,
            canaries,
            paths_flagged: self.h10.path_until.clone().into_iter().collect(),
            gaps: self.gaps.clone(),
        }
    }
}
