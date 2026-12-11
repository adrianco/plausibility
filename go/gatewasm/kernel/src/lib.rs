//! Links `cognitum-gate-kernel` into a WebAssembly module. The kernel's own
//! `#[no_mangle]` exports (`init_tile`, `ingest_delta`, `tick`,
//! `get_witness_fragment`, `get_status`, `reset_tile`, `get_memory_usage`)
//! are the module's interface; nothing is added here.
#![no_std]

pub use cognitum_gate_kernel;
