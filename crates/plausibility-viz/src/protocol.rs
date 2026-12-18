//! WebSocket message schema (server to browser and browser to server).
//!
//! Every server message is a JSON object with a `type` field. High-volume
//! events travel in `batch` messages as positional arrays (tuples) to keep
//! frames small; the field order is documented on each tuple type and mirrored
//! in `viz/src/types.ts`. The same messages are embedded (gzip, base64) in an
//! exported HTML page, so the browser has one event interface for both
//! sources (ADR 11).

use serde::{Deserialize, Serialize, Serializer};

/// Version of this message schema, sent in `hello`.
pub const PROTOCOL_VERSION: u32 = 2;

/// f64 encoded as a JSON number, or `"NaN"`, `"+Inf"`, `"-Inf"` (formats.md).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct F(pub f64);

impl Serialize for F {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let v = self.0;
        if v.is_nan() {
            s.serialize_str("NaN")
        } else if v.is_infinite() {
            s.serialize_str(if v > 0.0 { "+Inf" } else { "-Inf" })
        } else {
            s.serialize_f64(v)
        }
    }
}

/// Series metadata: the series' small index (used in every tuple) and its
/// declared identity from the ground truth `series` line, if any.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SeriesMeta {
    pub idx: u32,
    /// u64 series id as a decimal string.
    pub id: String,
    pub name: String,
    pub zone: String,
    pub component: String,
    pub signal: String,
    pub metric_kind: String,
    pub interval_ns: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EdgeMeta {
    pub from: String,
    pub to: String,
    pub relation: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ControllerMeta {
    pub controller: String,
    pub controller_kind: String,
    pub version: String,
    pub runbook_version: String,
}

/// Input sample: `[series idx, event_ns, arrival_ns, value]`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct InTuple(pub u32, pub i64, pub i64, pub F);

/// Record kinds in [`RecTuple`].
pub mod kind {
    pub const SAMPLE: u8 = 0;
    pub const RUN: u8 = 1;
    pub const SUMMARY: u8 = 2;
    pub const MISSING: u8 = 3;
}

/// Output record:
/// `[series idx, kind, t0, t1, value, confidence, action, flags, suppressed, rung, lag_ms, min, max]`.
///
/// `kind` is 0 sample, 1 run, 2 summary, 3 missing; `t0..t1` is the record's
/// time span as scored (arrival for a sample, first..last for run and
/// summary, deadline for missing); `value` is the sample or run value or the
/// summary's `last` (null for missing); `action` and `rung` use the byte
/// encoding of hot-path.md section 8; `min`/`max` are set for summaries only.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct RecTuple(
    pub u32,
    pub u8,
    pub i64,
    pub i64,
    pub Option<F>,
    pub u8,
    pub u8,
    pub u16,
    pub u32,
    pub u8,
    pub u32,
    pub Option<F>,
    pub Option<F>,
);

impl RecTuple {
    pub fn series(&self) -> u32 {
        self.0
    }
    pub fn kind(&self) -> u8 {
        self.1
    }
    pub fn t1(&self) -> i64 {
        self.3
    }
    pub fn action(&self) -> u8 {
        self.6
    }
    pub fn rung(&self) -> u8 {
        self.9
    }
    pub fn suppressed(&self) -> u32 {
        self.8
    }
}

/// Rung change, derived from the rung of consecutive records of a series:
/// `[series idx, t_ns, rung]`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct RungTuple(pub u32, pub i64, pub u8);

/// Cold-path flags in force for a series from `t_ns` (a published threshold
/// table changed the series' `cold_flags`): `[series idx, t_ns, cold_flags]`.
/// Sent only when the mask changes. Bits are those of hot-path.md section 8
/// (1 ZEROED, 3 CORRUPT, 8 COORDINATION, 9 DEGRADATION).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ColdTuple(pub u32, pub i64, pub u16);

/// A canary failure reported by the cold path (`canaries.jsonl`, hazard 10).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CanaryEvent {
    /// Series index of the canary.
    pub s: u32,
    pub at_ns: i64,
    /// `value`, `lag`, `interval`, `order`, `lost` or `silent`.
    pub failure: String,
    /// The path the canary travels (its zone's agent).
    pub path: String,
}

/// Which verdict layers a run carries besides the hot path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Layers {
    /// Threshold tables with `cold_enabled` (cold path in the loop).
    pub cold: bool,
    /// `control.jsonl` present.
    pub control: bool,
    /// `model.jsonl` present (model filter, `plausibility-model run`).
    pub model: bool,
}

/// Ground-truth event, sent when the simulated clock reaches its time.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum TruthEvent {
    Injection {
        id: u64,
        hazard: String,
        series: Vec<u32>,
        start_ns: i64,
        end_ns: i64,
        derived: bool,
        params: serde_json::Value,
    },
    Action {
        controller: String,
        action: String,
        target: String,
        at_ns: i64,
        params: serde_json::Value,
    },
}

impl TruthEvent {
    pub fn time(&self) -> i64 {
        match self {
            TruthEvent::Injection { start_ns, .. } => *start_ns,
            TruthEvent::Action { at_ns, .. } => *at_ns,
        }
    }
}

