#!/bin/sh
# Build kernel.img for the Raspberry Pi 1: cargo kernel, then strip the ELF
# to a flat binary with llvm-objcopy from the pinned toolchain.
set -eu

cd "$(dirname "$0")/.."

cargo kernel

elf=target/armv6-none-eabihf/release/vts-kernel
img=target/kernel.img

host=$(rustc -vV | sed -n 's/^host: //p')
objcopy="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-objcopy"

"$objcopy" -O binary "$elf" "$img"
echo "$img: $(wc -c < "$img" | tr -d ' ') bytes, sha256 $(shasum -a 256 "$img" | cut -d' ' -f1)"
