#!/usr/bin/env bash
# Build cognitum-gate-kernel (ruVector 36563ff) for wasm32-unknown-unknown into
# testdata/cognitum_gate_kernel.wasm (ADR 13, criterion 24).
#
# Needs a Rust toolchain with the wasm32-unknown-unknown target. Homebrew's
# rustc has none, so by default a private rustup under
# ~/.local/share/plausibility-wasm is used (installed on first run, without
# touching the shell profile). Set WASM_CARGO to use another cargo.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
PRIV=${PLAUSIBILITY_WASM_HOME:-$HOME/.local/share/plausibility-wasm}
if [[ -z ${WASM_CARGO:-} ]]; then
  if [[ ! -x $PRIV/cargo/bin/cargo ]]; then
    mkdir -p "$PRIV"
    curl -sSf -o "$PRIV/rustup-init" https://static.rust-lang.org/rustup/dist/aarch64-apple-darwin/rustup-init
    chmod +x "$PRIV/rustup-init"
    RUSTUP_HOME=$PRIV/rustup CARGO_HOME=$PRIV/cargo "$PRIV/rustup-init" -y --no-modify-path \
      --profile minimal --default-toolchain stable --target wasm32-unknown-unknown
  fi
  export RUSTUP_HOME=$PRIV/rustup CARGO_HOME=$PRIV/cargo
  WASM_CARGO=$PRIV/cargo/bin/cargo
fi
"$WASM_CARGO" build --release --target wasm32-unknown-unknown \
  --manifest-path "$HERE/kernel/Cargo.toml" --target-dir "$HERE/kernel/target" -j "${CARGO_BUILD_JOBS:-4}"
cp "$HERE/kernel/target/wasm32-unknown-unknown/release/gate_kernel_wasm.wasm" "$HERE/testdata/cognitum_gate_kernel.wasm"
shasum -a 256 "$HERE/testdata/cognitum_gate_kernel.wasm"
ls -l "$HERE/testdata/cognitum_gate_kernel.wasm"
