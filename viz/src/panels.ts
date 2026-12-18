// Spike ladder, scoreboard, filter health, control and model panels (HTML and inline SVG).

import {
  ACTIONS, CONTROL_HAZARDS, DECISION_GLYPH, FLAGS, MODEL_HAZARDS, RUNGS, RUNG_GLYPH, flagPath, fmtNs, fmtNum, fmtUs, fmtTime, hazardPath,
  modelFlagList,
} from "./flags";
import type { ControlScore, ModelScore, Score } from "./score";
import type { Store } from "./store";
import type { ControlVerdict, Expected, Health, ModelVerdict } from "./types";

function esc(s: string): string { return s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!); }
const pct = (x: number) => `${(x * 100).toFixed(x > 0 && x < 0.01 ? 2 : 1)}%`;

export class Ladder {
  onSelect: (i: number) => void = () => {};
  selected = -1;
  constructor(private root: HTMLElement, private store: Store) {
    root.addEventListener("click", (e) => {
      const tr = (e.target as Element).closest("tr[data-idx]");
      if (tr) this.onSelect(Number(tr.getAttribute("data-idx")));
    });
  }
  render(): void {
    const rows = [...this.store.series].filter((s) => s.samplesIn > 0)
      .sort((a, b) => b.rate - a.rate || b.samplesIn - a.samplesIn).slice(0, 12);
    const ladderCounts = [0, 0, 0, 0];
    for (const s of this.store.series) if (s.samplesIn) ladderCounts[s.rung]++;
    this.root.innerHTML = `
      <p class="legend">Series on each rung: ${RUNGS.map((r, i) => `<span class="rung r${i}">${RUNG_GLYPH[i]} ${r}</span> ${ladderCounts[i]}`).join(" · ")}</p>
      <div class="scroll"><table class="grid">
      <thead><tr><th>series (busiest first)</th><th>rung</th><th class="n">in/s</th><th class="n">samples in</th><th class="n">records out</th><th class="n">suppressed</th><th class="n">out/in</th></tr></thead>
      <tbody>${rows.map((s) => `<tr data-idx="${s.meta.idx}" class="${s.meta.idx === this.selected ? "sel" : ""}" tabindex="0">
        <td title="${esc(s.meta.id)}">${esc(s.meta.name)} <span class="muted">${esc(s.meta.zone)}</span></td>
        <td><span class="rung r${s.rung}">${RUNG_GLYPH[s.rung]} ${RUNGS[s.rung]}</span></td>
        <td class="n">${fmtNum(s.rate)}</td><td class="n">${fmtNum(s.samplesIn)}</td><td class="n">${fmtNum(s.recordsOut)}</td>
        <td class="n">${fmtNum(s.suppressed)}</td><td class="n">${s.samplesIn ? pct(s.recordsOut / s.samplesIn) : "–"}</td></tr>`).join("")}
      </tbody></table></div>`;
  }
}


const ms = (x: number | null) => (x === null ? "–" : `${fmtNum(x)} ms`);
const tick = (n: number, g: string) => (n ? `${g} ${n}` : "0");

function decisionTag(d: string): string { return `<span class="dec ${esc(d)}">${DECISION_GLYPH[d] ?? "?"} ${esc(d)}</span>`; }

