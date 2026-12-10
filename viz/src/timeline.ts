// Signal timeline (canvas): raw values, records coloured by verdict
// confidence, a confidence lane, a flag strip, and injected faults from the
// ground truth as shaded intervals. Wheel to zoom, drag to pan, double-click
// (or the Follow button) to follow the live edge.

import { ACTIONS, FLAGS, KINDS, RUNGS, confColor, cssVar, flagList, fmtNum, fmtTime } from "./flags";
import type { Score } from "./score";
import type { Store } from "./store";
import { num } from "./types";

const LEFT = 92, RIGHT = 12, TOP = 18;
const FLAG_ROW = 11;

export class Timeline {
  private canvas: HTMLCanvasElement;
  private tip: HTMLDivElement;
  selected = -1;
  truth = true;
  follow = true;
  span = 120e9;
  /** View end time when not following. */
  end = 0;
  score: Score | null = null;
  private drag: { x: number; end: number } | null = null;
  private hoverX = -1;
  onFollowChange: (f: boolean) => void = () => {};

  constructor(root: HTMLElement, private store: Store) {
    this.canvas = document.createElement("canvas");
    this.canvas.className = "timeline";
    this.canvas.setAttribute("role", "img");
    this.canvas.setAttribute("aria-label", "Signal timeline for the selected series");
    this.tip = document.createElement("div");
    this.tip.className = "tip";
    this.tip.hidden = true;
    root.appendChild(this.canvas);
    root.appendChild(this.tip);
    this.canvas.addEventListener("wheel", (e) => {
      e.preventDefault();
      const [t0, t1] = this.range();
      const r = this.canvas.getBoundingClientRect();
      const fx = Math.min(1, Math.max(0, (e.clientX - r.left - LEFT) / (r.width - LEFT - RIGHT)));
      const at = t0 + fx * (t1 - t0);
      const f = Math.exp(Math.sign(e.deltaY) * 0.2);
      this.span = Math.min(Math.max(this.span * f, 2e9), 4 * 3600e9);
      if (!this.follow || fx < 0.95) { this.setFollow(false); this.end = at + (1 - fx) * this.span; }
    }, { passive: false });
    this.canvas.addEventListener("pointerdown", (e) => { this.drag = { x: e.clientX, end: this.range()[1] }; this.canvas.setPointerCapture(e.pointerId); });
    this.canvas.addEventListener("pointermove", (e) => {
      const r = this.canvas.getBoundingClientRect();
      this.hoverX = e.clientX - r.left;
      if (this.drag) {
        const dx = e.clientX - this.drag.x;
        if (Math.abs(dx) > 2) { this.setFollow(false); this.end = this.drag.end - (dx / (r.width - LEFT - RIGHT)) * this.span; }
      }
    });
    this.canvas.addEventListener("pointerup", () => { this.drag = null; });
    this.canvas.addEventListener("pointerleave", () => { this.hoverX = -1; this.tip.hidden = true; });
    this.canvas.addEventListener("dblclick", () => this.setFollow(true));
  }

  setFollow(f: boolean): void { if (this.follow !== f) { this.follow = f; this.onFollowChange(f); } }

  range(): [number, number] {
    const end = this.follow ? Math.max(this.store.t, (this.store.hello?.start_ns ?? 0) + this.span) : this.end;
    return [end - this.span, end];
  }

  render(): void {
    const c = this.canvas;
    const dpr = window.devicePixelRatio || 1;
    const cw = c.clientWidth, chh = c.clientHeight;
    if (c.width !== Math.round(cw * dpr) || c.height !== Math.round(chh * dpr)) { c.width = Math.round(cw * dpr); c.height = Math.round(chh * dpr); }
    const g = c.getContext("2d")!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, cw, chh);
    const ink = cssVar("--ink"), muted = cssVar("--muted"), grid = cssVar("--grid"), shade = cssVar("--shade"), flagInk = cssVar("--flag");
    g.font = "11px system-ui, sans-serif";
    const s = this.store.series[this.selected];
    const [t0, t1] = this.range();
    const pw = cw - LEFT - RIGHT;
    const X = (t: number) => LEFT + ((t - t0) / (t1 - t0)) * pw;
    const nFlags = FLAGS.length;
    const flagH = nFlags * FLAG_ROW;
    const axisH = 18, confH = 34, gap = 8;
    const valH = Math.max(60, chh - TOP - axisH - confH - flagH - 3 * gap);
    const valTop = TOP, confTop = valTop + valH + gap, flagTop = confTop + confH + gap, axisTop = flagTop + flagH + gap;

