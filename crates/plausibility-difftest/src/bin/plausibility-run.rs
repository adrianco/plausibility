//! Run the Rust hot path over an `input.jsonl` stream and write `output.jsonl`
//! (docs/spec/formats.md), for the visualiser and the scorer.
//!
//! `plausibility-run <input.jsonl|-> [output.jsonl|-] [--capacity N]`
//!
//! The series capacity defaults to the largest `max_series` of any `config`
//! line in the input (a pre-scan; with stdin input, the first table's), capped
//! at 4M series.

use std::io::{BufRead, BufReader, BufWriter, Write};

use plausibility_corpus as cp;
use plausibility_difftest::{Runner, conv};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut capacity: Option<usize> = None;
    if let Some(k) = args.iter().position(|a| a == "--capacity") {
        capacity = args.get(k + 1).and_then(|v| v.parse().ok());
        args.drain(k..(k + 2).min(args.len()));
    }
    if args.is_empty() {
        eprintln!("usage: plausibility-run <input.jsonl|-> [output.jsonl|-] [--capacity N]");
        std::process::exit(2);
    }
    let input = args[0].clone();
    let output = args.get(1).cloned().unwrap_or_else(|| "-".into());

    let open = |p: &str| -> Box<dyn BufRead> {
        if p == "-" {
            Box::new(BufReader::new(std::io::stdin().lock()))
        } else {
            Box::new(BufReader::with_capacity(
                1 << 20,
                std::fs::File::open(p).unwrap_or_else(|e| die(&format!("{p}: {e}"))),
            ))
        }
    };
    if capacity.is_none() && input != "-" {
        let mut max = 0usize;
        for line in open(&input).lines() {
            let line = line.unwrap_or_else(|e| die(&e.to_string()));
            if line.contains("\"kind\":\"config\"")
                && let Ok(cp::input::InputRecord::Config(t)) = cp::io::parse_line(&line)
            {
                max = max.max(t.max_series as usize);
            }
        }
        capacity = Some(max);
    }
    let cap = capacity.unwrap_or(0).min(1 << 22);

    let sink: Box<dyn Write> = if output == "-" {
        Box::new(std::io::stdout().lock())
    } else {
        Box::new(std::fs::File::create(&output).unwrap_or_else(|e| die(&format!("{output}: {e}"))))
    };
    let mut w = cp::io::JsonlWriter::new(BufWriter::with_capacity(1 << 20, sink));
    let mut runner = Runner::new(cap);
    let t0 = std::time::Instant::now();
    for (n, line) in open(&input).lines().enumerate() {
        let line = line.unwrap_or_else(|e| die(&e.to_string()));
        if line.trim().is_empty() {
            continue;
        }
        let rec: cp::input::InputRecord =
            cp::io::parse_line(&line).unwrap_or_else(|e| die(&format!("line {}: {e}", n + 1)));
        runner
            .step(&rec)
            .unwrap_or_else(|e| die(&format!("line {}: {e}", n + 1)));
        for r in runner.out.drain(..) {
            w.write(&conv(&r)).unwrap_or_else(|e| die(&e.to_string()));
        }
    }
    w.flush().unwrap_or_else(|e| die(&e.to_string()));
    if let Some(f) = runner.filter() {
        let s = f.stats();
        eprintln!(
            "plausibility-run: {} samples, {} records, {:.2}s; {} series, {} over cap, {} tables rejected",
            runner.samples,
            w.lines(),
            t0.elapsed().as_secs_f64(),
            s.series_count,
            s.overflow_series,
            s.rejected_tables
        );
    }
}

fn die(msg: &str) -> ! {
    eprintln!("plausibility-run: {msg}");
    std::process::exit(1)
}
