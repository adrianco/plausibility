//! Karpenter NodePool importer (criterion 40) and the contract schema
//! version 2 checks it relies on (criterion 38): enforcement, scheduled and
//! pool-wide blast radius, churn and zone-scoped conflicts.

use plausibility_control::contract::{self, Contract, Enforcement};
use plausibility_control::filter::{Call, ControlFilter, FilterConfig};
use plausibility_control::gate::{KernelEvidence, McpGate};
use plausibility_control::nodepool::{self, NodePoolContext};
use plausibility_control::signals::Point;
use plausibility_corpus::control_flags as cf;
use serde_json::Value;
use std::path::{Path, PathBuf};

const SEC: i64 = 1_000_000_000;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn docs(file: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(root().join("contracts/examples").join(file)).unwrap();
    serde_yaml::Deserializer::from_str(&text)
        .map(|d| serde::Deserialize::deserialize(d).unwrap())
        .collect()
}

fn validator() -> jsonschema::Validator {
    let text =
        std::fs::read_to_string(root().join("schemas/control-contract.schema.json")).unwrap();
    jsonschema::validator_for(&serde_json::from_str(&text).unwrap()).unwrap()
}

fn assert_valid(c: &Contract) {
    let v = validator();
    let doc = serde_json::to_value(c).unwrap();
    let errors: Vec<String> = v.iter_errors(&doc).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{}: {errors:?}", c.controller.id);
}

fn default_pool() -> nodepool::Imported {
    nodepool::from_nodepool(
        &docs("nodepool-default.yaml")[0],
        &NodePoolContext {
            karpenter_version: Some("1.15.0".into()),
            usage_nodes: Some(12.0),
            ..NodePoolContext::default()
        },
    )
    .unwrap()
}

#[test]
fn default_nodepool_contract() {
    let imp = default_pool();
    let c = &imp.contract;
    assert_valid(c);
    assert_eq!(c.schema_version, "2.0");
    assert_eq!(c.controller.id, "karpenter/default");
    assert_eq!(c.controller.version, "1.15.0");
    assert_eq!(c.controller.plan.version, "6821555240594823858");
    assert_eq!(c.enforcement, Some(Enforcement::Report));
    let names: Vec<&str> = c.actions.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["provision", "consolidate", "drift", "expire"]);
    // Room under limits.nodes: 50 - 12.
    let p = c.action("provision", "default.us-west-2b").unwrap();
    assert_eq!(p.blast_radius.as_ref().unwrap().max_amount, Some(38.0));
    assert_eq!(p.expected_effect.as_ref().unwrap().deadline_s, 300.0);
    // The weekday budget names Underutilized: consolidate only.
    let cons = c.action("consolidate", "default.us-west-2a").unwrap();
    let br = cons.blast_radius.as_ref().unwrap();
    assert_eq!(br.max_fraction, Some(0.1));
    assert_eq!(br.of.as_deref(), Some("k8s.node.ready"));
    assert_eq!(br.schedules.len(), 1);
    assert_eq!(br.schedules[0].duration_s, 8.0 * 3600.0);
    assert_eq!(br.schedules[0].max_amount, Some(0.0));
    assert_eq!(cons.readiness.as_ref().unwrap().settle_s, 60.0);
    let drift = c.action("drift", "default.us-west-2a").unwrap();
    assert!(drift.blast_radius.as_ref().unwrap().schedules.is_empty());
    // expire is forceful in v1: no budget, bounded by terminationGracePeriod.
    let exp = c.action("expire", "default.us-west-2a").unwrap();
    assert!(exp.blast_radius.is_none());
    assert_eq!(exp.max_duration_s, Some(48.0 * 3600.0));
    let t = &c.triggers[0];
    assert_eq!(t.condition.signal, "k8s.pods.pending");
    assert_eq!(
        t.condition.zones,
        ["us-west-2a", "us-west-2b", "us-west-2c"]
    );
    assert_eq!(t.expect.target, "default.{zone}");
    // The cpu limit cannot be applied without the node size.
    assert!(
        imp.notes.iter().any(|n| n.contains("limits on cpu")),
        "{:?}",
        imp.notes
    );
}

#[test]
fn cpu_limit_with_node_size() {
    let imp = nodepool::from_nodepool(
        &docs("nodepool-default.yaml")[0],
        &NodePoolContext {
            usage_nodes: Some(12.0),
            usage_cpu: Some(940.0),
            node_cpu: Some(16.0),
            ..NodePoolContext::default()
        },
    )
    .unwrap();
    // (1000 - 940) / 16 = 3.75: 3 more nodes, less than the 38 nodes allow.
    let p = imp.contract.action("provision", "default.a").unwrap();
    assert_eq!(p.blast_radius.as_ref().unwrap().max_amount, Some(3.0));
    assert!(imp.notes.is_empty(), "{:?}", imp.notes);
}

