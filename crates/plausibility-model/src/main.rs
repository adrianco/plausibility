//! `plausibility-model`: the model filter over a simulated run (ADR 15).

use plausibility_control::contract;
use plausibility_corpus::{
    InputRecord, JsonlWriter, OutputRecord, TruthRecord, read_file, read_records,
};
use plausibility_memory::closed_loop::{self, LoopOptions};
use plausibility_model::{ModelConfig, simrun};
use plausibility_sim::{Scenario, score};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
plausibility-model: the model filter (ADR 15, docs/spec/model-filter.md)

USAGE:
  plausibility-model run --truth truth.jsonl (--output output.jsonl | --input input.jsonl)
        --contracts DIR --out DIR [--hot-only]
        Run the control and model filters over a simulated run; write DIR/model.jsonl,
        DIR/model-score.json and DIR/control.jsonl. With --input, run the hot and cold
        paths first.
  plausibility-model assess --scenarios DIR --names a,b,... [--seeds 1-5] --contracts DIR [--hot-only]
        Simulate, filter and score each scenario and seed; print JSON lines and a summary.
";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn need(args: &[String], name: &str) -> Result<String, String> {
    arg(args, name).ok_or_else(|| format!("missing {name}\n\n{USAGE}"))
}

fn write_jsonl<T: serde::Serialize>(path: &Path, recs: &[T]) -> Result<(), String> {
    let mut w = JsonlWriter::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for r in recs {
        w.write(r).map_err(|e| e.to_string())?;
    }
    w.flush().map_err(|e| e.to_string())
}

fn cold_output(
    input: &[InputRecord],
    truth: &[TruthRecord],
    hot_only: bool,
) -> Result<Vec<OutputRecord>, String> {
    if hot_only {
        return Ok(plausibility_difftest::run(input));
    }
    Ok(closed_loop::run(input, truth, LoopOptions::default())?.0)
}

fn cmd_run(args: &[String]) -> Result<(), String> {
    let truth: Vec<TruthRecord> =
        read_file(need(args, "--truth")?).map_err(|e| format!("truth: {e}"))?;
    let contracts = contract::load_dir(Path::new(&need(args, "--contracts")?))?;
    let output: Vec<OutputRecord> = match (arg(args, "--output"), arg(args, "--input")) {
        (Some(o), _) => read_file(o).map_err(|e| format!("output: {e}"))?,
        (None, Some(i)) => {
            let input: Vec<InputRecord> = read_file(i).map_err(|e| format!("input: {e}"))?;
            cold_output(&input, &truth, args.iter().any(|a| a == "--hot-only"))?
        }
        _ => return Err(format!("need --output or --input\n\n{USAGE}")),
    };
    let out = PathBuf::from(need(args, "--out")?);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let r = simrun::run(contracts, &truth, &output, ModelConfig::default());
    write_jsonl(&out.join("model.jsonl"), &r.model)?;
    write_jsonl(&out.join("control.jsonl"), &r.control)?;
    let rep = score::score_model(&truth, &r.model);
    std::fs::write(
        out.join("model-score.json"),
        serde_json::to_string_pretty(&rep).unwrap() + "\n",
    )
    .map_err(|e| e.to_string())?;
    eprintln!(
        "plausibility-model: {} verdicts; {}; flagged clean {}/{}; {} outcomes learned, {} learned effects judged",
        r.model.len(),
        rep.hazards
            .iter()
            .map(|(h, v)| format!("{h} {}/{}", v.detected, v.injections))
            .collect::<Vec<_>>()
            .join(", "),
        rep.flagged_clean,
        rep.clean_verdicts,
        r.outcomes_learned,
        r.learned_judged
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

type Tally = BTreeMap<(String, String), (u64, u64, Vec<i64>)>;

fn cmd_assess(args: &[String]) -> Result<(), String> {
    let dir = PathBuf::from(need(args, "--scenarios")?);
    let names = need(args, "--names")?;
    let seeds = seeds(&arg(args, "--seeds").unwrap_or_else(|| "1".into()))?;
    let contracts = contract::load_dir(Path::new(&need(args, "--contracts")?))?;
    let hot_only = args.iter().any(|a| a == "--hot-only");
    let mut det: Tally = BTreeMap::new();
    let mut fp: BTreeMap<String, (u64, u64, BTreeMap<String, u64>)> = BTreeMap::new();
    let mut other: BTreeMap<(String, String), (u64, u64)> = BTreeMap::new();
    let mut learned: BTreeMap<String, (u64, u64)> = BTreeMap::new();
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
            let output = cold_output(&input, &truth, hot_only)?;
            let r = simrun::run(contracts.clone(), &truth, &output, ModelConfig::default());
            let rep = score::score_model(&truth, &r.model);
            println!("{}", serde_json::to_string(&rep).unwrap());
            let l = learned.entry(name.to_string()).or_default();
            l.0 += r.outcomes_learned;
            l.1 += r.learned_judged;
            for (h, v) in &rep.hazards {
                let e = det.entry((name.to_string(), h.clone())).or_default();
                e.0 += v.detected;
                e.1 += v.injections;
                if let Some(t) = v.ttd_ms_max {
                    e.2.push(t);
                }
            }
            for (h, (a, b)) in &rep.other_paths_flagged {
                let e = other.entry((name.to_string(), h.clone())).or_default();
                e.0 += a;
                e.1 += b;
            }
            let e = fp.entry(name.to_string()).or_default();
            e.0 += rep.flagged_clean;
            e.1 += rep.clean_verdicts;
            for (k, n) in &rep.flagged_clean_by_hazard {
                *e.2.entry(k.clone()).or_default() += n;
            }
        }
    }
    println!(
        "\n{:<26} {:<26} {:>10} {:>12}",
        "scenario", "model hazard", "detected", "worst ttd s"
    );
    for ((sc, h), (d, n, ttd)) in &det {
        let worst = ttd
            .iter()
            .max()
            .map_or("-".to_string(), |t| format!("{}", t / 1000));
        println!("{sc:<26} {h:<26} {:>10} {worst:>12}", format!("{d}/{n}"));
    }
    if !other.is_empty() {
        println!(
            "\n{:<26} {:<26} {:>10}",
            "scenario", "control injection", "model flag"
        );
        for ((sc, h), (d, n)) in &other {
            println!("{sc:<26} {h:<26} {:>10}", format!("{d}/{n}"));
        }
    }
    println!("\n{:<26} {:>18}  by hazard", "scenario", "flagged clean");
    for (sc, (a, b, by)) in &fp {
        let by: Vec<String> = by.iter().map(|(k, n)| format!("{k} {n}")).collect();
        println!("{sc:<26} {:>18}  {}", format!("{a}/{b}"), by.join(", "));
    }
    println!(
        "
{:<26} {:>18} {:>16}",
        "scenario", "outcomes recorded", "learned judged"
    );
    for (sc, (a, b)) in &learned {
        println!("{sc:<26} {a:>18} {b:>16}");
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
