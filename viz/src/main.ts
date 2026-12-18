// Entry point: controls, source selection and the render loop.

import { fmtTime } from "./flags";
import { ControlPanel, HealthPanel, Ladder, ModelPanel, Scoreboard } from "./panels";
import { type ControlScore, type ModelScore, type Score, controlScore, modelScore, score } from "./score";
import { LocalSource, type Source, WsSource, decodeEmbedded } from "./source";
import { Store } from "./store";
import { Timeline } from "./timeline";
import { Topology } from "./topology";
import type { ServerMsg } from "./types";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const store = new Store();
const topo = new Topology($("topology"), store);
const timeline = new Timeline($("timeline-canvas"), store);
const ladder = new Ladder($("ladder"), store);
const board = new Scoreboard($("scoreboard"), store);
const health = new HealthPanel($("health"), store);
const control = new ControlPanel($("control"), store);
const model = new ModelPanel($("model"), store);

const ui = {
  mode: $<HTMLSelectElement>("mode"),
  scenario: $<HTMLSelectElement>("scenario"),
  seed: $<HTMLInputElement>("seed"),
  run: $<HTMLSelectElement>("run"),
  load: $<HTMLButtonElement>("load"),
  play: $<HTMLButtonElement>("play"),
  speed: $<HTMLSelectElement>("speed"),
  seek: $<HTMLInputElement>("seek"),
  time: $<HTMLSpanElement>("time"),
  truth: $<HTMLInputElement>("truth"),
  theme: $<HTMLSelectElement>("theme"),
  series: $<HTMLSelectElement>("series"),
  follow: $<HTMLButtonElement>("follow"),
  status: $<HTMLParagraphElement>("status"),
  narrative: $<HTMLParagraphElement>("narrative"),
  exportLink: $<HTMLAnchorElement>("export"),
};

let source: Source | null = null;
let userPicked = false;
let seeking = false;
let sc: Score | null = null;
let csc: ControlScore | null = null;
let msc: ModelScore | null = null;
let scoreAt = 0;
let drawn = -1;
let shownNote = -2;
const params = new URLSearchParams(location.search);

function select(i: number, byUser: boolean): void {
  timeline.selected = i; ladder.selected = i;
  if (byUser) userPicked = true;
  ui.series.value = String(i);
  store.version++;
}
/** Pin a control verdict (index into store.control) in the control panel and on the timeline. */
function selectControl(i: number): void {
  control.selected = i; timeline.selectedControl = i;
  store.version++;
}
control.onSelect = selectControl;
timeline.onControlSelect = selectControl;
topo.onSelect = (i) => select(i, true);
ladder.onSelect = (i) => select(i, true);
ui.series.onchange = () => select(Number(ui.series.value), true);
timeline.onFollowChange = (f) => { ui.follow.setAttribute("aria-pressed", String(f)); ui.follow.textContent = f ? "Following live" : "Follow live"; };
ui.follow.onclick = () => { timeline.setFollow(true); store.version++; };

function fillSeriesSelect(): void {
  const groups = new Map<string, string[]>();
  for (const s of store.series) {
    const g = `${s.meta.component}`;
    (groups.get(g) ?? groups.set(g, []).get(g)!).push(`<option value="${s.meta.idx}">${s.meta.name} [${s.meta.zone}]</option>`);
  }
  ui.series.innerHTML = [...groups.entries()].sort().map(([g, o]) => `<optgroup label="${g}">${o.join("")}</optgroup>`).join("");
  if (timeline.selected >= 0) ui.series.value = String(timeline.selected);
}

