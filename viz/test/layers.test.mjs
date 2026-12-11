// Cold-path, control and model layers in the browser (criterion 27).
//
// For each run directory out/<name> that has control.jsonl and the cold
// path's input-cold.jsonl (built as viz/README.md shows), export it with
// the plausibility-viz binary, decode the embedded run exactly as the page
// does, feed every message to the app's Store, and check:
//   - the layers arrive (cold flag changes, control verdicts, cold health);
//   - the browser scorers agree with the Rust ones (score.json written by
//     plausibility-cold, control-score.json written by plausibility-control);
//   - the scoreboard, health, control and model panels render the new data.
// Skips when there is no such run or no built binary (cargo build --release -p plausibility-viz).
import { build } from "esbuild";
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync, mkdtempSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { execFileSync } from "node:child_process";
import { gunzipSync } from "node:zlib";
import { pathToFileURL } from "node:url";

const root = new URL("../..", import.meta.url).pathname;
const outDir = join(root, "out");
const tmp = mkdtempSync(join(tmpdir(), "viz-layers-"));
const src = new URL("../src/", import.meta.url).pathname;
await build({
  stdin: {
    contents: `export { Store } from "./store"; export { score, controlScore, modelScore } from "./score";
      export { Scoreboard, HealthPanel, ControlPanel, ModelPanel } from "./panels";`,
    resolveDir: src, loader: "ts",
  },
  bundle: true, format: "esm", platform: "neutral", outfile: join(tmp, "app.mjs"), logLevel: "silent",
});
const app = await import(pathToFileURL(join(tmp, "app.mjs")).href);

const bin = ["release", "debug"].map((p) => join(root, "target", p, "plausibility-viz")).find(existsSync);
const assets = join(root, "viz", "dist");
const runs = existsSync(outDir)
  ? readdirSync(outDir).filter((d) => ["control.jsonl", "input-cold.jsonl", "control-score.json", "score.json"].every((f) => existsSync(join(outDir, d, f))))
  : [];

test("there are runs with cold path and control to check (or the check is skipped)", () => {
  if (!bin || !existsSync(join(assets, "app.js"))) console.log("no plausibility-viz binary or viz/dist; skipping");
  else if (!runs.length) console.log("no out/* with input-cold.jsonl, control.jsonl and their scores; skipping (see viz/README.md)");
});

/** A stand-in for a panel's root element: panels only set innerHTML and add listeners. */
const fakeRoot = () => ({ innerHTML: "", addEventListener() {} });

function replay(dir) {
  const html = join(tmp, `${dir.split("/").pop()}.html`);
  execFileSync(bin, ["export", "--run", dir, "--out", html, "--assets", assets, "--max-mb", "200"], { stdio: "pipe" });
  const page = readFileSync(html, "utf8");
  const m = page.match(/<script id="plausibility-run" type="application\/x-gzip-base64">([^<]*)<\/script>/);
  assert.ok(m, "embedded run");
  const msgs = JSON.parse(gunzipSync(Buffer.from(m[1], "base64")).toString("utf8"));
  const store = new app.Store();
  for (const msg of msgs) store.handle(msg);
  return { store, msgs };
}

