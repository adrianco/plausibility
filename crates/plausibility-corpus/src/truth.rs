//! Ground truth (`truth.jsonl`) and score report (`score.json`).
//!
//! `series`, `edge`, `injection` and `action` are the kinds in formats.md.
//! `meta`, `controller` and `log` are simulator extensions (proposed for
//! formats.md version 2); readers that only know version 1 can skip them.

use crate::encoding::SeriesId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn is_null(v: &serde_json::Value) -> bool {
    v.is_null()
}

fn empty_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

/// One line of `truth.jsonl`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TruthRecord {
    /// Extension: scenario name, seed and duration, written first.
    Meta {
        scenario: String,
        seed: u64,
        duration_ns: i64,
        format_version: u32,
    },
    Series {
        series: SeriesId,
        name: String,
        zone: String,
        component: String,
        signal: String,
        metric_kind: String,
        expected_interval_ns: i64,
        /// Extension: agent, schema and unit versions and other attributes
        /// not part of the series identity.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        attrs: BTreeMap<String, String>,
    },
    Edge {
        from: String,
        to: String,
        relation: String,
    },
    Injection {
        id: u64,
        hazard: String,
        series: Vec<SeriesId>,
        start_ns: i64,
        end_ns: i64,
        #[serde(default = "empty_object")]
        params: serde_json::Value,
    },
    Action {
        controller: String,
        action: String,
        target: String,
        at_ns: i64,
        /// Extension: amount, reason, expected effect.
        #[serde(default, skip_serializing_if = "is_null")]
        params: serde_json::Value,
    },
    /// Extension: a controller's declared contract summary.
    Controller {
        controller: String,
        controller_kind: String,
        version: String,
        runbook_version: String,
        reads: Vec<String>,
        actions: Vec<String>,
    },
    /// Extension: log lines of one template from one component in one
    /// simulation step, aggregated (`count` identical lines starting at `at_ns`).
    Log {
        at_ns: i64,
        zone: String,
        component: String,
        series: SeriesId,
        template_id: u32,
        severity: String,
        body: String,
        count: u64,
    },
    /// Extension: a benign event (deploy restart, network blip, clock skew,
    /// scale-out, ...). `series` empty means every series, or every series in
    /// `params.zone` when that is given.
    Event {
        id: u64,
        event: String,
        series: Vec<SeriesId>,
        start_ns: i64,
        end_ns: i64,
        #[serde(default = "empty_object")]
        params: serde_json::Value,
    },
    /// Extension: from `at_ns` the series carry these attributes (agent,
    /// schema and unit versions), as a collector sees them in resource and
    /// metric metadata. Only the attributes named change.
    Attrs {
        series: Vec<SeriesId>,
        at_ns: i64,
        attrs: BTreeMap<String, String>,
    },
    /// Extension: a series stops for good (pod removed). A filter reports it
    /// missing once; it must not keep doing so.
    SeriesEnd {
        series: SeriesId,
        at_ns: i64,
        reason: String,
    },
    /// Extension (capacity layer, ADR 22): a node launched (`create`),
    /// `ready`, or `delete`d (`reason`: `consolidation`, `spot_interruption`,
    /// `launch_failed`).
    Node {
        node: String,
        zone: String,
        event: String,
        at_ns: i64,
        #[serde(default, skip_serializing_if = "is_null")]
        params: serde_json::Value,
    },
    /// Extension (capacity layer): the number of pods pending in a zone
    /// changed.
    PodPending {
        zone: String,
        at_ns: i64,
        count: u32,
    },
}

/// Per-hazard score.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HazardScore {
    pub injections: u64,
    pub detected: u64,
    pub detection_rate: f64,
    pub ttd_ms_p50: Option<i64>,
    pub ttd_ms_max: Option<i64>,
    /// Extension: `hot`, `cold`, `control` or `model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FalsePositive {
    pub flagged_samples: u64,
    pub clean_samples: u64,
    pub rate: f64,
}

/// False positives attributed to one benign event type (extension).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventScore {
    pub events: u64,
    /// Clean samples on affected series during the event windows.
    pub samples: u64,
    pub flagged_samples: u64,
    pub rate: f64,
    /// Flagged samples by flag name.
    pub flags: BTreeMap<String, u64>,
}

/// `score.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScoreReport {
    pub scenario: String,
    pub seed: u64,
    pub hazards: BTreeMap<String, HazardScore>,
    pub false_positive: FalsePositive,
    pub unchecked_samples: u64,
    /// Extension: false positives by benign event type; `none` collects
    /// flagged clean samples no event explains.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, EventScore>,
}
