// Signal timeline (canvas): raw values, records coloured by verdict
// confidence, a confidence lane, a flag strip, and injected faults from the
// ground truth as shaded intervals. Wheel to zoom, drag to pan, double-click
// (or the Follow button) to follow the live edge.

import { ACTIONS, DECISION_GLYPH, FLAGS, KINDS, RUNGS, confColor, cssVar, flagList, flagPath, fmtNum, fmtTime } from "./flags";
import { controlDetail, effectMeter, expectedText, modelHazards, observedText, originTag } from "./panels";
import type { Score } from "./score";
import type { Note } from "./types";
import { type Store, targetMatches } from "./store";
import { type ControlVerdict, type ModelVerdict, num } from "./types";

const LEFT = 92, RIGHT = 12, TOP = 18;
const FLAG_ROW = 11;
const CTL_H = 20, MODEL_H = 16;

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
  private drag: { x: number; end: number; moved: boolean } | null = null;
  private hoverX = -1;
  private hoverY = -1;
  /** Lane positions of the last render (control and model markers), for hover and click. */
  private lanes: { ctlTop: number; modelTop: number; ctl: Array<[number, number]>; model: Array<[number, number]> } = { ctlTop: -1, modelTop: -1, ctl: [], model: [] };
  /** Index into store.control of the pinned verdict, or -1. */
  selectedControl = -1;
  /** Narrative notes from the scenario, drawn as numbered markers. */
  notes: Note[] = [];
  onFollowChange: (f: boolean) => void = () => {};
  onControlSelect: (i: number) => void = () => {};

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
    this.canvas.addEventListener("pointerdown", (e) => { this.drag = { x: e.clientX, end: this.range()[1], moved: false }; this.canvas.setPointerCapture(e.pointerId); });
    this.canvas.addEventListener("pointermove", (e) => {
      const r = this.canvas.getBoundingClientRect();
      this.hoverX = e.clientX - r.left;
      this.hoverY = e.clientY - r.top;
      if (this.drag) {
        const dx = e.clientX - this.drag.x;
        if (Math.abs(dx) > 2) { this.drag.moved = true; this.setFollow(false); this.end = this.drag.end - (dx / (r.width - LEFT - RIGHT)) * this.span; }
      }
    });
    this.canvas.addEventListener("pointerup", (e) => {
      const click = this.drag && !this.drag.moved;
      this.drag = null;
      if (!click) return;
      const r = this.canvas.getBoundingClientRect();
      const hit = this.markerAt(e.clientX - r.left, e.clientY - r.top);
      if (hit && hit.kind === "ctl") this.onControlSelect(hit.i);
    });
    this.canvas.addEventListener("pointerleave", () => { this.hoverX = -1; this.hoverY = -1; this.tip.hidden = true; });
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
    const st = this.store;
    const ctlH = st.hasControl() ? CTL_H : 0, modelH = st.hasControl() || st.hasModel() ? MODEL_H : 0;
    const axisH = 18, confH = 24, gap = 8;
    const valH = Math.max(60, chh - TOP - axisH - confH - flagH - ctlH - modelH - 3 * gap);
    const valTop = TOP, confTop = valTop + valH + gap, flagTop = confTop + confH + gap;
    const ctlTop = flagTop + flagH + (ctlH ? 4 : 0), modelTop = ctlTop + ctlH;
    const axisTop = modelTop + modelH + gap;
    const coldInk = cssVar("--cold");

    // Injection shading (ground truth): injections with the same window share
    // one band and one label; the band shades the value area only, with
    // dashed edges through the confidence and flag rows, and labels that
    // would collide move down a line.
    if (this.truth && s) {
      const groups = new Map<string, { a: number; b: number; start: number; names: string[]; ids: number[] }>();
      for (const inj of this.store.injections) {
        if (!inj.series.includes(s.meta.idx) || inj.end_ns < t0 || inj.start_ns > t1) continue;
        const key = `${inj.start_ns}:${inj.end_ns}`;
        const a = Math.max(LEFT, X(inj.start_ns)), b = Math.min(cw - RIGHT, X(Math.min(inj.end_ns, this.store.t)));
        const grp = groups.get(key) ?? { a, b, start: inj.start_ns, names: [], ids: [] };
        grp.names.push(`${inj.hazard}${inj.derived ? " (derived)" : ""}`); grp.ids.push(inj.id);
        groups.set(key, grp);
      }
      const labelEnds: number[] = [];
      for (const grp of [...groups.values()].sort((p, q) => p.a - q.a)) {
        const w = Math.max(2, grp.b - grp.a);
        g.fillStyle = shade; g.fillRect(grp.a, TOP - 14, w, valH + 14);
        g.strokeStyle = shade; g.lineWidth = 2; g.setLineDash([4, 4]);
        for (const x of [grp.a, grp.a + w]) { g.beginPath(); g.moveTo(x, valTop + valH); g.lineTo(x, axisTop); g.stroke(); }
        g.setLineDash([]); g.lineWidth = 1;
        const label = `◆ injected: ${grp.names.join(", ")}`;
        let row = 0;
        while (labelEnds[row] !== undefined && labelEnds[row] > grp.a) row++;
        labelEnds[row] = grp.a + 3 + g.measureText(label).width + 8;
        g.fillStyle = ink; g.fillText(label, grp.a + 3, TOP - 4 + row * 13);
        for (const id of grp.ids) {
          const st = this.score?.perInjection.get(id);
          if (st?.detectedAt != null && st.detectedAt >= t0 && st.detectedAt <= t1) {
            const x = X(st.detectedAt);
            g.strokeStyle = ink; g.setLineDash([3, 3]); g.beginPath(); g.moveTo(x, TOP); g.lineTo(x, axisTop); g.stroke(); g.setLineDash([]);
            g.fillText(`▲ detected +${((st.detectedAt - grp.start) / 1e6).toFixed(0)} ms`, x + 3, flagTop - 2);
          }
        }
      }
    }
    // Narrative notes: a dashed line and a number; the text is shown above the page.
    this.notes.forEach((n, i) => {
      if (n.t_ns < t0 || n.t_ns > t1) return;
      const x = X(n.t_ns);
      g.strokeStyle = muted; g.setLineDash([2, 4]); g.beginPath(); g.moveTo(x, TOP - 14); g.lineTo(x, axisTop); g.stroke(); g.setLineDash([]);
      g.fillStyle = n.t_ns <= this.store.t ? ink : muted;
      g.fillText(`✎${i + 1}`, x + 2, axisTop - 2);
    });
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
    // Cold-path flags are labelled with a ° and drawn in the cold colour with a hatch.
    FLAGS.forEach((f, i) => {
      const p = f.bit < 10 ? flagPath(f.bit) : "hot";
      g.fillStyle = p === "cold" ? coldInk : muted;
      g.fillText(`${f.name}${p === "cold" ? " °" : p === "hot+cold" ? " ±" : ""}`, LEFT - 6, flagTop + i * FLAG_ROW + FLAG_ROW - 2);
    });
    g.fillStyle = muted;
    if (ctlH) g.fillText("control", LEFT - 6, ctlTop + ctlH / 2 + 4);
    if (modelH) g.fillText("model", LEFT - 6, modelTop + modelH / 2 + 4);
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
    this.drawLanes(g, X, t0, t1, pw, ctlTop, ctlH, modelTop, modelH, s?.meta ?? null);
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
    // Confidence lane: one bar per record from its start to the next
    // record's, coloured by confidence, runs of equal confidence merged.
    const confSegs: [number, number][] = [];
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
        case 3: g.fillRect(xa - 1, valTop + valH - 16, 2, 16); g.fillText("missing", xa + 4, valTop + valH - 4); break;
      }
      confSegs.push([xa, r[5]]);
      // Flag strip: hot-path flags solid, cold-path flags in the cold colour, half height.
      const cold = s.recCold[i] ?? 0;
      for (let b = 0; b < FLAGS.length; b++) {
        if (!(r[7] & (1 << b))) continue;
        const w = Math.max(2, xb - xa), y = flagTop + b * FLAG_ROW;
        if (cold & (1 << b)) { g.fillStyle = coldInk; g.fillRect(xa, y + 3, w, FLAG_ROW - 6); }
        else { g.fillStyle = flagInk; g.fillRect(xa, y + 1, w, FLAG_ROW - 2); }
      }
    }
    // Canary failures reported by the cold path for this series.
    g.fillStyle = coldInk;
    for (const c of s.canaries) {
      if (c.at_ns < t0 || c.at_ns > t1) continue;
      const x = X(c.at_ns);
      g.fillRect(x - 0.5, valTop, 1, valH);
      g.fillText(`✕ canary ${c.failure}`, x + 2, valTop + 24);
    }
    this.drawConfBar(g, confSegs, Math.min(X(this.store.t), LEFT + pw), confTop, confH);
    g.restore();
    this.hover(X, t0, t1, pw);
  }

  /**
   * Confidence as a colour-coded bar: each run of equal confidence is a
   * block in the confidence colour from its first record to the next run,
   * labelled with its value where the block is wide enough.
   */
  private drawConfBar(g: CanvasRenderingContext2D, segs: [number, number][], xEnd: number, top: number, h: number): void {
    const runs: [number, number, number][] = [];
    for (const [x, c] of segs) {
      const last = runs[runs.length - 1];
      if (last && last[2] === c) continue;
      if (last) last[1] = x;
      runs.push([x, xEnd, c]);
    }
    if (runs.length) runs[runs.length - 1][1] = Math.max(runs[runs.length - 1][0] + 2, xEnd);
    g.save();
    g.font = "600 11px system-ui, sans-serif"; g.textAlign = "center"; g.textBaseline = "middle";
    for (const [xa, xb, c] of runs) {
      const w = Math.max(1, xb - xa);
      g.fillStyle = confColor(c); g.fillRect(xa, top + 2, w, h - 4);
      const label = String(c);
      if (w >= g.measureText(label).width + 8) {
        g.lineWidth = 3; g.strokeStyle = "rgba(0,0,0,.55)"; g.strokeText(label, xa + w / 2, top + h / 2 + 0.5);
        g.fillStyle = "#fff"; g.fillText(label, xa + w / 2, top + h / 2 + 0.5);
      }
    }
    g.restore();
  }

  /**
   * Control lane: one marker per verdict, shaped and labelled by decision
   * (✓ allow, ‖ hold, ✕ deny); verdicts on the selected series' target are
   * drawn full, others faded. Model lane: one marker per model verdict, a
   * circle for an effect judged and a diamond for other verdicts, red when
   * it carries a model hazard; or a note that the run has none.
   */
  private drawLanes(g: CanvasRenderingContext2D, X: (t: number) => number, t0: number, t1: number, pw: number,
    ctlTop: number, ctlH: number, modelTop: number, modelH: number, sel: import("./types").SeriesMeta | null): void {
    const st = this.store;
    const grid = cssVar("--grid"), muted = cssVar("--muted");
    this.lanes = { ctlTop: ctlH ? ctlTop : -1, modelTop: modelH ? modelTop : -1, ctl: [], model: [] };
    if (ctlH) {
      g.strokeStyle = grid; g.strokeRect(LEFT, ctlTop, pw, ctlH);
      const col: Record<string, string> = { allow: cssVar("--allow"), hold: cssVar("--hold"), deny: cssVar("--deny") };
      g.textAlign = "center"; g.font = "bold 12px system-ui, sans-serif";
      st.control.forEach((v, i) => {
        if (v.at_ns < t0 || v.at_ns > t1) return;
        const x = X(v.at_ns), y = ctlTop + ctlH / 2;
        const mine = !!sel && targetMatches(v.target, sel);
        g.globalAlpha = !sel || mine ? 1 : 0.35;
        g.fillStyle = col[v.decision] ?? muted;
        if (v.decision !== "allow") { g.fillRect(x - 6, ctlTop + 2, 12, ctlH - 4); g.fillStyle = cssVar("--surface"); }
        g.fillText(DECISION_GLYPH[v.decision] ?? "?", x, y + 4);
        if (i === this.selectedControl) { g.strokeStyle = cssVar("--ink"); g.lineWidth = 2; g.strokeRect(x - 7, ctlTop + 1, 14, ctlH - 2); g.lineWidth = 1; }
        this.lanes.ctl.push([x, i]);
      });
      g.globalAlpha = 1; g.textAlign = "left"; g.font = "11px system-ui, sans-serif";
    }
    if (modelH) {
      g.strokeStyle = grid; g.strokeRect(LEFT, modelTop, pw, modelH);
      if (!st.model.length) {
        g.fillStyle = muted; g.font = "10px system-ui, sans-serif";
        g.fillText("no model verdicts (no model.jsonl)", LEFT + 6, modelTop + modelH / 2 + 3.5);
        g.font = "11px system-ui, sans-serif";
      }
      st.model.forEach((r, i) => {
        if (r.at_ns < t0 || r.at_ns > t1) return;
        const x = X(r.at_ns);
        const flagged = r.flags !== 0;
        g.globalAlpha = !sel || targetMatches(r.target, sel) ? 1 : 0.35;
        g.fillStyle = flagged ? cssVar("--deny") : muted;
        g.beginPath();
        if (r.expected) g.arc(x, modelTop + modelH / 2, 4.5, 0, 2 * Math.PI);
        else { g.moveTo(x, modelTop + 2); g.lineTo(x + 5, modelTop + modelH / 2); g.lineTo(x, modelTop + modelH - 2); g.lineTo(x - 5, modelTop + modelH / 2); }
        g.fill();
        this.lanes.model.push([x, i]);
      });
      g.globalAlpha = 1;
    }
  }

  /** The control or model marker under a point, if any. */
  private markerAt(x: number, y: number): { kind: "ctl" | "model"; i: number } | null {
    const near = (list: Array<[number, number]>) => {
      let best: [number, number] | null = null;
      for (const m of list) if (Math.abs(m[0] - x) <= 7 && (!best || Math.abs(m[0] - x) < Math.abs(best[0] - x))) best = m;
      return best;
    };
    const L = this.lanes;
    if (L.ctlTop >= 0 && y >= L.ctlTop && y <= L.ctlTop + CTL_H) { const m = near(L.ctl); return m ? { kind: "ctl", i: m[1] } : null; }
    if (L.modelTop >= 0 && y >= L.modelTop && y <= L.modelTop + MODEL_H) { const m = near(L.model); return m ? { kind: "model", i: m[1] } : null; }
    return null;
  }

  private showTip(html: string): void {
    this.tip.innerHTML = html;
    this.tip.hidden = false;
    const x = Math.min(this.hoverX + 12, this.canvas.clientWidth - 300);
    this.tip.style.left = `${Math.max(0, x)}px`;
    this.tip.style.top = `24px`;
  }

  private hover(X: (t: number) => number, t0: number, t1: number, pw: number): void {
    const hit = this.markerAt(this.hoverX, this.hoverY);
    if (hit) {
      if (hit.kind === "ctl") { const v: ControlVerdict = this.store.control[hit.i]; this.showTip(`<b>control verdict</b>${controlDetail(v)}<span class="muted">click to pin in the control panel</span>`); }
      else { const r: ModelVerdict = this.store.model[hit.i]; this.showTip(modelTip(r)); }
      return;
    }
    const s = this.store.series[this.selected];
    if (!s || this.hoverX < LEFT || this.hoverX > LEFT + pw) { this.tip.hidden = true; return; }
    const t = t0 + ((this.hoverX - LEFT) / pw) * (t1 - t0);
    let best = null as null | (typeof s.rec)[number], bd = Infinity, bi = -1;
    for (let i = lowerBoundRec(s.rec, t - 120e9); i < s.rec.length; i++) {
      const r = s.rec[i];
      if (r[2] > t + 120e9) break;
      const d = t < r[2] ? r[2] - t : t > r[3] ? t - r[3] : 0;
      if (d < bd) { bd = d; best = r; bi = i; }
    }
    if (!best || Math.abs(X(best[2]) - this.hoverX) > 40 && bd > 0) { this.tip.hidden = true; return; }
    const r = best;
    const cold = s.recCold[bi] ?? 0;
    const hot = flagList(r[7] & ~cold), coldF = flagList(cold);
    const val = r[1] === 2 ? `last ${fmtNum(num(r[4]))} (min ${fmtNum(num(r[11]))}, max ${fmtNum(num(r[12]))}, n ${1 + r[8]})` : r[1] === 3 ? "—" : fmtNum(num(r[4]));
    this.showTip(`<b>${KINDS[r[1]]}</b> ${fmtTime(r[2])}${r[3] !== r[2] ? `–${fmtTime(r[3])}` : ""}<br>value ${val}<br>confidence <b>${r[5]}</b> · action ${ACTIONS[r[6]]} · rung ${RUNGS[r[9]]}<br>suppressed ${r[8]} · lag ${r[10]} ms<br>flags: ${hot.length ? hot.join(", ") : coldF.length ? "" : "none"}${coldF.length ? `${hot.length ? "; " : ""}<span class="coldtag">cold path: ${coldF.join(", ")}</span>` : ""}`);
  }
}

function modelTip(r: ModelVerdict): string {
  const e = r.expected;
  return `<b>model verdict</b> (${r.source})<br>${fmtTime(r.at_ns)} · ${r.controller}${r.action ? ` ${r.action}` : ""}${r.target ? ` on ${r.target}` : ""}` +
    (e ? `<br>expected ${expectedText(e)} · ${originTag(e)}<br>observed ${observedText(r)} · ${effectMeter(r)} of expected` : "") +
    (typeof r.prediction_error === "number" ? `<br>prediction error ${r.prediction_error.toFixed(2)}${typeof r.energy === "number" ? ` · energy ${r.energy.toFixed(2)}` : ""}` : "") +
    (typeof r.cusum === "number" ? `<br>controller contradiction ${(r.contradiction ?? 0).toFixed(2)} · CUSUM ${r.cusum.toFixed(2)}` : "") +
    `<br>hazards: ${modelHazards(r).join(", ") || "none"}` +
    (r.reasons?.length ? `<br><span class="muted">${r.reasons.map((x) => x.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!)).join("<br>")}</span>` : "");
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
