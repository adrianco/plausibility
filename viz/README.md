# Development view

The web app (`viz/`, TypeScript bundled with esbuild) and its server (`crates/plausibility-viz`) show topology, signal timeline, spike ladder, scoreboard, filter health, the control filter and the model filter (ADR 11). Build the app first:

```sh
cd viz && npm ci && npm run build && cd ..
cargo build --release -p plausibility-sim -p plausibility-memory -p plausibility-control -p plausibility-model -p plausibility-viz
```

## Live

```sh
target/release/plausibility-viz serve
# http://127.0.0.1:8077/?mode=live&scenario=zone-failure-retry-storm&seed=1&speed=30
```

Live mode runs the simulator and the hot path in-process. It has no cold path, control filter or model filter: use replay for those.

## A replayable run with every layer

A run directory holds `truth.jsonl` and an input, and optionally an output and the layer files. The server reads:

| File | Written by | Shown as |
| --- | --- | --- |
| `input-cold.jsonl` (preferred) or `input.jsonl` | `plausibility-cold run`, `plausibility-sim run` | raw samples; the cold path's published tables give the cold flags in force per series and the cold path's health |
| `output.jsonl` (else `lean.jsonl`, `expected.jsonl`) | `plausibility-cold run` (hot path with the cold path in the loop) | verdicts |
| `canaries.jsonl` | `plausibility-cold run` | canary failures |
| `control.jsonl` | `plausibility-control run` | control verdicts |
| `model.jsonl` | `plausibility-model run` | model verdicts: expected versus observed effect per controller action, model hazards |
| `score.json`, `control-score.json`, `model-score.json` | the same commands | not read by the server; `npm test` checks the browser scorers against them |

The commands, for `wrong-bottleneck` seed 1 (the same for `stale-runbook`, `model-hazards`, `zone-failure-retry-storm` and `control-hazards`):

```sh
S=wrong-bottleneck D=out/wrong-bottleneck-1
target/release/plausibility-sim run --scenario scenarios/$S.toml --seed 1 --out $D
target/release/plausibility-cold run --input $D/input.jsonl --truth $D/truth.jsonl --out $D
target/release/plausibility-control run --truth $D/truth.jsonl --output $D/output.jsonl --contracts contracts/sim --out $D
target/release/plausibility-model run --truth $D/truth.jsonl --output $D/output.jsonl --contracts contracts/sim --out $D
```

The directory then has every layer: hot (`output.jsonl`), cold (`input-cold.jsonl`, `canaries.jsonl`), control (`control.jsonl`) and model (`model.jsonl`).

`plausibility-cold run` writes `output.jsonl`, `input-cold.jsonl`, `canaries.jsonl`, `score.json` and its other files into the directory; `plausibility-control run --output` judges every controller action against that output and writes `control.jsonl` and `control-score.json`. `plausibility-model run --output` runs the control filter again on the same calls (rewriting the same `control.jsonl`) and the model filter after it, and writes `model.jsonl` and `model-score.json`. (`plausibility-control run --input $D/input.jsonl` runs the hot and cold paths again itself; the verdicts are the same.) Add `--cold-down-at 1200` to `plausibility-cold run` to see the cold path go down: filter health says DOWN and records carry `UNCHECKED`.

Then:

```sh
target/release/plausibility-viz serve --runs out
# http://127.0.0.1:8077/?mode=replay&run=wrong-bottleneck-1
target/release/plausibility-viz export --run out/wrong-bottleneck-1 --out wb.html
```

The exported page embeds every layer. Replay with `compute=1` (or `export --compute`) recomputes verdicts in-process from `input-cold.jsonl`, which reproduces the cold path's flags.

## What each view shows

- **Topology:** path colour is the lowest current confidence. Flag badges are solid for hot-path flags and dashed, marked °, for flags from the cold path (ZEROED, COORDINATION, DEGRADATION, and CORRUPT when the cold path set it). Canary nodes show recent canary failures; the filter node says when the cold path is down. Controller arrows are styled by the control filter's decision (hold amber, deny red dashed); controller nodes show their latest decision.
- **Timeline:** flag rows are solid for the hot path and thin in the cold colour for the cold path (° cold only, ± either path). The control lane has a marker per verdict: ✓ allow, ‖ hold, ✕ deny, full strength when the verdict's target is the selected series' component and zone. Hover for hazards, reasons, evidence and receipt; click to pin it in the control panel. The model lane has a marker per model verdict: a circle for an effect judged at its deadline, a diamond for a check at a call or a timer finding, red when it carries a model hazard. Hover for expected versus observed, origin, prediction error, energy, CUSUM and reasons.
- **Scoreboard:** sensor hazards with detections split by path ("via hot / cold") and false positives from the cold path alone; a control section per control hazard (the browser port of `score_control`, checked against `control-score.json`); a model section per model hazard (the browser port of `score_model`, checked against `model-score.json`; `wrong_bottleneck` is scored as `model_mismatch`, `stale_runbook` as `model_missing_updates`), with flagged clean verdicts and the control injections that drew a model flag.
- **Filter health:** cold path up (time since the last table, tables, series with cold flags, canary failures) or DOWN since a time with the count of `UNCHECKED` records; control decision counts; model verdicts, flagged and effects judged.
- **Control filter:** decisions per controller, the latest verdicts, and the selected verdict with its gate receipt.
- **Model filter:** per controller, verdicts, flagged verdicts, effects judged and mismatched, model hazards, and the latest contradiction (mean `prime-radiant` energy) and CUSUM. Then each effect judged, latest first: the expected effect (signal, zone, direction, magnitude, deadline), whether it was declared (by the contract or by the call) or learned, the observed change, the share of the expected effect that appeared, prediction error, energy, and the verdict (a mismatch row is marked). Then the other findings (missing inputs, missing, too rapid, infrequent or delayed updates, coordination, and effects dropped because a later action undid them) with their reasons. In wrong-bottleneck the AI SRE's scale-out of `fraud.b` meets the contract's CPU effect but not its own declared `api.latency_ms` fall of 30 % (about 2 % appeared): `model_mismatch`.

## Model verdicts

The server reads `model.jsonl` as `ModelVerdict` (`crates/plausibility-corpus/src/model.rs`, docs/spec/formats.md) and streams each line unchanged, in time order; `src/types.ts` mirrors the type (`ModelVerdict`, `Expected`, `EffectOrigin`) and `MODEL_HAZARDS` in `src/flags.ts` mirrors `model_flags::NAMES`.

## Tests

```sh
cargo test -p plausibility-viz                # engine, replay, export; tests/layers.rs builds runs with every layer
cd viz && npm run typecheck && npm test       # browser scorers against score.json, control-score.json and model-score.json, panels
node test/smoke.mjs http://127.0.0.1:8077 replay zone-failure-retry-storm-1   # against a running server
```

`npm test` uses the run directories in `out/` built as above and the release binary; it skips when they are missing.
