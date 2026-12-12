//! An undeclared expected effect learned from action and outcome pairs
//! (`ruvector-sona`), then used with its lower confidence.

use plausibility_control::contract;
use plausibility_control::filter::{Call, ControlFilter, FilterConfig};
use plausibility_control::gate::{KernelEvidence, McpGate};
use plausibility_control::signals::Point;
use plausibility_corpus::{EffectOrigin, model_flags};
use plausibility_model::contradiction::SheafContradiction;
use plausibility_model::learn::SonaLearner;
use plausibility_model::traits::EffectLearner;
use plausibility_model::{ModelConfig, ModelFilter};
use serde_json::json;
use std::path::Path;

const SEC: i64 = 1_000_000_000;

#[test]
fn learned_effect_is_used_and_marked() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/sim/autoscaler.json");
    let c = contract::load(&root).unwrap();
    // The autoscaler's scale_in declares no expected effect.
    assert!(
        c.action("scale_in", "payment.a")
            .unwrap()
            .expected_effect
            .is_none()
    );
    let mut f = ControlFilter::new(
        vec![c.clone()],
        McpGate::new(),
        KernelEvidence::new(),
        FilterConfig::default(),
    );
    let mut m = ModelFilter::new(
        vec![c],
        SheafContradiction::default(),
        SonaLearner::default(),
        ModelConfig::default(),
    );
    let calls = [300, 600, 900, 1200];
    let mut verdicts = Vec::new();
    for t in 0..1500 {
        let now = t * SEC;
        if t % 5 == 0 {
            // CPU rises 30 % 10 s after each of the first three scale-ins;
            // after the fourth it does not.
            let steps = calls[..3].iter().filter(|&&c| t >= c + 10).count();
            let cpu = 40.0 * 1.3f64.powi(steps as i32);
            for (name, v) in [
                ("payment.cpu_pct", cpu),
                ("payment.latency_ms", 20.0 + (t % 3) as f64 * 0.1),
                ("payment.throughput_rps", 100.0),
            ] {
                f.signals.push_named(
                    name,
                    "a",
                    false,
                    Point {
                        at_ns: now,
                        value: v,
                        confidence: 255,
                    },
                );
            }
        }
        if calls.contains(&t) {
            let call = Call {
                at_ns: now,
                controller: "autoscaler".into(),
                action: "scale_in".into(),
                target: "payment.a".into(),
                amount: Some(1.0),
                ..Call::default()
            };
            let v = f.evaluate(&call, true);
            m.on_call(&call, &json!({"by": 1}), &v, true, &f);
        }
        m.advance(now, &f.signals);
        verdicts.extend(m.take());
    }
    assert_eq!(m.learner().recorded(), 4);
    let judged: Vec<_> = verdicts.iter().filter(|v| v.expected.is_some()).collect();
    assert_eq!(judged.len(), 1, "{verdicts:#?}");
    let v = judged[0];
    let e = v.expected.as_ref().unwrap();
    assert_eq!(e.origin, EffectOrigin::Learned);
    assert_eq!(
        (e.signal.as_str(), e.direction.as_str()),
        ("payment.cpu_pct", "up")
    );
    assert!((e.magnitude - 0.15).abs() < 0.01, "{}", e.magnitude);
    assert_eq!(v.at_ns, 1320 * SEC);
    assert!(v.flags & model_flags::MISMATCH != 0);
}
