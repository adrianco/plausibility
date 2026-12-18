//! Shared stream and corpus formats for the plausibility filter
//! (`docs/spec/formats.md`, version 1).
//!
//! - [`InputRecord`] for `input.jsonl` (config, sample, tick, flush)
//! - [`OutputRecord`] for `output.jsonl` / `expected.jsonl` (sample, run, summary, missing)
//! - [`TruthRecord`] for `truth.jsonl` (series, edge, injection, action, plus extensions)
//! - [`ScoreReport`] for `score.json`
//! - [`ControlVerdict`] for `control.jsonl` (control filter, docs/spec/control-filter.md)
//!
//! [`compare_outputs`] implements the conformance comparison: parsed records,
//! field by field, f64 by bit pattern with all NaNs equal.

pub mod compare;
pub mod control;
pub mod encoding;
pub mod input;
pub mod io;
pub mod latency;
pub mod model;
pub mod output;
pub mod truth;

pub use compare::{Divergence, compare_outputs, diff_output_record, input_records_equal};
pub use control::{ControlDecision, ControlVerdict, GateReceipt, VerdictSource, control_flags};
pub use encoding::{SeriesId, f64_bits_eq, format_f64};
pub use input::{
    ClassId, InputRecord, InputSample, MetricKind, SeriesConfig, SeriesOverride, ThresholdTable,
};
pub use io::{CorpusError, JsonlWriter, parse_line, read_file, read_records, to_line};
pub use model::{EffectOrigin, Expected, ModelVerdict, model_flags};
pub use output::{Action, OutputRecord, Rung, Sketch, Verdict, flags};
pub use truth::{EventScore, FalsePositive, HazardScore, ScoreReport, TruthRecord};

