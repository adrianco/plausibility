//! The capacity layer (ADR 22, decision 7; docs/spec/kubernetes.md,
//! "Simulator"): nodes per zone with allocatable CPU, every component
//! instance a pod with a CPU request, a first-fit scheduler, pending pods,
//! and a simulated Karpenter that launches nodes for pending pods after a
//! batching window and consolidates under-used nodes within its budget and
//! limits.
//!
//! All pods request the same CPU, so first-fit-decreasing is first fit, and
//! capacity is counted in pod slots per node (integers, so the layer is
//! deterministic without floating-point accumulation).
//!
//! The model's component capacity follows the pods actually scheduled
//! (`Comp::running`); the autoscaler sets the desired count
//! (`Comp::instances`). Pods that do not fit are pending.

use crate::catalog::SEC;
use crate::rng::Rng;
use crate::scenario::{ClusterSpec, KarpenterSpec};

#[derive(Clone, Debug)]
pub struct Node {
    pub id: u32,
    pub zone: usize,
    /// When the node became (or becomes) Ready.
    pub ready_at: i64,
    /// A launch that will fail: when its NodeClaim is removed.
    pub fail_at: Option<i64>,
    /// Pods bound, by component.
    pub pods: [u32; 3],
    /// Last time a pod was bound to or removed from the node.
    pub last_change: i64,
    pub gone: bool,
    /// Under an interruption notice: no new pods, not a consolidation
    /// candidate.
    pub cordoned: bool,
}

impl Node {
    pub fn name(&self) -> String {
        format!("node-{}-{:03}", crate::catalog::ZONES[self.zone], self.id)
    }

    pub fn ready(&self, t: i64) -> bool {
        !self.gone && self.fail_at.is_none() && t >= self.ready_at
    }

    /// Launched but not yet Ready (including a launch that will fail).
    pub fn launching(&self, t: i64) -> bool {
        !self.gone && (self.fail_at.is_some() || t < self.ready_at)
    }

    pub fn used(&self) -> u32 {
        self.pods.iter().sum()
    }
}

/// A Karpenter decision the simulator records as an action.
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    /// Launch `count` nodes in `zone` for `pending` pods; `nodes` are their
    /// indices in [`Cluster::nodes`].
    Provision {
        zone: usize,
        count: u32,
        pending: u32,
        nodes: Vec<usize>,
    },
    /// Remove `nodes` in `zone`; `reason` is `empty` or `underutilized`.
    Consolidate {
        zone: usize,
        nodes: Vec<usize>,
        reason: &'static str,
        /// Replace, not delete: cordon the nodes, launch for their pods,
        /// delete them once the replacements are up.
        replace: bool,
    },
}

pub struct Cluster {
    pub spec: ClusterSpec,
    pub nodes: Vec<Node>,
    /// Pod slots per node.
    pub slots: u32,
    /// Pods bound, by zone and component.
    pub bound: [[u32; 3]; 3],
    /// Pods desired, by zone and component (the autoscaler's count).
    pub desired: [[u32; 3]; 3],
    /// Since when the zone has had pending pods.
    pub pending_since: [Option<i64>; 3],
    /// Pending pods last recorded in truth, by zone.
    pub pending_recorded: [u32; 3],
    /// A zone's provisioning waits until then after a failed launch.
    pub retry_after: [i64; 3],
    /// Last consolidation per zone.
    pub last_consolidation: [i64; 3],
    /// `limits.nodes` now (a `nodepool_limit` fault lowers it).
    pub limit: u32,
    /// Windows (zone, start, end): launches fail (`launch_failure`).
    pub launch_failures: Vec<(usize, i64, i64)>,
    /// Windows (zone, start, end): consolidation loops (`karpenter_churn`).
    pub churn: Vec<(usize, i64, i64)>,
    /// Windows (start, end, limit): lowered `limits.nodes`; `None` is the
    /// nodes there are when the window opens.
    pub limits: Vec<(i64, i64, Option<u32>)>,
    /// Nodes under a spot interruption notice: (node, removed at).
    pub interrupting: Vec<(usize, i64)>,
    /// The autoscaler's latest view of `<component>.k8s.cpu_pct` as
    /// delivered: (value, arrival), by zone and component.
    pub hpa_view: [[Option<(f64, i64)>; 3]; 3],
    rng: Rng,
}

