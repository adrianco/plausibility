//! OTLP/JSON export (ACCEPTANCE B7): one `ExportMetricsServiceRequest` per
//! line, following the OTLP/JSON encoding (camelCase field names, 64-bit
//! integers as decimal strings, enums as integers, non-finite doubles as
//! `"NaN"`, `"Infinity"`, `"-Infinity"`).
//!
//! Each line batches the samples that arrived at the gateway in one second
//! of simulated time, grouped by resource (component and zone) and metric.
//! Gauges are OTLP gauges; counters are cumulative monotonic sums whose
//! `startTimeUnixNano` is the process start (it changes when a process
//! restarts, the OTLP counter-reset marker); log-template series are delta
//! sums. Every data point carries `plausibility.series_id`,
//! `plausibility.seq`, `plausibility.arrival_unix_nano` and (for series with
//! a configuration class) `plausibility.class`, so a stream can be replayed
//! into the filter exactly. A retired series (hot-path.md 2.2a) is exported
//! as a staleness marker: a point with the `NO_RECORDED_VALUE` flag, as the
//! Prometheus receiver emits when a target disappears.
//!
//! The exporter only observes the delivered stream; it consumes no
//! randomness, so enabling it does not change `input.jsonl` or `truth.jsonl`.

use crate::catalog::SeriesDef;
use plausibility_corpus::MetricKind;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io::{self, Write};

/// Simulated time 0 is 2026-12-10T00:00:00Z.
pub const DEFAULT_EPOCH_UNIX_NS: i64 = 1_796_860_800_000_000_000;

