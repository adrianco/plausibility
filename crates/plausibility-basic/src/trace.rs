//! Run a case through the production loop and record what it did.
//!
//! One step is one second of stream time: the tick, the samples arriving in
//! that second, the records the loop emitted, any threshold table the cold
//! path published, and a snapshot of the hot and cold state afterwards.
//! Snapshots are flattened to leaves (`a.b.0.c` paths, numbers indexing
//! arrays, empty containers kept as leaves). The trace lists every path
//! once in `keys`; each step stores `set` (`[key, value, key, value, ...]`)
//! and `del` (`[key, ...]`) against the previous step, starting from empty.
//! Times in snapshots are seconds (`_s`, millisecond precision).

use crate::cases::Case;
use crate::model::{SEC, series};
use plausibility_corpus::output::flags;
use plausibility_corpus::{InputRecord, OutputRecord};
use plausibility_memory::closed_loop::LoopSink;
use plausibility_memory::{ClosedLoop, LoopOptions};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};

pub const FORMAT: u32 = 1;

const NAMES: [(u16, &str); 12] = [
    (flags::MISSING, "missing"),
    (flags::ZEROED, "zeroed"),
    (flags::OVERFLOW, "overflow"),
    (flags::CORRUPT, "corrupt"),
    (flags::OUT_OF_ORDER, "out_of_order"),
    (flags::TOO_RAPID, "too_rapid"),
    (flags::INFREQUENT, "infrequent"),
    (flags::DELAYED, "delayed"),
    (flags::COORDINATION, "coordination"),
    (flags::DEGRADATION, "degradation"),
    (flags::UNCHECKED, "unchecked"),
    (flags::SUMMARISED, "summarised"),
];

/// Bits only the cold path sets.
const COLD_ONLY: u16 = flags::ZEROED | flags::COORDINATION | flags::DEGRADATION;

pub fn flag_names(f: u16) -> Vec<&'static str> {
    NAMES
        .iter()
        .filter(|(b, _)| f & b != 0)
        .map(|(_, n)| *n)
        .collect()
}

/// Seconds after a fault ends during which its flags still count as
/// detections, not false positives: the cold path holds a flag for up to
/// 8 intervals and a published table is valid for 10 s.
pub const GRACE_S: i64 = 30;

/// Round a float for display: 6 significant digits keeps the traces small
/// and stable against last-bit differences in platform maths.
fn round(x: f64) -> Value {
    if !x.is_finite() {
        return json!(x.to_string());
    }
    if x == 0.0 {
        return json!(0.0);
    }
    let d = 6 - 1 - x.abs().log10().floor() as i32;
    let r = if d >= 0 {
        let p = 10f64.powi(d.min(15));
        (x * p).round() / p
    } else {
        let p = 10f64.powi(-d);
        (x / p).round() * p
    };
    json!(r)
}

fn tidy(v: Value) -> Value {
    match v {
        Value::Number(n) if n.is_f64() => round(n.as_f64().unwrap_or(0.0)),
        Value::Array(a) => Value::Array(a.into_iter().map(tidy).collect()),
        Value::Object(o) => Value::Object(
            o.into_iter()
                .map(|(k, v)| match k.strip_suffix("_ns") {
                    Some(base) => (format!("{base}_s"), secs(&v)),
                    None => (k, tidy(v)),
                })
                .collect(),
        ),
        v => v,
    }
}

/// Nanoseconds to seconds at millisecond precision (arrays element-wise).
fn secs(v: &Value) -> Value {
    match v {
        Value::Number(n) => match n.as_i64() {
            Some(t) => json!(t.div_euclid(1_000_000) as f64 / 1000.0),
            None => tidy(v.clone()),
        },
        Value::Array(a) => Value::Array(a.iter().map(secs).collect()),
        v => tidy(v.clone()),
    }
}

/// Leaves of `v` as `(path, value)`; empty containers are leaves.
pub fn flatten(v: &Value, prefix: &str, out: &mut Vec<(String, Value)>) {
    let join = |k: &str| {
        if prefix.is_empty() {
            k.to_string()
        } else {
            format!("{prefix}.{k}")
        }
    };
    match v {
        Value::Object(o) if !o.is_empty() => {
            for (k, x) in o {
                flatten(x, &join(k), out);
            }
        }
        Value::Array(a) if !a.is_empty() => {
            for (i, x) in a.iter().enumerate() {
                flatten(x, &join(&i.to_string()), out);
            }
        }
        _ => out.push((prefix.to_string(), v.clone())),
    }
}