function onMsg(m: ServerMsg): void {
  store.handle(m);
  if (m.type === "hello") {
    userPicked = false; selectControl(-1);
    timeline.selected = -1;
    ui.seek.max = String(m.duration_ns / 1e9);
    ui.speed.value = closestSpeed(m.speed);
    ui.status.textContent = `${m.mode}: ${m.scenario} seed ${m.seed} · ${m.computed ? "verdicts computed by plausibility-core in-process" : "verdicts from recorded output"} · layers: ${["hot", m.layers?.cold ? "cold" : "", m.layers?.control ? "control" : "", m.layers?.model ? "model" : ""].filter(Boolean).join(" + ")} · ${m.source}${m.description ? " — " + m.description : ""}`;
    if (m.source_url && /^https?:\/\//.test(m.source_url)) {
      const a = document.createElement("a");
      a.href = m.source_url; a.textContent = "incident report"; a.target = "_blank"; a.rel = "noopener";
      ui.status.append(" · ", a);
    }
    timeline.notes = m.notes ?? [];
    shownNote = -2;
    document.title = `plausibility · ${m.scenario}`;
  }
  if (m.type === "meta" || (m.type === "batch" && m.ns?.length)) {
    fillSeriesSelect();
    if (timeline.selected < 0) {
      // Default to the business metric: payment throughput, zone a.
      const pick = store.series.find((s) => s.meta.name === "payment.throughput_rps" && s.meta.zone === "a")
        ?? store.series.find((s) => s.meta.name === "payment.throughput_rps") ?? store.series[0];
      if (pick) select(pick.meta.idx, false);
    }
  }
  if (m.type === "batch" && !userPicked && ui.truth.checked) {
    const inj = m.tr.filter((e) => e.k === "injection").pop();
    if (inj && inj.k === "injection" && inj.series.length) select(inj.series[0], false);
  }
  if (m.type === "state") ui.play.textContent = m.playing ? "❚❚ Pause" : "▶ Play";
  if (m.type === "end" || m.type === "reset") { scoreAt = 0; if (m.type === "reset") { sc = null; csc = null; msc = null; selectControl(-1); } }
  if (m.type === "error") ui.status.textContent = `Error: ${m.message}`;
}

const SPEEDS = [1, 2, 5, 10, 30, 100, 300, 1000, 3000];
function closestSpeed(f: number): string {
  return String(SPEEDS.reduce((a, b) => (Math.abs(Math.log(b / f)) < Math.abs(Math.log(a / f)) ? b : a)));
}
ui.speed.innerHTML = SPEEDS.map((s) => `<option value="${s}">${s}×</option>`).join("");
ui.speed.value = params.get("speed") ? closestSpeed(Number(params.get("speed"))) : "30";
ui.speed.onchange = () => source?.setSpeed(Number(ui.speed.value));
ui.play.onclick = () => { if (!source) return; store.playing ? source.pause() : source.play(); };
ui.seek.oninput = () => { seeking = true; ui.time.textContent = `${fmtTime(Number(ui.seek.value) * 1e9)} / ${fmtTime(store.hello?.duration_ns ?? 0)}`; };
ui.seek.onchange = () => { seeking = false; source?.seek(Number(ui.seek.value) * 1e9); };

function applyTruth(): void {
  const on = ui.truth.checked;
  topo.truth = on; timeline.truth = on; board.truth = on;
  document.body.classList.toggle("operational", !on);
  $("score-title").textContent = on ? "Scoreboard" : "Flags (operational view)";
  store.version++; scoreAt = 0;
}
ui.truth.checked = params.get("truth") !== "0";
ui.truth.onchange = applyTruth;
applyTruth();

function applyTheme(): void {
  const t = ui.theme.value;
  if (t === "auto") delete document.documentElement.dataset.theme; else document.documentElement.dataset.theme = t;
  store.version++; scoreAt = 0;
}
ui.theme.onchange = applyTheme;
if (["light", "dark"].includes(params.get("theme") ?? "")) { ui.theme.value = params.get("theme")!; applyTheme(); }
window.matchMedia?.("(prefers-color-scheme: dark)").addEventListener?.("change", () => { store.version++; scoreAt = 0; });

function connect(): void {
  source?.close();
  const mode = ui.mode.value;
  const q = new URLSearchParams({ mode, speed: ui.speed.value });
  if (mode === "live") { q.set("scenario", ui.scenario.value); if (ui.seed.value) q.set("seed", ui.seed.value); }
  else q.set("run", ui.run.value);
  history.replaceState(null, "", `?${q}${ui.truth.checked ? "" : "&truth=0"}`);
  ui.status.textContent = mode === "live" ? `Simulating ${ui.scenario.value}…` : `Loading ${ui.run.value}…`;
  const proto = location.protocol === "https:" ? "wss" : "ws";
  source = new WsSource(`${proto}://${location.host}/ws?${q}`, onMsg, (why) => { if (!store.done) ui.status.textContent += ` (${why})`; });
  ui.exportLink.hidden = mode !== "replay";
  ui.exportLink.href = `/api/export?run=${encodeURIComponent(ui.run.value)}`;
}

function modeChanged(): void {
  const live = ui.mode.value === "live";
  for (const el of document.querySelectorAll<HTMLElement>(".live-only")) el.hidden = !live;
  for (const el of document.querySelectorAll<HTMLElement>(".replay-only")) el.hidden = live;
}
ui.mode.onchange = modeChanged;
ui.load.onclick = connect;

