//! Conversions between the corpus formats, `plausibility-core` and the
//! message tuples.

use crate::protocol::{F, RecTuple, kind};
use plausibility_core as pc;
use plausibility_corpus::{InputSample, MetricKind, OutputRecord, ThresholdTable};

fn metric_kind(k: MetricKind) -> pc::Kind {
    match k {
        MetricKind::Gauge => pc::Kind::Gauge,
        MetricKind::Counter => pc::Kind::Counter,
        MetricKind::Delta => pc::Kind::Delta,
    }
}

fn series_config(c: &plausibility_corpus::SeriesConfig) -> pc::SeriesConfig {
    pc::SeriesConfig {
        kind: metric_kind(c.kind),
        min: c.min,
        max: c.max,
        max_step: c.max_step,
        expected_interval_ns: c.expected_interval_ns,
        stale_factor: c.stale_factor,
        infrequent_factor: c.infrequent_factor,
        lag_floor_ns: c.lag_floor_ns,
        lag_factor: c.lag_factor,
        future_tolerance_ns: c.future_tolerance_ns,
        budget: c.budget,
        window_ns: c.window_ns,
        sample_keep: c.sample_keep,
        warmup: c.warmup,
    }
}

/// Build a core threshold table from an input-stream `config` line.
pub fn table(t: &ThresholdTable) -> Result<pc::ThresholdTable, pc::ConfigError> {
    let mut b = pc::ThresholdTable::builder(t.threshold_version)
        .max_series(t.max_series as usize)
        .global_budget(t.global_budget)
        .cold_enabled(t.cold_enabled)
        .default_config(series_config(&t.default));
    for (id, o) in &t.series {
        b = b.series_entry(
            id.0,
            pc::SeriesEntry {
                config: series_config(&t.default.with(o)),
                cold_flags: o.cold_flags.unwrap_or(0),
                cold_valid_until_ns: o.cold_valid_until_ns.unwrap_or(i64::MIN),
            },
        );
    }
    for (c, o) in &t.classes {
        b = b.class(c.0, series_config(&t.default.with(o)));
    }
    // Template clusters (hot-path.md section 2.2b, revision 7).
    for (id, c) in &t.clusters {
        b = b.cluster(id.0, *c);
    }
    b.build()
}

pub fn sample(s: &InputSample) -> pc::Sample {
    pc::Sample {
        series: s.series.0,
        event_ns: s.event_ns,
        arrival_ns: s.arrival_ns,
        seq: s.seq,
        value: s.value,
        start_ns: s.start_ns,
        class: s.class,
    }
}

/// Core record to tuple, with the series index already resolved.
pub fn core_record(idx: u32, r: &pc::Record) -> RecTuple {
    let v = r.verdict();
    let (k, t0, t1, val, min, max) = match r {
        pc::Record::Sample { sample, .. } => (
            kind::SAMPLE,
            sample.arrival_ns,
            sample.arrival_ns,
            Some(sample.value),
            None,
            None,
        ),
        pc::Record::Run(x) => (kind::RUN, x.first_ns, x.last_ns, Some(x.value), None, None),
        pc::Record::Summary(x) => (
            kind::SUMMARY,
            x.first_ns,
            x.last_ns,
            Some(x.last),
            Some(x.min),
            Some(x.max),
        ),
        pc::Record::Missing(x) => (
            kind::MISSING,
            x.deadline_ns,
            x.deadline_ns,
            None,
            None,
            None,
        ),
    };
    RecTuple(
        idx,
        k,
        t0,
        t1,
        val.map(F),
        v.confidence,
        v.action as u8,
        v.flags,
        v.suppressed,
        v.rung as u8,
        v.lag_ms,
        min.map(F),
        max.map(F),
    )
}

/// Recorded output record to tuple.
pub fn output_record(idx: u32, r: &OutputRecord) -> RecTuple {
    let v = r.verdict();
    let (t0, t1) = r.time_span();
    let (k, val, min, max) = match r {
        OutputRecord::Sample { value, .. } => (kind::SAMPLE, Some(*value), None, None),
        OutputRecord::Run { value, .. } => (kind::RUN, Some(*value), None, None),
        OutputRecord::Summary { last, min, max, .. } => {
            (kind::SUMMARY, Some(*last), Some(*min), Some(*max))
        }
        OutputRecord::Missing { .. } => (kind::MISSING, None, None, None),
    };
    RecTuple(
        idx,
        k,
        t0,
        t1,
        val.map(F),
        v.confidence,
        v.action as u8,
        v.flags,
        v.suppressed,
        v.rung as u8,
        v.lag_ms,
        min.map(F),
        max.map(F),
    )
}
