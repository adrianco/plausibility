//! Inputs, verdicts and flags (hot-path.md sections 2 and 8).

/// Flag bits of the verdict (hot-path.md section 8).
pub mod flags {
    /// Hazard 1, missing updates (hot).
    pub const MISSING: u16 = 1 << 0;
    /// Hazard 2, zeroed (cold).
    pub const ZEROED: u16 = 1 << 1;
    /// Hazard 3, overflowed (hot).
    pub const OVERFLOW: u16 = 1 << 2;
    /// Hazard 4, corrupted (hot and cold).
    pub const CORRUPT: u16 = 1 << 3;
    /// Hazard 5, out of order (hot).
    pub const OUT_OF_ORDER: u16 = 1 << 4;
    /// Hazard 6, updates too rapid (hot).
    pub const TOO_RAPID: u16 = 1 << 5;
    /// Hazard 7, updates infrequent (hot).
    pub const INFREQUENT: u16 = 1 << 6;
    /// Hazard 8, updates delayed (hot).
    pub const DELAYED: u16 = 1 << 7;
    /// Hazard 9, coordination problems (cold).
    pub const COORDINATION: u16 = 1 << 8;
    /// Hazard 10, degradation over time (cold).
    pub const DEGRADATION: u16 = 1 << 9;
    /// Some applicable check was not performed.
    pub const UNCHECKED: u16 = 1 << 10;
    /// Record stands for more than one sample (set on every Run and Summary).
    pub const SUMMARISED: u16 = 1 << 11;

    /// All hazard bits (0 to 9). A Sample at the pass rung is `annotate` iff any is set.
    pub const HAZARDS: u16 = 0x03ff;
    /// Bits the cold path may set through `cold_flags` (1, 3, 8, 9).
    pub const COLD_MASK: u16 = ZEROED | CORRUPT | COORDINATION | DEGRADATION;
    /// Bits defined in format version 1; bits 12 to 15 are reserved and zero.
    pub const DEFINED: u16 = 0x0fff;

    /// Confidence penalty per flag bit, indexed by bit number (section 8).
    pub const PENALTY: [u16; 12] = [128, 160, 160, 200, 96, 16, 48, 64, 96, 64, 32, 0];
}

/// `confidence = 255 - sum of penalties of set flags`, saturating at 0.
#[inline]
pub fn confidence(f: u16) -> u8 {
    // Straight-line (no loop) so that bounded model checking needs no unwinding.
    let p = |bit: usize| {
        if f & (1 << bit) != 0 {
            flags::PENALTY[bit] as u32
        } else {
            0
        }
    };
    let sum = p(0) + p(1) + p(2) + p(3) + p(4) + p(5) + p(6) + p(7) + p(8) + p(9) + p(10) + p(11);
    255u32.saturating_sub(sum) as u8
}

/// Input sample (section 2.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub series: u64,
    pub event_ns: i64,
    pub arrival_ns: i64,
    /// Source sequence number; 0 means absent.
    pub seq: u64,
    pub value: f64,
    /// Counter epoch (OTLP start time); 0 means absent (revision 6).
    pub start_ns: i64,
    /// Configuration class chosen by the host; 0 means the default (revision 6).
    pub class: u32,
}

impl Sample {
    /// A sample without epoch or class.
    pub const fn new(series: u64, event_ns: i64, arrival_ns: i64, seq: u64, value: f64) -> Sample {
        Sample {
            series,
            event_ns,
            arrival_ns,
            seq,
            value,
            start_ns: 0,
            class: 0,
        }
    }
}

/// Verdict action byte (section 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Action {
    Pass = 0,
    Annotate = 1,
    Dedup = 2,
    Summarise = 3,
    Sample = 4,
    Missing = 5,
}

impl Action {
    pub fn from_u8(b: u8) -> Option<Action> {
        Some(match b {
            0 => Action::Pass,
            1 => Action::Annotate,
            2 => Action::Dedup,
            3 => Action::Summarise,
            4 => Action::Sample,
            5 => Action::Missing,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Action::Pass => "pass",
            Action::Annotate => "annotate",
            Action::Dedup => "dedup",
            Action::Summarise => "summarise",
            Action::Sample => "sample",
            Action::Missing => "missing",
        }
    }
}

/// Spike-ladder rung, ordered `Pass < Dedup < Summarise < Sample` (section 7.2).
///
/// The verdict byte is 0 to 3 in ladder order (hot-path.md section 8 does not
/// state the encoding; this is the reference choice).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
#[repr(u8)]
pub enum Rung {
    #[default]
    Pass = 0,
    Dedup = 1,
    Summarise = 2,
    Sample = 3,
}

impl Rung {
    pub fn from_u8(b: u8) -> Option<Rung> {
        Some(match b {
            0 => Rung::Pass,
            1 => Rung::Dedup,
            2 => Rung::Summarise,
            3 => Rung::Sample,
            _ => return None,
        })
    }
    /// One rung lower, saturating at `Pass`.
    #[inline]
    pub fn down(self) -> Rung {
        match self {
            Rung::Pass | Rung::Dedup => Rung::Pass,
            Rung::Summarise => Rung::Dedup,
            Rung::Sample => Rung::Summarise,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Rung::Pass => "pass",
            Rung::Dedup => "dedup",
            Rung::Summarise => "summarise",
            Rung::Sample => "sample",
        }
    }
}

/// Current verdict format version.
pub const FORMAT_VERSION: u8 = 1;

/// The 16-byte verdict (section 8, ADR 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

/// Reasons a 16-byte verdict fails to decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerdictError {
    Action(u8),
    Rung(u8),
    FormatVersion(u8),
    ReservedFlags(u16),
}

impl Verdict {
    pub const SIZE: usize = 16;

    /// Serialise little-endian (section 8 layout).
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

    /// Parse and validate (known action and rung, format version 1, reserved bits zero).
    pub fn from_bytes(b: &[u8; 16]) -> Result<Verdict, VerdictError> {
        let action = Action::from_u8(b[1]).ok_or(VerdictError::Action(b[1]))?;
        let flags = u16::from_le_bytes([b[2], b[3]]);
        if flags & !flags::DEFINED != 0 {
            return Err(VerdictError::ReservedFlags(flags));
        }
        if b[12] != FORMAT_VERSION {
            return Err(VerdictError::FormatVersion(b[12]));
        }
        let rung = Rung::from_u8(b[13]).ok_or(VerdictError::Rung(b[13]))?;
        Ok(Verdict {
            confidence: b[0],
            action,
            flags,
            suppressed: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            lag_ms: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            format_version: b[12],
            rung,
            threshold_version: u16::from_le_bytes([b[14], b[15]]),
        })
    }
}
