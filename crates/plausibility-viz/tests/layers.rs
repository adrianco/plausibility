//! Replay of run directories that carry the cold path's and the control
//! filter's output (criterion 27): the directories are built the way
//! viz/README.md documents (`plausibility-sim run`, `plausibility-cold run`,
//! `plausibility-control run`), here through the same library calls, then
//! loaded, streamed and exported.

use flate2::read::GzDecoder;
use plausibility_corpus::{InputRecord, JsonlWriter, TruthRecord, control_flags, read_records};
use plausibility_memory::{LoopOptions, closed_loop};
use plausibility_sim::Scenario;
use plausibility_viz::export;
use plausibility_viz::protocol::{Batch, ServerMsg};
use plausibility_viz::run::{Run, RunData};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SEC: i64 = 1_000_000_000;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn write<T: serde::Serialize>(p: &Path, recs: &[T]) {
    let mut w = JsonlWriter::create(p).unwrap();
    for r in recs {
        w.write(r).unwrap();
    }
    w.flush().unwrap();
}

/// Build `<tmp>/<name>-<seed>` as the documented commands do: simulator
/// input and truth, the cold path's output, replay input and canaries, and
/// (with `control`) the control filter's verdicts.
fn build_run(name: &str, seed: u64, opts: LoopOptions, control: bool) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("plausibility-viz-layers-{}/{name}-{seed}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sc = Scenario::load(root().join(format!("scenarios/{name}.toml"))).unwrap();
    let (mut ib, mut tb) = (Vec::new(), Vec::new());
    plausibility_sim::run(&sc, seed, &mut ib, &mut tb).unwrap();
    std::fs::write(dir.join("input.jsonl"), &ib).unwrap();
    std::fs::write(dir.join("truth.jsonl"), &tb).unwrap();
    let input: Vec<InputRecord> = read_records(&ib[..]).collect::<Result<_, _>>().unwrap();
    let truth: Vec<TruthRecord> = read_records(&tb[..]).collect::<Result<_, _>>().unwrap();
    let (output, replay, lp) = closed_loop::run(&input, &truth, opts).unwrap();
    write(&dir.join("output.jsonl"), &output);
    write(&dir.join("input-cold.jsonl"), &replay);
    write(&dir.join("canaries.jsonl"), &lp.cold.h10.canary_events);
    if control {
        let contracts = plausibility_control::contract::load_dir(&root().join("contracts/sim")).unwrap();
        let verdicts = plausibility_control::simrun::run(contracts, &truth, &output);
        write(&dir.join("control.jsonl"), &verdicts);
    }
    dir
}

/// Everything the browser receives, merged into one batch, and the health messages.
fn stream(dir: &Path) -> (Arc<Run>, Vec<ServerMsg>, Batch) {
    let run = Arc::new(Run::new(RunData::load_dir(dir, true).unwrap()));
    let msgs = export::messages(run.clone(), "replay");
    let mut all = Batch::default();
    for m in &msgs {
        if let ServerMsg::Batch(b) = m {
            all.c.extend_from_slice(&b.c);
            all.cn.extend(b.cn.iter().cloned());
            all.cv.extend(b.cv.iter().cloned());
            all.mv.extend(b.mv.iter().cloned());
            all.r.extend_from_slice(&b.r);
        }
    }
    (run, msgs, all)
}

fn healths(msgs: &[ServerMsg]) -> Vec<&plausibility_viz::protocol::Health> {
    msgs.iter().filter_map(|m| if let ServerMsg::Health(h) = m { Some(h) } else { None }).collect()
}

fn decode_base64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        acc = acc << 6 | val(c) as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// Export with stand-in assets and return the embedded messages as JSON.
fn exported(run: Arc<Run>) -> Vec<Value> {
    let assets = std::env::temp_dir().join(format!("plausibility-viz-layers-{}/assets", std::process::id()));
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("index.html"), "<link rel=\"stylesheet\" href=\"app.css\"><script src=\"app.js\"></script>").unwrap();
    std::fs::write(assets.join("app.css"), "").unwrap();
    std::fs::write(assets.join("app.js"), "").unwrap();
    let (html, _) = export::build_html(run, &assets, 64 << 20).unwrap();
    let start = html.find("application/x-gzip-base64\">").unwrap() + "application/x-gzip-base64\">".len();
    let end = start + html[start..].find("</script>").unwrap();
    let mut json = String::new();
    GzDecoder::new(&decode_base64(&html[start..end])[..]).read_to_string(&mut json).unwrap();
    serde_json::from_str(&json).unwrap()
}

