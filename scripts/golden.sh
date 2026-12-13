#!/usr/bin/env bash
# Golden corpus (acceptance criterion 8, ADR 4 amendment of 10 December 2026).
#
# The scenario inputs are 9 to 54 MB each, so the corpus is checked in as a
# manifest (corpus/golden.tsv) of hashes, and the files are regenerated from
# the deterministic simulator.
#
# Fixtures: corpus/fixtures/NAME.py is a deterministic generator of a
# hand-designed input.jsonl for behaviour no simulator scenario produces (for
# example template clusters published mid-stream, hot-path.md revision 7). Its
# manifest row is "fixture:NAME", seed "-", and the generator's hash in the
# scenario_sha256 column; it is checked exactly like a scenario.
#
#   scripts/golden.sh verify   regenerate every manifest row, check the
#                              scenario file, input and Lean expected hashes,
#                              check the simulator is deterministic (generates
#                              twice), and check Rust and Go reproduce the Lean
#                              output
#   scripts/golden.sh update   regenerate and rewrite the manifest from the Lean
#                              model (after a spec, simulator or scenario change)
#
# Environment:
#   GOLDEN_SEEDS  seeds per scenario for `update` (default "1")
#   GOLDEN_OUT    working directory (default out/golden; out/ is gitignored)
#   LEAN_BIN      Lean model executable (default spec/lean/.lake/build/bin/plausibility-lean;
#                 built with `lake build` if missing)
#   GOLDEN_NO_BUILD=1  skip building the Rust and Go executables
#   GOLDEN_KEEP=1 keep Rust and Go outputs that match (they are deleted by
#                 default to save disk; divergent outputs are always kept)
#   CARGO_BUILD_JOBS  cargo parallelism (default 4)
#
# Comparison: a byte-identical output (same SHA-256 as the manifest) passes.
# ADR 4 compares records field by field, not bytes, so an output whose bytes
# differ is then compared with plausibility-compare against the Lean output and
# passes with a note if every record matches. A Lean output that differs from
# the manifest fails: the expected corpus changed and needs `update` and review.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
MANIFEST=${GOLDEN_MANIFEST:-corpus/golden.tsv}
OUT=${GOLDEN_OUT:-out/golden}
LEAN_BIN=${LEAN_BIN:-spec/lean/.lake/build/bin/plausibility-lean}
SIM=target/release/plausibility-sim
RUST=target/release/plausibility-run
GO=go/bin/plausibility-run-go
CMP=go/bin/plausibility-compare
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}

mode=${1:-}
case "$mode" in verify | update) ;; *)
  echo "usage: $0 verify|update" >&2
  exit 2
  ;;
esac

sha() { shasum -a 256 "$1" | cut -d' ' -f1; }

build() {
  if [[ ${GOLDEN_NO_BUILD:-0} != 1 ]]; then
    echo "== build" >&2
    cargo build --release -q -p plausibility-sim -p plausibility-difftest
    (cd go && go build -o bin/ ./cmd/...)
  fi
  if [[ ! -x $LEAN_BIN ]]; then
    (cd spec/lean && lake build plausibility-lean)
  fi
}