export class Scoreboard {
  truth = true;
  constructor(private root: HTMLElement, private store: Store) {}
  render(sc: Score | null, csc: ControlScore | null, msc: ModelScore | null): void {
    const st = this.store;
    const cold = st.layers.cold;
    if (!this.truth) {
      // Operational view: no ground truth, only what the filters report.
      const total = st.records.reduce((a, r) => a + (r[1] === 3 ? 0 : 1 + r[8]), 0);
      const ctl = (st.hasControl() ? this.controlOperational() : "") + (st.hasModel() ? this.modelOperational() : "");
      this.root.innerHTML = `<p class="legend">Ground truth is off: operational view. Samples carrying each flag (no detection scoring)${cold ? "; “from cold” counts those whose flag came from the cold path" : ""}.</p>
        <div class="scroll"><table class="grid"><thead><tr><th>flag</th><th>set by</th><th class="n">samples flagged</th>${cold ? `<th class="n">from cold</th>` : ""}<th class="n">share</th></tr></thead><tbody>
        ${FLAGS.map((f) => `<tr><td>${f.name}</td><td>${f.bit < 10 ? flagPath(f.bit) : "hot"}</td><td class="n">${fmtNum(st.flaggedByBit[f.bit])}</td>${cold ? `<td class="n">${fmtNum(st.coldByBit[f.bit])}</td>` : ""}<td class="n">${total ? pct(st.flaggedByBit[f.bit] / total) : "–"}</td></tr>`).join("")}
        </tbody></table></div>${ctl}`;
      return;
    }
    if (!sc) { this.root.innerHTML = `<p class="muted">Waiting for data…</p>`; return; }
    const known = st.injections.length;
    const sensor = sc.hazards.filter((h) => h.path === "hot" || h.path === "cold");
    this.root.innerHTML = `
      <h3>Observability filter <span class="muted">hot${cold ? " + cold" : ""} path</span></h3>
      <p class="legend">Injections started so far: ${known}. Detected = a record on an affected series carries the hazard's flag within start…end + 3× its expected interval (ADR 12).${cold ? " “via” says whether a detecting flag came from the hot path, the cold path (published table) or both." : ""}</p>
      <div class="scroll"><table class="grid">
      <thead><tr><th>hazard</th><th>path</th><th class="n">injections</th><th class="n">detected</th>${cold ? `<th>via</th>` : ""}<th class="n">pending</th><th class="n">missed</th><th class="n">rate</th><th class="n">TTD p50</th><th class="n">TTD max</th></tr></thead>
      <tbody>${sensor.length ? sensor.map((h) => `<tr class="${h.path === "cold" ? "coldrow" : ""}">
        <td>${esc(h.hazard)}</td><td>${h.path}</td><td class="n">${h.injections}</td>
        <td class="n">${tick(h.detected, "✔")}</td>${cold ? `<td>${h.detected ? [h.byHot ? `hot ${h.byHot}` : "", h.byCold ? `<span class="coldtag">cold ${h.byCold}</span>` : ""].filter(Boolean).join(" · ") : "–"}</td>` : ""}
        <td class="n">${h.pending ? `… ${h.pending}` : "0"}</td><td class="n">${tick(h.missed, "✖")}</td>
        <td class="n">${pct(h.rate)}</td><td class="n">${ms(h.ttdP50)}</td><td class="n">${ms(h.ttdMax)}</td></tr>`).join("")
        : `<tr><td colspan="${cold ? 10 : 9}" class="muted">No sensor injections yet${st.done ? " (none in this run)" : ""}</td></tr>`}
      </tbody></table></div>
      <dl class="kv">
        <dt>False positives</dt><dd>${fmtNum(sc.fpFlagged)} flagged of ${fmtNum(sc.fpClean)} clean samples = <b>${pct(sc.fpRate)}</b>${cold ? ` (cold path only: ${fmtNum(sc.fpColdOnly)})` : ""}</dd>
        <dt>Unchecked samples</dt><dd>${fmtNum(sc.unchecked)}${cold && sc.unchecked ? " (cold path down or not yet judged)" : ""}</dd>
      </dl>
      ${this.controlSection(csc)}
      ${this.modelSection(msc)}`;
  }

