# 11. Visualisation: local web view, then Prometheus and Grafana

Status: accepted · 10 December 2026 · amended 16 and 17 December 2026 (incident replays, filter overhead, confidence bar)

## Context

DESIGN.md calls for a purpose-built demo view (topology, timeline, spike ladder, scoreboard, filter health) and notes that standard dashboards work because verdicts are OTLP attributes. Docker is not available on the development machine.

## Decision

- **Development view:** a static single-page app in `viz/` (TypeScript compiled to one bundle, SVG for the topology, canvas for timelines, no framework) served by `plausibility-viz`, a small Rust server that streams verdict, ground-truth and filter-health events over WebSocket and replays recorded runs from file. A recorded run can also be embedded in a self-contained HTML page for sharing.
- **Validation:** a Collector built with `ocb` including the plausibility processor exports to Prometheus; Grafana is provisioned from `deploy/grafana` with a dashboard of confidence and flags per signal. Prometheus, Grafana and `ocb` are installed with Homebrew. A check script compares Prometheus counts with the simulator scoreboard.

## Consequences

Fast iteration with no external services during development, and a realistic validation that verdicts survive a standard pipeline. The view has two data sources (WebSocket and file) behind one event interface.

## Amendment, 17 December 2026: filter overhead and the confidence bar

- **Filter overhead in replays.** `plausibility-cold run` times every hot-path `observe()` call while it computes a run's verdicts and writes `latency.jsonl` (docs/spec/formats.md). A replay or exported page that has the file shows the overhead so far (min, mean, p50, p99, p99.9, max in µs, and a histogram) in filter health, instead of "not measured". Live mode measures the same way, in-process. Readings below the clock's step (41 ns on Apple silicon) are shown as below it, not as zero.
- **Confidence as a bar.** The timeline's confidence lane is a bar coloured on the red–grey–blue confidence scale, one block per run of equal confidence, with the value written on it where the block is wide enough. It replaces a thin step line that was hard to read.
- **Incident replays.** A run directory holding its `scenario.toml` gives the page the scenario's description, its narrative notes (a bar showing the latest note at the clock, and numbered markers on the timeline) and a link to the incident report; published pages name the scenario and seed instead of local paths (16 December 2026). `scripts/incidents.sh` builds `docs/incidents/`, and `docs/explainer.html` walks through one replay step by step.
- **Readability fixes.** The timeline opens on payment throughput (zone a), the business metric. Injections with the same window share one band and label, shaded over the values only. Topology labels for a zone, an injected hazard and a canary failure no longer overprint each other.

