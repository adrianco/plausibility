//! A Karpenter NodePool (`karpenter.sh/v1`) as a control contract
//! (ADR 22, decision 6; docs/spec/kubernetes.md, "Contract from a NodePool").
//!
//! | Contract | From the NodePool |
//! | --- | --- |
//! | controller | `karpenter/<name>`; plan version from the `karpenter.sh/nodepool-hash` annotation, else the generation |
//! | actions | `provision`, `consolidate`, `drift`, `expire`, on `<name>.<zone>` |
//! | blast radius | `provision`: room under `limits`; `consolidate` and `drift`: disruption `budgets` that apply to them (by `reasons`), scheduled budgets as `schedules` |
//! | readiness | `consolidate`: `consolidateAfter` after a `provision` |
//! | churn and conflicts | `provision` and `consolidate` loops on one pool; HPA `scale_out` against `consolidate` in the same zone |
//! | trigger | pods pending for 30 s expect `provision` within 60 s |
//! | expected effect | `provision`: pending pods fall within the launch deadline |
//!
//! In `karpenter.sh/v1` expiration is forceful: budgets do not apply to it,
//! so `expire` has no blast radius, and `terminationGracePeriod` bounds how
//! long it may take.

use crate::contract::*;
use serde_json::Value;

/// Series names the contract reads (docs/spec/kubernetes.md, "Signals").
pub const PENDING: &str = "k8s.pods.pending";
pub const REQUESTED_CPU: &str = "k8s.node.requested_cpu";
pub const NODES_READY: &str = "k8s.node.ready";
const ZONE_LABEL: &str = "topology.kubernetes.io/zone";
const HASH_ANNOTATION: &str = "karpenter.sh/nodepool-hash";
/// Default launch deadline for `provision`'s expected effect (learned per
/// zone and instance family by the model filter).
pub const LAUNCH_DEADLINE_S: f64 = 300.0;

/// What the importer cannot read from the NodePool itself.
#[derive(Clone, Debug, Default)]
pub struct NodePoolContext {
    /// Contract controller id (default `karpenter/<name>`).
    pub controller: Option<String>,
    /// Karpenter's version, from its Deployment image.
    pub karpenter_version: Option<String>,
    /// The pool's current usage (`karpenter_nodepools_usage`): nodes, CPU
    /// cores, memory bytes.
    pub usage_nodes: Option<f64>,
    pub usage_cpu: Option<f64>,
    pub usage_memory: Option<f64>,
    /// Allocatable per node, to turn CPU and memory limits into nodes.
    pub node_cpu: Option<f64>,
    pub node_memory: Option<f64>,
}

/// An imported contract and what the importer could not express.
#[derive(Clone, Debug)]
pub struct Imported {
    pub contract: Contract,
    pub notes: Vec<String>,
}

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

/// A Kubernetes quantity (`500m`, `1000`, `64Gi`, `1e3`) as a number.
pub fn quantity(q: &str) -> Option<f64> {
    let q = q.trim();
    let split = q
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
        .unwrap_or(q.len());
    let (num, suffix) = q.split_at(split);
    let n: f64 = num.parse().ok()?;
    let mult = match suffix {
        "" => 1.0,
        "m" => 1e-3,
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        "E" => 1e18,
        "Ki" => 1024.0,
        "Mi" => 1024.0f64.powi(2),
        "Gi" => 1024.0f64.powi(3),
        "Ti" => 1024.0f64.powi(4),
        "Pi" => 1024.0f64.powi(5),
        "Ei" => 1024.0f64.powi(6),
        e if e.starts_with(['e', 'E']) => 10f64.powi(e[1..].parse().ok()?),
        _ => return None,
    };
    Some(n * mult)
}