  private controlSection(c: ControlScore | null): string {
    const st = this.store;
    if (!c || (!st.hasControl() && !c.hazards.length)) {
      return st.injections.some((i) => hazardPath(i.hazard) === "control")
        ? `<h3>Control filter</h3><p class="legend">This run has control-hazard injections but no control.jsonl: run plausibility-control (viz/README.md).</p>` : "";
    }
    return `<h3>Control filter <span class="muted">control.jsonl</span></h3>
      <p class="legend">Detected = a verdict for the injection's target carries the hazard's flag between its start and its end + 30 s (control-filter.md).</p>
      <div class="scroll"><table class="grid">
      <thead><tr><th>control hazard</th><th class="n">injections</th><th class="n">detected</th><th class="n">pending</th><th class="n">missed</th><th class="n">TTD p50</th><th class="n">TTD max</th></tr></thead>
      <tbody>${c.hazards.length ? c.hazards.map((h) => `<tr><td>${esc(h.hazard)}</td><td class="n">${h.injections}</td><td class="n">${tick(h.detected, "✔")}</td>
        <td class="n">${h.pending ? `… ${h.pending}` : "0"}</td><td class="n">${tick(h.missed, "✖")}</td><td class="n">${ms(h.ttdP50)}</td><td class="n">${ms(h.ttdMax)}</td></tr>`).join("")
        : `<tr><td colspan="7" class="muted">No control-hazard injections${st.done ? " in this run" : " yet"}</td></tr>`}
      </tbody></table></div>
      <dl class="kv">
        <dt>Flagged clean verdicts</dt><dd>${c.flaggedClean} of ${c.cleanVerdicts} on targets with no injection active</dd>
        <dt>Decisions</dt><dd>${decisionTag("allow")} ${c.decisions.allow} · ${decisionTag("hold")} ${c.decisions.hold} · ${decisionTag("deny")} ${c.decisions.deny}</dd>
      </dl>`;
  }

  private modelSection(m: ModelScore | null): string {
    const st = this.store;
    if (!st.hasModel()) {
      return st.injections.some((i) => hazardPath(i.hazard) === "model")
        ? `<h3>Model filter</h3><p class="legend">This run has model-hazard injections but no model.jsonl: run plausibility-model (viz/README.md).</p>` : "";
    }
    if (!m) return "";
    const by = Object.entries(m.flaggedCleanByHazard).map(([h, n]) => `${h} ${n}`).join(", ");
    return `<h3>Model filter <span class="muted">model.jsonl</span></h3>
      <p class="legend">Detected = a verdict for the injection's target carries the hazard's model flag between its start and its end + 30 s (model-filter.md; wrong_bottleneck is scored as model_mismatch, stale_runbook as model_missing_updates).</p>
      <div class="scroll"><table class="grid">
      <thead><tr><th>model hazard</th><th class="n">injections</th><th class="n">detected</th><th class="n">pending</th><th class="n">missed</th><th class="n">TTD p50</th><th class="n">TTD max</th></tr></thead>
      <tbody>${m.hazards.length ? m.hazards.map((h) => `<tr><td>${esc(h.hazard)}</td><td class="n">${h.injections}</td><td class="n">${tick(h.detected, "✔")}</td>
        <td class="n">${h.pending ? `… ${h.pending}` : "0"}</td><td class="n">${tick(h.missed, "✖")}</td><td class="n">${ms(h.ttdP50)}</td><td class="n">${ms(h.ttdMax)}</td></tr>`).join("")
        : `<tr><td colspan="7" class="muted">No model-hazard injections${st.done ? " in this run" : " yet"}</td></tr>`}
      </tbody></table></div>
      <dl class="kv">
        <dt>Flagged clean verdicts</dt><dd>${m.flaggedClean} of ${m.cleanVerdicts} on targets with no injection active${by ? ` (${esc(by)})` : ""}</dd>
        ${m.otherPaths.length ? `<dt>Control injections</dt><dd>with a model flag on their target: ${m.otherPaths.map((o) => `${esc(o.hazard)} ${o.flagged}/${o.injections}`).join(", ")}</dd>` : ""}
      </dl>`;
  }

