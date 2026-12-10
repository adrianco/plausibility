//! Output stream records (`output.jsonl` and `expected.jsonl`).

use crate::encoding::{SeriesId, f64_enc, u64_str};
use serde::{Deserialize, Serialize};

/// Verdict flag bits (hot-path.md section 8).
pub mod flags {
    pub const MISSING: u16 = 1 << 0;
    pub const ZEROED: u16 = 1 << 1;
    pub const OVERFLOW: u16 = 1 << 2;
    pub const CORRUPT: u16 = 1 << 3;
    pub const OUT_OF_ORDER: u16 = 1 << 4;
    pub const TOO_RAPID: u16 = 1 << 5;
    pub const INFREQUENT: u16 = 1 << 6;
    pub const DELAYED: u16 = 1 << 7;
    pub const COORDINATION: u16 = 1 << 8;
    pub const DEGRADATION: u16 = 1 << 9;
    pub const UNCHECKED: u16 = 1 << 10;
    pub const SUMMARISED: u16 = 1 << 11;
    /// Bits 0 to 9: the ten sensor hazards.
    pub const HAZARD_MASK: u16 = 0x03ff;

    /// Flag bit for a sensor hazard name, if it has one.
    pub fn for_hazard(hazard: &str) -> Option<u16> {
        Some(match hazard {
            "missing" => MISSING,
            "zeroed" => ZEROED,
            "overflow" => OVERFLOW,
            "corrupt" => CORRUPT,
            "out_of_order" => OUT_OF_ORDER,
            "too_rapid" => TOO_RAPID,
            "infrequent" => INFREQUENT,
            "delayed" => DELAYED,
            "coordination" => COORDINATION,
            "degradation" => DEGRADATION,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Pass,
    Annotate,
    Dedup,
    Summarise,
    Sample,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rung {
    Pass,
    Dedup,
    Summarise,
    Sample,
}

/// The 16-byte verdict, in its JSON form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Verdict {
    pub confidence: u8,
    pub action: Action,
    pub flags: u16,
    pub suppressed: u32,
    pub lag_ms: u32,
    pub format_version: u8,
    pub rung: Rung,
    pub threshold_version: u16,
}

impl Verdict {
    /// The 16-byte little-endian wire form (ADR 2, hot-path.md section 8).
    pub fn to_bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0] = self.confidence;
        b[1] = self.action as u8;
        b[2..4].copy_from_slice(&self.flags.to_le_bytes());
        b[4..8].copy_from_slice(&self.suppressed.to_le_bytes());
        b[8..12].copy_from_slice(&self.lag_ms.to_le_bytes());
        b[12] = self.format_version;
        b[13] = self.rung as u8;
        b[14..16].copy_from_slice(&self.threshold_version.to_le_bytes());
        b
    }
}

/// Summary sketch: zero/negative/non-finite counters and up to 64 `[index, count]` bins.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Sketch {
    pub zero: u32,
    pub negative: u32,
    pub nonfinite: u32,
    pub bins: Vec<(u16, u32)>,
}

/// One line of `output.jsonl`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OutputRecord {
    Sample {
        series: SeriesId,
        event_ns: i64,
        arrival_ns: i64,
        #[serde(with = "u64_str")]
        seq: u64,
        #[serde(with = "f64_enc")]
        value: f64,
        verdict: Verdict,
    },
    Run {
        series: SeriesId,
        #[serde(with = "f64_enc")]
        value: f64,
        count: u64,
        first_ns: i64,
        last_ns: i64,
        verdict: Verdict,
    },
    Summary {
        series: SeriesId,
        count: u64,
        #[serde(with = "f64_enc")]
        sum: f64,
        #[serde(with = "f64_enc")]
        min: f64,
        #[serde(with = "f64_enc")]
        max: f64,
        #[serde(with = "f64_enc")]
        last: f64,
        first_ns: i64,
        last_ns: i64,
        sketch: Sketch,
        verdict: Verdict,
    },
    Missing {
        series: SeriesId,
        deadline_ns: i64,
        verdict: Verdict,
    },
}

impl OutputRecord {
    pub fn series(&self) -> SeriesId {
        match self {
            OutputRecord::Sample { series, .. }
            | OutputRecord::Run { series, .. }
            | OutputRecord::Summary { series, .. }
            | OutputRecord::Missing { series, .. } => *series,
        }
    }

    pub fn verdict(&self) -> &Verdict {
        match self {
            OutputRecord::Sample { verdict, .. }
            | OutputRecord::Run { verdict, .. }
            | OutputRecord::Summary { verdict, .. }
            | OutputRecord::Missing { verdict, .. } => verdict,
        }
    }

    /// Number of input samples this record accounts for (`1 + suppressed`;
    /// zero for `missing`).
    pub fn sample_count(&self) -> u64 {
        match self {
            OutputRecord::Missing { .. } => 0,
            _ => 1 + u64::from(self.verdict().suppressed),
        }
    }

    /// The time interval the record covers: `[arrival, arrival]` for a sample,
    /// `[first_ns, last_ns]` for runs and summaries, `[deadline, deadline]` for missing.
    pub fn time_span(&self) -> (i64, i64) {
        match self {
            OutputRecord::Sample { arrival_ns, .. } => (*arrival_ns, *arrival_ns),
            OutputRecord::Run {
                first_ns, last_ns, ..
            }
            | OutputRecord::Summary {
                first_ns, last_ns, ..
            } => (*first_ns, *last_ns),
            OutputRecord::Missing { deadline_ns, .. } => (*deadline_ns, *deadline_ns),
        }
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            OutputRecord::Sample { .. } => "sample",
            OutputRecord::Run { .. } => "run",
            OutputRecord::Summary { .. } => "summary",
            OutputRecord::Missing { .. } => "missing",
        }
    }
}
