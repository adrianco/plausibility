//! `plausibility-control`: control contracts, the control filter over a
//! simulated run, and the MCP proxy (ADR 13).

use plausibility_control::contract::{self, ControllerKind};
use plausibility_control::filter::{ControlFilter, FilterConfig};
use plausibility_control::gate::{KernelEvidence, McpGate};
use plausibility_control::import::{self, SloResponder};
use plausibility_control::nodepool;
use plausibility_control::proxy::{self, Proxy, ToolMap};
use plausibility_control::simrun;
use plausibility_corpus::{
    ControlVerdict, InputRecord, JsonlWriter, OutputRecord, TruthRecord, read_file, read_records,
};
use plausibility_memory::closed_loop::{self, LoopOptions};
use plausibility_sim::{Scenario, score};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "\
plausibility-control: the control filter (ADR 13, docs/spec/control-filter.md)

USAGE:
  plausibility-control validate CONTRACT...
        Parse and check contracts (JSON or YAML).
  plausibility-control import hpa FILE [--controller ID]
  plausibility-control import nodepool FILE [--controller ID] [--karpenter-version V]
        [--usage-nodes N] [--usage-cpu CORES] [--usage-memory BYTES] [--node-cpu CORES] [--node-memory BYTES]
        Contracts (schema version 2) from Karpenter NodePools (karpenter.sh/v1). FILE may hold several
        NodePools: one contract each, as a JSON array. Notes and overlapping NodePools go to stderr.
  plausibility-control import openslo FILE --controller ID --action NAME --target TEMPLATE
        [--kind human|automated|ai] [--version V] [--runbook NAME] [--runbook-version V] [--within S]
        Print a contract derived from a Kubernetes HorizontalPodAutoscaler or an OpenSLO SLO.
  plausibility-control run --truth truth.jsonl (--output output.jsonl | --input input.jsonl)
        --contracts DIR --out DIR
        Judge every controller action of a simulated run; write DIR/control.jsonl and
        DIR/control-score.json. With --input, run the hot and cold paths first.
  plausibility-control assess --scenarios DIR --names a,b,... [--seeds 1-5] --contracts DIR [--hot-only]
        Simulate, filter and score each scenario and seed; print JSON lines and a summary.
  plausibility-control proxy --contracts DIR --tools MAP.json [--signals FILE] [--log FILE] -- CMD [ARGS...]
        MCP proxy on stdio in front of the tool server CMD.
  plausibility-control rules --contracts DIR (--truth truth.jsonl | --scenario FILE [--seed N]) --out RULES.yml
        [--test-out TEST.yml --input input.jsonl [--rules-path PATH] [--eval S,S,...]
         [--expect NAME[:k=v,...]@S]... [--step S]]
        Write Prometheus alerting rules for the contracts' signals in the declared topology
        (absent_over_time per signal and zone, suppressed by the drain gauge; canaries; the
        filter itself; overdue and overlong drains). With --test-out, also a promtool test file
        for the run: at each eval time exactly the --expect alerts must fire.
  plausibility-control stub-tools
        A stub MCP tool server (scale_service, shift_traffic, restart_service, get_status).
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

fn cmd_validate(args: &[String]) -> Result<(), String> {
    for p in &args[1..] {
        let c = contract::load(Path::new(p))?;
        println!(
            "{p}: ok ({} {}, {} actions)",
            c.controller.id,
            c.schema_version,
            c.actions.len()
        );
    }
    Ok(())
}

fn cmd_import_nodepool(args: &[String], text: &str) -> Result<(), String> {
    let num = |k: &str| -> Result<Option<f64>, String> {
        arg(args, k)
            .map(|v| nodepool::quantity(&v).ok_or_else(|| format!("{k}: bad quantity {v:?}")))
            .transpose()
    };
    let ctx = nodepool::NodePoolContext {
        controller: arg(args, "--controller"),
        karpenter_version: arg(args, "--karpenter-version"),
        usage_nodes: num("--usage-nodes")?,
        usage_cpu: num("--usage-cpu")?,
        usage_memory: num("--usage-memory")?,
        node_cpu: num("--node-cpu")?,
        node_memory: num("--node-memory")?,
    };
    let docs = serde_yaml::Deserializer::from_str(text)
        .map(|d| serde::Deserialize::deserialize(d).map_err(|e: serde_yaml::Error| e.to_string()))
        .collect::<Result<Vec<serde_json::Value>, String>>()?;
    let pools: Vec<&serde_json::Value> = docs
        .iter()
        .filter(|d| d.get("kind").and_then(|k| k.as_str()) == Some("NodePool"))
        .collect();
    if pools.is_empty() {
        return Err("no NodePool in the file".into());
    }
    if pools.len() > 1 && ctx.controller.is_some() {
        return Err("--controller names one contract; the file holds several NodePools".into());
    }
    let mut out = Vec::new();
    for p in &pools {
        let imp = nodepool::from_nodepool(p, &ctx)?;
        for n in &imp.notes {
            eprintln!("{}: {n}", imp.contract.controller.id);
        }
        out.push(imp.contract);
    }
    for w in nodepool::nodepool_overlaps(&docs) {
        eprintln!("conflict: {w}");
    }
    let json = if out.len() == 1 {
        serde_json::to_string_pretty(&out[0])
    } else {
        serde_json::to_string_pretty(&out)
    };
    println!("{}", json.unwrap());
    Ok(())
}

