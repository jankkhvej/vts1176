# VTS1176: rules for working in this repository

Bare-metal (no OS) terminal appliance for the Raspberry Pi 1 Model B (BCM2835,
ARM1176JZF-S, 256 MB). Rust, `#![no_std]` + `alloc`, target `armv6-none-eabihf`
(Tier 3, pinned nightly, `-Zbuild-std=core,alloc`). Read `docs/brief.md` before
starting any work: it is the source of truth for scope, architecture and
decisions. When a decision changes, update the brief in the same change.

This file is public. Keep it that way: no host names, keys, personal data or
private notes in the repo, commits, PRs or issues.

## Licensing

The project is MIT OR Apache-2.0.

- Allowed without asking: MIT, Apache-2.0, BSD-2/3-Clause, 0BSD, ISC, Zlib, CC0,
  public domain. SIL OFL 1.1 only for bundled font files. FreeBSD code under
  BSD-4-Clause (e.g. `msdosfs`) is allowed; credit it in the README and
  `DEPENDENCIES.md`.
- Ask the maintainer first: weak copyleft (MPL-2.0, LGPL, any version).
- Never: GPL or AGPL in any version, including "GPL-compatible" dual licences
  where the permissive side is not available.
- kitty is GPLv3: implement its behaviour from the public protocol documentation
  only (sw.kovidgoyal.net/kitty). Never read, copy, port or paraphrase kitty
  source. The same clean-room rule applies to Linux drivers (e.g. `smsc95xx`),
  U-Boot, Circle and USPi.
- Hardware behaviour comes from datasheets and specs: BCM2835 ARM Peripherals,
  Synopsys DWC2 notes, Microchip LAN9512 datasheet, USB 2.0 and HID specs, DEC
  VT220 manuals, ECMA-48, xterm ctlseqs. Write drivers from these first.
  FreeBSD BCM2835/USB drivers (BSD-2) are the main code donor and reference;
  port them through a thin shim. Embedded Xinu is not used (its USB and LAN9512
  code says it was written from the Linux drivers).
- Code copied or ported from elsewhere keeps its original licence header and
  copyright, and is recorded in `DEPENDENCIES.md` with upstream URL, commit hash
  and licence.

## Dependencies and supply chain

- Reuse permissively licensed code where it exists; don't reinvent. But prefer
  one well-understood dependency over several, and port small pieces (a register
  map, a driver) into our own source instead of pulling a crate for them.
- Never add, update or remove a dependency (Rust crate, C library, vendored
  file, toolchain version) without the maintainer's explicit sign-off. Propose
  it with: name, version, licence, maintainers, transitive deps, `build.rs` /
  proc-macro use, and why it is needed. A dependency that is rejected is
  described publicly only as "not selected"; don't speculate on reasons.
- All crates are vendored with `make vendor` (`cargo vendor`, then crates
  that no build for our two platforms uses become stubs) and builds run
  `--offline --locked`. `Cargo.lock` is committed. `cargo-tree.txt` is checked
  in and reviewed.
- C code lives in `third_party/<name>/` with its LICENSE file and a note of the
  upstream commit hash.
- `supply-chain/audits.toml` has an entry for each compiled crate version
  (checksum, date, review level `full` / `partial` / `none`, notes); say
  honestly how much was read. `make vendor-check` enforces it, and
  crates linked into `kernel.img` must be `full`. `cargo-deny` enforces the
  licence allowlist, bans, duplicate versions and RustSec advisories.
- `make advisories` also runs daily on GitHub. After taking over a new upstream
  release into a fork, update `FORKS` in `crates/vts-tools/src/advisories.rs`.
- `build.rs` and procedural macros run on the developer's machine: allowed only
  after their code has been read and they are listed as allowed in
  `deny.toml`. Turn off derive features that are only conveniences.
- No network access at build time. No `curl | sh`, no git dependencies, no
  unpinned toolchains or CI actions (pin actions by commit hash).
- Reproducible builds: pinned nightly in `rust-toolchain.toml`, fixed flags, no
  timestamps in the image.
- Secrets never enter the repo: SSH keys are generated on the device and stay on
  the SD card. `terminal.toml` in the repo is only ever an example with
  placeholder values.

## Robustness rules (the terminal must never be starved)

The screen and keyboard always win. Ping floods, fast host output, USB hotplug or
errors, and held keys may slow only themselves.

1. No threads, no async runtime, no RTOS. One superloop with tiny interrupt
   handlers.
2. Flat memory: one identity map set at boot (RAM cached, peripherals as device
   memory, framebuffer normal non-cacheable), never changed. Code is read-only,
   everything else is execute-never, and each stack has an unmapped guard
   below it.
3. Interrupt handlers only acknowledge hardware and push a few bytes or an index
   into a fixed ring. No allocation, no unbounded loops, no waiting.
4. Nothing blocks. Every driver call is a bounded poll. Waits are timer-queue
   entries, never busy loops.
5. Every queue is bounded, has an explicit drop policy, and counts its drops on
   the status screen.
6. Every loop phase has a time budget measured with the 1 MHz system timer
   (order: keyboard, render, parser, network, SD card, USB housekeeping,
   timers + `wfi`; budgets in the brief).
7. A source that can fire without end is switched to polling until its queue
   drains (NAPI-style). None can so far, so there is no code for it; check this
   for each new source. One interrupt serves at most 16 sources, and a source
   without a handler is switched off and counted. DWC2 start-of-frame
   interrupts stay off.