impl Cluster {
    pub fn new(spec: &ClusterSpec, seed: u64, desired: [[u32; 3]; 3]) -> Cluster {
        let slots = ((spec.node_cpu / spec.pod_cpu) + 1e-9).floor() as u32;
        let limit = spec.karpenter.as_ref().map_or(u32::MAX, |k| k.limit_nodes);
        let mut c = Cluster {
            spec: spec.clone(),
            nodes: Vec::new(),
            slots: slots.max(1),
            bound: [[0; 3]; 3],
            desired,
            pending_since: [None; 3],
            pending_recorded: [0; 3],
            retry_after: [i64::MIN; 3],
            last_consolidation: [i64::MIN; 3],
            limit,
            launch_failures: Vec::new(),
            churn: Vec::new(),
            limits: Vec::new(),
            interrupting: Vec::new(),
            hpa_view: [[None; 3]; 3],
            rng: Rng::derive(seed, "cluster", 0),
        };
        for z in 0..3 {
            for _ in 0..spec.nodes_per_zone {
                c.add_node(z, -3_600 * SEC, None, -3_600 * SEC);
            }
        }
        c.schedule(0);
        c.pending_recorded = [0, 1, 2].map(|z| c.pending(z));
        c
    }

    pub fn karpenter(&self) -> Option<&KarpenterSpec> {
        self.spec.karpenter.as_ref()
    }

    fn add_node(&mut self, zone: usize, ready_at: i64, fail_at: Option<i64>, now: i64) -> usize {
        let id = self.nodes.len() as u32 + 1;
        self.nodes.push(Node {
            id,
            zone,
            ready_at,
            fail_at,
            pods: [0; 3],
            last_change: now,
            gone: false,
            cordoned: false,
        });
        self.nodes.len() - 1
    }

    /// Nodes of the pool that exist (Ready or launching), all zones.
    pub fn node_count(&self) -> u32 {
        self.nodes.iter().filter(|n| !n.gone).count() as u32
    }

    pub fn ready_nodes(&self, z: usize, t: i64) -> u32 {
        self.nodes
            .iter()
            .filter(|n| n.zone == z && n.ready(t))
            .count() as u32
    }

    pub fn pending(&self, z: usize) -> u32 {
        (0..3)
            .map(|c| self.desired[z][c].saturating_sub(self.bound[z][c]))
            .sum()
    }

    pub fn allocatable_cpu(&self, z: usize, t: i64) -> f64 {
        f64::from(self.ready_nodes(z, t)) * self.spec.node_cpu
    }

    pub fn requested_cpu(&self, z: usize) -> f64 {
        f64::from(self.bound[z].iter().sum::<u32>()) * self.spec.pod_cpu
    }

    /// Bring bound pods to the desired counts: remove surplus pods (from the
    /// emptiest node first, so nodes empty out for consolidation), then
    /// place pending pods first fit on Ready nodes. Returns whether any
    /// binding changed.
    pub fn schedule(&mut self, t: i64) -> bool {
        let mut changed = false;
        for z in 0..3 {
            for c in 0..3 {
                while self.bound[z][c] > self.desired[z][c] {
                    let Some(i) = (0..self.nodes.len())
                        .filter(|&i| {
                            let n = &self.nodes[i];
                            n.zone == z && !n.gone && n.pods[c] > 0
                        })
                        .min_by_key(|&i| (self.nodes[i].used(), u32::MAX - self.nodes[i].id))
                    else {
                        break;
                    };
                    self.nodes[i].pods[c] -= 1;
                    self.nodes[i].last_change = t;
                    self.bound[z][c] -= 1;
                    changed = true;
                }
            }
            for c in 0..3 {
                while self.bound[z][c] < self.desired[z][c] {
                    let slots = self.slots;
                    let Some(n) = self
                        .nodes
                        .iter_mut()
                        .find(|n| n.zone == z && n.ready(t) && !n.cordoned && n.used() < slots)
                    else {
                        break;
                    };
                    n.pods[c] += 1;
                    n.last_change = t;
                    self.bound[z][c] += 1;
                    changed = true;
                }
            }
            let p = self.pending(z);
            if p == 0 {
                self.pending_since[z] = None;
            } else if self.pending_since[z].is_none() {
                self.pending_since[z] = Some(t);
            }
        }
        changed
    }

