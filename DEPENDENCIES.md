# Dependencies

Every third-party dependency of VTS1176: Rust crates (including transitive
ones), C code in `third_party/` and code ported from other projects. A row is
added in the same change that adds the dependency, after maintainer sign-off.

Licence policy and review rules: [CLAUDE.md](CLAUDE.md) and
[docs/brief.md](docs/brief.md#licensing-and-dependency-policy).

| Name | Version / commit | Licence | Kind | Used by | Upstream | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| Terminus Font (BDF: `ter-u16n`, `ter-u16b`, `ter-u32n`, `ter-u32b`) | 4.49.1 (tarball sha256 `d961c1b7…ef79`) | OFL-1.1 (Reserved Font Name "Terminus Font") | font | `vts-kernel` (packed at build time, embedded) | <https://terminus-font.sourceforge.net/> | Unmodified BDF + `OFL.TXT` in `assets/fonts/terminus/`; the converted form is not called "Terminus Font" |
| `minifb` | 0.29.1 | MIT OR Apache-2.0 | crate (dev harness only) | `vts-desktop` | <https://github.com/emoon/rust_minifb> | `default-features = false`. Has a `build.rs`: compiles three Objective-C files with `cc` and links Metal/MetalKit; read and allowed in `deny.toml` |
| `raw-window-handle` | 0.6.2 | MIT OR Apache-2.0 OR Zlib | crate (via `minifb`) | `vts-desktop` | <https://github.com/rust-windowing/raw-window-handle> | |
| `web-time` | 1.1.0 | MIT OR Apache-2.0 | crate (via `minifb`) | `vts-desktop` | <https://github.com/daxpedda/web-time> | |
| `cc` | 1.14.0 | MIT OR Apache-2.0 | crate (build, via `minifb`) | `minifb` build script | <https://github.com/rust-lang/cc-rs> | Pinned in `Cargo.lock` one release behind the newest: 1.15.0 was one day old when `cc` was added |
| `find-msvc-tools` | 0.1.18 | MIT OR Apache-2.0 | crate (build, via `cc`) | `minifb` build script | <https://github.com/rust-lang/cc-rs> | |
| `shlex` | 2.0.1 | MIT OR Apache-2.0 | crate (build, via `cc`) | `minifb` build script | <https://github.com/comex/rust-shlex> | |
| `rlsf` | 0.2.3 | MIT OR Apache-2.0 | crate | `vts-kernel` (the heap) | <https://github.com/yvt/rlsf> | TLSF allocator: constant-time calls, merges free blocks. Read in full (what is compiled for the Pi). The crate package has no licence files; their texts are in `licenses/rlsf/` |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 | crate (via `rlsf`) | `vts-kernel` | <https://github.com/rust-lang/cfg-if> | |
| `const-default` | 1.0.0 | MIT | crate (via `rlsf`) | `vts-kernel` | <https://github.com/AerialX/const-default.rs> | Default features off |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 | crate (proc-macro, via `rlsf`) | `rlsf` at build time | <https://github.com/dtolnay/rustversion> | Has a `build.rs` (runs `rustc --version`); read and allowed in `deny.toml` |
| `alacritty_terminal` (fork: `crates/vts-alacritty`) | 0.26.0 (crates.io sha256 `bda17746…cf59`, git `94e7c88`) | Apache-2.0 | port | `vts-term` | <https://github.com/alacritty/alacritty> | grid, term, index, selection, vi_mode, event and the non-regex part of term/search, made no_std; each modified file says so at its top. Upstream `rustfmt.toml` kept |
| FreeBSD `sys/arm/broadcom/bcm2835/bcm2835_wdog.c` | freebsd-src `68c530a49800a21357e4c744019d4c87ba983525` | BSD-2-Clause | port | `vts-board` (`wdog.rs`) | <https://github.com/freebsd/freebsd-src> | Watchdog register offsets, password and field values only (the BCM2835 datasheet does not document them); original copyright and licence kept at the top of the file |
| FreeBSD `sys/arm/broadcom/bcm2835/bcm2835_rng.c` | freebsd-src `11df299048e2a686271a6442acf7b8b5c8602fff` | BSD-2-Clause | port | `vts-board` (`rng.rs`) | <https://github.com/freebsd/freebsd-src> | Register offsets, bits and start-up order of the hardware random number generator (the BCM2835 datasheet does not document it); original copyright and licence kept at the top of the file |
| FreeBSD `sys/dev/usb/controller/dwc_otgreg.h` | freebsd-src `566fc6d9420bb7dea6ff3f06e54721241bbabc46` | BSD-2-Clause | port | `vts-usb` (`dwc2.rs`) | <https://github.com/freebsd/freebsd-src> | Register offsets and bits of the DWC2 USB controller (the Synopsys documents are not public); original copyright and licence kept at the top of the file. `dwc_otg.c` of the same commit was read as reference for split transactions |
| FreeBSD `sys/dev/usb/net/if_smsc.c` | freebsd-src `11df299048e2a686271a6442acf7b8b5c8602fff` | BSD-2-Clause | reference | `vts-usb` (`lan95xx.rs`) | <https://github.com/freebsd/freebsd-src> | Compared for the order of the LAN9512 bring-up and for the bit order of the multicast hash; the driver is written from Microchip's data sheets, no code or register definitions copied |
| FreeBSD `sys/arm/broadcom/bcm2835/bcm2835_sdhci.c`, `sys/dev/sdhci/sdhci.c` and `sdhci.h`, `sys/dev/mmc/mmc.c` and `mmcreg.h` | freebsd-src `b34f77428bbacf6331a032ebffa7aa386ab557b7` | BSD-2-Clause | reference | `vts-sd` | <https://github.com/freebsd/freebsd-src> | Read for the order of an SD card's start-up, the meaning of commands and answers, and what the BCM2835 datasheet leaves out about the controller; the driver is written from the datasheet's register descriptions, no code copied |
| Plan 9 `sys/src/9/bcm/usbdwc.c` | plan9foundation/plan9 `ed1a9c21e3297d7497a48053d33683375c75fbb4` | MIT | reference | `vts-usb`, `vts-kernel` (`usb.rs`) | <https://github.com/plan9foundation/plan9> | Read for the controller's set-up order, FIFO sizes and buffer DMA; no code copied |
| xkeyboard-config (`symbols/us`, `latin`, `gb`, `pl`, `ua`) | master as of 2026-12-19 | HPND / MIT-style (COPYING) | reference data | `vts-core` (`layout.rs`) | <https://gitlab.freedesktop.org/xkeyboard-config/xkeyboard-config> | Key-to-character facts of the US, UK, Polish and Ukrainian ("unicode") layouts, written out as our own tables; no files copied |
| `vte` (fork: `crates/vts-vte`) | 0.15.0 (crates.io sha256 `a5924018…3dbd`, git `3b3da71c`) | Apache-2.0 OR MIT | port | `vts-alacritty` | <https://github.com/alacritty/vte> | `src/` copied whole; library still named `vte`; built with `default-features = false`, feature `ansi`. Changes marked inline: legacy `#` colours over 4 digits per component rejected (a shift overflowed), sync-update buffer allocated on demand. Upstream `rustfmt.toml` kept, with `wrap_comments` off |
| `arrayvec` | 0.7.9 | MIT OR Apache-2.0 | crate (via the `vte` fork) | `vts-term` (in `vts-kernel` and `vts-desktop`) | <https://github.com/bluss/arrayvec> | |
| `memchr` | 2.8.4 | Unlicense OR MIT | crate (via the `vte` fork) | `vts-term` (in `vts-kernel` and `vts-desktop`) | <https://github.com/BurntSushi/memchr> | |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 | crate (via the `vte` fork, `vts-alacritty`) | `vts-term` (in `vts-kernel` and `vts-desktop`) | <https://github.com/bitflags/bitflags> | |
| `cursor-icon` | 1.2.0 | MIT OR Apache-2.0 OR Zlib | crate (via the `vte` fork) | `vts-term` (in `vts-kernel` and `vts-desktop`) | <https://github.com/rust-windowing/cursor-icon> | |
| `log` | 0.4.35 | MIT OR Apache-2.0 | crate (via the `vte` fork, `vts-alacritty`) | `vts-term` (in `vts-kernel` and `vts-desktop`) | <https://github.com/rust-lang/log> | |
| `unicode-width` | 0.2.3 | MIT OR Apache-2.0 | crate (via `vts-alacritty`) | `vts-term` (in `vts-kernel` and `vts-desktop`) | <https://github.com/unicode-rs/unicode-width> | |
| `base64` | 0.22.1 | MIT OR Apache-2.0 | crate | `vts-session` (in `vts-kernel`); via `vts-alacritty` `vts-term` (in `vts-kernel` and `vts-desktop`) | <https://github.com/marshallpierce/rust-base64> | OSC 52 clipboard payloads, fingerprints of host keys; `default-features = false`, feature `alloc` |
| `xarxa` (fork: `crates/vts-xarxa`) | 0.15.0 (crates.io sha256 `96c832cb…626a`, git `aded8b73`) | 0BSD | port | `vts-kernel` | <https://github.com/embassy-rs/xarxa> | TCP/IP stack, cut down to what is used; library still named `xarxa`; no dependencies but `bitflags`, and `log` for debugging; changes in its `README.md` |
| `xarxa-driver` (fork: `crates/vts-xarxa/src/driver`) | 0.2.0 (crates.io sha256 `62f8d764…9a15`, git `76da8852`) | 0BSD | port | `vts-kernel` | <https://github.com/embassy-rs/xarxa> | the driver interface of `xarxa`, as a module of the fork |
| `sunset` (fork: `crates/vts-sunset`) | main after 0.6.0 (git `5f433a7a`) | 0BSD | port | `vts-session` (in `vts-kernel`) | <https://github.com/mkj/sunset> | SSH, cut down to the client and largely rewritten; library still named `sunset`; no dependencies but `vts-crypto`; changes in its `README.md` |
| HACL\* (`third_party/hacl-star`) | hacl-star `f557259007db9933442dde10aa995c1b00bd3446` | MIT | c | `vts-crypto` (in `vts-kernel`) | <https://github.com/hacl-star/hacl-star> | X25519, Ed25519, ChaCha20, Poly1305 and SHA-2 as C generated from a proof (`dist/portable-gcc-compatible`, `dist/karamel`); unmodified. Read in full, except that the tables of curve points were recomputed instead. Compiled by our build script with clang 23.1.8 only |
| OpenBSD and LibreSSL crypto (`third_party/openbsd-crypto`) | openbsd/src `03349ccb03a73e3d069ef32a73e32c90814a4907` | ISC, BSD-3-Clause, public domain | c (tests only) | `vts-crypto-check` | <https://github.com/openbsd/src> | A second implementation to compare HACL\* with; never in the kernel. Unmodified |
| Wycheproof test vectors (`third_party/wycheproof`) | wycheproof `cb2308fa39a7451e03405ef4796d62dc9924d82d` | Apache-2.0 | test data | tests of `vts-crypto` | <https://github.com/C2SP/wycheproof> | X25519, Ed25519 and ChaCha20-Poly1305; three JSON files, unmodified |
| clang (Homebrew `llvm`) | 23.1.8 | Apache-2.0 WITH LLVM-exception | toolchain | build script of `vts-crypto` | <https://github.com/llvm/llvm-project> | Compiles the C code, as the Rust toolchain has no C compiler. Not in the repository; the build refuses any other version |

Kind: `crate` (Rust, vendored), `c` (C code in `third_party/`), `port`
(code ported into our source, original header kept), `font`, `toolchain`.

The Rust toolchain itself is pinned in `rust-toolchain.toml`.