# gen SCENARIO SEED DIR: simulate into DIR, twice, and fail unless both runs
# produce identical input.jsonl and truth.jsonl. A "fixture:NAME" scenario
# runs its generator twice instead.
gen() {
  local sc=$1 seed=$2 dir=$3 twin
  rm -rf "$dir" && mkdir -p "$dir"
  if [[ $sc == fixture:* ]]; then
    local g=corpus/fixtures/${sc#fixture:}.py
    python3 "$g" >"$dir/input.jsonl"
    if ! python3 "$g" | cmp -s - "$dir/input.jsonl"; then
      echo "FAIL $sc: fixture generator is not deterministic (two runs differ)" >&2
      return 1
    fi
    return 0
  fi
  "$SIM" run --scenario "scenarios/$sc.toml" --seed "$seed" --out "$dir" 2>/dev/null
  twin=$(mktemp -d)
  "$SIM" run --scenario "scenarios/$sc.toml" --seed "$seed" --out "$twin" 2>/dev/null
  if ! cmp -s "$dir/input.jsonl" "$twin/input.jsonl" || ! cmp -s "$dir/truth.jsonl" "$twin/truth.jsonl"; then
    rm -rf "$twin"
    echo "FAIL $sc seed $seed: simulator is not deterministic (two runs differ)" >&2
    return 1
  fi
  rm -rf "$twin"
}

spec_rev=$(sed -n 's/.*(revision \([0-9]*\).*/\1/p' docs/spec/hot-path.md | head -1)
sim_version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
tree() { git rev-parse "HEAD:$1" 2>/dev/null || echo unknown; }

build
mkdir -p "$OUT" corpus

if [[ $mode == update ]]; then
  tmp=$(mktemp)
  {
    echo "# Golden corpus manifest (acceptance criterion 8, ADR 4). Regenerate with scripts/golden.sh update."
    echo "# spec_revision=$spec_rev sim_version=$sim_version commit=$(git rev-parse HEAD)$(git diff --quiet HEAD -- crates scenarios spec docs/spec || echo +dirty)"
    echo "# tree plausibility-sim=$(tree crates/plausibility-sim) scenarios=$(tree scenarios) spec/lean=$(tree spec/lean)"
    printf 'scenario\tseed\tscenario_sha256\tinput_sha256\texpected_sha256\trecords\n'
  } >"$tmp"
  for f in scenarios/*.toml; do
    sc=$(basename "$f" .toml)
    for seed in ${GOLDEN_SEEDS:-1}; do
      d=$OUT/$sc-$seed
      gen "$sc" "$seed" "$d"
      "$LEAN_BIN" "$d/input.jsonl" >"$d/expected.jsonl"
      printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$sc" "$seed" "$(sha "$f")" "$(sha "$d/input.jsonl")" \
        "$(sha "$d/expected.jsonl")" "$(wc -l <"$d/expected.jsonl" | tr -d ' ')" >>"$tmp"
      echo "updated $sc seed $seed" >&2
    done
  done
  for f in corpus/fixtures/*.py; do
    [[ -f $f ]] || continue
    sc=fixture:$(basename "$f" .py)
    d=$OUT/${sc/:/-}
    gen "$sc" - "$d"
    "$LEAN_BIN" "$d/input.jsonl" >"$d/expected.jsonl"
    printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$sc" - "$(sha "$f")" "$(sha "$d/input.jsonl")" \
      "$(sha "$d/expected.jsonl")" "$(wc -l <"$d/expected.jsonl" | tr -d ' ')" >>"$tmp"
    echo "updated $sc" >&2
  done
  mv "$tmp" "$MANIFEST"
  echo "wrote $MANIFEST; review with git diff before committing" >&2
  exit 0
fi

# verify
[[ -f $MANIFEST ]] || { echo "no $MANIFEST; run $0 update" >&2; exit 1; }
fail=0
note() { echo "$*"; }
bad() { echo "FAIL $*"; fail=1; }

# Every scenario file must have at least one manifest row.
for f in scenarios/*.toml; do
  sc=$(basename "$f" .toml)
  cut -f1 "$MANIFEST" | grep -qx "$sc" || bad "$sc: scenario has no manifest row (run update)"
done
for f in corpus/fixtures/*.py; do
  [[ -f $f ]] || continue
  sc=fixture:$(basename "$f" .py)
  cut -f1 "$MANIFEST" | grep -qx "$sc" || bad "$sc: fixture has no manifest row (run update)"
done

# check IMPL OUTPUT EXPECTED_SHA LEAN_OUTPUT LABEL
check() {
  local impl=$1 o=$2 want=$3 lean=$4 label=$5 got
  got=$(sha "$o")
  if [[ $got == "$want" ]]; then
    [[ ${GOLDEN_KEEP:-0} == 1 ]] || rm -f "$o"
    return 0
  fi
  if "$CMP" "$lean" "$o" 5 >"$o.cmp" 2>&1; then
    note "note $label $impl: bytes differ from expected, all records match field by field"
    return 0
  fi
  bad "$label $impl: diverges from Lean expected ($(tail -1 "$o.cmp")); see $o.cmp"
  return 1
}

n=0
while IFS=$'\t' read -r sc seed sc_sha in_sha exp_sha records; do
  [[ $sc == \#* || $sc == scenario || -z $sc ]] && continue
  n=$((n + 1))
  label="$sc seed $seed"
  f=scenarios/$sc.toml
  d=$OUT/$sc-$seed
  if [[ $sc == fixture:* ]]; then
    label=$sc
    f=corpus/fixtures/${sc#fixture:}.py
    d=$OUT/${sc/:/-}
  fi
  if [[ ! -f $f ]]; then bad "$label: scenario file missing"; continue; fi
  [[ $(sha "$f") == "$sc_sha" ]] || bad "$label: scenario file changed since the manifest (run update)"
  gen "$sc" "$seed" "$d" || { fail=1; continue; }
  inp=ok
  [[ $(sha "$d/input.jsonl") == "$in_sha" ]] || { bad "$label: input.jsonl hash differs from manifest"; inp=FAIL; }
  "$LEAN_BIN" "$d/input.jsonl" >"$d/expected.jsonl"
  lean_ok=1
  if [[ $(sha "$d/expected.jsonl") != "$exp_sha" ]]; then
    bad "$label lean: expected.jsonl hash differs from manifest"
    lean_ok=0
  fi
  "$RUST" "$d/input.jsonl" "$d/rust.jsonl" 2>/dev/null
  "$GO" "$d/input.jsonl" >"$d/go.jsonl"
  r=ok g=ok
  check rust "$d/rust.jsonl" "$exp_sha" "$d/expected.jsonl" "$label" || r=FAIL
  check go "$d/go.jsonl" "$exp_sha" "$d/expected.jsonl" "$label" || g=FAIL
  lean=ok; [[ $lean_ok == 1 ]] || lean=FAIL
  printf '%-28s seed %-3s records %9s  input %-4s lean %-4s rust %-4s go %s\n' "$sc" "$seed" "$records" "$inp" "$lean" "$r" "$g"
done <"$MANIFEST"

if [[ $fail == 0 ]]; then
  echo "golden corpus: $n runs verified (spec revision $spec_rev), simulator deterministic, Lean, Rust and Go agree"
else
  echo "golden corpus: FAILED"
fi
exit $fail
