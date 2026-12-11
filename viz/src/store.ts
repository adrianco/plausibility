// Client-side state of a run, fed by server messages from either source.

import { COLD_ONLY, HAZARD_MASK, UNCHECKED } from "./flags";
import { num } from "./types";
import type {
  ActionEvent, Batch, CanaryEvent, ControlVerdict, ControllerMeta, EdgeMeta, Health, Hello, InjectionEvent, Layers,
  ModelVerdict, RecTuple, SeriesMeta, ServerMsg,
} from "./types";

/** Raw inputs kept per series before the oldest half is dropped. */
const MAX_POINTS = 60000;
/** Decay of the per-series arrival-rate estimate per simulated second. */
const RATE_HALF_LIFE_S = 5;
const CORRUPT = 1 << 3;

export class SeriesData {
  inT: number[] = [];
  inV: number[] = [];
  rec: RecTuple[] = [];
  /** Cold-path bits of each record in `rec` (parallel array). */
  recCold: number[] = [];
  /** Cold flags in force: [from t_ns, flags], in time order. */
  coldHist: Array<[number, number]> = [];
  canaries: CanaryEvent[] = [];
  samplesIn = 0;
  recordsOut = 0;
  suppressed = 0;
  rung = 0;
  rungSince = 0;
  lastConf = -1;
  lastFlags = 0;
  lastCold = 0;
  lastT = -Infinity;
  /** Exponentially decayed arrivals per second. */
  rate = 0;
  rateT = 0;
  constructor(public meta: SeriesMeta) {}

  key(): string { return `${this.meta.component}.${this.meta.zone}`; }
  label(): string { return `${this.meta.name} [${this.meta.zone}]`; }

  /** Cold flags the published tables had in force for this series at `t`. */
  coldAt(t: number): number {
    const h = this.coldHist;
    let lo = 0, hi = h.length;
    while (lo < hi) { const m = (lo + hi) >> 1; if (h[m][0] <= t) lo = m + 1; else hi = m; }
    return lo ? h[lo - 1][1] : 0;
  }
}

/**
 * The bits of a record's flags that came from the cold path. ZEROED,
 * COORDINATION and DEGRADATION only come from it; CORRUPT comes from both
 * paths and is attributed to the cold path when the published table had it
 * in force for the series at the record's end. A record carrying UNCHECKED
 * has no cold bits (the hot path sets UNCHECKED instead of stale cold flags).
 */
export function coldBits(flags: number, inForce: number): number {
  if (flags & UNCHECKED) return 0;
  return (flags & COLD_ONLY) | (flags & CORRUPT & inForce);
}

/** Does a control or model verdict's target concern a series? (`component.zone` or `zone.<zone>`) */
export function targetMatches(target: string | undefined, s: SeriesMeta): boolean {
  if (!target) return false;
  if (target.startsWith("zone.")) return target.slice(5) === s.zone;
  return target === `${s.component}.${s.zone}`;
}

export interface DecisionCounts { allow: number; hold: number; deny: number; timer: number; flagged: number }

export class Store {
  hello: Hello | null = null;
  layers: Layers = { cold: false, control: false, model: false };
  series: SeriesData[] = [];
  edges: EdgeMeta[] = [];
  controllers: ControllerMeta[] = [];
  injections: InjectionEvent[] = [];
  actions: ActionEvent[] = [];
  /** Control verdicts and model records (provisional) received so far, in time order. */
  control: ControlVerdict[] = [];
  model: ModelVerdict[] = [];
  canaries: CanaryEvent[] = [];
  /** Per controller: control decisions so far. */
  controlCounts = new Map<string, DecisionCounts>();
  health: Health | null = null;
  t = 0;
  playing = false;
  speed = 30;
  done = false;
  error = "";
  /** Every record, for scoring (scores are recomputed from these). */
  records: RecTuple[] = [];
  /** Cold-path bits of each record in `records` (parallel array). */
  recordsCold: number[] = [];
  flaggedByBit = new Array(12).fill(0);
  /** Samples whose flag came from the cold path, per bit. */
  coldByBit = new Array(12).fill(0);
  /** Increments on every change; panels redraw when it moves. */
  version = 0;
  /** Increments on reset/new run. */
  epoch = 0;
  listeners: Array<(m: ServerMsg) => void> = [];

  clear(): void {
    for (const s of this.series) {
      const m = s.meta;
      Object.assign(s, new SeriesData(m));
    }
    this.injections = [];
    this.actions = [];
    this.control = [];
    this.model = [];
    this.canaries = [];
    this.controlCounts.clear();
    this.records = [];
    this.recordsCold = [];
    this.flaggedByBit.fill(0);
    this.coldByBit.fill(0);
    this.health = null;
    this.done = false;
    this.epoch++;
  }

