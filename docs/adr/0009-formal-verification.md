# 9. Formal verification of the hot path

Status: accepted · 10 December 2026

## Context

The filter's value depends on properties that fail in edge cases: never hiding a hazard, never losing count, never dropping a sample, and identical behaviour across languages. AWS Cedar showed the pattern of a Lean model with proofs plus differential testing of production code against it.

## Decision

- `spec/lean` holds a Lean 4 executable model of `hot-path.md`. It is the tie-breaker between the prose specification and the implementations.
- Proved in Lean: accounting, fail-open, determinism, flag soundness and completeness, no hidden hazards, summary exactness (`hot-path.md` section 10). Properties not yet proved are listed in `spec/lean/README.md` as open, never removed.
- The Lean model is compiled to a native executable used for the golden corpus and differential tests (ADR 4).
- Kani proves that Rust `observe`, `tick` and `flush` cannot panic, overflow or index out of bounds for bounded inputs.
- loom checks the threshold-table swap and the series table under all interleavings.
- The Go implementation is covered by differential testing and the race detector.

## Consequences

The model costs about as much effort as the Rust core. It must be kept in step with the specification, which is the point: a change to behaviour starts as a change to the model.

## Amendment, 12 December 2026

The Kani harnesses were re-run after spec revision 7 (template clusters, ADR 20) and extended; all 87 verify, one at a time, each under the 8 GB / 600 s cap (`crates/plausibility-core/src/filter_kani.rs` header has the coverage). The `obs_glue_*` harnesses reach the lazy retire with the real `Core::retire` and fit (at most 42 s, 1.8 GB), so no postcondition stub was needed. New: `rep` and `lookup`/`resolve` are verified functionally on tables in the form the builder leaves them (sorted, deduplicated, validated, indexed by the real `build_index`), built directly with symbolic ids and configurations, for 2 and 3 entries and classes and 0 to 3 cluster entries; the hash is the identity there, which reaches every ideal slot and collision. Symbolically executing the builder with two cluster mappings timed out at 7.8 GB, because the deduplicated length is symbolic and the standard library's unstable sort unrolls its quicksort; that the stored representative is the cluster's smallest id is therefore covered by tests and differential testing against Lean, not by Kani. Capacity 2 is covered on selected shapes with the same invariant (`kani_inv::<2, 4>`): two timers firing in one sweep in `(deadline, series)` order with lazy re-keys (444 s, the largest harness), backward-shift deletion past a neighbour, `flush` sorting two series, find-or-create with collisions, free-slot reuse and rejection at the cap. At capacity 2, `flush_pending` and `flush_held` are replaced by what they do to a run (verified unstubbed at capacity 1) and the summary pool is empty. Capacity 2 is not a full induction (no pending summaries, observe phases only at capacity 1), and capacity 3 or more is not model-checked.
