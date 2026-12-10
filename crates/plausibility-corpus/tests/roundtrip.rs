//! Round-trip property tests: random records, including every awkward f64
//! (random bit patterns, NaN payloads, subnormals, signed zeros, infinities,
//! u64 extremes), survive write -> parse with identical bits.

use plausibility_corpus::*;

/// Small self-contained PRNG (SplitMix64) so the tests need no `rand`.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn f64(&mut self) -> f64 {
        match self.below(12) {
            0 => f64::NAN,
            1 => f64::from_bits(0x7ff0_0000_0000_0001 | (self.next() & 0x000f_ffff_ffff_ffff)), // NaN payload
            2 => f64::INFINITY,
            3 => f64::NEG_INFINITY,
            4 => -0.0,
            5 => 0.0,
            6 => f64::from_bits(self.next() & 0x000f_ffff_ffff_ffff), // subnormal
            7 => (self.below(1_000_000) as f64) / 100.0,
            8 => f64::MAX,
            9 => f64::MIN_POSITIVE,
            _ => {
                let b = self.next();
                f64::from_bits(b)
            }
        }
    }
    fn u64(&mut self) -> u64 {
        match self.below(4) {
            0 => 0,
            1 => u64::MAX,
            2 => self.below(1000),
            _ => self.next(),
        }
    }
    fn i64(&mut self) -> i64 {
        match self.below(4) {
            0 => 0,
            1 => -(self.below(1 << 40) as i64),
            2 => (1i64 << 53) - 1,
            _ => self.below(1 << 52) as i64,
        }
    }
    fn verdict(&mut self) -> Verdict {
        let actions = [
            Action::Pass,
            Action::Annotate,
            Action::Dedup,
            Action::Summarise,
            Action::Sample,
            Action::Missing,
        ];
        let rungs = [Rung::Pass, Rung::Dedup, Rung::Summarise, Rung::Sample];
        Verdict {
            confidence: self.next() as u8,
            action: actions[self.below(6) as usize],
            flags: self.next() as u16 & 0x0fff,
            suppressed: self.next() as u32,
            lag_ms: self.next() as u32,
            format_version: 1,
            rung: rungs[self.below(4) as usize],
            threshold_version: self.next() as u16,
        }
    }
    fn output(&mut self) -> OutputRecord {
        let series = SeriesId(self.u64());
        match self.below(4) {
            0 => OutputRecord::Sample {
                series,
                event_ns: self.i64(),
                arrival_ns: self.i64(),
                seq: self.u64(),
                value: self.f64(),
                verdict: self.verdict(),
            },
            1 => OutputRecord::Run {
                series,
                value: self.f64(),
                count: self.below(1 << 40),
                first_ns: self.i64(),
                last_ns: self.i64(),
                verdict: self.verdict(),
            },
            2 => {
                let nb = self.below(65) as usize;
                let mut bins: Vec<(u16, u32)> = (0..nb)
                    .map(|_| (self.next() as u16, self.next() as u32))
                    .collect();
                bins.sort();
                OutputRecord::Summary {
                    series,
                    count: self.below(1 << 40),
                    sum: self.f64(),
                    min: self.f64(),
                    max: self.f64(),
                    last: self.f64(),
                    first_ns: self.i64(),
                    last_ns: self.i64(),
                    sketch: Sketch {
                        zero: self.next() as u32,
                        negative: self.next() as u32,
                        nonfinite: self.next() as u32,
                        bins,
                    },
                    verdict: self.verdict(),
                }
            }
            _ => OutputRecord::Missing {
                series,
                deadline_ns: self.i64(),
                verdict: self.verdict(),
            },
        }
    }
}

#[test]
fn output_records_round_trip() {
    let mut rng = Rng(1);
    let recs: Vec<OutputRecord> = (0..20_000).map(|_| rng.output()).collect();
    let mut w = JsonlWriter::new(Vec::new());
    for r in &recs {
        w.write(r).unwrap();
    }
    let bytes = w.into_inner();
    let back: Vec<OutputRecord> = read_records(&bytes[..]).collect::<Result<_, _>>().unwrap();
    assert_eq!(compare_outputs(&recs, &back), None);
    // Re-serialisation is a fixed point.
    let mut w2 = JsonlWriter::new(Vec::new());
    for r in &back {
        w2.write(r).unwrap();
    }
    assert_eq!(bytes, w2.into_inner());
}

