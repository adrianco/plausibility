// Scoring verdicts against ground truth, as of the current simulated time.
// A port of crates/plausibility-sim/src/score.rs (ADR 12): same detection
// window (start .. end + 3 x largest expected interval), same settling
// extension for false positives, same record time spans and sample counts.
// Injections are only known once their start has been reached; an injection
// whose detection window is still open and not yet detected is "pending".

import { HAZARD_MASK, UNCHECKED, flagBit, hazardPath } from "./flags";
import type { InjectionEvent, RecTuple, SeriesMeta } from "./types";

export interface HazardRow {
  hazard: string; path: string; injections: number; detected: number; pending: number; missed: number;
  rate: number; ttdP50: number | null; ttdMax: number | null;
}
export interface InjectionStatus { inj: InjectionEvent; status: "detected" | "pending" | "missed" | "unscored"; detectedAt: number | null; windowEnd: number }
export interface Score {
  hazards: HazardRow[]; fpFlagged: number; fpClean: number; fpRate: number; unchecked: number;
  perInjection: Map<number, InjectionStatus>;
}

function settleNs(h: string, start: number, end: number, e: number, params: Record<string, unknown>): number {
  if (e <= 0) return 0;
  let excess: number;
  if (h === "missing") excess = (end - start) / e / 8;
  else if (h === "infrequent") excess = typeof params?.factor === "number" ? (params.factor as number) - 1 : 1.5;
  else if (h === "degradation") excess = 1.5;
  else return 0;
  let n = 1;
  while (excess > 1 && n < 1000) { excess *= 7 / 8; n++; }
  return n * e;
}

/** Record time span [t0, t1] and the samples it stands for. */
function span(r: RecTuple): [number, number] { return [r[2], r[3]]; }
function samples(r: RecTuple): number { return r[1] === 3 ? 0 : 1 + r[8]; }

export function score(series: SeriesMeta[], injections: InjectionEvent[], records: RecTuple[], now: number): Score {
  const interval = (i: number) => {
    const v = series[i]?.interval_ns ?? 0;
    return v > 0 ? v : 10_000_000_000;
  };
  const injs = injections.filter((i) => i.start_ns <= now).map((i) => {
    const e = i.series.length ? Math.max(...i.series.map(interval)) : 0;
    const windowEnd = i.end_ns + 3 * e;
    return { i, windowEnd, fpEnd: windowEnd + settleNs(i.hazard, i.start_ns, i.end_ns, e, i.params) };
  });
  const windows = new Map<number, Array<[number, number]>>();
  for (const x of injs) for (const s of x.i.series) {
    let w = windows.get(s); if (!w) windows.set(s, (w = []));
    w.push([x.i.start_ns, x.fpEnd]);
  }
  const bySeries = new Map<number, RecTuple[]>();
  let flagged = 0, clean = 0, unchecked = 0;
  for (const r of records) {
    const flags = r[7];
    const n = Math.max(1, samples(r));
    if (flags & UNCHECKED) unchecked += samples(r);
    const [t0, t1] = span(r);
    const w = windows.get(r[0]);
    const active = !!w && w.some(([a, b]) => t1 >= a && t0 <= b);
    if (!active) { clean += n; if (flags & HAZARD_MASK) flagged += n; }
    if (flags & HAZARD_MASK) { let l = bySeries.get(r[0]); if (!l) bySeries.set(r[0], (l = [])); l.push(r); }
  }
  const per = new Map<string, { n: number; d: number; p: number; m: number; ttd: number[] }>();
  const perInjection = new Map<number, InjectionStatus>();
  for (const x of injs) {
    let e = per.get(x.i.hazard);
    if (!e) per.set(x.i.hazard, (e = { n: 0, d: 0, p: 0, m: 0, ttd: [] }));
    e.n++;
    const bit = flagBit(x.i.hazard);
    if (bit === null) { perInjection.set(x.i.id, { inj: x.i, status: "unscored", detectedAt: null, windowEnd: x.windowEnd }); continue; }
    let first: number | null = null;
    for (const s of x.i.series) for (const r of bySeries.get(s) ?? []) {
      if (!(r[7] & bit)) continue;
      const [t0, t1] = span(r);
      if (t1 >= x.i.start_ns && t0 <= x.windowEnd) { const t = Math.max(t0, x.i.start_ns); first = first === null ? t : Math.min(first, t); }
    }
    if (first !== null) {
      e.d++; e.ttd.push(Math.trunc((first - x.i.start_ns) / 1e6));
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
    };
  });
  return { hazards, fpFlagged: flagged, fpClean: clean, fpRate: clean ? flagged / clean : 0, unchecked, perInjection };
}
