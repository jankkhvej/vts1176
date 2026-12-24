#!/bin/sh
# Boot target/kernel.img in QEMU's Raspberry Pi 1 (raspi1ap) model.
# The PL011 serial console is connected to this terminal.
# Quit with Ctrl-A, then X.
#
# A kernel command line can be given with --cmdline "vts.mode=..." and
# another image with --image FILE; all other arguments go to QEMU. See
# crates/vts-tools/src/qemu.rs for how the image and the command line are
# loaded (and why the watchdog is off in QEMU).
set -eu

cd "$(dirname "$0")/.."
exec cargo run --quiet --locked --package vts-tools -- boot "$@"