    /// A failed launch is noticed: its NodeClaim goes, and the zone is not
    /// tried again for a minute (Karpenter caches unavailable offerings).
    pub fn launch_failed(&mut self, i: usize, t: i64) {
        self.nodes[i].gone = true;
        let z = self.nodes[i].zone;
        self.retry_after[z] = self.retry_after[z].max(t + 60 * SEC);
    }

    /// Remove node `i`: its pods move to other Ready nodes of the zone
    /// where they fit; the rest become pending.
    pub fn remove_node(&mut self, i: usize, t: i64) {
        let z = self.nodes[i].zone;
        let pods = self.nodes[i].pods;
        self.nodes[i].gone = true;
        self.nodes[i].pods = [0; 3];
        for (c, &k) in pods.iter().enumerate() {
            self.bound[z][c] -= k;
        }
        self.schedule(t);
    }

    fn in_window(w: &[(usize, i64, i64)], z: usize, t: i64) -> bool {
        w.iter().any(|&(wz, a, b)| wz == z && t >= a && t < b)
    }

    /// Lower `limits.nodes` while a `nodepool_limit` window is open.
    pub fn apply_limits(&mut self, t: i64) {
        let base = self.karpenter().map_or(u32::MAX, |k| k.limit_nodes);
        let now = self.node_count();
        let mut limit = base;
        for w in &mut self.limits {
            if t >= w.0 && t < w.1 {
                limit = limit.min(*w.2.get_or_insert(now));
            }
        }
        self.limit = limit;
    }

    /// Launch latency: median and p99 from the scenario, a one-sided
    /// normal tail above the median and a short one below (no exp or log,
    /// so it is the same on every platform).
    fn launch_latency(&mut self) -> i64 {
        let k = self.karpenter().expect("karpenter").launch_s.clone();
        let z = self.rng.normal();
        let s = if z >= 0.0 {
            k.median + (k.p99 - k.median) * z / 2.326
        } else {
            k.median * (1.0 + 0.25 * z / 2.326)
        };
        (s.clamp(k.median * 0.5, k.p99 * 2.0) * 1e9).round() as i64
    }

