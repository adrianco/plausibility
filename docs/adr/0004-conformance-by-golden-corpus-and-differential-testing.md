# 4. Conformance by golden corpus and differential testing

Status: accepted · 10 December 2026

## Context

Two hot-path implementations and a formal model must agree exactly, including on edge cases a hand-written test suite would not think of.

## Decision

Three layers of conformance, all comparing output records parsed field by field, with f64 compared by bit pattern (all NaNs equal). Bytes are not compared, because JSON number formatting differs between languages without any difference in value:

1. **Golden corpus.** Simulator scenarios are recorded as input streams (`corpus/<scenario>/input.jsonl`) with the expected output (`expected.jsonl`), produced by the Lean model. Every implementation must reproduce `expected.jsonl` exactly.
2. **Differential random testing.** A stream generator, biased towards edge cases (window boundaries, counter wraps, NaN, sequence gaps, bursts that cross rung thresholds, cardinality at the cap), produces at least 10 million streams per release. The Lean model's executable, Rust and Go each process every stream and the outputs must be identical.
3. **Property tests** within each implementation for the invariants in `hot-path.md` section 10.

The corpus format is JSON Lines. Values are encoded as JSON numbers, or the strings `"NaN"`, `"+Inf"`, `"-Inf"`; readers must round any number form correctly to the nearest double. Integers above 2^53 (series ids) are encoded as decimal strings.

## Consequences

Any divergence is found mechanically and the Lean model decides who is right. The corpus grows with each new scenario. Generating 10 million streams through three executables needs a batch harness rather than one process per stream.
