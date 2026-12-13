//! The cold path as a gRPC service (feature `grpc`, ADR 8): a client sends
//! the micro-batches of a scenario over a real tonic connection and gets
//! back tables carrying the cold path's flags.
#![cfg(feature = "grpc")]

use plausibility_corpus::output::flags;
use plausibility_corpus::{InputRecord, OutputRecord, TruthRecord, read_records, to_line};
use plausibility_memory::ColdConfig;
use plausibility_memory::closed_loop::{self, LoopOptions};
use plausibility_memory::cold::ColdPath;
use plausibility_memory::grpc::{ColdService, ColdState, parse_table, pb, shift_truth};
use plausibility_sim::Scenario;
use std::collections::BTreeMap;
use std::path::PathBuf;

const SEC: i64 = 1_000_000_000;

fn simulate(name: &str, seed: u64) -> (Vec<InputRecord>, Vec<TruthRecord>) {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../scenarios/{name}.toml"));
    let sc = Scenario::load(path).unwrap();
    let (mut i, mut t) = (Vec::new(), Vec::new());
    plausibility_sim::run(&sc, seed, &mut i, &mut t).unwrap();
    (
        read_records(&i[..]).collect::<Result<_, _>>().unwrap(),
        read_records(&t[..]).collect::<Result<_, _>>().unwrap(),
    )
}

fn time(r: &OutputRecord) -> i64 {
    match r {
        OutputRecord::Sample { arrival_ns, .. } => *arrival_ns,
        OutputRecord::Run { last_ns, .. } | OutputRecord::Summary { last_ns, .. } => *last_ns,
        OutputRecord::Missing { deadline_ns, .. } => *deadline_ns,
    }
}

/// The hot path's records of single-zeroed (from the in-process loop),
/// grouped into 1 s micro-batches as a client would send them.
fn batches() -> (Vec<pb::MicroBatch>, Vec<TruthRecord>) {
    let (input, truth) = simulate("single-zeroed", 1);
    let (out, _, _) = closed_loop::run(&input, &truth, LoopOptions::default()).unwrap();
    let InputRecord::Config(base) = &input[0] else {
        panic!("no host table")
    };
    let mut classes = BTreeMap::new();
    for r in &input {
        if let InputRecord::Sample(s) = r {
            classes.entry(s.series.0).or_insert(s.class);
        }
    }
    let mut by_sec: BTreeMap<i64, Vec<u8>> = BTreeMap::new();
    for r in &out {
        let b = by_sec.entry(time(r).div_euclid(SEC) + 1).or_default();
        b.extend_from_slice(to_line(r).as_bytes());
        b.push(b'\n');
    }
    let mut v: Vec<pb::MicroBatch> = by_sec
        .into_iter()
        .map(|(s, records)| pb::MicroBatch {
            boundary_ns: s * SEC,
            records,
            ..Default::default()
        })
        .collect();
    v[0].base_table = to_line(&InputRecord::Config(base.clone())).into_bytes();
    v[0].classes = classes
        .into_iter()
        .map(|(series, class)| pb::SeriesClass { series, class })
        .collect();
    (v, truth)
}

fn zeroed_in(table: &[u8]) -> usize {
    let t = parse_table(table).unwrap();
    t.series
        .values()
        .filter(|o| o.cold_flags.unwrap_or(0) & flags::ZEROED != 0)
        .count()
}

#[test]
fn needs_base_table_first() {
    let (batches, truth) = batches();
    let mut st = ColdState::new(ColdPath::new(ColdConfig::default(), &truth));
    let mut first = batches[1].clone();
    first.base_table.clear();
    let r = st
        .handle(pb::BatchRequest {
            batches: vec![first],
            ..Default::default()
        })
        .unwrap();
    assert!(r.need_base && r.table.is_empty());
    let r = st
        .handle(pb::BatchRequest {
            batches: vec![batches[0].clone()],
            ..Default::default()
        })
        .unwrap();
    assert!(!r.need_base && !r.table.is_empty());
    // Published newer than the host's table (version 1).
    assert!(r.version > 1, "version {}", r.version);
}

#[test]
fn rejects_malformed_records() {
    let (_, truth) = batches();
    let mut st = ColdState::new(ColdPath::new(ColdConfig::default(), &truth));
    let bad = pb::MicroBatch {
        boundary_ns: SEC,
        records: b"{\"kind\":\"sample\"}\n".to_vec(),
        ..Default::default()
    };
    assert!(
        st.handle(pb::BatchRequest {
            batches: vec![bad],
            ..Default::default()
        })
        .is_err()
    );
}