  private modelOperational(): string {
    const by = new Map<string, number>();
    for (const v of this.store.model) for (const h of modelFlagList(v.flags)) by.set(h, (by.get(h) ?? 0) + 1);
    return `<h3>Model filter</h3><div class="scroll"><table class="grid"><thead><tr><th>model hazard</th><th class="n">verdicts flagged</th></tr></thead><tbody>
      ${MODEL_HAZARDS.map((h) => `<tr><td>${h}</td><td class="n">${by.get(h) ?? 0}</td></tr>`).join("")}</tbody></table></div>`;
  }

  private controlOperational(): string {
    const by = new Map<string, number>();
    for (const v of this.store.control) for (const h of v.hazards) by.set(h, (by.get(h) ?? 0) + 1);
    return `<h3>Control filter</h3><div class="scroll"><table class="grid"><thead><tr><th>control hazard</th><th class="n">verdicts flagged</th></tr></thead><tbody>
      ${CONTROL_HAZARDS.map((h) => `<tr><td>${h}</td><td class="n">${by.get(h) ?? 0}</td></tr>`).join("")}</tbody></table></div>`;
  }
}

export class HealthPanel {
  constructor(private root: HTMLElement, private store: Store) {}
  render(): void {
    const h = this.store.health;
    const hello = this.store.hello;
    if (!h) { this.root.innerHTML = `<p class="muted">Waiting for health…</p>`; return; }
    const lat = h.latency;
    let hist = `<h3>Filter overhead</h3><p class="muted">Not measured: verdicts replayed from ${esc(hello?.source ?? "a recorded output")} without timings. Use live mode, or regenerate the run with plausibility-cold run, which records latency.jsonl.</p>`;
    if (lat && lat.count) {
      const lo = 3, hi = 20; // 8 ns .. 1 ms
      const b = lat.buckets.slice(lo, hi + 1);
      b[0] += lat.buckets.slice(0, lo).reduce((a, x) => a + x, 0);
      b[b.length - 1] += lat.buckets.slice(hi + 1).reduce((a, x) => a + x, 0);
      const max = Math.max(1, ...b);
      const bw = 300 / b.length;
      const us = (ns: number) => (lat.res_ns && ns < lat.res_ns ? `&lt;&nbsp;${fmtUs(lat.res_ns)}` : fmtUs(ns));
      const cell = (k: string, ns: number) => `<td><span class="k">${k}</span><b>${us(ns)}</b></td>`;
      hist = `<h3>Filter overhead <span class="muted">hot path, per sample, µs</span></h3>
      <table class="overhead"><tr>${cell("min", lat.min_ns)}${cell("mean", lat.mean_ns)}${cell("p50", lat.p50_ns)}${cell("p99", lat.p99_ns)}${cell("p99.9", lat.p999_ns)}${cell("max", lat.max_ns)}</tr></table>
      <svg viewBox="0 0 320 110" class="hist" role="img" aria-label="observe latency histogram, log2 buckets">
        ${b.map((c, i) => { const hgt = (c / max) * 80; return `<rect x="${10 + i * bw}" y="${88 - hgt}" width="${bw - 2}" height="${Math.max(c ? 1 : 0, hgt)}" rx="2" class="bar"><title>${fmtNs(2 ** (lo + i))}–${fmtNs(2 ** (lo + i + 1))}: ${c}</title></rect>`; }).join("")}
        <line x1="10" y1="88.5" x2="310" y2="88.5" class="axis"/>
        ${[0, 4, 7, 10, 14, 17].filter((i) => i < b.length).map((i) => `<text x="${10 + i * bw}" y="102" class="tick">${fmtNs(2 ** (lo + i))}</text>`).join("")}
      </svg>
      <p class="legend">${fmtNum(lat.count)} observe() calls ${lat.origin === "recorded" ? "so far, " : ""}${esc(lat.note)}. At the mean, observe() alone could check about ${fmtNum(Math.round(1e3 / Math.max(lat.mean_ns, 1)))} million samples a second on one core. Clock step ${fmtNs(lat.res_ns)}; percentiles within about 5 %.</p>`;
    }
    const total = Math.max(1, h.by_action.reduce((a, x) => a + x, 0));
    const actions = ACTIONS.map((a, i) => `<div class="hbar"><span class="lbl">${a}</span><span class="track"><span class="fill a${i}" style="width:${(h.by_action[i] / total) * 100}%"></span></span><span class="val">${fmtNum(h.by_action[i])}</span></div>`).join("");
    const reduction = h.samples_in ? 1 - h.records_out / h.samples_in : 0;
    const st = this.store;
    this.root.innerHTML = `
      <dl class="kv">
        <dt>Series tracked</dt><dd>${fmtNum(h.series)}${h.overflow_series ? ` (+${fmtNum(h.overflow_series)} over cap, unchecked)` : ""}</dd>
        <dt>Samples in → records out</dt><dd>${fmtNum(h.samples_in)} → ${fmtNum(h.records_out)} (${pct(Math.max(0, reduction))} fewer)</dd>
        <dt>Suppressed (in aggregates)</dt><dd>${fmtNum(h.suppressed)}</dd>
        <dt>Simulated rate</dt><dd>${h.sim_rate ? `${fmtNum(h.sim_rate)}× real time` : "–"}</dd>
        <dt>Cold path</dt><dd>${coldStatus(h)}</dd>
        <dt>Control filter</dt><dd>${st.hasControl() ? `${st.control.length} verdicts: ${decisionTag("allow")} ${count(st, "allow")} · ${decisionTag("hold")} ${count(st, "hold")} · ${decisionTag("deny")} ${count(st, "deny")}` : `<span class="muted">not in this run (no control.jsonl)</span>`}</dd>
        <dt>Model filter</dt><dd>${st.hasModel() ? `${st.model.length} verdicts, ${st.model.filter((r) => r.flags).length} flagged, ${st.model.filter((r) => r.expected).length} effects judged` : `<span class="muted">not in this run (no model.jsonl)</span>`}</dd>
      </dl>
      ${hist}
      <h3>Records by action</h3>${actions}
      <p class="legend">Flags seen (samples): ${FLAGS.filter((f) => st.flaggedByBit[f.bit]).map((f) => `${f.name} ${fmtNum(st.flaggedByBit[f.bit])}${st.coldByBit[f.bit] ? ` (cold ${fmtNum(st.coldByBit[f.bit])})` : ""}`).join(" · ") || "none"}</p>`;
  }
}

