//! Prometheus alerting rules for declared signals (issue #1, ADR 18).
//!
//! The hot path flags `MISSING` only for a series it has seen. A series that
//! never reports needs Prometheus `absent()`, which needs every expected
//! series named. The control contracts name the signals each controller
//! reads, and the declared topology (the truth file's `series` records)
//! names their zones, so the rules are generated from both:
//!
//! | Alert | Expression |
//! | --- | --- |
//! | `PlausibilitySignalAbsent` | `absent_over_time(<signal>{zone}[w]) unless on(zone) <drain gauge> == 1`, one per contracted signal and zone |
//! | `PlausibilityCanaryAbsent` | `absent_over_time(canary.value{zone}[w])`, one per zone's canary |
//! | `PlausibilityFilterDown` | `absent(otelcol_processor_plausibility_samples{signal="metrics"})` |
//! | `PlausibilityDrainOverdue` | `plausibility_drain_overdue == 1` (the cold path's restore monitor) |
//! | `PlausibilityDrainTooLong` | `plausibility_drain_active == 1` for the contracts' longest `shift_traffic` `max_duration_s` |
//!
//! `absent()` returns only the labels of a selector's equality matchers, so
//! every selector carries `zone` as one, and the drain gauge is matched on
//! `zone` with `component` fixed by an equality matcher too. Metric names
//! are matched by regular expression, `<name with dots as underscores>` and
//! an optional unit suffix (`_milliseconds`, `_percent`, ...), since the
//! Prometheus exporter may append one.
//!
//! [`test_file`] writes a `promtool test rules` file for a simulated run:
//! input series from the samples, `MISSING` records (as staleness markers,
//! which the Collector processor emits) and retires, the cold path's drain
//! gauges over time, and the alerts expected at chosen times.

use crate::contract::{Contract, glob};
use plausibility_corpus::{InputRecord, OutputRecord, TruthRecord};
use plausibility_memory::closed_loop::{self, LoopOptions};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

const SEC: i64 = 1_000_000_000;

pub const SIGNAL_ABSENT: &str = "PlausibilitySignalAbsent";
pub const CANARY_ABSENT: &str = "PlausibilityCanaryAbsent";
pub const FILTER_DOWN: &str = "PlausibilityFilterDown";
pub const DRAIN_OVERDUE: &str = "PlausibilityDrainOverdue";
pub const DRAIN_TOO_LONG: &str = "PlausibilityDrainTooLong";
pub const ALERTS: [&str; 5] = [
    SIGNAL_ABSENT,
    CANARY_ABSENT,
    FILTER_DOWN,
    DRAIN_OVERDUE,
    DRAIN_TOO_LONG,
];

/// A series the rules expect.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Expected {
    /// Dotted name, e.g. `payment.latency_ms`.
    pub signal: String,
    pub zone: String,
    pub component: String,
    pub interval_ns: i64,
    /// Controllers whose contracts read it (empty for canaries).
    pub controllers: BTreeSet<String>,
}

/// One generated rule.
#[derive(Clone, Debug)]
pub struct Rule {
    pub alert: &'static str,
    pub expr: String,
    pub for_s: u64,
    /// Labels set by the rule.
    pub labels: BTreeMap<String, String>,
    /// Labels the expression returns (`None`: those of the gauge series,
    /// `component` and `zone`).
    pub result: Option<BTreeMap<String, String>>,
    pub summary: String,
}

#[derive(Clone, Debug, Default)]
pub struct RuleSet {
    pub signals: Vec<Expected>,
    pub canaries: Vec<Expected>,
    /// Longest declared `shift_traffic` duration (s).
    pub max_drain_s: u64,
    pub rules: Vec<Rule>,
}