for (const name of bin && existsSync(join(assets, "app.js")) ? runs : []) {
  test(`replay with cold path and control: ${name}`, () => {
    const dir = join(outDir, name);
    const { store, msgs } = replay(dir);
    assert.equal(msgs[0].protocol, 2);
    assert.deepEqual(store.layers, { cold: true, control: true, model: existsSync(join(dir, "model.jsonl")) });
    assert.ok(store.done, "ran to the end");

    // Cold layer: tables changed some series' flags; some records carry cold-path bits.
    assert.ok(store.series.some((s) => s.coldHist.length > 0), "cold flag history");
    assert.ok(store.recordsCold.some((c) => c !== 0), "records with cold-path flags");
    assert.equal(store.recordsCold.length, store.records.length);
    assert.ok(store.health.cold && store.health.cold.up, "cold path up at the end");

    // Sensor score with the cold path in the loop matches plausibility-cold's score.json.
    const want = JSON.parse(readFileSync(join(dir, "score.json"), "utf8"));
    const sc = app.score(store.series.map((s) => s.meta), store.injections, store.records, Infinity, store.recordsCold);
    assert.equal(sc.fpFlagged, want.false_positive.flagged_samples, "flagged");
    assert.equal(sc.fpClean, want.false_positive.clean_samples, "clean");
    assert.equal(sc.unchecked, want.unchecked_samples, "unchecked");
    for (const h of sc.hazards) {
      assert.equal(h.detected, want.hazards[h.hazard].detected, `${h.hazard} detected`);
      if (h.detected) assert.ok(h.byHot + h.byCold >= h.detected, `${h.hazard} attributed to a path`);
    }
    if (sc.hazards.some((h) => h.hazard === "zeroed" && h.detected)) assert.ok(sc.hazards.find((h) => h.hazard === "zeroed").byCold > 0, "zeroed is detected by the cold path");

    // Control score matches plausibility-control's control-score.json.
    const cw = JSON.parse(readFileSync(join(dir, "control-score.json"), "utf8"));
    const cs = app.controlScore(store.injections, store.control, Infinity);
    assert.equal(cs.verdicts, cw.verdicts);
    assert.equal(cs.cleanVerdicts, cw.clean_verdicts);
    assert.equal(cs.flaggedClean, cw.flagged_clean);
    assert.deepEqual(cs.decisions, { allow: 0, hold: 0, deny: 0, ...cw.decisions });
    assert.equal(cs.hazards.length, Object.keys(cw.hazards).length);
    for (const h of cs.hazards) {
      assert.equal(h.injections, cw.hazards[h.hazard].injections, `${h.hazard} injections`);
      assert.equal(h.detected, cw.hazards[h.hazard].detected, `${h.hazard} detected`);
      assert.equal(h.ttdMax, cw.hazards[h.hazard].ttd_ms_max, `${h.hazard} ttd max`);
    }
    for (const o of cs.otherPaths) assert.deepEqual([o.flagged, o.injections], cw.other_paths_flagged[o.hazard], o.hazard);
    let perCtl = 0;
    for (const c of store.controlCounts.values()) perCtl += c.allow + c.hold + c.deny;
    assert.equal(perCtl, store.control.length, "per-controller counts cover every verdict");

    // Panels render the new data.
    const board = fakeRoot(), health = fakeRoot(), control = fakeRoot(), model = fakeRoot();
    const msc = app.modelScore(store.injections, store.model, store.control, Infinity);
    new app.Scoreboard(board, store).render(sc, cs, msc);
    new app.HealthPanel(health, store).render();
    const cp = new app.ControlPanel(control, store);
    cp.selected = store.control.findIndex((v) => v.decision !== "allow");
    cp.render();
    new app.ModelPanel(model, store).render();
    assert.match(board.innerHTML, /Observability filter/);
    assert.match(board.innerHTML, /Control filter/);
    assert.match(board.innerHTML, /hot \+ cold/);
    if (cs.hazards.length) for (const h of cs.hazards) assert.ok(board.innerHTML.includes(`<td>${h.hazard}</td>`), `control row ${h.hazard}`);
    assert.match(health.innerHTML, /▲ up/);
    assert.match(health.innerHTML, /verdicts/);
    for (const c of store.controlCounts.keys()) assert.ok(control.innerHTML.includes(`<td>${c}</td>`), `controller ${c}`);
    if (cp.selected >= 0) assert.match(control.innerHTML, /Receipt<\/dt><dd>#\d+ · gate (defer|deny)/);
    console.log(`${name}: ${store.recordsCold.filter(Boolean).length} records with cold bits; sensor ${sc.hazards.map((h) => `${h.hazard} ${h.detected}/${h.injections} (hot ${h.byHot}, cold ${h.byCold})`).join(", ")}; ` +
      `control ${cs.hazards.map((h) => `${h.hazard} ${h.detected}/${h.injections}`).join(", ") || "no injections"}; decisions ${JSON.stringify(cs.decisions)}; flagged clean ${cs.flaggedClean}/${cs.cleanVerdicts}`);
    if (store.hasModel()) assert.doesNotMatch(model.innerHTML, /No model verdicts/);
    else assert.match(model.innerHTML, /No model verdicts/);
  });
}