pub const AGG_DELTA: i32 = 1;
pub const AGG_CUMULATIVE: i32 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRequest {
    pub resource_metrics: Vec<ResourceMetrics>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceMetrics {
    pub resource: Resource,
    pub scope_metrics: Vec<ScopeMetrics>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    pub attributes: Vec<KeyValue>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMetrics {
    pub scope: Scope,
    pub metrics: Vec<Metric>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyValue {
    pub key: String,
    pub value: AnyValue,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnyValue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub string_value: Option<String>,
    /// int64 as a decimal string (OTLP/JSON).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub int_value: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metric {
    pub name: String,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge: Option<Gauge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sum: Option<Sum>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gauge {
    pub data_points: Vec<NumberDataPoint>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sum {
    pub data_points: Vec<NumberDataPoint>,
    pub aggregation_temporality: i32,
    pub is_monotonic: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NumberDataPoint {
    pub attributes: Vec<KeyValue>,
    /// fixed64 as a decimal string.
    pub start_time_unix_nano: String,
    pub time_unix_nano: String,
    #[serde(with = "proto_double")]
    pub as_double: f64,
    /// Data point flags; bit 0 is `NO_RECORDED_VALUE` (a staleness marker).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub flags: u32,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

/// `DataPointFlags.FLAG_NO_RECORDED_VALUE`.
pub const FLAG_NO_RECORDED_VALUE: u32 = 1;

/// Proto3 JSON doubles: numbers, or `"NaN"`, `"Infinity"`, `"-Infinity"`.
mod proto_double {
    use super::*;

    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        if v.is_nan() {
            s.serialize_str("NaN")
        } else if v.is_infinite() {
            s.serialize_str(if *v > 0.0 { "Infinity" } else { "-Infinity" })
        } else {
            s.serialize_f64(*v)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum N {
            F(f64),
            S(String),
        }
        match N::deserialize(d)? {
            N::F(f) => Ok(f),
            N::S(s) => match s.as_str() {
                "NaN" => Ok(f64::NAN),
                "Infinity" => Ok(f64::INFINITY),
                "-Infinity" => Ok(f64::NEG_INFINITY),
                _ => s.parse().map_err(serde::de::Error::custom),
            },
        }
    }
}

pub fn kv_str(key: &str, v: impl Into<String>) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: AnyValue {
            string_value: Some(v.into()),
            ..AnyValue::default()
        },
    }
}

pub fn kv_int(key: &str, v: i64) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: AnyValue {
            int_value: Some(v.to_string()),
            ..AnyValue::default()
        },
    }
}

impl ExportRequest {
    /// Latest `plausibility.arrival_unix_nano` in the request (for paced playback).
    pub fn max_arrival_unix_ns(&self) -> Option<i64> {
        self.resource_metrics
            .iter()
            .flat_map(|r| &r.scope_metrics)
            .flat_map(|s| &s.metrics)
            .flat_map(|m| {
                m.gauge
                    .iter()
                    .map(|g| &g.data_points)
                    .chain(m.sum.iter().map(|s| &s.data_points))
            })
            .flatten()
            .flat_map(|p| &p.attributes)
            .filter(|kv| kv.key == "plausibility.arrival_unix_nano")
            .filter_map(|kv| kv.value.int_value.as_deref()?.parse::<i64>().ok())
            .max()
    }

    pub fn data_points(&self) -> usize {
        self.resource_metrics
            .iter()
            .flat_map(|r| &r.scope_metrics)
            .flat_map(|s| &s.metrics)
            .map(|m| {
                m.gauge.as_ref().map_or(0, |g| g.data_points.len())
                    + m.sum.as_ref().map_or(0, |s| s.data_points.len())
            })
            .sum()
    }
}

/// One delivered sample awaiting export.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub series: usize,
    pub event_ns: i64,
    pub arrival_ns: i64,
    pub seq: u64,
    pub value: f64,
    /// Counter epoch (process start) in simulated ns.
    pub start_ns: i64,
    /// The series was retired (hot-path.md 2.2a): exported as a staleness
    /// marker (`NO_RECORDED_VALUE`, value NaN, no seq) at `arrival_ns`.
    pub retire: bool,
}

/// Batches delivered samples into one request per second of arrival time.
pub struct OtlpWriter<'w> {
    out: Box<dyn Write + 'w>,
    pub epoch_unix_ns: i64,
    window: i64,
    buf: Vec<Point>,
    pub requests: u64,
    pub points: u64,
}

impl<'w> OtlpWriter<'w> {
    pub fn new(out: Box<dyn Write + 'w>, epoch_unix_ns: i64) -> Self {
        OtlpWriter {
            out,
            epoch_unix_ns,
            window: i64::MIN,
            buf: Vec::new(),
            requests: 0,
            points: 0,
        }
    }

    pub fn push(&mut self, series: &[SeriesDef], p: Point) -> io::Result<()> {
        let w = p.arrival_ns.div_euclid(1_000_000_000);
        if w != self.window && !self.buf.is_empty() {
            self.flush_batch(series)?;
        }
        self.window = w;
        self.buf.push(p);
        Ok(())
    }

    pub fn finish(&mut self, series: &[SeriesDef]) -> io::Result<()> {
        if !self.buf.is_empty() {
            self.flush_batch(series)?;
        }
        self.out.flush()
    }

    fn flush_batch(&mut self, series: &[SeriesDef]) -> io::Result<()> {
        let req = build_request(series, &self.buf, self.epoch_unix_ns);
        self.points += self.buf.len() as u64;
        self.buf.clear();
        let mut line = serde_json::to_vec(&req).map_err(io::Error::other)?;
        line.push(b'\n');
        self.out.write_all(&line)?;
        self.requests += 1;
        Ok(())
    }
}

/// Build one request, grouping points by resource then metric, in order of
/// first appearance.
pub fn build_request(series: &[SeriesDef], points: &[Point], epoch: i64) -> ExportRequest {
    let mut resources: Vec<((String, String), Vec<Metric>)> = Vec::new();
    for p in points {
        let def = &series[p.series];
        let rkey = (def.component.clone(), def.zone.clone());
        let ri = match resources.iter().position(|(k, _)| *k == rkey) {
            Some(i) => i,
            None => {
                resources.push((rkey, Vec::new()));
                resources.len() - 1
            }
        };
        let metrics = &mut resources[ri].1;
        let unit = def.attrs.get("unit").cloned().unwrap_or_default();
        let mi = match metrics.iter().position(|m| m.name == def.name) {
            Some(i) => i,
            None => {
                metrics.push(Metric {
                    name: def.name.clone(),
                    unit,
                    gauge: (def.kind == MetricKind::Gauge).then(|| Gauge {
                        data_points: Vec::new(),
                    }),
                    sum: match def.kind {
                        MetricKind::Gauge => None,
                        MetricKind::Counter => Some(Sum {
                            data_points: Vec::new(),
                            aggregation_temporality: AGG_CUMULATIVE,
                            is_monotonic: true,
                        }),
                        MetricKind::Delta => Some(Sum {
                            data_points: Vec::new(),
                            aggregation_temporality: AGG_DELTA,
                            is_monotonic: true,
                        }),
                    },
                });
                metrics.len() - 1
            }
        };
        let mut attributes = vec![
            kv_str("zone", def.zone.clone()),
            kv_str("plausibility.series_id", def.id.0.to_string()),
        ];
        for key in ["pod", "template_id"] {
            if let Some(v) = def.attrs.get(key) {
                attributes.push(kv_str(key, v.clone()));
            }
        }
        if def.class != 0 {
            attributes.push(kv_int("plausibility.class", def.class as i64));
        }
        if !p.retire {
            attributes.push(kv_int("plausibility.seq", p.seq as i64));
        }
        attributes.push(kv_int(
            "plausibility.arrival_unix_nano",
            epoch.saturating_add(p.arrival_ns),
        ));
        let start = match def.kind {
            MetricKind::Delta => p.event_ns.saturating_sub(def.interval_ns),
            _ => p.start_ns,
        };
        let dp = NumberDataPoint {
            attributes,
            start_time_unix_nano: epoch.saturating_add(start).max(0).to_string(),
            time_unix_nano: epoch.saturating_add(p.event_ns).max(0).to_string(),
            as_double: if p.retire { f64::NAN } else { p.value },
            flags: if p.retire { FLAG_NO_RECORDED_VALUE } else { 0 },
        };
        let m = &mut metrics[mi];
        if let Some(g) = &mut m.gauge {
            g.data_points.push(dp);
        } else if let Some(s) = &mut m.sum {
            s.data_points.push(dp);
        }
    }
    ExportRequest {
        resource_metrics: resources
            .into_iter()
            .map(|((component, zone), metrics)| {
                let mut attributes = vec![kv_str("service.name", component.clone())];
                if zone != "global" {
                    attributes.push(kv_str("cloud.availability_zone", zone));
                }
                ResourceMetrics {
                    resource: Resource { attributes },
                    scope_metrics: vec![ScopeMetrics {
                        scope: Scope {
                            name: "plausibility-sim".into(),
                            version: env!("CARGO_PKG_VERSION").into(),
                        },
                        metrics,
                    }],
                }
            })
            .collect(),
    }
}
