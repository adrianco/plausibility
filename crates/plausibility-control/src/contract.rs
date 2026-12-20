//! Control contracts (`schemas/control-contract.schema.json`, ADR 13).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const SCHEMA_VERSION: &str = "1.0";
/// Schema version 2 (ADR 22): `enforcement`, `blast_radius.schedules`,
/// `blast_radius.of`, `churn` and `conflict_scope`. Additive: a version 1
/// contract is a valid version 2 contract that means `enforcement: report`.
pub const SCHEMA_VERSION_2: &str = "2.0";

/// What a verdict may do to the action it judges (ADR 22, decision 3).
/// `report`: allow, and record warnings, Events and metrics. `enforce`: the
/// contract's `low_confidence.policy` and the hazard checks decide.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Enforcement {
    #[default]
    Report,
    Enforce,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub schema_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    pub controller: Controller,
    pub signals: Vec<SignalRead>,
    pub actions: Vec<ActionSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<Trigger>,
    pub low_confidence: LowConfidence,
    /// Version 2: default enforcement for every action (absent: report).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforcement: Option<Enforcement>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControllerKind {
    Human,
    Automated,
    Ai,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Controller {
    pub id: String,
    pub kind: ControllerKind,
    pub version: String,
    pub plan: Plan,
    /// How quickly the controller must see the system to act on it: a view
    /// older than this is delayed (model filter, docs/spec/model-filter.md).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_constant_s: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// `runbook`, `configuration` or `prompt`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub version: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub applies_to: BTreeMap<String, String>,
    /// System changes (deploys, rollbacks) the plan tolerates before it must
    /// be revised (model filter: updates infrequent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_changes: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Target,
    Global,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalRead {
    pub name: String,
    #[serde(default)]
    pub scope: Scope,
    pub min_confidence: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Up,
    Down,
    #[default]
    None,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionSpec {
    pub name: String,
    pub target: String,
    #[serde(default)]
    pub direction: Direction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blast_radius: Option<BlastRadius>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readiness: Option<Readiness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub useful_window_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_repeats: Option<MaxRepeats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_duration_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts_with: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_window_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires_prior: Vec<Prior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_effect: Option<Effect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exercise: Option<Exercise>,
    /// Version 2: whether `conflicts_with` and opposite directions are
    /// matched on the same target only (default) or anywhere in the same zone
    /// (an HPA scaling out while Karpenter consolidates nodes there).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_scope: Option<ConflictScope>,
    /// Version 2: loops between this action and others by the same
    /// controller on the same target (provision and consolidate churn).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub churn: Option<Churn>,
    /// Version 2: overrides the contract's enforcement for this action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforcement: Option<Enforcement>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictScope {
    #[default]
    Target,
    Zone,
}

/// Churn: more than `max_reversals` changes between this action and the
/// actions in `with` (in time order, on one target, by this controller,
/// this call included) within `window_s` is applied too long.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Churn {
    pub with: Vec<String>,
    pub max_reversals: u32,
    pub window_s: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlastRadius {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fraction: Option<f64>,
    /// Version 2: the series `max_fraction` is a fraction of, summed over
    /// every zone (a pool-wide count such as `k8s.node.ready`). Absent: the
    /// target's `{component}.instances` in its zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    /// Version 2: time-varying limits (Karpenter budgets with `schedule`
    /// and `duration`). While a schedule is in force its limits apply as
    /// well as the ones above: the smallest of all wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<BudgetSchedule>,
}

/// A limit in force for `duration_s` after each time the cron expression
/// matches (five fields or a macro such as `@daily`, UTC).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetSchedule {
    pub cron: String,
    pub duration_s: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fraction: Option<f64>,
}

impl BlastRadius {
    /// The (max_amount, max_fraction) in force at wall-clock time
    /// `wall_ns` (ns since 1970, UTC): the smallest of the base limits and
    /// those of every schedule in force, as Karpenter applies the most
    /// restrictive active budget.
    pub fn limits_at(&self, wall_ns: i64) -> (Option<f64>, Option<f64>) {
        let min = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (x, None) | (None, x) => x,
        };
        let (mut amount, mut fraction) = (self.max_amount, self.max_fraction);
        for s in &self.schedules {
            let Ok(c) = crate::cron::Cron::parse(&s.cron) else {
                continue;
            };
            if c.in_force(wall_ns, (s.duration_s * 1e9) as i64) {
                amount = min(amount, s.max_amount);
                fraction = min(fraction, s.max_fraction);
            }
        }
        (amount, fraction)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Readiness {
    pub after: Vec<String>,
    pub settle_s: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaxRepeats {
    pub count: u32,
    pub window_s: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prior {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub within_s: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Effect {
    pub signal: String,
    pub direction: Direction,
    #[serde(default)]
    pub magnitude: f64,
    pub deadline_s: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exercise {
    pub last_exercised: String,
    pub max_age_days: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trigger {
    pub name: String,
    pub condition: Condition,
    pub expect: Expect,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub signal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per: Option<String>,
    pub above: f64,
    pub for_s: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zones: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    pub action: String,
    pub target: String,
    pub within_s: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Hold,
    Fallback,
    Escalate,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LowConfidence {
    pub policy: Policy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_action: Option<String>,
}

impl Contract {
    pub fn action(&self, name: &str, target: &str) -> Option<&ActionSpec> {
        self.actions
            .iter()
            .find(|a| a.name == name && glob(&a.target, target))
    }

    /// Checks the schema cannot express (or that we want without a schema
    /// validator at run time).
    pub fn check(&self) -> Result<(), String> {
        let v2 = self.schema_version.starts_with("2.");
        if !self.schema_version.starts_with("1.") && !v2 {
            return Err(format!(
                "{}: schema_version {} is not 1.x or 2.x",
                self.controller.id, self.schema_version
            ));
        }
        if !v2 && self.uses_v2() {
            return Err(format!(
                "{}: enforcement, blast_radius.of, blast_radius.schedules, churn and conflict_scope need schema_version 2.x",
                self.controller.id
            ));
        }
        for s in &self.signals {
            if !(0.0..=1.0).contains(&s.min_confidence) {
                return Err(format!("{}: min_confidence out of range", s.name));
            }
        }
        if self.low_confidence.policy == Policy::Fallback
            && self.low_confidence.fallback_action.is_none()
        {
            return Err("fallback policy without fallback_action".into());
        }
        for a in &self.actions {
            if let Some(e) = &a.exercise {
                parse_date_days(&e.last_exercised)
                    .ok_or_else(|| format!("{}: bad date {}", a.name, e.last_exercised))?;
            }
            for s in a.blast_radius.iter().flat_map(|b| &b.schedules) {
                crate::cron::Cron::parse(&s.cron)
                    .map_err(|e| format!("{}: schedule {:?}: {e}", a.name, s.cron))?;
                if s.duration_s.is_nan() || s.duration_s <= 0.0 {
                    return Err(format!("{}: schedule duration_s must be positive", a.name));
                }
            }
        }
        Ok(())
    }

    fn uses_v2(&self) -> bool {
        self.enforcement.is_some()
            || self.actions.iter().any(|a| {
                a.enforcement.is_some()
                    || a.churn.is_some()
                    || a.conflict_scope.is_some()
                    || a.blast_radius
                        .as_ref()
                        .is_some_and(|b| b.of.is_some() || !b.schedules.is_empty())
            })
    }

    /// Enforcement for an action: the action's, else the contract's, else
    /// report; never above `cap` (`plausibility-kube --max-enforcement`).
    pub fn enforcement_for(&self, action: &ActionSpec, cap: Enforcement) -> Enforcement {
        action
            .enforcement
            .or(self.enforcement)
            .unwrap_or_default()
            .min(cap)
    }
}

/// Load one contract (JSON or YAML by extension) and check it.
pub fn load(path: &Path) -> Result<Contract, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let c: Contract = if matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("yaml" | "yml")
    ) {
        serde_yaml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
    } else {
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
    };
    c.check().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(c)
}

/// Load every `*.json` contract in a directory, sorted by file name.
pub fn load_dir(dir: &Path) -> Result<Vec<Contract>, String> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    paths.sort();
    paths.iter().map(|p| load(p)).collect()
}

/// Glob match with `*` only (any run of characters).
pub fn glob(pattern: &str, s: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == s;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !s.starts_with(first) || s.len() < first.len() + last.len() || !s.ends_with(last) {
        return false;
    }
    let mut rest = &s[first.len()..s.len() - last.len()];
    for p in &parts[1..parts.len() - 1] {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

/// A target split into component and zone: `api.b` -> (Some(api), Some(b));
/// `zone.b` -> (None, Some(b)); `fraud` -> (Some(fraud), None).
pub fn split_target(t: &str) -> (Option<&str>, Option<&str>) {
    match t.split_once('.') {
        Some(("zone", z)) => (None, Some(z)),
        Some((c, z)) => (Some(c), Some(z)),
        None => (Some(t), None),
    }
}

/// Fill `{component}` and `{zone}` from a target; `None` when a placeholder
/// has no value.
pub fn fill(template: &str, target: &str) -> Option<String> {
    let (c, z) = split_target(target);
    let mut s = template.to_string();
    if s.contains("{component}") {
        s = s.replace("{component}", c?);
    }
    if s.contains("{zone}") {
        s = s.replace("{zone}", z?);
    }
    Some(s)
}

/// Days since 1970-01-01 of a `YYYY-MM-DD` date (proleptic Gregorian).
pub fn parse_date_days(s: &str) -> Option<i64> {
    let mut it = s.split('-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: i64 = it.next()?.parse().ok()?;
    let d: i64 = it.next()?.parse().ok()?;
    if it.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_and_targets() {
        assert!(glob("*.*", "api.b"));
        assert!(glob("zone.*", "zone.c"));
        assert!(!glob("zone.*", "api.c"));
        assert!(glob("3.*", "3.5.1"));
        assert!(!glob("3.*", "4.0.0"));
        assert!(glob("*", "fraud"));
        assert_eq!(split_target("zone.b"), (None, Some("b")));
        assert_eq!(
            fill("{component}.cpu_pct", "api.b").as_deref(),
            Some("api.cpu_pct")
        );
        assert_eq!(fill("{component}.cpu_pct", "zone.b"), None);
        assert_eq!(fill("zone.{zone}", "api.b").as_deref(), Some("zone.b"));
    }

    #[test]
    fn dates() {
        assert_eq!(parse_date_days("1970-01-01"), Some(0));
        assert_eq!(parse_date_days("2026-12-10"), Some(20_797));
        assert_eq!(parse_date_days("2026-05-24").map(|d| 20_797 - d), Some(200));
        assert_eq!(parse_date_days("2026-13-01"), None);
    }
}
