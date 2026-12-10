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

export interface Batch { type: "batch"; t: number; ff?: boolean; ns?: SeriesMeta[]; tr: TruthEvent[]; s: InTuple[]; r: RecTuple[]; g: RungTuple[] }
export interface Latency { buckets: number[]; count: number; p50_ns: number; p99_ns: number; max_ns: number; note: string }
export interface Health {
  type: "health"; t: number; samples_in: number; records_out: number; series: number;
  by_action: number[]; by_kind: number[]; suppressed: number; latency: Latency | null;
  cold_lag_ms: number | null; overflow_series: number; sim_rate: number;
}
export interface Hello {
  type: "hello"; protocol: number; mode: string; scenario: string; seed: number; start_ns: number; duration_ns: number;
  speed: number; computed: boolean; source: string; description: string;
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
