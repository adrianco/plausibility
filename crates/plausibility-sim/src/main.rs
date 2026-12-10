//! `plausibility-sim` command line.

use plausibility_corpus::{InputRecord, JsonlWriter, OutputRecord, TruthRecord, read_file};
use plausibility_sim::{Scenario, oracle, run, score};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "\
plausibility-sim: deterministic telemetry simulator, hazard injector and scorer

USAGE:
  plausibility-sim run   --scenario FILE.toml [--seed N] --out DIR
        Write DIR/input.jsonl and DIR/truth.jsonl.
  plausibility-sim all   --scenarios DIR [--seed N] --out DIR
        Run every scenario in DIR into OUT/<name>-<seed>/.
  plausibility-sim score --truth truth.jsonl --output output.jsonl [--out score.json]
        Score a filter's output against the ground truth (stdout if no --out).
  plausibility-sim oracle --input input.jsonl --out output.jsonl
        Non-normative per-sample flag oracle (hot-path checks, no spike
        ladder), for checking scenarios without plausibility-core.
";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn need(args: &[String], name: &str) -> Result<String, String> {
    arg(args, name).ok_or_else(|| format!("missing {name}\n\n{USAGE}"))
}

fn seed(args: &[String], sc: &Scenario) -> Result<u64, String> {
    match arg(args, "--seed") {
        Some(s) => s.parse().map_err(|_| format!("bad --seed {s}")),
        None => Ok(sc.seed.unwrap_or(1)),
    }
}

fn run_one(path: &Path, seed_arg: Option<u64>, out: &Path) -> Result<(), String> {
    let sc = Scenario::load(path)?;
    let seed = seed_arg.unwrap_or(sc.seed.unwrap_or(1));
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let open = |n: &str| {
        File::create(out.join(n))
            .map(|f| BufWriter::with_capacity(1 << 20, f))
            .map_err(|e| e.to_string())
    };
    let t0 = Instant::now();
    let stats =
        run(&sc, seed, open("input.jsonl")?, open("truth.jsonl")?).map_err(|e| e.to_string())?;
    let wall = t0.elapsed().as_secs_f64();
    let sim_s = stats.sim_ns as f64 / 1e9;
    eprintln!(
        "{name} seed {seed}: {samples} samples, {series} series, {ticks} ticks, {inj} injections ({derived} derived), {actions} actions; \
input {ib:.1} MB, truth {tl} lines; max per-series window count {mw}; {sim_s:.0} sim s in {wall:.2} s wall = {speed:.0} sim s/wall s",
        name = sc.name,
        samples = stats.samples,
        series = stats.series,
        ticks = stats.ticks,
        inj = stats.injections,
        derived = stats.derived_injections,
        actions = stats.actions,
        ib = stats.input_bytes as f64 / 1e6,
        tl = stats.truth_lines,
        mw = stats.max_window_count,
        speed = sim_s / wall.max(1e-9),
    );
    Ok(())
}

fn main_inner(args: Vec<String>) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("run") => {
            let path = PathBuf::from(need(&args, "--scenario")?);
            let sc = Scenario::load(&path)?;
            let seed = seed(&args, &sc)?;
            run_one(&path, Some(seed), Path::new(&need(&args, "--out")?))
        }
        Some("all") => {
            let dir = PathBuf::from(need(&args, "--scenarios")?);
            let out = PathBuf::from(need(&args, "--out")?);
            let seed_arg = match arg(&args, "--seed") {
                Some(s) => Some(s.parse::<u64>().map_err(|_| format!("bad --seed {s}"))?),
                None => None,
            };
            let mut files: Vec<PathBuf> = fs::read_dir(&dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "toml"))
                .collect();
            files.sort();
            for f in files {
                let sc = Scenario::load(&f)?;
                let seed = seed_arg.unwrap_or(sc.seed.unwrap_or(1));
                run_one(&f, Some(seed), &out.join(format!("{}-{seed}", sc.name)))?;
            }
            Ok(())
        }
        Some("score") => {
            let truth: Vec<TruthRecord> =
                read_file(need(&args, "--truth")?).map_err(|e| format!("truth: {e}"))?;
            let output: Vec<OutputRecord> =
                read_file(need(&args, "--output")?).map_err(|e| format!("output: {e}"))?;
            let report = score::score(&truth, &output);
            let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())? + "\n";
            match arg(&args, "--out") {
                Some(p) => fs::write(&p, text).map_err(|e| format!("{p}: {e}")),
                None => std::io::stdout()
                    .write_all(text.as_bytes())
                    .map_err(|e| e.to_string()),
            }
        }
        Some("oracle") => {
            let input: Vec<InputRecord> =
                read_file(need(&args, "--input")?).map_err(|e| format!("input: {e}"))?;
            let out = oracle::run(&input);
            let mut w = JsonlWriter::create(need(&args, "--out")?).map_err(|e| e.to_string())?;
            for r in &out {
                w.write(r).map_err(|e| e.to_string())?;
            }
            w.flush().map_err(|e| e.to_string())
        }
        Some("-h" | "--help" | "help") | None => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => Err(format!("unknown command {other}\n\n{USAGE}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match main_inner(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
