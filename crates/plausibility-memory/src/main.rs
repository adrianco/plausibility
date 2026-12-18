//! `plausibility-cold`: the Rust hot path with the cold path in the loop.

use plausibility_corpus::{
    InputRecord, JsonlWriter, OutputRecord, ScoreReport, TruthRecord, read_file, read_records,
};
use plausibility_memory::ColdConfig;
use plausibility_memory::closed_loop::{self, LoopOptions};
use plausibility_sim::{Scenario, score};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
plausibility-cold: the Rust hot path with the cold path in the loop (ADR 8)

USAGE:
  plausibility-cold run --input input.jsonl --truth truth.jsonl --out DIR [OPTIONS]
        Write DIR/output.jsonl (scored as DIR/score.json), DIR/input-cold.jsonl
        (the input with the published tables, replayable by any hot path),
        DIR/explanations.jsonl (restart gaps, and cold flags and gaps explained
        by planned drains), DIR/drains.jsonl (drain windows), DIR/drain-metrics.prom
        (the drain gauges at the end of the run), DIR/canaries.jsonl (canary
        failures), DIR/baselines.jsonl (admitted baselines with their witness
        receipts), DIR/latency.jsonl (hot-path observe() timings per 10 s of
        stream time) and DIR/cold-stats.json.
  plausibility-cold assess --scenarios DIR --names a,b,... [--seeds 1-5] [OPTIONS]
        Simulate each scenario and seed in memory, run the hot path alone and
        with the cold path, and print detection and false positives (JSON
        lines, then a summary table).

OPTIONS:
  --cold-down-at S      stop the cold path at stream time S seconds
  --no-deploy-policy    do not raise staleness tolerance for announced deploys
  --no-drain-policy     raise the cold flags a declared drain causes instead of explaining them
  --checks LIST         subset of zeroed,coordination,metadata,redundant,canary,drift,stuck,state
                        (default all but state)
";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn need(args: &[String], name: &str) -> Result<String, String> {
    arg(args, name).ok_or_else(|| format!("missing {name}\n\n{USAGE}"))
}

fn options(args: &[String]) -> Result<LoopOptions, String> {
    let mut cold = ColdConfig::default();
    if args.iter().any(|a| a == "--no-deploy-policy") {
        cold.deploy_policy = false;
    }
    if args.iter().any(|a| a == "--no-drain-policy") {
        cold.drain_policy = false;
    }
    if let Some(list) = arg(args, "--checks") {
        let has = |k: &str| list.split(',').any(|x| x == k);
        cold.check_zeroed = has("zeroed");
        cold.check_coordination = has("coordination");
        cold.check_metadata = has("metadata");
        cold.check_redundant = has("redundant");
        cold.h10.check_canary = has("canary");
        cold.h10.check_drift = has("drift");
        cold.h10.check_state = has("state");
        cold.check_stuck = has("stuck");
    }
    let cold_down_at_ns = match arg(args, "--cold-down-at") {
        Some(s) => Some(
            (s.parse::<f64>()
                .map_err(|_| format!("bad --cold-down-at {s}"))?
                * 1e9) as i64,
        ),
        None => None,
    };
    Ok(LoopOptions {
        cold,
        cold_down_at_ns,
        ..LoopOptions::default()
    })
}

fn write_jsonl<T: serde::Serialize>(path: &Path, recs: &[T]) -> Result<(), String> {
    let mut w = JsonlWriter::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for r in recs {
        w.write(r).map_err(|e| e.to_string())?;
    }
    w.flush().map_err(|e| e.to_string())
}

fn hazard_rates(r: &ScoreReport) -> String {
    r.hazards
        .iter()
        .map(|(h, v)| format!("{h} {}/{}", v.detected, v.injections))
        .collect::<Vec<_>>()
        .join(", ")
}

