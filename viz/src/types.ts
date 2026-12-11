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
  /** Protocol 2: cold-flag changes, canary failures, control verdicts, model records (provisional). */
  c?: ColdTuple[]; cn?: CanaryEvent[]; cv?: ControlVerdict[]; mv?: ModelVerdict[];
}
export interface Latency { buckets: number[]; count: number; p50_ns: number; p99_ns: number; max_ns: number; note: string }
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
}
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

/**
 * PROVISIONAL: one line of `model.jsonl`, the model filter's output (M8,
 * ADR 15), defined from ADR 15's description before the filter exists. The
 * M8 crate (plausibility-model) owns the real format; update this type and
 * the model panel (panels.ts) to match it. The server passes any JSON object
 * with a numeric `at_ns` through unchanged, so nothing else needs to change.
 *
 * One record per allowed controller action whose expected effect was judged
 * (`source: "effect"`), or per check on a controller's model as a whole
 * (`source: "check"`: missing inputs, missing or too rapid updates, ...).
 */
export interface ModelVerdict {
  at_ns: number;
  controller: string;
  action?: string;
  target?: string;
  source?: string;
  /** Expected effect from the contract, or learned (then lower confidence). */
  expected?: { signal: string; direction: "up" | "down" | "none"; magnitude?: number; deadline_ns?: number; learned?: boolean };
  /** Observed change in the expected signal (low-confidence samples excluded). */
  observed?: { change?: number | null; status?: string };
  /** Prediction error of this action, and the controller's accumulated CUSUM. */
  prediction_error?: number;
  cusum?: number;
  /** Model hazard bits and names (MODEL_HAZARDS in flags.ts). */
  flags?: number;
  hazards?: string[];
  reasons?: string[];
  [k: string]: unknown;
}
