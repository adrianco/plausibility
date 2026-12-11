// Scoring verdicts against ground truth, as of the current simulated time.
// A port of crates/plausibility-sim/src/score.rs (ADR 12): same detection
// window (start .. end + 3 x largest expected interval), same settling
// extension for false positives, same record time spans and sample counts.
// Injections are only known once their start has been reached; an injection
// whose detection window is still open and not yet detected is "pending".
//
// `controlScore` ports `score_control` (docs/spec/control-filter.md,
// "Scoring"); `modelScore` ports `score_model` (docs/spec/model-filter.md,
// "Scoring").

import { CONTROL_HAZARDS, HAZARD_MASK, UNCHECKED, flagBit, hazardPath, modelFlagFor, modelFlagList } from "./flags";
import type { ControlVerdict, InjectionEvent, ModelVerdict, RecTuple, SeriesMeta } from "./types";

export interface HazardRow {
  hazard: string; path: string; injections: number; detected: number; pending: number; missed: number;
  rate: number; ttdP50: number | null; ttdMax: number | null;
  /** Detected injections with a detecting record whose flag came from the hot path, and from the cold path. */
  byHot: number; byCold: number;
}
export interface InjectionStatus { inj: InjectionEvent; status: "detected" | "pending" | "missed" | "unscored"; detectedAt: number | null; windowEnd: number }
export interface Score {
  hazards: HazardRow[]; fpFlagged: number; fpClean: number; fpRate: number; unchecked: number;
  /** Flagged clean samples whose hazard flags all came from the cold path. */
  fpColdOnly: number;
  perInjection: Map<number, InjectionStatus>;
}

/** Settling extension of the interval EWMA (score.rs `settle_ns`; `missing` needs none since hot-path.md revision 2). */
function settleNs(h: string, e: number, params: Record<string, unknown>): number {
  if (e <= 0) return 0;
  let excess: number;
  if (h === "infrequent") excess = typeof params?.factor === "number" ? (params.factor as number) - 1 : 1.5;
  else if (h === "degradation") excess = 1.5;
  else return 0;
  let n = 1;
  while (excess > 1 && n < 1000) { excess *= 7 / 8; n++; }
  return n * e;
}

/** Record time span [t0, t1] and the samples it stands for. */
function span(r: RecTuple): [number, number] { return [r[2], r[3]]; }
function samples(r: RecTuple): number { return r[1] === 3 ? 0 : 1 + r[8]; }

/**
 * Score sensor verdicts. `cold`, when given, is parallel to `records` and
 * holds each record's cold-path bits (store.ts `coldBits`); it only splits
 * detections and false positives by path and never changes the totals.
 */
export function score(series: SeriesMeta[], injections: InjectionEvent[], records: RecTuple[], now: number, cold?: number[]): Score {
  const interval = (i: number) => {
    const v = series[i]?.interval_ns ?? 0;
    return v > 0 ? v : 10_000_000_000;
  };
  const injs = injections.filter((i) => i.start_ns <= now).map((i) => {
    const e = i.series.length ? Math.max(...i.series.map(interval)) : 0;
    const windowEnd = i.end_ns + 3 * e;
    return { i, windowEnd, fpEnd: windowEnd + settleNs(i.hazard, e, i.params) };
  });
  const windows = new Map<number, Array<[number, number]>>();
  for (const x of injs) for (const s of x.i.series) {
    let w = windows.get(s); if (!w) windows.set(s, (w = []));
    w.push([x.i.start_ns, x.fpEnd]);
  }
  const bySeries = new Map<number, number[]>();
  let flagged = 0, clean = 0, unchecked = 0, coldOnly = 0;
  for (let k = 0; k < records.length; k++) {
    const r = records[k];
    const flags = r[7];
    const n = Math.max(1, samples(r));
    if (flags & UNCHECKED) unchecked += samples(r);
    const [t0, t1] = span(r);
    const w = windows.get(r[0]);
    const active = !!w && w.some(([a, b]) => t1 >= a && t0 <= b);
    if (!active) {
      clean += n;
      if (flags & HAZARD_MASK) { flagged += n; if (cold && (flags & HAZARD_MASK & ~cold[k]) === 0) coldOnly += n; }
    }
    if (flags & HAZARD_MASK) { let l = bySeries.get(r[0]); if (!l) bySeries.set(r[0], (l = [])); l.push(k); }
  }
  const per = new Map<string, { n: number; d: number; p: number; m: number; ttd: number[]; hot: number; cold: number }>();
  const perInjection = new Map<number, InjectionStatus>();
  for (const x of injs) {
    let e = per.get(x.i.hazard);
    if (!e) per.set(x.i.hazard, (e = { n: 0, d: 0, p: 0, m: 0, ttd: [], hot: 0, cold: 0 }));
    e.n++;
    const bit = flagBit(x.i.hazard);
    if (bit === null) { perInjection.set(x.i.id, { inj: x.i, status: "unscored", detectedAt: null, windowEnd: x.windowEnd }); continue; }
    let first: number | null = null;
    let viaHot = false, viaCold = false;
    for (const s of x.i.series) for (const k of bySeries.get(s) ?? []) {
      const r = records[k];
      if (!(r[7] & bit)) continue;
      const [t0, t1] = span(r);
      if (t1 >= x.i.start_ns && t0 <= x.windowEnd) {
        const t = Math.max(t0, x.i.start_ns); first = first === null ? t : Math.min(first, t);
        if (cold && cold[k] & bit) viaCold = true; else viaHot = true;
      }
    }
    if (first !== null) {
      e.d++; e.ttd.push(Math.trunc((first - x.i.start_ns) / 1e6));
      if (viaHot) e.hot++;
      if (viaCold) e.cold++;
      perInjection.set(x.i.id, { inj: x.i, status: "detected", detectedAt: first, windowEnd: x.windowEnd });
    } else if (now <= x.windowEnd) {
      e.p++; perInjection.set(x.i.id, { inj: x.i, status: "pending", detectedAt: null, windowEnd: x.windowEnd });
    } else {
      e.m++; perInjection.set(x.i.id, { inj: x.i, status: "missed", detectedAt: null, windowEnd: x.windowEnd });
    }
  }
  const hazards = [...per.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([h, e]) => {
    e.ttd.sort((a, b) => a - b);
    return {
      hazard: h, path: hazardPath(h), injections: e.n, detected: e.d, pending: e.p, missed: e.m,
      rate: e.n ? e.d / e.n : 0,
      ttdP50: e.ttd.length ? e.ttd[Math.floor((e.ttd.length - 1) / 2)] : null,
      ttdMax: e.ttd.length ? e.ttd[e.ttd.length - 1] : null,
      byHot: e.hot, byCold: e.cold,
    };
  });
  return { hazards, fpFlagged: flagged, fpClean: clean, fpRate: clean ? flagged / clean : 0, unchecked, fpColdOnly: coldOnly, perInjection };
}