/// A Go duration (`1m`, `720h`, `1h30m`, `90s`, `500ms`) in seconds;
/// `Never` is `None`.
pub fn go_duration_s(d: &str) -> Result<Option<f64>, String> {
    let d = d.trim();
    if d == "Never" {
        return Ok(None);
    }
    let mut total = 0.0;
    let mut rest = d;
    if rest.is_empty() {
        return Err("empty duration".into());
    }
    while !rest.is_empty() {
        let n_end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .ok_or_else(|| format!("{d:?}: missing unit"))?;
        let n: f64 = rest[..n_end]
            .parse()
            .map_err(|_| format!("{d:?}: bad number"))?;
        rest = &rest[n_end..];
        let u_end = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        let unit = match &rest[..u_end] {
            "ns" => 1e-9,
            "us" | "µs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            u => return Err(format!("{d:?}: unknown unit {u:?}")),
        };
        total += n * unit;
        rest = &rest[u_end..];
    }
    Ok(Some(total))
}

/// One disruption budget.
#[derive(Clone, Debug)]
struct Budget {
    amount: Option<f64>,
    fraction: Option<f64>,
    schedule: Option<(String, f64)>,
    /// Empty: applies to every graceful disruption.
    reasons: Vec<String>,
}

fn budgets(np: &Value, notes: &mut Vec<String>) -> Result<Vec<Budget>, String> {
    let Some(list) = get(np, &["spec", "disruption", "budgets"]).and_then(Value::as_array) else {
        // Karpenter's default: 10% of the pool's nodes.
        return Ok(vec![Budget {
            amount: None,
            fraction: Some(0.1),
            schedule: None,
            reasons: Vec::new(),
        }]);
    };
    let mut out = Vec::new();
    for b in list {
        let nodes = s(b, &["nodes"]).unwrap_or_else(|| "10%".into());
        let (amount, fraction) = match nodes.strip_suffix('%') {
            Some(p) => (
                None,
                Some(
                    p.trim()
                        .parse::<f64>()
                        .map_err(|_| format!("budget nodes {nodes:?}"))?
                        / 100.0,
                ),
            ),
            None => (
                Some(
                    nodes
                        .trim()
                        .parse::<f64>()
                        .map_err(|_| format!("budget nodes {nodes:?}"))?,
                ),
                None,
            ),
        };
        let schedule = match (s(b, &["schedule"]), s(b, &["duration"])) {
            (Some(c), Some(d)) => {
                crate::cron::Cron::parse(&c).map_err(|e| format!("budget schedule: {e}"))?;
                let secs = go_duration_s(&d)?.ok_or("budget duration Never")?;
                Some((c, secs))
            }
            (None, None) => None,
            _ => return Err("a budget needs both schedule and duration, or neither".into()),
        };
        let reasons: Vec<String> = get(b, &["reasons"])
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| r.as_str().map(str::to_string))
            .collect();
        for r in &reasons {
            if !matches!(r.as_str(), "Underutilized" | "Empty" | "Drifted") {
                notes.push(format!(
                    "budget reason {r} is not a karpenter.sh/v1 reason; ignored"
                ));
            }
        }
        out.push(Budget {
            amount,
            fraction,
            schedule,
            reasons,
        });
    }
    Ok(out)
}

/// The blast radius from the budgets that apply to an action whose
/// disruption reasons are `reasons`.
fn budget_radius(bs: &[Budget], reasons: &[&str]) -> Option<BlastRadius> {
    let applies = |b: &&Budget| {
        b.reasons.is_empty() || b.reasons.iter().any(|r| reasons.contains(&r.as_str()))
    };
    let min = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, None) | (None, x) => x,
    };
    let mut br = BlastRadius {
        of: Some(NODES_READY.into()),
        ..BlastRadius::default()
    };
    let mut any = false;
    for b in bs.iter().filter(applies) {
        any = true;
        match &b.schedule {
            None => {
                br.max_amount = min(br.max_amount, b.amount);
                br.max_fraction = min(br.max_fraction, b.fraction.map(|f| f.min(1.0)));
            }
            Some((cron, dur)) => br.schedules.push(BudgetSchedule {
                cron: cron.clone(),
                duration_s: *dur,
                max_amount: b.amount,
                max_fraction: b.fraction.map(|f| f.min(1.0)),
            }),
        }
    }
    any.then_some(br)
}