fn cmd_run(args: &[String]) -> Result<(), String> {
    let input: Vec<InputRecord> =
        read_file(need(args, "--input")?).map_err(|e| format!("input: {e}"))?;
    let truth: Vec<TruthRecord> =
        read_file(need(args, "--truth")?).map_err(|e| format!("truth: {e}"))?;
    let out = PathBuf::from(need(args, "--out")?);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let (output, replay, lp) = closed_loop::run(&input, &truth, options(args)?)?;
    write_jsonl(&out.join("output.jsonl"), &output)?;
    write_jsonl(&out.join("input-cold.jsonl"), &replay)?;
    write_jsonl(&out.join("explanations.jsonl"), &lp.cold.gaps)?;
    write_jsonl(&out.join("drains.jsonl"), lp.cold.drain_windows())?;
    std::fs::write(
        out.join("drain-metrics.prom"),
        lp.cold.drain_exposition(lp.now()),
    )
    .map_err(|e| e.to_string())?;
    write_jsonl(&out.join("canaries.jsonl"), &lp.cold.h10.canary_events)?;
    write_jsonl(&out.join("baselines.jsonl"), &lp.cold.h10.baselines)?;
    write_jsonl(&out.join("drift.jsonl"), &lp.cold.h10.drift_events)?;
    write_jsonl(&out.join("latency.jsonl"), &lp.latency)?;
    let lt = &lp.latency_total;
    let hot_observe = serde_json::json!({"samples": lt.count, "min_ns": lt.min_ns, "mean_ns": lt.mean_ns(),
        "p50_ns": lt.quantile_ns(0.5), "p99_ns": lt.quantile_ns(0.99), "max_ns": lt.max_ns,
        "clock_resolution_ns": lt.res_ns});
    let stats = serde_json::json!({"loop": lp.stats, "hot_observe": hot_observe, "cold": lp.cold.stats, "hazard10": lp.cold.h10.stats,
        "drains": lp.cold.drain_stats(),
        "witness_root": lp.cold.h10.witness_root()});
    std::fs::write(
        out.join("cold-stats.json"),
        serde_json::to_string_pretty(&stats).unwrap() + "\n",
    )
    .map_err(|e| e.to_string())?;
    let rep = score::score(&truth, &output);
    std::fs::write(
        out.join("score.json"),
        serde_json::to_string_pretty(&rep).unwrap() + "\n",
    )
    .map_err(|e| e.to_string())?;
    eprintln!(
        "plausibility-cold: {} records, {} tables; {}; fp {}/{}; gaps explained {} overdue {} unexpected {}; drains {} overdue {}",
        output.len(),
        lp.stats.tables_published,
        hazard_rates(&rep),
        rep.false_positive.flagged_samples,
        rep.false_positive.clean_samples,
        lp.cold.stats.gaps_explained,
        lp.cold.stats.gaps_overdue,
        lp.cold.stats.gaps_unexpected,
        lp.cold.drain_stats().opened,
        lp.cold.drain_stats().overdue,
    );
    Ok(())
}

fn seeds(s: &str) -> Result<Vec<u64>, String> {
    let bad = || format!("bad --seeds {s}");
    match s.split_once('-') {
        Some((a, b)) => {
            let (a, b): (u64, u64) = (a.parse().map_err(|_| bad())?, b.parse().map_err(|_| bad())?);
            Ok((a..=b).collect())
        }
        None => s.split(',').map(|x| x.parse().map_err(|_| bad())).collect(),
    }
}

