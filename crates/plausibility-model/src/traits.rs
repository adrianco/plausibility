//! The two ruVector-backed parts of the model filter, behind traits (ADR 10)
//! so either can be replaced without touching the checks.

/// Contradiction between declared expectations and observations.
pub trait Contradiction {
    /// Add expectation `id` (normalised expected change 1) and its
    /// observation `x` (normalised achieved change), related to each other,
    /// and return the residual energy of the relation.
    fn judge(&mut self, id: u64, x: f64) -> f64;
    /// Remove an expectation and its observation.
    fn forget(&mut self, id: u64);
}

/// Number of candidate signals per target an outcome records.
pub const CANDIDATES: usize = 3;

/// Expected effects learned from action and outcome pairs.
pub trait EffectLearner {
    /// Record the outcome of an action of kind `key` (controller, action and
    /// component kind): the relative change of each candidate signal,
    /// clamped to `[-1, 1]`.
    fn record(&mut self, key: &str, changes: [f32; CANDIDATES]);
    /// The learned effect of `key`, if there is enough evidence: candidate
    /// index, sign (`1` up, `-1` down) and magnitude.
    fn expect(&mut self, key: &str) -> Option<(usize, i8, f64)>;
    /// Outcomes recorded.
    fn recorded(&self) -> u64;
}
