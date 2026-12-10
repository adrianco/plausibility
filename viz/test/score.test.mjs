// The browser scorer (src/score.ts) must agree with the Rust scorer
// (plausibility-sim score) on recorded runs. Uses out/<run>/truth.jsonl, the
// recorded output and the score file written next to it; skips runs without them.
import { build } from "esbuild";
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync, mkdtempSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { pathToFileURL } from "node:url";

const root = new URL("../..", import.meta.url).pathname;
const outDir = join(root, "out");
const tmp = mkdtempSync(join(tmpdir(), "viz-score-"));
await build({ entryPoints: [new URL("../src/score.ts", import.meta.url).pathname], bundle: true, format: "esm", platform: "neutral", outfile: join(tmp, "score.mjs"), logLevel: "silent" });
const { score } = await import(pathToFileURL(join(tmp, "score.mjs")).href);

const ACT = ["pass", "annotate", "dedup", "summarise", "sample", "missing"];
const RUNG = ["pass", "dedup", "summarise", "sample"];
const lines = (p) => readFileSync(p, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));

function load(dir) {
  const truth = lines(join(dir, "truth.jsonl"));
  const idx = new Map();
  const series = [];
  for (const t of truth) if (t.kind === "series" && !idx.has(t.series)) { idx.set(t.series, series.length); series.push({ idx: series.length, id: t.series, interval_ns: t.expected_interval_ns }); }
  const id = (s) => { if (!idx.has(s)) { idx.set(s, series.length); series.push({ idx: series.length, id: s, interval_ns: 0 }); } return idx.get(s); };
  const injections = truth.filter((t) => t.kind === "injection").map((t) => ({ k: "injection", id: t.id, hazard: t.hazard, series: t.series.map(id), start_ns: t.start_ns, end_ns: t.end_ns, derived: !!t.params?.derived, params: t.params ?? {} }));
  return { series, injections, id };
}

const cases = existsSync(outDir) ? readdirSync(outDir).filter((d) => existsSync(join(outDir, d, "lean.jsonl")) && existsSync(join(outDir, d, "score-lean.json"))) : [];

test("there are recorded runs to compare (or the check is skipped)", () => { if (!cases.length) console.log("no out/*/lean.jsonl with score-lean.json; skipping"); });

for (const c of cases) {
  test(`browser scorer matches plausibility-sim score: ${c}`, () => {
    const dir = join(outDir, c);
    const { series, injections, id } = load(dir);
    const recs = lines(join(dir, "lean.jsonl")).map((r) => {
      const v = r.verdict;
      const [t0, t1] = r.kind === "sample" ? [r.arrival_ns, r.arrival_ns] : r.kind === "missing" ? [r.deadline_ns, r.deadline_ns] : [r.first_ns, r.last_ns];
      return [id(r.series), ["sample", "run", "summary", "missing"].indexOf(r.kind), t0, t1, null, v.confidence, ACT.indexOf(v.action), v.flags, v.suppressed, RUNG.indexOf(v.rung), v.lag_ms, null, null];
    });
    const want = JSON.parse(readFileSync(join(dir, "score-lean.json"), "utf8"));
    const got = score(series, injections, recs, Infinity);
    assert.equal(got.fpFlagged, want.false_positive.flagged_samples, "flagged");
    assert.equal(got.fpClean, want.false_positive.clean_samples, "clean");
    assert.equal(got.unchecked, want.unchecked_samples, "unchecked");
    const byH = Object.fromEntries(got.hazards.map((h) => [h.hazard, h]));
    for (const [h, w] of Object.entries(want.hazards)) {
      assert.ok(byH[h], `hazard ${h}`);
      assert.equal(byH[h].injections, w.injections, `${h} injections`);
      assert.equal(byH[h].detected, w.detected, `${h} detected`);
      assert.equal(byH[h].ttdP50, w.ttd_ms_p50, `${h} ttd p50`);
      assert.equal(byH[h].ttdMax, w.ttd_ms_max, `${h} ttd max`);
    }
    assert.equal(got.hazards.length, Object.keys(want.hazards).length);
  });
}
