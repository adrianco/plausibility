//! The cases: a clean baseline, one per hazard, and three compound cases.
//! Each is a plain function over the normal stream (ADR 17, "Cases").

use crate::model::*;
use plausibility_corpus::{InputRecord, TruthRecord};
use serde::Serialize;
use serde_json::json;

/// One sample before encoding. `seq` is filled in event order per series
/// when `None`.
#[derive(Clone, Debug)]
pub struct S {
    pub id: u64,
    pub event_ns: i64,
    pub arrival_ns: i64,
    pub seq: Option<u64>,
    pub value: f64,
}

/// What a case declares about itself (written to the manifest).
#[derive(Clone, Debug, Serialize)]
pub struct Meta {
    pub slug: &'static str,
    pub number: &'static str,
    pub title: &'static str,
    /// Hazard flags the case should raise (empty for clean and the drain).
    pub expect: Vec<&'static str>,
    /// Series the expected flags should appear on.
    pub on: Vec<u64>,
    /// Fault interval in seconds `[start, end)`; `None` for clean.
    pub fault: Option<(i64, i64)>,
    pub duration_s: i64,
    pub description: &'static str,
    /// What to look at on the page.
    pub watch: &'static str,
}

pub struct Case {
    pub meta: Meta,
    pub input: Vec<InputRecord>,
    pub truth: Vec<TruthRecord>,
}

/// The normal stream for `dur` seconds (series in `ids`).
fn normal_stream(dur: i64, ids: &[u64]) -> Vec<S> {
    let mut v = Vec::new();
    let mut counter = 1_000_000.0;
    for k in 0..dur {
        counter += normal(SUBJECT, k).round();
        for &id in ids {
            let event = k * SEC + offset(id);
            let value = if id == REQUESTS {
                counter
            } else {
                normal(id, k)
            };
            v.push(S {
                id,
                event_ns: event,
                arrival_ns: event + lag(id, k),
                seq: None,
                value,
            });
        }
    }
    v
}

fn second(s: &S) -> i64 {
    (s.event_ns - offset(s.id)).div_euclid(SEC)
}

fn in_fault(s: &S, a: i64, b: i64) -> bool {
    (a..b).contains(&second(s))
}

fn encode(dur: i64, with_relabelled: bool, mut v: Vec<S>) -> Vec<InputRecord> {
    // Sequence numbers in event order per series, unless the case set them.
    v.sort_by_key(|s| (s.id, s.event_ns));
    let mut last: std::collections::HashMap<u64, u64> = Default::default();
    for s in &mut v {
        let n = last.entry(s.id).or_insert(0);
        match s.seq {
            Some(q) => *n = (*n).max(q),
            None => {
                *n += 1;
                s.seq = Some(*n);
            }
        }
    }
    // Merge with ticks in arrival order; a tick goes first at a tie.
    v.sort_by_key(|s| (s.arrival_ns, s.id, s.event_ns));
    let mut out = vec![config(with_relabelled)];
    let mut i = 0;
    for k in 0..=dur {
        while i < v.len() && v[i].arrival_ns < k * SEC {
            out.push(sample(&v[i]));
            i += 1;
        }
        out.push(InputRecord::Tick { now_ns: k * SEC });
    }
    while i < v.len() {
        out.push(sample(&v[i]));
        i += 1;
    }
    out.push(InputRecord::Flush);
    out
}

fn sample(s: &S) -> InputRecord {
    serde_json::from_value(json!({
        "kind": "sample", "series": s.id.to_string(), "event_ns": s.event_ns,
        "arrival_ns": s.arrival_ns, "seq": s.seq.unwrap_or(0).to_string(), "value": s.value,
    }))
    .expect("sample")
}

fn attrs(series: &[u64], at_s: i64, a: serde_json::Value) -> TruthRecord {
    let ids: Vec<String> = series.iter().map(|s| s.to_string()).collect();
    serde_json::from_value(json!({"kind": "attrs", "series": ids, "at_ns": at_s * SEC, "attrs": a}))
        .expect("attrs")
}

fn action(name: &str, target: &str, at_s: i64, params: serde_json::Value) -> TruthRecord {
    serde_json::from_value(
        json!({"kind": "action", "controller": "operator", "action": name,
                                   "target": target, "at_ns": at_s * SEC, "params": params}),
    )
    .expect("action")
}

const BASE_IDS: [u64; 8] = [UP, SUBJECT, REQUESTS, LATENCY, DOWN, PEER_B, PEER_C, CANARY];

