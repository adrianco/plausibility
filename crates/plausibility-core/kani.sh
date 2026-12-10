#!/bin/sh
# Run Kani for plausibility-core with a private rustup/nightly toolchain that
# does not touch the user's shell profile or the Homebrew Rust install.
#
#   ./kani.sh setup                          # one-off: install toolchain + Kani bundle
#   ./kani.sh -Z function-contracts -Z stubbing --harness observe_pass_rung
#   ./kani.sh all                            # every harness, one at a time, with times
set -e
K="${PLAUSIBILITY_KANI_HOME:-$HOME/.local/share/plausibility-kani}"
export RUSTUP_HOME="$K/rustup" CARGO_HOME="$K/cargo"
export PATH="$K/cargo/bin:$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")"
TARGET="$(cd ../.. && pwd)/target/kani"
if [ "$1" = setup ]; then
    if [ ! -x "$K/cargo/bin/rustup" ]; then
        mkdir -p "$K/dl"
        curl -sSfL -o "$K/dl/rustup-init" https://static.rust-lang.org/rustup/dist/aarch64-apple-darwin/rustup-init
        chmod +x "$K/dl/rustup-init"
        "$K/dl/rustup-init" -y --no-modify-path --default-toolchain none --profile minimal
    fi
    command -v cargo-kani >/dev/null || cargo install --locked kani-verifier
    exec "$HOME/.cargo/bin/cargo-kani" setup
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
    for h in $(grep -B4 -h '^fn ' src/kani_proofs.rs | grep -A4 'kani::proof' | sed -n 's/^fn \([a-z_0-9]*\).*/\1/p'); do
        start=$(date +%s)
        if $MEMCAP timeout "${KANI_TIMEOUT:-600}" cargo kani --target-dir "$TARGET" $FLAGS --harness "$h" "$@" > "$TARGET/$h.log" 2>&1; then r=VERIFIED; else r="FAILED/TIMEOUT (log $TARGET/$h.log)"; fi
        echo "$h: $r in $(( $(date +%s) - start ))s"
    done
    exit 0
fi
exec $MEMCAP timeout "${KANI_TIMEOUT:-600}" cargo kani --target-dir "$TARGET" "$@"
