#!/bin/sh
# Build kernel.img for the Raspberry Pi 1: cargo kernel, then strip the ELF
# to a flat binary with llvm-objcopy from the pinned toolchain, after a look
# at the stack frames.
#
#     build-kernel.sh            target/kernel.img, with the tests of the command line
#     build-kernel.sh release    target/kernel-release.img, without them
set -eu

cd "$(dirname "$0")/.."

img=target/kernel.img
case ${1-} in
    release)
        img=target/kernel-release.img
        cargo kernel --no-default-features ;;
    *) cargo kernel ;;
esac

elf=target/armv6-none-eabihf/release/vts-kernel

host=$(rustc -vV | sed -n 's/^host: //p')
tools="$(rustc --print sysroot)/lib/rustlib/$host/bin"

scripts/check-frames.sh "$elf" "$tools/llvm-objdump"
"$tools/llvm-objcopy" -O binary "$elf" "$img"
echo "$img: $(wc -c < "$img" | tr -d ' ') bytes, sha256 $(shasum -a 256 "$img" | cut -d' ' -f1)"