fn cmd_assess(args: &[String]) -> Result<(), String> {
    let dir = PathBuf::from(need(args, "--scenarios")?);
    let names = need(args, "--names")?;
    let seeds = seeds(&arg(args, "--seeds").unwrap_or_else(|| "1".into()))?;
    let opts = options(args)?;
    // (scenario, hazard) -> (detected, injections) for hot-only and closed loop
    let mut summary: std::collections::BTreeMap<(String, String), [u64; 4]> = Default::default();
    let mut fp: std::collections::BTreeMap<String, [u64; 4]> = Default::default();
    for name in names.split(',') {
        let sc = Scenario::load(dir.join(format!("{name}.toml")))?;
        for &seed in &seeds {
            let (mut ib, mut tb) = (Vec::new(), Vec::new());
            plausibility_sim::run(&sc, seed, &mut ib, &mut tb).map_err(|e| e.to_string())?;
            let input: Vec<InputRecord> = read_records(&ib[..])
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?;
            let truth: Vec<TruthRecord> = read_records(&tb[..])
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?;
            let hot: Vec<OutputRecord> = plausibility_difftest::run(&input);
            let hot_rep = score::score(&truth, &hot);
            let (output, _, lp) = closed_loop::run(&input, &truth, opts.clone())?;
            let rep = score::score(&truth, &output);
            for (h, v) in &rep.hazards {
                let hv = hot_rep
                    .hazards
                    .get(h)
                    .map_or((0, 0), |x| (x.detected, x.injections));
                let e = summary.entry((name.to_string(), h.clone())).or_default();
                e[0] += hv.0;
                e[1] += hv.1;
                e[2] += v.detected;
                e[3] += v.injections;
            }
            let f = fp.entry(name.to_string()).or_default();
            f[0] += hot_rep.false_positive.flagged_samples;
            f[1] += hot_rep.false_positive.clean_samples;
            f[2] += rep.false_positive.flagged_samples;
            f[3] += rep.false_positive.clean_samples;
            let flags_by_event: serde_json::Value = rep
                .events
                .iter()
                .filter(|(_, e)| e.flagged_samples > 0)
                .map(|(k, e)| (k.clone(), serde_json::json!(e.flags)))
                .collect::<serde_json::Map<_, _>>()
                .into();
            println!(
                "{}",
                serde_json::json!({
                    "scenario": name, "seed": seed,
                    "hot": {"hazards": hazard_rates(&hot_rep), "fp": hot_rep.false_positive.flagged_samples, "clean": hot_rep.false_positive.clean_samples},
                    "cold": {"hazards": hazard_rates(&rep), "fp": rep.false_positive.flagged_samples, "clean": rep.false_positive.clean_samples,
                             "unchecked": rep.unchecked_samples, "fp_by_event": flags_by_event,
                             "ttd_ms_max": rep.hazards.iter().map(|(h, v)| (h.clone(), serde_json::json!(v.ttd_ms_max))).collect::<serde_json::Map<_,_>>(),
                             "tables": lp.stats.tables_published, "gaps_explained": lp.cold.stats.gaps_explained,
                             "gaps_overdue": lp.cold.stats.gaps_overdue, "gaps_unexpected": lp.cold.stats.gaps_unexpected,
                             "cold_wall_s": (lp.stats.cold_wall_s * 100.0).round() / 100.0,
                             "h10": lp.cold.h10.stats, "drains": lp.cold.drain_stats()}
                })
            );
        }
    }
    println!(
        "\n{:<28} {:<14} {:>12} {:>12}",
        "scenario", "hazard", "hot only", "with cold"
    );
    for ((sc, h), v) in &summary {
        println!(
            "{:<28} {:<14} {:>12} {:>12}",
            sc,
            h,
            format!("{}/{}", v[0], v[1]),
            format!("{}/{}", v[2], v[3])
        );
    }
    println!(
        "\n{:<28} {:>22} {:>22}",
        "scenario", "fp hot only", "fp with cold"
    );
    for (sc, v) in &fp {
        let r = |a: u64, b: u64| if b == 0 { 0.0 } else { a as f64 / b as f64 };
        println!(
            "{:<28} {:>22} {:>22}",
            sc,
            format!("{} ({:.2e})", v[0], r(v[0], v[1])),
            format!("{} ({:.2e})", v[2], r(v[2], v[3]))
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("run") => cmd_run(&args),
        Some("assess") => cmd_assess(&args),
        _ => {
            print!("{USAGE}");
            Ok(())
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