fn cmd_import(args: &[String]) -> Result<(), String> {
    let kind = args.get(1).ok_or(USAGE)?;
    let file = args.get(2).ok_or(USAGE)?;
    let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    if kind == "nodepool" {
        return cmd_import_nodepool(args, &text);
    }
    let c = match kind.as_str() {
        "hpa" => import::from_hpa(
            &import::parse_doc(&text)?,
            arg(args, "--controller").as_deref(),
        )?,
        "openslo" => {
            let docs = serde_yaml::Deserializer::from_str(&text)
                .map(|d| {
                    serde::Deserialize::deserialize(d).map_err(|e: serde_yaml::Error| e.to_string())
                })
                .collect::<Result<Vec<serde_json::Value>, String>>()?;
            let kind = match arg(args, "--kind").as_deref().unwrap_or("human") {
                "human" => ControllerKind::Human,
                "automated" => ControllerKind::Automated,
                "ai" => ControllerKind::Ai,
                k => return Err(format!("bad --kind {k}")),
            };
            import::from_openslo(
                &docs,
                &SloResponder {
                    controller: need(args, "--controller")?,
                    kind,
                    version: arg(args, "--version").unwrap_or_else(|| "unversioned".into()),
                    runbook: arg(args, "--runbook").unwrap_or_else(|| "slo response".into()),
                    runbook_version: arg(args, "--runbook-version").unwrap_or_else(|| "1".into()),
                    action: need(args, "--action")?,
                    target: need(args, "--target")?,
                    within_s: arg(args, "--within")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(300.0),
                },
            )?
        }
        k => return Err(format!("unknown importer {k}")),
    };
    c.check()?;
    println!("{}", serde_json::to_string_pretty(&c).unwrap());
    Ok(())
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
    let verdicts = simrun::run(contracts, &truth, &output);
    write_jsonl(&out.join("control.jsonl"), &verdicts)?;
    let rep = score::score_control(&truth, &verdicts);
    std::fs::write(
        out.join("control-score.json"),
        serde_json::to_string_pretty(&rep).unwrap() + "\n",
    )
    .map_err(|e| e.to_string())?;
    eprintln!(
        "plausibility-control: {} verdicts; {}; flagged clean {}/{}",
        verdicts.len(),
        rep.hazards
            .iter()
            .map(|(h, v)| format!("{h} {}/{}", v.detected, v.injections))
            .collect::<Vec<_>>()
            .join(", "),
        rep.flagged_clean,
        rep.clean_verdicts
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
    let contracts = contract::load_dir(Path::new(&need(args, "--contracts")?))?;
    let hot_only = args.iter().any(|a| a == "--hot-only");
    let mut det: BTreeMap<(String, String), (u64, u64)> = BTreeMap::new();
    let mut fp: BTreeMap<String, (u64, u64, BTreeMap<String, u64>)> = BTreeMap::new();
    let mut other: BTreeMap<(String, String), (u64, u64)> = BTreeMap::new();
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
            let verdicts: Vec<ControlVerdict> = simrun::run(contracts.clone(), &truth, &output);
            let rep = score::score_control(&truth, &verdicts);
            println!("{}", serde_json::to_string(&rep).unwrap());
            for (h, v) in &rep.hazards {
                let e = det.entry((name.to_string(), h.clone())).or_default();
                e.0 += v.detected;
                e.1 += v.injections;
            }
            for (h, (a, b)) in &rep.other_paths_flagged {
                let e = other.entry((name.to_string(), h.clone())).or_default();
                e.0 += a;
                e.1 += b;
            }
            let e = fp.entry(name.to_string()).or_default();
            e.0 += rep.flagged_clean;
            e.1 += rep.clean_verdicts;
            for (k, n) in &rep.flagged_clean_by_action {
                *e.2.entry(k.clone()).or_default() += n;
            }
        }
    }
    println!(
        "\n{:<26} {:<22} {:>10}",
        "scenario", "control hazard", "detected"
    );
    let mut tot = (0, 0);
    for ((sc, h), (d, n)) in &det {
        println!("{sc:<26} {h:<22} {:>10}", format!("{d}/{n}"));
        tot.0 += d;
        tot.1 += n;
    }
    println!(
        "{:<26} {:<22} {:>10}",
        "all",
        "",
        format!("{}/{}", tot.0, tot.1)
    );
    if !other.is_empty() {
        println!(
            "\n{:<26} {:<22} {:>10}",
            "scenario", "other injection", "flagged"
        );
        for ((sc, h), (d, n)) in &other {
            println!("{sc:<26} {h:<22} {:>10}", format!("{d}/{n}"));
        }
    }
    println!("\n{:<26} {:>18}  by action", "scenario", "flagged clean");
    for (sc, (a, b, by)) in &fp {
        let by: Vec<String> = by.iter().map(|(k, n)| format!("{k} {n}")).collect();
        println!("{sc:<26} {:>18}  {}", format!("{a}/{b}"), by.join(", "));
    }
    Ok(())
}

