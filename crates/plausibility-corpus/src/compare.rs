//! Conformance comparison of parsed output records (formats.md: f64 compared
//! by bit pattern, all NaNs equal).

use crate::encoding::{f64_bits_eq, format_f64};
use crate::input::InputRecord;
use crate::io::to_line;
use crate::output::{OutputRecord, Sketch, Verdict};
use std::fmt;

/// The first point at which two output streams differ.
#[derive(Clone, Debug, PartialEq)]
pub struct Divergence {
    /// 0-based record index (line number minus one for files without blank lines).
    pub index: usize,
    /// Dotted path of the first differing field, or `<length>` / `kind`.
    pub field: String,
    pub left: Option<String>,
    pub right: Option<String>,
    /// Up to three records preceding the divergence (from the left stream).
    pub context: Vec<String>,
}

impl fmt::Display for Divergence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "outputs diverge at record {} (line {}), field `{}`",
            self.index,
            self.index + 1,
            self.field
        )?;
        for c in &self.context {
            writeln!(f, "    {c}")?;
        }
        writeln!(
            f,
            "  < {}",
            self.left.as_deref().unwrap_or("<end of stream>")
        )?;
        write!(
            f,
            "  > {}",
            self.right.as_deref().unwrap_or("<end of stream>")
        )
    }
}

fn diff_f64(field: &str, a: f64, b: f64) -> Option<String> {
    if f64_bits_eq(a, b) {
        None
    } else {
        Some(format!("{field} ({} vs {})", format_f64(a), format_f64(b)))
    }
}

fn diff_eq<T: PartialEq + fmt::Debug>(field: &str, a: &T, b: &T) -> Option<String> {
    if a == b {
        None
    } else {
        Some(format!("{field} ({a:?} vs {b:?})"))
    }
}

fn diff_verdict(a: &Verdict, b: &Verdict) -> Option<String> {
    diff_eq("verdict.confidence", &a.confidence, &b.confidence)
        .or_else(|| diff_eq("verdict.action", &a.action, &b.action))
        .or_else(|| diff_eq("verdict.flags", &a.flags, &b.flags))
        .or_else(|| diff_eq("verdict.suppressed", &a.suppressed, &b.suppressed))
        .or_else(|| diff_eq("verdict.lag_ms", &a.lag_ms, &b.lag_ms))
        .or_else(|| {
            diff_eq(
                "verdict.format_version",
                &a.format_version,
                &b.format_version,
            )
        })
        .or_else(|| diff_eq("verdict.rung", &a.rung, &b.rung))
        .or_else(|| {
            diff_eq(
                "verdict.threshold_version",
                &a.threshold_version,
                &b.threshold_version,
            )
        })
}

fn diff_sketch(a: &Sketch, b: &Sketch) -> Option<String> {
    diff_eq("sketch.zero", &a.zero, &b.zero)
        .or_else(|| diff_eq("sketch.negative", &a.negative, &b.negative))
        .or_else(|| diff_eq("sketch.nonfinite", &a.nonfinite, &b.nonfinite))
        .or_else(|| diff_eq("sketch.bins", &a.bins, &b.bins))
}

