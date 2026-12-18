//! A run to visualise: input stream, ground truth and (optionally) a
//! recorded filter output, plus the derived series index and truth schedule.

use crate::protocol::{ControllerMeta, EdgeMeta, Layers, Meta, Note, SeriesMeta, TruthEvent};
use plausibility_corpus::latency::LatencyWindow;
use plausibility_corpus::{
    ControlVerdict, InputRecord, ModelVerdict, OutputRecord, TruthRecord, read_file, read_records,
};
use plausibility_sim::Scenario;
use std::collections::HashMap;
use std::io::BufReader;
use std::path::{Path, PathBuf};

/// Output file names looked for in a run directory, in order of preference.
pub const OUTPUT_NAMES: [&str; 3] = ["output.jsonl", "lean.jsonl", "expected.jsonl"];

/// Input file names looked for in a run directory, in order of preference:
/// `plausibility-cold run` writes `input-cold.jsonl`, the simulator's input
/// with the cold path's published tables interleaved.
pub const INPUT_NAMES: [&str; 2] = ["input-cold.jsonl", "input.jsonl"];

/// Control filter verdicts (`plausibility-control run`).
pub const CONTROL_NAME: &str = "control.jsonl";
/// Model filter verdicts (`plausibility-model run`; `ModelVerdict` in
/// plausibility-corpus, docs/spec/model-filter.md).
pub const MODEL_NAME: &str = "model.jsonl";
/// Canary failures (`plausibility-cold run`).
pub const CANARY_NAME: &str = "canaries.jsonl";

/// A canary failure line of `canaries.jsonl`.
#[derive(Clone, Debug, PartialEq)]
pub struct CanaryLine {
    pub series: u64,
    pub at_ns: i64,
    pub failure: String,
    pub path: String,
}

