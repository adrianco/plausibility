// Topology view: the payment system drawn from the truth `series` and `edge`
// lines, each telemetry path coloured by the current confidence of the
// signals it carries. Cold-path flags, canary failures, the cold path's
// state and the control filter's decisions are drawn on top.

import { DECISION_GLYPH, HAZARD_MASK, RUNGS, RUNG_GLYPH, UNCHECKED, confColor, flagList, fmtTime } from "./flags";
import type { SeriesData, Store } from "./store";
import type { ControlVerdict } from "./types";

const SVGNS = "http://www.w3.org/2000/svg";
const W = 1000, H = 590;
const LANE_H = 150, LANE0 = 80;
const COL: Record<string, number> = { customer: 80, api: 240, fraud: 400, payment: 560, agent: 760 };
const NODE_W = 116, NODE_H = 42;
/** Simulated time an action stays drawn on the topology. */
const ACTION_SHOW_NS = 90e9;

interface Pos { x: number; y: number; w: number; h: number; kind: "component" | "agent" | "gateway" | "sink" | "controller" | "canary" }
interface Agg { series: SeriesData[]; minConf: number; hazards: number; cold: number; unchecked: boolean; rung: number; suppressed: number; seen: boolean }

function esc(s: string): string { return s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!); }

export class Topology {
  private svg: SVGSVGElement;
  private zones: string[] = [];
  private pos = new Map<string, Pos>();
  private layoutEpoch = -1;
  onSelect: (seriesIdx: number) => void = () => {};
  truth = true;

  constructor(root: HTMLElement, private store: Store) {
    this.svg = document.createElementNS(SVGNS, "svg");
    this.svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
    this.svg.setAttribute("role", "img");
    this.svg.setAttribute("aria-label", "System topology coloured by signal confidence");
    this.svg.classList.add("topo");
    root.appendChild(this.svg);
    this.svg.addEventListener("click", (e) => {
      const g = (e.target as Element).closest("[data-node]");
      if (!g) return;
      const agg = this.aggregate().get(g.getAttribute("data-node")!);
      if (!agg || !agg.series.length) return;
      // Select the worst signal of the node.
      const worst = [...agg.series].sort((a, b) => (a.lastConf < 0 ? 256 : a.lastConf) - (b.lastConf < 0 ? 256 : b.lastConf) || b.samplesIn - a.samplesIn)[0];
      this.onSelect(worst.meta.idx);
    });
  }

  private layout(): void {
    const st = this.store;
    const nodes = new Set<string>();
    for (const e of st.edges) { nodes.add(e.from); nodes.add(e.to); }
    for (const s of st.series) nodes.add(s.meta.zone === "global" ? s.meta.component : s.key());
    const zones = new Set<string>();
    for (const n of nodes) { const z = n.split(".")[1]; if (z && z.length <= 2) zones.add(z); }
    this.zones = [...zones].sort().slice(0, 3);
    this.pos.clear();
    const ctrls = [...new Set([...st.controllers.map((c) => c.controller), ...st.edges.filter((e) => e.relation === "controls").map((e) => e.from)])];
    ctrls.forEach((c, i) => this.pos.set(c, { x: 110 + i * 170, y: 34, w: 140, h: 34, kind: "controller" }));
    this.zones.forEach((z, zi) => {
      const y0 = LANE0 + zi * (LANE_H + 10);
      for (const [comp, x] of Object.entries(COL)) {
        this.pos.set(`${comp}.${z}`, { x, y: y0 + 46, w: NODE_W, h: NODE_H, kind: comp === "agent" ? "agent" : "component" });
      }
      this.pos.set(`canary.${z}`, { x: COL.agent, y: y0 + 118, w: 84, h: 26, kind: "canary" });
    });
    const mid = LANE0 + ((this.zones.length || 1) * (LANE_H + 10)) / 2 - 5;
    this.pos.set("otelgw", { x: 920, y: mid - 70, w: 110, h: NODE_H, kind: "gateway" });
    this.pos.set("plausibility", { x: 920, y: mid + 80, w: 110, h: NODE_H, kind: "sink" });
    // Anything else (unknown components) along the bottom.
    let k = 0;
    for (const n of nodes) if (!this.pos.has(n) && !n.startsWith("zone.")) this.pos.set(n, { x: 80 + (k++ % 8) * 120, y: H - 20, w: 110, h: 24, kind: "component" });
  }

