// Headless smoke test of a running plausibility-viz server.
//   node test/smoke.mjs [http://127.0.0.1:8077] [live|replay] [name] [seconds]
// Connects to /ws, checks the message types and their shapes, exercises
// speed, seek and pause, and exits non-zero on any failure.
const base = process.argv[2] ?? "http://127.0.0.1:8077";
const mode = process.argv[3] ?? "live";
const name = process.argv[4] ?? (mode === "live" ? "zone-failure-retry-storm" : "zone-failure-retry-storm-1");
const seconds = Number(process.argv[5] ?? 8);

const fail = (m) => { console.error(`FAIL: ${m}`); process.exit(1); };
const ok = (c, m) => { if (!c) fail(m); };

for (const p of ["/", "/app.js", "/app.css", "/api/scenarios", "/api/runs"]) {
  const r = await fetch(base + p);
  ok(r.ok, `GET ${p} -> ${r.status}`);
}
const scen = await (await fetch(base + "/api/scenarios")).json();
ok(Array.isArray(scen) && scen.some((s) => s.name === "zone-failure-retry-storm"), "scenario list");

const q = new URLSearchParams({ mode, speed: "300" });
q.set(mode === "live" ? "scenario" : "run", name);
const ws = new WebSocket(`${base.replace(/^http/, "ws")}/ws?${q}`);
const counts = {};
const tally = { s: 0, r: 0, g: 0, tr: 0, ff: 0, c: 0, cv: 0, cn: 0, mv: 0 };
let lastT = -Infinity, seekDone = false, resets = 0, health = null, hello = null;
const t0 = Date.now();
ws.onmessage = (e) => {
  const m = JSON.parse(e.data);
  counts[m.type] = (counts[m.type] ?? 0) + 1;
  switch (m.type) {
    case "hello": hello = m; ok(m.protocol === 2 && typeof m.layers === "object" && typeof m.duration_ns === "number" && m.duration_ns > 0, "hello fields"); break;
    case "meta": ok(m.series.length > 0 && m.edges.length > 0 && typeof m.series[0].id === "string", "meta fields"); break;
    case "batch":
      ok(Array.isArray(m.s) && Array.isArray(m.r) && Array.isArray(m.g) && Array.isArray(m.tr), "batch arrays");
      for (const s of m.s) ok(s.length === 4, "input tuple");
      for (const r of m.r) ok(r.length === 13 && r[5] >= 0 && r[5] <= 255, "record tuple");
      for (const g of m.g) ok(g.length === 3, "rung tuple");
      for (const t of m.tr) ok(t.k === "injection" || t.k === "action", "truth kind");
      if (!m.ff && resets === 0) { ok(m.t >= lastT, `batch clock monotone ${m.t} < ${lastT}`); lastT = m.t; }
      if (m.ff) tally.ff++;
      tally.s += m.s.length; tally.r += m.r.length; tally.g += m.g.length; tally.tr += m.tr.length;
      for (const k of ["c", "cv", "cn", "mv"]) tally[k] += m[k]?.length ?? 0;
      for (const c of m.c ?? []) ok(c.length === 3, "cold tuple");
      for (const v of m.cv ?? []) ok(["allow", "hold", "deny"].includes(v.decision) && typeof v.at_ns === "number", "control verdict");
      break;
    case "health": health = m; ok(m.by_action.length === 6 && "latency" in m && "cold_lag_ms" in m, "health fields"); break;
    case "reset": resets++; break;
    case "state": if (resets > 0) seekDone = true; break;
    case "error": fail(`server error: ${m.message}`);
  }
};
ws.onerror = () => fail("websocket error");
await new Promise((res) => { ws.onopen = res; });
await new Promise((res) => setTimeout(res, seconds * 1000));
ws.send(JSON.stringify({ type: "speed", factor: 1000 }));
ws.send(JSON.stringify({ type: "seek", t_ns: 700e9 }));
await new Promise((res) => setTimeout(res, 2000));
ws.send(JSON.stringify({ type: "pause" }));
await new Promise((res) => setTimeout(res, 500));
ws.close();

for (const t of ["hello", "meta", "batch", "health", "state", "reset"]) ok(counts[t] > 0, `received ${t}`);
ok(tally.s > 0 && tally.r > 0, "inputs and records streamed");
ok(seekDone && tally.ff > 0, "seek fast-forwarded");
ok(tally.tr > 0, "truth events streamed (after seek to 700 s)");
if (hello.layers.cold) ok(health.cold && health.cold.tables > 0, "cold-path health streamed");
if (hello.layers.control) ok(tally.cv > 0, "control verdicts streamed");
console.log(`OK ${mode} ${name}: ${JSON.stringify(counts)} in ${((Date.now() - t0) / 1000).toFixed(1)} s; inputs ${tally.s}, records ${tally.r}, rung changes ${tally.g}, truth ${tally.tr}, ff batches ${tally.ff}; layers ${JSON.stringify(hello.layers)}: cold changes ${tally.c}, canary failures ${tally.cn}, control verdicts ${tally.cv}, model records ${tally.mv}`);
console.log(`   ${hello.computed ? "computed" : "recorded"} verdicts; health: samples_in ${health.samples_in}, records_out ${health.records_out}, series ${health.series}, latency ${health.latency ? `p50~${health.latency.p50_ns} ns p99~${health.latency.p99_ns} ns` : "n/a"}`);
process.exit(0);
