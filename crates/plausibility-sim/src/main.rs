//! `plausibility-sim` command line.

use plausibility_corpus::{InputRecord, JsonlWriter, OutputRecord, TruthRecord, read_file};
use plausibility_sim::otlp::{DEFAULT_EPOCH_UNIX_NS, ExportRequest, OtlpWriter};
use plausibility_sim::{Scenario, oracle, score, sim::run_with_otlp};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "\
plausibility-sim: deterministic telemetry simulator, hazard injector and scorer

USAGE:
  plausibility-sim run   --scenario FILE.toml [--seed N] --out DIR
                         [--otlp-file FILE] [--otlp-epoch-ns NS]
                         [--otlp-grpc URL [--speed F]]
        Write DIR/input.jsonl and DIR/truth.jsonl. --otlp-file also writes
        OTLP/JSON (one ExportMetricsServiceRequest per line); --otlp-grpc
        then plays those requests to a collector (e.g. http://127.0.0.1:4317)
        at F simulated seconds per wall second (default 60; 0 = flat out).
        gRPC needs a build with `--features grpc`.
  plausibility-sim play  --otlp-file FILE --otlp-grpc URL [--speed F]
        Play a recorded OTLP/JSON file to a collector.
  plausibility-sim all   --scenarios DIR [--seed N] --out DIR
        Run every scenario in DIR into OUT/<name>-<seed>/.
  plausibility-sim score --truth truth.jsonl --output output.jsonl [--out score.json]
                         [--legacy-missing-settle]
        Score a filter's output against the ground truth (stdout if no --out).
        --legacy-missing-settle restores the spec revision 1 exclusion of the
        interval-EWMA settling time after missing gaps.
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

#[derive(Default)]
struct OtlpOpts {
    file: Option<PathBuf>,
    grpc: Option<String>,
    speed: f64,
    epoch: i64,
}

fn parse_requests(bytes: &[u8]) -> Result<Vec<ExportRequest>, String> {
    bytes
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).map_err(|e| format!("otlp: {e}")))
        .collect()
}

#[cfg(feature = "grpc")]
fn play(url: &str, reqs: &[ExportRequest], speed: f64) -> Result<(), String> {
    let st = plausibility_sim::grpc::play(url, reqs, speed)?;
    eprintln!(
        "played {} requests ({} points) to {url} in {:.2} s",
        st.requests,
        st.points,
        st.wall.as_secs_f64()
    );
    Ok(())
}

#[cfg(not(feature = "grpc"))]
fn play(_url: &str, _reqs: &[ExportRequest], _speed: f64) -> Result<(), String> {
    Err("--otlp-grpc needs plausibility-sim built with `--features grpc`".into())
}

fn run_one(path: &Path, seed_arg: Option<u64>, out: &Path) -> Result<(), String> {
    run_one_otlp(path, seed_arg, out, &OtlpOpts::default())
}

fn run_one_otlp(
    path: &Path,
    seed_arg: Option<u64>,
    out: &Path,
    o: &OtlpOpts,
) -> Result<(), String> {
    let sc = Scenario::load(path)?;
    let seed = seed_arg.unwrap_or(sc.seed.unwrap_or(1));
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let open = |n: &str| {
        File::create(out.join(n))
            .map(|f| BufWriter::with_capacity(1 << 20, f))
            .map_err(|e| e.to_string())
    };
    let t0 = Instant::now();
    let mut otlp_buf: Vec<u8> = Vec::new();
    let otlp = match (&o.file, &o.grpc) {
        (Some(f), _) => {
            let w = File::create(f).map_err(|e| format!("{}: {e}", f.display()))?;
            Some(OtlpWriter::new(
                Box::new(BufWriter::with_capacity(1 << 20, w)),
                o.epoch,
            ))
        }
        (None, Some(_)) => Some(OtlpWriter::new(Box::new(&mut otlp_buf), o.epoch)),
        _ => None,
    };
    let stats = run_with_otlp(&sc, seed, open("input.jsonl")?, open("truth.jsonl")?, otlp)
        .map_err(|e| e.to_string())?;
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
    if stats.otlp_requests > 0 {
        eprintln!(
            "  otlp: {} requests, {} data points; {} series ({} ended), {} threshold tables, {} benign events",
            stats.otlp_requests,
            stats.otlp_points,
            stats.series,
            stats.series_ended,
            stats.config_lines,
            stats.events
        );
    }
    if let Some(url) = &o.grpc {
        let bytes = match &o.file {
            Some(f) => fs::read(f).map_err(|e| format!("{}: {e}", f.display()))?,
            None => otlp_buf,
        };
        play(url, &parse_requests(&bytes)?, o.speed)?;
    }
    Ok(())
}

fn main_inner(args: Vec<String>) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("run") => {
            let path = PathBuf::from(need(&args, "--scenario")?);
            let sc = Scenario::load(&path)?;
            let seed = seed(&args, &sc)?;
            let o = OtlpOpts {
                file: arg(&args, "--otlp-file").map(PathBuf::from),
                grpc: arg(&args, "--otlp-grpc"),
                speed: arg(&args, "--speed").map_or(Ok(60.0), |s| {
                    s.parse().map_err(|_| format!("bad --speed {s}"))
                })?,
                epoch: arg(&args, "--otlp-epoch-ns").map_or(Ok(DEFAULT_EPOCH_UNIX_NS), |s| {
                    s.parse().map_err(|_| format!("bad --otlp-epoch-ns {s}"))
                })?,
            };
            run_one_otlp(&path, Some(seed), Path::new(&need(&args, "--out")?), &o)
        }
        Some("play") => {
            let f = need(&args, "--otlp-file")?;
            let url = need(&args, "--otlp-grpc")?;
            let speed = arg(&args, "--speed").map_or(Ok(60.0), |s| {
                s.parse().map_err(|_| format!("bad --speed {s}"))
            })?;
            let bytes = fs::read(&f).map_err(|e| format!("{f}: {e}"))?;
            play(&url, &parse_requests(&bytes)?, speed)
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
            let opts = score::ScoreOptions {
                missing_settle: args.iter().any(|a| a == "--legacy-missing-settle"),
            };
            let report = score::score_with(&truth, &output, opts);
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
