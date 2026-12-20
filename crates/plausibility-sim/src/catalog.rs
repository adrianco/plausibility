//! The series the model system emits, with their identities, intervals and
//! threshold configuration.

use crate::hash::series_id;
use plausibility_corpus::{
    ClassId, MetricKind, SeriesConfig, SeriesId, SeriesOverride, ThresholdTable,
};
use std::collections::BTreeMap;

pub const ZONES: [&str; 3] = ["a", "b", "c"];
pub const COMPONENTS: [&str; 3] = ["api", "fraud", "payment"];
pub const SEC: i64 = 1_000_000_000;
pub const MS: i64 = 1_000_000;

pub const AGENT_VERSION: &str = "1.8.2";
pub const SCHEMA_VERSION: &str = "1.26.0";
pub const SERVICE_VERSION: &str = "3.4.0";

/// Log templates (Drain-style template ids).
pub const LOG_TEMPLATES: [(u32, &str, &str, &str); 2] = [
    (
        1,
        "timeout",
        "WARN",
        "upstream timeout after <*> ms calling <*>",
    ),
    (2, "error_5xx", "ERROR", "request failed with status <*>"),
];

/// Where a series' value comes from in the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Requests(usize, usize),
    Errors(usize, usize),
    Latency(usize, usize),
    Throughput(usize, usize),
    Queue(usize, usize),
    Cpu(usize, usize),
    Instances(usize, usize),
    /// zone, component, template index
    Log(usize, usize, usize),
    AgentExported(usize),
    AgentQueue(usize),
    GatewayExported,
    CustomerLoad(usize),
    Canary(usize),
    /// Per-pod series, indexed into the simulator's pod table.
    PodCpu(usize),
    PodErrors(usize),
    /// Capacity layer (`[cluster]`), by zone: pods not scheduled, nodes
    /// Ready, allocatable and requested CPU of Ready nodes, CPU in use.
    Pending(usize),
    NodesReady(usize),
    AllocatableCpu(usize),
    RequestedCpu(usize),
    NodeCpuUsage(usize),
    /// What metrics-server serves for a workload (zone, component).
    K8sCpu(usize, usize),
}

#[derive(Clone, Debug)]
pub struct SeriesDef {
    pub id: SeriesId,
    pub name: String,
    pub zone: String,
    /// Zone index, or `None` for the global gateway.
    pub zone_idx: Option<usize>,
    pub component: String,
    pub signal: &'static str,
    pub kind: MetricKind,
    pub interval_ns: i64,
    pub min: f64,
    pub max: f64,
    pub max_step: f64,
    pub budget: u32,
    pub source: Source,
    pub attrs: BTreeMap<String, String>,
    /// Configuration class (hot-path.md revision 6): one per distinct
    /// configuration, chosen by the host from the metric's rules.
    pub class: u32,
}

impl SeriesDef {
    pub fn is_log(&self) -> bool {
        matches!(self.source, Source::Log(..))
    }

    /// The resolved filter configuration for this series.
    pub fn config(&self) -> SeriesConfig {
        SeriesConfig {
            kind: self.kind,
            min: self.min,
            max: self.max,
            max_step: self.max_step,
            expected_interval_ns: self.interval_ns,
            budget: self.budget,
            ..SeriesConfig::default()
        }
    }
}

/// 2^53: counters are exact in f64 up to here.
pub const COUNTER_MAX: f64 = 9_007_199_254_740_992.0;

struct Spec {
    kind: MetricKind,
    interval_s: i64,
    min: f64,
    max: f64,
    max_step: f64,
    budget: u32,
    unit: &'static str,
}

const INF: f64 = f64::INFINITY;

fn counter(interval_s: i64, unit: &'static str) -> Spec {
    Spec {
        kind: MetricKind::Counter,
        interval_s,
        min: 0.0,
        max: COUNTER_MAX,
        max_step: INF,
        budget: 10,
        unit,
    }
}

fn gauge(interval_s: i64, min: f64, max: f64, max_step: f64, unit: &'static str) -> Spec {
    Spec {
        kind: MetricKind::Gauge,
        interval_s,
        min,
        max,
        max_step,
        budget: 10,
        unit,
    }
}

