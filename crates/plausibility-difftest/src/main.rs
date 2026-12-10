use cp::encoding::SeriesId;
use cp::input::{InputRecord, MetricKind};
use cp::output::OutputRecord;
use plausibility_corpus as cp;
use plausibility_difftest::{Runner, conv, run};

struct Rng(u64);
impl Rng {
    fn n(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn r(&mut self, k: u64) -> u64 {
        self.n() % k
    }
}

fn gen_cfg(g: &mut Rng) -> cp::input::SeriesConfig {
    let ms = 1_000_000i64;
    cp::input::SeriesConfig {
        kind: [MetricKind::Gauge, MetricKind::Counter, MetricKind::Delta][g.r(3) as usize],
        min: [f64::NEG_INFINITY, 0.0, -5.0][g.r(3) as usize],
        max: [f64::INFINITY, 100.0, 1e6][g.r(3) as usize],
        max_step: [f64::INFINITY, 30.0, 0.5][g.r(3) as usize],
        expected_interval_ns: (1 + g.r(300) as i64) * ms,
        stale_factor: g.r(5) as u32,
        infrequent_factor: g.r(4) as u32,
        lag_floor_ns: g.r(100) as i64 * ms,
        lag_factor: g.r(5) as u32,
        future_tolerance_ns: g.r(50) as i64 * ms,
        budget: 1 + g.r(4) as u32,
        window_ns: (1 + g.r(400) as i64) * ms,
        sample_keep: 1 + g.r(5) as u32,
        warmup: g.r(5) as u32,
    }
}
fn gen_table(g: &mut Rng, version: u16, ids: &[u64]) -> cp::input::ThresholdTable {
    let mut t = cp::input::ThresholdTable {
        threshold_version: version,
        max_series: 1 + g.r(7),
        global_budget: if g.r(3) == 0 {
            1 + g.r(20) as u32
        } else {
            u32::MAX
        },
        cold_enabled: g.r(3) == 0,
        default: gen_cfg(g),
        series: Default::default(),
        classes: Default::default(),
    };
    for class in 0..4u32 {
        if g.r(3) == 0 {
            let c = gen_cfg(g);
            let mut o = cp::input::SeriesOverride::default();
            if g.r(2) == 0 {
                o.kind = Some(c.kind)
            }
            if g.r(2) == 0 {
                o.max = Some(c.max)
            }
            if g.r(2) == 0 {
                o.budget = Some(c.budget)
            }
            if g.r(2) == 0 {
                o.expected_interval_ns = Some(c.expected_interval_ns)
            }
            if g.r(2) == 0 {
                o.window_ns = Some(c.window_ns)
            }
            t.classes.insert(cp::input::ClassId(class), o);
        }
    }
    for &id in ids {
        if g.r(3) == 0 {
            let c = gen_cfg(g);
            let mut o = cp::input::SeriesOverride::default();
            if g.r(2) == 0 {
                o.kind = Some(c.kind)
            }
            if g.r(2) == 0 {
                o.min = Some(c.min)
            }
            if g.r(2) == 0 {
                o.budget = Some(c.budget)
            }
            if g.r(2) == 0 {
                o.window_ns = Some(c.window_ns)
            }
            if g.r(2) == 0 {
                o.sample_keep = Some(c.sample_keep)
            }
            if g.r(2) == 0 {
                o.expected_interval_ns = Some(c.expected_interval_ns)
            }
            if g.r(2) == 0 {
                o.cold_flags = Some([2u16, 8, 256, 512, 0x30a][g.r(5) as usize]);
                o.cold_valid_until_ns = Some(g.r(3000) as i64 * 1_000_000)
            }
            t.series.insert(SeriesId(id), o);
        }
    }
    if g.r(40) == 0 {
        t.default.window_ns = 0;
    } // invalid (rejected if not initial)
    t
}
fn gen_stream(g: &mut Rng) -> Vec<InputRecord> {
    let ms = 1_000_000i64;
    let ids: Vec<u64> = (0..8)
        .map(|k| if g.r(2) == 0 { k } else { g.n() })
        .collect();
    let mut v = Vec::new();
    let mut t0 = gen_table(g, 1, &ids);
    if t0.default.window_ns == 0 {
        t0.default.window_ns = ms;
    }
    v.push(InputRecord::Config(t0));
    let mut version = 1u16;
    let mut clock: i64 = g.r(1000) as i64 * ms - 500 * ms;
    let n = 20 + g.r(300);
    let vals = [
        0.0,
        1.0,
        2.0,
        -0.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        50.5,
        99.75,
        -1.0,
        1e300,
        5e-324,
        3.0,
    ];
    let mut seqs = [0u64; 8];
    // Counter epochs (revision 6): 0 = this series does not declare one.
    let mut epochs: [i64; 8] = core::array::from_fn(|_| {
        if g.r(2) == 0 {
            0
        } else {
            1 + g.r(1000) as i64 * ms
        }
    });
    let classes: [u32; 8] = core::array::from_fn(|_| g.r(5) as u32);
    for _ in 0..n {
        let r = g.r(44);
        if r >= 40 {
            let k = g.r(8) as usize;
            if r == 40 {
                v.push(InputRecord::Retire {
                    series: SeriesId(ids[k]),
                });
            } else if r == 41 && epochs[k] != 0 {
                epochs[k] += 1 + g.r(1000) as i64 * ms;
                seqs[k] = 0;
            } // restart
            continue;
        }
        let start_of = |g: &mut Rng, k: usize| -> i64 {
            if epochs[k] == 0 {
                0
            } else if g.r(15) == 0 {
                epochs[k] - 1
            } else {
                epochs[k]
            }
        };
        match r {
            0..=1 => v.push(InputRecord::Tick {
                now_ns: clock + g.r(2000) as i64 * ms,
            }),
            2 => v.push(InputRecord::Flush),
            3 => {
                version = if g.r(5) == 0 { version } else { version + 1 };
                v.push(InputRecord::Config(gen_table(g, version, &ids)));
            }
            4..=6 => {
                // burst
                let k = g.r(8) as usize;
                let len = 1 + g.r(60);
                for j in 0..len {
                    clock += g.r(3) as i64 * ms;
                    seqs[k] += 1;
                    let val = if g.r(4) == 0 {
                        vals[g.r(vals.len() as u64) as usize]
                    } else {
                        (j % (1 + g.r(3))) as f64
                    };
                    let start_ns = start_of(g, k);
                    v.push(InputRecord::Sample(cp::input::InputSample {
                        series: SeriesId(ids[k]),
                        event_ns: clock - g.r(5) as i64 * ms,
                        arrival_ns: clock,
                        seq: if g.r(3) == 0 { 0 } else { seqs[k] },
                        value: val,
                        start_ns,
                        class: classes[k],
                    }));
                }
            }
            _ => {
                let k = g.r(8) as usize;
                clock += (g.r(60) as i64 - 3) * 10 * ms;
                seqs[k] += 1;
                let seq = match g.r(6) {
                    0 => 0,
                    1 => seqs[k].saturating_sub(2),
                    _ => seqs[k],
                };
                let val = if g.r(2) == 0 {
                    vals[g.r(vals.len() as u64) as usize]
                } else {
                    g.r(200) as f64 * 0.5
                };
                let ev = clock - (g.r(400) as i64 - 50) * ms;
                let start_ns = start_of(g, k);
                let class = if g.r(10) == 0 {
                    g.r(5) as u32
                } else {
                    classes[k]
                };
                v.push(InputRecord::Sample(cp::input::InputSample {
                    series: SeriesId(ids[k]),
                    event_ns: ev,
                    arrival_ns: clock,
                    seq,
                    value: val,
                    start_ns,
                    class,
                }));
            }
        }
    }
    v.push(InputRecord::Flush);
    v
}

fn lean_path() -> String {
    std::env::var("PLAUSIBILITY_LEAN").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../spec/lean/.lake/build/bin/plausibility-lean"
        )
        .to_string()
    })
}

