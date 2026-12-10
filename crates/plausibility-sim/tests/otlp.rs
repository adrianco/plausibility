//! OTLP/JSON export: one request per line, every delivered sample exported
//! once, and enabling the exporter changes neither input.jsonl nor truth.jsonl.

use plausibility_sim::otlp::{DEFAULT_EPOCH_UNIX_NS, ExportRequest, OtlpWriter};
use plausibility_sim::{Scenario, run, sim::run_with_otlp};
use std::path::PathBuf;

fn scenario(name: &str, duration_s: f64) -> Scenario {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../scenarios/{name}.toml"));
    let mut sc = Scenario::load(p).unwrap();
    sc.duration_s = duration_s;
    sc
}

fn export(sc: &Scenario) -> (Vec<u8>, Vec<u8>, Vec<ExportRequest>, u64, u64) {
    let (mut input, mut truth, mut otlp) = (Vec::new(), Vec::new(), Vec::new());
    let stats = run_with_otlp(
        sc,
        3,
        &mut input,
        &mut truth,
        Some(OtlpWriter::new(Box::new(&mut otlp), DEFAULT_EPOCH_UNIX_NS)),
    )
    .unwrap();
    let reqs: Vec<ExportRequest> = otlp
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect();
    (input, truth, reqs, stats.samples, stats.retired)
}

#[test]
fn otlp_file_is_complete_and_side_effect_free() {
    let sc = scenario("messy-clean", 1200.0);
    let (input, truth, reqs, samples, retired) = export(&sc);
    let points: usize = reqs.iter().map(|r| r.data_points()).sum();
    // Every sample, plus one staleness marker per retired series.
    assert!(retired > 0);
    assert_eq!(points as u64, samples + retired);
    assert!(reqs.len() > 1000);
    let (mut i2, mut t2) = (Vec::new(), Vec::new());
    run(&sc, 3, &mut i2, &mut t2).unwrap();
    assert!(
        input == i2 && truth == t2,
        "OTLP export must not perturb the simulation"
    );
    // Counters are cumulative monotonic sums; a deploy restart changes startTimeUnixNano.
    let text = String::from_utf8(serde_json::to_vec(&reqs).unwrap()).unwrap();
    assert!(text.contains("\"aggregationTemporality\":2"));
    assert!(text.contains("\"isMonotonic\":true"));
    assert!(text.contains("\"plausibility.series_id\""));
    assert!(text.contains("\"cloud.availability_zone\""));
    assert!(text.contains("\"plausibility.class\""));
    assert_eq!(text.matches("\"flags\":1").count() as u64, retired);
    // Arrival-ordered batches.
    let arr: Vec<i64> = reqs
        .iter()
        .filter_map(|r| r.max_arrival_unix_ns())
        .collect();
    assert!(arr.windows(2).all(|w| w[0] <= w[1]));
    // Non-finite doubles use the proto3 JSON spellings.
    let sc = scenario("single-corrupt", 400.0);
    let (_, _, reqs, _, _) = export(&sc);
    let text = serde_json::to_string(&reqs).unwrap();
    assert!(text.contains("\"asDouble\":\"NaN\""));
}

#[cfg(feature = "grpc")]
mod grpc {
    use super::*;
    use opentelemetry_proto::tonic::collector::metrics::v1::metrics_service_server::{
        MetricsService, MetricsServiceServer,
    };
    use opentelemetry_proto::tonic::collector::metrics::v1::{
        ExportMetricsServiceRequest, ExportMetricsServiceResponse,
    };
    use opentelemetry_proto::tonic::metrics::v1::metric::Data;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Clone, Default)]
    struct Sink(Arc<AtomicU64>);

    #[tonic::async_trait]
    impl MetricsService for Sink {
        async fn export(
            &self,
            r: tonic::Request<ExportMetricsServiceRequest>,
        ) -> Result<tonic::Response<ExportMetricsServiceResponse>, tonic::Status> {
            let n: usize = r
                .get_ref()
                .resource_metrics
                .iter()
                .flat_map(|rm| &rm.scope_metrics)
                .flat_map(|sm| &sm.metrics)
                .map(|m| match &m.data {
                    Some(Data::Gauge(g)) => g.data_points.len(),
                    Some(Data::Sum(s)) => s.data_points.len(),
                    _ => 0,
                })
                .sum();
            self.0.fetch_add(n as u64, Ordering::SeqCst);
            Ok(tonic::Response::new(ExportMetricsServiceResponse::default()))
        }
    }

    #[test]
    fn grpc_playback_delivers_every_point() {
        let sc = scenario("clean-run", 120.0);
        let (_, _, reqs, samples, retired) = export(&sc);
        let samples = samples + retired;
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let sink = Sink::default();
        let count = sink.0.clone();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.spawn(async move {
            tonic::transport::Server::builder()
                .add_service(MetricsServiceServer::new(sink))
                .serve(format!("127.0.0.1:{port}").parse().unwrap())
                .await
                .unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        // 120 simulated seconds at 600x: about 0.2 s of pacing.
        let st = plausibility_sim::grpc::play(&format!("http://127.0.0.1:{port}"), &reqs, 600.0)
            .unwrap();
        assert_eq!(st.points, samples);
        assert_eq!(count.load(Ordering::SeqCst), samples);
        assert!(st.wall.as_secs_f64() > 0.1);
    }
}
