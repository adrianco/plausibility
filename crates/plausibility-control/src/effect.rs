//! Expected effects of actions and whether they have appeared
//! (docs/spec/control-filter.md, `stopped_too_soon`), shared by the control
//! filter and the model filter (docs/spec/model-filter.md).

use crate::contract::Direction;
use crate::signals::SignalStore;

const SEC: i64 = 1_000_000_000;
/// Baseline window before an action for its expected effect.
pub const BASELINE_NS: i64 = 60 * SEC;
/// Samples below this confidence are not used to judge effects (ADR 15:
/// low-confidence samples excluded).
pub const EFFECT_MIN_CONFIDENCE: u8 = 192;
/// Window of the most recent samples used to judge whether an effect has
/// appeared.
pub const EFFECT_WINDOW_NS: i64 = 30 * SEC;

/// Expected effect of an earlier action, as of now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectState {
    Appeared,
    /// Too few readings since the action to judge.
    NotYet,
    /// Enough trustworthy readings, and the signal has not moved.
    Absent,
    /// No baseline, or only low-confidence readings.
    Unknown,
}

/// An action's expected effect on one signal, with the signal's baseline
/// when the action was taken.
#[derive(Clone, Debug, PartialEq)]
pub struct ExpectedEffect {
    pub signal: String,
    pub zone: String,
    pub direction: Direction,
    /// Relative change expected (0.3 = 30 %).
    pub magnitude: f64,
    pub deadline_ns: i64,
    /// Mean of confident samples in the [`BASELINE_NS`] before the action.
    pub baseline: Option<f64>,
}

/// Mean of confident samples of a signal in the [`BASELINE_NS`] before `at`.
pub fn baseline(signals: &SignalStore, signal: &str, zone: &str, at: i64) -> Option<f64> {
    signals
        .mean(signal, zone, at - BASELINE_NS, at, EFFECT_MIN_CONFIDENCE)
        .map(|(m, _)| m)
}

/// Whether an effect expected from an action at `action_at` has appeared by
/// `now`, judged on the most recent [`EFFECT_WINDOW_NS`] since the action:
/// appeared when the mean of confident samples has moved from the baseline
/// by at least the magnitude in the direction; not yet or absent when it has
/// not (three samples needed for absent); unknown without a baseline or with
/// only low-confidence samples.
pub fn judge(signals: &SignalStore, e: &ExpectedEffect, action_at: i64, now: i64) -> EffectState {
    let (sig, zone, dir, mag) = (&e.signal, &e.zone, e.direction, e.magnitude);
    let from = (action_at + 1).max(now - EFFECT_WINDOW_NS);
    let any = signals.mean(sig, zone, from, now, 0).map_or(0, |(_, n)| n);
    let Some(base) = e.baseline.filter(|b| *b != 0.0) else {
        return EffectState::Unknown;
    };
    match signals.mean(sig, zone, from, now, EFFECT_MIN_CONFIDENCE) {
        Some((post, n)) => {
            let change = (post - base) / base.abs();
            let moved = match dir {
                Direction::Down => change <= -mag,
                Direction::Up => change >= mag,
                Direction::None => false,
            };
            if moved {
                EffectState::Appeared
            } else if n < 3 && any < 3 {
                EffectState::NotYet
            } else {
                EffectState::Absent
            }
        }
        // Readings exist but none is trustworthy: the effect cannot be
        // judged (a missing-inputs problem for the model filter).
        None if any > 0 => EffectState::Unknown,
        None => EffectState::NotYet,
    }
}
