//! `plausibility-cold-grpc`: the cold path as a gRPC service (ADR 8).

use plausibility_corpus::{TruthRecord, read_file};
use plausibility_memory::ColdConfig;
use plausibility_memory::cold::ColdPath;
use plausibility_memory::grpc::{ColdService, shift_truth};
use std::process::ExitCode;

const USAGE: &str = "\
plausibility-cold-grpc: the cold path as a gRPC service (ADR 8,
proto/plausibility/cold/v1/cold.proto)

USAGE:
  plausibility-cold-grpc [--listen ADDR] [--truth truth.jsonl] [--epoch-ns N]
                         [--no-deploy-policy] [--no-drain-policy]

  --listen ADDR       address to serve on (default 127.0.0.1:4319)
  --truth FILE        declared topology and context (truth.jsonl format; injection
                      records are never read)
  --epoch-ns N        add N to every time in FILE (a simulated scenario played into a
                      Collector: the simulator's epoch, 1796860800000000000)
  --no-deploy-policy  do not raise staleness tolerance for announced deploys
  --no-drain-policy   raise the cold flags a declared drain causes instead of explaining them

Batches from a host's logs pipeline (pipeline \"logs\") go to a second cold path with the
same topology, which learns log templates from the host's context lines.
Prints `listening ADDR` once serving, and the service counters on SIGINT/SIGTERM
(a second `logs:` line if a logs pipeline called).
";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("plausibility-cold-grpc: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let listen = arg(args, "--listen").unwrap_or_else(|| "127.0.0.1:4319".into());
    let mut truth: Vec<TruthRecord> = match arg(args, "--truth") {
        Some(p) => read_file(&p).map_err(|e| format!("{p}: {e}"))?,
        None => Vec::new(),
    };
    if let Some(e) = arg(args, "--epoch-ns") {
        let ns = e
            .parse::<i64>()
            .map_err(|_| format!("bad --epoch-ns {e}"))?;
        shift_truth(&mut truth, ns);
    }
    let mut cfg = ColdConfig::default();
    if args.iter().any(|a| a == "--no-deploy-policy") {
        cfg.deploy_policy = false;
    }
    if args.iter().any(|a| a == "--no-drain-policy") {
        cfg.drain_policy = false;
    }
    // The logs pipeline (its own table) gets a cold path of its own, with the
    // same topology and context but without the simulator's `log` lines: it
    // learns templates from the ones the host sends, in the host's series ids.
    let logs_truth: Vec<TruthRecord> = truth
        .iter()
        .filter(|r| !matches!(r, TruthRecord::Log { .. }))
        .cloned()
        .collect();
    let svc = ColdService::new(ColdPath::new(cfg.clone(), &truth))
        .with_logs(ColdPath::new(cfg, &logs_truth));
    let state = svc.state.clone();
    let logs = svc.logs.clone();
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let l = tokio::net::TcpListener::bind(&listen)
            .await
            .map_err(|e| format!("{listen}: {e}"))?;
        let addr = l.local_addr().map_err(|e| e.to_string())?;
        println!("listening {addr}");
        let incoming = tonic::transport::server::TcpIncoming::from(l);
        let shutdown = async {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        };
        tonic::transport::Server::builder()
            .add_service(svc.server())
            .serve_with_incoming_shutdown(incoming, shutdown)
            .await
            .map_err(|e| e.to_string())
    })?;
    let st = state.lock().unwrap_or_else(|p| p.into_inner());
    eprintln!(
        "plausibility-cold-grpc: {}",
        serde_json::to_string(&st.stats).unwrap_or_default()
    );
    if let Some(l) = logs {
        let l = l.lock().unwrap_or_else(|p| p.into_inner());
        if l.stats.requests > 0 {
            eprintln!(
                "plausibility-cold-grpc logs: {}",
                serde_json::to_string(&l.stats).unwrap_or_default()
            );
        }
    }
    Ok(())
}