/// Rebuild a nested value from leaves (what the page does).
pub fn unflatten(leaves: &BTreeMap<String, Value>) -> Value {
    fn put(cur: &mut Value, segs: &[&str], v: &Value) {
        let (k, rest) = (segs[0], &segs[1..]);
        let is_idx = k.parse::<usize>().is_ok();
        if cur.is_null() || (cur.as_array().is_some_and(|a| a.is_empty()) && !is_idx) {
            *cur = if is_idx { json!([]) } else { json!({}) };
        }
        if cur.as_object().is_some_and(|o| o.is_empty()) && is_idx {
            *cur = json!([]);
        }
        let slot = if let Some(a) = cur.as_array_mut() {
            let i: usize = k.parse().expect("index");
            if a.len() <= i {
                a.resize(i + 1, Value::Null);
            }
            &mut a[i]
        } else {
            cur.as_object_mut()
                .expect("object")
                .entry(k.to_string())
                .or_insert(Value::Null)
        };
        if rest.is_empty() {
            *slot = v.clone();
        } else {
            put(slot, rest, v);
        }
    }
    let mut root = Value::Null;
    for (p, v) in leaves {
        let segs: Vec<&str> = p.split('.').collect();
        put(&mut root, &segs, v);
    }
    root
}

fn opt_ns(t: i64) -> Value {
    if t == i64::MIN || t == i64::MAX {
        Value::Null
    } else {
        json!(t)
    }
}

fn snapshot(lp: &mut ClosedLoop) -> Value {
    let hot = match lp.filter() {
        Some(f) => {
            let st = f.stats();
            let series: Vec<Value> = f
                .inspect()
                .into_iter()
                .map(|s| {
                    json!({
                        "id": s.id.to_string(), "count": s.count,
                        "last_event_ns": s.last_event_ns, "last_arrival_ns": s.last_arrival_ns,
                        "last_seq": s.last_seq, "last_value": s.last_value,
                        "interval_ewma_ns": s.interval_ewma_ns, "lag_ewma_ns": s.lag_ewma_ns,
                        "deadline_ns": opt_ns(s.deadline_ns), "missing_reported": s.missing_reported,
                        "window_start_ns": opt_ns(s.window_start_ns), "window_count": s.window_count,
                        "prev_window_count": s.prev_window_count, "rung": s.rung.name(),
                        "pending": s.pending, "held_suppressed": s.held_suppressed,
                    })
                })
                .collect();
            json!({
                "threshold_version": f.table().version(),
                "stats": {"now_ns": opt_ns(st.now_ns), "series_count": st.series_count,
                          "armed_timers": st.armed_timers, "global_window_count": st.global_window_count,
                          "rejected_tables": st.rejected_tables},
                "series": series,
            })
        }
        None => Value::Null,
    };
    let cold = serde_json::to_value(lp.cold.inspect()).expect("cold view");
    tidy(json!({"hot": hot, "cold": cold, "next_boundary_ns": lp.next_boundary()}))
}

#[derive(Default)]
struct Collect {
    out: Vec<OutputRecord>,
    tables: Vec<plausibility_corpus::ThresholdTable>,
}

impl LoopSink for Collect {
    fn output(&mut self, r: &OutputRecord) {
        self.out.push(r.clone());
    }
    fn input(&mut self, r: &InputRecord) {
        if let InputRecord::Config(t) = r {
            self.tables.push(t.clone());
        }
    }
}

fn record_time(r: &OutputRecord) -> i64 {
    match r {
        OutputRecord::Sample { arrival_ns, .. } => *arrival_ns,
        OutputRecord::Run { last_ns, .. } | OutputRecord::Summary { last_ns, .. } => *last_ns,
        OutputRecord::Missing { deadline_ns, .. } => *deadline_ns,
    }
}

fn s3(t: i64) -> Value {
    json!(t.div_euclid(1_000_000) as f64 / 1000.0)
}

/// Inputs, compactly: samples as `{s, e, a, q, v}` (series, event and
/// arrival seconds, sequence, value); ticks and the rest by kind.
fn input_json(r: &InputRecord) -> Value {
    match r {
        InputRecord::Sample(s) => json!({"s": s.series.0, "e": s3(s.event_ns),
            "a": s3(s.arrival_ns), "q": s.seq, "v": round(s.value)}),
        InputRecord::Tick { now_ns } => json!({"tick": s3(*now_ns)}),
        InputRecord::Config(t) => json!({"config": t.threshold_version}),
        InputRecord::Retire { series } => json!({"retire": series.0}),
        InputRecord::Flush => json!({"flush": true}),
    }
}