/** Grace after a control injection's end in which a verdict still counts (CONTROL_GRACE_NS). */
export const CONTROL_GRACE_NS = 30e9;

export interface ControlRow {
  hazard: string; injections: number; detected: number; pending: number; missed: number;
  ttdP50: number | null; ttdMax: number | null;
}
export interface ControlScore {
  hazards: ControlRow[];
  verdicts: number; cleanVerdicts: number; flaggedClean: number;
  decisions: { allow: number; hold: number; deny: number };
  /** Model-path (and other) injections with a target: how many got any control flag in their window. */
  otherPaths: Array<{ hazard: string; flagged: number; injections: number }>;
  /** Injection id to the time of its first detecting verdict. */
  detectedAt: Map<number, number>;
}

function injTarget(i: InjectionEvent): string | null {
  const t = i.params?.target;
  return typeof t === "string" ? t : null;
}

/** Port of `score_control` (crates/plausibility-sim/src/score.rs), as of `now`. */
export function controlScore(injections: InjectionEvent[], verdicts: ControlVerdict[], now: number): ControlScore {
  const injs = injections.filter((i) => i.start_ns <= now && injTarget(i) !== null)
    .map((i) => ({ i, target: injTarget(i)!, start: i.start_ns, end: i.end_ns + CONTROL_GRACE_NS }));
  const decisions = { allow: 0, hold: 0, deny: 0 };
  let clean = 0, flaggedClean = 0;
  for (const v of verdicts) {
    decisions[v.decision]++;
    if (injs.some((x) => x.target === v.target && v.at_ns >= x.start && v.at_ns <= x.end)) continue;
    clean++;
    if (v.flags & 0x3ff) flaggedClean++;
  }
  const first = (x: (typeof injs)[number], bits: number): number | null => {
    let f: number | null = null;
    for (const v of verdicts) if (v.target === x.target && v.flags & bits && v.at_ns >= x.start && v.at_ns <= x.end) f = f === null ? v.at_ns : Math.min(f, v.at_ns);
    return f;
  };
  const per = new Map<string, { n: number; d: number; p: number; m: number; ttd: number[] }>();
  const other = new Map<string, { flagged: number; injections: number }>();
  const detectedAt = new Map<number, number>();
  for (const x of injs) {
    if (hazardPath(x.i.hazard) !== "control") {
      let o = other.get(x.i.hazard); if (!o) other.set(x.i.hazard, (o = { flagged: 0, injections: 0 }));
      o.injections++;
      if (first(x, 0x3ff) !== null) o.flagged++;
      continue;
    }
    let e = per.get(x.i.hazard); if (!e) per.set(x.i.hazard, (e = { n: 0, d: 0, p: 0, m: 0, ttd: [] }));
    e.n++;
    const b = CONTROL_HAZARDS.indexOf(x.i.hazard as never);
    const t = b >= 0 ? first(x, 1 << b) : null;
    if (t !== null) { e.d++; e.ttd.push(Math.trunc((t - x.start) / 1e6)); detectedAt.set(x.i.id, t); }
    else if (now <= x.end) e.p++;
    else e.m++;
  }
  const hazards = [...per.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([h, e]) => {
    e.ttd.sort((a, b) => a - b);
    return {
      hazard: h, injections: e.n, detected: e.d, pending: e.p, missed: e.m,
      ttdP50: e.ttd.length ? e.ttd[Math.floor((e.ttd.length - 1) / 2)] : null,
      ttdMax: e.ttd.length ? e.ttd[e.ttd.length - 1] : null,
    };
  });
  return {
    hazards, verdicts: verdicts.length, cleanVerdicts: clean, flaggedClean, decisions,
    otherPaths: [...other.entries()].sort().map(([hazard, o]) => ({ hazard, ...o })), detectedAt,
  };
}