/// Zones the pool may launch in, from a `topology.kubernetes.io/zone In`
/// requirement (empty: any).
fn zones(np: &Value) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for r in requirements(np) {
        if r.key == ZONE_LABEL && r.op == "In" {
            out = r.values.clone();
        }
    }
    if let Some(z) = out.iter().find(|z| z.contains('.')) {
        return Err(format!(
            "zone {z:?} contains a dot, which cannot be told apart in a target (ADR 22, decision 5)"
        ));
    }
    Ok(out)
}

#[derive(Clone, Debug)]
struct Requirement {
    key: String,
    op: String,
    values: Vec<String>,
}

fn requirements(np: &Value) -> Vec<Requirement> {
    get(np, &["spec", "template", "spec", "requirements"])
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some(Requirement {
                key: s(r, &["key"])?,
                op: s(r, &["operator"])?,
                values: get(r, &["values"])
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
            })
        })
        .collect()
}

/// Room under `limits`, in nodes.
fn room(np: &Value, ctx: &NodePoolContext, notes: &mut Vec<String>) -> Option<f64> {
    let limits = get(np, &["spec", "limits"]);
    let lim = |k: &str| limits.and_then(|l| s(l, &[k])).and_then(|q| quantity(&q));
    let mut room: Option<f64> = None;
    let mut take = |r: f64| room = Some(room.map_or(r, |x: f64| x.min(r)));
    if let Some(n) = lim("nodes") {
        take((n - ctx.usage_nodes.unwrap_or(0.0)).max(0.0).floor());
    }
    let mut unconverted = Vec::new();
    for (key, usage, per_node) in [
        ("cpu", ctx.usage_cpu, ctx.node_cpu),
        ("memory", ctx.usage_memory, ctx.node_memory),
    ] {
        let Some(l) = lim(key) else { continue };
        match per_node {
            Some(p) if p > 0.0 => take(((l - usage.unwrap_or(0.0)) / p).max(0.0).floor()),
            _ => unconverted.push(key),
        }
    }
    if room.is_none() {
        if limits.is_none_or(|l| l.as_object().is_none_or(|o| o.is_empty())) {
            notes.push("no limits: provision has no blast radius".into());
        } else {
            notes.push(format!(
                "limits on {} cannot be turned into nodes without the node size (--node-cpu, --node-memory): provision has no blast radius",
                unconverted.join(" and ")
            ));
        }
    } else if !unconverted.is_empty() {
        notes.push(format!(
            "limits on {} not applied to provision without the node size (--node-cpu, --node-memory)",
            unconverted.join(" and ")
        ));
    }
    if room.is_some()
        && ctx.usage_nodes.is_none()
        && ctx.usage_cpu.is_none()
        && ctx.usage_memory.is_none()
    {
        notes.push(
            "no current usage given (karpenter_nodepools_usage): provision's room assumes an empty pool".into(),
        );
    }
    room
}