fn cmd_proxy(args: &[String]) -> Result<(), String> {
    let sep = args
        .iter()
        .position(|a| a == "--")
        .ok_or("missing -- CMD")?;
    let (opts, cmd) = (&args[..sep], &args[sep + 1..]);
    let contracts = contract::load_dir(Path::new(&need(opts, "--contracts")?))?;
    let map: ToolMap = serde_json::from_str(
        &std::fs::read_to_string(need(opts, "--tools")?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("tool map: {e}"))?;
    let mut filter = ControlFilter::new(
        contracts,
        McpGate::new(),
        KernelEvidence::new(),
        FilterConfig::default(),
    );
    if let Some(s) = arg(opts, "--signals") {
        let text = std::fs::read_to_string(&s).map_err(|e| format!("{s}: {e}"))?;
        proxy::load_signals(&mut filter, &text)?;
    }
    let program = cmd.first().ok_or("missing tool server command")?;
    let mut upstream = Command::new(program);
    upstream.args(&cmd[1..]);
    let mut p = Proxy::new(filter, map);
    let stdin = std::io::stdin();
    p.serve(stdin.lock(), Box::new(std::io::stdout()), &mut upstream)?;
    if let Some(log) = arg(opts, "--log") {
        write_jsonl(Path::new(&log), &p.verdicts)?;
    }
    Ok(())
}

fn sim_records(sc: &Path, seed: u64) -> Result<(Vec<InputRecord>, Vec<TruthRecord>), String> {
    let sc = Scenario::load(sc)?;
    let (mut ib, mut tb) = (Vec::new(), Vec::new());
    plausibility_sim::run(&sc, seed, &mut ib, &mut tb).map_err(|e| e.to_string())?;
    let input = read_records(&ib[..])
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let truth = read_records(&tb[..])
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    Ok((input, truth))
}

fn cmd_rules(args: &[String]) -> Result<(), String> {
    use plausibility_control::rules;
    let dir = need(args, "--contracts")?;
    let contracts = contract::load_dir(Path::new(&dir))?;
    let (input, truth, source): (Option<Vec<InputRecord>>, Vec<TruthRecord>, String) =
        match (arg(args, "--truth"), arg(args, "--scenario")) {
            (Some(t), _) => (
                None,
                read_file(&t).map_err(|e| format!("truth: {e}"))?,
                format!("{dir} and the topology in {t}"),
            ),
            (None, Some(sc)) => {
                let seed: u64 = arg(args, "--seed")
                    .unwrap_or_else(|| "1".into())
                    .parse()
                    .map_err(|_| "bad --seed")?;
                let (i, t) = sim_records(Path::new(&sc), seed)?;
                (Some(i), t, format!("{dir} and the topology of {sc}"))
            }
            _ => return Err(format!("give --truth or --scenario\n\n{USAGE}")),
        };
    let set = rules::plan(&contracts, &truth);
    let out = need(args, "--out")?;
    std::fs::write(&out, rules::render(&set, &source)).map_err(|e| format!("{out}: {e}"))?;
    eprintln!(
        "plausibility-control rules: {} signal rules, {} canary rules -> {out}",
        set.signals.len(),
        set.canaries.len()
    );
    if let Some(test_out) = arg(args, "--test-out") {
        let input = match (input, arg(args, "--input")) {
            (_, Some(p)) => read_file(&p).map_err(|e| format!("input: {e}"))?,
            (Some(i), None) => i,
            (None, None) => return Err("--test-out needs --input or --scenario".into()),
        };
        let expects = args
            .iter()
            .enumerate()
            .filter(|(_, a)| *a == "--expect")
            .filter_map(|(i, _)| args.get(i + 1))
            .map(|s| rules::parse_expect(s))
            .collect::<Result<Vec<_>, _>>()?;
        let evals = arg(args, "--eval")
            .map(|s| {
                s.split(',')
                    .map(|x| x.parse::<u64>().map_err(|_| format!("bad --eval {s}")))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let step: u64 = arg(args, "--step")
            .unwrap_or_else(|| "15".into())
            .parse()
            .map_err(|_| "bad --step")?;
        let rules_path = arg(args, "--rules-path").unwrap_or_else(|| out.clone());
        let text = rules::test_file(&set, &rules_path, &input, &truth, &expects, &evals, step)?;
        std::fs::write(&test_out, text).map_err(|e| format!("{test_out}: {e}"))?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("validate") => cmd_validate(&args),
        Some("import") => cmd_import(&args),
        Some("run") => cmd_run(&args),
        Some("assess") => cmd_assess(&args),
        Some("proxy") => cmd_proxy(&args),
        Some("rules") => cmd_rules(&args),
        Some("stub-tools") => {
            let stdin = std::io::stdin();
            proxy::stub_tools(stdin.lock(), std::io::stdout());
            Ok(())
        }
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