  aggregate(): Map<string, Agg> {
    const m = new Map<string, Agg>();
    for (const s of this.store.series) {
      const k = s.meta.zone === "global" ? s.meta.component : s.key();
      let a = m.get(k);
      if (!a) m.set(k, (a = { series: [], minConf: 256, hazards: 0, cold: 0, unchecked: false, rung: 0, suppressed: 0, seen: false }));
      a.series.push(s);
      if (s.lastConf >= 0) { a.seen = true; a.minConf = Math.min(a.minConf, s.lastConf); a.hazards |= s.lastFlags & HAZARD_MASK; a.cold |= s.lastCold & HAZARD_MASK; if (s.lastFlags & UNCHECKED) a.unchecked = true; }
      a.rung = Math.max(a.rung, s.rung);
      a.suppressed += s.suppressed;
    }
    return m;
  }

  /** Zone state from operational events (controller actions) and, with truth on, injected faults. */
  private zoneState(): Map<string, { offline: string | null; fault: string | null }> {
    const out = new Map<string, { offline: string | null; fault: string | null }>();
    for (const z of this.zones) out.set(z, { offline: null, fault: null });
    for (const a of this.store.actions) {
      if (a.at_ns > this.store.t) continue;
      const z = a.target.startsWith("zone.") ? a.target.slice(5) : a.target.split(".")[1];
      const st = out.get(z ?? "");
      if (!st) continue;
      if (a.controller === "chaos") {
        const until = Number((a.params as Record<string, unknown> | null)?.until_ns ?? Infinity);
        st.fault = this.store.t < until ? `${(a.params as Record<string, unknown> | null)?.fault ?? a.action} on ${a.target}` : null;
      } else if (a.action === "shift_traffic") {
        const w = Number((a.params as Record<string, unknown> | null)?.weight ?? 1);
        st.offline = w === 0 ? `traffic shifted away by ${a.controller}` : null;
      } else if (a.action === "restore_traffic") st.offline = null;
    }
    return out;
  }