    // Injection shading (ground truth).
    if (this.truth && s) {
      for (const inj of this.store.injections) {
        if (!inj.series.includes(s.meta.idx) || inj.end_ns < t0 || inj.start_ns > t1) continue;
        const a = Math.max(LEFT, X(inj.start_ns)), b = Math.min(cw - RIGHT, X(Math.min(inj.end_ns, this.store.t)));
        g.fillStyle = shade;
        g.fillRect(a, TOP - 14, Math.max(2, b - a), axisTop - TOP + 14);
        g.fillStyle = ink;
        g.fillText(`◆ injected: ${inj.hazard}${inj.derived ? " (derived)" : ""}`, a + 3, TOP - 4);
        const st = this.score?.perInjection.get(inj.id);
        if (st?.detectedAt != null && st.detectedAt >= t0 && st.detectedAt <= t1) {
          const x = X(st.detectedAt);
          g.strokeStyle = ink; g.setLineDash([3, 3]); g.beginPath(); g.moveTo(x, TOP); g.lineTo(x, axisTop); g.stroke(); g.setLineDash([]);
          g.fillText(`▲ detected +${((st.detectedAt - inj.start_ns) / 1e6).toFixed(0)} ms`, x + 3, flagTop - 2);
        }
      }
    }
    // Controller actions (operational events; chaos only with truth on).
    for (const a of this.store.actions) {
      if (a.at_ns < t0 || a.at_ns > t1 || (a.controller === "chaos" && !this.truth)) continue;
      const x = X(a.at_ns);
      g.strokeStyle = muted; g.beginPath(); g.moveTo(x, axisTop); g.lineTo(x, axisTop - 6); g.stroke();
    }
    // Frames and labels.
    g.strokeStyle = grid; g.lineWidth = 1;
    g.strokeRect(LEFT, valTop, pw, valH); g.strokeRect(LEFT, confTop, pw, confH);
    g.fillStyle = muted;
    g.textAlign = "right";
    g.fillText("confidence", LEFT - 6, confTop + confH / 2 + 4);
    g.font = "9.5px system-ui, sans-serif";
    FLAGS.forEach((f, i) => g.fillText(f.name, LEFT - 6, flagTop + i * FLAG_ROW + FLAG_ROW - 2));
    g.font = "11px system-ui, sans-serif";
    g.textAlign = "left";
    // Time axis.
    const step = niceStep((t1 - t0) / Math.max(2, pw / 90));
    g.fillStyle = muted;
    for (let t = Math.ceil(t0 / step) * step; t <= t1; t += step) {
      const x = X(t);
      g.strokeStyle = grid; g.beginPath(); g.moveTo(x, valTop); g.lineTo(x, flagTop + flagH); g.stroke();
      g.fillText(fmtTime(t), x - 14, axisTop + 12);
    }
    // Clock line.
    if (this.store.t >= t0 && this.store.t <= t1) { g.strokeStyle = ink; g.beginPath(); g.moveTo(X(this.store.t), valTop); g.lineTo(X(this.store.t), flagTop + flagH); g.stroke(); }
    if (!s) { g.fillStyle = muted; g.fillText("Select a series", LEFT + 10, valTop + 20); return; }

    // Value range over visible raw inputs and records.
    let lo = Infinity, hi = -Infinity;
    const i0 = lowerBound(s.inT, t0), i1 = lowerBound(s.inT, t1 + 1);
    for (let i = i0; i < i1; i++) { const v = s.inV[i]; if (isFinite(v)) { lo = Math.min(lo, v); hi = Math.max(hi, v); } }
    const recs = s.rec;
    const r0 = lowerBoundRec(recs, t0 - 60e9);
    for (let i = r0; i < recs.length; i++) {
      const r = recs[i];
      if (r[2] > t1) continue;
      for (const v of [num(r[4]), num(r[11]), num(r[12])]) if (isFinite(v)) { lo = Math.min(lo, v); hi = Math.max(hi, v); }
    }
    if (!isFinite(lo)) { lo = 0; hi = 1; }
    if (hi - lo < 1e-9) { hi += 1; lo -= 1; }
    const pad = (hi - lo) * 0.08; lo -= pad; hi += pad;
    const Y = (v: number) => (isFinite(v) ? valTop + valH - ((v - lo) / (hi - lo)) * valH : v > 0 ? valTop + 3 : valTop + valH - 3);
    g.fillStyle = muted; g.textAlign = "right";
    g.fillText(fmtNum(hi), LEFT - 6, valTop + 10); g.fillText(fmtNum(lo), LEFT - 6, valTop + valH - 2);
    g.textAlign = "left";
    g.fillText(`${s.meta.name} [zone ${s.meta.zone}] · ${s.meta.metric_kind} · id ${s.meta.id}`, LEFT + 6, valTop + 12);

