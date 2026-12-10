// Two event sources behind one interface (ADR 11): the server over
// WebSocket, and a run embedded in an exported page, paced locally with the
// same semantics as the server's pacer.

import type { Batch, ClientMsg, Health, ServerMsg } from "./types";

export interface Source {
  play(): void;
  pause(): void;
  setSpeed(f: number): void;
  seek(tNs: number): void;
  close(): void;
}

export type Handler = (m: ServerMsg) => void;

export class WsSource implements Source {
  private ws: WebSocket;
  private queue: ClientMsg[] = [];
  constructor(url: string, private onMsg: Handler, onClose: (why: string) => void) {
    this.ws = new WebSocket(url);
    this.ws.onopen = () => { for (const m of this.queue) this.ws.send(JSON.stringify(m)); this.queue = []; };
    this.ws.onmessage = (e) => this.onMsg(JSON.parse(e.data as string) as ServerMsg);
    this.ws.onclose = (e) => onClose(e.reason || "connection closed");
    this.ws.onerror = () => onClose("connection error");
  }
  private send(m: ClientMsg): void {
    if (this.ws.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify(m));
    else this.queue.push(m);
  }
  play(): void { this.send({ type: "play" }); }
  pause(): void { this.send({ type: "pause" }); }
  setSpeed(f: number): void { this.send({ type: "speed", factor: f }); }
  seek(t: number): void { this.send({ type: "seek", t_ns: Math.round(t) }); }
  close(): void { this.ws.onclose = null; this.ws.close(); }
}

/** Decode the gzip+base64 run embedded by `plausibility-viz export`. */
export async function decodeEmbedded(b64: string): Promise<ServerMsg[]> {
  const bin = atob(b64.trim());
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("gzip"));
  const text = await new Response(stream).text();
  return JSON.parse(text) as ServerMsg[];
}

const TICK_MS = 50;

export class LocalSource implements Source {
  private head: ServerMsg[] = [];
  private timed: Array<Batch | Health> = [];
  private endT = 0;
  private cursor = 0;
  private t = 0;
  private start = 0;
  private duration = 0;
  private speed = 30;
  private playing = true;
  private ended = false;
  private timer: number;
  private last = performance.now();

  constructor(msgs: ServerMsg[], private onMsg: Handler) {
    for (const m of msgs) {
      if (m.type === "batch" || m.type === "health") this.timed.push(m);
      else if (m.type === "end") this.endT = m.t;
      else this.head.push(m);
      if (m.type === "hello") { this.start = m.start_ns; this.t = m.start_ns; this.duration = m.duration_ns; this.speed = m.speed; }
    }
    for (const m of this.head) this.onMsg(m);
    this.emitState();
    this.timer = window.setInterval(() => this.tick(), TICK_MS);
  }

  private emitState(): void {
    this.onMsg({ type: "state", playing: this.playing, speed: this.speed, t: Math.min(this.t, this.duration), done: this.ended });
  }

  private deliverUntil(t: number, ff: boolean): void {
    while (this.cursor < this.timed.length && this.timed[this.cursor].t <= t) {
      const m = this.timed[this.cursor++];
      this.onMsg(ff && m.type === "batch" ? { ...m, ff: true } : m);
    }
  }

  private tick(): void {
    const now = performance.now();
    const dt = now - this.last;
    this.last = now;
    if (!this.playing || this.ended) return;
    this.t += (dt / 1000) * this.speed * 1e9;
    const target = this.t >= this.duration ? Infinity : this.t;
    this.deliverUntil(target, false);
    this.onMsg({ type: "batch", t: Math.min(this.t, this.duration), tr: [], s: [], r: [], g: [] });
    if (this.cursor >= this.timed.length) {
      this.ended = true; this.playing = false;
      this.onMsg({ type: "end", t: this.endT });
      this.emitState();
    }
  }

  play(): void { if (this.ended) this.seek(this.start); this.playing = true; this.last = performance.now(); this.emitState(); }
  pause(): void { this.playing = false; this.emitState(); }
  setSpeed(f: number): void { this.speed = Math.min(10000, Math.max(0.1, f)); this.emitState(); }
  seek(tNs: number): void {
    const t = Math.min(Math.max(tNs, this.start), this.duration);
    this.cursor = 0; this.ended = false; this.t = t;
    this.onMsg({ type: "reset", t });
    this.deliverUntil(t, true);
    this.last = performance.now();
    this.emitState();
  }
  close(): void { clearInterval(this.timer); }
}