/// A NodePool (`karpenter.sh/v1`) as a schema version 2 contract.
pub fn from_nodepool(np: &Value, ctx: &NodePoolContext) -> Result<Imported, String> {
    if s(np, &["kind"]).as_deref() != Some("NodePool") {
        return Err("not a NodePool".into());
    }
    match s(np, &["apiVersion"]).as_deref() {
        Some("karpenter.sh/v1") => {}
        Some(v) => return Err(format!("apiVersion {v}: only karpenter.sh/v1 is supported")),
        None => return Err("apiVersion missing".into()),
    }
    let name = s(np, &["metadata", "name"]).ok_or("metadata.name missing")?;
    if name.contains('.') {
        return Err(format!(
            "NodePool name {name:?} contains a dot, which cannot be told apart in a target"
        ));
    }
    let mut notes = Vec::new();
    let plan_version = get(np, &["metadata", "annotations", HASH_ANNOTATION])
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| s(np, &["metadata", "generation"]).map(|g| format!("generation-{g}")))
        .or_else(|| s(np, &["metadata", "resourceVersion"]))
        .unwrap_or_else(|| "unversioned".into());
    let zones = zones(np)?;
    let target = format!("{name}.*");
    let disruption = get(np, &["spec", "disruption"]);
    let policy = disruption
        .and_then(|d| s(d, &["consolidationPolicy"]))
        .unwrap_or_else(|| "WhenEmptyOrUnderutilized".into());
    let consolidate_after = match disruption.and_then(|d| s(d, &["consolidateAfter"])) {
        Some(d) => go_duration_s(&d)?,
        None => Some(0.0),
    };
    let bs = budgets(np, &mut notes)?;
    let consolidate_reasons: &[&str] = if policy == "WhenEmpty" {
        &["Empty"]
    } else {
        &["Underutilized", "Empty"]
    };
    let churn = |with: &str| Churn {
        with: vec![with.into()],
        max_reversals: 2,
        window_s: 600f64.max(10.0 * consolidate_after.unwrap_or(0.0)),
    };
    let mut actions = vec![ActionSpec {
        name: "provision".into(),
        target: target.clone(),
        direction: Direction::Up,
        blast_radius: room(np, ctx, &mut notes).map(|r| BlastRadius {
            max_amount: Some(r),
            ..BlastRadius::default()
        }),
        expected_effect: Some(Effect {
            signal: PENDING.into(),
            direction: Direction::Down,
            magnitude: 0.5,
            deadline_s: LAUNCH_DEADLINE_S,
        }),
        churn: Some(churn("consolidate")),
        ..ActionSpec::default()
    }];
    match consolidate_after {
        None => notes.push("consolidateAfter Never: consolidation is off".into()),
        Some(after) => actions.push(ActionSpec {
            name: "consolidate".into(),
            target: target.clone(),
            direction: Direction::Down,
            blast_radius: budget_radius(&bs, consolidate_reasons),
            readiness: (after > 0.0).then(|| Readiness {
                after: vec!["provision".into()],
                settle_s: after,
            }),
            conflicts_with: vec!["scale_out".into()],
            conflict_window_s: Some(300.0),
            conflict_scope: Some(ConflictScope::Zone),
            churn: Some(churn("provision")),
            ..ActionSpec::default()
        }),
    }
    actions.push(ActionSpec {
        name: "drift".into(),
        target: target.clone(),
        direction: Direction::Down,
        blast_radius: budget_radius(&bs, &["Drifted"]),
        conflicts_with: vec!["scale_out".into()],
        conflict_window_s: Some(300.0),
        conflict_scope: Some(ConflictScope::Zone),
        ..ActionSpec::default()
    });
    let tmpl = get(np, &["spec", "template", "spec"]);
    let expire_after = match tmpl.and_then(|t| s(t, &["expireAfter"])) {
        Some(d) => go_duration_s(&d)?,
        // Karpenter v1's default.
        None => Some(720.0 * 3600.0),
    };
    let grace = match tmpl.and_then(|t| s(t, &["terminationGracePeriod"])) {
        Some(d) => go_duration_s(&d)?,
        None => None,
    };
    if expire_after.is_some() {
        actions.push(ActionSpec {
            name: "expire".into(),
            target: target.clone(),
            direction: Direction::Down,
            max_duration_s: grace,
            ..ActionSpec::default()
        });
    } else {
        notes.push("expireAfter Never: nodes never expire".into());
    }
    let mut trigger_zones = zones.clone();
    trigger_zones.sort();
    let contract = Contract {
        schema: None,
        schema_version: SCHEMA_VERSION_2.into(),
        source: Some(Source {
            kind: "karpenter-nodepool".into(),
            document: Some(name.clone()),
            imported_at: None,
        }),
        controller: Controller {
            id: ctx
                .controller
                .clone()
                .unwrap_or_else(|| format!("karpenter/{name}")),
            kind: ControllerKind::Automated,
            version: ctx
                .karpenter_version
                .clone()
                .unwrap_or_else(|| "unversioned".into()),
            plan: Plan {
                kind: "configuration".into(),
                name: Some(format!("NodePool {name}")),
                version: plan_version,
                applies_to: Default::default(),
                max_changes: None,
            },
            time_constant_s: None,
        },
        signals: vec![
            SignalRead {
                name: PENDING.into(),
                scope: Scope::Target,
                min_confidence: 0.6,
            },
            SignalRead {
                name: REQUESTED_CPU.into(),
                scope: Scope::Target,
                min_confidence: 0.6,
            },
        ],
        actions,
        triggers: vec![Trigger {
            name: format!("pods pending for NodePool {name}"),
            condition: Condition {
                signal: PENDING.into(),
                per: None,
                above: 0.0,
                for_s: 30.0,
                zones: trigger_zones,
            },
            expect: Expect {
                action: "provision".into(),
                target: format!("{name}.{{zone}}"),
                within_s: 60.0,
            },
        }],
        low_confidence: LowConfidence {
            policy: Policy::Hold,
            fallback_action: None,
        },
        enforcement: Some(Enforcement::Report),
    };
    contract.check()?;
    Ok(Imported { contract, notes })
}

