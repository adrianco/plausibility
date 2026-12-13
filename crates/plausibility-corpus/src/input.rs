//! Input stream records (`input.jsonl`).

use crate::encoding::{SeriesId, f64_enc, opt_f64_enc, u64_str};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Series kind.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
    #[default]
    Gauge,
    Counter,
    Delta,
}

impl MetricKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MetricKind::Gauge => "gauge",
            MetricKind::Counter => "counter",
            MetricKind::Delta => "delta",
        }
    }
}

/// Full per-series configuration (the table default, or a resolved entry).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeriesConfig {
    pub kind: MetricKind,
    #[serde(with = "f64_enc")]
    pub min: f64,
    #[serde(with = "f64_enc")]
    pub max: f64,
    #[serde(with = "f64_enc")]
    pub max_step: f64,
    pub expected_interval_ns: i64,
    pub stale_factor: u32,
    pub infrequent_factor: u32,
    pub lag_floor_ns: i64,
    pub lag_factor: u32,
    pub future_tolerance_ns: i64,
    pub budget: u32,
    pub window_ns: i64,
    pub sample_keep: u32,
    pub warmup: u32,
}

impl Default for SeriesConfig {
    fn default() -> Self {
        SeriesConfig {
            kind: MetricKind::Gauge,
            min: f64::NEG_INFINITY,
            max: f64::INFINITY,
            max_step: f64::INFINITY,
            expected_interval_ns: 10_000_000_000,
            stale_factor: 3,
            infrequent_factor: 2,
            lag_floor_ns: 2_000_000_000,
            lag_factor: 4,
            future_tolerance_ns: 1_000_000_000,
            budget: 100,
            window_ns: 1_000_000_000,
            sample_keep: 16,
            warmup: 4,
        }
    }
}

/// A per-series entry: overrides only the fields it names, plus optional
/// cold-path flags.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct SeriesOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<MetricKind>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_f64_enc")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_f64_enc")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_f64_enc")]
    pub max_step: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_interval_ns: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_factor: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub infrequent_factor: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lag_floor_ns: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lag_factor: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub future_tolerance_ns: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_ns: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_keep: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmup: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_flags: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_valid_until_ns: Option<i64>,
}

impl SeriesConfig {
    /// Resolve an override against this default.
    pub fn with(&self, o: &SeriesOverride) -> SeriesConfig {
        SeriesConfig {
            kind: o.kind.unwrap_or(self.kind),
            min: o.min.unwrap_or(self.min),
            max: o.max.unwrap_or(self.max),
            max_step: o.max_step.unwrap_or(self.max_step),
            expected_interval_ns: o.expected_interval_ns.unwrap_or(self.expected_interval_ns),
            stale_factor: o.stale_factor.unwrap_or(self.stale_factor),
            infrequent_factor: o.infrequent_factor.unwrap_or(self.infrequent_factor),
            lag_floor_ns: o.lag_floor_ns.unwrap_or(self.lag_floor_ns),
            lag_factor: o.lag_factor.unwrap_or(self.lag_factor),
            future_tolerance_ns: o.future_tolerance_ns.unwrap_or(self.future_tolerance_ns),
            budget: o.budget.unwrap_or(self.budget),
            window_ns: o.window_ns.unwrap_or(self.window_ns),
            sample_keep: o.sample_keep.unwrap_or(self.sample_keep),
            warmup: o.warmup.unwrap_or(self.warmup),
        }
    }
}

/// The threshold table (`config` line).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThresholdTable {
    pub threshold_version: u16,
    pub max_series: u64,
    pub global_budget: u32,
    pub cold_enabled: bool,
    pub default: SeriesConfig,
    #[serde(default)]
    pub series: BTreeMap<SeriesId, SeriesOverride>,
    /// Configuration classes (hot-path.md revision 6): entries chosen by a
    /// sample's `class` when the series has no entry of its own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub classes: BTreeMap<ClassId, SeriesOverride>,
    /// Template cluster id per series (hot-path.md section 2.2b, revision 7),
    /// published by the cold path (docs/spec/cold-path.md): the hot path
    /// processes every member of a cluster as its representative, the
    /// smallest series id of the cluster.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clusters: BTreeMap<SeriesId, u32>,
}

/// A configuration class id: u32, written as a decimal string map key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ClassId(pub u32);

impl Serialize for ClassId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ClassId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = u64_str::deserialize(d)?;
        u32::try_from(v)
            .map(ClassId)
            .map_err(|_| serde::de::Error::custom("class id out of range"))
    }
}

impl Default for ThresholdTable {
    fn default() -> Self {
        ThresholdTable {
            threshold_version: 1,
            max_series: 1_048_576,
            global_budget: u32::MAX,
            cold_enabled: false,
            default: SeriesConfig::default(),
            series: BTreeMap::new(),
            classes: BTreeMap::new(),
            clusters: BTreeMap::new(),
        }
    }
}

impl ThresholdTable {
    /// Resolved configuration for a series.
    pub fn config_for(&self, series: SeriesId) -> SeriesConfig {
        self.config_for_class(series, 0)
    }

    /// Resolved configuration for a sample: per-series entry, else the
    /// entry for its class, else the default.
    pub fn config_for_class(&self, series: SeriesId, class: u32) -> SeriesConfig {
        match self
            .series
            .get(&series)
            .or_else(|| self.classes.get(&ClassId(class)))
        {
            Some(o) => self.default.with(o),
            None => self.default.clone(),
        }
    }
}

/// An input sample.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct InputSample {
    pub series: SeriesId,
    pub event_ns: i64,
    pub arrival_ns: i64,
    #[serde(with = "u64_str")]
    pub seq: u64,
    #[serde(with = "f64_enc")]
    pub value: f64,
    /// Counter epoch (revision 6): the source's start time; 0 means absent.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub start_ns: i64,
    /// Configuration class chosen by the host; 0 means the default.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub class: u32,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// One line of `input.jsonl`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputRecord {
    Config(ThresholdTable),
    Sample(InputSample),
    Tick {
        now_ns: i64,
    },
    /// The host knows the series has gone (revision 6): free its state
    /// without a `Missing` record.
    Retire {
        series: SeriesId,
    },
    Flush,
}