fn write_streams(path: &std::path::Path, streams: &[Vec<InputRecord>]) {
    use std::io::Write;
    let mut w = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    for s in streams {
        for r in s {
            writeln!(w, "{}", cp::io::to_line(r)).unwrap();
        }
        writeln!(w, "{{\"kind\":\"end\"}}").unwrap();
    }
}

/// Run the Lean binary in batch mode on `path`; one output vector per stream.
fn run_lean(path: &std::path::Path, n: usize) -> Result<Vec<Vec<OutputRecord>>, String> {
    run_batch(&lean_path(), path, n)
}

/// Run a batch-mode implementation (Lean model or `plausibility-run-go`) on a file of streams
/// separated by `{"kind":"end"}` and split its output per stream.
fn run_batch(
    bin: &str,
    path: &std::path::Path,
    n: usize,
) -> Result<Vec<Vec<OutputRecord>>, String> {
    let out = std::process::Command::new(bin)
        .stdin(std::fs::File::open(path).unwrap())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string());
    }
    let text = String::from_utf8(out.stdout).map_err(|e| e.to_string())?;
    let mut chunks: Vec<Vec<OutputRecord>> = vec![Vec::new()];
    for line in text.lines() {
        if line.contains("\"kind\":\"end\"") {
            chunks.push(Vec::new());
        } else {
            chunks
                .last_mut()
                .unwrap()
                .push(cp::io::parse_line(line).map_err(|e| format!("{e:?}"))?);
        }
    }
    chunks.truncate(n);
    if chunks.len() != n {
        return Err(format!(
            "{bin} returned {} streams, expected {n}",
            chunks.len()
        ));
    }
    Ok(chunks)
}

