//! Declared topology and context from the simulator's truth file (ADR 12),
//! released to the cold path in stream-time order.
//!
//! Only what a real system would know at the moment is released:
//! `injection` records are never read, nor actions of the simulator's fault
//! injector (`chaos`); events are limited to the deploy
//! system's own (`rolling_deploy` with its planned window, and the start of
//! `process_restart` and `pod_replace`); a restart's recorded end (when the
//! process actually came back) is dropped.

use crate::traits::{SeriesInfo, Sid};
use plausibility_corpus::TruthRecord;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Ctx {
    Series(SeriesInfo),
    Edge {
        from: String,
        to: String,
        relation: String,
    },
    Attrs {
        series: Vec<Sid>,
        attrs: BTreeMap<String, String>,
        at_ns: i64,
    },
    /// A deploy-system event, at its start.
    Deploy {
        id: u64,
        event: String,
        series: Vec<Sid>,
        start_ns: i64,
        /// The planned end, for announced rollouts only.
        planned_end_ns: Option<i64>,
    },
    Log {
        series: Sid,
        body: String,
    },
    SeriesEnd {
        series: Sid,
    },
    /// A control action by a real controller (autoscaler, AI agent,
    /// operator) as its controller logs it: `target` is `component.zone` or
    /// `zone.<zone>`. `at_ns` and `params` are as logged; drains read
    /// `params.weight`, `params.replicas` and `params.deadline_s`
    /// (docs/spec/cold-path.md, "Planned drains").
    Control {
        action: String,
        target: String,
        at_ns: i64,
        params: serde_json::Value,
    },
}

#[derive(Default)]
pub struct Context {
    items: Vec<(i64, u64, Ctx)>,
    pos: usize,
}

impl Context {
    pub fn from_truth(truth: &[TruthRecord]) -> Self {
        let mut items = Vec::new();
        let mut seq = 0u64;
        let mut push = |t: i64, c: Ctx| {
            items.push((t, seq, c));
            seq += 1;
        };
        let mut logs_seen = std::collections::HashSet::new();
        for r in truth {
            match r {
                TruthRecord::Series {
                    series,
                    name,
                    zone,
                    component,
                    signal,
                    metric_kind,
                    expected_interval_ns,
                    attrs,
                } => push(
                    i64::MIN,
                    Ctx::Series(SeriesInfo {
                        id: series.0,
                        name: name.clone(),
                        component: component.clone(),
                        zone: zone.clone(),
                        kind: metric_kind.clone(),
                        signal: signal.clone(),
                        interval_ns: *expected_interval_ns,
                        attrs: attrs.clone(),
                    }),
                ),
                TruthRecord::Edge { from, to, relation } => push(
                    i64::MIN,
                    Ctx::Edge {
                        from: from.clone(),
                        to: to.clone(),
                        relation: relation.clone(),
                    },
                ),
                TruthRecord::Attrs {
                    series,
                    at_ns,
                    attrs,
                } => push(
                    *at_ns,
                    Ctx::Attrs {
                        series: series.iter().map(|s| s.0).collect(),
                        attrs: attrs.clone(),
                        at_ns: *at_ns,
                    },
                ),
                TruthRecord::Event {
                    id,
                    event,
                    series,
                    start_ns,
                    end_ns,
                    ..
                } if matches!(
                    event.as_str(),
                    "rolling_deploy" | "process_restart" | "pod_replace"
                ) =>
                {
                    push(
                        *start_ns,
                        Ctx::Deploy {
                            id: *id,
                            event: event.clone(),
                            series: series.iter().map(|s| s.0).collect(),
                            start_ns: *start_ns,
                            planned_end_ns: (event == "rolling_deploy").then_some(*end_ns),
                        },
                    )
                }
                TruthRecord::Log {
                    at_ns,
                    series,
                    body,
                    ..
                } => {
                    // A template is novel once per series.
                    if logs_seen.insert((series.0, body.clone())) {
                        push(
                            *at_ns,
                            Ctx::Log {
                                series: series.0,
                                body: body.clone(),
                            },
                        )
                    }
                }
                // The simulator's own fault injector (`chaos`) is not a
                // controller a real system would hear from.
                TruthRecord::Action {
                    controller,
                    action,
                    target,
                    at_ns,
                    params,
                } if controller != "chaos" => push(
                    *at_ns,
                    Ctx::Control {
                        action: action.clone(),
                        target: target.clone(),
                        at_ns: *at_ns,
                        params: params.clone(),
                    },
                ),
                TruthRecord::SeriesEnd { series, at_ns, .. } => {
                    push(*at_ns, Ctx::SeriesEnd { series: series.0 })
                }
                _ => {}
            }
        }
        items.sort_by_key(|(t, s, _)| (*t, *s));
        Context { items, pos: 0 }
    }

    /// Add context learned after the start (e.g. sent by a hot path over
    /// gRPC). Items are released in time order with the ones not yet
    /// released; items already due go out at the next release.
    pub fn extend(&mut self, truth: &[TruthRecord]) {
        let more = Context::from_truth(truth);
        if more.items.is_empty() {
            return;
        }
        let base = self.items.iter().map(|(_, s, _)| s + 1).max().unwrap_or(0);
        self.items
            .extend(more.items.into_iter().map(|(t, s, c)| (t, base + s, c)));
        self.items[self.pos..].sort_by_key(|(t, s, _)| (*t, *s));
    }

    /// Context items with time `<= now` not yet released.
    pub fn release(&mut self, now: i64) -> Vec<Ctx> {
        let start = self.pos;
        while self.pos < self.items.len() && self.items[self.pos].0 <= now {
            self.pos += 1;
        }
        self.items[start..self.pos]
            .iter()
            .map(|(_, _, c)| c.clone())
            .collect()
    }
}