function count(st: Store, d: "allow" | "hold" | "deny"): number {
  let n = 0; for (const c of st.controlCounts.values()) n += c[d]; return n;
}

function coldStatus(h: Health): string {
  const c = h.cold;
  if (!c) return `<span class="muted">not in this run (hot path only)</span>`;
  if (c.valid_until_ns === null) return `<span class="cold-down">? starting: no cold verdicts published yet, records carry UNCHECKED</span>`;
  const lag = h.cold_lag_ms === null ? "" : `last table ${fmtNum(h.cold_lag_ms / 1000)} s ago, `;
  if (c.up) return `<span class="cold-up">▲ up</span> · ${lag}${fmtNum(c.tables)} tables · ${c.flagged_series} series with cold flags · ${c.canary_failures} canary failures`;
  return `<span class="cold-down">▼ DOWN</span>${c.down_since_ns !== null ? ` since ${fmtTime(c.down_since_ns)}` : ""}: tables stopped (${lag}validity lapsed), records carry UNCHECKED (${fmtNum(c.unchecked_records)} so far); hot-path flags continue`;
}

/** Control panel: per-controller decisions, recent verdicts, and the selected verdict with its receipt. */
export class ControlPanel {
  /** Index into store.control of the pinned verdict, or -1. */
  selected = -1;
  onSelect: (i: number) => void = () => {};
  constructor(private root: HTMLElement, private store: Store) {
    root.addEventListener("click", (e) => {
      const tr = (e.target as Element).closest("tr[data-cv]");
      if (tr) this.onSelect(Number(tr.getAttribute("data-cv")));
    });
  }
  render(): void {
    const st = this.store;
    if (!st.hasControl()) {
      this.root.innerHTML = `<p class="muted">No control verdicts in this run. Replay a run directory with <code>control.jsonl</code> written by <code>plausibility-control run</code> (see viz/README.md) to see each controller action judged allow, hold or deny.</p>`;
      return;
    }
    const ctrls = [...st.controlCounts.entries()].sort(([a], [b]) => (a < b ? -1 : 1));
    const recent = st.control.map((v, i) => [v, i] as const).slice(-12).reverse();
    const sel = st.control[this.selected];
    this.root.innerHTML = `
      <div class="scroll"><table class="grid"><thead><tr><th>controller</th><th class="n">${decisionTag("allow")}</th><th class="n">${decisionTag("hold")}</th><th class="n">${decisionTag("deny")}</th><th class="n">timer</th></tr></thead>
      <tbody>${ctrls.map(([c, n]) => `<tr><td>${esc(c)}</td><td class="n">${n.allow}</td><td class="n">${n.hold}</td><td class="n">${n.deny}</td><td class="n">${n.timer}</td></tr>`).join("")
        || `<tr><td colspan="5" class="muted">No verdicts yet</td></tr>`}</tbody></table></div>
      <h3>Latest verdicts <span class="hint">click a row or a timeline marker for details</span></h3>
      <div class="scroll"><table class="grid"><thead><tr><th>time</th><th>controller</th><th>action</th><th>target</th><th>decision</th><th>hazards</th></tr></thead>
      <tbody>${recent.map(([v, i]) => `<tr data-cv="${i}" tabindex="0" class="${i === this.selected ? "sel" : ""}"><td>${fmtTime(v.at_ns)}</td><td>${esc(v.controller)}</td><td>${esc(v.action)}${v.source === "timer" ? " <span class=\"muted\">(timer)</span>" : ""}</td><td>${esc(v.target)}</td><td>${decisionTag(v.decision)}</td><td>${esc(v.hazards.join(", ") || "–")}</td></tr>`).join("")}</tbody></table></div>
      ${sel ? `<h3>Selected verdict</h3>${controlDetail(sel)}` : ""}`;
  }
}