#[test]
fn input_records_round_trip() {
    let mut rng = Rng(2);
    let mut recs = vec![InputRecord::Config(ThresholdTable::default())];
    let mut t = ThresholdTable::default();
    for k in [1u32, 2, 7, u32::MAX] {
        t.classes.insert(
            ClassId(k),
            SeriesOverride {
                kind: Some(MetricKind::Delta),
                budget: Some(k),
                ..Default::default()
            },
        );
    }
    for _ in 0..50 {
        let id = SeriesId(rng.u64());
        t.series.insert(
            id,
            SeriesOverride {
                kind: Some(MetricKind::Counter),
                min: Some(rng.f64()).filter(|v| !v.is_nan()),
                max_step: Some(f64::INFINITY),
                budget: Some(rng.next() as u32),
                cold_flags: if rng.below(2) == 0 {
                    Some(0x0302)
                } else {
                    None
                },
                ..Default::default()
            },
        );
    }
    recs.push(InputRecord::Config(t));
    for _ in 0..20_000 {
        recs.push(match rng.below(10) {
            0 => InputRecord::Tick { now_ns: rng.i64() },
            1 => InputRecord::Flush,
            2 => InputRecord::Retire {
                series: SeriesId(rng.u64()),
            },
            _ => InputRecord::Sample(InputSample {
                series: SeriesId(rng.u64()),
                event_ns: rng.i64(),
                arrival_ns: rng.i64(),
                seq: rng.u64(),
                value: rng.f64(),
                start_ns: if rng.below(2) == 0 { 0 } else { rng.i64() },
                class: if rng.below(2) == 0 {
                    0
                } else {
                    rng.next() as u32
                },
            }),
        });
    }
    let text: String = recs.iter().map(|r| to_line(r) + "\n").collect();
    let back: Vec<InputRecord> = read_records(text.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(recs.len(), back.len());
    for (a, b) in recs.iter().zip(&back) {
        assert!(
            input_records_equal(a, b),
            "{} != {}",
            to_line(a),
            to_line(b)
        );
    }
}

#[test]
fn compare_finds_first_divergence() {
    let mut rng = Rng(3);
    let a: Vec<OutputRecord> = (0..1000).map(|_| rng.output()).collect();
    // NaN payload differences are not divergences.
    let mut b = a.clone();
    for r in &mut b {
        if let OutputRecord::Sample { value, .. } = r
            && value.is_nan()
        {
            *value = f64::from_bits(0x7ff8_0000_0000_dead);
        }
    }
    assert_eq!(compare_outputs(&a, &b), None);
    // Signed zero is a divergence.
    let mut c = a.clone();
    c[700] = OutputRecord::Missing {
        series: SeriesId(1),
        deadline_ns: 0,
        verdict: rng.verdict(),
    };
    let mut d = c.clone();
    let mut e = c.clone();
    d[500] = OutputRecord::Run {
        series: SeriesId(9),
        value: 0.0,
        count: 1,
        first_ns: 0,
        last_ns: 0,
        verdict: rng.verdict(),
    };
    e[500] = d[500].clone();
    if let OutputRecord::Run { value, .. } = &mut e[500] {
        *value = -0.0;
    }
    let div = compare_outputs(&d, &e).unwrap();
    assert_eq!(div.index, 500);
    assert!(div.field.starts_with("value"), "{}", div.field);
    assert_eq!(div.context.len(), 3);
    // Length mismatch.
    let div = compare_outputs(&a, &a[..999]).unwrap();
    assert_eq!((div.index, div.field.as_str()), (999, "<length>"));
    // Truncated record at the end.
    let div = compare_outputs(&c, &a).unwrap();
    assert_eq!(div.index, 700);
    let _ = format!("{div}");
}

#[test]
fn truth_and_score_round_trip() {
    let recs = vec![
        TruthRecord::Meta {
            scenario: "x".into(),
            seed: 1,
            duration_ns: 5,
            format_version: 1,
        },
        TruthRecord::Series {
            series: SeriesId(u64::MAX),
            name: "payment.latency_ms".into(),
            zone: "a".into(),
            component: "payment".into(),
            signal: "metric".into(),
            metric_kind: "gauge".into(),
            expected_interval_ns: 1_000_000_000,
            attrs: [("unit".to_string(), "ms".to_string())]
                .into_iter()
                .collect(),
        },
        TruthRecord::Injection {
            id: 3,
            hazard: "corrupt".into(),
            series: vec![SeriesId(1), SeriesId(2)],
            start_ns: 1,
            end_ns: 2,
            params: serde_json::json!({"mode":"nan"}),
        },
        TruthRecord::Action {
            controller: "a".into(),
            action: "b".into(),
            target: "c".into(),
            at_ns: 4,
            params: serde_json::Value::Null,
        },
        TruthRecord::Log {
            at_ns: 0,
            zone: "a".into(),
            component: "api".into(),
            series: SeriesId(5),
            template_id: 2,
            severity: "ERROR".into(),
            body: "upstream timeout".into(),
            count: 9,
        },
    ];
    for r in recs {
        let l = to_line(&r);
        let back: TruthRecord = parse_line(&l).unwrap();
        assert_eq!(back, r);
        assert_eq!(to_line(&back), l);
    }
}