/// Compare two output records; `None` if equal, else a description of the
/// first differing field.
pub fn diff_output_record(a: &OutputRecord, b: &OutputRecord) -> Option<String> {
    use OutputRecord as O;
    match (a, b) {
        (
            O::Sample {
                series: s1,
                event_ns: e1,
                arrival_ns: a1,
                seq: q1,
                value: v1,
                verdict: d1,
            },
            O::Sample {
                series: s2,
                event_ns: e2,
                arrival_ns: a2,
                seq: q2,
                value: v2,
                verdict: d2,
            },
        ) => diff_eq("series", s1, s2)
            .or_else(|| diff_eq("event_ns", e1, e2))
            .or_else(|| diff_eq("arrival_ns", a1, a2))
            .or_else(|| diff_eq("seq", q1, q2))
            .or_else(|| diff_f64("value", *v1, *v2))
            .or_else(|| diff_verdict(d1, d2)),
        (
            O::Run {
                series: s1,
                value: v1,
                count: c1,
                first_ns: f1,
                last_ns: l1,
                verdict: d1,
            },
            O::Run {
                series: s2,
                value: v2,
                count: c2,
                first_ns: f2,
                last_ns: l2,
                verdict: d2,
            },
        ) => diff_eq("series", s1, s2)
            .or_else(|| diff_f64("value", *v1, *v2))
            .or_else(|| diff_eq("count", c1, c2))
            .or_else(|| diff_eq("first_ns", f1, f2))
            .or_else(|| diff_eq("last_ns", l1, l2))
            .or_else(|| diff_verdict(d1, d2)),
        (
            O::Summary {
                series: s1,
                count: c1,
                sum: u1,
                min: n1,
                max: x1,
                last: t1,
                first_ns: f1,
                last_ns: l1,
                sketch: k1,
                verdict: d1,
            },
            O::Summary {
                series: s2,
                count: c2,
                sum: u2,
                min: n2,
                max: x2,
                last: t2,
                first_ns: f2,
                last_ns: l2,
                sketch: k2,
                verdict: d2,
            },
        ) => diff_eq("series", s1, s2)
            .or_else(|| diff_eq("count", c1, c2))
            .or_else(|| diff_f64("sum", *u1, *u2))
            .or_else(|| diff_f64("min", *n1, *n2))
            .or_else(|| diff_f64("max", *x1, *x2))
            .or_else(|| diff_f64("last", *t1, *t2))
            .or_else(|| diff_eq("first_ns", f1, f2))
            .or_else(|| diff_eq("last_ns", l1, l2))
            .or_else(|| diff_sketch(k1, k2))
            .or_else(|| diff_verdict(d1, d2)),
        (
            O::Missing {
                series: s1,
                deadline_ns: t1,
                verdict: d1,
            },
            O::Missing {
                series: s2,
                deadline_ns: t2,
                verdict: d2,
            },
        ) => diff_eq("series", s1, s2)
            .or_else(|| diff_eq("deadline_ns", t1, t2))
            .or_else(|| diff_verdict(d1, d2)),
        _ => Some(format!("kind ({} vs {})", a.kind_str(), b.kind_str())),
    }
}

/// Compare two output streams record by record. Returns the first divergence,
/// or `None` if they are identical under the conformance rules.
pub fn compare_outputs(a: &[OutputRecord], b: &[OutputRecord]) -> Option<Divergence> {
    let n = a.len().max(b.len());
    for i in 0..n {
        let field = match (a.get(i), b.get(i)) {
            (Some(x), Some(y)) => diff_output_record(x, y),
            _ => Some("<length>".to_string()),
        };
        if let Some(field) = field {
            let lo = i.saturating_sub(3);
            return Some(Divergence {
                index: i,
                field,
                left: a.get(i).map(to_line),
                right: b.get(i).map(to_line),
                context: a[lo..i.min(a.len())].iter().map(to_line).collect(),
            });
        }
    }
    None
}

/// Bit-exact equality of input records (used by round-trip tests).
pub fn input_records_equal(a: &InputRecord, b: &InputRecord) -> bool {
    match (a, b) {
        (InputRecord::Sample(x), InputRecord::Sample(y)) => {
            x.series == y.series
                && x.event_ns == y.event_ns
                && x.arrival_ns == y.arrival_ns
                && x.seq == y.seq
                && f64_bits_eq(x.value, y.value)
                && x.start_ns == y.start_ns
                && x.class == y.class
        }
        (InputRecord::Config(x), InputRecord::Config(y)) => {
            // Serialised form is canonical (NaN is never a config value).
            to_line(x) == to_line(y)
        }
        _ => a == b,
    }
}