#[test]
fn shift_truth_moves_times_only() {
    let mut t = vec![
        TruthRecord::Action {
            controller: "hpa".into(),
            action: "scale".into(),
            target: "api.a".into(),
            at_ns: 5,
            params: serde_json::Value::Null,
        },
        TruthRecord::Edge {
            from: "a".into(),
            to: "b".into(),
            relation: "calls".into(),
        },
    ];
    let edge = t[1].clone();
    shift_truth(&mut t, 100);
    assert!(matches!(t[0], TruthRecord::Action { at_ns: 105, .. }));
    assert_eq!(t[1], edge);
}

/// Over a real tonic connection: the cold path's ZEROED reaches the
/// published tables.
#[test]
fn grpc_round_trip_publishes_zeroed() {
    let (batches, truth) = batches();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (tables, zeroed) = rt.block_on(async move {
        let svc = ColdService::new(ColdPath::new(ColdConfig::default(), &truth));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(svc.server())
                .serve_with_incoming(tonic::transport::server::TcpIncoming::from(l)),
        );
        let mut client = pb::cold_path_client::ColdPathClient::connect(format!("http://{addr}"))
            .await
            .unwrap();
        let (mut tables, mut zeroed) = (0, 0);
        for b in batches {
            let r = client
                .batch(pb::BatchRequest {
                    source: "test".into(),
                    batches: vec![b],
                    ..Default::default()
                })
                .await
                .unwrap()
                .into_inner();
            assert!(!r.need_base);
            if !r.table.is_empty() {
                tables += 1;
                zeroed = zeroed.max(zeroed_in(&r.table));
            }
        }
        (tables, zeroed)
    });
    assert!(tables > 100, "{tables} tables");
    assert!(zeroed > 0, "no table carried ZEROED");
}

/// A host's logs pipeline (`pipeline = "logs"`) gets its own cold path: it
/// declares its log series and sends each novel template as a context `log`
/// line; the table published to it carries the template clusters, and the
/// metrics cold path is untouched.
#[test]
fn logs_pipeline_publishes_template_clusters() {
    let (batches, truth) = batches();
    let svc = ColdService::new(ColdPath::new(ColdConfig::default(), &truth))
        .with_logs(ColdPath::new(ColdConfig::default(), &[]));
    assert!(svc.state_for("traces").is_err());
    let bodies = [
        "upstream timeout after * ms calling *",
        "upstream timeout after * ms calling * retrying",
        "request failed with status *",
    ];
    let mut context = String::new();
    for (i, body) in bodies.iter().enumerate() {
        let series = 1000 + i as u64;
        for r in [
            TruthRecord::Series {
                series: series.into(),
                name: format!("api.log.t{i}"),
                zone: "a".into(),
                component: "api".into(),
                signal: "log".into(),
                metric_kind: "delta".into(),
                expected_interval_ns: 10 * SEC,
                attrs: BTreeMap::new(),
            },
            TruthRecord::Log {
                at_ns: SEC / 2,
                zone: "a".into(),
                component: "api".into(),
                series: series.into(),
                template_id: 0,
                severity: "WARN".into(),
                body: (*body).into(),
                count: 1,
            },
        ] {
            context.push_str(&to_line(&r));
            context.push('\n');
        }
    }
    let b = pb::MicroBatch {
        boundary_ns: SEC,
        base_table: batches[0].base_table.clone(),
        classes: (0..3)
            .map(|i| pb::SeriesClass {
                series: 1000 + i,
                class: 0,
            })
            .collect(),
        context: context.into_bytes(),
        ..Default::default()
    };
    let logs = svc.state_for("logs").unwrap();
    let mut st = logs.lock().unwrap();
    let r = st
        .handle(pb::BatchRequest {
            pipeline: "logs".into(),
            batches: vec![b],
            ..Default::default()
        })
        .unwrap();
    let t = parse_table(&r.table).unwrap();
    let c = |i: u64| t.clusters[&(1000 + i).into()];
    assert_eq!(t.clusters.len(), 3, "{:?}", t.clusters);
    assert_eq!(c(0), c(1), "near-duplicates in one cluster");
    assert_ne!(c(0), c(2));
    // From the next boundary the declared log series (their class noted once
    // the series is released) are checked by the cold path: no UNCHECKED.
    let r = st
        .handle(pb::BatchRequest {
            pipeline: "logs".into(),
            batches: vec![pb::MicroBatch {
                boundary_ns: 2 * SEC,
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    let t = parse_table(&r.table).unwrap();
    assert!((0..3).all(|i| t.series[&(1000 + i).into()].cold_valid_until_ns > Some(2 * SEC)));
    assert_eq!(t.clusters.len(), 3);
    assert_eq!((st.stats.templates, st.stats.template_clusters), (3, 2));
    assert_eq!(svc.state.lock().unwrap().stats.requests, 0);
}