/// Build the full catalog in a fixed order.
fn catalog_raw() -> Vec<SeriesDef> {
    let mut out = Vec::new();
    let mut push = |name: String,
                    zone: &str,
                    zone_idx: Option<usize>,
                    component: &str,
                    signal: &'static str,
                    spec: Spec,
                    source: Source,
                    extra: &[(&str, &str)]| {
        let mut attrs = BTreeMap::new();
        attrs.insert("agent_version".to_string(), AGENT_VERSION.to_string());
        attrs.insert("schema_version".to_string(), SCHEMA_VERSION.to_string());
        attrs.insert("unit".to_string(), spec.unit.to_string());
        for (k, v) in extra {
            attrs.insert(k.to_string(), v.to_string());
        }
        out.push(SeriesDef {
            id: SeriesId(series_id(&name, &[("zone", zone)])),
            name,
            zone: zone.to_string(),
            zone_idx,
            component: component.to_string(),
            signal,
            kind: spec.kind,
            interval_ns: spec.interval_s * SEC,
            min: spec.min,
            max: spec.max,
            max_step: spec.max_step,
            budget: spec.budget,
            source,
            attrs,
            class: 0,
        });
    };
    for (z, zone) in ZONES.iter().enumerate() {
        for (c, comp) in COMPONENTS.iter().enumerate() {
            let sv: &[(&str, &str)] = &[("service_version", SERVICE_VERSION)];
            push(
                format!("{comp}.requests_total"),
                zone,
                Some(z),
                comp,
                "metric",
                counter(1, "{request}"),
                Source::Requests(z, c),
                sv,
            );
            push(
                format!("{comp}.errors_total"),
                zone,
                Some(z),
                comp,
                "metric",
                counter(1, "{request}"),
                Source::Errors(z, c),
                sv,
            );
            push(
                format!("{comp}.latency_ms"),
                zone,
                Some(z),
                comp,
                "metric",
                gauge(1, 0.0, 60_000.0, 5_000.0, "ms"),
                Source::Latency(z, c),
                sv,
            );
            push(
                format!("{comp}.throughput_rps"),
                zone,
                Some(z),
                comp,
                "metric",
                gauge(5, 0.0, 1e6, 1e5, "{request}/s"),
                Source::Throughput(z, c),
                sv,
            );
            push(
                format!("{comp}.queue_depth"),
                zone,
                Some(z),
                comp,
                "metric",
                gauge(2, 0.0, 1e6, 1e5, "{request}"),
                Source::Queue(z, c),
                sv,
            );
            push(
                format!("{comp}.cpu_pct"),
                zone,
                Some(z),
                comp,
                "metric",
                gauge(10, 0.0, 100.0, 80.0, "%"),
                Source::Cpu(z, c),
                sv,
            );
            push(
                format!("{comp}.instances"),
                zone,
                Some(z),
                comp,
                "metric",
                gauge(10, 0.0, 1000.0, 200.0, "{instance}"),
                Source::Instances(z, c),
                sv,
            );
            for (t, (tid, tname, _, _)) in LOG_TEMPLATES.iter().enumerate() {
                let tid_s = tid.to_string();
                let spec = Spec {
                    kind: MetricKind::Delta,
                    interval_s: 10,
                    min: 0.0,
                    max: 1e6,
                    max_step: INF,
                    budget: 20,
                    unit: "{line}",
                };
                push(
                    format!("{comp}.log.{tname}"),
                    zone,
                    Some(z),
                    comp,
                    "log",
                    spec,
                    Source::Log(z, c, t),
                    &[
                        ("service_version", SERVICE_VERSION),
                        ("template_id", &tid_s),
                    ],
                );
            }
        }
        push(
            "agent.exported_total".into(),
            zone,
            Some(z),
            "agent",
            "metric",
            counter(10, "{sample}"),
            Source::AgentExported(z),
            &[],
        );
        push(
            "agent.queue_depth".into(),
            zone,
            Some(z),
            "agent",
            "metric",
            gauge(5, 0.0, 1e6, 1e5, "{sample}"),
            Source::AgentQueue(z),
            &[],
        );
        push(
            "customer.load_rps".into(),
            zone,
            Some(z),
            "customer",
            "metric",
            gauge(5, 0.0, 1e6, 1e5, "{request}/s"),
            Source::CustomerLoad(z),
            &[],
        );
        push(
            "canary.value".into(),
            zone,
            Some(z),
            "canary",
            "canary",
            gauge(5, 40.0, 49.0, 10.0, "1"),
            Source::Canary(z),
            &[("canary", "true")],
        );
    }
    push(
        "otelgw.exported_total".into(),
        "global",
        None,
        "otelgw",
        "metric",
        counter(10, "{sample}"),
        Source::GatewayExported,
        &[],
    );
    out
}

/// Build the full catalog in a fixed order, with classes assigned.
pub fn catalog() -> Vec<SeriesDef> {
    catalog_with(false)
}

