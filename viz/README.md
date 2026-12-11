# Development view

The web app (`viz/`, TypeScript bundled with esbuild) and its server (`crates/plausibility-viz`) show topology, signal timeline, spike ladder, scoreboard, filter health, the control filter and the model filter (ADR 11). Build the app first:

```sh
cd viz && npm ci && npm run build && cd ..
cargo build --release -p plausibility-sim -p plausibility-memory -p plausibility-control -p plausibility-viz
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
| `model.jsonl` | the model filter (M8), format provisional | model verdicts |

The commands, for `zone-failure-retry-storm` seed 1 (the same for `control-hazards`):

```sh
D=out/zone-failure-retry-storm-1
target/release/plausibility-sim run --scenario scenarios/zone-failure-retry-storm.toml --seed 1 --out $D
target/release/plausibility-cold run --input $D/input.jsonl --truth $D/truth.jsonl --out $D
target/release/plausibility-control run --truth $D/truth.jsonl --output $D/output.jsonl --contracts contracts/sim --out $D
```

`plausibility-cold run` writes `output.jsonl`, `input-cold.jsonl`, `canaries.jsonl`, `score.json` and its other files into the directory; `plausibility-control run --output` judges every controller action against that output and writes `control.jsonl` and `control-score.json`. (`plausibility-control run --input $D/input.jsonl` runs the hot and cold paths again itself; the verdicts are the same.) Add `--cold-down-at 1200` to `plausibility-cold run` to see the cold path go down: filter health says DOWN and records carry `UNCHECKED`.

Then:

```sh
target/release/plausibility-viz serve --runs out
# http://127.0.0.1:8077/?mode=replay&run=zone-failure-retry-storm-1
target/release/plausibility-viz export --run out/zone-failure-retry-storm-1 --out zf.html
```

The exported page embeds every layer. Replay with `compute=1` (or `export --compute`) recomputes verdicts in-process from `input-cold.jsonl`, which reproduces the cold path's flags.

## What each view shows

- **Topology:** path colour is the lowest current confidence. Flag badges are solid for hot-path flags and dashed, marked °, for flags from the cold path (ZEROED, COORDINATION, DEGRADATION, and CORRUPT when the cold path set it). Canary nodes show recent canary failures; the filter node says when the cold path is down. Controller arrows are styled by the control filter's decision (hold amber, deny red dashed); controller nodes show their latest decision.
- **Timeline:** flag rows are solid for the hot path and thin in the cold colour for the cold path (° cold only, ± either path). The control lane has a marker per verdict: ✓ allow, ‖ hold, ✕ deny, full strength when the verdict's target is the selected series' component and zone. Hover for hazards, reasons, evidence and receipt; click to pin it in the control panel. The model lane shows model records, or says there are none.
- **Scoreboard:** sensor hazards with detections split by path ("via hot / cold") and false positives from the cold path alone; a control section per control hazard (the browser port of `score_control`, checked against `control-score.json`); a model section for model-path injections.
- **Filter health:** cold path up (time since the last table, tables, series with cold flags, canary failures) or DOWN since a time with the count of `UNCHECKED` records; control decision counts; model record count.
- **Control filter:** decisions per controller, the latest verdicts, and the selected verdict with its gate receipt.
- **Model filter:** empty until `model.jsonl` exists.

## Model verdicts (M8 hook)

`ModelVerdict` in `src/types.ts` is provisional, written from ADR 15 before the model filter exists: `at_ns`, `controller`, optional `action`, `target`, `expected` (signal, direction, magnitude, deadline, learned), `observed` (change, status), `prediction_error`, `cusum`, `flags`, `hazards` and `reasons`. The server passes any JSON object in `model.jsonl` with a numeric `at_ns` through unchanged, in time order, so matching the real format means editing only that type, `MODEL_HAZARDS` in `src/flags.ts`, `modelScore` in `src/score.ts` and `ModelPanel` in `src/panels.ts`.

## Tests

```sh
cargo test -p plausibility-viz                # engine, replay, export; tests/layers.rs builds runs with every layer
cd viz && npm run typecheck && npm test       # browser scorers against score.json and control-score.json, panels
node test/smoke.mjs http://127.0.0.1:8077 replay zone-failure-retry-storm-1   # against a running server
```

`npm test` uses the run directories in `out/` built as above and the release binary; it skips when they are missing.
