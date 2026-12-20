//! Contracts derived from what controllers already publish (ADR 13):
//! a Kubernetes `autoscaling/v2` HorizontalPodAutoscaler, and an OpenSLO
//! `SLO` (with optional `AlertPolicy`) for the controller that answers it.

use crate::contract::*;
use serde_json::Value;

fn get<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(v, |v, k| v.get(*k))
}

fn s(v: &Value, path: &[&str]) -> Option<String> {
    get(v, path).and_then(|x| match x {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn f(v: &Value, path: &[&str]) -> Option<f64> {
    get(v, path).and_then(Value::as_f64)
}

/// Parse YAML or JSON (YAML is a superset).
pub fn parse_doc(text: &str) -> Result<Value, String> {
    serde_yaml::from_str::<Value>(text).map_err(|e| e.to_string())
}

/// Blast radius from HPA scaling rules: the most a policy allows in one
/// period (Kubernetes' default `selectPolicy: Max` takes the larger).
fn hpa_blast(
    rules: Option<&Value>,
    default_pods: Option<f64>,
    default_percent: f64,
) -> (BlastRadius, f64, f64) {
    let mut pods: Option<f64> = None;
    let mut percent: Option<f64> = None;
    let mut period = 15.0f64;
    let policies = rules
        .and_then(|r| r.get("policies"))
        .and_then(Value::as_array);
    let select_min = rules
        .and_then(|r| r.get("selectPolicy"))
        .and_then(Value::as_str)
        == Some("Min");
    if let Some(ps) = policies {
        for p in ps {
            let v = p.get("value").and_then(Value::as_f64).unwrap_or(0.0);
            period = p
                .get("periodSeconds")
                .and_then(Value::as_f64)
                .unwrap_or(period);
            let pick = |cur: Option<f64>| {
                Some(cur.map_or(v, |c| if select_min { c.min(v) } else { c.max(v) }))
            };
            match p.get("type").and_then(Value::as_str) {
                Some("Pods") => pods = pick(pods),
                Some("Percent") => percent = pick(percent),
                _ => {}
            }
        }
    } else {
        pods = default_pods;
        percent = Some(default_percent);
    }
    let window = rules
        .and_then(|r| r.get("stabilizationWindowSeconds"))
        .and_then(Value::as_f64)
        .unwrap_or(-1.0);
    (
        BlastRadius {
            // A percent policy without a pods policy bounds by fraction only.
            max_amount: if percent.is_some() && pods.is_some() && !select_min {
                None
            } else {
                pods
            },
            max_fraction: percent.map(|p| (p / 100.0).min(1.0)),
            ..BlastRadius::default()
        },
        period,
        window,
    )
}

/// A HorizontalPodAutoscaler (`autoscaling/v2`) as a control contract.
/// The scale target's name is taken as the component; zones are any.
pub fn from_hpa(doc: &Value, controller_id: Option<&str>) -> Result<Contract, String> {
    if s(doc, &["kind"]).as_deref() != Some("HorizontalPodAutoscaler") {
        return Err("not a HorizontalPodAutoscaler".into());
    }
    let name = s(doc, &["metadata", "name"]).ok_or("metadata.name missing")?;
    let ns = s(doc, &["metadata", "namespace"]).unwrap_or_else(|| "default".into());
    let comp =
        s(doc, &["spec", "scaleTargetRef", "name"]).ok_or("spec.scaleTargetRef.name missing")?;
    let mut signals = Vec::new();
    for m in get(doc, &["spec", "metrics"])
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let sig = match s(m, &["type"]).as_deref() {
            Some("Resource") | Some("ContainerResource") => {
                let r =
                    s(m, &["resource", "name"]).or_else(|| s(m, &["containerResource", "name"]));
                r.map(|r| format!("{{component}}.{r}_pct"))
            }
            Some("Pods") => s(m, &["pods", "metric", "name"]).map(|n| format!("{{component}}.{n}")),
            Some("Object") => s(m, &["object", "metric", "name"]),
            Some("External") => s(m, &["external", "metric", "name"]),
            _ => None,
        };
        if let Some(name) = sig {
            signals.push(SignalRead {
                name,
                scope: Scope::Target,
                min_confidence: 0.6,
            });
        }
    }
    if signals.is_empty() {
        // autoscaling/v2 default: 80% average CPU utilisation.
        signals.push(SignalRead {
            name: "{component}.cpu_pct".into(),
            scope: Scope::Target,
            min_confidence: 0.6,
        });
    }
    let target = format!("{comp}.*");
    // Kubernetes defaults: scale up max(4 pods, 100%) per 15 s, no
    // stabilisation; scale down 100% per 15 s, 300 s stabilisation.
    let (up, up_period, _) =
        hpa_blast(get(doc, &["spec", "behavior", "scaleUp"]), Some(4.0), 100.0);
    let (down, down_period, down_window) =
        hpa_blast(get(doc, &["spec", "behavior", "scaleDown"]), None, 100.0);
    let down_window = if down_window < 0.0 {
        300.0
    } else {
        down_window
    };
    let max_replicas = f(doc, &["spec", "maxReplicas"]);
    let mut up = up;
    if let (None, Some(m)) = (up.max_amount, max_replicas) {
        up.max_amount = Some(m);
    }
    let effect_signal = signals[0].name.clone();
    let actions = vec![
        ActionSpec {
            name: "scale_out".into(),
            target: target.clone(),
            direction: Direction::Up,
            blast_radius: Some(up),
            max_repeats: Some(MaxRepeats {
                count: (600.0 / up_period.max(15.0)).ceil() as u32,
                window_s: 600.0,
            }),
            conflicts_with: vec!["scale_in".into()],
            conflict_window_s: Some(down_window.max(60.0)),
            expected_effect: Some(Effect {
                signal: effect_signal,
                direction: Direction::Down,
                magnitude: 0.1,
                deadline_s: 180.0,
            }),
            ..ActionSpec::default()
        },
        ActionSpec {
            name: "scale_in".into(),
            target,
            direction: Direction::Down,
            blast_radius: Some(down),
            readiness: (down_window > 0.0).then(|| Readiness {
                after: vec!["scale_out".into()],
                settle_s: down_window,
            }),
            max_repeats: Some(MaxRepeats {
                count: (600.0 / down_period.max(15.0)).ceil() as u32,
                window_s: 600.0,
            }),
            conflicts_with: vec!["scale_out".into()],
            conflict_window_s: Some(down_window.max(60.0)),
            ends: Some("scale_out".into()),
            ..ActionSpec::default()
        },
    ];
    let version = s(doc, &["metadata", "resourceVersion"])
        .or_else(|| s(doc, &["metadata", "generation"]))
        .unwrap_or_else(|| "unversioned".into());
    Ok(Contract {
        schema: None,
        schema_version: SCHEMA_VERSION.into(),
        source: Some(Source {
            kind: "kubernetes-hpa".into(),
            document: Some(format!("{ns}/{name}")),
            imported_at: None,
        }),
        controller: Controller {
            id: controller_id.map_or_else(|| format!("hpa/{ns}/{name}"), str::to_string),
            kind: ControllerKind::Automated,
            version: s(doc, &["apiVersion"]).unwrap_or_else(|| "autoscaling/v2".into()),
            plan: Plan {
                kind: "configuration".into(),
                name: Some(format!("HorizontalPodAutoscaler {ns}/{name}")),
                version,
                applies_to: Default::default(),
                max_changes: None,
            },
            time_constant_s: None,
        },
        signals,
        actions,
        triggers: Vec::new(),
        low_confidence: LowConfidence {
            policy: Policy::Hold,
            fallback_action: None,
        },
        enforcement: None,
    })
}

/// Who answers an SLO and how (OpenSLO does not say).
#[derive(Clone, Debug)]
pub struct SloResponder {
    pub controller: String,
    pub kind: ControllerKind,
    pub version: String,
    pub runbook: String,
    pub runbook_version: String,
    pub action: String,
    pub target: String,
    pub within_s: f64,
}

/// Duration like `5m`, `1h`, `30s`, `2d` in seconds.
fn duration_s(d: &str) -> Option<f64> {
    let (n, unit) = d.split_at(d.find(|c: char| !c.is_ascii_digit() && c != '.')?);
    let n: f64 = n.parse().ok()?;
    Some(
        n * match unit {
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            "d" => 86_400.0,
            "w" => 604_800.0,
            _ => return None,
        },
    )
}

fn metric_name(v: Option<&Value>) -> Option<String> {
    let v = v?;
    s(v, &["metricSource", "spec", "query"])
        .or_else(|| s(v, &["metricSource", "spec", "metric"]))
        .or_else(|| s(v, &["metricSource", "metricSourceRef"]))
}

/// An OpenSLO `SLO` (v1) as a contract trigger for its responder. The
/// trigger fires when the bad-to-total ratio exceeds the error budget rate
/// times the alert's burn-rate threshold (`1 - target` without an alert
/// policy) for `alertAfter` (default 5 minutes). Metric queries must be
/// plain series names (`api.errors_total`), as in the simulator.
pub fn from_openslo(docs: &[Value], who: &SloResponder) -> Result<Contract, String> {
    let slo = docs
        .iter()
        .find(|d| s(d, &["kind"]).as_deref() == Some("SLO"))
        .ok_or("no SLO document")?;
    let name = s(slo, &["metadata", "name"]).ok_or("metadata.name missing")?;
    let ratio = get(slo, &["spec", "indicator", "spec", "ratioMetric"])
        .ok_or("only ratioMetric indicators are supported")?;
    let total = metric_name(ratio.get("total")).ok_or("ratioMetric.total query missing")?;
    let bad = metric_name(ratio.get("bad"))
        .ok_or("ratioMetric.bad query missing (good-only SLIs are not supported)")?;
    let target = get(slo, &["spec", "objectives"])
        .and_then(Value::as_array)
        .and_then(|o| o.first())
        .and_then(|o| o.get("target").and_then(Value::as_f64))
        .ok_or("objectives[0].target missing")?;
    // Burn-rate alert condition: inline in the SLO's alertPolicies or a
    // separate AlertCondition document.
    let cond = docs
        .iter()
        .find(|d| s(d, &["kind"]).as_deref() == Some("AlertCondition"))
        .and_then(|d| get(d, &["spec", "condition"]))
        .or_else(|| {
            get(slo, &["spec", "alertPolicies"])
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|p| get(p, &["spec", "conditions"]))
                .and_then(Value::as_array)
                .and_then(|c| c.first())
                .and_then(|c| get(c, &["spec", "condition"]))
        });
    let burn = cond.and_then(|c| f(c, &["threshold"])).unwrap_or(1.0);
    let for_s = cond
        .and_then(|c| s(c, &["alertAfter"]))
        .and_then(|d| duration_s(&d))
        .unwrap_or(300.0);
    // Rounded so that 0.995 and burn 50 give 0.25, not 0.2500000000000002.
    let above = (((1.0 - target) * burn).min(1.0) * 1e9).round() / 1e9;
    let zones = vec!["a".to_string(), "b".into(), "c".into()];
    let action_target = who.target.replace("{zone}", "*");
    Ok(Contract {
        schema: None,
        schema_version: SCHEMA_VERSION.into(),
        source: Some(Source {
            kind: "openslo".into(),
            document: Some(name.clone()),
            imported_at: None,
        }),
        controller: Controller {
            id: who.controller.clone(),
            kind: who.kind,
            version: who.version.clone(),
            plan: Plan {
                kind: "runbook".into(),
                name: Some(who.runbook.clone()),
                version: who.runbook_version.clone(),
                applies_to: Default::default(),
                max_changes: None,
            },
            time_constant_s: None,
        },
        signals: vec![
            SignalRead {
                name: bad.clone(),
                scope: Scope::Target,
                min_confidence: 0.8,
            },
            SignalRead {
                name: total.clone(),
                scope: Scope::Target,
                min_confidence: 0.8,
            },
        ],
        actions: vec![ActionSpec {
            name: who.action.clone(),
            target: action_target,
            ..ActionSpec::default()
        }],
        triggers: vec![Trigger {
            name: format!("SLO {name} burn rate {burn}"),
            condition: Condition {
                signal: bad,
                per: Some(total),
                above,
                for_s,
                zones,
            },
            expect: Expect {
                action: who.action.clone(),
                target: who.target.clone(),
                within_s: who.within_s,
            },
        }],
        low_confidence: LowConfidence {
            policy: Policy::Escalate,
            fallback_action: None,
        },
        enforcement: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration_s("5m"), Some(300.0));
        assert_eq!(duration_s("1h"), Some(3600.0));
        assert_eq!(duration_s("x"), None);
    }

    #[test]
    fn hpa_defaults() {
        let doc = parse_doc("kind: HorizontalPodAutoscaler\nmetadata: {name: web}\nspec: {scaleTargetRef: {name: web}, maxReplicas: 10}\n").unwrap();
        let c = from_hpa(&doc, None).unwrap();
        assert_eq!(c.controller.id, "hpa/default/web");
        assert_eq!(c.signals[0].name, "{component}.cpu_pct");
        let up = c.actions[0].blast_radius.as_ref().unwrap();
        assert_eq!(up.max_fraction, Some(1.0));
        assert_eq!(c.actions[1].readiness.as_ref().unwrap().settle_s, 300.0);
        c.check().unwrap();
    }
}