fn run_safe(s: &[InputRecord]) -> Option<Vec<OutputRecord>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(s))).ok()
}

/// Does Rust diverge from Lean (or panic) on this single stream?
fn diverges(s: &[InputRecord], tmp: &std::path::Path) -> bool {
    write_streams(tmp, std::slice::from_ref(&s.to_vec()));
    let lean = match run_lean(tmp, 1) {
        Ok(l) => l,
        Err(_) => return false,
    };
    match run_safe(s) {
        None => true,
        Some(mine) => cp::compare::compare_outputs(&mine, &lean[0]).is_some(),
    }
}

/// Greedy delta minimisation: drop chunks of events (halving), then single events, while the
/// divergence persists. The first record (initial table) is always kept.
fn minimise(mut s: Vec<InputRecord>, tmp: &std::path::Path) -> Vec<InputRecord> {
    let mut size = (s.len() / 2).max(1);
    loop {
        let mut i = 1;
        let mut changed = false;
        while i < s.len() {
            let j = (i + size).min(s.len());
            let mut c = s.clone();
            c.drain(i..j);
            if diverges(&c, tmp) {
                s = c;
                changed = true;
            } else {
                i = j;
            }
        }
        if size == 1 && !changed {
            break;
        }
        if !changed {
            size = (size / 2).max(1);
        }
    }
    s
}

