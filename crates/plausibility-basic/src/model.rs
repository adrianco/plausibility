//! The small system every case runs on (ADR 17, "Topology and context").
//!
//! Three components in a call chain, `up -> svc -> down`, in zone `a`, plus
//! the same `svc` throughput in zones `b` and `c` so the subject has peers,
//! and a canary on zone `a`'s agent. Every fault is injected on the subject,
//! `svc.throughput_rps{zone=a}`, unless a case says otherwise. The shape is
//! the smallest one the real cold-path checks can judge:
//!
//! - zeroed (hazard 2) needs colocated gauges and adjacent flow series;
//! - corrupted against a redundant measure (hazard 4) needs a triad: the
//!   service's request counter, its throughput, and its caller's load;
//! - coordination (hazard 9) and value drift (hazard 10) compare a series
//!   with its peers, the same metric in other zones.

use plausibility_corpus::{InputRecord, TruthRecord};
use serde::Serialize;
use serde_json::json;

pub const SEC: i64 = 1_000_000_000;
pub const MS: i64 = 1_000_000;

/// One declared series.
#[derive(Clone, Debug, Serialize)]
pub struct Series {
    pub id: u64,
    pub name: &'static str,
    pub zone: &'static str,
    pub component: &'static str,
    pub kind: &'static str,
    pub signal: &'static str,
    /// What the series is for in the basic model.
    pub role: &'static str,
}

pub const UP: u64 = 1;
pub const SUBJECT: u64 = 2;
pub const REQUESTS: u64 = 3;
pub const LATENCY: u64 = 4;
pub const DOWN: u64 = 5;
pub const PEER_B: u64 = 6;
pub const PEER_C: u64 = 7;
pub const CANARY: u64 = 8;
/// Case 11 only: the subject's data under its new label set.
pub const RELABELLED: u64 = 9;

pub fn series(with_relabelled: bool) -> Vec<Series> {
    let s = |id, name, zone, component, kind, signal, role| Series {
        id,
        name,
        zone,
        component,
        kind,
        signal,
        role,
    };
    let mut v = vec![
        s(
            UP,
            "up.load_rps",
            "a",
            "up",
            "gauge",
            "metric",
            "upstream load",
        ),
        s(
            SUBJECT,
            "svc.throughput_rps",
            "a",
            "svc",
            "gauge",
            "metric",
            "subject",
        ),
        s(
            REQUESTS,
            "svc.requests_total",
            "a",
            "svc",
            "counter",
            "metric",
            "redundant measure",
        ),
        s(
            LATENCY,
            "svc.latency_ms",
            "a",
            "svc",
            "gauge",
            "metric",
            "colocated gauge",
        ),
        s(
            DOWN,
            "down.throughput_rps",
            "a",
            "down",
            "gauge",
            "metric",
            "downstream flow",
        ),
        s(
            PEER_B,
            "svc.throughput_rps",
            "b",
            "svc",
            "gauge",
            "metric",
            "peer",
        ),
        s(
            PEER_C,
            "svc.throughput_rps",
            "c",
            "svc",
            "gauge",
            "metric",
            "peer",
        ),
        s(
            CANARY,
            "canary.value",
            "a",
            "canary",
            "gauge",
            "canary",
            "canary",
        ),
    ];
    if with_relabelled {
        v.push(s(
            RELABELLED,
            "svc.throughput_rps",
            "a",
            "svc",
            "gauge",
            "metric",
            "relabelled subject",
        ));
    }
    v
}

pub const EDGES: [(&str, &str, &str); 3] = [
    ("up.a", "svc.a", "calls"),
    ("svc.a", "down.a", "calls"),
    ("canary.a", "agent.a", "observed_by"),
];

fn unit(name: &str) -> &'static str {
    match name {
        "svc.requests_total" => "{request}",
        "svc.latency_ms" => "ms",
        "canary.value" => "1",
        _ => "{request}/s",
    }
}