#[test]
fn overlapping_and_unlimited_nodepools() {
    let ds = docs("nodepool-overlap.yaml");
    let overlaps = nodepool::nodepool_overlaps(&ds);
    assert_eq!(overlaps.len(), 1, "{overlaps:?}");
    assert!(overlaps[0].contains("general and spot"));

    let ctx = NodePoolContext::default();
    let general = nodepool::from_nodepool(&ds[0], &ctx).unwrap();
    assert_valid(&general.contract);
    assert_eq!(general.contract.controller.plan.version, "generation-1");
    assert!(
        general.contract.actions[0].blast_radius.is_none(),
        "cpu limit without node size"
    );

    let spot = nodepool::from_nodepool(&ds[1], &ctx).unwrap();
    assert_valid(&spot.contract);
    assert!(
        spot.notes.iter().any(|n| n.contains("no limits")),
        "{:?}",
        spot.notes
    );
    assert!(spot.notes.iter().any(|n| n.contains("never expire")));
    let names: Vec<&str> = spot
        .contract
        .actions
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    assert_eq!(names, ["provision", "consolidate", "drift"]);
    // WhenEmpty: only the unrestricted budget (3 nodes) applies to consolidate;
    // drift takes the smaller of 3 and its own 1.
    let c = &spot.contract;
    assert_eq!(
        c.action("consolidate", "spot.a")
            .unwrap()
            .blast_radius
            .as_ref()
            .unwrap()
            .max_amount,
        Some(3.0)
    );
    assert_eq!(
        c.action("drift", "spot.a")
            .unwrap()
            .blast_radius
            .as_ref()
            .unwrap()
            .max_amount,
        Some(1.0)
    );
    assert!(c.triggers[0].condition.zones.is_empty());

    let gpu = nodepool::from_nodepool(&ds[2], &ctx).unwrap();
    assert_valid(&gpu.contract);
    assert!(gpu.contract.action("consolidate", "gpu.a").is_none());
    assert!(gpu.notes.iter().any(|n| n.contains("consolidation is off")));
    assert_eq!(
        gpu.contract.actions[0]
            .blast_radius
            .as_ref()
            .unwrap()
            .max_amount,
        Some(4.0)
    );
}

#[test]
fn rejects_what_it_cannot_express() {
    let mut np = docs("nodepool-default.yaml")[0].clone();
    np["apiVersion"] = "karpenter.sh/v1beta1".into();
    assert!(nodepool::from_nodepool(&np, &NodePoolContext::default()).is_err());
    let mut np = docs("nodepool-default.yaml")[0].clone();
    np["spec"]["template"]["spec"]["requirements"][0]["values"][0] = "zone.a".into();
    let e = nodepool::from_nodepool(&np, &NodePoolContext::default()).unwrap_err();
    assert!(e.contains("dot"), "{e}");
    let mut np = docs("nodepool-default.yaml")[0].clone();
    np["spec"]["disruption"]["budgets"][1]
        .as_object_mut()
        .unwrap()
        .remove("duration");
    assert!(nodepool::from_nodepool(&np, &NodePoolContext::default()).is_err());
}

#[test]
fn version_1_cannot_use_version_2_fields() {
    let mut c = contract::load(&root().join("contracts/sim/autoscaler.json")).unwrap();
    c.enforcement = Some(Enforcement::Enforce);
    assert!(c.check().unwrap_err().contains("schema_version 2"));
    c.schema_version = "2.0".into();
    c.check().unwrap();
    // Version 1 means report; the cap wins over the contract.
    let a = c.actions[0].clone();
    assert_eq!(
        c.enforcement_for(&a, Enforcement::Enforce),
        Enforcement::Enforce
    );
    assert_eq!(
        c.enforcement_for(&a, Enforcement::Report),
        Enforcement::Report
    );
    c.enforcement = None;
    assert_eq!(
        c.enforcement_for(&a, Enforcement::Enforce),
        Enforcement::Report
    );
}

/// A filter over the default pool's contract (zones a, b, c) and the
/// simulator's autoscaler, at wall-clock `epoch` for stream time 0.
fn filter(epoch: &str) -> ControlFilter<McpGate, KernelEvidence> {
    let mut np = docs("nodepool-default.yaml")[0].clone();
    np["spec"]["template"]["spec"]["requirements"][0]["values"] =
        serde_json::json!(["a", "b", "c"]);
    let pool = nodepool::from_nodepool(&np, &NodePoolContext::default())
        .unwrap()
        .contract;
    let hpa = contract::load(&root().join("contracts/sim/autoscaler.json")).unwrap();
    let mut f = ControlFilter::new(
        vec![pool, hpa],
        McpGate::new(),
        KernelEvidence::new(),
        FilterConfig {
            epoch_ns: contract::parse_date_days(epoch).unwrap() * 86_400 * SEC,
            ..FilterConfig::default()
        },
    );
    // 30 nodes ready across the pool, signals at full confidence.
    for (z, n) in [("a", 10.0), ("b", 10.0), ("c", 10.0)] {
        for t in 0..4 {
            let p = |v| Point {
                at_ns: t * 10 * SEC,
                value: v,
                confidence: 255,
            };
            f.signals.push_named("k8s.node.ready", z, false, p(n));
            f.signals.push_named("k8s.pods.pending", z, false, p(0.0));
            f.signals
                .push_named("k8s.node.requested_cpu", z, false, p(20.0));
        }
    }
    f
}