  addSeries(m: SeriesMeta): void {
    while (this.series.length <= m.idx) this.series.push(new SeriesData({ ...m, idx: this.series.length }));
    this.series[m.idx] = new SeriesData(m);
  }

  handle(m: ServerMsg): void {
    switch (m.type) {
      case "hello":
        this.hello = m; this.t = m.start_ns; this.speed = m.speed; this.series = []; this.clear(); this.error = "";
        this.layers = m.layers ?? { cold: false, control: false, model: false };
        break;
      case "meta":
        this.series = []; for (const s of m.series) this.addSeries(s);
        this.edges = m.edges; this.controllers = m.controllers;
        break;
      case "batch": this.batch(m); break;
      case "health": this.health = m; break;
      case "state": this.playing = m.playing; this.speed = m.speed; this.t = m.t; this.done = m.done; break;
      case "reset": this.clear(); this.t = this.hello?.start_ns ?? 0; break;
      case "end": this.done = true; this.playing = false; break;
      case "error": this.error = m.message; break;
    }
    this.version++;
    for (const l of this.listeners) l(m);
  }

  private batch(b: Batch): void {
    for (const s of b.ns ?? []) this.addSeries(s);
    for (const e of b.tr) (e.k === "injection" ? this.injections : this.actions).push(e as never);
    // Cold-flag changes come before the records of the same batch (the
    // server walks the input, where the tables are, before the output).
    for (const [i, t, f] of b.c ?? []) this.series[i]?.coldHist.push([t, f]);
    for (const c of b.cn ?? []) { this.canaries.push(c); this.series[c.s]?.canaries.push(c); }
    for (const v of b.cv ?? []) {
      this.control.push(v);
      let c = this.controlCounts.get(v.controller);
      if (!c) this.controlCounts.set(v.controller, (c = { allow: 0, hold: 0, deny: 0, timer: 0, flagged: 0 }));
      c[v.decision]++;
      if (v.source === "timer") c.timer++;
      if (v.flags) c.flagged++;
    }
    for (const v of b.mv ?? []) this.model.push(v);
    const dt = Math.max(0, (b.t - this.t) / 1e9);
    const decay = Math.pow(0.5, dt / RATE_HALF_LIFE_S);
    for (const [i, , arrival, v] of b.s) {
      const s = this.series[i];
      if (!s) continue;
      s.inT.push(arrival); s.inV.push(num(v)); s.samplesIn++;
      if (s.inT.length > MAX_POINTS) { s.inT.splice(0, MAX_POINTS / 2); s.inV.splice(0, MAX_POINTS / 2); }
    }
    for (const s of this.series) {
      if (s.rateT !== b.t) { s.rate *= decay; s.rateT = b.t; }
    }
    // Rate: arrivals in this batch spread over the batch interval.
    if (dt > 0) {
      const counts = new Map<number, number>();
      for (const x of b.s) counts.set(x[0], (counts.get(x[0]) ?? 0) + 1);
      const k = 1 - decay;
      for (const [i, n] of counts) { const s = this.series[i]; if (s) s.rate += k * (n / dt); }
    }
    for (const r of b.r) {
      const s = this.series[r[0]];
      const cold = coldBits(r[7], s ? s.coldAt(r[3]) : 0);
      this.records.push(r);
      this.recordsCold.push(cold);
      const n = r[1] === 3 ? 1 : 1 + r[8];
      for (let bit = 0; bit < 12; bit++) if (r[7] & (1 << bit)) { this.flaggedByBit[bit] += n; if (cold & (1 << bit)) this.coldByBit[bit] += n; }
      if (!s) continue;
      s.rec.push(r); s.recCold.push(cold);
      if (s.rec.length > MAX_POINTS) { s.rec.splice(0, MAX_POINTS / 2); s.recCold.splice(0, MAX_POINTS / 2); }
      s.recordsOut++;
      s.suppressed += r[8];
      s.lastConf = r[5]; s.lastFlags = r[7]; s.lastCold = cold; s.lastT = r[3];
    }
    for (const [i, t, rung] of b.g) {
      const s = this.series[i];
      if (s) { s.rung = rung; s.rungSince = t; }
    }
    this.t = Math.max(this.t, b.t);
  }

  hasHazard(s: SeriesData): boolean { return (s.lastFlags & HAZARD_MASK) !== 0; }

  /** Whether the run has control verdicts (declared by the server or seen). */
  hasControl(): boolean { return this.layers.control || this.control.length > 0; }
  hasModel(): boolean { return this.layers.model || this.model.length > 0; }
}