/// `campaign <streams> <chunk> <seed> <jobs> <tmpdir>`: generate and compare many streams in
/// parallel chunks (one Lean process per chunk), deleting temporary files, and summarise.
fn campaign(args: &[String]) {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    let total: usize = args[2].parse().unwrap();
    let chunk: usize = args[3].parse().unwrap();
    let seed: u64 = args[4].parse().unwrap();
    let jobs: usize = args[5].parse().unwrap();
    let dir = std::path::PathBuf::from(&args[6]);
    std::fs::create_dir_all(&dir).unwrap();
    let nchunks = total.div_ceil(chunk);
    let next = Arc::new(AtomicUsize::new(0));
    let stats = Arc::new(Mutex::new((
        0usize,
        0usize,
        0usize,
        0usize,
        Vec::<String>::new(),
        0usize,
        0usize,
    ))); // ok, bad, records, chunks done, examples, go diverge, go streams
    let t0 = std::time::Instant::now();
    let mut hs = Vec::new();
    for _ in 0..jobs {
        let (next, stats, dir) = (next.clone(), stats.clone(), dir.clone());
        hs.push(std::thread::spawn(move || loop {
            let c = next.fetch_add(1, Ordering::SeqCst);
            if c >= nchunks { break; }
            let n = chunk.min(total - c * chunk);
            let cseed = seed.wrapping_add(2 * c as u64) | 1;
            let mut g = Rng(cseed);
            let streams: Vec<Vec<InputRecord>> = (0..n).map(|_| gen_stream(&mut g)).collect();
            let path = dir.join(format!("chunk-{c}.jsonl"));
            write_streams(&path, &streams);
            let lean = run_lean(&path, n);
            // Optional third implementation: the Go port, compared against Lean stream by stream.
            let go = std::env::var("PLAUSIBILITY_GO").ok().map(|b| run_batch(&b, &path, n));
            let _ = std::fs::remove_file(&path);
            let (mut ok, mut bad, mut recs, mut ex) = (0, 0, 0, Vec::new());
            let mut go_bad = 0usize;
            if let (Some(go), Ok(lean)) = (&go, &lean) {
                match go {
                    Err(e) => { go_bad += n; ex.push(format!("chunk {c} (seed {cseed}): go error: {e}")); }
                    Ok(go) => for (i, (g, l)) in go.iter().zip(lean.iter()).enumerate() {
                        if let Some(d) = cp::compare::compare_outputs(g, l) {
                            go_bad += 1;
                            if ex.len() < 2 {
                                ex.push(format!("chunk {c} (seed {cseed}) stream {i}: go diverges from lean at record {} field {}\n  go: {:?}\n  lean: {:?}", d.index, d.field, d.left, d.right));
                            }
                        }
                    },
                }
            }
            match lean {
                Err(e) => { bad += n; ex.push(format!("chunk {c} (seed {cseed}): lean error: {e}")); }
                Ok(lean) => for (i, s) in streams.iter().enumerate() {
                    match run_safe(s) {
                        None => { bad += 1; if ex.len() < 2 { ex.push(format!("chunk {c} (seed {cseed}) stream {i}: rust panicked")); } }
                        Some(mine) => { recs += mine.len();
                            match cp::compare::compare_outputs(&mine, &lean[i]) {
                                None => ok += 1,
                                Some(d) => { bad += 1;
                                    if ex.len() < 2 {
                                        let tmp = dir.join(format!("min-{c}-{i}.jsonl"));
                                        let m = minimise(s.clone(), &tmp);
                                        let _ = std::fs::remove_file(&tmp);
                                        let lines: Vec<String> = m.iter().map(cp::io::to_line).collect();
                                        ex.push(format!("chunk {c} (seed {cseed}) stream {i}: diverge at record {} field {}\n  rust: {:?}\n  lean: {:?}\n  minimised input ({} lines):\n{}",
                                            d.index, d.field, d.left, d.right, lines.len(), lines.join("\n")));
                                    }
                                }
                            }
                        }
                    }
                },
            }
            let mut st = stats.lock().unwrap();
            st.0 += ok; st.1 += bad; st.2 += recs; st.3 += 1; st.4.extend(ex);
            st.5 += go_bad; st.6 += if go.is_some() { n } else { 0 };
            if st.3 % 100 == 0 || st.3 == nchunks {
                eprintln!("[{:>7.1}s] {}/{} chunks, {} streams, {} diverge, {} records, go: {} streams, {} diverge", t0.elapsed().as_secs_f64(), st.3, nchunks, st.0 + st.1, st.1, st.2, st.6, st.5);
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }
    let st = stats.lock().unwrap();
    for e in st.4.iter().take(10) {
        println!("{e}");
    }
    println!(
        "campaign: {} streams, {} match, {} diverge, {} records, {:.1}s wall, {} jobs, seed {}",
        st.0 + st.1,
        st.0,
        st.1,
        st.2,
        t0.elapsed().as_secs_f64(),
        jobs,
        seed
    );
    if st.6 > 0 {
        println!("campaign go vs lean: {} streams, {} diverge", st.6, st.5);
    }
    if st.1 > 0 || st.5 > 0 {
        std::process::exit(1);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 7 && args[1] == "campaign" {
        campaign(&args);
        return;
    }
    if args.len() < 3 || (args[1] == "gen" && args.len() < 5) {
        eprintln!(
            "usage: difftest <input.jsonl> <lean-output.jsonl>\n       difftest gen <streams> <seed> <file>   (runs plausibility-lean; set PLAUSIBILITY_LEAN to override its path)\n       difftest campaign <streams> <chunk> <seed> <jobs> <tmpdir>"
        );
        std::process::exit(2);
    }
    if args[1] == "gen" {
        let count: usize = args[2].parse().unwrap();
        let mut g = Rng(args[3].parse::<u64>().unwrap() | 1);
        let streams: Vec<Vec<InputRecord>> = (0..count).map(|_| gen_stream(&mut g)).collect();
        let path = &args[4];
        {
            use std::io::Write;
            let mut w = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
            for s in &streams {
                for r in s {
                    writeln!(w, "{}", cp::io::to_line(r)).unwrap();
                }
                writeln!(w, "{{\"kind\":\"end\"}}").unwrap();
            }
        }
        let lean =
            std::process::Command::new(std::env::var("PLAUSIBILITY_LEAN").unwrap_or_else(|_| {
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../spec/lean/.lake/build/bin/plausibility-lean"
                )
                .to_string()
            }))
            .stdin(std::fs::File::open(path).unwrap())
            .output()
            .unwrap();
        let text = String::from_utf8(lean.stdout).unwrap();
        if !lean.status.success() {
            eprintln!("lean failed: {}", String::from_utf8_lossy(&lean.stderr));
        }
        let mut chunks: Vec<Vec<OutputRecord>> = vec![Vec::new()];
        for line in text.lines() {
            if line.contains("\"kind\":\"end\"") {
                chunks.push(Vec::new());
            } else {
                chunks
                    .last_mut()
                    .unwrap()
                    .push(cp::io::parse_line(line).unwrap());
            }
        }
        let (mut ok, mut bad, mut recs) = (0, 0, 0usize);
        for (i, s) in streams.iter().enumerate() {
            let mine = run(s);
            recs += mine.len();
            match cp::compare::compare_outputs(&mine, &chunks[i]) {
                None => ok += 1,
                Some(d) => {
                    bad += 1;
                    if bad <= 3 {
                        println!(
                            "stream {i}: DIVERGE at {} field {}\n rust: {:?}\n lean: {:?}\n ctx: {:#?}",
                            d.index, d.field, d.left, d.right, d.context
                        );
                    }
                }
            }
        }
        println!("random streams: {ok} match, {bad} diverge, {recs} records");
        return;
    }
    let input: Vec<InputRecord> = cp::io::read_file(&args[1]).expect("input");
    let t0 = std::time::Instant::now();
    let mut runner = Runner::new(plausibility_difftest::capacity_for(&input));
    for r in &input {
        runner.step(r).expect("valid stream");
    }
    let el = t0.elapsed();
    let n = runner.samples;
    let mine: Vec<OutputRecord> = runner.out.iter().map(conv).collect();
    if args.len() > 2 {
        let lean: Vec<OutputRecord> = cp::io::read_file(&args[2]).expect("lean");
        match cp::compare::compare_outputs(&mine, &lean) {
            None => println!("MATCH {} records ({} samples, {:?})", mine.len(), n, el),
            Some(d) => {
                println!(
                    "DIVERGE at {} field {} (rust {} vs lean {} records)\n rust: {:?}\n lean: {:?}\n ctx: {:#?}",
                    d.index,
                    d.field,
                    mine.len(),
                    lean.len(),
                    d.left,
                    d.right,
                    d.context
                );
            }
        }
    }
}