struct Builder {
    meta: Meta,
    with_relabelled: bool,
    stream: Vec<S>,
    extra_truth: Vec<TruthRecord>,
}

impl Builder {
    fn new(meta: Meta) -> Self {
        let dur = meta.duration_s;
        Builder {
            meta,
            with_relabelled: false,
            stream: normal_stream(dur, &BASE_IDS),
            extra_truth: Vec::new(),
        }
    }
    fn fault(&self) -> (i64, i64) {
        self.meta.fault.expect("fault interval")
    }
    fn build(self) -> Case {
        let mut truth = truth(self.with_relabelled);
        truth.extend(self.extra_truth);
        Case {
            input: encode(self.meta.duration_s, self.with_relabelled, self.stream),
            truth,
            meta: self.meta,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn meta(
    slug: &'static str,
    number: &'static str,
    title: &'static str,
    expect: &[&'static str],
    on: &[u64],
    fault: Option<(i64, i64)>,
    duration_s: i64,
    description: &'static str,
    watch: &'static str,
) -> Meta {
    Meta {
        slug,
        number,
        title,
        expect: expect.to_vec(),
        on: on.to_vec(),
        fault,
        duration_s,
        description,
        watch,
    }
}

pub fn clean() -> Case {
    Builder::new(meta(
        "clean", "0", "Clean", &[], &[], None, 240,
        "Every series steady, following a slow shared load wave. Nothing should be flagged once the cold path has judged each series.",
        "UNCHECKED at the start: the cold path enabled but not yet judging a series is reported, not hidden. It clears once each series has its baseline.",
    ))
    .build()
}

pub fn missing() -> Case {
    let mut b = Builder::new(meta(
        "missing",
        "1",
        "Missing updates",
        &["missing"],
        &[SUBJECT],
        Some((120, 150)),
        240,
        "The subject stops reporting for 30 s, then resumes.",
        "The staleness deadline in the hot-path state: a missing record fires 3 intervals after the last arrival, and the first sample after the gap carries MISSING too.",
    ));
    let (a, z) = b.fault();
    b.stream.retain(|s| !(s.id == SUBJECT && in_fault(s, a, z)));
    b.build()
}

pub fn zeroed() -> Case {
    let mut b = Builder::new(meta(
        "zeroed",
        "2",
        "Zeroed",
        &["zeroed"],
        &[SUBJECT],
        Some((120, 180)),
        240,
        "The subject reads 0 while its upstream load, downstream flow and colocated latency carry on as normal.",
        "The prime-radiant zeroed engine: the edges from the subject to its neighbours take high energy while the neighbours stay coherent with each other.",
    ));
    let (a, z) = b.fault();
    for s in &mut b.stream {
        if s.id == SUBJECT && in_fault(s, a, z) {
            s.value = 0.0;
        }
    }
    b.build()
}

pub fn overflow() -> Case {
    let mut b = Builder::new(meta(
        "overflow",
        "3",
        "Overflowed",
        &["overflow"],
        &[REQUESTS, SUBJECT],
        Some((120, 150)),
        240,
        "The request counter wraps back to a small value with no declared restart, and later the subject reports a value far above its range.",
        "Counter reset detection on svc.requests_total, then the range bound on the subject.",
    ));
    let (a, z) = b.fault();
    for s in &mut b.stream {
        let k = second(s);
        if s.id == REQUESTS && k >= a {
            s.value -= 1_000_000.0;
        }
        if s.id == SUBJECT && (z - 3..z).contains(&k) {
            s.value = 2.5e6;
        }
    }
    b.build()
}

pub fn corrupt() -> Case {
    let mut b = Builder::new(meta(
        "corrupt",
        "4",
        "Corrupted",
        &["corrupt"],
        &[SUBJECT],
        Some((120, 200)),
        260,
        "First one negative reading (below the range: a hot-path check). Then 70 s of readings 40% high, each within range and step limits, that disagree with the request counter and the upstream load.",
        "The prime-radiant redundant engine: the triad (request rate, subject, upstream load). Only the subject's two edges go high, so the cold path blames the subject.",
    ));
    let (a, z) = b.fault();
    for s in &mut b.stream {
        let k = second(s);
        if s.id == SUBJECT && k == a {
            s.value = -5.0;
        } else if s.id == SUBJECT && (a + 10..z).contains(&k) {
            s.value *= 1.4;
        }
    }
    b.build()
}

pub fn out_of_order() -> Case {
    let mut b = Builder::new(meta(
        "out_of_order",
        "5",
        "Out of order",
        &["out_of_order"],
        &[SUBJECT],
        Some((120, 130)),
        240,
        "For ten seconds the subject's samples arrive in pairs swapped: each second's sample is held back and delivered after the next one.",
        "last_seq and last_event_ns in the hot-path state: the held-back sample has a lower sequence number and an earlier event time.",
    ));
    let (a, z) = b.fault();
    for s in &mut b.stream {
        let k = second(s);
        if s.id == SUBJECT && (a..z).contains(&k) && (k - a) % 2 == 0 {
            s.arrival_ns += SEC + 20 * MS;
        }
    }
    b.build()
}

pub fn too_rapid() -> Case {
    let mut b = Builder::new(meta(
        "too_rapid",
        "6",
        "Updates too rapid",
        &["too_rapid"],
        &[SUBJECT],
        Some((120, 130)),
        240,
        "For ten seconds the subject sends 60 samples a second against a budget of 10.",
        "The spike ladder: window_count passes the budget, the rung climbs (dedup, summarise, sample), and records report how many samples they stand for.",
    ));
    let (a, z) = b.fault();
    let mut extra = Vec::new();
    for s in &b.stream {
        if s.id == SUBJECT && in_fault(s, a, z) {
            for j in 1..60 {
                let mut t = s.clone();
                t.event_ns += j * 15 * MS;
                t.arrival_ns += j * 15 * MS;
                t.value += (j % 7) as f64 * 0.5;
                extra.push(t);
            }
        }
    }
    b.stream.extend(extra);
    b.build()
}

pub fn infrequent() -> Case {
    let mut b = Builder::new(meta(
        "infrequent",
        "7",
        "Updates infrequent",
        &["infrequent"],
        &[SUBJECT],
        Some((120, 200)),
        260,
        "The subject reports every 2.5 s instead of every second (not long enough to be missing), while its value keeps changing.",
        "interval_ewma_ns in the hot-path state climbing past twice the expected interval.",
    ));
    let (a, z) = b.fault();
    b.stream.retain(|s| !(s.id == SUBJECT && in_fault(s, a, z)));
    let mut t = a * SEC;
    while t < z * SEC {
        let k = t / SEC;
        let event = t + offset(SUBJECT);
        b.stream.push(S {
            id: SUBJECT,
            event_ns: event,
            arrival_ns: event + lag(SUBJECT, k),
            seq: None,
            value: normal(SUBJECT, k),
        });
        t += 2500 * MS;
    }
    b.build()
}

pub fn delayed() -> Case {
    let mut b = Builder::new(meta(
        "delayed",
        "8",
        "Updates delayed",
        &["delayed"],
        &[SUBJECT],
        Some((120, 180)),
        240,
        "The subject's samples start arriving 2.5 s after their event time instead of about 45 ms.",
        "lag_ewma_ns in the hot-path state: the first delayed samples are flagged, then the smoothed lag catches up. On the cold path, the lag drift tracker sees the shift as a step, not a slow drift.",
    ));
    let (a, z) = b.fault();
    for s in &mut b.stream {
        if s.id == SUBJECT && in_fault(s, a, z) {
            s.arrival_ns = s.event_ns + 2500 * MS;
        }
    }
    b.build()
}

pub fn coordination() -> Case {
    let mut b = Builder::new(meta(
        "coordination",
        "9",
        "Coordination problems",
        &["coordination"],
        &[SUBJECT],
        Some((120, 240)),
        300,
        "Zone a's agent is upgraded and starts reporting the subject per minute instead of per second, with a new schema and unit. Zones b and c are unchanged.",
        "The series attributes (unit, schema_version) against the two peers, and the prime-radiant coordination engine: the subject sits 1.8 decades from its peers while its colocated latency stays quiet.",
    ));
    let (a, z) = b.fault();
    for s in &mut b.stream {
        if s.id == SUBJECT && in_fault(s, a, z) {
            s.value *= 60.0;
        }
    }
    b.extra_truth.push(attrs(
        &[SUBJECT],
        a,
        json!({"agent_version": "1.9.0", "schema_version": "1.27.0", "unit": "{request}/min"}),
    ));
    b.extra_truth.push(attrs(
        &[SUBJECT],
        z,
        json!({"agent_version": "1.8.2", "schema_version": "1.26.0", "unit": "{request}/s"}),
    ));
    b.build()
}

pub fn degradation() -> Case {
    let mut b = Builder::new(meta(
        "degradation",
        "10",
        "Degradation over time",
        &["degradation"],
        &[SUBJECT],
        Some((300, 720)),
        780,
        "After five minutes of learning, the subject's delivery slows down gradually: its lag grows by 2 ms a second, from about 45 ms to about 0.9 s. No single sample is late enough for the hot path's delayed check (2 s floor, 4 times the smoothed lag), and the smoothed lag follows the ramp.",
        "The ruvector-cusum lag tracker on the subject: the baseline is admitted, then the upper sum climbs towards the decision interval h while the hot path's lag_ewma_ns follows the ramp without flagging.",
    ));
    let (a, z) = b.fault();
    for s in &mut b.stream {
        let k = second(s);
        if s.id == SUBJECT && (a..z).contains(&k) {
            s.arrival_ns += 2 * MS * (k - a);
        }
    }
    b.build()
}

pub fn degradation_canary() -> Case {
    let mut b = Builder::new(meta(
        "degradation_canary",
        "10b",
        "Degradation: canary",
        &["degradation"],
        &[CANARY],
        Some((150, 180)),
        240,
        "The canary's values are off by one from its published contract for 30 s: something on zone a's path is altering data.",
        "The canary panel: each received canary is checked against its contract with nothing learned, and failures are recorded against the path it travelled.",
    ));
    let (a, z) = b.fault();
    for s in &mut b.stream {
        if s.id == CANARY && in_fault(s, a, z) {
            s.value = 40.0 + ((second(s) + 1).rem_euclid(10)) as f64;
        }
    }
    b.build()
}

pub fn stuck_relabel() -> Case {
    let mut b = Builder::new(meta(
        "stuck_relabel",
        "11",
        "Stuck after relabel",
        &["coordination", "degradation"],
        &[SUBJECT],
        Some((120, 300)),
        360,
        "Zone a's agent rolls out a relabel rule. The live data moves to a new series with new labels, and the old series keeps reporting its last value, on time and in range, while everything around it moves.",
        "Compare with zeroed: the subject's edges in the zeroed engine stay calm because the value is not zero, so it falls to coordination and drift to notice. The relabelled series appears with no history.",
    ));
    b.with_relabelled = true;
    let (a, _) = b.fault();
    let dur = b.meta.duration_s;
    let frozen = normal(SUBJECT, a - 1);
    for s in &mut b.stream {
        if s.id == SUBJECT && second(s) >= a {
            s.value = frozen;
        }
    }
    for k in a..dur {
        let event = k * SEC + offset(RELABELLED);
        b.stream.push(S {
            id: RELABELLED,
            event_ns: event,
            arrival_ns: event + lag(RELABELLED, k),
            seq: None,
            value: normal(RELABELLED, k),
        });
    }
    b.extra_truth
        .push(attrs(&[SUBJECT], a, json!({"agent_version": "1.8.3"})));
    b.build()
}

pub fn planned_drain() -> Case {
    let mut b = Builder::new(meta(
        "planned_drain",
        "12",
        "Planned drain",
        &[],
        &[SUBJECT, DOWN],
        Some((120, 240)),
        300,
        "An operator shifts traffic away from svc in zone a and later restores it. The subject and the downstream flow go to zero while the upstream load carries on. The drain is announced, so nothing should be flagged as unexplained.",
        "The operator's shift_traffic and restore_traffic actions in the context, and whether the cold path treats the zeros as expected.",
    ));
    let (a, z) = b.fault();
    for s in &mut b.stream {
        if (s.id == SUBJECT || s.id == DOWN) && in_fault(s, a, z) {
            s.value = 0.0;
        }
    }
    b.extra_truth
        .push(action("shift_traffic", "svc.a", a, json!({"amount": 1.0})));
    b.extra_truth
        .push(action("restore_traffic", "svc.a", z, json!({})));
    b.build()
}

/// Every case, in page order.
pub fn all() -> Vec<Case> {
    vec![
        clean(),
        missing(),
        zeroed(),
        overflow(),
        corrupt(),
        out_of_order(),
        too_rapid(),
        infrequent(),
        delayed(),
        coordination(),
        degradation(),
        degradation_canary(),
        stuck_relabel(),
        planned_drain(),
    ]
}
