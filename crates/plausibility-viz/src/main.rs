//! `plausibility-viz` command line.

use plausibility_viz::server::{Config, router};
use plausibility_viz::{Run, RunData, export};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "\
plausibility-viz: development visualisation for the plausibility filter

USAGE:
  plausibility-viz serve [--port N] [--host ADDR] [--scenarios DIR] [--runs DIR] [--assets DIR]
        Serve the app and WebSocket (port 0 = any free port; default 8077).
        Live:   http://HOST:PORT/?mode=live&scenario=zone-failure-retry-storm&seed=1&speed=30
        Replay: http://HOST:PORT/?mode=replay&run=zone-failure-retry-storm-1
  plausibility-viz export --run DIR --out FILE.html [--assets DIR] [--max-mb 15] [--compute]
  plausibility-viz export --scenario FILE.toml [--seed N] --out FILE.html [--assets DIR] [--max-mb 15]
        Write one self-contained HTML page embedding the app and the run.

Defaults: --scenarios scenarios, --runs out, --assets viz/dist (relative to the
current directory, else to the workspace root).

A run directory may also hold input-cold.jsonl and canaries.jsonl
(plausibility-cold run), control.jsonl (plausibility-control run) and
model.jsonl (plausibility-model run); see viz/README.md for the commands.
";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn dir_arg(args: &[String], name: &str, default: &str) -> PathBuf {
    if let Some(p) = arg(args, name) {
        return PathBuf::from(p);
    }
    let here = PathBuf::from(default);
    if here.exists() {
        return here;
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(default)
}

async fn serve(args: &[String]) -> Result<(), String> {
    let cfg = Config {
        scenarios: dir_arg(args, "--scenarios", "scenarios"),
        runs: dir_arg(args, "--runs", "out"),
        assets: dir_arg(args, "--assets", "viz/dist"),
    };
    let host = arg(args, "--host").unwrap_or_else(|| "127.0.0.1".into());
    let port: u16 = arg(args, "--port")
        .map(|p| p.parse().map_err(|_| format!("bad --port {p}")))
        .transpose()?
        .unwrap_or(8077);
    let listener = tokio::net::TcpListener::bind((host.as_str(), port))
        .await
        .map_err(|e| format!("bind {host}:{port}: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    if !cfg.assets.join("index.html").is_file() {
        eprintln!(
            "warning: {} has no index.html; build it with: cd viz && npm ci && npm run build",
            cfg.assets.display()
        );
    }
    println!("plausibility-viz listening on http://{addr}/");
    println!(
        "  scenarios {}  runs {}  assets {}",
        cfg.scenarios.display(),
        cfg.runs.display(),
        cfg.assets.display()
    );
    axum::serve(listener, router(cfg))
        .await
        .map_err(|e| e.to_string())
}

fn export_cmd(args: &[String]) -> Result<(), String> {
    let out = PathBuf::from(arg(args, "--out").ok_or("missing --out")?);
    let assets = dir_arg(args, "--assets", "viz/dist");
    let max_mb: f64 = arg(args, "--max-mb")
        .map(|s| s.parse().map_err(|_| format!("bad --max-mb {s}")))
        .transpose()?
        .unwrap_or(15.0);
    let data = if let Some(dir) = arg(args, "--run") {
        RunData::load_dir(Path::new(&dir), !args.iter().any(|a| a == "--compute"))?
    } else if let Some(sc) = arg(args, "--scenario") {
        let seed = arg(args, "--seed")
            .map(|s| s.parse::<u64>().map_err(|_| format!("bad --seed {s}")))
            .transpose()?;
        RunData::simulate(Path::new(&sc), seed)?
    } else {
        return Err(format!(
            "export needs --run DIR or --scenario FILE\n\n{USAGE}"
        ));
    };
    let run = Arc::new(Run::new(data));
    let (html, rep) = export::build_html(run, &assets, (max_mb * 1024.0 * 1024.0) as usize)?;
    if let Some(p) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    std::fs::write(&out, &html).map_err(|e| format!("{}: {e}", out.display()))?;
    eprintln!(
        "wrote {}: {:.2} MB ({} messages, embedded run {:.2} MB gzip+base64, raw input stride {})",
        out.display(),
        rep.bytes as f64 / 1e6,
        rep.messages,
        rep.payload_bytes as f64 / 1e6,
        rep.stride
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("serve") => tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|rt| rt.block_on(serve(&args))),
        Some("export") => export_cmd(&args),
        Some("-h" | "--help" | "help") | None => {
            print!("{USAGE}");
            Ok(())
        }
        Some(o) => Err(format!("unknown command {o}\n\n{USAGE}")),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