    /// Karpenter's loop at `t`: provision for pods pending at least the
    /// batching window, then consolidate under-used nodes.
    pub fn karpenter_tick(&mut self, t: i64) -> Vec<Decision> {
        let Some(k) = self.karpenter().cloned() else {
            return Vec::new();
        };
        self.apply_limits(t);
        let mut out = Vec::new();
        let batch = (k.batch_s * 1e9) as i64;
        for z in 0..3 {
            let notice = self
                .interrupting
                .iter()
                .any(|&(i, _)| self.nodes[i].zone == z && !self.nodes[i].gone);
            // An interruption notice is acted on at once (no batching).
            let due = notice || self.pending_since[z].is_some_and(|s| t - s >= batch);
            if !due || t < self.retry_after[z] {
                continue;
            }
            let pending = self.pending(z);
            // Pods on nodes under an interruption notice need a new home.
            let leaving: u32 = self
                .interrupting
                .iter()
                .filter(|&&(i, _)| self.nodes[i].zone == z && !self.nodes[i].gone)
                .map(|&(i, _)| self.nodes[i].used())
                .sum();
            let pending = pending + leaving;
            let incoming: u32 = self
                .nodes
                .iter()
                .filter(|n| n.zone == z && n.launching(t))
                .count() as u32
                * self.slots;
            // Free slots on Ready nodes that are staying can take pods too:
            // without them a ready replacement would be launched again.
            let free: u32 = self
                .nodes
                .iter()
                .filter(|n| n.zone == z && n.ready(t) && !n.cordoned)
                .map(|n| self.slots - n.used())
                .sum();
            let need = pending.saturating_sub(incoming + free).div_ceil(self.slots);
            let room = self.limit.saturating_sub(self.node_count());
            let count = need.min(room);
            if count == 0 {
                continue;
            }
            let fails = Self::in_window(&self.launch_failures, z, t);
            let mut nodes = Vec::new();
            for _ in 0..count {
                let (ready_at, fail_at) = if fails {
                    (i64::MAX, Some(t + (k.launch_failure_s * 1e9) as i64))
                } else {
                    (t + self.launch_latency(), None)
                };
                nodes.push(self.add_node(z, ready_at, fail_at, t));
            }
            out.push(Decision::Provision {
                zone: z,
                count,
                pending,
                nodes,
            });
        }
        let after = (k.consolidate_after_s * 1e9) as i64;
        for z in 0..3 {
            if Self::in_window(&self.churn, z, t) {
                // Consolidation churn: once the zone has settled (nothing
                // pending or launching), the least-used Ready node is
                // replaced as soon as it has been up 20 s, and its
                // replacement in turn: one provision-consolidate loop per
                // launch.
                if t - self.last_consolidation[z] < 20 * SEC
                    || self.pending(z) > 0
                    || self.nodes.iter().any(|n| n.zone == z && n.launching(t))
                {
                    continue;
                }
                if let Some(i) = self.least_used(z, t, 20 * SEC) {
                    self.last_consolidation[z] = t;
                    out.push(Decision::Consolidate {
                        zone: z,
                        nodes: vec![i],
                        reason: "underutilized",
                        replace: true,
                    });
                }
                continue;
            }
            if self.pending(z) > 0
                || self
                    .nodes
                    .iter()
                    .any(|n| n.zone == z && (n.launching(t) || n.cordoned))
                || self.ready_nodes(z, t) <= 1
            {
                continue;
            }
            let free: u32 = self
                .nodes
                .iter()
                .filter(|n| n.zone == z && n.ready(t))
                .map(|n| self.slots - n.used())
                .sum();
            let cand = (0..self.nodes.len())
                .filter(|&i| {
                    let n = &self.nodes[i];
                    n.zone == z
                        && n.ready(t)
                        && t - n.last_change >= after
                        && t - n.ready_at >= after
                        // Its pods fit in the other nodes' free slots.
                        && n.used() <= free - (self.slots - n.used())
                })
                .min_by_key(|&i| (self.nodes[i].used(), u32::MAX - self.nodes[i].id));
            if let Some(i) = cand {
                let budget = k.budget(self.ready_total(t));
                if budget == 0 {
                    continue;
                }
                self.last_consolidation[z] = t;
                let reason = if self.nodes[i].used() == 0 {
                    "empty"
                } else {
                    "underutilized"
                };
                out.push(Decision::Consolidate {
                    zone: z,
                    nodes: vec![i],
                    reason,
                    replace: false,
                });
            }
        }
        out
    }

    fn ready_total(&self, t: i64) -> u32 {
        self.nodes.iter().filter(|n| n.ready(t)).count() as u32
    }

    /// The least-used Ready node of a zone, Ready for at least `min_age`.
    pub fn least_used(&self, z: usize, t: i64, min_age: i64) -> Option<usize> {
        (0..self.nodes.len())
            .filter(|&i| {
                let n = &self.nodes[i];
                n.zone == z && n.ready(t) && !n.cordoned && t - n.ready_at >= min_age
            })
            .min_by_key(|&i| (self.nodes[i].used(), u32::MAX - self.nodes[i].id))
    }

