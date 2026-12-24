#!/bin/sh
# Run the tools of crates/vts-tools without Cargo, which needs a complete vendor/ even to build
# them: for `make vendor`, and on GitHub, where our toolchain is not installed.
#
#   scripts/without-cargo.sh COMMAND...
set -eu

cd "$(dirname "$0")/.."
out=target/without-cargo
mkdir -p "$out"
export CARGO_MANIFEST_DIR="$PWD/crates/vts-tools"
rustc --edition 2024 --crate-type lib --crate-name vts_tools --out-dir "$out" crates/vts-tools/src/lib.rs
rustc --edition 2024 --extern "vts_tools=$out/libvts_tools.rlib" --out-dir "$out" crates/vts-tools/src/main.rs
unset CARGO_MANIFEST_DIR
exec "$out/main" "$@"