/// The declared topology and attributes, as the cold path's `Context`
/// reads them (series, edges; cases add attributes and actions).
pub fn truth(with_relabelled: bool) -> Vec<TruthRecord> {
    let mut v = vec![json!({"kind": "meta", "scenario": "basic", "seed": 0,
                            "duration_ns": 0, "format_version": 1})];
    for s in series(with_relabelled) {
        let mut attrs = json!({"agent_version": "1.8.2", "schema_version": "1.26.0",
                               "unit": unit(s.name)});
        if s.signal == "canary" {
            attrs["canary"] = json!("true");
        }
        if s.id == RELABELLED {
            // Emitted by zone a's upgraded agent, under the new rule.
            attrs["agent_version"] = json!("1.8.3");
            attrs["relabel"] = json!("v2");
        }
        v.push(
            json!({"kind": "series", "series": s.id.to_string(), "name": s.name,
                      "zone": s.zone, "component": s.component, "signal": s.signal,
                      "metric_kind": s.kind, "expected_interval_ns": SEC, "attrs": attrs}),
        );
    }
    for (from, to, relation) in EDGES {
        v.push(json!({"kind": "edge", "from": from, "to": to, "relation": relation}));
    }
    v.into_iter()
        .map(|j| serde_json::from_value(j).expect("truth record"))
        .collect()
}

/// The host's threshold table: per-series ranges and steps, one-second
/// intervals, the cold path enabled.
pub fn config(with_relabelled: bool) -> InputRecord {
    let mut per = serde_json::Map::new();
    for s in series(with_relabelled) {
        let e = match s.name {
            "svc.requests_total" => json!({"kind": "counter", "min": 0.0, "max": 9.0e15}),
            "svc.latency_ms" => json!({"min": 0.0, "max": 60000.0, "max_step": 5000.0}),
            "canary.value" => json!({"min": 40.0, "max": 49.0, "max_step": 10.0}),
            _ => json!({"min": 0.0, "max": 100000.0, "max_step": 150.0}),
        };
        per.insert(s.id.to_string(), e);
    }
    let t = json!({
        "kind": "config", "threshold_version": 1, "max_series": 64,
        "global_budget": 4294967295u32, "cold_enabled": true,
        "default": {"kind": "gauge", "min": "-Inf", "max": "+Inf", "max_step": "+Inf",
                    "expected_interval_ns": SEC, "stale_factor": 3, "infrequent_factor": 2,
                    "lag_floor_ns": 2 * SEC, "lag_factor": 4, "future_tolerance_ns": SEC,
                    "budget": 10, "window_ns": SEC, "sample_keep": 16, "warmup": 4},
        "series": per,
    });
    serde_json::from_value(t).expect("threshold table")
}

/// Deterministic noise in `[-1, 1)` at 0.001 resolution from an integer
/// hash of `(k, salt)` (SplitMix64 finaliser): no random numbers and no
/// platform maths, so the same input on every machine.
pub fn noise(k: i64, salt: u64) -> f64 {
    let mut z = (k as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(salt.wrapping_mul(0xD1B5_4A32_D192_ED03));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    ((z % 2000) as f64 - 1000.0) / 1000.0
}

/// Shared load: a slow triangle wave (period 240 s, 170 to 230) plus noise.
pub fn load(k: i64) -> f64 {
    let p = k.rem_euclid(240);
    let tri = if p < 120 { p } else { 240 - p } as f64;
    170.0 + tri / 2.0 + 2.0 * noise(k, 0)
}

/// Normal value of series `id` at second `k`.
pub fn normal(id: u64, k: i64) -> f64 {
    let j = noise(k, id + 100);
    match id {
        UP => load(k),
        SUBJECT | RELABELLED => load(k) + j,
        PEER_B => load(k) * 0.97 + j,
        PEER_C => load(k) * 1.03 + j,
        DOWN => load(k) * 0.9 + j * 0.6,
        LATENCY => 40.0 + 2.0 * j,
        CANARY => 40.0 + (k.rem_euclid(10)) as f64,
        _ => 0.0,
    }
}

/// Normal event offset within the second (series sample in id order) and lag.
pub fn offset(id: u64) -> i64 {
    id as i64 * 20 * MS
}
pub fn lag(id: u64, k: i64) -> i64 {
    (45.0 + 8.0 * noise(k, id + 200)).round() as i64 * MS
}