/// The catalog, with the capacity layer's series appended when `cluster`
/// (ADR 22). Without them it is exactly [`catalog`].
pub fn catalog_with(cluster: bool) -> Vec<SeriesDef> {
    let classes = class_configs_with(cluster);
    let mut v = catalog_raw();
    if cluster {
        v.extend(cluster_series_raw());
    }
    for d in &mut v {
        d.class = class_of(&d.config(), &classes);
    }
    v
}

/// Series of the capacity layer, per zone (docs/spec/kubernetes.md,
/// "Signals from Kubernetes"). The simulator's series identity is name and
/// zone, so a workload's metrics-server CPU is `<component>.k8s.cpu_pct`
/// rather than `k8s.workload.cpu_pct` with a workload label.
fn cluster_series_raw() -> Vec<SeriesDef> {
    let mut out = Vec::new();
    for (z, zone) in ZONES.iter().enumerate() {
        let mk = |name: String, component: &str, spec: Spec, source: Source| {
            let mut attrs = BTreeMap::new();
            attrs.insert("agent_version".to_string(), AGENT_VERSION.to_string());
            attrs.insert("schema_version".to_string(), SCHEMA_VERSION.to_string());
            attrs.insert("unit".to_string(), spec.unit.to_string());
            attrs.insert("source".to_string(), "kubernetes".to_string());
            attrs.insert("topology.kubernetes.io/zone".to_string(), zone.to_string());
            SeriesDef {
                id: SeriesId(series_id(&name, &[("zone", zone)])),
                name,
                zone: zone.to_string(),
                zone_idx: Some(z),
                component: component.to_string(),
                signal: "metric",
                kind: spec.kind,
                interval_ns: spec.interval_s * SEC,
                min: spec.min,
                max: spec.max,
                max_step: spec.max_step,
                budget: spec.budget,
                source,
                attrs,
                class: 0,
            }
        };
        let count = |unit| gauge(10, 0.0, 100_000.0, INF, unit);
        out.push(mk(
            "k8s.pods.pending".into(),
            "cluster",
            count("{pod}"),
            Source::Pending(z),
        ));
        out.push(mk(
            "k8s.node.ready".into(),
            "cluster",
            count("{node}"),
            Source::NodesReady(z),
        ));
        out.push(mk(
            "k8s.node.allocatable_cpu".into(),
            "cluster",
            count("{cpu}"),
            Source::AllocatableCpu(z),
        ));
        out.push(mk(
            "k8s.node.requested_cpu".into(),
            "cluster",
            count("{cpu}"),
            Source::RequestedCpu(z),
        ));
        out.push(mk(
            "k8s.node.cpu_usage".into(),
            "cluster",
            count("{cpu}"),
            Source::NodeCpuUsage(z),
        ));
        for (c, comp) in COMPONENTS.iter().enumerate() {
            out.push(mk(
                format!("{comp}.k8s.cpu_pct"),
                comp,
                gauge(15, 0.0, 100.0, 100.0, "%"),
                Source::K8sCpu(z, c),
            ));
        }
    }
    out
}

/// The distinct series configurations, in catalog order then pod series;
/// class `k` is entry `k - 1`.
pub fn class_configs() -> Vec<SeriesConfig> {
    class_configs_with(false)
}

/// As [`class_configs`], with the capacity layer's configurations appended
/// when `cluster`, so the classes of every other series are unchanged.
pub fn class_configs_with(cluster: bool) -> Vec<SeriesConfig> {
    let mut defs = catalog_raw();
    defs.extend(pod_series_raw(0, 0, "template", 0));
    if cluster {
        defs.extend(cluster_series_raw());
    }
    let mut v: Vec<SeriesConfig> = Vec::new();
    for d in defs {
        let c = d.config();
        if !v.contains(&c) {
            v.push(c);
        }
    }
    v
}

pub fn class_of(cfg: &SeriesConfig, classes: &[SeriesConfig]) -> u32 {
    classes
        .iter()
        .position(|c| c == cfg)
        .map_or(0, |i| i as u32 + 1)
}

/// The two series of one pod, with classes assigned.
pub fn pod_series(z: usize, c: usize, pod: &str, pod_idx: usize) -> [SeriesDef; 2] {
    let classes = class_configs();
    let mut v = pod_series_raw(z, c, pod, pod_idx);
    for d in &mut v {
        d.class = class_of(&d.config(), &classes);
    }
    v
}