export type ModelRow = ControlRow;
export interface ModelScore {
  /** Model-path injections with a target, per injection hazard. */
  hazards: ModelRow[];
  verdicts: number;
  /** Verdicts on targets with no injection active (any path; sensor injections by component and zone). */
  cleanVerdicts: number;
  flaggedClean: number;
  flaggedCleanByHazard: Record<string, number>;
  /** Flagged clean verdicts by `controller/action`. */
  flaggedCleanByAction: Record<string, number>;
  /** Control-path injections whose target received any model flag in their window. */
  otherPaths: Array<{ hazard: string; flagged: number; injections: number }>;
  /** Injection id to the time of its first detecting verdict. */
  detectedAt: Map<number, number>;
}

/**
 * Port of `score_model` (crates/plausibility-sim/src/score.rs), as of `now`.
 * An injection is detected when a verdict for its `params.target` carries
 * its model flag between its start and its end + 30 s. A verdict is clean
 * when no injection is active on its target, counting a sensor injection on
 * any series of the target's component and zone.
 */
export function modelScore(series: SeriesMeta[], injections: InjectionEvent[], verdicts: ModelVerdict[], now: number): ModelScore {
  const place = (idx: number) => { const m = series[idx]; return m ? `${m.component}.${m.zone}` : null; };
  const injs = injections.filter((i) => i.start_ns <= now).map((i) => {
    const path = hazardPath(i.hazard);
    const sensor = path !== "control" && path !== "model";
    const places = sensor ? [...new Set(i.series.map(place).filter((p): p is string => p !== null))] : [];
    return { i, path, target: injTarget(i), places, start: i.start_ns, end: i.end_ns + CONTROL_GRACE_NS };
  });
  let clean = 0, flaggedClean = 0;
  const byHazard: Record<string, number> = {}, byAction: Record<string, number> = {};
  for (const v of verdicts) {
    if (injs.some((x) => v.at_ns >= x.start && v.at_ns <= x.end && (x.target === v.target || x.places.includes(v.target)))) continue;
    clean++;
    if (v.flags & 0xff) {
      flaggedClean++;
      for (const h of modelFlagList(v.flags)) byHazard[h] = (byHazard[h] ?? 0) + 1;
      const k = `${v.controller}/${v.action}`; byAction[k] = (byAction[k] ?? 0) + 1;
    }
  }
  const first = (x: (typeof injs)[number], bits: number): number | null => {
    let f: number | null = null;
    for (const v of verdicts) if (v.target === x.target && v.flags & bits && v.at_ns >= x.start && v.at_ns <= x.end) f = f === null ? v.at_ns : Math.min(f, v.at_ns);
    return f;
  };
  const per = new Map<string, { n: number; d: number; p: number; m: number; ttd: number[] }>();
  const other = new Map<string, { flagged: number; injections: number }>();
  const detectedAt = new Map<number, number>();
  for (const x of injs) {
    if (x.target === null) continue;
    if (x.path === "model") {
      let e = per.get(x.i.hazard); if (!e) per.set(x.i.hazard, (e = { n: 0, d: 0, p: 0, m: 0, ttd: [] }));
      e.n++;
      const bit = modelFlagFor(x.i.hazard);
      const t = bit === null ? null : first(x, bit);
      if (t !== null) { e.d++; e.ttd.push(Math.trunc(Math.max(0, t - x.start) / 1e6)); detectedAt.set(x.i.id, t); }
      else if (now <= x.end) e.p++;
      else e.m++;
    } else if (x.path === "control") {
      let o = other.get(x.i.hazard); if (!o) other.set(x.i.hazard, (o = { flagged: 0, injections: 0 }));
      o.injections++;
      if (first(x, 0xff) !== null) o.flagged++;
    }
  }
  const hazards = [...per.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([h, e]) => {
    e.ttd.sort((a, b) => a - b);
    return {
      hazard: h, injections: e.n, detected: e.d, pending: e.p, missed: e.m,
      ttdP50: e.ttd.length ? e.ttd[Math.floor((e.ttd.length - 1) / 2)] : null,
      ttdMax: e.ttd.length ? e.ttd[e.ttd.length - 1] : null,
    };
  });
  return {
    hazards, verdicts: verdicts.length, cleanVerdicts: clean, flaggedClean, flaggedCleanByHazard: byHazard, flaggedCleanByAction: byAction,
    otherPaths: [...other.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([hazard, o]) => ({ hazard, ...o })), detectedAt,
  };
}
