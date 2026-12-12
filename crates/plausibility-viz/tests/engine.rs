//! Engine, replay ordering, pacing, message schema and export tests.

use plausibility_corpus::{OutputRecord, SeriesId, TruthRecord};
use plausibility_viz::engine::Engine;
use plausibility_viz::export;
use plausibility_viz::protocol::{Batch, ClientMsg, ServerMsg};
use plausibility_viz::run::{Run, RunData, child_dir};
use plausibility_viz::server::{Pacer, list_runs, list_scenarios};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const SCENARIO: &str = r#"
name = "viz-test"
description = "Short run with one missing-updates injection"
duration_s = 120

[[injection]]
hazard = "missing"
select = { name = "payment.requests_total", zone = "a" }
start_s = 30
duration_s = 30
"#;

fn simulated() -> RunData {
    let dir = std::env::temp_dir().join(format!("plausibility-viz-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let p = dir.join(format!(
        "viz-test-{}.toml",
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::write(&p, SCENARIO).unwrap();
    RunData::simulate(&p, Some(7)).unwrap()
}

fn all(run: Arc<Run>) -> Batch {
    let mut e = Engine::new(run);
    let mut b = Batch::default();
    e.advance_all(&mut b);
    assert!(e.is_done());
    b
}

/// Compute the filter output for a run and convert it back into recorded
/// `OutputRecord`s, so the recorded path can be compared with the computed one.
fn recorded_from(
    data: &RunData,
    records: &[plausibility_viz::protocol::RecTuple],
    ids: &[u64],
) -> Vec<OutputRecord> {
    let _ = data;
    records
        .iter()
        .map(|r| {
            let v: Value = serde_json::to_value(r).unwrap();
            let a = v.as_array().unwrap();
            let series = SeriesId(ids[a[0].as_u64().unwrap() as usize]);
            let verdict = plausibility_corpus::Verdict {
                confidence: a[5].as_u64().unwrap() as u8,
                action: serde_json::from_value(Value::String(
                    [
                        "pass",
                        "annotate",
                        "dedup",
                        "summarise",
                        "sample",
                        "missing",
                    ][a[6].as_u64().unwrap() as usize]
                        .into(),
                ))
                .unwrap(),
                flags: a[7].as_u64().unwrap() as u16,
                suppressed: a[8].as_u64().unwrap() as u32,
                lag_ms: a[10].as_u64().unwrap() as u32,
                format_version: 1,
                rung: serde_json::from_value(Value::String(
                    ["pass", "dedup", "summarise", "sample"][a[9].as_u64().unwrap() as usize]
                        .into(),
                ))
                .unwrap(),
                threshold_version: 1,
            };
            let f = |x: &Value| x.as_f64().unwrap_or(f64::NAN);
            let (t0, t1) = (a[2].as_i64().unwrap(), a[3].as_i64().unwrap());
            match a[1].as_u64().unwrap() {
                0 => OutputRecord::Sample {
                    series,
                    event_ns: t0,
                    arrival_ns: t0,
                    seq: 0,
                    value: f(&a[4]),
                    verdict,
                },
                1 => OutputRecord::Run {
                    series,
                    value: f(&a[4]),
                    count: 1 + verdict.suppressed as u64,
                    first_ns: t0,
                    last_ns: t1,
                    verdict,
                },
                2 => OutputRecord::Summary {
                    series,
                    count: 1 + verdict.suppressed as u64,
                    sum: 0.0,
                    min: f(&a[11]),
                    max: f(&a[12]),
                    last: f(&a[4]),
                    first_ns: t0,
                    last_ns: t1,
                    sketch: Default::default(),
                    verdict,
                },
                _ => OutputRecord::Missing {
                    series,
                    deadline_ns: t0,
                    verdict,
                },
            }
        })
        .collect()
}

#[test]
fn live_run_streams_in_time_order() {
    let run = Arc::new(Run::new(simulated()));
    assert!(run.computed());
    assert_eq!(run.data.scenario, "viz-test");
    assert!(!run.meta.series.is_empty() && !run.meta.edges.is_empty());
    let mut e = Engine::new(run.clone());
    let mut last_arrival = i64::MIN;
    let mut last_t = i64::MIN;
    let mut n_in = 0;
    let mut n_rec = 0;
    let mut saw_missing_flag = false;
    let mut injections = 0;
    let mut t = 0;
    while !e.is_done() {
        let mut b = Batch::default();
        e.advance(t, &mut b);
        assert!(b.t >= last_t, "batch clock is monotone");
        last_t = b.t;
        for s in &b.s {
            assert!(s.2 <= t, "no input sample from the future");
            assert!(s.2 >= last_arrival, "input samples in arrival order");
            last_arrival = s.2;
            n_in += 1;
        }
        for r in &b.r {
            // A record never ends after the time it was produced at.
            assert!(
                r.t1() <= t.max(run.data.duration_ns),
                "record ends at {} after clock {t}",
                r.t1()
            );
            if r.7 & 1 != 0 {
                saw_missing_flag = true;
            }
            n_rec += 1;
        }
        for tr in &b.tr {
            assert!(tr.time() <= t, "truth event not before its time");
            injections +=
                matches!(tr, plausibility_viz::protocol::TruthEvent::Injection { .. }) as usize;
        }
        t = if t >= run.data.duration_ns {
            i64::MAX
        } else {
            t + 3_000_000_000
        };
    }
    assert!(n_in > 1000, "{n_in} samples");
    assert!(n_rec > 0);
    assert_eq!(injections, 1);
    assert!(saw_missing_flag, "the missing injection is flagged");
    let h = e.health(1.0);
    assert_eq!(h.samples_in, n_in);
    assert_eq!(h.records_out, n_rec);
    let lat = h.latency.expect("latency is measured when computing");
    assert_eq!(lat.count, n_in);
    assert_eq!(lat.buckets.iter().sum::<u64>(), n_in);
}

#[test]
fn replay_of_recorded_output_matches_computed_order() {
    let data = simulated();
    let run = Arc::new(Run::new(data));
    let computed = all(run.clone());
    let ids: Vec<u64> = run
        .meta
        .series
        .iter()
        .map(|m| m.id.parse().unwrap())
        .collect();
    assert!(
        computed.ns.is_empty(),
        "every streamed series is declared in the truth"
    );
    let out = recorded_from(&run.data, &computed.r, &ids);

    let mut data2 = simulated();
    data2.output = Some(out);
    let run2 = Arc::new(Run::new(data2));
    assert!(!run2.computed());
    // Emission clock is monotone.
    assert!(run2.out_clock.windows(2).all(|w| w[0] <= w[1]));
    // Replay in small steps: records come out in file order, never before their clock.
    let mut e = Engine::new(run2.clone());
    let mut got = Vec::new();
    let mut t = 0;
    while !e.is_done() {
        let mut b = Batch::default();
        e.advance(t, &mut b);
        for r in &b.r {
            assert!(r.t1() <= t, "recorded record delivered before its time");
        }
        got.extend(b.r);
        t += 500_000_000;
    }
    assert_eq!(got.len(), computed.r.len());
    for (a, b) in got.iter().zip(&computed.r) {
        assert_eq!(
            (a.0, a.1, a.2, a.3, a.5, a.7, a.8, a.9),
            (b.0, b.1, b.2, b.3, b.5, b.7, b.8, b.9)
        );
    }
    assert!(
        e.health(0.0).latency.is_none(),
        "no latency for recorded verdicts"
    );
}

#[test]
fn seek_matches_straight_run() {
    let run = Arc::new(Run::new(simulated()));
    let straight = all(run.clone());
    let mut p = Pacer::new(Engine::new(run.clone()), 1000.0);
    // Play a little, seek back, then play to the end.
    let _ = p.step(Duration::from_millis(50));
    let ff = p.seek(70_000_000_000);
    assert!(ff.iter().all(|b| b.ff));
    assert!(ff.windows(2).all(|w| w[0].t <= w[1].t));
    assert_eq!(ff.last().unwrap().t, 70_000_000_000);
    let mut recs: Vec<_> = ff.into_iter().flat_map(|b| b.r).collect();
    let mut guard = 0;
    while !p.engine.is_done() {
        recs.extend(p.step(Duration::from_millis(50)).r);
        guard += 1;
        assert!(guard < 10_000);
    }
    assert_eq!(recs.len(), straight.r.len());
    assert_eq!(recs, straight.r);
    // Controls.
    p.control(ClientMsg::Pause);
    assert!(!p.state().playing);
    assert!(p.step(Duration::from_secs(1)).is_empty());
    p.control(ClientMsg::Speed { factor: 1e9 });
    assert_eq!(p.state().speed, plausibility_viz::protocol::MAX_SPEED);
}

#[test]
fn message_schema() {
    let run = Arc::new(Run::new(simulated()));
    let msgs = export::messages(run.clone(), "export");
    let json: Vec<Value> = msgs
        .iter()
        .map(|m| serde_json::to_value(m).unwrap())
        .collect();
    assert_eq!(json[0]["type"], "hello");
    assert_eq!(json[1]["type"], "meta");
    assert_eq!(json.last().unwrap()["type"], "end");
    for k in [
        "protocol",
        "mode",
        "scenario",
        "seed",
        "start_ns",
        "duration_ns",
        "speed",
        "computed",
        "source",
    ] {
        assert!(json[0].get(k).is_some(), "hello.{k}");
    }
    let s0 = &json[1]["series"][0];
    for k in [
        "idx",
        "id",
        "name",
        "zone",
        "component",
        "signal",
        "metric_kind",
        "interval_ns",
    ] {
        assert!(s0.get(k).is_some(), "series.{k}");
    }
    assert!(s0["id"].is_string(), "u64 ids are strings");
    let mut kinds = std::collections::BTreeSet::new();
    let mut saw = (false, false, false, false);
    for m in &json {
        let ty = m["type"].as_str().unwrap();
        kinds.insert(ty.to_string());
        if ty == "batch" {
            for k in ["t", "tr", "s", "r", "g"] {
                assert!(m.get(k).is_some(), "batch.{k}");
            }
            for s in m["s"].as_array().unwrap() {
                assert_eq!(s.as_array().unwrap().len(), 4);
                saw.0 = true;
            }
            for r in m["r"].as_array().unwrap() {
                let a = r.as_array().unwrap();
                assert_eq!(a.len(), 13);
                assert!(
                    a[1].as_u64().unwrap() <= 3
                        && a[5].as_u64().unwrap() <= 255
                        && a[6].as_u64().unwrap() <= 5
                        && a[9].as_u64().unwrap() <= 3
                );
                saw.1 = true;
            }
            for g in m["g"].as_array().unwrap() {
                assert_eq!(g.as_array().unwrap().len(), 3);
                saw.2 = true;
            }
            for t in m["tr"].as_array().unwrap() {
                assert!(t["k"] == "injection" || t["k"] == "action");
                saw.3 = true;
            }
        }
        if ty == "health" {
            for k in [
                "samples_in",
                "records_out",
                "series",
                "by_action",
                "by_kind",
                "latency",
                "cold_lag_ms",
                "sim_rate",
            ] {
                assert!(m.get(k).is_some(), "health.{k}");
            }
            assert_eq!(m["by_action"].as_array().unwrap().len(), 6);
        }
    }
    assert!(saw.0 && saw.1 && saw.3, "inputs, records and truth seen");
    assert_eq!(
        kinds.into_iter().collect::<Vec<_>>(),
        ["batch", "end", "health", "hello", "meta"]
    );

    // Non-finite values use the formats.md strings.
    let b = ServerMsg::Batch(Batch {
        s: vec![plausibility_viz::protocol::InTuple(
            0,
            1,
            2,
            plausibility_viz::protocol::F(f64::NAN),
        )],
        ..Batch::default()
    });
    assert!(
        serde_json::to_string(&b)
            .unwrap()
            .contains(r#"[0,1,2,"NaN"]"#)
    );
    // Control messages.
    for (s, m) in [
        (r#"{"type":"play"}"#, ClientMsg::Play),
        (r#"{"type":"pause"}"#, ClientMsg::Pause),
        (
            r#"{"type":"speed","factor":100}"#,
            ClientMsg::Speed { factor: 100.0 },
        ),
        (
            r#"{"type":"seek","t_ns":5000000000}"#,
            ClientMsg::Seek {
                t_ns: 5_000_000_000,
            },
        ),
    ] {
        assert_eq!(serde_json::from_str::<ClientMsg>(s).unwrap(), m);
    }
    assert!(serde_json::from_str::<ClientMsg>(r#"{"type":"rm -rf"}"#).is_err());
}

#[test]
fn export_encoding() {
    assert_eq!(export::base64(b""), "");
    assert_eq!(export::base64(b"f"), "Zg==");
    assert_eq!(export::base64(b"fo"), "Zm8=");
    assert_eq!(export::base64(b"foo"), "Zm9v");
    assert_eq!(export::base64(b"foobar"), "Zm9vYmFy");
    let run = Arc::new(Run::new(simulated()));
    let mut msgs = export::messages(run, "export");
    let count = |m: &[ServerMsg]| {
        m.iter()
            .map(|x| {
                if let ServerMsg::Batch(b) = x {
                    b.s.len()
                } else {
                    0
                }
            })
            .sum::<usize>()
    };
    let recs = |m: &[ServerMsg]| {
        m.iter()
            .map(|x| {
                if let ServerMsg::Batch(b) = x {
                    b.r.len()
                } else {
                    0
                }
            })
            .sum::<usize>()
    };
    let (n, r) = (count(&msgs), recs(&msgs));
    export::downsample(&mut msgs, 4);
    assert!(count(&msgs) <= n / 4 + 200 && count(&msgs) >= n / 4 - 200);
    assert_eq!(recs(&msgs), r, "records are never dropped");
    let gz = export::gzip_json(&msgs);
    assert_eq!(&gz[..2], &[0x1f, 0x8b]);
}

#[test]
fn export_html_is_self_contained() {
    let assets =
        std::env::temp_dir().join(format!("plausibility-viz-assets-{}", std::process::id()));
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<html><head><link rel=\"stylesheet\" href=\"app.css\"></head><body><script src=\"app.js\"></script></body></html>").unwrap();
    std::fs::write(assets.join("app.css"), "body{}").unwrap();
    std::fs::write(assets.join("app.js"), "var x='</script>';").unwrap();
    let run = Arc::new(Run::new(simulated()));
    let (html, rep) = export::build_html(run.clone(), &assets, 50 << 20).unwrap();
    assert_eq!(rep.stride, 1);
    assert!(html.contains("<style>\nbody{}\n</style>"));
    assert!(html.contains("id=\"plausibility-run\""));
    assert!(!html.contains("src=\"app.js\""));
    assert!(html.contains("<\\/script>"), "script terminators escaped");
    // A tight limit forces raw-input downsampling.
    let (small, rep2) = export::build_html(run, &assets, rep.bytes / 2).unwrap();
    assert!(rep2.stride > 1 && small.len() < html.len());
}

#[test]
fn listing_and_path_safety() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sc = list_scenarios(&root.join("scenarios"));
    assert!(sc.iter().any(|s| s.name == "zone-failure-retry-storm"));
    let _ = list_runs(&root.join("out"));
    assert!(child_dir(&root, "../etc").is_none());
    assert!(child_dir(&root, "..").is_none());
    assert!(child_dir(&root, "a/b").is_none());
    assert!(child_dir(&root, "crates").is_some());
}

#[test]
fn truth_injections_reference_series() {
    let run = Run::new(simulated());
    let n = run.meta.series.len() as u32;
    for e in &run.truth_events {
        if let plausibility_viz::protocol::TruthEvent::Injection { series, .. } = e {
            assert!(series.iter().all(|&i| i < n));
        }
    }
    assert!(
        run.data
            .truth
            .iter()
            .any(|t| matches!(t, TruthRecord::Meta { .. }))
    );
}
