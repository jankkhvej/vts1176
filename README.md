# VTS1176

A bare-metal terminal appliance for the Raspberry Pi 1 Model B. Power it on and
it boots straight into a terminal, with no operating system underneath: think
DEC VT220, rebuilt for 2026, with kitty-compatible features as the long-term goal.

The name: **VT** for the DEC video terminals, **S** for Solianyk, and **1176**
for the ARM1176JZF-S core inside the BCM2835.

> **Status:** early, but usable. The
> [newest release](https://github.com/jankkhvej/vts1176/releases/latest) has a
> ready image for an SD card. On a real Pi 1 Model B it logs in to one host over SSH, with a
> password or with an Ed25519 key made in its setup menu. USB keyboards and mice, the Ethernet
> port with IPv4 and IPv6, and the SD card with the settings and the keys of known hosts work.
> Tested on one board with one display so far. To try it, see [Install](#install); for the
> plans and the reasons behind them, the [project brief](docs/brief.md).

## What it is

- Boots from the SD card into the terminal: online if the network answers, an
  offline setup menu if not.
- Connects to a remote host over SSH through the Pi's built-in Ethernet. There is
  no local shell.
- Written mainly in Rust (`#![no_std]`, target `armv6-none-eabihf`), partly as an
  experiment in how viable Rust is for a no-OS application on real hardware.
- Keyboard layouts and UI in English, Ukrainian and Polish from the first
  release; UTF-8 throughout.

## Install

You need a Raspberry Pi 1 Model B with its power supply, an SD card of 512 MB or more, an
HDMI display, a USB keyboard, a network cable, and a host with an SSH server. The terminal
knows chacha20-poly1305, curve25519 and Ed25519 host keys only, which every current OpenSSH
offers.

1. Download `vts1176-VERSION.img.xz` from the
   [releases](https://github.com/jankkhvej/vts1176/releases).
2. Write it to the card. **Everything on the card is lost.** With
   [Raspberry Pi Imager](https://www.raspberrypi.com/software/): choose "Use custom" at the end
   of the list of operating systems, then the file, then the card. It takes the `.xz` file as it
   is. Imager's customisation does not apply here. Or on the command line, where `/dev/DISK` is
   the whole card and not a partition (`diskutil list` on macOS, `lsblk` on Linux; the wrong disk
   is erased just as well):

   ```sh
   xz -dc vts1176-VERSION.img.xz | sudo dd of=/dev/DISK bs=1048576
   ```

3. Put the card into the Pi, connect everything and switch it on. The terminal checks its parts
   and opens the setup menu, because no host is set.
4. Choose with the arrow keys, Enter types a value. Set the host's name or address and the user,
   and the language and the keyboard layouts if you like. "Save and close" connects.
5. Compare the fingerprint of the host's key, accept it with Y and type the password. For a login
   without one, make an SSH key in the menu (Print Screen) during the session. On its page, 2 types
   the command that adds the key to `~/.ssh/authorized_keys` on the host, and 1 types the key alone,
   for an editor. Look where the text has gone, then press Enter yourself.

To update a card, replace `kernel.img` on it with the one from the new release. Settings and keys
stay. The [changelog](CHANGELOG.md) says what is different.

To check what was downloaded, get `SHA256SUMS` of the same release and run this next to the files:

```sh
shasum -a 256 --ignore-missing -c SHA256SUMS
```

This finds a broken download, but not a forged release, because the sums come from the same place.
Against that, build `kernel.img` from the source of the release (see [Building](#building)) and
compare: with the pinned tools, the same source gives the same file.

If the picture is turned or too small, change rotation, font or display mode in the menu. If there
is no picture at all, the boot log on the serial console helps (see [Building](#building)).

Limits of this version: one host, characters of Latin, Greek and Cyrillic only. The settings and the SSH key are on the card, so whoever has the card has them; give the key
a passphrase.

Select text by dragging with the left mouse button, a word with a double click and a line with a
triple click. It is copied when you let go. The middle button and Shift+Insert paste it. If the text has line ends
and the program on the host would take them for Enter, the terminal asks first: Y pastes. Programs on
the host can fill the clipboard, too, with OSC 52, as tmux and Neovim do, but cannot read it.

Without a mouse, Ctrl+Shift+Space opens copy mode: the arrows, Page Up and Page Down move the cursor,
also into the text that has scrolled away, Space begins a selection, Enter copies it and Escape
leaves. Shift+Page Up and the wheel only look back; the next key you type goes back to the end.

Programs such as tmux, Vim and htop can use the mouse. In others that fill the screen, `less` for
example, the wheel sends cursor keys. With Shift held the mouse belongs to the terminal.

The window title that a program sets is shown at the top of the setup menu, because all rows of the
screen are the host's.

Programs can use direct colours (the screen shows them with 16 bits per pixel). `TERM` is
`xterm-256color` and does not say so; the terminal sends `COLORTERM=truecolor` for that. Current
Debian and Ubuntu servers take it. On other hosts add `AcceptEnv COLORTERM` to
`/etc/ssh/sshd_config`, or put `export COLORTERM=truecolor` into the shell's profile there.

## Hardware

- Raspberry Pi 1 Model B (rev 1, BCM2835, 256 MB). No other Pi models are targeted.
- HDMI display (developed against a 2048x1536 iPad panel with a driver board).
- USB keyboard; a USB mouse if you like.
- Ethernet to the network with a DHCP server and an SSH host.
- Optional: 3.3 V USB-serial cable on GPIO 14/15 for boot logs.

## MVP

Done, and released as v0.1.0. Cold boot lands in an SSH session on the host from `terminal.toml`, typed on a
USB keyboard and shown on the screen: VT100/xterm core with 256 colours, Terminus
bitmap font, US / UK / Ukrainian / Polish layouts, DHCP, Ed25519 key auth with
host-key pinning, and a setup menu. Later milestones are in the
[brief](docs/brief.md#mvp-scope-and-later-milestones).

## Repository layout

```
crates/vts-board/    Pi hardware logic tested on the Mac: page tables, fault and interrupt
                     decoding, timer arithmetic, timer queue, the display's EDID
crates/vts-core/     terminal core (no_std): Display, Keyboard, Transport, Screen traits,
                     font packing, key encoding and autorepeat, xterm palette, terminal.toml
crates/vts-usb/      USB host core (no_std): DWC2 register values, control transfers, hubs,
                     enumeration, HID boot keyboard, LAN9512 and CDC-ECM Ethernet;
                     tested against a simulated bus
crates/vts-crypto/   SSH's cryptography (no_std): safe interface to HACL* (C, third_party/),
                     and bcrypt_pbkdf for the passphrase of a key file
crates/vts-crypto-check/ tests only: the same against OpenBSD's and LibreSSL's code
crates/vts-term/     terminal state behind Screen (no_std): the alacritty fork driven by vte
crates/vts-alacritty/ no_std fork of alacritty_terminal 0.26 grid and term (Apache-2.0)
crates/vts-vte/      fork of the vte 0.15 escape sequence parser (Apache-2.0 OR MIT)
crates/vts-xarxa/    cut-down fork of the xarxa 0.15 TCP/IP stack (0BSD)
crates/vts-sd/        SD card driver (no_std): start-up, reads and writes, tested against a
                     simulated card
crates/vts-fat/      FAT32 with long names (no_std): reads files, saves small ones safely; tested
                     with power cuts, damaged volumes and cards made by macOS
crates/vts-files/    reads and saves files in small steps while the main loop runs (no_std)
crates/vts-session/  an SSH session as the user sees it (no_std): questions, messages, typing,
                     known hosts, the seed file for random numbers
crates/vts-setup/    the setup menu (no_std); runs in any terminal, too
crates/vts-sunset/   SSH client: cut-down fork of sunset (0BSD)
crates/vts-desktop/  macOS test harness: minifb window + local shell on a PTY
crates/vts-tools/    for the developer's computer, never in the kernel: starts it in QEMU, makes SD
                     cards with macOS's tools and the files of a release
crates/vts-kernel/   bare-metal kernel.img for the Pi. The hardware: startup, MMU and caches,
                     interrupts, timer, watchdog, UART, mailbox, framebuffer, USB, SD card,
                     random numbers. The main loop, which gives each frame's time to keyboard,
                     screen, network, SSH session, setup menu and files. The boot log, reports
                     of faults and panics, and tests to run on the board or in QEMU
assets/fonts/        bundled Terminus BDF files, some symbols of GNU Unifont, both with
                     their licences, and our own symbols
boot/                config.txt for the SD card boot partition, example of terminal.toml
Makefile             all checks: `make quick`, `make check`, `make release-check`
scripts/             build and QEMU helpers
docs/                project brief, ideas and spike results
docs/handbook/       the whole terminal explained, for newcomers to Rust and hardware
third_party/         vendored C code and test vectors with upstream commit, licence and checksums
vendor/              vendored Rust crates (`make vendor`); crates no build of ours uses are stubs
CHANGELOG.md         what changed in each version
cargo-tree.txt       dependency tree per platform, regenerated by `make tree`
supply-chain/        audits.toml: what was read of each compiled crate
```

## Building

Requires rustup (the pinned nightly in `rust-toolchain.toml` is installed on
first use) and QEMU for the emulator. Builds are offline: every crate comes
from `vendor/`. The C code of the cryptography needs clang 23.1.8 exactly,
because its machine code was checked for that version (`brew install llvm`, or
set `VTS_CLANG` to its path). The desktop harness also needs the Xcode
Command Line Tools: `minifb` compiles a few Objective-C files.

```sh
make quick                     # while working: formatting, Clippy, links in comments, tests
make check                     # before a merge: also the kernel in QEMU
make release-check             # before a release: also the kernel of a release, Miri, slow tests
                               # and dependencies (needs network)
make miri                      # unsafe code of the forks in Miri, which notices wrong use of memory
cargo build                    # core and desktop harness (host)
cargo test
cargo run -p vts-desktop       # harness: your $SHELL in a window (macOS)
cargo run -p vts-desktop -- --font 8x16 --cols 80 --rows 24 --scale 1
cargo run -p vts-desktop -- --rotate 270     # picture as the Pi sends it to a turned panel
cargo run -p vts-desktop -- --layouts pl,ua,us --option-is-cmd   # keyboard layouts: Option+Space switches
cargo run -p vts-desktop -- --script crates/vts-desktop/scripts/vttest-1-2.vts --out /tmp/vttest
                               # headless: vttest menus 1-2, snapshots as text + PNG
cargo run -p vts-desktop -- --script crates/vts-desktop/scripts/layouts.vts --out /tmp/layouts --cols 40 --rows 8
scripts/build-kernel.sh        # -> target/kernel.img
make vendor                    # after a dependency change: re-vendor (needs network)
make tree                      # write cargo-tree.txt after a change between our own crates (offline)
make vendor-check              # audits complete, third_party/ and cargo-tree.txt as they should be (offline)
make advisories                # dependencies and forks against today's RustSec advisories (needs network)
scripts/run-qemu.sh            # boot it in QEMU raspi1ap (--cmdline "..."); quit with Ctrl-A X
make qemu                      # the kernel in QEMU: boot checks (MMU, timer interrupt), one boot
                               # per deliberate fault, checking each report, the watchdog reset
                               # note, USB, network, SD card, setup menu, and SSH with this
                               # computer's /usr/sbin/sshd
make coverage                  # which code the tests on this computer never run
make qemu TESTS="hang sd-files"  # only some of them; `cargo run -p vts-tools -- test --list` has the names
make qemu-release              # the kernel of a release, which has no tests of its own, in QEMU
make release FIRMWARE=DIR      # the files of a release: SD card image, kernel.img, licences
cargo run -p vts-tools -- board --address 192.168.2.1 --key test.key --out result.json
                               # an SSH host that examines the terminal on a real board; without
                               # a command vts-tools explains this and the others
```

`make release` makes the files of a release, with the Raspberry Pi firmware from the directory
`FIRMWARE` (the tool says which release) and with `xz` (`brew install xz`). For the same source and
firmware the image is the same, byte for byte.

On a real Pi 1, copy `target/kernel.img` and `boot/config.txt` to the FAT boot
partition next to the Raspberry Pi firmware (`bootcode.bin`, `start.elf`,
`fixup.dat`). The serial console is on GPIO 14/15 at 115200 8N1.

After power-on the terminal checks its parts and ends with "VTS1176 OK", or with a line for
each problem, such as a missing keyboard or network cable.

Print Screen (F13 on Apple keyboards) or Ctrl+Shift+F3 opens the setup menu at any time:
host and user, language, keyboard layouts, font, rotation, colours, and a fixed network
address. It saves them to `terminal.toml` on the same partition. The file can be written by
hand as well: start from [boot/terminal.example.toml](boot/terminal.example.toml). Mistakes
in it are reported on the screen. The terminal shows the fingerprint of the host's key, keeps the key in
`known_hosts` (OpenSSH's format) once you accept it (the setup menu can forget it again), and logs in with the key in `id_ed25519` (OpenSSH's format, encrypted with
`chacha20-poly1305@openssh.com` or not at all) or asks for the password. When a session
has ended, Enter connects again. The setup menu also makes such an SSH key, shows the line
for the host and can type it into the session. The menu opens by itself when there is no host, no network,
or no answer.

After ten minutes without a key press or output from the host the screen goes off (`screen_off` in
`terminal.toml`, also in the menu). Any key turns it on again and is not sent.

The menu can also change the display mode: automatic (what the screen asks for), 1536x2048
at 30 Hz or 768x1024 at 60 Hz. It changes the display lines in `config.txt` and restarts the
terminal. If the screen stays black after that, put the SD card into a computer and replace
`config.txt` with `config.txt.bak`, the file as it was before.

`vts.run=demo` in `cmdline.txt` runs a demo in place of a host.

## Contributing

New to Rust, to hardware or to this code? The [handbook](docs/handbook/README.md) explains the
whole terminal from the ground up, with labs that need no board. It describes release v0.1.2 and
lists what is different since then.

The project rules (licensing, supply-chain policy, robustness rules) are in
[CLAUDE.md](CLAUDE.md). In short: permissive licences only, no GPL code, and
kitty behaviour is implemented from its public protocol documentation, never
from its source.

## Security

Please report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.

The bundled Terminus font and the characters taken from GNU Unifont are licensed
under the SIL Open Font License 1.1; the licence files sit next to them.

`crates/vts-alacritty` is a modified copy of the grid and term modules of
[alacritty_terminal](https://github.com/alacritty/alacritty) 0.26.0 and stays
under the Apache License 2.0 only (its own `LICENSE-APACHE`); each modified file
says so at its top.

`crates/vts-vte` is a modified copy of [vte](https://github.com/alacritty/vte)
0.15.0 and stays under its own licence, Apache License 2.0 or MIT
(`LICENSE-APACHE`, `LICENSE-MIT`); each modified file says so at its top.

`crates/vts-xarxa` is a cut-down copy of
[xarxa](https://github.com/embassy-rs/xarxa) 0.15.0 and its `xarxa-driver` 0.2.0
and stays under its own licence, 0BSD (`LICENSE-0BSD.txt`); its `README.md`
lists the changes.

`crates/vts-sunset` is a cut-down copy of [sunset](https://github.com/mkj/sunset),
(c) 2022-2024 Matt Johnston and contributors, and stays under its own licence,
0BSD (`LICENSE-0BSD.txt`); its `README.md` lists the changes.

`crates/vts-board/src/wdog.rs` and `rng.rs` hold register values of the watchdog
and the random number generator ported from
[FreeBSD](https://www.freebsd.org/)'s `bcm2835_wdog.c` and `bcm2835_rng.c` and keep
their BSD 2-Clause licence and copyright notices; `crates/vts-usb/src/dwc2.rs` does the same
for the USB controller's register layout from `dwc_otgreg.h`. FreeBSD is the main reference for this
project's Raspberry Pi hardware code.
