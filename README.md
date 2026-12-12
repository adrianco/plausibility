# Plausibility

A plausibility filter for observability data: it attaches a confidence verdict to every telemetry sample so that controllers (automated, AI and human) can refuse to act on data that does not make sense. It automates STPA's ten sensor-metric hazards, starting with the OpenTelemetry Collector.

Status: in development. See [docs/STATUS.md](docs/STATUS.md) for progress and handoff notes.

**[Live demo: basic simulation](https://adrianco.github.io/plausibility/)**: one filter, each hazard on its own, replayed from traces of the real Rust hot and cold path with ruVector's internal state at every step. Also: **[zone-failure retry storm](https://adrianco.github.io/plausibility/zone-failure-demo.html)** (simulated data, runs in the browser)

## Documents

- [Status and handoff](docs/STATUS.md)

- [Design](docs/DESIGN.md): research, architecture and milestones
- [PRFAQ](docs/PRFAQ.md): the product as released, and its scope
- [Acceptance criteria](docs/ACCEPTANCE.md)
- [Hot-path specification](docs/spec/hot-path.md): verdict format and threshold rules
- [Architecture decision records](docs/adr/)

## Planned layout

| Path | Contents |
| --- | --- |
| `crates/plausibility-core` | Rust reference hot path, no dependencies |
| `crates/plausibility-sim` | Deterministic simulator, scorer, golden corpus |
| `crates/plausibility-memory` | Cold path on ruVector |
| `crates/plausibility-control`, `crates/plausibility-model` | Control and model filters |
| `crates/plausibility-ffi`, `crates/plausibility-otel` | C ABI, OTLP |
| `go/` | Go hot path and OpenTelemetry Collector processor |
| `spec/lean` | Lean 4 executable model and proofs |
| `viz/` | Web visualisation |
| `corpus/`, `scenarios/` | Golden corpus and simulator scenarios |

## License

MIT
