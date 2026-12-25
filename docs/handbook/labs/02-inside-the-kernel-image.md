# Lab 2. Inside the kernel image

**Goal:** build `kernel.img`, and find the first instruction that the processor will run, twice: as bytes in the file, and as text.

**You need:** [lab 1](01-tools-and-tests.md). **Chapters:** [6](../06-power-on.md), [26](../26-build-and-release.md). **Wait:** two minutes.

## Steps

**1. Build.**

```sh
scripts/build-kernel.sh
```

```text
...
stack: the largest frame is 25216 bytes, the guard 32768
target/kernel.img: 1335316 bytes, sha256 61a78030b057820cafb7642e579573a6a6233e8c2fbf6ec4e3f38f6eefd31bae
```

With the tag v0.1.2, the same tools and no changes, you should get the same checksum. Two different directories gave it on the computer where this was tried.

**2. Give two long names a short form.** The Rust toolchain brings LLVM's tools along, but does not put them into your `PATH`.

```sh
B=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin
E=target/armv6-none-eabihf/release/vts-kernel
```

`E` is the *ELF* file: the program together with names and addresses. `kernel.img` is made from it.

**3. Look at the first 16 bytes of the image.**

```sh
xxd -l 16 target/kernel.img
```

```text
00000000: db00 0ef1 78d0 9fe5 1100 02f1 70d0 9fe5  ....x.......p...
```

**4. Let the disassembler read the same place.**

```sh
$B/llvm-objdump -d --start-address=0x8000 --stop-address=0x8010 $E
```

```text
...
00008000 <_start>:
    8000: f10e00db     	cpsid	if, #0x1b
    8004: e59fd078     	ldr	sp, [pc, #0x78]         @ 0x8084 <_start+0x84>
    8008: f1020011     	cps	#0x11
    800c: e59fd070     	ldr	sp, [pc, #0x70]         @ 0x8084 <_start+0x84>
```

Compare with [`start.s`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/start.s#L10-L38).

**5. Find the exception vectors.**

```sh
$B/llvm-objdump -d --no-show-raw-insn --start-address=0x80c0 --stop-address=0x80e0 $E
```

```text
...
000080c0 <__vectors>:
    80c0:      	b	0x80c0 <__vectors>      @ imm = #-0x8
    80c4:      	b	0x80e0 <undefined_entry> @ imm = #0x14
    80c8:      	b	0x80f4 <svc_entry>      @ imm = #0x24
    80cc:      	b	0x8108 <prefetch_abort_entry> @ imm = #0x34
    80d0:      	b	0x811c <data_abort_entry> @ imm = #0x44
    80d4:      	b	0x80d4 <__vectors+0x14> @ imm = #-0x8
    80d8:      	b	0x8144 <irq_entry>      @ imm = #0x64
    80dc:      	b	0x8130 <fiq_entry>      @ imm = #0x4c
```

**6. Compare the sections with the size of the file.**

```sh
$B/llvm-size -A -d $E
```

```text
...
section               size      addr
.text              1003448     32768
.rodata             328760   1036288
.ARM.exidx              16   1365048
.data                   20   1368064
.bss                916540   1376256
.stacks             126976   2293760
...
```

The image goes from the start of `.text` to the end of `.data`: 1368064 + 20 - 32768 = 1335316 bytes. That is the size from step 1.

**7. Find the largest things in the program.**

```sh
$B/llvm-nm -S --size-sort -C $E | tail -3
```

```text
0004e3c8 0000d09c t vts_kernel::mainloop::run
00150010 00018148 b vts_kernel::net::PACKETS
0016d2c4 000a8004 b vts_kernel::mainloop::SHADOW
```

**8. Build again from nothing, and compare the checksums.** `cargo clean` removes everything that was built, about 900 MB here.

```sh
cargo clean
scripts/build-kernel.sh
```

```text
...
target/kernel.img: 1335316 bytes, sha256 61a78030b057820cafb7642e579573a6a6233e8c2fbf6ec4e3f38f6eefd31bae
```

**9. Change one byte of somebody else's code.** Add a space to the end of a library in `vendor/`, and ask two judges:

```sh
printf ' ' >> vendor/bitflags-2.13.2/src/lib.rs
cargo kernel
make vendor-check
```

`cargo kernel` builds without a word. The other one complains:

```text
...
supply-chain/audits.toml: 1 problem(s)
  bitflags 2.13.2: vendor/ is not what was audited (files = "f3763713dd030fb558b835a9ea2ea9b581d0b94a8b75544a512c9ee6d69c9ef5")
```

Now something that forces Cargo to look at the library again, a check for your Mac:

```sh
CARGO_TARGET_DIR=../work/fresh cargo check --locked -p vts-alacritty
```

```text
error: the listed checksum of `.../vendor/bitflags-2.13.2/src/lib.rs` has changed:
expected: f8d141a1ba6b1996b33eb34669786ef389d4d5226edad46cec22a561588c324b
actual:   f861115d25b26df43d7b5ebc2f810a15e5fa73c8e0832f7cba638008d970a2be
...
```

Take the change back:

```sh
git restore vendor
```

## What to notice

- The bytes `db 00 0e f1` in the file are the number `f10e00db` for the processor. The smallest part comes first: [little-endian](../03-the-machine.md).
- 32768 is `0x8000`, the address to which the firmware loads the image. Nothing in the file says so. Both sides have to agree.
- `.bss` and `.stacks` have a size but take no space in the file. The kernel clears them itself.
- `SHADOW`, the renderer's memory of what it has drawn, is the largest single thing, with more than half a megabyte. [Lab 10](10-cells-pixels-letters.md) looks into it while the kernel runs.

- Cargo compares checksums only when it compiles a library. The library had been compiled before, so Cargo did not look. [Chapter 26](../26-build-and-release.md#the-code-of-others) explains why the project has a check of its own.

## If it fails

- **A different checksum:** compare `git status`, `rustc -V` and the version of clang. A changed file is the usual reason.
- **`<unknown>` in the disassembly:** the tool does not know that this processor has a floating point unit. Add `--mattr=+vfp2`.

## Clean up

`git restore .`, and delete `../work/fresh`. Keep `B` and `E` for the next labs. In a new terminal window you have to set them again.

Next: [lab 3](03-the-compiler-says-no.md) makes mistakes on purpose.
