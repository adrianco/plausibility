#!/usr/bin/env bash
# Regenerate the checked-in gRPC code for proto/plausibility/cold/v1/cold.proto
# (ADR 8, cold-path.md "gRPC service"):
#   crates/plausibility-memory/src/grpc/plausibility.cold.v1.rs  (prost + tonic)
#   go/processor/coldpb/cold.pb.go, cold_grpc.pb.go              (protoc-gen-go, -go-grpc)
# Needs cargo and go (and network the first time). protoc is the one vendored
# by the protoc-bin-vendored crate, so no system protoc is needed; builds and
# CI use the checked-in output and need neither.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
tmp=${TMPDIR:-/tmp}/plausibility-gen-proto
mkdir -p "$tmp/bin"
export CARGO_TARGET_DIR="$tmp/target"

cargo run -q --release --manifest-path "$repo/scripts/proto-gen-rs/Cargo.toml" -- "$repo"
protoc=$(cargo run -q --release --manifest-path "$repo/scripts/proto-gen-rs/Cargo.toml" -- "$repo" --protoc)

GOBIN="$tmp/bin" go install google.golang.org/protobuf/cmd/protoc-gen-go@v1.36.12
GOBIN="$tmp/bin" go install google.golang.org/grpc/cmd/protoc-gen-go-grpc@v1.6.0
mkdir -p "$repo/go/processor/coldpb"
PATH="$tmp/bin:$PATH" "$protoc" -I "$repo/proto" \
  --go_out="$repo/go/processor/coldpb" --go_opt=paths=source_relative \
  --go-grpc_out="$repo/go/processor/coldpb" --go-grpc_opt=paths=source_relative \
  plausibility/cold/v1/cold.proto
# paths=source_relative writes under plausibility/cold/v1/; flatten.
mv "$repo/go/processor/coldpb/plausibility/cold/v1/"*.go "$repo/go/processor/coldpb/"
rm -r "$repo/go/processor/coldpb/plausibility"
echo "wrote go/processor/coldpb"