fn read_values(p: &Path) -> Result<Vec<serde_json::Value>, String> {
    read_file(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn canary_line(v: &serde_json::Value) -> Option<CanaryLine> {
    let series = match &v["series"] {
        serde_json::Value::String(s) => s.parse().ok()?,
        n => n.as_u64()?,
    };
    Some(CanaryLine {
        series,
        at_ns: v["at_ns"].as_i64()?,
        failure: v["failure"].as_str().unwrap_or("?").to_string(),
        path: v["path"].as_str().unwrap_or("").to_string(),
    })
}

/// The optional layers of a run directory.
#[derive(Default)]
pub struct LayerFiles {
    pub control: Vec<ControlVerdict>,
    pub model: Vec<ModelVerdict>,
    pub canaries: Vec<CanaryLine>,
}

/// Read the optional layer files of a run directory: control verdicts,
/// model records and canary failures, each sorted by time (stable).
pub fn load_layers(dir: &Path) -> Result<LayerFiles, String> {
    let p = dir.join(CONTROL_NAME);
    let mut control: Vec<ControlVerdict> = if p.is_file() {
        read_file(&p).map_err(|e| format!("{}: {e}", p.display()))?
    } else {
        Vec::new()
    };
    control.sort_by_key(|v| v.at_ns);
    let p = dir.join(MODEL_NAME);
    let mut model: Vec<ModelVerdict> = if p.is_file() {
        read_file(&p).map_err(|e| format!("{}: {e}", p.display()))?
    } else {
        Vec::new()
    };
    model.sort_by_key(|v| v.at_ns);
    let p = dir.join(CANARY_NAME);
    let mut canaries: Vec<CanaryLine> = if p.is_file() {
        read_values(&p)?.iter().filter_map(canary_line).collect()
    } else {
        Vec::new()
    };
    canaries.sort_by_key(|c| c.at_ns);
    Ok(LayerFiles {
        control,
        model,
        canaries,
    })
}

pub struct RunData {
    pub scenario: String,
    pub description: String,
    pub seed: u64,
    pub duration_ns: i64,
    /// Where the data came from (directory or `scenario.toml seed N`).
    pub source: String,
    pub input: Vec<InputRecord>,
    pub truth: Vec<TruthRecord>,
    /// Recorded filter output; `None` means compute verdicts in-process.
    pub output: Option<Vec<OutputRecord>>,
    /// Control verdicts, model records and canary failures, in time order
    /// (each empty when not recorded).
    pub layers: LayerFiles,
    /// Narrative notes and the report the scenario was written from.
    pub notes: Vec<Note>,
    pub source_url: String,
    /// Hot-path `observe()` timings measured when `output.jsonl` was
    /// produced (`latency.jsonl`), in time order; empty when not recorded.
    pub latency: Vec<LatencyWindow>,
}

/// Timings recorded with `output.jsonl` by `plausibility-cold run`.
pub const LATENCY_NAME: &str = "latency.jsonl";

fn notes_of(sc: &Scenario) -> Vec<Note> {
    let mut v: Vec<Note> = sc
        .notes
        .iter()
        .map(|n| Note {
            t_ns: (n.at_s * 1e9) as i64,
            text: n.text.clone(),
        })
        .collect();
    v.sort_by_key(|n| n.t_ns);
    v
}

/// A run directory may hold the scenario it was simulated from, which
/// supplies the description, narrative notes and source report.
pub const SCENARIO_NAME: &str = "scenario.toml";

fn duration(truth: &[TruthRecord], input: &[InputRecord]) -> i64 {
    for r in truth {
        if let TruthRecord::Meta { duration_ns, .. } = r {
            return *duration_ns;
        }
    }
    input
        .iter()
        .filter_map(|r| match r {
            InputRecord::Sample(s) => Some(s.arrival_ns),
            InputRecord::Tick { now_ns } => Some(*now_ns),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

fn meta_of(truth: &[TruthRecord]) -> (String, u64) {
    for r in truth {
        if let TruthRecord::Meta { scenario, seed, .. } = r {
            return (scenario.clone(), *seed);
        }
    }
    (String::new(), 0)
}

impl RunData {
    /// Load a run directory: the first of [`INPUT_NAMES`] present,
    /// `truth.jsonl`, when `use_output` the first of [`OUTPUT_NAMES`]
    /// present, and the optional layers ([`load_layers`]).
    pub fn load_dir(dir: &Path, use_output: bool) -> Result<RunData, String> {
        let in_name = INPUT_NAMES
            .into_iter()
            .find(|n| dir.join(n).is_file())
            .unwrap_or("input.jsonl");
        let input: Vec<InputRecord> = read_file(dir.join(in_name))
            .map_err(|e| format!("{}/{in_name}: {e}", dir.display()))?;
        let truth: Vec<TruthRecord> = read_file(dir.join("truth.jsonl"))
            .map_err(|e| format!("{}/truth.jsonl: {e}", dir.display()))?;
        let mut output = None;
        let mut files = vec![in_name];
        if use_output {
            for n in OUTPUT_NAMES {
                let p = dir.join(n);
                if p.is_file() {
                    output = Some(read_file(&p).map_err(|e| format!("{}: {e}", p.display()))?);
                    files.push(n);
                    break;
                }
            }
        }
        let mut latency: Vec<LatencyWindow> = Vec::new();
        if files.contains(&"output.jsonl") && dir.join(LATENCY_NAME).is_file() {
            latency = read_file(dir.join(LATENCY_NAME))
                .map_err(|e| format!("{}/{LATENCY_NAME}: {e}", dir.display()))?;
            latency.sort_by_key(|w| w.t_ns);
            files.push(LATENCY_NAME);
        }
        let layers = load_layers(dir)?;
        for (n, present) in [
            (CONTROL_NAME, !layers.control.is_empty()),
            (MODEL_NAME, !layers.model.is_empty()),
            (CANARY_NAME, !layers.canaries.is_empty()),
        ] {
            if present {
                files.push(n);
            }
        }
        let mut source = format!("{} ({})", dir.display(), files.join(", "));
        let sc = dir.join(SCENARIO_NAME);
        let sc = if sc.is_file() {
            Some(Scenario::load(&sc)?)
        } else {
            None
        };
        let (mut scenario, seed) = meta_of(&truth);
        if sc.is_some() {
            // Published pages should not show local paths.
            source = format!("{scenario} seed {seed}, recorded {}", files.join(", "));
        }
        if scenario.is_empty() {
            scenario = dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        Ok(RunData {
            duration_ns: duration(&truth, &input),
            scenario,
            description: sc
                .as_ref()
                .map(|s| s.description.clone())
                .unwrap_or_default(),
            seed,
            source,
            input,
            truth,
            output,
            layers,
            notes: sc.as_ref().map(notes_of).unwrap_or_default(),
            source_url: sc.map(|s| s.source_url).unwrap_or_default(),
            latency,
        })
    }

    /// Run the simulator in-process into memory. Verdicts are then computed
    /// by `plausibility-core` as the run is paced.
    pub fn simulate(path: &Path, seed: Option<u64>) -> Result<RunData, String> {
        let sc = Scenario::load(path)?;
        let seed = seed.unwrap_or(sc.seed.unwrap_or(1));
        let mut inp = Vec::with_capacity(1 << 24);
        let mut tru = Vec::with_capacity(1 << 20);
        plausibility_sim::run(&sc, seed, &mut inp, &mut tru).map_err(|e| e.to_string())?;
        let input: Vec<InputRecord> = read_records(BufReader::new(&inp[..]))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("simulated input: {e}"))?;
        let truth: Vec<TruthRecord> = read_records(BufReader::new(&tru[..]))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("simulated truth: {e}"))?;
        Ok(RunData {
            duration_ns: duration(&truth, &input),
            scenario: sc.name.clone(),
            description: sc.description.clone(),
            seed,
            source: format!("{} seed {seed} (simulated in-process)", path.display()),
            input,
            truth,
            output: None,
            layers: LayerFiles::default(),
            notes: notes_of(&sc),
            source_url: sc.source_url.clone(),
            latency: Vec::new(),
        })
    }
}

/// A run prepared for streaming: series index, topology metadata, truth
/// events in time order and (for recorded output) a monotone emission clock
/// per record.
pub struct Run {
    pub data: RunData,
    pub meta: Meta,
    /// Series id to index for series declared in the truth (and any first
    /// referenced by an injection).
    pub index: HashMap<u64, u32>,
    pub truth_events: Vec<TruthEvent>,
    /// For each recorded output record, the running maximum of the record's
    /// end time in emission order: a monotone lower bound of the time it was
    /// emitted, used to interleave recorded records with the input.
    pub out_clock: Vec<i64>,
    /// Latest time of any event in the run (at least the declared duration);
    /// the streaming clock never runs past it.
    pub end_ns: i64,
    pub layers: Layers,
}

pub fn unknown_series(idx: u32, id: u64) -> SeriesMeta {
    SeriesMeta {
        idx,
        id: id.to_string(),
        name: format!("series {id}"),
        zone: "?".into(),
        component: "?".into(),
        signal: "metric".into(),
        metric_kind: "gauge".into(),
        interval_ns: 0,
    }
}

impl Run {
    pub fn new(data: RunData) -> Run {
        let mut series = Vec::new();
        let mut index = HashMap::new();
        let mut edges = Vec::new();
        let mut controllers = Vec::new();
        for r in &data.truth {
            match r {
                TruthRecord::Series {
                    series: id,
                    name,
                    zone,
                    component,
                    signal,
                    metric_kind,
                    expected_interval_ns,
                    ..
                } => {
                    if index.contains_key(&id.0) {
                        continue;
                    }
                    let idx = series.len() as u32;
                    index.insert(id.0, idx);
                    series.push(SeriesMeta {
                        idx,
                        id: id.0.to_string(),
                        name: name.clone(),
                        zone: zone.clone(),
                        component: component.clone(),
                        signal: signal.clone(),
                        metric_kind: metric_kind.clone(),
                        interval_ns: *expected_interval_ns,
                    });
                }
                TruthRecord::Edge { from, to, relation } => edges.push(EdgeMeta {
                    from: from.clone(),
                    to: to.clone(),
                    relation: relation.clone(),
                }),
                TruthRecord::Controller {
                    controller,
                    controller_kind,
                    version,
                    runbook_version,
                    ..
                } => controllers.push(ControllerMeta {
                    controller: controller.clone(),
                    controller_kind: controller_kind.clone(),
                    version: version.clone(),
                    runbook_version: runbook_version.clone(),
                }),
                _ => {}
            }
        }
        let mut truth_events = Vec::new();
        for r in &data.truth {
            match r {
                TruthRecord::Injection {
                    id,
                    hazard,
                    series: ids,
                    start_ns,
                    end_ns,
                    params,
                } => {
                    let idxs = ids
                        .iter()
                        .map(|s| {
                            *index.entry(s.0).or_insert_with(|| {
                                let idx = series.len() as u32;
                                series.push(unknown_series(idx, s.0));
                                idx
                            })
                        })
                        .collect();
                    truth_events.push(TruthEvent::Injection {
                        id: *id,
                        hazard: hazard.clone(),
                        series: idxs,
                        start_ns: *start_ns,
                        end_ns: *end_ns,
                        derived: params
                            .get("derived")
                            .and_then(|d| d.as_bool())
                            .unwrap_or(false),
                        params: params.clone(),
                    });
                }
                TruthRecord::Action {
                    controller,
                    action,
                    target,
                    at_ns,
                    params,
                } => truth_events.push(TruthEvent::Action {
                    controller: controller.clone(),
                    action: action.clone(),
                    target: target.clone(),
                    at_ns: *at_ns,
                    params: params.clone(),
                }),
                _ => {}
            }
        }
        // Stable: equal times keep file order.
        truth_events.sort_by_key(TruthEvent::time);
        let out_clock = match &data.output {
            None => Vec::new(),
            Some(out) => {
                let mut m = i64::MIN;
                out.iter()
                    .map(|r| {
                        m = m.max(r.time_span().1);
                        m
                    })
                    .collect()
            }
        };
        let last_input = data
            .input
            .iter()
            .filter_map(|r| match r {
                InputRecord::Sample(s) => Some(s.arrival_ns),
                InputRecord::Tick { now_ns } => Some(*now_ns),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let end_ns = data
            .duration_ns
            .max(last_input)
            .max(out_clock.last().copied().unwrap_or(0))
            .max(truth_events.last().map(TruthEvent::time).unwrap_or(0))
            .max(data.layers.control.last().map(|v| v.at_ns).unwrap_or(0))
            .max(data.layers.model.last().map(|v| v.at_ns).unwrap_or(0))
            .max(data.layers.canaries.last().map(|c| c.at_ns).unwrap_or(0));
        let layers = Layers {
            cold: data
                .input
                .iter()
                .any(|r| matches!(r, InputRecord::Config(t) if t.cold_enabled)),
            control: !data.layers.control.is_empty(),
            model: !data.layers.model.is_empty(),
        };
        Run {
            data,
            meta: Meta {
                series,
                edges,
                controllers,
            },
            index,
            truth_events,
            out_clock,
            end_ns,
            layers,
        }
    }

    /// Whether verdicts are computed in-process.
    pub fn computed(&self) -> bool {
        self.data.output.is_none()
    }
}

/// Resolve a name to a child directory of `root`, refusing anything that is
/// not a plain directory name.
pub fn child_dir(root: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return None;
    }
    let p = root.join(name);
    p.is_dir().then_some(p)
}