/// Format version written in verdicts and truth metadata.
pub const FORMAT_VERSION: u8 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_examples_parse() {
        let lines = [
            r#"{"kind":"config","threshold_version":1,"max_series":1048576,"global_budget":4294967295,"cold_enabled":false,"default":{"kind":"gauge","min":"-Inf","max":"+Inf","max_step":"+Inf","expected_interval_ns":10000000000,"stale_factor":3,"infrequent_factor":2,"lag_floor_ns":2000000000,"lag_factor":4,"future_tolerance_ns":1000000000,"budget":100,"window_ns":1000000000,"sample_keep":16,"warmup":4},"series":{"1234":{"kind":"counter","min":0}}}"#,
            r#"{"kind":"sample","series":"1234","event_ns":0,"arrival_ns":5000000,"seq":"1","value":42.0}"#,
            r#"{"kind":"tick","now_ns":20000000000}"#,
            r#"{"kind":"flush"}"#,
        ];
        for l in lines {
            let r: InputRecord = parse_line(l).unwrap();
            // The writer emits f64 config fields as floats (`0.0` for the spec's `0`).
            assert_eq!(
                to_line(&r),
                l.replace(r#""min":0}"#, r#""min":0.0}"#),
                "canonical re-encoding"
            );
        }
        let cfg: InputRecord = parse_line(lines[0]).unwrap();
        let InputRecord::Config(t) = cfg else {
            panic!()
        };
        let c = t.config_for(SeriesId(1234));
        assert_eq!(c.kind, MetricKind::Counter);
        assert_eq!(c.min, 0.0);
        assert_eq!(c.max, f64::INFINITY);

        let v = r#"{"confidence":255,"action":"pass","flags":0,"suppressed":0,"lag_ms":5,"format_version":1,"rung":"pass","threshold_version":1}"#;
        let outs = [
            format!(
                r#"{{"kind":"sample","series":"1234","event_ns":0,"arrival_ns":5000000,"seq":"1","value":42.0,"verdict":{v}}}"#
            ),
            format!(
                r#"{{"kind":"run","series":"1234","value":42.0,"count":7,"first_ns":0,"last_ns":6000000,"verdict":{v}}}"#
            ),
            format!(
                r#"{{"kind":"summary","series":"1234","count":900,"sum":15000.0,"min":1.0,"max":99.0,"last":12.0,"first_ns":0,"last_ns":999000000,"sketch":{{"zero":0,"negative":0,"nonfinite":0,"bins":[[33760,12],[33761,40]]}},"verdict":{v}}}"#
            ),
            format!(
                r#"{{"kind":"missing","series":"1234","deadline_ns":30005000000,"verdict":{v}}}"#
            ),
        ];
        for l in &outs {
            let r: OutputRecord = parse_line(l).unwrap();
            assert_eq!(&to_line(&r), l);
        }
        // `1.5e4` in the spec example parses to the same value.
        let r: OutputRecord = parse_line(&outs[2].replace("15000.0", "1.5e4")).unwrap();
        let r2: OutputRecord = parse_line(&outs[2]).unwrap();
        assert!(diff_output_record(&r, &r2).is_none());

        let truth = [
            r#"{"kind":"series","series":"1234","name":"payment.requests","zone":"a","component":"payment","signal":"metric","metric_kind":"counter","expected_interval_ns":1000000000}"#,
            r#"{"kind":"edge","from":"api","to":"payment","relation":"calls"}"#,
            r#"{"kind":"injection","id":7,"hazard":"missing","series":["1234"],"start_ns":60000000000,"end_ns":90000000000,"params":{}}"#,
            r#"{"kind":"action","controller":"autoscaler","action":"scale_in","target":"payment.a","at_ns":120000000000}"#,
        ];
        for l in truth {
            let r: TruthRecord = parse_line(l).unwrap();
            assert_eq!(to_line(&r), l);
        }
        let s = r#"{"scenario":"single-missing","seed":1,"hazards":{"missing":{"injections":4,"detected":4,"detection_rate":1.0,"ttd_ms_p50":3000,"ttd_ms_max":3100}},"false_positive":{"flagged_samples":0,"clean_samples":120000,"rate":0.0},"unchecked_samples":0}"#;
        let r: ScoreReport = parse_line(s).unwrap();
        assert_eq!(to_line(&r), s);
    }

    #[test]
    fn special_values() {
        for (v, s) in [
            (f64::NAN, "\"NaN\""),
            (f64::INFINITY, "\"+Inf\""),
            (f64::NEG_INFINITY, "\"-Inf\""),
            (-0.0, "-0.0"),
            (0.0, "0.0"),
            (0.1, "0.1"),
            (1e300, "1e+300"),
            (5e-324, "5e-324"),
        ] {
            assert_eq!(format_f64(v), s);
            let line = format!(
                r#"{{"kind":"sample","series":"18446744073709551615","event_ns":-1,"arrival_ns":0,"seq":"0","value":{s}}}"#
            );
            let r: InputRecord = parse_line(&line).unwrap();
            let InputRecord::Sample(x) = r else { panic!() };
            assert!(f64_bits_eq(x.value, v));
            assert_eq!(x.series, SeriesId(u64::MAX));
            assert_eq!(to_line(&r), line);
        }
        assert!(parse_line::<InputRecord>(r#"{"kind":"sample","series":"1x","event_ns":0,"arrival_ns":0,"seq":"0","value":1.0}"#).is_err());
        assert!(parse_line::<InputRecord>(r#"{"kind":"sample","series":"1","event_ns":0,"arrival_ns":0,"seq":"0","value":"inf"}"#).is_err());
    }

    #[test]
    fn revision_6_input_records() {
        let lines = [
            r#"{"kind":"sample","series":"1234","event_ns":0,"arrival_ns":5000000,"seq":"1","value":42.0,"start_ns":-3600000000000,"class":2}"#,
            r#"{"kind":"retire","series":"1234"}"#,
        ];
        for l in lines {
            let r: InputRecord = parse_line(l).unwrap();
            assert_eq!(to_line(&r), l);
        }
        let t: InputRecord = parse_line(
            r#"{"kind":"config","threshold_version":1,"max_series":8,"global_budget":4294967295,"cold_enabled":false,"default":{"kind":"gauge","min":"-Inf","max":"+Inf","max_step":"+Inf","expected_interval_ns":10000000000,"stale_factor":3,"infrequent_factor":2,"lag_floor_ns":2000000000,"lag_factor":4,"future_tolerance_ns":1000000000,"budget":100,"window_ns":1000000000,"sample_keep":16,"warmup":4},"series":{"5":{"budget":1}},"classes":{"2":{"kind":"counter"}}}"#,
        )
        .unwrap();
        let InputRecord::Config(t) = t else { panic!() };
        assert_eq!(t.config_for_class(SeriesId(9), 2).kind, MetricKind::Counter);
        assert_eq!(t.config_for_class(SeriesId(9), 3).kind, MetricKind::Gauge);
        // A per-series entry wins over the class.
        assert_eq!(t.config_for_class(SeriesId(5), 2).kind, MetricKind::Gauge);
        assert_eq!(t.config_for_class(SeriesId(5), 2).budget, 1);
    }

    #[test]
    fn verdict_bytes() {
        let v = Verdict {
            confidence: 255,
            action: Action::Summarise,
            flags: 0x0801,
            suppressed: 7,
            lag_ms: 5,
            format_version: 1,
            rung: Rung::Summarise,
            threshold_version: 3,
        };
        assert_eq!(
            v.to_bytes(),
            [255, 3, 1, 8, 7, 0, 0, 0, 5, 0, 0, 0, 1, 2, 3, 0]
        );
    }
}
