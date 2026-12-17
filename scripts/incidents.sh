#!/bin/sh
# Build the incident replay pages: docs/incidents/<name>.html, one per
# scenario in scenarios/incidents, each with all four layers (hot, cold,
# control, model) recorded from the real code at seed 1.
#
#   scripts/incidents.sh            # every incident
#   scripts/incidents.sh slack-2021 # one
set -eu
cd "$(dirname "$0")/.."
SEED=${SEED:-1}
OUT=docs/incidents
cargo build -q --release -p plausibility-sim -p plausibility-memory -p plausibility-model -p plausibility-viz
(cd viz && { test -d node_modules || npm ci -s; } && npm run -s build >/dev/null)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
mkdir -p "$OUT"
names=${*:-$(ls scenarios/incidents | sed -n 's/\.toml$//p')}
for n in $names; do
  d="$T/$n"
  target/release/plausibility-sim run --scenario "scenarios/incidents/$n.toml" --seed "$SEED" --out "$d" >/dev/null
  cp "scenarios/incidents/$n.toml" "$d/scenario.toml"
  target/release/plausibility-cold run --input "$d/input.jsonl" --truth "$d/truth.jsonl" --out "$d" >/dev/null
  target/release/plausibility-model run --truth "$d/truth.jsonl" --output "$d/output.jsonl" --contracts contracts/sim --out "$d" >/dev/null
  target/release/plausibility-viz export --run "$d" --out "$OUT/$n.html"
done