fn call(at_s: i64, controller: &str, action: &str, target: &str, by: f64) -> Call {
    Call {
        at_ns: at_s * SEC,
        controller: controller.into(),
        action: action.into(),
        target: target.into(),
        amount: Some(by),
        ..Call::default()
    }
}

#[test]
fn budgets_scheduled_and_pool_wide() {
    // Saturday 2026-12-19, 10:00 UTC: only 10% of 30 nodes applies.
    let mut f = filter("2026-12-19");
    let t = 10 * 3600;
    let ok = f.evaluate(
        &call(t, "karpenter/default", "consolidate", "default.a", 3.0),
        true,
    );
    assert_eq!(ok.flags & cf::UNSAFE, 0, "{:?}", ok.reasons);
    let over = f.evaluate(
        &call(
            t + 900,
            "karpenter/default",
            "consolidate",
            "default.b",
            4.0,
        ),
        true,
    );
    assert_ne!(over.flags & cf::UNSAFE, 0);
    assert!(
        over.reasons[0].contains("k8s.node.ready"),
        "{:?}",
        over.reasons
    );
    // Monday 2026-12-14, 10:00 UTC: the 0-node business-hours budget.
    let mut f = filter("2026-12-14");
    let v = f.evaluate(
        &call(t, "karpenter/default", "consolidate", "default.a", 1.0),
        true,
    );
    assert_ne!(v.flags & cf::UNSAFE, 0);
    assert!(
        v.reasons.iter().any(|r| r.contains("scheduled")),
        "{:?}",
        v.reasons
    );
    // 18:00 the same Monday: the window has closed.
    let v = f.evaluate(
        &call(
            18 * 3600,
            "karpenter/default",
            "consolidate",
            "default.a",
            1.0,
        ),
        true,
    );
    assert_eq!(v.flags & cf::UNSAFE, 0, "{:?}", v.reasons);
}

#[test]
fn churn_and_zone_conflicts() {
    let mut f = filter("2026-12-19");
    let k = "karpenter/default";
    let mut flags = 0;
    // provision, consolidate, provision, consolidate: three reversals.
    for (i, a) in ["provision", "consolidate", "provision", "consolidate"]
        .iter()
        .enumerate()
    {
        let v = f.evaluate(&call(100 + 100 * i as i64, k, a, "default.a", 1.0), true);
        if i < 3 {
            assert_eq!(v.flags & cf::APPLIED_TOO_LONG, 0, "{i}: {:?}", v.reasons);
        }
        flags = v.flags;
    }
    assert_ne!(flags & cf::APPLIED_TOO_LONG, 0);
    // The HPA scales payment out in zone b; Karpenter then consolidates there.
    let mut f = filter("2026-12-19");
    f.evaluate(
        &call(1000, "autoscaler", "scale_out", "payment.b", 1.0),
        true,
    );
    let v = f.evaluate(&call(1200, k, "consolidate", "default.b", 1.0), true);
    assert_ne!(v.flags & cf::CONFLICT, 0, "{:?}", v.reasons);
    // Not in another zone, and not after the conflict window.
    let v = f.evaluate(&call(1210, k, "consolidate", "default.c", 1.0), true);
    assert_eq!(v.flags & cf::CONFLICT, 0, "{:?}", v.reasons);
    let v = f.evaluate(&call(1400, k, "consolidate", "default.b", 1.0), true);
    assert_eq!(v.flags & cf::CONFLICT, 0, "{:?}", v.reasons);
}

#[test]
fn pending_pods_expect_provision() {
    let mut f = filter("2026-12-19");
    let mut out = Vec::new();
    for t in 0..200 {
        let pending = if (50..150).contains(&t) { 6.0 } else { 0.0 };
        f.signals.push_named(
            "k8s.pods.pending",
            "b",
            false,
            Point {
                at_ns: t * SEC,
                value: pending,
                confidence: 255,
            },
        );
        out.extend(f.advance(t * SEC));
    }
    let np: Vec<_> = out
        .iter()
        .filter(|v| v.flags & cf::NOT_PROVIDED != 0)
        .collect();
    assert_eq!(np.len(), 1, "{out:?}");
    assert_eq!(np[0].target, "default.b");
}

#[test]
fn simulated_karpenter_contract_is_the_imported_nodepool() {
    let committed = contract::load(&root().join("contracts/sim/karpenter.json")).unwrap();
    let imported = nodepool::from_nodepool(
        &docs("nodepool-sim.yaml")[0],
        &NodePoolContext {
            controller: Some("karpenter".into()),
            karpenter_version: Some("1.15.0".into()),
            ..NodePoolContext::default()
        },
    )
    .unwrap()
    .contract;
    assert_eq!(
        committed, imported,
        "re-import contracts/examples/nodepool-sim.yaml"
    );
    assert_eq!(
        committed.controller.plan.version,
        plausibility_sim::sim::NODEPOOL_HASH
    );
}
