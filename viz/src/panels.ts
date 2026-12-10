// Spike ladder, scoreboard and filter health panels (HTML and inline SVG).

import { ACTIONS, FLAGS, RUNGS, RUNG_GLYPH, fmtNs, fmtNum } from "./flags";
import type { Score } from "./score";
import type { Store } from "./store";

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

export class Scoreboard {
  truth = true;
  constructor(private root: HTMLElement, private store: Store) {}
  render(sc: Score | null): void {
    const st = this.store;
    if (!this.truth) {
      // Operational view: no ground truth, only what the filter reports.
      const total = st.records.reduce((a, r) => a + (r[1] === 3 ? 0 : 1 + r[8]), 0);
      this.root.innerHTML = `<p class="legend">Ground truth is off: operational view. Samples carrying each flag (no detection scoring).</p>
        <div class="scroll"><table class="grid"><thead><tr><th>flag</th><th class="n">samples flagged</th><th class="n">share</th></tr></thead><tbody>
        ${FLAGS.map((f) => `<tr><td>${f.name}</td><td class="n">${fmtNum(st.flaggedByBit[f.bit])}</td><td class="n">${total ? pct(st.flaggedByBit[f.bit] / total) : "–"}</td></tr>`).join("")}
        </tbody></table></div>`;
      return;
    }
    if (!sc) { this.root.innerHTML = `<p class="muted">Waiting for data…</p>`; return; }
    const known = st.injections.length;
    this.root.innerHTML = `
      <p class="legend">Injections started so far: ${known}. Detected = a record on an affected series carries the hazard's flag within start…end + 3× its expected interval (ADR 12).</p>
      <div class="scroll"><table class="grid">
      <thead><tr><th>hazard</th><th>path</th><th class="n">injections</th><th class="n">detected</th><th class="n">pending</th><th class="n">missed</th><th class="n">rate</th><th class="n">TTD p50</th><th class="n">TTD max</th></tr></thead>
      <tbody>${sc.hazards.length ? sc.hazards.map((h) => `<tr>
        <td>${esc(h.hazard)}</td><td>${h.path}</td><td class="n">${h.injections}</td>
        <td class="n">${h.detected ? `✔ ${h.detected}` : "0"}</td><td class="n">${h.pending ? `… ${h.pending}` : "0"}</td><td class="n">${h.missed ? `✖ ${h.missed}` : "0"}</td>
        <td class="n">${pct(h.rate)}</td>
        <td class="n">${h.ttdP50 === null ? "–" : `${fmtNum(h.ttdP50)} ms`}</td><td class="n">${h.ttdMax === null ? "–" : `${fmtNum(h.ttdMax)} ms`}</td></tr>`).join("")
        : `<tr><td colspan="9" class="muted">No injections yet${st.done ? " (clean run)" : ""}</td></tr>`}
      </tbody></table></div>
      <dl class="kv">
        <dt>False positives</dt><dd>${fmtNum(sc.fpFlagged)} flagged of ${fmtNum(sc.fpClean)} clean samples = <b>${pct(sc.fpRate)}</b></dd>
        <dt>Unchecked samples</dt><dd>${fmtNum(sc.unchecked)}</dd>
      </dl>`;
  }
}

export class HealthPanel {
  constructor(private root: HTMLElement, private store: Store) {}
  render(): void {
    const h = this.store.health;
    const hello = this.store.hello;
    if (!h) { this.root.innerHTML = `<p class="muted">Waiting for health…</p>`; return; }
    const lat = h.latency;
    let hist = `<p class="muted">Latency not measured: verdicts replayed from ${esc(hello?.source ?? "a recorded output")}. Use live mode (or replay with compute) to measure observe().</p>`;
    if (lat && lat.count) {
      const lo = 3, hi = 20; // 8 ns .. 1 ms
      const b = lat.buckets.slice(lo, hi + 1);
      b[0] += lat.buckets.slice(0, lo).reduce((a, x) => a + x, 0);
      b[b.length - 1] += lat.buckets.slice(hi + 1).reduce((a, x) => a + x, 0);
      const max = Math.max(1, ...b);
      const bw = 300 / b.length;
      hist = `<svg viewBox="0 0 320 110" class="hist" role="img" aria-label="observe latency histogram, log2 buckets">
        ${b.map((c, i) => { const hgt = (c / max) * 80; return `<rect x="${10 + i * bw}" y="${88 - hgt}" width="${bw - 2}" height="${Math.max(c ? 1 : 0, hgt)}" rx="2" class="bar"><title>${fmtNs(2 ** (lo + i))}–${fmtNs(2 ** (lo + i + 1))}: ${c}</title></rect>`; }).join("")}
        <line x1="10" y1="88.5" x2="310" y2="88.5" class="axis"/>
        ${[0, 4, 7, 10, 14, 17].filter((i) => i < b.length).map((i) => `<text x="${10 + i * bw}" y="102" class="tick">${fmtNs(2 ** (lo + i))}</text>`).join("")}
      </svg>
      <p class="legend">observe() latency: p50 ≈ ${fmtNs(lat.p50_ns)}, p99 ≈ ${fmtNs(lat.p99_ns)}, max ${fmtNs(lat.max_ns)} over ${fmtNum(lat.count)} calls (${esc(lat.note)}).</p>`;
    }
    const total = Math.max(1, h.by_action.reduce((a, x) => a + x, 0));
    const actions = ACTIONS.map((a, i) => `<div class="hbar"><span class="lbl">${a}</span><span class="track"><span class="fill a${i}" style="width:${(h.by_action[i] / total) * 100}%"></span></span><span class="val">${fmtNum(h.by_action[i])}</span></div>`).join("");
    const reduction = h.samples_in ? 1 - h.records_out / h.samples_in : 0;
    this.root.innerHTML = `
      <dl class="kv">
        <dt>Series tracked</dt><dd>${fmtNum(h.series)}${h.overflow_series ? ` (+${fmtNum(h.overflow_series)} over cap, unchecked)` : ""}</dd>
        <dt>Samples in → records out</dt><dd>${fmtNum(h.samples_in)} → ${fmtNum(h.records_out)} (${pct(Math.max(0, reduction))} fewer)</dd>
        <dt>Suppressed (in aggregates)</dt><dd>${fmtNum(h.suppressed)}</dd>
        <dt>Simulated rate</dt><dd>${h.sim_rate ? `${fmtNum(h.sim_rate)}× real time` : "–"}</dd>
        <dt>Cold-path lag</dt><dd>${h.cold_lag_ms === null ? "n/a (cold path arrives in M5)" : `${h.cold_lag_ms} ms`}</dd>
      </dl>
      ${hist}
      <h3>Records by action</h3>${actions}
      <p class="legend">Flags seen (samples): ${FLAGS.filter((f) => this.store.flaggedByBit[f.bit]).map((f) => `${f.name} ${fmtNum(this.store.flaggedByBit[f.bit])}`).join(" · ") || "none"}</p>`;
  }
}
