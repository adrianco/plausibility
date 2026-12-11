# 13. Control contract and control filter

Status: accepted · 10 December 2026

## Context

The control filter checks STPA's control-action hazards where actions pass through a choke point. It needs each controller's declared intent, which no existing standard captures. ruVector's coherence gate (`cognitum-gate-kernel`) and `mcp-gate` (ruVector ADR-067, accepted and implemented) already decide permit, defer or deny with signed receipts.

## Decision

- **Contract:** JSON Schema at `schemas/control-contract.schema.json`, versioned. Fields: controller id and kind (human, automated, AI), version and the version of its runbook, configuration or prompt; signals read (with minimum confidence); actions (name, target selector, blast-radius limit, readiness precondition, useful window, maximum repeats and duration, conflicting actions); expected effect per action (signal, direction, magnitude, deadline); low-confidence policy (`hold`, `fallback`, `escalate`) with a fallback action. This closes DESIGN.md's open question on what a controller does with low confidence: the controller declares it, and the filter enforces it.
- **Filter:** `plausibility-control`, a Rust service that wraps `mcp-gate` as an MCP proxy in front of an agent's tools. Each tool call is mapped to a contract action; the ten control-hazard checks produce flags; the flags and the confidence of the signals the controller read become evidence for the gate; the gate's decision (permit, defer, deny mapped to allow, hold, deny) and a receipt are returned with the flags.
- **Derived contracts:** importers for a Kubernetes HorizontalPodAutoscaler spec and an OpenSLO document produce contracts, so hand-written ones are the exception.
- **In-process gate in Go:** measured, not assumed. `cognitum-gate-kernel` compiled to WASM is run under `wazero` in a Go benchmark; the latency result is recorded here.

## Consequences

The contract is the main new specification and the main adoption risk. Other choke points (Kubernetes admission, CDEvents) reuse the same contract and checks behind a different adapter.

## Amendment, 10 December 2026 (M7, in-process gate measured)

`cognitum-gate-kernel` (ruVector `36563ff`, `no_std`, its own 64 KB bump allocator and panic handler) compiles unchanged to `wasm32-unknown-unknown`: a 54 KB module (`go/gatewasm/testdata/cognitum_gate_kernel.wasm`, built by `go/gatewasm/build.sh`) exporting the kernel's `init_tile`, `ingest_delta`, `tick` and the rest. `go/gatewasm` runs it under `wazero` 1.12.0 (compiler mode) in a Go test; the WASM tile gives the same e-values as the native one (one clean witness: log2 e = 1.0; three flagged after it: e = 0.25). Measured on an Apple M5 Pro, Go 1.27.4, machine loaded by other builds, median of three runs:

| Work per decision | WASM under wazero | Native Rust | Allocations (Go) |
| --- | --- | --- | --- |
| 1 witness observation + tick (the control filter's per-call evidence) | 317 ns | 115 ns | 0 |
| 10 observations + tick | 543 ns | 144 ns | 0 |
| 64 observations (the kernel's full delta buffer) + tick | 1.78 µs | 325 ns | 0 |
| Compile and instantiate one tile (once per tile) | 3.0 ms, 6 MB | | |
| `McpGate::decide` (TileZero decision, Ed25519-signed receipt, `get_receipt`) | | 12.2 µs | |

Native numbers come from `cargo run --release -p plausibility-control --example gate_timing`; WASM numbers from `go test -bench . -benchmem` in `go/gatewasm`.

**Result:** the kernel can run in-process in a Go process such as the OpenTelemetry Collector at about 0.3 µs per decision with no Go allocation, two to five times native cost, far below any control loop's period. The per-decision cost of the whole gate is dominated by `mcp-gate`'s signed receipt (12 µs natively), not by the kernel. Only the kernel was measured in WASM: `cognitum-gate-tilezero` and `mcp-gate` need `std`, `tokio` and `ed25519-dalek` and were not compiled to WASM, so a Go deployment would either sign receipts in Go or call the Rust filter out of process.

What M7 found about the gate in source (details and line references in docs/spec/control-filter.md): `TileZero::decide` ignores the action context and decides on the mean coherence of the reported tiles, so the filter's evidence for a call goes in as one tile's coherence (1.0 clean, 0.5 hold-severity flag, 0.0 deny-severity flag); its structural min-cut only decreases and has no setter, so it is not used as evidence; receipts are hash-chained and signed with a key generated per process, with wall-clock timestamps, so receipts are not reproducible across runs and `replay_decision` returns the stored decision rather than recomputing it. Each controller's accumulated evidence is a kernel `TileState` (witness observations, likelihood ratio 2 clean, 0.5 flagged; clean ones skipped above e = 100), and e < 0.01 raises `control_degradation`.
