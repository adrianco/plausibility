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

## Amendment, 10 December 2026: the corpus is a manifest, regenerated

Recorded inputs are 9 to 54 MB per scenario and the Lean outputs are larger, about 1 GB for the 19 scenarios with the three implementations' outputs: too large for git, and Git LFS would add a dependency for files we can rebuild. The simulator is deterministic (the same scenario and seed give byte-identical files, checked by generating twice), so the corpus is checked in as a manifest instead of the files.

- `corpus/golden.tsv` has one row per scenario and seed: the SHA-256 of the scenario file, of the generated `input.jsonl` and of the Lean `expected.jsonl`, and the record count. Header comments record the spec revision, simulator version, commit and the git tree hashes of the simulator, scenarios and Lean model it was made from.
- `scripts/golden.sh verify` regenerates every row twice into `out/golden/` (gitignored), fails if the two runs differ, if the scenario or input hash has changed, or if the Lean output hash has changed, then runs Rust (`plausibility-run`) and Go (`plausibility-run-go`). An output with the manifest's hash passes; one whose bytes differ is compared field by field with `plausibility-compare` as in the Decision above and passes with a note only if every record matches. At revision 6 all three implementations are byte-identical on all 19 scenarios.
- `scripts/golden.sh update` rewrites the manifest from the Lean model. A changed manifest row is reviewed like any other change to expected output: it must be explained by a spec, simulator or scenario change in the same commit.
- `.github/workflows/conformance.yml` runs `verify` with the Rust, Go and Lean tests.

The manifest pins the simulator as well as the filter: a change to the simulator's output for an unchanged scenario fails `verify` until `update` is run, which is intended. Determinism across platforms (macOS arm64, Linux x86-64 in CI) rests on the simulator's integer and `detmath` arithmetic; if CI disagrees with the manifest on input hashes, that is a simulator portability defect to fix, not a reason to relax the check.