async function init(): Promise<void> {
  const embedded = document.getElementById("plausibility-run");
  if (embedded) {
    document.body.classList.add("embedded");
    for (const el of document.querySelectorAll<HTMLElement>(".server-only")) el.hidden = true;
    ui.status.textContent = "Decoding embedded run…";
    try {
      const msgs = await decodeEmbedded(embedded.textContent ?? "");
      source = new LocalSource(msgs, onMsg);
      applyStartParams();
    } catch (e) {
      ui.status.textContent = `Could not decode the embedded run: ${e}`;
    }
    return;
  }
  const [scenarios, runs] = await Promise.all([
    fetch("/api/scenarios").then((r) => r.json()).catch(() => []) as Promise<Array<{ name: string; description: string; seed: number }>>,
    fetch("/api/runs").then((r) => r.json()).catch(() => []) as Promise<string[]>,
  ]);
  ui.scenario.innerHTML = scenarios.map((s) => `<option value="${s.name}" title="${s.description.replace(/"/g, "&quot;")}">${s.name}</option>`).join("");
  ui.run.innerHTML = runs.map((r) => `<option>${r}</option>`).join("");
  ui.mode.value = params.get("mode") === "replay" ? "replay" : "live";
  ui.scenario.value = params.get("scenario") ?? "zone-failure-retry-storm";
  if (!ui.scenario.value && scenarios.length) ui.scenario.value = scenarios[0].name;
  if (params.get("seed")) ui.seed.value = params.get("seed")!;
  ui.run.value = params.get("run") ?? (runs.includes("zone-failure-retry-storm-1") ? "zone-failure-retry-storm-1" : runs[0] ?? "");
  modeChanged();
  connect();
  applyStartParams();
}

/** `speed=`, `t=` (seconds, seek on load) and `paused=1` URL parameters. */
function applyStartParams(): void {
  if (!source) return;
  if (params.get("speed")) source.setSpeed(Number(params.get("speed")));
  if (params.get("t")) source.seek(Number(params.get("t")) * 1e9);
  if (params.get("paused") === "1") source.pause();
}

let panelsVersion = -1;
let scoreVersion = -1;
/** Timeline and clock: every animation frame that has new data. */
/** Show the latest narrative note at or before the clock. */
function narrate(): void {
  const notes = timeline.notes;
  let i = -1;
  while (i + 1 < notes.length && notes[i + 1].t_ns <= store.t) i++;
  if (i === shownNote) return;
  shownNote = i;
  ui.narrative.hidden = notes.length === 0;
  ui.narrative.replaceChildren();
  const n = i >= 0 ? notes[i] : null;
  const when = document.createElement("span");
  when.className = "when";
  when.textContent = n ? `✎${i + 1}/${notes.length} · ${fmtTime(n.t_ns)}` : `✎ ${notes.length} notes`;
  ui.narrative.append(when, n ? n.text : "Press play; notes on what happened in the real incident appear here as the replay reaches them.");
}
function frame(): void {
  narrate();
  if (!seeking && store.hello) {
    ui.seek.value = String(store.t / 1e9);
    ui.time.textContent = `${fmtTime(store.t)} / ${fmtTime(store.hello.duration_ns)}`;
  }
  if (drawn !== store.version) { drawn = store.version; timeline.render(); }
  requestAnimationFrame(frame);
}
/** Other panels at 5 Hz; the score (recomputed from all records) at most once a second. */
function slowPanels(): void {
  const now = performance.now();
  const v = store.version;
  if (ui.truth.checked && scoreVersion !== v && now - scoreAt > 1000) {
    sc = score(store.series.map((s) => s.meta), store.injections, store.records, store.t, store.recordsCold);
    csc = controlScore(store.injections, store.control, store.t);
    msc = modelScore(store.series.map((s) => s.meta), store.injections, store.model, store.t);
    timeline.score = sc;
    scoreAt = now; scoreVersion = v;
    drawn = -1; panelsVersion = -1;
  }
  if (panelsVersion !== v) {
    panelsVersion = v;
    topo.render(); ladder.render(); board.render(sc, csc, msc); health.render(); control.render(); model.render();
  }
}
setInterval(slowPanels, 200);

window.addEventListener("resize", () => store.version++);
requestAnimationFrame(frame);
void init();