    g.save(); g.beginPath(); g.rect(LEFT, valTop - 2, pw, axisTop - valTop); g.clip();
    // Raw input (thin, muted).
    g.fillStyle = muted;
    const stride = Math.max(1, Math.floor((i1 - i0) / (pw * 3)));
    for (let i = i0; i < i1; i += stride) g.fillRect(X(s.inT[i]) - 0.75, Y(s.inV[i]) - 0.75, 1.5, 1.5);
    // Records.
    let prevConf: [number, number] | null = null;
    for (let i = r0; i < recs.length; i++) {
      const r = recs[i];
      if (r[3] < t0 - 60e9) continue;
      if (r[2] > t1) { if (r[2] > t1 + 60e9) break; continue; }
      const col = confColor(r[5]);
      const xa = X(r[2]), xb = Math.max(X(r[3]), xa + 2);
      g.fillStyle = col; g.strokeStyle = col;
      switch (r[1]) {
        case 0: g.beginPath(); g.arc(xa, Y(num(r[4])), 3, 0, 7); g.fill(); break;
        case 1: g.lineWidth = 3; g.beginPath(); g.moveTo(xa, Y(num(r[4]))); g.lineTo(xb, Y(num(r[4]))); g.stroke(); g.lineWidth = 1; break;
        case 2: {
          const ya = Y(num(r[12])), yb = Y(num(r[11]));
          g.globalAlpha = 0.35; g.fillRect(xa, ya, xb - xa, Math.max(2, yb - ya)); g.globalAlpha = 1;
          g.strokeRect(xa, ya, xb - xa, Math.max(2, yb - ya));
          break;
        }
        case 3: g.fillText("✕ missing", xa - 3, valTop + valH - 4); g.fillRect(xa - 1, valTop + valH - 16, 2, 16); break;
      }
      // Confidence lane (step).
      const cy = confTop + confH - (r[5] / 255) * confH;
      g.strokeStyle = ink; g.lineWidth = 1.5;
      if (prevConf) { g.beginPath(); g.moveTo(prevConf[0], prevConf[1]); g.lineTo(xa, prevConf[1]); g.lineTo(xa, cy); g.stroke(); }
      prevConf = [xb, cy];
      g.fillStyle = col; g.fillRect(xa, cy - 1.5, xb - xa, 3);
      // Flag strip.
      g.fillStyle = flagInk;
      for (let b = 0; b < FLAGS.length; b++) if (r[7] & (1 << b)) g.fillRect(xa, flagTop + b * FLAG_ROW + 1, Math.max(2, xb - xa), FLAG_ROW - 2);
    }
    if (prevConf) { g.strokeStyle = ink; g.beginPath(); g.moveTo(prevConf[0], prevConf[1]); g.lineTo(Math.min(X(this.store.t), LEFT + pw), prevConf[1]); g.stroke(); }
    g.restore();
    this.hover(X, t0, t1, pw);
  }

  private hover(X: (t: number) => number, t0: number, t1: number, pw: number): void {
    const s = this.store.series[this.selected];
    if (!s || this.hoverX < LEFT || this.hoverX > LEFT + pw) { this.tip.hidden = true; return; }
    const t = t0 + ((this.hoverX - LEFT) / pw) * (t1 - t0);
    let best = null as null | (typeof s.rec)[number], bd = Infinity;
    for (let i = lowerBoundRec(s.rec, t - 120e9); i < s.rec.length; i++) {
      const r = s.rec[i];
      if (r[2] > t + 120e9) break;
      const d = t < r[2] ? r[2] - t : t > r[3] ? t - r[3] : 0;
      if (d < bd) { bd = d; best = r; }
    }
    if (!best || Math.abs(X(best[2]) - this.hoverX) > 40 && bd > 0) { this.tip.hidden = true; return; }
    const r = best;
    const flags = flagList(r[7]);
    const val = r[1] === 2 ? `last ${fmtNum(num(r[4]))} (min ${fmtNum(num(r[11]))}, max ${fmtNum(num(r[12]))}, n ${1 + r[8]})` : r[1] === 3 ? "—" : fmtNum(num(r[4]));
    this.tip.innerHTML = `<b>${KINDS[r[1]]}</b> ${fmtTime(r[2])}${r[3] !== r[2] ? `–${fmtTime(r[3])}` : ""}<br>value ${val}<br>confidence <b>${r[5]}</b> · action ${ACTIONS[r[6]]} · rung ${RUNGS[r[9]]}<br>suppressed ${r[8]} · lag ${r[10]} ms<br>flags: ${flags.length ? flags.join(", ") : "none"}`;
    this.tip.hidden = false;
    const x = Math.min(this.hoverX + 12, this.canvas.clientWidth - 230);
    this.tip.style.left = `${Math.max(0, x)}px`;
    this.tip.style.top = `24px`;
  }
}

function niceStep(raw: number): number {
  const steps = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600].map((s) => s * 1e9);
  return steps.find((s) => s >= raw) ?? 7200e9;
}
function lowerBound(a: number[], x: number): number {
  let lo = 0, hi = a.length;
  while (lo < hi) { const m = (lo + hi) >> 1; if (a[m] < x) lo = m + 1; else hi = m; }
  return lo;
}
/** Records are in emission order; their start times are nearly sorted. */
function lowerBoundRec(a: { 2: number }[], x: number): number {
  let lo = 0, hi = a.length;
  while (lo < hi) { const m = (lo + hi) >> 1; if (a[m][2] < x) lo = m + 1; else hi = m; }
  return lo;
}
