//! Contracts against `schemas/control-contract.schema.json` (criterion 21):
//! the simulated controllers' contracts, the importers' output, and
//! contracts the schema must reject.

use plausibility_control::contract::{self, Contract, ControllerKind, Policy};
use plausibility_control::import::{self, SloResponder};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn validator() -> jsonschema::Validator {
    let text =
        std::fs::read_to_string(root().join("schemas/control-contract.schema.json")).unwrap();
    let schema: Value = serde_json::from_str(&text).unwrap();
    jsonschema::validator_for(&schema).expect("schema compiles")
}

fn assert_valid(v: &jsonschema::Validator, doc: &Value, what: &str) {
    let errors: Vec<String> = v
        .iter_errors(doc)
        .map(|e| format!("{} at {}", e, e.instance_path))
        .collect();
    assert!(errors.is_empty(), "{what}: {errors:?}");
}

#[test]
fn simulated_controllers_contracts_validate() {
    let v = validator();
    let dir = root().join("contracts/sim");
    let mut ids = Vec::new();
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_valid(&v, &doc, &p.display().to_string());
        ids.push(contract::load(&p).unwrap().controller.id);
    }
    ids.sort();
    assert_eq!(
        ids,
        ["ai_sre", "autoscaler", "deployer", "karpenter", "operator"]
    );
    // The kinds ADR 13 asks for: automated, AI and human.
    let kinds: Vec<ControllerKind> = contract::load_dir(&dir)
        .unwrap()
        .iter()
        .map(|c| c.controller.kind)
        .collect();
    for k in [
        ControllerKind::Automated,
        ControllerKind::Ai,
        ControllerKind::Human,
    ] {
        assert!(kinds.contains(&k), "{k:?}");
    }
}

fn to_value(c: &Contract) -> Value {
    serde_json::to_value(c).unwrap()
}

#[test]
fn hpa_import_validates_and_keeps_its_limits() {
    let v = validator();
    let text = std::fs::read_to_string(root().join("contracts/examples/hpa-payment.yaml")).unwrap();
    let c = import::from_hpa(&import::parse_doc(&text).unwrap(), Some("autoscaler")).unwrap();
    assert_valid(&v, &to_value(&c), "hpa import");
    assert_eq!(c.controller.plan.version, "48211");
    let names: Vec<&str> = c.signals.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["{component}.cpu_pct", "{component}.throughput_rps"]);
    let up = c.action("scale_out", "payment.b").unwrap();
    // selectPolicy Min: the smaller of 4 pods and 50 %.
    let br = up.blast_radius.as_ref().unwrap();
    assert_eq!((br.max_amount, br.max_fraction), (Some(4.0), Some(0.5)));
    let down = c.action("scale_in", "payment.c").unwrap();
    assert_eq!(down.readiness.as_ref().unwrap().settle_s, 300.0);
    assert_eq!(down.blast_radius.as_ref().unwrap().max_amount, Some(1.0));
    assert!(
        c.action("scale_in", "api.c").is_none(),
        "only its own scale target"
    );
}

#[test]
fn openslo_import_validates_and_matches_the_simulated_trigger() {
    let v = validator();
    let text =
        std::fs::read_to_string(root().join("contracts/examples/openslo-api-availability.yaml"))
            .unwrap();
    let docs: Vec<Value> = serde_yaml::Deserializer::from_str(&text)
        .map(|d| serde::Deserialize::deserialize(d).unwrap())
        .collect();
    let c = import::from_openslo(
        &docs,
        &SloResponder {
            controller: "ai_sre".into(),
            kind: ControllerKind::Ai,
            version: "sre-agent-0.9".into(),
            runbook: "zone evacuation".into(),
            runbook_version: "prompt-12".into(),
            action: "shift_traffic".into(),
            target: "zone.{zone}".into(),
            within_s: 120.0,
        },
    )
    .unwrap();
    assert_valid(&v, &to_value(&c), "openslo import");
    let t = &c.triggers[0];
    // (1 - 0.995) x burn rate 50 = 0.25 for 45 s: the hand-written ai_sre trigger.
    assert!((t.condition.above - 0.25).abs() < 1e-9);
    assert_eq!(t.condition.for_s, 45.0);
    assert_eq!(t.condition.per.as_deref(), Some("api.requests_total"));
    assert_eq!(c.low_confidence.policy, Policy::Escalate);
    let hand = contract::load(&root().join("contracts/sim/ai_sre.json")).unwrap();
    assert_eq!(hand.triggers[0].condition, t.condition);
    assert_eq!(hand.triggers[0].expect, t.expect);
}

#[test]
fn schema_rejects_bad_contracts() {
    let v = validator();
    let good: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("contracts/sim/operator.json")).unwrap(),
    )
    .unwrap();
    assert!(v.is_valid(&good));
    let bad = |f: &dyn Fn(&mut Value)| {
        let mut d = good.clone();
        f(&mut d);
        d
    };
    let cases: Vec<(&str, Value)> = vec![
        (
            "no controller",
            bad(&|d| {
                d.as_object_mut().unwrap().remove("controller");
            }),
        ),
        (
            "bad kind",
            bad(&|d| d["controller"]["kind"] = json!("robot")),
        ),
        (
            "major version 3",
            bad(&|d| d["schema_version"] = json!("3.0")),
        ),
        (
            "version 1 with enforcement",
            bad(&|d| d["enforcement"] = json!("enforce")),
        ),
        (
            "version 1 with a schedule",
            bad(&|d| {
                d["actions"][0]["blast_radius"] =
                    json!({"schedules": [{"cron": "@daily", "duration_s": 60}]})
            }),
        ),
        (
            "bad enforcement",
            bad(&|d| {
                d["schema_version"] = json!("2.0");
                d["enforcement"] = json!("maybe")
            }),
        ),
        (
            "confidence above 1",
            bad(&|d| d["signals"][0]["min_confidence"] = json!(1.5)),
        ),
        (
            "fallback without action",
            bad(&|d| d["low_confidence"] = json!({"policy": "fallback"})),
        ),
        (
            "unknown field",
            bad(&|d| d["actions"][0]["blast"] = json!(3)),
        ),
        ("no actions", bad(&|d| d["actions"] = json!([]))),
        (
            "bad date",
            bad(&|d| d["actions"][2]["exercise"]["last_exercised"] = json!("May 2026")),
        ),
        (
            "bad direction",
            bad(&|d| d["actions"][0]["direction"] = json!("sideways")),
        ),
    ];
    for (what, d) in cases {
        assert!(!v.is_valid(&d), "schema accepted: {what}");
    }
    // Version 2 fields under version 2 are fine.
    assert!(v.is_valid(&bad(&|d| {
        d["schema_version"] = json!("2.0");
        d["enforcement"] = json!("enforce");
        d["actions"][0]["churn"] = json!({"with": ["x"], "max_reversals": 2, "window_s": 600});
    })));
    // The fallback policy with its action is fine.
    assert!(v.is_valid(&bad(&|d| d["low_confidence"] =
        json!({"policy": "fallback", "fallback_action": "restore_traffic"}))));
}