    /// Up to `count` least-used Ready nodes of a zone (a forced
    /// consolidation), keeping at least one.
    pub fn least_used_n(&self, z: usize, t: i64, count: u32) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.nodes.len())
            .filter(|&i| {
                self.nodes[i].zone == z && self.nodes[i].ready(t) && !self.nodes[i].cordoned
            })
            .collect();
        v.sort_by_key(|&i| (self.nodes[i].used(), u32::MAX - self.nodes[i].id));
        let keep = v.len().saturating_sub(1);
        v.truncate((count as usize).min(keep));
        v
    }

    /// Nodes a spot interruption takes: the `count` most recently launched
    /// Ready nodes of a zone.
    pub fn interrupt(&self, z: usize, t: i64, count: u32) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.nodes.len())
            .filter(|&i| {
                self.nodes[i].zone == z && self.nodes[i].ready(t) && !self.nodes[i].cordoned
            })
            .collect();
        v.reverse();
        v.truncate(count as usize);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::{KarpenterSpec, LaunchSpec};

    fn prov(d: Vec<Decision>) -> Vec<Decision> {
        d.into_iter()
            .filter(|x| matches!(x, Decision::Provision { .. }))
            .collect()
    }

    fn spec(karpenter: bool) -> ClusterSpec {
        ClusterSpec {
            node_cpu: 4.0,
            pod_cpu: 0.5,
            nodes_per_zone: 2,
            hpa_reads: "model".into(),
            karpenter: karpenter.then(|| KarpenterSpec {
                nodepool: "default".into(),
                batch_s: 10.0,
                launch_s: LaunchSpec::default(),
                consolidate_after_s: 60.0,
                budget_nodes: "10%".into(),
                limit_nodes: 10,
                launch_failure_s: 30.0,
            }),
        }
    }

    #[test]
    fn first_fit_and_pending() {
        // 8 slots per node, 2 nodes per zone: 16 fit, 4 pending in zone a.
        let c = Cluster::new(&spec(false), 1, [[6, 7, 7], [1, 1, 1], [0, 0, 0]]);
        assert_eq!(c.slots, 8);
        assert_eq!(c.pending(0), 4);
        assert_eq!(c.bound[0], [6, 7, 3]);
        assert_eq!(c.pending(1), 0);
        assert_eq!(c.pending_since[0], Some(0));
    }

    #[test]
    fn karpenter_provisions_then_consolidates() {
        let mut c = Cluster::new(&spec(true), 1, [[6, 7, 7], [1, 1, 1], [0, 0, 0]]);
        // Within the batching window: nothing.
        assert!(prov(c.karpenter_tick(5 * SEC)).is_empty());
        let d = prov(c.karpenter_tick(10 * SEC));
        let Decision::Provision {
            zone, count, nodes, ..
        } = &d[0]
        else {
            panic!("{d:?}")
        };
        assert_eq!((*zone, *count), (0, 1));
        // Not again while the launch is in flight.
        assert!(prov(c.karpenter_tick(15 * SEC)).is_empty());
        let ready = c.nodes[nodes[0]].ready_at;
        assert!(ready > 10 * SEC);
        c.schedule(ready);
        assert_eq!(c.pending(0), 0);
        // Load falls: zone a needs one node; one becomes empty and is
        // consolidated after consolidate_after.
        c.desired[0] = [2, 2, 2];
        c.schedule(ready + SEC);
        let late = ready + 120 * SEC;
        let d = c.karpenter_tick(late);
        assert!(
            d.iter().any(|x| matches!(
                x,
                Decision::Consolidate {
                    zone: 0,
                    reason: "empty",
                    ..
                }
            )),
            "{d:?}"
        );
    }

    #[test]
    fn limits_and_launch_failures() {
        let mut c = Cluster::new(&spec(true), 1, [[30, 0, 0], [0; 3], [0; 3]]);
        c.limits.push((0, 1000 * SEC, Some(6)));
        // 6 nodes exist; the limit allows none more (empty nodes elsewhere
        // may still be consolidated).
        let d = c.karpenter_tick(10 * SEC);
        assert!(
            !d.iter().any(|x| matches!(x, Decision::Provision { .. })),
            "{d:?}"
        );
        c.limits.clear();
        c.launch_failures.push((0, 0, 1000 * SEC));
        let d = prov(c.karpenter_tick(20 * SEC));
        let Decision::Provision { nodes, count, .. } = &d[0] else {
            panic!("{d:?}")
        };
        // 14 pending, 8 slots per node: 2 nodes, both failing.
        assert_eq!(*count, 2);
        assert!(nodes.iter().all(|&i| c.nodes[i].fail_at.is_some()));
        // In flight until the failure is noticed, then a minute's backoff.
        assert!(prov(c.karpenter_tick(30 * SEC)).is_empty());
        for &i in nodes {
            c.launch_failed(i, 50 * SEC);
        }
        assert!(prov(c.karpenter_tick(100 * SEC)).is_empty());
        assert!(!prov(c.karpenter_tick(110 * SEC)).is_empty());
    }
}