export function controlDetail(v: ControlVerdict): string {
  const r = v.receipt;
  return `<dl class="kv">
    <dt>At</dt><dd>${fmtTime(v.at_ns)} (${v.source})</dd>
    <dt>Action</dt><dd>${esc(v.controller)} → ${esc(v.action)} on ${esc(v.target)}</dd>
    <dt>Decision</dt><dd>${decisionTag(v.decision)}${v.fallback_action ? ` (fallback ${esc(v.fallback_action)})` : ""}</dd>
    <dt>Hazards</dt><dd>${esc(v.hazards.join(", ") || "none")}${v.flags ? ` (flags 0x${v.flags.toString(16)})` : ""}</dd>
    ${v.reasons?.length ? `<dt>Reasons</dt><dd>${v.reasons.map(esc).join("<br>")}</dd>` : ""}
    <dt>Evidence</dt><dd>coherence ${v.coherence}${v.min_confidence !== undefined ? ` · min signal confidence ${v.min_confidence}` : ""}${v.controller_e_value !== undefined ? ` · controller e-value ${fmtNum(v.controller_e_value)}` : ""}</dd>
    ${r ? `<dt>Receipt</dt><dd>#${r.sequence} · gate ${esc(r.gate)} · e ${fmtNum(r.e_value)}<br><code title="${esc(r.hash)}">${esc(r.hash.slice(0, 16))}…</code> ← <code title="${esc(r.previous_hash)}">${esc(r.previous_hash.slice(0, 16))}…</code></dd>` : ""}
  </dl>`;
}

/** Arrow for a direction of change. */
const ARROW: Record<string, string> = { up: "↑", down: "↓" };
/** A relative change as a percentage: one decimal below 10 %, else whole. */
const pctOf = (x: number) => { const a = Math.abs(x) * 100; return `${a < 10 ? Math.round(a * 10) / 10 : Math.round(a)} %`; };

/** "declared (call)", "declared (contract)" or "learned": where an expected effect came from. */
export function originTag(e: Expected): string {
  return e.origin === "learned"
    ? `<span class="origin learned" title="learned from earlier action and outcome pairs: lower confidence, mismatch below 25 % of the effect">learned</span>`
    : `<span class="origin declared" title="declared ${e.origin === "call" ? "by the call itself" : "in the controller's contract"}">declared (${esc(e.origin)})</span>`;
}