  render(): void {
    const st = this.store;
    if (this.layoutEpoch !== st.series.length + st.edges.length * 1000) { this.layout(); this.layoutEpoch = st.series.length + st.edges.length * 1000; }
    const agg = this.aggregate();
    const zs = this.zoneState();
    const injected = new Map<string, string[]>();
    if (this.truth) for (const inj of st.injections) {
      if (inj.start_ns > st.t || st.t > inj.end_ns) continue;
      for (const i of inj.series) { const s = st.series[i]; if (!s) continue; const k = s.meta.zone === "global" ? s.meta.component : s.key(); (injected.get(k) ?? injected.set(k, []).get(k)!).push(inj.hazard); }
    }
    const P: string[] = [];
    P.push(`<defs>
      <pattern id="hatch" width="8" height="8" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><rect width="3" height="8" class="hatch"/></pattern>
      <marker id="arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto"><path d="M0,0 L8,4 L0,8 z" class="arrowhead"/></marker>
    </defs>`);
    // Zone lanes.
    this.zones.forEach((z, zi) => {
      const y0 = LANE0 + zi * (LANE_H + 10);
      const s = zs.get(z)!;
      P.push(`<rect x="14" y="${y0}" width="${COL.agent + 74}" height="${LANE_H}" rx="10" class="lane"/>`);
      if (s.offline || (this.truth && s.fault)) P.push(`<rect x="14" y="${y0}" width="${COL.agent + 74}" height="${LANE_H}" rx="10" fill="url(#hatch)" class="offline"/>`);
      // Top right of the lane, clear of the first node's injected-hazard label.
      P.push(`<text x="${COL.agent + 80}" y="${y0 + 16}" class="lane-label" text-anchor="end" style="text-anchor:end">zone ${esc(z)}</text>`);
      const notes = [s.offline ? `OFFLINE: ${s.offline}` : "", this.truth && s.fault ? `FAULT (truth): ${s.fault}` : ""].filter(Boolean).join(" · ");
      if (notes) P.push(`<text x="24" y="${y0 + LANE_H - 8}" class="lane-alert">⚠ ${esc(notes)}</text>`);
    });
    const pathStyle = (a: Agg | undefined): { cls: string; color: string } => {
      if (!a || !a.seen) return { cls: "path nodata", color: "" };
      if (a.unchecked && !a.hazards) return { cls: "path unchecked", color: "" };
      return { cls: a.rung > 0 ? "path suppressed" : "path", color: confColor(Math.min(255, a.minConf)) };
    };
    // Edges.
    const busIdx: Record<string, number> = {};
    for (const e of st.edges) {
      const a = this.pos.get(e.from), b = this.pos.get(e.to);
      if (!a || !b) continue;
      if (e.relation === "calls") {
        P.push(`<line x1="${a.x + a.w / 2}" y1="${a.y}" x2="${b.x - b.w / 2 - 3}" y2="${b.y}" class="call" marker-end="url(#arrow)"/>`);
      } else if (e.relation === "observed_by") {
        const { cls, color } = pathStyle(agg.get(e.from));
        let d: string;
        if (a.kind === "canary") d = `M${a.x},${a.y - a.h / 2} V${b.y + b.h / 2}`;
        else {
          const k = (busIdx[e.to] = (busIdx[e.to] ?? -1) + 1);
          const busY = a.y + 38 + k * 9;
          const inX = b.x - 46 + k * 12;
          d = `M${a.x},${a.y + a.h / 2} V${busY} H${inX} V${b.y + b.h / 2}`;
        }
        P.push(`<path d="${d}" class="${cls}" ${color ? `style="stroke:${color}"` : ""}><title>${esc(e.from)} telemetry → ${esc(e.to)}</title></path>`);
      } else if (e.relation === "exports_to") {
        const { cls, color } = pathStyle(agg.get(e.from));
        const d = `M${a.x + a.w / 2},${a.y} C${a.x + a.w / 2 + 50},${a.y} ${b.x - b.w / 2 - 50},${b.y} ${b.x - b.w / 2},${b.y}`;
        const d2 = a.kind === "gateway" ? `M${a.x},${a.y + a.h / 2} V${b.y - b.h / 2}` : d;
        P.push(`<path d="${d2}" class="${cls}" ${color ? `style="stroke:${color}"` : ""} marker-end="url(#arrow)"><title>${esc(e.from)} exports to ${esc(e.to)}</title></path>`);
      }
    }
    // Recent controller actions, styled by the control filter's decision when there is one.
    const decided = new Map<string, ControlVerdict>();
    for (const v of st.control) if (v.source === "call") decided.set(`${v.controller}|${v.action}|${v.target}|${v.at_ns}`, v);
    for (const act of st.actions) {
      if (act.at_ns > st.t || st.t - act.at_ns > ACTION_SHOW_NS) continue;
      if (act.controller === "chaos" && !this.truth) continue;
      const c = this.pos.get(act.controller);
      const tgt = this.pos.get(act.target) ?? this.zoneAnchor(act.target);
      if (!c || !tgt) continue;
      const v = decided.get(`${act.controller}|${act.action}|${act.target}|${act.at_ns}`);
      const verdict = v ? ` · control filter: ${v.decision}${v.hazards.length ? ` (${v.hazards.join(", ")})` : ""}` : "";
      P.push(`<path d="M${c.x},${c.y + c.h / 2} L${tgt.x},${tgt.y - tgt.h / 2 - 2}" class="ctl ${v ? v.decision : ""}" marker-end="url(#arrow)"><title>${esc(act.controller)} ${esc(act.action)} ${esc(act.target)} at ${fmtTime(act.at_ns)}${esc(verdict)}</title></path>`);
    }
    // Recent canary failures per canary node.
    const canaryFail = new Map<string, string[]>();
    for (let i = st.canaries.length - 1; i >= 0; i--) {
      const c = st.canaries[i];
      if (st.t - c.at_ns > ACTION_SHOW_NS) break;
      const s = st.series[c.s];
      if (!s) continue;
      const k = s.key();
      (canaryFail.get(k) ?? canaryFail.set(k, []).get(k)!).push(c.failure);
    }
    const coldDown = st.health?.cold && !st.health.cold.up;
    // Nodes.
    for (const [k, p] of this.pos) {
      const a = agg.get(k);
      const inj = injected.get(k);
      if (p.kind === "controller") {
        const last = [...st.actions].reverse().find((x) => x.controller === k && x.at_ns <= st.t && (this.truth || k !== "chaos"));
        const lastV = [...st.control].reverse().find((x) => x.controller === k);
        const recent = last && st.t - last.at_ns <= ACTION_SHOW_NS;
        const vRecent = lastV && st.t - lastV.at_ns <= ACTION_SHOW_NS ? lastV : null;
        const sub = vRecent ? `${DECISION_GLYPH[vRecent.decision]} ${vRecent.decision} ${vRecent.action} ${vRecent.target}` : last ? `${last.action} ${last.target}` : "idle";
        P.push(`<g class="node ctrl ${recent || vRecent ? "active" : ""} ${vRecent ? `dec-${vRecent.decision}` : ""}"><title>${esc(k)}${vRecent ? `\ncontrol filter: ${vRecent.decision} ${vRecent.action} on ${vRecent.target} at ${fmtTime(vRecent.at_ns)}${vRecent.hazards.length ? ` (${vRecent.hazards.join(", ")})` : ""}` : ""}</title>
          <rect x="${p.x - p.w / 2}" y="${p.y - p.h / 2}" width="${p.w}" height="${p.h}" rx="17"/>
          <text x="${p.x}" y="${p.y - 2}" class="name">${esc(k)}</text>
          <text x="${p.x}" y="${p.y + 11}" class="sub">${esc(sub)}</text></g>`);
        continue;
      }
      if (p.kind === "sink" && coldDown) {
        P.push(`<text x="${p.x}" y="${p.y + p.h / 2 + 14}" class="cold-down-t">▼ cold path DOWN: UNCHECKED</text>`);
      }
      const cf = canaryFail.get(k);
      // Left of the node, clear of the injected-hazard label above it.
      if (cf) P.push(`<text x="${p.x - p.w / 2 - 6}" y="${p.y + 4}" class="cold-t" style="text-anchor:end">✕ canary ${esc([...new Set(cf)].join(","))}</text>`);
      const conf = a && a.seen ? Math.min(255, a.minConf) : -1;
      const unchecked = !!a && a.unchecked && !a.hazards;
      const fill = conf >= 0 && !unchecked ? confColor(conf) : "";
      const name = k.split(".")[0];
      // Hot-path badges solid, cold-path badges dashed with a ° mark.
      const badges = a ? [...flagList(a.hazards & ~a.cold, true).map((b) => [b, ""]), ...flagList(a.cold, true).map((b) => [`${b}°`, "cold"])] : [];
      const title = a ? a.series.map((s) => `${s.meta.name}: ${s.lastConf < 0 ? "no data" : `conf ${s.lastConf}`}${flagList(s.lastFlags & ~s.lastCold).length ? " " + flagList(s.lastFlags & ~s.lastCold).join(",") : ""}${s.lastCold ? ` cold:${flagList(s.lastCold).join(",")}` : ""}${s.rung ? ` rung ${RUNGS[s.rung]}` : ""}`).join("\n") : k;
      P.push(`<g class="node ${p.kind} ${unchecked ? "unchecked" : ""} ${conf < 0 ? "nodata" : ""}" data-node="${esc(k)}" tabindex="0">
        <title>${esc(k)}\n${esc(title)}</title>
        ${inj ? `<rect x="${p.x - p.w / 2 - 5}" y="${p.y - p.h / 2 - 5}" width="${p.w + 10}" height="${p.h + 10}" rx="10" class="inj-ring"/>` : ""}
        <rect x="${p.x - p.w / 2}" y="${p.y - p.h / 2}" width="${p.w}" height="${p.h}" rx="7" class="box" ${fill ? `style="fill:${fill}"` : ""}/>
        <text x="${p.x}" y="${p.y - (p.h > 30 ? 4 : -4)}" class="name">${esc(p.h > 30 ? name : k)}</text>
        ${p.h > 30 ? `<text x="${p.x}" y="${p.y + 12}" class="sub">${unchecked ? "? UNCHECKED" : conf < 0 ? "no data" : `conf ${conf}`}${a && a.rung ? ` ${RUNG_GLYPH[a.rung]}${RUNGS[a.rung]}` : ""}</text>` : ""}
        ${badges.length ? `<g class="badges">${badges.slice(0, 3).map(([b, cls], i) => `<g transform="translate(${p.x - p.w / 2 + i * 39},${p.y + p.h / 2 + 2})"><rect width="37" height="14" rx="3" class="badge ${cls}"/><text x="18.5" y="10.5" class="badge-t ${cls}">${b}</text></g>`).join("")}${badges.length > 3 ? `<text x="${p.x + p.w / 2 + 4}" y="${p.y + p.h / 2 + 12}" class="sub">+${badges.length - 3}</text>` : ""}</g>` : ""}
        ${inj ? `<text x="${p.x - p.w / 2}" y="${p.y - p.h / 2 - 8}" class="inj-t">◆ ${esc([...new Set(inj)].join(","))}</text>` : ""}
      </g>`);
    }
    this.svg.innerHTML = P.join("");
  }

  private zoneAnchor(target: string): Pos | undefined {
    if (!target.startsWith("zone.")) return undefined;
    const zi = this.zones.indexOf(target.slice(5));
    if (zi < 0) return undefined;
    return { x: COL.customer + 120, y: LANE0 + zi * (LANE_H + 10) + 8, w: 0, h: 0, kind: "component" };
  }
}