/// Events up to simulated time `t`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Batch {
    pub t: i64,
    /// Fast-forward (seek) batch: the browser should ingest without animating.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ff: bool,
    /// Series first seen in this batch that had no truth `series` line.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ns: Vec<SeriesMeta>,
    pub tr: Vec<TruthEvent>,
    pub s: Vec<InTuple>,
    pub r: Vec<RecTuple>,
    pub g: Vec<RungTuple>,
    /// Cold-path flag changes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub c: Vec<ColdTuple>,
    /// Canary failures (cold path).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cn: Vec<CanaryEvent>,
    /// Control filter verdicts (`control.jsonl` lines, unchanged).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cv: Vec<plausibility_corpus::ControlVerdict>,
    /// Model filter verdicts (`model.jsonl` lines, unchanged).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mv: Vec<plausibility_corpus::ModelVerdict>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.ns.is_empty()
            && self.tr.is_empty()
            && self.s.is_empty()
            && self.r.is_empty()
            && self.g.is_empty()
            && self.c.is_empty()
            && self.cn.is_empty()
            && self.cv.is_empty()
            && self.mv.is_empty()
    }
}

/// Observe-latency summary: `buckets[i]` counts calls taking
/// `[2^i, 2^(i+1))` ns (bucket 0 also holds 0 ns). Quantiles come from
/// eighth-octave buckets (within about 4.5 %); count, min, mean and max are
/// exact, to the clock's resolution `res_ns`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Latency {
    pub buckets: Vec<u64>,
    pub count: u64,
    pub min_ns: u64,
    pub mean_ns: f64,
    pub p50_ns: u64,
    pub p99_ns: u64,
    pub p999_ns: u64,
    pub max_ns: u64,
    /// Smallest step of the clock: readings below it show as 0.
    pub res_ns: u64,
    /// `live` (measured here, now) or `recorded` (measured when the run's
    /// verdicts were computed).
    pub origin: String,
    /// How it was measured, for the reader.
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Health {
    pub t: i64,
    pub samples_in: u64,
    pub records_out: u64,
    pub series: u64,
    /// Indexed by action byte: pass, annotate, dedup, summarise, sample, missing.
    pub by_action: [u64; 6],
    /// Indexed by record kind: sample, run, summary, missing.
    pub by_kind: [u64; 4],
    pub suppressed: u64,
    /// Live: measured here. Replay of a recorded output: the timings
    /// recorded with it (`latency.jsonl`) up to the clock, or `None`.
    pub latency: Option<Latency>,
    /// Time since the cold path last published a table; `None` when the run
    /// has no cold path.
    pub cold_lag_ms: Option<u64>,
    /// Cold-path state; `None` when the run has no cold path.
    pub cold: Option<ColdHealth>,
    pub overflow_series: u64,
    /// Simulated seconds advanced per wall second, over the last interval.
    pub sim_rate: f64,
}

/// Cold-path health as seen from its published tables.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ColdHealth {
    /// The latest table's validity has not lapsed (hot-path.md section 8):
    /// while false, every record carries `UNCHECKED`.
    pub up: bool,
    /// Tables published so far.
    pub tables: u64,
    /// Time of the latest table (`None` before the first).
    pub last_table_ns: Option<i64>,
    /// Latest `cold_valid_until_ns` in the latest table.
    pub valid_until_ns: Option<i64>,
    /// When the cold path was last seen to go down (validity lapsed).
    pub down_since_ns: Option<i64>,
    /// Series with any cold flag in force.
    pub flagged_series: u64,
    /// Records out carrying `UNCHECKED`.
    pub unchecked_records: u64,
    pub canary_failures: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Hello {
    pub protocol: u32,
    /// `live`, `replay` or `export`.
    pub mode: String,
    pub scenario: String,
    pub seed: u64,
    pub start_ns: i64,
    pub duration_ns: i64,
    pub speed: f64,
    /// Whether verdicts are computed here (latency measured) or read from a file.
    pub computed: bool,
    pub source: String,
    pub description: String,
    pub layers: Layers,
    /// Narrative notes from the scenario (`[[note]]`), in time order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    /// The public report the scenario was written from.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source_url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Note {
    pub t_ns: i64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Meta {
    pub series: Vec<SeriesMeta>,
    pub edges: Vec<EdgeMeta>,
    pub controllers: Vec<ControllerMeta>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct State {
    pub playing: bool,
    pub speed: f64,
    pub t: i64,
    pub done: bool,
}

/// Server to browser.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Hello(Hello),
    Meta(Meta),
    Batch(Batch),
    Health(Health),
    State(State),
    /// The browser must clear its run data (sent before a seek's fast-forward).
    Reset {
        t: i64,
    },
    End {
        t: i64,
    },
    Error {
        message: String,
    },
}

/// Browser to server.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Play,
    Pause,
    Speed { factor: f64 },
    Seek { t_ns: i64 },
}

/// Allowed speed range (simulated seconds per wall second).
pub const MIN_SPEED: f64 = 0.1;
pub const MAX_SPEED: f64 = 10_000.0;

pub fn clamp_speed(f: f64) -> f64 {
    if f.is_finite() {
        f.clamp(MIN_SPEED, MAX_SPEED)
    } else {
        1.0
    }
}
