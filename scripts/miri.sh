#!/bin/sh
# The unsafe code of the forks in Miri, an interpreter that notices wrong use of memory
# (`make miri`).
#
# Our crates without unsafe code do not need it, and it can run neither C nor what touches
# hardware. So: the forks with unsafe code, and the terminal, which uses two of them.
set -eu
cd "$(dirname "$0")/.."

# Miri needs a standard library of its own, made from the toolchain's sources. Not made
# here, where the crates that it needs are stubs (vendor/).
toolchain=$(rustup show active-toolchain | cut -d " " -f 1)
(cd / && RUSTUP_TOOLCHAIN="$toolchain" cargo miri setup)

# Two tests that only move a lot of data are left out.
cargo miri test --locked -p vts-vte -- --skip sync_bursts --skip exceed_max
cargo miri test --locked -p vts-alacritty
# A random session takes about ten seconds here.
VTS_SESSIONS=3 MIRIFLAGS=-Zmiri-env-forward=VTS_SESSIONS cargo miri test --locked -p vts-term

# These tests leave pools behind on purpose.
export MIRIFLAGS=-Zmiri-ignore-leaks
cargo miri test --locked -p vts-xarxa --lib -- buffers:: driver:: pool::
cargo miri test --locked -p vts-xarxa --test spoofing