8. Fixed pools for packet and USB buffers, reserved at boot. The heap holds what
   is allocated once at boot, the terminal engine with its scrollback, and what
   comes and goes: the SSH connection's buffers, text for the screen, the
   clipboard and files. Everything in it that can grow has a hard cap.
9. Autorepeat is generated locally, capped at 30/s, and collapses when the SSH
   send buffer is backed up. Never drop a fresh key press or release.
10. Failing USB devices get reset with back-off (100 ms, 1 s, 10 s) and
    their port stays disabled after five failures until they are replugged.
11. Hardware watchdog kicked once per loop; a 2 s stall reboots and the reason is
    shown on next boot.
12. Never write to the SD card while running. Only explicit setup-menu saves,
    first-use host keys, and the seed file, once, right after one of these
    saves. The menu saves the settings, an SSH key that the user makes there,
    `known_hosts` when a host's key is to be forgotten, and the firmware's
    `config.txt` when the user chooses another display mode. All are done with
    `vts_fat`'s `save`: the new contents go into free clusters, then one block
    write switches the directory entry to them. The old file stays as `.bak`
    (for example `terminal.toml.bak`), except for the seed file and the public
    key.

Keep code simple and readable. Prefer plain, obvious code over clever
abstractions; keep `unsafe` small, local and commented with its invariant.

Lints are warnings in the source and errors in `make quick`. In code that goes
into the kernel, `expect`, `panic!` and cutting strings by index need a reason
(`#[expect(..., reason = "...")]`), because a panic restarts the board; in the
kernel itself, each unsafe operation has a block and a reason of its own.
Code that reads data from outside (files, network, USB, display) turns on
`indexing_slicing` and `cast_possible_truncation`, too: use `get`, `split_at_checked`,
`first_chunk`, slice patterns or `try_from` where such data decide, and give a
reason where our own code sets the limit.
Each public item of our own crates has a comment that says what it is for
(`missing_docs`), except where names come from a datasheet or a standard.

When code may panic:

- Never because of something from outside: the host, the network, a file, a USB
  device, the display, the user. Such input ends in an error, a message, a default or
  a counted drop.
- Never because hardware is missing or fails, except when the RAM itself is faulty:
  the terminal goes on without that part and says so.
- Only for a mistake of our own, when an invariant that the code relies on is broken
  and going on could do harm. The report stays on the screen for a while, then the
  watchdog restarts the board. A sum that overflows and an index outside its slice are
  such mistakes, too.
- Where a value is enough, prefer it to a panic: a skipped frame is better than a
  restart. An `#[expect]` says why the panic cannot happen or why it is wanted.
- Memory that runs out also panics, so everything that can grow has a limit of its own.
- Tests may panic, and so may the tools for the developer's computer.

After a change to unsafe code in a fork, run `make miri`. The build scripts of
`vts-crypto` and `vts-crypto-check` compare the Rust declarations of C functions
with the C headers; a new C interface gets the same check.

## Locales and text

- UTF-8 end to end, from day one.
- Keyboard layouts in the MVP: US, UK English, Ukrainian, Polish (hotkey switch,
  chosen in setup).
- UI strings (boot screen, status line, setup menu) in English, Ukrainian and
  Polish. Every user-visible string goes through the string table, never
  hard-coded in one language.
- The SSH session sends the matching `LANG` (`en_US.UTF-8`, `en_GB.UTF-8`,
  `uk_UA.UTF-8`, `pl_PL.UTF-8`).
- MVP font: Terminus (OFL), 8x16 and 16x32, covering Latin, Latin Extended,
  Cyrillic and Greek. The build adds a small set of symbols that it lacks, from
  GNU Unifont (OFL) and our own (`assets/fonts/`).

## Changelog

`CHANGELOG.md` follows [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/),
and version numbers follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

- A change that somebody who uses the terminal can notice gets its entry under
  `## [Unreleased]` in the same pull request. So does each change that matters for
  security. Refactoring, tests, tools and small changes of the documentation get none.
- Entries are for people, not copies of commit messages: what is different for the
  user, in plain words, one entry even if it took several commits. Something that was
  broken and repaired between two releases is not mentioned.
- Only these groups, in this order, and no empty ones: `Added` (new features),
  `Changed` (existing ones), `Deprecated` (will be removed), `Removed`, `Fixed` (bugs),
  `Security` (vulnerabilities and hardening against attacks).
- What stops working after an update is always listed, and what will be removed is
  listed as `Deprecated` in a release before that, if possible.
- For a release, the entries move from `[Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD`, with
  the day on which it is published. The newest version comes first, and `[Unreleased]`
  stays at the top. Update the links at the end of the file: `[unreleased]` compares the
  new tag with `HEAD`, the new version compares its tag with the one before.
- Every version has a section. One that was withdrawn stays, marked `[YANKED]` after its
  date.
- The text of a release on GitHub is made from its section and must not say anything
  different. What else is in it: how to update, the files, the known limits.
- Mistakes in old entries may be corrected.

## Testing

- Terminal core, renderer and setup menu sit behind small traits (`Display`,
  `Keyboard`, `Transport`) and are tested first in the macOS desktop harness
  (`minifb` + local PTY) with snapshot tests and `vttest`.
- QEMU `raspi1ap` for boot, MMU/caches, framebuffer, USB keyboard and
  network frames (CDC-ECM). QEMU has no LAN9512, so that driver is tested on
  the real board.
- Real board: HDMI capture card for the screen, Ethernet to the Mac (DHCP + SSH
  server, Wireshark), 3.3 V serial console on GPIO 14/15.
