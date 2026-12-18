// Message schema; mirrors crates/plausibility-viz/src/protocol.rs.

/** f64 as a JSON number or "NaN" / "+Inf" / "-Inf". */
export type F = number | "NaN" | "+Inf" | "-Inf";

export function num(v: F | null | undefined): number {
  if (v === null || v === undefined) return NaN;
  if (typeof v === "number") return v;
  if (v === "+Inf") return Infinity;
  if (v === "-Inf") return -Infinity;
  return NaN;
}

export interface SeriesMeta {
  idx: number;
  id: string;
  name: string;
  zone: string;
  component: string;
  signal: string;
  metric_kind: string;
  interval_ns: number;
}
export interface EdgeMeta { from: string; to: string; relation: string }
export interface ControllerMeta { controller: string; controller_kind: string; version: string; runbook_version: string }

/** [series idx, event_ns, arrival_ns, value] */
export type InTuple = [number, number, number, F];
/** [series idx, kind, t0, t1, value, confidence, action, flags, suppressed, rung, lag_ms, min, max] */
export type RecTuple = [number, number, number, number, F | null, number, number, number, number, number, number, F | null, F | null];
/** [series idx, t_ns, rung] */
export type RungTuple = [number, number, number];

export interface InjectionEvent {
  k: "injection"; id: number; hazard: string; series: number[]; start_ns: number; end_ns: number; derived: boolean;
  params: Record<string, unknown>;
}
export interface ActionEvent {
  k: "action"; controller: string; action: string; target: string; at_ns: number; params: Record<string, unknown> | null;
}
export type TruthEvent = InjectionEvent | ActionEvent;

export interface Batch {
  type: "batch"; t: number; ff?: boolean; ns?: SeriesMeta[]; tr: TruthEvent[]; s: InTuple[]; r: RecTuple[]; g: RungTuple[];
  /** Protocol 2: cold-flag changes, canary failures, control verdicts, model verdicts. */
  c?: ColdTuple[]; cn?: CanaryEvent[]; cv?: ControlVerdict[]; mv?: ModelVerdict[];
}
export interface Latency {
  /** Calls per octave [2^i, 2^(i+1)) ns. */
  buckets: number[]; count: number; min_ns: number; mean_ns: number; p50_ns: number; p99_ns: number; p999_ns: number; max_ns: number;
  /** Clock step: readings below it are 0. */
  res_ns: number;
  /** "live" (measured here) or "recorded" (measured when the verdicts were computed). */
  origin: string; note: string;
}
export interface Health {
  type: "health"; t: number; samples_in: number; records_out: number; series: number;
  by_action: number[]; by_kind: number[]; suppressed: number; latency: Latency | null;
  cold_lag_ms: number | null; overflow_series: number; sim_rate: number;
  /** Protocol 2; null or absent when the run has no cold path. */
  cold?: ColdHealth | null;
}
export interface Hello {
  type: "hello"; protocol: number; mode: string; scenario: string; seed: number; start_ns: number; duration_ns: number;
  speed: number; computed: boolean; source: string; description: string; layers?: Layers;
  /** Narrative notes from the scenario, in time order (absent when none). */
  notes?: Note[];
  /** The public report the scenario was written from. */
  source_url?: string;
}
export interface Note { t_ns: number; text: string }
export interface Meta { type: "meta"; series: SeriesMeta[]; edges: EdgeMeta[]; controllers: ControllerMeta[] }
export interface StateMsg { type: "state"; playing: boolean; speed: number; t: number; done: boolean }
export interface Reset { type: "reset"; t: number }
export interface End { type: "end"; t: number }
export interface ErrorMsg { type: "error"; message: string }
export type ServerMsg = Hello | Meta | Batch | Health | StateMsg | Reset | End | ErrorMsg;

export type ClientMsg =
  | { type: "play" } | { type: "pause" } | { type: "speed"; factor: number } | { type: "seek"; t_ns: number };

export const REC = { SAMPLE: 0, RUN: 1, SUMMARY: 2, MISSING: 3 } as const;

// ---- Layers beyond the hot path (protocol 2) ----

/** Which verdict layers the run carries (`hello.layers`). Absent in protocol 1 runs. */
export interface Layers { cold: boolean; control: boolean; model: boolean }

/** Cold-path flags in force for a series from t_ns: [series idx, t_ns, cold_flags]. */
export type ColdTuple = [number, number, number];

/** A canary failure from the cold path (`canaries.jsonl`). */
export interface CanaryEvent { s: number; at_ns: number; failure: string; path: string }

export interface ColdHealth {
  up: boolean; tables: number; last_table_ns: number | null; valid_until_ns: number | null; down_since_ns: number | null;
  flagged_series: number; unchecked_records: number; canary_failures: number;
}

/** The coherence gate's receipt (ruVector `mcp-gate`); hashes vary run to run. */
export interface GateReceipt { sequence: number; gate: string; e_value: number; hash: string; previous_hash: string }

/** One line of `control.jsonl` (docs/spec/control-filter.md; `ControlVerdict` in plausibility-corpus). */
export interface ControlVerdict {
  at_ns: number; controller: string; action: string; target: string;
  source: "call" | "timer"; decision: "allow" | "hold" | "deny";
  flags: number; hazards: string[]; reasons?: string[];
  min_confidence?: number; coherence: number; controller_e_value?: number; fallback_action?: string;
  receipt?: GateReceipt;
}

/** Where an expected effect came from: declared by the contract or by the call, or learned. */
export type EffectOrigin = "contract" | "call" | "learned";

/** An expected effect as the model filter judged it (`Expected` in plausibility-corpus). */
export interface Expected {
  /** `component.signal`, for example `api.latency_ms`. */
  signal: string;
  zone: string;
  direction: "up" | "down";
  /** Expected relative change, for example 0.3 for 30 %. */
  magnitude: number;
  deadline_s: number;
  origin: EffectOrigin;
}

/**
 * One line of `model.jsonl` (docs/spec/model-filter.md; `ModelVerdict` in
 * crates/plausibility-corpus/src/model.rs), written by `plausibility-model
 * run`: one per controller call the control filter judged (`source: "call"`),
 * per expected effect judged at its deadline or dropped as superseded, and
 * per timer finding (missing inputs, plan revisions; `source: "timer"`).
 */
export interface ModelVerdict {
  at_ns: number;
  controller: string;
  /** Empty for timer findings that are not about one action. */
  action: string;
  /** `component.zone`, `zone.<zone>` or `controller.<id>`. */
  target: string;
  source: "call" | "timer";
  /** Model hazard bits (MODEL_HAZARDS in flags.ts) and their names. */
  flags: number;
  hazards: string[];
  reasons?: string[];
  /** Effect verdicts only: the effect judged. */
  expected?: Expected;
  /** Relative change observed in the expected direction (negative: the other way). */
  achieved?: number;
  /** `1 - achieved / magnitude`, clamped to [0, 2]. */
  prediction_error?: number;
  /** prime-radiant residual energy of this expectation against its observation. */
  energy?: number;
  /** The controller's mean energy over its recent expectations. */
  contradiction?: number;
  /** The controller's upper CUSUM sum of prediction error. */
  cusum?: number;
}
