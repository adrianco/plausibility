use plausibility_core as pc;
use plausibility_corpus as cp;
use cp::input::{InputRecord, MetricKind};
use cp::output::{OutputRecord, Verdict as CV, Action as CA, Rung as CR, Sketch as CS};
use cp::encoding::SeriesId;

fn kind(k: MetricKind) -> pc::Kind { match k { MetricKind::Gauge => pc::Kind::Gauge, MetricKind::Counter => pc::Kind::Counter, MetricKind::Delta => pc::Kind::Delta } }
fn cfg(c: &cp::input::SeriesConfig) -> pc::SeriesConfig {
    pc::SeriesConfig { kind: kind(c.kind), min: c.min, max: c.max, max_step: c.max_step, expected_interval_ns: c.expected_interval_ns,
        stale_factor: c.stale_factor, infrequent_factor: c.infrequent_factor, lag_floor_ns: c.lag_floor_ns, lag_factor: c.lag_factor,
        future_tolerance_ns: c.future_tolerance_ns, budget: c.budget, window_ns: c.window_ns, sample_keep: c.sample_keep, warmup: c.warmup }
}
fn table(t: &cp::input::ThresholdTable) -> Result<pc::ThresholdTable, pc::ConfigError> {
    let mut b = pc::ThresholdTable::builder(t.threshold_version).max_series(t.max_series as usize).global_budget(t.global_budget)
        .cold_enabled(t.cold_enabled).default_config(cfg(&t.default));
    for (id, o) in &t.series {
        b = b.series_entry(id.0, pc::SeriesEntry { config: cfg(&t.default.with(o)), cold_flags: o.cold_flags.unwrap_or(0), cold_valid_until_ns: o.cold_valid_until_ns.unwrap_or(i64::MIN) });
    }
    b.build()
}
fn v(v: &pc::Verdict) -> CV {
    CV { confidence: v.confidence, action: match v.action { pc::Action::Pass => CA::Pass, pc::Action::Annotate => CA::Annotate, pc::Action::Dedup => CA::Dedup, pc::Action::Summarise => CA::Summarise, pc::Action::Sample => CA::Sample, pc::Action::Missing => CA::Missing },
      flags: v.flags, suppressed: v.suppressed, lag_ms: v.lag_ms, format_version: v.format_version,
      rung: match v.rung { pc::Rung::Pass => CR::Pass, pc::Rung::Dedup => CR::Dedup, pc::Rung::Summarise => CR::Summarise, pc::Rung::Sample => CR::Sample }, threshold_version: v.threshold_version }
}
fn conv(r: &pc::Record) -> OutputRecord {
    match r {
        pc::Record::Sample { sample: s, verdict } => OutputRecord::Sample { series: SeriesId(s.series), event_ns: s.event_ns, arrival_ns: s.arrival_ns, seq: s.seq, value: s.value, verdict: v(verdict) },
        pc::Record::Run(r) => OutputRecord::Run { series: SeriesId(r.series), value: r.value, count: r.count, first_ns: r.first_ns, last_ns: r.last_ns, verdict: v(&r.verdict) },
        pc::Record::Summary(s) => OutputRecord::Summary { series: SeriesId(s.series), count: s.count, sum: s.sum, min: s.min, max: s.max, last: s.last, first_ns: s.first_ns, last_ns: s.last_ns,
            sketch: CS { zero: s.sketch.zero, negative: s.sketch.negative, nonfinite: s.sketch.nonfinite, bins: s.sketch.bins().collect() }, verdict: v(&s.verdict) },
        pc::Record::Missing(m) => OutputRecord::Missing { series: SeriesId(m.series), deadline_ns: m.deadline_ns, verdict: v(&m.verdict) },
    }
}
fn run(input: &[InputRecord]) -> Vec<OutputRecord> {
    let cap = input.iter().filter_map(|r| if let InputRecord::Config(t) = r { Some(t.max_series as usize) } else { None }).max().unwrap();
    let mut f: Option<pc::Filter> = None;
    let mut out: Vec<pc::Record> = Vec::new();
    for r in input {
        match r {
            InputRecord::Config(t) => match (table(t), f.as_mut()) {
                (Ok(t), None) => f = Some(pc::Filter::with_capacity(pc::Arc::new(t), cap)),
                (Ok(t), Some(f)) => { let _ = f.publish(pc::Arc::new(t)); }
                (Err(e), None) => panic!("invalid initial {e:?}"),
                (Err(_), Some(_)) => {}
            },
            InputRecord::Sample(s) => f.as_mut().unwrap().observe(&pc::Sample { series: s.series.0, event_ns: s.event_ns, arrival_ns: s.arrival_ns, seq: s.seq, value: s.value }, &mut out),
            InputRecord::Tick { now_ns } => f.as_mut().unwrap().tick(*now_ns, &mut out),
            InputRecord::Flush => f.as_mut().unwrap().flush(&mut out),
        }
    }
    out.iter().map(conv).collect()
}