/// `payment.latency_ms` -> `payment_latency_ms`.
pub fn prom_name(signal: &str) -> String {
    signal
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// A selector for the signal in a zone; `zone` is an equality matcher.
pub fn selector(signal: &str, zone: &str) -> String {
    format!(
        "{{__name__=~\"{}(_[a-z]+)?\",zone=\"{zone}\"}}",
        prom_name(signal)
    )
}

/// The absence window: three expected intervals, at least a minute.
fn window_s(interval_ns: i64) -> u64 {
    (((3 * interval_ns + SEC - 1) / SEC) as u64).max(60)
}

/// Expected series from the contracts' signals and the declared topology.
pub fn plan(contracts: &[Contract], truth: &[TruthRecord]) -> RuleSet {
    let mut declared = Vec::new();
    for r in truth {
        if let TruthRecord::Series {
            name,
            zone,
            component,
            signal,
            expected_interval_ns,
            ..
        } = r
        {
            // Per-pod series come and go with scaling: not expected series.
            if name.contains(".pod.") {
                continue;
            }
            declared.push((
                name.clone(),
                zone.clone(),
                component.clone(),
                signal.clone(),
                *expected_interval_ns,
            ));
        }
    }
    declared.sort();
    declared.dedup();
    let mut sigs: BTreeMap<(String, String), Expected> = BTreeMap::new();
    let mut max_drain = 0f64;
    for c in contracts {
        for a in &c.actions {
            if a.name == "shift_traffic" {
                max_drain = max_drain.max(a.max_duration_s.unwrap_or(0.0));
            }
        }
        for s in &c.signals {
            // Non-metric reads (`dashboard:payments`) name no series.
            if s.name.contains(':') {
                continue;
            }
            let pat = s.name.replace("{component}", "*").replace("{zone}", "*");
            for (name, zone, comp, signal, iv) in &declared {
                if signal != "metric" || !glob(&pat, name) {
                    continue;
                }
                sigs.entry((name.clone(), zone.clone()))
                    .or_insert_with(|| Expected {
                        signal: name.clone(),
                        zone: zone.clone(),
                        component: comp.clone(),
                        interval_ns: *iv,
                        controllers: BTreeSet::new(),
                    })
                    .controllers
                    .insert(c.controller.id.clone());
            }
        }
    }
    let canaries: Vec<Expected> = declared
        .iter()
        .filter(|d| d.3 == "canary")
        .map(|(name, zone, comp, _, iv)| Expected {
            signal: name.clone(),
            zone: zone.clone(),
            component: comp.clone(),
            interval_ns: *iv,
            controllers: BTreeSet::new(),
        })
        .collect();
    let mut set = RuleSet {
        signals: sigs.into_values().collect(),
        canaries,
        max_drain_s: if max_drain > 0.0 {
            max_drain.ceil() as u64
        } else {
            7200
        },
        rules: Vec::new(),
    };
    set.rules = build(&set);
    set
}

fn labels(kv: &[(&str, &str)]) -> BTreeMap<String, String> {
    kv.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn build(set: &RuleSet) -> Vec<Rule> {
    let mut v = Vec::new();
    for e in &set.signals {
        let w = window_s(e.interval_ns);
        let ctl: Vec<&str> = e.controllers.iter().map(String::as_str).collect();
        v.push(Rule {
            alert: SIGNAL_ABSENT,
            expr: format!(
                "absent_over_time({sel}[{w}s]) unless on(zone) (max by (zone) (plausibility_drain_active{{component=\"{c}\",zone=\"{z}\"}}) == 1)",
                sel = selector(&e.signal, &e.zone),
                c = e.component,
                z = e.zone
            ),
            for_s: 60,
            labels: labels(&[
                ("severity", "warning"),
                ("signal", &e.signal),
                ("zone", &e.zone),
                ("component", &e.component),
                ("controllers", &ctl.join(",")),
            ]),
            result: Some(labels(&[("zone", &e.zone)])),
            summary: format!(
                "{} in zone {} has not reported for {w} s and no drain of {}.{} is declared (read by {})",
                e.signal,
                e.zone,
                e.component,
                e.zone,
                ctl.join(", ")
            ),
        });
    }
    for e in &set.canaries {
        let w = window_s(e.interval_ns);
        v.push(Rule {
            alert: CANARY_ABSENT,
            expr: format!("absent_over_time({}[{w}s])", selector(&e.signal, &e.zone)),
            for_s: 60,
            labels: labels(&[
                ("severity", "warning"),
                ("signal", &e.signal),
                ("zone", &e.zone),
            ]),
            result: Some(labels(&[("zone", &e.zone)])),
            summary: format!(
                "the canary {} of zone {} has not arrived for {w} s",
                e.signal, e.zone
            ),
        });
    }
    v.push(Rule {
        alert: FILTER_DOWN,
        expr: "absent(otelcol_processor_plausibility_samples{signal=\"metrics\"})".into(),
        for_s: 60,
        labels: labels(&[("severity", "critical")]),
        result: Some(labels(&[("signal", "metrics")])),
        summary: "the plausibility processor reports no samples judged".into(),
    });
    v.push(Rule {
        alert: DRAIN_OVERDUE,
        expr: "max by (component, zone) (plausibility_drain_overdue) == 1".into(),
        for_s: 60,
        labels: labels(&[("severity", "warning")]),
        result: None,
        summary: "a declared drain of {{ $labels.component }}.{{ $labels.zone }} is past its restore deadline (forgotten drain)".into(),
    });
    v.push(Rule {
        alert: DRAIN_TOO_LONG,
        expr: "max by (component, zone) (plausibility_drain_active) == 1".into(),
        for_s: set.max_drain_s,
        labels: labels(&[("severity", "warning")]),
        result: None,
        summary: format!(
            "{{{{ $labels.component }}}}.{{{{ $labels.zone }}}} has been drained longer than any contract allows ({} s)",
            set.max_drain_s
        ),
    });
    v
}

fn yq(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// The rules file (YAML).
pub fn render(set: &RuleSet, source: &str) -> String {
    let mut o = String::new();
    let _ = writeln!(
        o,
        "# Generated by `plausibility-control rules` from {source}. Do not edit:\n# regenerate (docs/spec/cold-path.md, \"Planned drains\"; ADR 18).\ngroups:"
    );
    for (group, names) in [
        (
            "plausibility-absent",
            &[SIGNAL_ABSENT, CANARY_ABSENT, FILTER_DOWN][..],
        ),
        ("plausibility-drains", &[DRAIN_OVERDUE, DRAIN_TOO_LONG][..]),
    ] {
        let _ = writeln!(o, "  - name: {group}\n    rules:");
        for r in set.rules.iter().filter(|r| names.contains(&r.alert)) {
            let _ = writeln!(o, "      - alert: {}", r.alert);
            let _ = writeln!(o, "        expr: {}", yq(&r.expr));
            let _ = writeln!(o, "        for: {}s", r.for_s);
            let _ = writeln!(o, "        labels:");
            for (k, v) in &r.labels {
                let _ = writeln!(o, "          {k}: {}", yq(v));
            }
            let _ = writeln!(
                o,
                "        annotations:\n          summary: {}",
                yq(&r.summary)
            );
        }
    }
    o
}

/// An expected alert: `NAME[:k=v,...]@SECONDS`.
#[derive(Clone, Debug, PartialEq)]
pub struct Expect {
    pub alert: String,
    pub labels: BTreeMap<String, String>,
    pub at_s: u64,
}

pub fn parse_expect(s: &str) -> Result<Expect, String> {
    let bad = || format!("bad --expect {s} (NAME[:k=v,...]@SECONDS)");
    let (head, at) = s.rsplit_once('@').ok_or_else(bad)?;
    let at_s = at.parse().map_err(|_| bad())?;
    let (alert, ls) = head.split_once(':').unwrap_or((head, ""));
    if !ALERTS.contains(&alert) {
        return Err(format!("unknown alert {alert}"));
    }
    let mut labels = BTreeMap::new();
    for kv in ls.split(',').filter(|x| !x.is_empty()) {
        let (k, v) = kv.split_once('=').ok_or_else(bad)?;
        labels.insert(k.to_string(), v.to_string());
    }
    Ok(Expect {
        alert: alert.to_string(),
        labels,
        at_s,
    })
}

/// An expected alert's full labels and its summary annotation.
type ExpAlert = (BTreeMap<String, String>, String);

/// Full label sets of the alerts an expectation names, with their summary.
fn expand(set: &RuleSet, e: &Expect) -> Result<Vec<ExpAlert>, String> {
    let mut out = Vec::new();
    for r in set.rules.iter().filter(|r| r.alert == e.alert) {
        let mut full = r.labels.clone();
        match &r.result {
            Some(res) => full.extend(res.clone()),
            None => {
                for k in ["component", "zone"] {
                    let v = e
                        .labels
                        .get(k)
                        .ok_or_else(|| format!("{}: give {k}=", e.alert))?;
                    full.insert(k.into(), v.clone());
                }
            }
        }
        if e.labels.iter().all(|(k, v)| full.get(k) == Some(v)) {
            let mut summary = r.summary.clone();
            for (k, v) in &full {
                summary = summary.replace(&format!("{{{{ $labels.{k} }}}}"), v);
            }
            out.push((full, summary));
        }
    }
    if out.is_empty() {
        return Err(format!("no {} rule matches {:?}", e.alert, e.labels));
    }
    Ok(out)
}

fn series_line(name: &str, labels: &[(&str, &str)]) -> String {
    let l: Vec<String> = labels.iter().map(|(k, v)| format!("{k}=\"{v}\"")).collect();
    format!("{name}{{{}}}", l.join(","))
}

/// A `promtool test rules` file for a simulated run.
///
/// `rules_path` is written into `rule_files` as given (relative to the test
/// file). Series are sampled every `step_s`; a series is present from a
/// sample until a `MISSING` record or a retire marks it stale.
pub fn test_file(
    set: &RuleSet,
    rules_path: &str,
    input: &[InputRecord],
    truth: &[TruthRecord],
    expects: &[Expect],
    evals: &[u64],
    step_s: u64,
) -> Result<String, String> {
    let step = step_s as i64 * SEC;
    let (output, _, lp) = closed_loop::run(input, truth, LoopOptions::default())?;
    let end = lp.now().max(0);
    let steps = (end / step) as usize + 1;
    // Series id -> (name, zone) for the expected series.
    let mut want: HashMap<(String, String), Vec<(i64, bool)>> = HashMap::new();
    for e in set.signals.iter().chain(&set.canaries) {
        want.entry((e.signal.clone(), e.zone.clone())).or_default();
    }
    let mut ids: HashMap<u64, (String, String)> = HashMap::new();
    for r in truth {
        if let TruthRecord::Series {
            series, name, zone, ..
        } = r
            && want.contains_key(&(name.clone(), zone.clone()))
        {
            ids.insert(series.0, (name.clone(), zone.clone()));
        }
    }
    // Presence changes: (time, present).
    // A retire carries no time: it happens at the stream time reached.
    let mut now = i64::MIN;
    for r in input {
        let (id, t, present) = match r {
            InputRecord::Sample(s) => {
                now = now.max(s.arrival_ns);
                (s.series.0, s.arrival_ns, true)
            }
            InputRecord::Tick { now_ns } => {
                now = now.max(*now_ns);
                continue;
            }
            InputRecord::Retire { series } => (series.0, now, false),
            _ => continue,
        };
        if let Some(k) = ids.get(&id) {
            want.get_mut(k).unwrap().push((t, present));
        }
    }
    for r in &output {
        if let OutputRecord::Missing {
            series,
            deadline_ns,
            ..
        } = r
            && let Some(k) = ids.get(&series.0)
        {
            want.get_mut(k).unwrap().push((*deadline_ns, false));
        }
    }
    let mut o = String::new();
    let _ = writeln!(
        o,
        "# Generated by `plausibility-control rules --test-out`. Do not edit.\nrule_files:\n  - {}\nevaluation_interval: {step_s}s\ntests:\n  - interval: {step_s}s\n    input_series:",
        yq(rules_path)
    );
    let mut keys: Vec<&(String, String)> = want.keys().collect();
    keys.sort();
    for k in keys {
        let mut ev = want[k].clone();
        ev.sort_by_key(|x| (x.0, !x.1));
        let mut tokens = Vec::with_capacity(steps);
        let (mut i, mut present, mut was) = (0, false, false);
        for n in 0..steps {
            let t = n as i64 * step;
            while i < ev.len() && ev[i].0 <= t {
                present = ev[i].1;
                i += 1;
            }
            tokens.push(if present {
                "1"
            } else if was {
                "stale"
            } else {
                "_"
            });
            was = present;
        }
        let _ = writeln!(
            o,
            "      - series: {}\n        values: {}",
            yq(&series_line(&prom_name(&k.0), &[("zone", &k.1)])),
            yq(&tokens.join(" "))
        );
    }
    let _ = writeln!(
        o,
        "      - series: {}\n        values: {}",
        yq(&series_line(
            "otelcol_processor_plausibility_samples",
            &[("signal", "metrics")]
        )),
        yq(&format!("0+100x{}", steps - 1))
    );
    // Drain gauges from the cold path, over time.
    let mut gauges: BTreeMap<(String, String), Vec<(bool, bool)>> = BTreeMap::new();
    for n in 0..steps {
        for g in lp.cold.drain_gauges(n as i64 * step) {
            gauges
                .entry((g.component, g.zone))
                .or_insert_with(|| vec![(false, false); steps])[n] = (g.active, g.overdue);
        }
    }
    for ((c, z), v) in &gauges {
        for (name, pick) in [
            ("plausibility_drain_active", 0usize),
            ("plausibility_drain_overdue", 1),
        ] {
            let tokens: Vec<&str> = v
                .iter()
                .map(|x| if [x.0, x.1][pick] { "1" } else { "0" })
                .collect();
            let _ = writeln!(
                o,
                "      - series: {}\n        values: {}",
                yq(&series_line(name, &[("component", c), ("zone", z)])),
                yq(&tokens.join(" "))
            );
        }
    }
    let mut times: BTreeSet<u64> = evals.iter().copied().collect();
    times.extend(expects.iter().map(|e| e.at_s));
    let _ = writeln!(o, "    alert_rule_test:");
    for t in times {
        if t as i64 * SEC > end {
            return Err(format!("eval time {t} s is past the end of the run"));
        }
        for alert in ALERTS {
            let mut exp: Vec<ExpAlert> = Vec::new();
            for e in expects.iter().filter(|e| e.at_s == t && e.alert == alert) {
                exp.extend(expand(set, e)?);
            }
            exp.sort();
            exp.dedup();
            let _ = writeln!(o, "      - eval_time: {t}s\n        alertname: {alert}");
            if exp.is_empty() {
                let _ = writeln!(o, "        exp_alerts: []");
                continue;
            }
            let _ = writeln!(o, "        exp_alerts:");
            for (l, summary) in exp {
                let _ = writeln!(o, "          - exp_labels:");
                for (k, v) in l {
                    let _ = writeln!(o, "              {k}: {}", yq(&v));
                }
                let _ = writeln!(
                    o,
                    "            exp_annotations:\n              summary: {}",
                    yq(&summary)
                );
            }
        }
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_selectors() {
        assert_eq!(prom_name("payment.latency_ms"), "payment_latency_ms");
        assert_eq!(
            selector("api.errors_total", "b"),
            "{__name__=~\"api_errors_total(_[a-z]+)?\",zone=\"b\"}"
        );
        assert_eq!(window_s(SEC), 60);
        assert_eq!(window_s(30 * SEC), 90);
        let e =
            parse_expect("PlausibilitySignalAbsent:signal=payment.latency_ms,zone=c@1700").unwrap();
        assert_eq!(e.at_s, 1700);
        assert_eq!(e.labels["zone"], "c");
        assert!(parse_expect("Nope@1").is_err());
    }
}