/** Expected effect: signal, zone, direction, magnitude and deadline. */
export function expectedText(e: Expected): string {
  return `${esc(e.signal)} <span class="muted">${esc(e.zone)}</span> ${ARROW[e.direction] ?? "?"} ${pctOf(e.magnitude)} within ${fmtNum(e.deadline_s)} s`;
}

/** Observed change in the expected signal, signed by direction (achieved is along the expected direction). */
export function observedText(r: ModelVerdict): string {
  const e = r.expected;
  if (!e || typeof r.achieved !== "number") return "–";
  const dir = r.achieved >= 0 ? e.direction : e.direction === "up" ? "down" : "up";
  return `${ARROW[dir]} ${pctOf(r.achieved)}`;
}

/** Share of the expected effect that appeared, as a meter (0 to 100 %, or "against" when it moved the other way). */
export function effectMeter(r: ModelVerdict): string {
  const e = r.expected;
  if (!e || typeof r.achieved !== "number" || !(e.magnitude > 0)) return "–";
  const x = Math.max(-1, Math.min(1, r.achieved / e.magnitude));
  const bad = (r.flags & 1) !== 0;
  return `<span class="meter${bad ? " bad" : ""}" role="img" aria-label="${Math.round(x * 100)} % of the expected effect"><span style="width:${Math.max(0, x) * 100}%"></span></span> ${x < 0 ? "against" : `${Math.round(x * 100)} %`}`;
}

/**
 * Model panel: per controller, verdicts, model hazards, contradiction and
 * CUSUM; each judged effect, expected against observed, and whether it was
 * declared or learned; and the other findings with their reasons.
 */