#[test]
fn zone_failure_with_cold_path_and_control_replays() {
    let dir = build_run("zone-failure-retry-storm", 1, LoopOptions::default(), true);
    let (run, msgs, all) = stream(&dir);
    assert!(run.layers.cold && run.layers.control && !run.layers.model, "{:?}", run.layers);
    assert!(run.data.source.contains("input-cold.jsonl") && run.data.source.contains("control.jsonl"), "{}", run.data.source);
    // Cold flags are published and some records carry cold-only bits.
    let cold_bits: u16 = all.c.iter().fold(0, |a, c| a | c.2);
    assert!(cold_bits & (1 << 1) != 0, "zeroed published by the cold path: {cold_bits:#x}");
    assert!(all.r.iter().any(|r| r.7 & (1 << 1) != 0), "a record carries ZEROED");
    // Cold-path health: up once tables carry validity, never down.
    let hs = healths(&msgs);
    let last = hs.last().unwrap().cold.as_ref().unwrap();
    assert!(last.up && last.tables > 300 && last.down_since_ns.is_none(), "{last:?}");
    assert!(hs.last().unwrap().cold_lag_ms.unwrap() <= 10_000);
    // Every control verdict is streamed, in time order.
    assert_eq!(all.cv.len(), run.data.layers.control.len());
    assert!(!all.cv.is_empty() && all.cv.windows(2).all(|w| w[0].at_ns <= w[1].at_ns));
    // The export embeds the same layers.
    let emb = exported(run.clone());
    assert_eq!(emb[0]["layers"]["cold"], true);
    assert_eq!(emb[0]["protocol"], 2);
    let n = |k: &str| emb.iter().filter(|m| m["type"] == "batch").map(|m| m[k].as_array().map_or(0, Vec::len)).sum::<usize>();
    assert_eq!(n("cv"), all.cv.len());
    assert_eq!(n("c"), all.c.len());
    assert!(emb.iter().any(|m| m["type"] == "health" && m["cold"]["up"] == true));
}

#[test]
fn control_hazards_replay_shows_every_control_hazard() {
    let dir = build_run("control-hazards", 1, LoopOptions::default(), true);
    let (run, _msgs, all) = stream(&dir);
    assert!(run.layers.control);
    let injected: BTreeSet<String> = run
        .data
        .truth
        .iter()
        .filter_map(|r| match r {
            TruthRecord::Injection { hazard, .. } if control_flags::for_hazard(hazard).is_some() => Some(hazard.clone()),
            _ => None,
        })
        .collect();
    let flagged: BTreeSet<String> = all.cv.iter().flat_map(|v| v.hazards.iter().cloned()).collect();
    assert!(injected.len() >= 9, "{injected:?}");
    for h in &injected {
        assert!(flagged.contains(h), "{h} not in any verdict: {flagged:?}");
    }
    let decisions: BTreeSet<String> =
        all.cv.iter().map(|v| serde_json::to_value(v.decision).unwrap().as_str().unwrap().to_string()).collect();
    assert_eq!(decisions, ["allow", "deny", "hold"].map(String::from).into());
    assert!(all.cv.iter().all(|v| v.receipt.is_some()));
}

#[test]
fn cold_path_down_and_canaries_are_shown() {
    let opts = LoopOptions { cold_down_at_ns: Some(1200 * SEC), ..LoopOptions::default() };
    let dir = build_run("pipeline-degradation", 1, opts, false);
    let (run, msgs, all) = stream(&dir);
    assert!(run.layers.cold && !run.layers.control);
    assert!(!all.cn.is_empty(), "canary failures streamed");
    assert!(all.cn.iter().all(|c| (c.s as usize) < run.meta.series.len()), "canaries map to declared series");
    let last = healths(&msgs).last().unwrap().cold.clone().unwrap();
    assert!(!last.up, "{last:?}");
    let down = last.down_since_ns.unwrap();
    assert!((1200 * SEC..=1215 * SEC).contains(&down), "down at {down}");
    assert!(last.unchecked_records > 0 && last.canary_failures == all.cn.len() as u64);
    assert!(all.r.iter().any(|r| r.3 > down && r.7 & (1 << 10) != 0), "records after the lapse carry UNCHECKED");
}

#[test]
fn model_records_pass_through() {
    // Provisional M8 hook: any object with a numeric at_ns, in time order.
    let dir = build_run("stale-runbook", 1, LoopOptions::default(), true);
    std::fs::write(
        dir.join("model.jsonl"),
        "{\"at_ns\":20000000000,\"controller\":\"operator\",\"hazards\":[\"missing_updates\"]}\n{\"note\":\"no time\"}\n{\"at_ns\":10000000000,\"controller\":\"ai_sre\",\"flags\":0}\n",
    )
    .unwrap();
    let (run, _, all) = stream(&dir);
    assert!(run.layers.model);
    assert_eq!(all.mv.len(), 2);
    assert_eq!(all.mv[0]["controller"], "ai_sre");
    assert_eq!(all.mv[1]["hazards"][0], "missing_updates");
}
