//! Native cost of the gate per decision, for comparison with the WASM kernel
//! under wazero (go/gatewasm, ADR 13 amendment). Run with
//! `cargo run --release -p plausibility-control --example gate_timing`.
//!
//! - kernel N: N witness observations into one `cognitum-gate-kernel`
//!   `TileState` and a tick, the same work as go/gatewasm's BenchmarkDecideN.
//! - mcp-gate: one `McpGate::decide` (collect_reports, permit_action,
//!   get_receipt), what the control filter pays per call.
use cognitum_gate_kernel::TileState;
use cognitum_gate_kernel::delta::{Delta, Observation};
use plausibility_control::gate::{Gate, GateRequest, McpGate};
use std::hint::black_box;
use std::time::Instant;

fn kernel(n: usize, iters: u32) -> f64 {
    let mut tile = Box::new(TileState::new(1));
    let start = Instant::now();
    for t in 0..iters {
        for i in 0..n {
            let obs = Observation {
                vertex: 0,
                obs_type: Observation::TYPE_WITNESS,
                flags: u8::from(i % 2 == 0),
                value: 0,
            };
            let _ = tile.ingest_delta(&Delta::observation(obs));
        }
        black_box(tile.tick(t + 1).log_e_value);
    }
    start.elapsed().as_nanos() as f64 / f64::from(iters)
}

fn gate(iters: u32) -> f64 {
    let mut g = McpGate::new();
    let start = Instant::now();
    for i in 0..iters {
        let req = GateRequest {
            action_id: format!("t-{i}"),
            action: "scale_out".into(),
            target: "api.a".into(),
            controller: "ai_sre".into(),
            coherence: [1.0, 0.5, 0.0][i as usize % 3],
        };
        black_box(g.decide(&req));
    }
    start.elapsed().as_nanos() as f64 / f64::from(iters)
}

fn main() {
    for n in [1, 10, 64] {
        kernel(n, 10_000);
        println!(
            "kernel {n:>2} obs + tick: {:>9.1} ns/decision",
            kernel(n, 1_000_000)
        );
    }
    gate(1_000);
    println!("mcp-gate decide:       {:>9.1} ns/decision", gate(20_000));
}
