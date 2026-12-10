// Client-side state of a run, fed by server messages from either source.

import { HAZARD_MASK } from "./flags";
import { num } from "./types";
import type {
  ActionEvent, Batch, ControllerMeta, EdgeMeta, Health, Hello, InjectionEvent, RecTuple, SeriesMeta, ServerMsg,
} from "./types";

/** Raw inputs kept per series before the oldest half is dropped. */
const MAX_POINTS = 60000;
/** Decay of the per-series arrival-rate estimate per simulated second. */
const RATE_HALF_LIFE_S = 5;

export class SeriesData {
  inT: number[] = [];
  inV: number[] = [];
  rec: RecTuple[] = [];
  samplesIn = 0;
  recordsOut = 0;
  suppressed = 0;
  rung = 0;
  rungSince = 0;
  lastConf = -1;
  lastFlags = 0;
  lastT = -Infinity;
  /** Exponentially decayed arrivals per second. */
  rate = 0;
  rateT = 0;
  constructor(public meta: SeriesMeta) {}

  key(): string { return `${this.meta.component}.${this.meta.zone}`; }
  label(): string { return `${this.meta.name} [${this.meta.zone}]`; }
}

export class Store {
  hello: Hello | null = null;
  series: SeriesData[] = [];
  edges: EdgeMeta[] = [];
  controllers: ControllerMeta[] = [];
  injections: InjectionEvent[] = [];
  actions: ActionEvent[] = [];
  health: Health | null = null;
  t = 0;
  playing = false;
  speed = 30;
  done = false;
  error = "";
  /** Every record, for scoring (scores are recomputed from these). */
  records: RecTuple[] = [];
  flaggedByBit = new Array(12).fill(0);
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
    this.records = [];
    this.flaggedByBit.fill(0);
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
      this.records.push(r);
      const n = r[1] === 3 ? 1 : 1 + r[8];
      for (let bit = 0; bit < 12; bit++) if (r[7] & (1 << bit)) this.flaggedByBit[bit] += n;
      if (!s) continue;
      s.rec.push(r);
      if (s.rec.length > MAX_POINTS) s.rec.splice(0, MAX_POINTS / 2);
      s.recordsOut++;
      s.suppressed += r[8];
      s.lastConf = r[5]; s.lastFlags = r[7]; s.lastT = r[3];
    }
    for (const [i, t, rung] of b.g) {
      const s = this.series[i];
      if (s) { s.rung = rung; s.rungSince = t; }
    }
    this.t = Math.max(this.t, b.t);
  }

  hasHazard(s: SeriesData): boolean { return (s.lastFlags & HAZARD_MASK) !== 0; }
}