/// Whether two requirement lists can both be met by one node.
fn compatible(a: &[Requirement], b: &[Requirement]) -> bool {
    for x in a {
        for y in b.iter().filter(|y| y.key == x.key) {
            let disjoint = match (x.op.as_str(), y.op.as_str()) {
                ("In", "In") => !x.values.iter().any(|v| y.values.contains(v)),
                ("In", "NotIn") => x.values.iter().all(|v| y.values.contains(v)),
                ("NotIn", "In") => y.values.iter().all(|v| x.values.contains(v)),
                ("Exists", "DoesNotExist") | ("DoesNotExist", "Exists") => true,
                ("In", "DoesNotExist") | ("DoesNotExist", "In") => true,
                _ => false,
            };
            if disjoint {
                return false;
            }
        }
    }
    true
}

/// Conflicts across NodePools (spec, "The ten control hazards for
/// Karpenter"): two pools with the same weight whose requirements a node
/// can meet together, so the same pending pods match both and which one
/// launches is not defined.
pub fn nodepool_overlaps(pools: &[Value]) -> Vec<String> {
    let info: Vec<(String, i64, Vec<Requirement>)> = pools
        .iter()
        .filter(|p| s(p, &["kind"]).as_deref() == Some("NodePool"))
        .map(|p| {
            (
                s(p, &["metadata", "name"]).unwrap_or_default(),
                get(p, &["spec", "weight"])
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                requirements(p),
            )
        })
        .collect();
    let mut out = Vec::new();
    for i in 0..info.len() {
        for j in i + 1..info.len() {
            let (a, wa, ra) = &info[i];
            let (b, wb, rb) = &info[j];
            if wa == wb && compatible(ra, rb) {
                out.push(format!(
                    "NodePools {a} and {b} have the same weight ({wa}) and overlapping requirements: the same pods match both"
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantities_and_durations() {
        assert_eq!(quantity("500m"), Some(0.5));
        assert_eq!(quantity("1000"), Some(1000.0));
        assert_eq!(quantity("64Gi"), Some(64.0 * 1024.0 * 1024.0 * 1024.0));
        assert_eq!(quantity("1e3"), Some(1000.0));
        assert_eq!(quantity("x"), None);
        assert_eq!(go_duration_s("1m"), Ok(Some(60.0)));
        assert_eq!(go_duration_s("1h30m"), Ok(Some(5400.0)));
        assert_eq!(go_duration_s("720h"), Ok(Some(2_592_000.0)));
        assert_eq!(go_duration_s("Never"), Ok(None));
        assert!(go_duration_s("5").is_err());
        assert!(go_duration_s("5d").is_err());
    }
}
