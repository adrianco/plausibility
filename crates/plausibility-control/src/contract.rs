//! Control contracts (`schemas/control-contract.schema.json`, ADR 13).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const SCHEMA_VERSION: &str = "1.0";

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
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlastRadius {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fraction: Option<f64>,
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
        if !self.schema_version.starts_with("1.") {
            return Err(format!(
                "{}: schema_version {} is not 1.x",
                self.controller.id, self.schema_version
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
        }
        Ok(())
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
