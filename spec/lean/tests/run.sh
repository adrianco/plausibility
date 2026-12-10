#!/bin/sh
# Build the executable and run the hand-written cases, the float conversion check, and a
# random-stream self-check (index vs reference staleness, and the accounting invariant).
set -e
cd "$(dirname "$0")/.."
export PATH="$HOME/.elan/bin:$PATH"
lake build plausibility-lean >/dev/null
BIN=.lake/build/bin/plausibility-lean
TMP=$(mktemp -d)
fail=0
for inp in tests/cases/*.input.jsonl; do
  name=$(basename "$inp" .input.jsonl)
  "$BIN" "$inp" > "$TMP/$name.out"
  if python3 tests/compare.py "$TMP/$name.out" "tests/cases/$name.expected.jsonl"; then
    echo "ok   $name"
  else
    echo "FAIL $name"; fail=1
  fi
done
# batch mode: all cases in one process, separated by {"kind":"end"}
: > "$TMP/batch.in"; : > "$TMP/batch.want"
for inp in tests/cases/*.input.jsonl; do
  cat "$inp" >> "$TMP/batch.in"; echo '{"kind":"end"}' >> "$TMP/batch.in"
  cat "$TMP/$(basename "$inp" .input.jsonl).out" >> "$TMP/batch.want"; echo '{"kind":"end"}' >> "$TMP/batch.want"
done
"$BIN" "$TMP/batch.in" > "$TMP/batch.got"
if cmp -s "$TMP/batch.got" "$TMP/batch.want"; then echo "ok   batch mode"; else echo "FAIL batch mode"; fail=1; fi
python3 tests/float_check.py "$BIN" || fail=1
"$BIN" --selftest-arith || fail=1
if "$BIN" tests/invalid_initial.jsonl >/dev/null 2>&1 || "$BIN" tests/invalid_nan.jsonl >/dev/null 2>&1; then
  echo "FAIL invalid initial table accepted"; fail=1
else echo "ok   invalid initial table rejected"; fi
for seed in 1 2 3; do
  python3 tests/gen_stream.py 20000 300 $seed > "$TMP/r.jsonl"
  "$BIN" "$TMP/r.jsonl" > "$TMP/a.out"
  "$BIN" --reference-staleness "$TMP/r.jsonl" > "$TMP/b.out"
  if cmp -s "$TMP/a.out" "$TMP/b.out"; then echo "ok   staleness index = reference (seed $seed)"
  else echo "FAIL staleness index != reference (seed $seed)"; fail=1; fi
  python3 tests/check_accounting.py "$TMP/r.jsonl" "$TMP/a.out" || fail=1
done
rm -rf "$TMP"
[ $fail -eq 0 ] && echo "all tests passed" || { echo "some tests FAILED"; exit 1; }
