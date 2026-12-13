#!/bin/sh
# Run Kani for plausibility-core with a private rustup/nightly toolchain that
# does not touch the user's shell profile or the Homebrew Rust install.
#
#   ./kani.sh setup                          # one-off: install toolchain + Kani bundle
#   ./kani.sh -Z function-contracts -Z stubbing --harness observe_pass_rung
#   ./kani.sh all                            # every harness, one at a time, with times
set -e
K="${PLAUSIBILITY_KANI_HOME:-$HOME/.local/share/plausibility-kani}"
export RUSTUP_HOME="$K/rustup" CARGO_HOME="$K/cargo" KANI_HOME="$K/kani"
export PATH="$K/cargo/bin:$PATH"
# Fall back to a standard Kani install (`cargo install kani-verifier` into
# ~/.cargo/bin, bundle in ~/.kani) when the private one has no cargo-kani.
if [ "$1" != setup ] && [ ! -x "$K/cargo/bin/cargo-kani" ] && [ -x "$HOME/.cargo/bin/cargo-kani" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
    [ -d "$K/kani" ] || export KANI_HOME="$HOME/.kani"
fi
cd "$(dirname "$0")"
TARGET="$(cd ../.. && pwd)/target/kani"
if [ "$1" = setup ]; then
    if [ ! -x "$K/cargo/bin/rustup" ]; then
        mkdir -p "$K/dl"
        curl -sSfL -o "$K/dl/rustup-init" https://static.rust-lang.org/rustup/dist/aarch64-apple-darwin/rustup-init
        chmod +x "$K/dl/rustup-init"
        "$K/dl/rustup-init" -y --no-modify-path --default-toolchain none --profile minimal
    fi
    # Build cargo-kani with whatever stable cargo is on the original PATH
    # (the rustup proxy in $K has no default toolchain); Kani's own nightly
    # is then installed by `cargo-kani setup` through the private rustup.
    if [ ! -x "$K/cargo/bin/cargo-kani" ]; then
        SYS_PATH="$(echo "$PATH" | sed "s#$K/cargo/bin:##")"
        PATH="$SYS_PATH" cargo install --locked kani-verifier --root "$K/cargo"
    fi
    exec "$K/cargo/bin/cargo-kani" setup
fi
FLAGS="-Z function-contracts -Z stubbing"
# Every harness runs under a memory ceiling (KANI_MEM_MB, default 8000) and a
# time limit (KANI_TIMEOUT seconds, default 600). CBMC on the whole-filter
# harnesses grew past 12 GB in 90 s on 10 December 2026 and, run two at a time
# with a 20-minute limit, filled a 64 GB machine. Run one harness at a time.
MEMCAP="$(cd ../.. && pwd)/scripts/memcap.sh ${KANI_MEM_MB:-8000}"
mkdir -p "$TARGET"
if [ "$1" = all ]; then
    shift
    # Harnesses: every `fn` whose attribute block contains `kani::proof`,
    # plus every `name => op_..` line of the harness macros, by full path
    # (`--exact`: a bare name also runs every harness it is a prefix of).
    proofs() { awk '/^#\[kani::proof/{p=1} p&&/^fn /{sub(/^fn /,""); sub(/\(.*/,""); print; p=0}' "$@"; }
    for h in $( (proofs src/kani_proofs.rs | sed 's/^/kani_proofs::/';
                 (proofs src/filter_kani.rs; sed -n 's/^    \([a-z0-9_]*\) => op_.*/\1/p' src/filter_kani.rs) | sed 's/^/filter::kani_whole::/') ); do
        n="${h##*::}"
        # ladder_live_sum*: a pending summary's `sum += v` (filter.rs, Rung::
        # Summary) yields NaN from +inf + -inf, which the spec defines (an
        # IEEE left fold, hot-path.md) and which is not a panic. Kani's
        # --no-overflow-checks drops exactly two CBMC checks on these
        # harnesses: that NaN check and a CBMC division-by-zero check
        # duplicated by rustc's own remainder-by-zero panic check. rustc's
        # integer overflow panic checks are unaffected.
        case "$n" in ladder_live_sum*) X=--no-overflow-checks ;; *) X= ;; esac
        start=$(date +%s)
        if $MEMCAP timeout "${KANI_TIMEOUT:-600}" cargo kani --target-dir "$TARGET" $FLAGS $X --harness "$h" --exact "$@" > "$TARGET/$n.log" 2>&1; then r=VERIFIED; else r="FAILED/TIMEOUT (log $TARGET/$n.log)"; fi
        echo "$n: $r in $(( $(date +%s) - start ))s $(grep 'memcap:' "$TARGET/$n.log" | tail -1)"
    done
    exit 0
fi
exec $MEMCAP timeout "${KANI_TIMEOUT:-600}" cargo kani --target-dir "$TARGET" "$@"
