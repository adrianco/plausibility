//! Live OTLP/gRPC playback (feature `grpc`): sends the OTLP requests a run
//! produced to a collector, paced by their simulated arrival times divided
//! by a speed factor. Generation is finished (and deterministic) before
//! playback starts; only the pacing depends on the wall clock.

use crate::otlp::{self, ExportRequest};
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_proto::tonic::collector::metrics::v1::metrics_service_client::MetricsServiceClient;
use opentelemetry_proto::tonic::common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value};
use opentelemetry_proto::tonic::metrics::v1::{
    Gauge, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics, Sum, metric, number_data_point,
};
use opentelemetry_proto::tonic::resource::v1::Resource;
use std::time::{Duration, Instant};

fn kv(k: &otlp::KeyValue) -> KeyValue {
    let value = if let Some(s) = &k.value.string_value {
        Some(any_value::Value::StringValue(s.clone()))
    } else {
        k.value
            .int_value
            .as_deref()
            .and_then(|i| i.parse().ok())
            .map(any_value::Value::IntValue)
    };
    KeyValue {
        key: k.key.clone(),
        value: Some(AnyValue { value }),
    }
}

fn dp(p: &otlp::NumberDataPoint) -> NumberDataPoint {
    NumberDataPoint {
        attributes: p.attributes.iter().map(kv).collect(),
        start_time_unix_nano: p.start_time_unix_nano.parse().unwrap_or(0),
        time_unix_nano: p.time_unix_nano.parse().unwrap_or(0),
        value: Some(number_data_point::Value::AsDouble(p.as_double)),
        flags: p.flags,
        ..Default::default()
    }
}

/// Convert the JSON model to the protobuf message.
pub fn to_proto(r: &ExportRequest) -> ExportMetricsServiceRequest {
    ExportMetricsServiceRequest {
        resource_metrics: r
            .resource_metrics
            .iter()
            .map(|rm| ResourceMetrics {
                resource: Some(Resource {
                    attributes: rm.resource.attributes.iter().map(kv).collect(),
                    ..Default::default()
                }),
                scope_metrics: rm
                    .scope_metrics
                    .iter()
                    .map(|sm| ScopeMetrics {
                        scope: Some(InstrumentationScope {
                            name: sm.scope.name.clone(),
                            version: sm.scope.version.clone(),
                            ..Default::default()
                        }),
                        metrics: sm
                            .metrics
                            .iter()
                            .map(|m| Metric {
                                name: m.name.clone(),
                                unit: m.unit.clone(),
                                data: if let Some(g) = &m.gauge {
                                    Some(metric::Data::Gauge(Gauge {
                                        data_points: g.data_points.iter().map(dp).collect(),
                                    }))
                                } else {
                                    m.sum.as_ref().map(|s| {
                                        metric::Data::Sum(Sum {
                                            data_points: s.data_points.iter().map(dp).collect(),
                                            aggregation_temporality: s.aggregation_temporality,
                                            is_monotonic: s.is_monotonic,
                                        })
                                    })
                                },
                                ..Default::default()
                            })
                            .collect(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            })
            .collect(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct PlayStats {
    pub requests: u64,
    pub points: u64,
    pub wall: Duration,
}

/// Send `requests` to `endpoint` (e.g. `http://127.0.0.1:4317`). `speed` is
/// simulated seconds per wall second; `0` or less sends as fast as possible.
pub fn play(endpoint: &str, requests: &[ExportRequest], speed: f64) -> Result<PlayStats, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let mut client = MetricsServiceClient::connect(endpoint.to_string())
            .await
            .map_err(|e| format!("connect {endpoint}: {e}"))?;
        let t0 = Instant::now();
        let first = requests.iter().find_map(|r| r.max_arrival_unix_ns());
        let mut st = PlayStats::default();
        for r in requests {
            if speed > 0.0
                && let (Some(f), Some(a)) = (first, r.max_arrival_unix_ns())
            {
                let due = Duration::from_secs_f64(((a - f) as f64 / 1e9 / speed).max(0.0));
                let el = t0.elapsed();
                if due > el {
                    tokio::time::sleep(due - el).await;
                }
            }
            client
                .export(to_proto(r))
                .await
                .map_err(|e| format!("export: {e}"))?;
            st.requests += 1;
            st.points += r.data_points() as u64;
        }
        st.wall = t0.elapsed();
        Ok(st)
    })
}