/// The two series of one pod: CPU (gauge) and its errors counter (sparse,
/// legitimately flat at zero most of the time).
fn pod_series_raw(z: usize, c: usize, pod: &str, pod_idx: usize) -> [SeriesDef; 2] {
    let zone = ZONES[z];
    let comp = COMPONENTS[c];
    let mk = |metric: &str, spec: Spec, source: Source| {
        let name = format!("{comp}.pod.{metric}");
        let mut attrs = BTreeMap::new();
        attrs.insert("agent_version".to_string(), AGENT_VERSION.to_string());
        attrs.insert("schema_version".to_string(), SCHEMA_VERSION.to_string());
        attrs.insert("unit".to_string(), spec.unit.to_string());
        attrs.insert("pod".to_string(), pod.to_string());
        SeriesDef {
            id: SeriesId(series_id(&name, &[("zone", zone), ("pod", pod)])),
            name,
            zone: zone.to_string(),
            zone_idx: Some(z),
            component: comp.to_string(),
            signal: "metric",
            kind: spec.kind,
            interval_ns: spec.interval_s * SEC,
            min: spec.min,
            max: spec.max,
            max_step: spec.max_step,
            budget: spec.budget,
            source,
            attrs,
            class: 0,
        }
    };
    [
        mk(
            "cpu_pct",
            gauge(10, 0.0, 100.0, 80.0, "%"),
            Source::PodCpu(pod_idx),
        ),
        mk(
            "errors_total",
            counter(10, "{request}"),
            Source::PodErrors(pod_idx),
        ),
    ]
}

/// The threshold table written as the first line of `input.jsonl`.
pub fn threshold_table(version: u16) -> ThresholdTable {
    threshold_table_with(version, false)
}

/// As [`threshold_table`], with the capacity layer's classes when `cluster`.
pub fn threshold_table_with(version: u16, cluster: bool) -> ThresholdTable {
    let default = SeriesConfig::default();
    let mut t = ThresholdTable {
        threshold_version: version,
        default: default.clone(),
        ..ThresholdTable::default()
    };
    for (i, c) in class_configs_with(cluster).into_iter().enumerate() {
        let o = SeriesOverride {
            kind: (c.kind != default.kind).then_some(c.kind),
            min: (c.min.to_bits() != default.min.to_bits()).then_some(c.min),
            max: (c.max.to_bits() != default.max.to_bits()).then_some(c.max),
            max_step: (c.max_step.to_bits() != default.max_step.to_bits()).then_some(c.max_step),
            expected_interval_ns: (c.expected_interval_ns != default.expected_interval_ns)
                .then_some(c.expected_interval_ns),
            budget: (c.budget != default.budget).then_some(c.budget),
            ..SeriesOverride::default()
        };
        t.classes.insert(ClassId(i as u32 + 1), o);
    }
    t
}

/// Topology edges: (from, to, relation).
pub fn edges() -> Vec<(String, String, &'static str)> {
    let mut e = Vec::new();
    for z in ZONES {
        e.push((format!("customer.{z}"), format!("api.{z}"), "calls"));
        e.push((format!("api.{z}"), format!("fraud.{z}"), "calls"));
        e.push((format!("fraud.{z}"), format!("payment.{z}"), "calls"));
        for c in COMPONENTS {
            e.push((format!("{c}.{z}"), format!("agent.{z}"), "observed_by"));
            e.push(("autoscaler".to_string(), format!("{c}.{z}"), "controls"));
        }
        e.push((format!("canary.{z}"), format!("agent.{z}"), "observed_by"));
        e.push((format!("agent.{z}"), "otelgw".to_string(), "exports_to"));
        e.push(("ai_sre".to_string(), format!("zone.{z}"), "controls"));
        e.push(("operator".to_string(), format!("zone.{z}"), "controls"));
    }
    e.push((
        "otelgw".to_string(),
        "plausibility".to_string(),
        "exports_to",
    ));
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_unique_and_stable() {
        let c = catalog();
        let mut ids: Vec<u64> = c.iter().map(|s| s.id.0).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), c.len());
        assert_eq!(c.len(), 3 * (3 * 9 + 4) + 1);
    }

    #[test]
    fn classes_resolve_to_each_series_config() {
        let t = threshold_table(1);
        let mut all = catalog();
        all.extend(pod_series(1, 2, "payment-b-00001", 0));
        for d in &all {
            assert!(d.class > 0, "{}", d.name);
            assert_eq!(t.config_for_class(d.id, d.class), d.config(), "{}", d.name);
        }
        assert!(t.series.is_empty());
    }
}
