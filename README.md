# VTS1176

A bare-metal terminal appliance for the Raspberry Pi 1 Model B. Power it on and
it boots straight into a terminal, with no operating system underneath: think
DEC VT220, rebuilt for 2026, with kitty-compatible features as the long-term goal.

The name: **VT** for the DEC video terminals, **S** for Solianyk, and **1176**
for the ARM1176JZF-S core inside the BCM2835.

> **Status:** early. `kernel.img` boots on a real Pi 1 Model B, sets up the
> HDMI framebuffer, reads the display's EDID and runs a display test with the
> built-in Terminus font, including software screen rotation. On the Pi there
> is no keyboard, network or terminal yet. A macOS desktop harness runs a local
> shell in a window with the same keyboard code; its screen is still a minimal
> placeholder until the terminal core is chosen. See the
> [project brief](docs/brief.md).

## What it is

- Boots from the SD card into the terminal: online if the network answers, an
  offline setup menu if not.
- Connects to a remote host over SSH through the Pi's built-in Ethernet. There is
  no local shell.
- Written mainly in Rust (`#![no_std]`, target `armv6-none-eabihf`), partly as an
  experiment in how viable Rust is for a no-OS application on real hardware.
- Keyboard layouts and UI in English, Ukrainian and Polish from the first
  release; UTF-8 throughout.

## Hardware

- Raspberry Pi 1 Model B (rev 1, BCM2835, 256 MB). No other Pi models are targeted.
- HDMI display (developed against a 2048x1536 iPad panel with a driver board).
- USB keyboard.
- Ethernet to the network with a DHCP server and an SSH host.
- Optional: 3.3 V USB-serial cable on GPIO 14/15 for boot logs.

## MVP

Cold boot lands in an SSH session on the host from `terminal.toml`, typed on a
USB keyboard and shown on the screen: VT100/xterm core with 256 colours, Terminus
bitmap font, US / UK / Ukrainian / Polish layouts, DHCP, Ed25519 key auth with
host-key pinning, and a setup menu. Later milestones are in the
[brief](docs/brief.md#mvp-scope-and-later-milestones).

## Repository layout

```
crates/vts-core/     terminal core (no_std): Display, Keyboard, Transport traits, font packing,
                     key encoding and autorepeat
crates/vts-desktop/  macOS test harness: minifb window + local shell on a PTY
crates/vts-kernel/   bare-metal kernel.img for the Pi: startup, UART, mailbox, framebuffer
assets/fonts/        bundled Terminus BDF files with their licence
boot/config.txt      config.txt for the SD card boot partition
scripts/             build and QEMU helpers
docs/                project brief and ideas
third_party/         vendored C code (FreeBSD ports etc.) with upstream hash + license (later)
vendor/              vendored Rust crates (cargo vendor) (later)
```

## Building

Requires rustup (the pinned nightly in `rust-toolchain.toml` is installed on
first use) and QEMU for the emulator. The desktop harness also needs the Xcode
Command Line Tools: `minifb` compiles a few Objective-C files.

```sh
cargo build                    # core and desktop harness (host)
cargo test
cargo run -p vts-desktop       # harness: your $SHELL in a window (macOS)
cargo run -p vts-desktop -- --font 8x16 --cols 80 --rows 24 --scale 1
scripts/build-kernel.sh        # -> target/kernel.img
scripts/run-qemu.sh            # boot it in QEMU raspi1ap; quit with Ctrl-A X
```

On a real Pi 1, copy `target/kernel.img` and `boot/config.txt` to the FAT boot
partition next to the Raspberry Pi firmware (`bootcode.bin`, `start.elf`,
`fixup.dat`). The serial console is on GPIO 14/15 at 115200 8N1.

## Contributing

The project rules (licensing, supply-chain policy, robustness rules) are in
[CLAUDE.md](CLAUDE.md). In short: permissive licences only, no GPL code, and
kitty behaviour is implemented from its public protocol documentation, never
from its source.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.

The bundled Terminus font is licensed under the SIL Open Font License 1.1; its
licence file sits next to the font.