struct Rng(u64);
impl Rng { fn n(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } fn r(&mut self, k: u64) -> u64 { self.n() % k } }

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
    let mut t = cp::input::ThresholdTable { threshold_version: version, max_series: 1 + g.r(7), global_budget: if g.r(3) == 0 { 1 + g.r(20) as u32 } else { u32::MAX },
        cold_enabled: g.r(3) == 0, default: gen_cfg(g), series: Default::default() };
    for &id in ids { if g.r(3) == 0 {
        let c = gen_cfg(g);
        let mut o = cp::input::SeriesOverride::default();
        if g.r(2) == 0 { o.kind = Some(c.kind) } if g.r(2) == 0 { o.min = Some(c.min) } if g.r(2) == 0 { o.budget = Some(c.budget) }
        if g.r(2) == 0 { o.window_ns = Some(c.window_ns) } if g.r(2) == 0 { o.sample_keep = Some(c.sample_keep) } if g.r(2) == 0 { o.expected_interval_ns = Some(c.expected_interval_ns) }
        if g.r(2) == 0 { o.cold_flags = Some([2u16, 8, 256, 512, 0x30a][g.r(5) as usize]); o.cold_valid_until_ns = Some(g.r(3000) as i64 * 1_000_000) }
        t.series.insert(SeriesId(id), o);
    } }
    if g.r(40) == 0 { t.default.window_ns = 0; } // invalid (rejected if not initial)
    t
}
fn gen_stream(g: &mut Rng) -> Vec<InputRecord> {
    let ms = 1_000_000i64;
    let ids: Vec<u64> = (0..8).map(|k| if g.r(2) == 0 { k } else { g.n() }).collect();
    let mut v = Vec::new();
    let mut t0 = gen_table(g, 1, &ids); if t0.default.window_ns == 0 { t0.default.window_ns = ms; }
    v.push(InputRecord::Config(t0));
    let mut version = 1u16;
    let mut clock: i64 = g.r(1000) as i64 * ms - 500 * ms;
    let n = 20 + g.r(300);
    let vals = [0.0, 1.0, 2.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 50.5, 99.75, -1.0, 1e300, 5e-324, 3.0];
    let mut seqs = [0u64; 8];
    for _ in 0..n {
        match g.r(40) {
            0..=1 => v.push(InputRecord::Tick { now_ns: clock + g.r(2000) as i64 * ms }),
            2 => v.push(InputRecord::Flush),
            3 => { version = if g.r(5) == 0 { version } else { version + 1 }; v.push(InputRecord::Config(gen_table(g, version, &ids))); }
            4..=6 => { // burst
                let k = g.r(8) as usize; let len = 1 + g.r(60);
                for j in 0..len { clock += g.r(3) as i64 * ms; seqs[k] += 1;
                    let val = if g.r(4) == 0 { vals[g.r(vals.len() as u64) as usize] } else { (j % (1 + g.r(3))) as f64 };
                    v.push(InputRecord::Sample(cp::input::InputSample { series: SeriesId(ids[k]), event_ns: clock - g.r(5) as i64 * ms, arrival_ns: clock, seq: if g.r(3)==0 {0} else {seqs[k]}, value: val })); }
            }
            _ => {
                let k = g.r(8) as usize;
                clock += (g.r(60) as i64 - 3) * 10 * ms;
                seqs[k] += 1;
                let seq = match g.r(6) { 0 => 0, 1 => seqs[k].saturating_sub(2), _ => seqs[k] };
                let val = if g.r(2) == 0 { vals[g.r(vals.len() as u64) as usize] } else { g.r(200) as f64 * 0.5 };
                let ev = clock - (g.r(400) as i64 - 50) * ms;
                v.push(InputRecord::Sample(cp::input::InputSample { series: SeriesId(ids[k]), event_ns: ev, arrival_ns: clock, seq, value: val }));
            }
        }
    }
    v.push(InputRecord::Flush);
    v
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 || (args[1] == "gen" && args.len() < 5) {
        eprintln!("usage: difftest <input.jsonl> <lean-output.jsonl>\n       difftest gen <streams> <seed> <file>   (runs plausibility-lean; set PLAUSIBILITY_LEAN to override its path)");
        std::process::exit(2);
    }
    if args[1] == "gen" {
        let count: usize = args[2].parse().unwrap();
        let mut g = Rng(args[3].parse::<u64>().unwrap() | 1);
        let streams: Vec<Vec<InputRecord>> = (0..count).map(|_| gen_stream(&mut g)).collect();
        let path = &args[4];
        { use std::io::Write; let mut w = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
          for s in &streams { for r in s { writeln!(w, "{}", cp::io::to_line(r)).unwrap(); } writeln!(w, "{{\"kind\":\"end\"}}").unwrap(); } }
        let lean = std::process::Command::new(std::env::var("PLAUSIBILITY_LEAN").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/lean/.lake/build/bin/plausibility-lean").to_string()))
            .stdin(std::fs::File::open(path).unwrap()).output().unwrap();
        let text = String::from_utf8(lean.stdout).unwrap();
        if !lean.status.success() { eprintln!("lean failed: {}", String::from_utf8_lossy(&lean.stderr)); }
        let mut chunks: Vec<Vec<OutputRecord>> = vec![Vec::new()];
        for line in text.lines() { if line.contains("\"kind\":\"end\"") { chunks.push(Vec::new()); } else { chunks.last_mut().unwrap().push(cp::io::parse_line(line).unwrap()); } }
        let (mut ok, mut bad, mut recs) = (0, 0, 0usize);
        for (i, s) in streams.iter().enumerate() {
            let mine = run(s);
            recs += mine.len();
            match cp::compare::compare_outputs(&mine, &chunks[i]) {
                None => ok += 1,
                Some(d) => { bad += 1; if bad <= 3 { println!("stream {i}: DIVERGE at {} field {}\n rust: {:?}\n lean: {:?}\n ctx: {:#?}", d.index, d.field, d.left, d.right, d.context); } }
            }
        }
        println!("random streams: {ok} match, {bad} diverge, {recs} records");
        return;
    }
    let input: Vec<InputRecord> = cp::io::read_file(&args[1]).expect("input");
    let mut f: Option<pc::Filter> = None;
    let mut out: Vec<pc::Record> = Vec::new();
    let t0 = std::time::Instant::now();
    let mut n = 0u64;
    for r in &input {
        match r {
            InputRecord::Config(t) => { let t = pc::Arc::new(table(t).expect("valid table"));
                match f.as_mut() { None => f = Some(pc::Filter::new(t)), Some(f) => { let _ = f.publish(t); } } }
            InputRecord::Sample(s) => { n += 1; f.as_mut().unwrap().observe(&pc::Sample { series: s.series.0, event_ns: s.event_ns, arrival_ns: s.arrival_ns, seq: s.seq, value: s.value }, &mut out) }
            InputRecord::Tick { now_ns } => f.as_mut().unwrap().tick(*now_ns, &mut out),
            InputRecord::Flush => f.as_mut().unwrap().flush(&mut out),
            #[allow(unreachable_patterns)] _ => {}
        }
    }
    let el = t0.elapsed();
    let mine: Vec<OutputRecord> = out.iter().map(conv).collect();
    if args.len() > 2 {
        let lean: Vec<OutputRecord> = cp::io::read_file(&args[2]).expect("lean");
        match cp::compare::compare_outputs(&mine, &lean) {
            None => println!("MATCH {} records ({} samples, {:?})", mine.len(), n, el),
            Some(d) => { println!("DIVERGE at {} field {} (rust {} vs lean {} records)\n rust: {:?}\n lean: {:?}\n ctx: {:#?}", d.index, d.field, mine.len(), lean.len(), d.left, d.right, d.context); }
        }
    }
}
