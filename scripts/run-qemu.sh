#!/bin/sh
# Boot target/kernel.img in QEMU's Raspberry Pi 1 (raspi1ap) model.
# The PL011 serial console is connected to this terminal.
# Quit with Ctrl-A, then X.
set -eu

cd "$(dirname "$0")/.."

# -bios loads the raw image at 0x8000 and jumps to it, like the real
# firmware does with kernel.img.
exec qemu-system-arm \
    -M raspi1ap \
    -bios target/kernel.img \
    -nographic \
    "$@"