/// Which path set each hazard bit of a record: cold if the cold path's
/// latest table for the series carries it, else hot.
fn paths(f: u16, cold: u16) -> Map<String, Value> {
    let mut m = Map::new();
    for (b, n) in NAMES.iter().take(10) {
        if f & b != 0 {
            let p = if b & COLD_ONLY != 0 || cold & b != 0 {
                "cold"
            } else {
                "hot"
            };
            m.insert((*n).into(), json!(p));
        }
    }
    m
}

/// Outputs, compactly: kind, series, time (s), value, confidence, action,
/// flags with the path that set each, and the rest of the verdict only when
/// not the default.
fn output_json(r: &OutputRecord, cold: u16) -> Value {
    let vd = r.verdict();
    let (kind, value, count) = match r {
        OutputRecord::Sample { value, .. } => ("sample", round(*value), None),
        OutputRecord::Run { value, count, .. } => ("run", round(*value), Some(*count)),
        OutputRecord::Summary { last, count, .. } => ("summary", round(*last), Some(*count)),
        OutputRecord::Missing { .. } => ("missing", Value::Null, None),
    };
    let mut v = json!({"k": kind, "s": r.series().0, "t": s3(record_time(r)), "v": value,
                       "c": vd.confidence, "act": vd.action, "tv": vd.threshold_version});
    let f = vd.flags;
    if f != 0 {
        v["f"] = json!(flag_names(f));
        v["p"] = Value::Object(paths(f, cold));
    }
    if let Some(n) = count {
        v["n"] = json!(n);
    }
    if vd.suppressed != 0 {
        v["sup"] = json!(vd.suppressed);
    }
    if vd.rung != plausibility_corpus::output::Rung::Pass {
        v["rung"] = json!(vd.rung);
    }
    v["lag"] = json!(vd.lag_ms);
    v
}

/// A finding about one flag on one series.
#[derive(Default, Clone)]
struct Seen {
    first_ns: i64,
    last_ns: i64,
    records: u64,
    path: &'static str,
}

/// Run `case` and return its trace.
pub fn run(case: &Case) -> Value {
    run_with_records(case).0
}