export class ModelPanel {
  constructor(private root: HTMLElement, private store: Store) {}
  render(): void {
    const st = this.store;
    const modelInj = st.injections.filter((i) => hazardPath(i.hazard) === "model");
    if (!st.hasModel()) {
      this.root.innerHTML = `<p class="muted">No model verdicts in this run. Replay a run directory with <code>model.jsonl</code> written by <code>plausibility-model run</code> (see viz/README.md) to see, for each allowed controller action, the effect its controller expected against the observed change, and the model hazards (mismatch, missing inputs, missing or too rapid or infrequent or delayed updates, coordination, degradation).</p>
        ${modelInj.length ? `<p class="legend">${modelInj.length} model-path injection${modelInj.length > 1 ? "s" : ""} so far in this run (${esc([...new Set(modelInj.map((i) => i.hazard))].join(", "))}).</p>` : ""}`;
      return;
    }
    const per = new Map<string, { n: number; flagged: number; effects: number; mismatched: number; hazards: Map<string, number>; contradiction?: number; cusum?: number }>();
    for (const r of st.model) {
      let e = per.get(r.controller);
      if (!e) per.set(r.controller, (e = { n: 0, flagged: 0, effects: 0, mismatched: 0, hazards: new Map() }));
      e.n++;
      if (r.flags) e.flagged++;
      if (r.expected) { e.effects++; if (r.flags & 1) e.mismatched++; }
      for (const h of modelHazards(r)) e.hazards.set(h, (e.hazards.get(h) ?? 0) + 1);
      if (typeof r.contradiction === "number") e.contradiction = r.contradiction;
      if (typeof r.cusum === "number") e.cusum = r.cusum;
    }
    const effects = st.model.filter((r) => r.expected).slice(-12).reverse();
    const findings = st.model.filter((r) => !r.expected && (r.flags || r.reasons?.length)).slice(-10).reverse();
    this.root.innerHTML = `
      <div class="scroll"><table class="grid"><thead><tr><th>controller</th><th class="n">verdicts</th><th class="n">flagged</th><th class="n">effects judged</th><th class="n">mismatched</th><th>model hazards</th><th class="n">contradiction</th><th class="n">CUSUM</th></tr></thead>
      <tbody>${[...per.entries()].sort(([a], [b]) => (a < b ? -1 : 1)).map(([c, e]) => `<tr><td>${esc(c)}</td><td class="n">${e.n}</td><td class="n">${e.flagged}</td><td class="n">${e.effects}</td><td class="n">${e.mismatched ? `✕ ${e.mismatched}` : "0"}</td>
        <td>${esc([...e.hazards.entries()].map(([h, n]) => `${h} ${n}`).join(", ") || "–")}</td><td class="n">${numOr(e.contradiction)}</td><td class="n">${numOr(e.cusum)}</td></tr>`).join("")}</tbody></table></div>
      <h3>Expected versus observed effect <span class="hint">each effect judged at its deadline, latest first</span></h3>
      <div class="scroll"><table class="grid model-effects"><thead><tr><th>time</th><th>controller</th><th>action on target</th><th>expected</th><th>origin</th><th>observed</th><th>of expected</th><th class="n">error</th><th class="n">energy</th><th>verdict</th></tr></thead>
      <tbody>${effects.map((r) => `<tr class="${r.flags & 1 ? "mismatch" : ""}"><td>${fmtTime(r.at_ns)}</td><td>${esc(r.controller)}</td><td>${esc(r.action)} on ${esc(r.target)}</td>
        <td>${expectedText(r.expected!)}</td><td>${originTag(r.expected!)}</td><td>${observedText(r)}</td><td>${effectMeter(r)}</td>
        <td class="n">${numOr(r.prediction_error)}</td><td class="n">${numOr(r.energy)}</td>
        <td>${r.flags ? `<span class="dec deny">✕ ${esc(modelHazards(r).join(", "))}</span>` : `<span class="dec">✓ met</span>`}</td></tr>`).join("")
        || `<tr><td colspan="10" class="muted">No effects judged yet</td></tr>`}</tbody></table></div>
      <h3>Other findings <span class="hint">checks at calls and timers, and effects dropped unjudged</span></h3>
      <div class="scroll"><table class="grid"><thead><tr><th>time</th><th>controller</th><th>action / target</th><th>hazards</th><th>reason</th></tr></thead>
      <tbody>${findings.map((r) => `<tr><td>${fmtTime(r.at_ns)}</td><td>${esc(r.controller)}</td><td>${esc([r.action, r.target].filter(Boolean).join(" on "))}${r.source === "timer" ? ` <span class="muted">(timer)</span>` : ""}</td>
        <td>${r.flags ? `<span class="dec deny">${esc(modelHazards(r).join(", "))}</span>` : "–"}</td><td>${esc((r.reasons ?? []).join("; ") || "–")}</td></tr>`).join("")
        || `<tr><td colspan="5" class="muted">None yet</td></tr>`}</tbody></table></div>`;
  }
}

/** A model verdict's hazard names: its `hazards`, else its flag bits read against MODEL_HAZARDS. */
export function modelHazards(r: ModelVerdict): string[] {
  return r.hazards?.length ? r.hazards : modelFlagList(r.flags ?? 0);
}

function numOr(x: unknown): string { return typeof x === "number" && isFinite(x) ? (Math.abs(x) < 10 ? x.toFixed(2) : fmtNum(x)) : "–"; }