/// Run `case`; return its trace and every output record in order.
pub fn run_with_records(case: &Case) -> (Value, Vec<OutputRecord>) {
    let mut lp = ClosedLoop::new(&case.truth, 64, LoopOptions::default());
    let mut sink = Collect::default();
    let mut steps = Vec::new();
    let mut prev: BTreeMap<String, Value> = BTreeMap::new();
    let mut keys: Vec<String> = Vec::new();
    let mut key_of: HashMap<String, usize> = HashMap::new();
    let mut cold_flags: HashMap<u64, u16> = HashMap::new();
    let mut seen: BTreeMap<(&'static str, u64), Seen> = BTreeMap::new();
    let mut all_out: Vec<OutputRecord> = Vec::new();
    // Group the input into seconds: a step starts at each tick.
    let mut groups: Vec<Vec<&InputRecord>> = vec![Vec::new()];
    for r in &case.input {
        if matches!(r, InputRecord::Tick { .. }) && !groups.last().unwrap().is_empty() {
            let started = groups
                .last()
                .unwrap()
                .iter()
                .any(|x| matches!(x, InputRecord::Tick { .. }));
            if started {
                groups.push(Vec::new());
            }
        }
        groups.last_mut().unwrap().push(r);
    }
    let n = groups.len();
    for (i, g) in groups.iter().enumerate() {
        let t = g
            .iter()
            .find_map(|r| match r {
                InputRecord::Tick { now_ns } => Some(*now_ns),
                _ => None,
            })
            .unwrap_or(0);
        let boundary_before = lp.next_boundary();
        for r in g {
            lp.step(r, &mut sink).expect("valid stream");
        }
        if i + 1 == n {
            lp.finish();
        }
        let mut tables = Vec::new();
        for tb in sink.tables.drain(..) {
            let mut cf = Map::new();
            for (sid, o) in &tb.series {
                let f = o.cold_flags.unwrap_or(0);
                cold_flags.insert(sid.0, f);
                if f != 0 {
                    cf.insert(sid.0.to_string(), json!(flag_names(f)));
                }
            }
            tables.push(json!({"threshold_version": tb.threshold_version, "cold_flags": cf}));
        }
        let mut outputs = Vec::new();
        for r in sink.out.drain(..) {
            let sid = r.series().0;
            let cf = cold_flags.get(&sid).copied().unwrap_or(0);
            let f = r.verdict().flags;
            for (b, name) in NAMES.iter().take(10) {
                if f & b != 0 {
                    let p = if b & COLD_ONLY != 0 || cf & b != 0 {
                        "cold"
                    } else {
                        "hot"
                    };
                    let tt = record_time(&r);
                    let e = seen.entry((name, sid)).or_insert(Seen {
                        first_ns: tt,
                        last_ns: tt,
                        records: 0,
                        path: p,
                    });
                    e.last_ns = e.last_ns.max(tt);
                    e.records += 1;
                }
            }
            outputs.push(output_json(&r, cf));
            all_out.push(r);
        }
        let mut leaves = Vec::new();
        flatten(&snapshot(&mut lp), "", &mut leaves);
        let now: BTreeMap<String, Value> = leaves.into_iter().collect();
        let mut set = Vec::new();
        for (p, v) in &now {
            if prev.get(p) != Some(v) {
                let k = *key_of.entry(p.clone()).or_insert_with(|| {
                    keys.push(p.clone());
                    keys.len() - 1
                });
                set.push(json!(k));
                set.push(v.clone());
            }
        }
        let del: Vec<Value> = prev
            .keys()
            .filter(|p| !now.contains_key(*p))
            .map(|p| json!(key_of[p]))
            .collect();
        prev = now;
        let mut step = json!({
            "t": s3(t),
            "in": g.iter().map(|r| input_json(r)).collect::<Vec<_>>(),
            "out": outputs,
            "set": set,
        });
        if !del.is_empty() {
            step["del"] = json!(del);
        }
        if !tables.is_empty() {
            step["tables"] = json!(tables);
        }
        if boundary_before.is_some_and(|b| lp.next_boundary() != Some(b)) {
            step["batch"] = json!(true);
        }
        steps.push(step);
    }
    let outcome = outcome(case, &seen);
    let with_rel = case.truth.iter().any(|r| {
        matches!(r, plausibility_corpus::TruthRecord::Series { series, .. } if series.0 == crate::model::RELABELLED)
    });
    let trace = json!({
        "format": FORMAT,
        "case": case.meta,
        "series": series(with_rel),
        "edges": crate::model::EDGES.iter().map(|(f, t, r)| json!({"from": f, "to": t, "relation": r})).collect::<Vec<_>>(),
        "context": case.truth.iter().filter(|r| matches!(r,
            plausibility_corpus::TruthRecord::Attrs { .. } | plausibility_corpus::TruthRecord::Action { .. }))
            .map(|r| serde_json::to_value(r).expect("truth")).collect::<Vec<_>>(),
        "keys": keys,
        "steps": steps,
        "outcome": outcome,
    });
    (trace, all_out)
}

fn outcome(case: &Case, seen: &BTreeMap<(&'static str, u64), Seen>) -> Value {
    let m = &case.meta;
    let window = m.fault.map(|(a, z)| (a * SEC, (z + GRACE_S) * SEC));
    let inside = |s: &Seen| window.is_some_and(|(a, z)| s.last_ns >= a && s.first_ns < z);
    let mut detected = Vec::new();
    let mut missed = Vec::new();
    for &f in &m.expect {
        let hit = seen
            .iter()
            .filter(|((n, sid), s)| *n == f && m.on.contains(sid) && inside(s))
            .min_by_key(|(_, s)| s.first_ns);
        match hit {
            Some(((_, sid), s)) => {
                let a = window.unwrap().0;
                detected.push(json!({"flag": f, "series": sid.to_string(), "path": s.path,
                    "first_ns": s.first_ns, "time_to_detect_ns": (s.first_ns - a).max(0),
                    "records": s.records}));
            }
            None => missed.push(json!(f)),
        }
    }
    let mut side_effects = Vec::new();
    let mut false_flags = Vec::new();
    for ((n, sid), s) in seen {
        if m.expect.contains(n) && m.on.contains(sid) && inside(s) {
            continue;
        }
        let v = json!({"flag": n, "series": sid.to_string(), "path": s.path,
                       "first_ns": s.first_ns, "last_ns": s.last_ns, "records": s.records});
        if inside(s) {
            side_effects.push(v);
        } else {
            false_flags.push(v);
        }
    }
    // A drain is correct when nothing is flagged during it.
    let pass = missed.is_empty()
        && false_flags.is_empty()
        && (!m.expect.is_empty() || side_effects.is_empty());
    json!({"expected": m.expect, "detected": detected, "missed": missed,
           "side_effects": side_effects, "false_flags": false_flags, "pass": pass,
           "grace_s": GRACE_S})
}
