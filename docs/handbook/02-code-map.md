# 2. The crates and their borders

The repository is one program cut into 18 crates. This chapter is the map: where things are, which part may know which, and why the borders run where they do. Come back to it whenever you ask "where is the thing that does X?"

**You need:** [chapter 1](01-one-key-press.md). **Code:** [`Cargo.toml`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/Cargo.toml), [`crates/`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates).

## The question

A program for one particular board can only run on that board. So how can almost all of it be tested on a Mac?

## The idea

Think of a car engine on a test bench. The engine does not know whether it drives wheels or a measuring brake. What matters is that both fit on the same shaft.

In Rust, such a shaft is a *trait*: a named list of functions that a type promises to offer. A programmer from Go or TypeScript can think of an interface. The logic is written against the trait. On the board, the trait is fulfilled by code that touches the hardware. In a test, it is fulfilled by a simulation.

The following diagram shows the principle with the USB driver.

```mermaid
flowchart TD
  logic["USB logic<br/>in vts-usb:<br/>which device,<br/>which question,<br/>what next"]
  seam["Trait Controller:<br/>start a transfer,<br/>ask for its result"]
  real["Usb<br/>in vts-kernel:<br/>registers of<br/>the real chip"]
  sim["Bus in the tests<br/>of vts-usb:<br/>simulated devices"]
  logic -->|"calls"| seam
  seam -->|"fulfilled on the board by"| real
  seam -->|"fulfilled in a test by"| sim
```

The logic cannot tell the difference. The tests can therefore play a keyboard that lies about its size, or a hub that vanishes in the middle of an answer. No real device does that on request.

## The map

A *crate* is the unit that the Rust compiler builds: a library or a program. A group of crates that are built together is a *workspace*. The crates of this workspace fall into four groups.

### The program for the board

| Crate | What it does | Chapters |
| --- | --- | --- |
| [`vts-kernel`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-kernel) | The program itself. Start-up, memory, interrupts, all access to the hardware, and the main loop that connects everything. | [6](06-power-on.md) to [11](11-main-loop.md), and parts of most others |

### Our logic, which also runs on a Mac

| Crate | What it does | Chapters |
| --- | --- | --- |
| [`vts-board`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-board) | Arithmetic about the hardware without touching it: page tables, meaning of fault codes, timer queue, watchdog values, the description that a display sends of itself. | [7](07-memory-and-caches.md) to [11](11-main-loop.md) |
| [`vts-core`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-core) | Fonts, renderer, keyboard layouts, the mouse pointer and what the mouse tells the host, settings, texts in three languages, and the traits at the borders. | [12](12-framebuffer.md), [12b](12b-fonts.md), [14](14-renderer.md), [14b](14b-selecting-and-looking-back.md), [17](17-keyboard.md), [17b](17b-mouse.md), [24](24-settings-and-menu.md) |
| [`vts-term`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-term) | Connects the terminal engine (two of the forks below) with the renderer. Also looks back at old text and selects from it. | [13](13-escape-sequences-and-grid.md), [14b](14b-selecting-and-looking-back.md) |
| [`vts-usb`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-usb) | Everything about USB except the registers: finding devices, hubs, keyboards, mice, the Ethernet chip. | [15](15-usb.md) to [17b](17b-mouse.md) |
| [`vts-sd`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-sd) | The SD card: start-up, reading and writing blocks. | [18](18-sd-and-fat.md) |
| [`vts-fat`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-fat) | The FAT32 file system on the card, with a way of saving that survives a power cut. | [18](18-sd-and-fat.md), [18b](18b-saving-safely.md) |
| [`vts-files`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-files) | Reads and saves files in small steps while the main loop goes on. | [19](19-async-without-a-runtime.md) |
| [`vts-crypto`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-crypto) | A safe Rust surface over the cryptography, which is C code, and the random numbers. | [21](21-cryptography.md), [21b](21b-secrets-and-randomness.md) |
| [`vts-session`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-session) | An SSH session as a person sees it: questions, messages, known hosts, key files, pasted text. | [14b](14b-selecting-and-looking-back.md), [23](23-session.md), [23b](23b-passwords-and-key-files.md) |
| [`vts-setup`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-setup) | The setup menu. | [24](24-settings-and-menu.md) |

### Forks

A *fork* is a copy of somebody else's code that is changed and kept here. All four come from open-source projects, and each keeps its own licence.

| Crate | Origin | What it does | Chapters |
| --- | --- | --- | --- |
| [`vts-vte`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-vte) | `vte` | Splits the byte stream of the host into text and commands. | [13](13-escape-sequences-and-grid.md) |
| [`vts-alacritty`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-alacritty) | `alacritty_terminal` | Keeps the grid of cells, the cursor and the scrollback. | [13](13-escape-sequences-and-grid.md) |
| [`vts-xarxa`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-xarxa) | `xarxa` | The network: Ethernet, IPv4 and IPv6, DHCP, DNS, TCP. | [20](20-ethernet-to-tcp.md), [20b](20b-tcp.md) |
| [`vts-sunset`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-sunset) | `sunset` | The SSH protocol, client side only. | [22](22-ssh.md), [22b](22b-ssh-login-and-shell.md) |

Three of them keep their old library names. In the code you will therefore see `use vte::...`, `use xarxa::...` and `use sunset::...`, although the folders have the prefix `vts-`.

### Tools and tests, never on the board

| Crate | What it does | Chapters |
| --- | --- | --- |
| [`vts-desktop`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-desktop) | The terminal in a window on a Mac, with a local shell in place of SSH. | [14](14-renderer.md) |
| [`vts-tools`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-tools) | Starts the kernel in the emulator QEMU, tests it there, makes SD cards and releases, checks the dependencies. | [25](25-testing.md), [26](26-build-and-release.md) |
| [`vts-crypto-check`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/crates/vts-crypto-check) | Compares the cryptography with a second implementation. | [21](21-cryptography.md) |

Outside `crates/`, the C code of the cryptography is in `third_party/`, the fonts are in `assets/fonts/`, and `vendor/` has a copy of every external crate, so that a build needs no network.

## Who may know whom

An arrow in the next diagram means "uses". It shows the crates that end up in `kernel.img`. To keep it readable, two things are left out: `vts-kernel` directly uses every crate shown except `vts-alacritty` and `vts-vte`, and four crates (`vts-fat`, `vts-files`, `vts-session`, `vts-setup`) also use `vts-crypto`.

```mermaid
flowchart TD
  kernel["vts-kernel"]
  setup["vts-setup"]
  session["vts-session"]
  files["vts-files"]
  fat["vts-fat"]
  sd["vts-sd"]
  sunset["vts-sunset"]
  crypto["vts-crypto"]
  term["vts-term"]
  alacritty["vts-alacritty"]
  vte["vts-vte"]
  core["vts-core"]
  usb["vts-usb"]
  board["vts-board"]
  xarxa["vts-xarxa"]
  kernel --> setup
  kernel --> term
  kernel --> usb
  kernel --> board
  kernel --> xarxa
  setup --> session
  setup --> files
  session --> files
  session --> sunset
  files --> fat
  files --> sd
  sunset --> crypto
  term --> alacritty --> vte
  term --> core
  usb --> core
  setup --> core
  session --> core
  files --> core
  fat ~~~ core
  sd ~~~ core
```

The arrows that are *missing* tell you more than those that are there:

- **No arrow leads to `vts-kernel`.** No logic can reach for the hardware, because it does not know the crate that has it.
- **`vts-usb` and `vts-xarxa` do not know each other.** The USB crate delivers frames of bytes. The network crate accepts frames of bytes. Only the kernel knows that the ones become the others.
- **`vts-sunset` does not know the network.** It takes bytes and gives bytes. Who carries them is not its concern. [Chapter 22](22-ssh.md) shows how much this helps.
- **`vts-fat` does not know the SD card.** It asks for numbered blocks. In tests, the blocks come from an array in memory.
- **The renderer does not know the terminal engine.** It reads cells through a trait. `vts-term` is the adapter.

No compiler message protects such a rule by its name. But it is protected all the same: a crate can use only what its own `Cargo.toml` lists. To break the rule, somebody must add a line there, and everybody will see it in the review.

## The seams

These are the traits at the borders, and who fulfils them.

| Trait | Defined in | On the board | Elsewhere |
| --- | --- | --- | --- |
| [`Display`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L184) | `vts-core` | `FbDisplay`: writes to the framebuffer | a window or a picture file in `vts-desktop`; arrays in tests |
| [`Screen`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/screen.rs#L17) | `vts-core` | `Alacritty` in `vts-term`; `Layered` in `vts-core`, a screen with something laid over it | the same; small fake grids in tests |
| [`Layer`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layer.rs#L14) | `vts-core` | `Pointer` and `LayoutBar` in `vts-core`, `View` in `vts-term` | the same |
| [`Controller`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L153) | `vts-usb` | `Usb`: the registers of the USB controller | `Bus`: simulated devices |
| [`Regs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sd/src/lib.rs#L41) | `vts-sd` | `Emmc`: the registers of the card controller | `Card`: a simulated SD card |
| [`Blocks`, `BlocksMut`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-fat/src/lib.rs#L61) | `vts-fat` | `Disk` in `vts-files`, `BootDisk` in the kernel | disks in memory, one of which cuts the power |
| [`Driver`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-xarxa/src/driver/mod.rs) | `vts-xarxa` | `Port` in the kernel | a pretend network in tests |
| [`Keyboard`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L232), [`Transport`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L247) | `vts-core` | not used: the kernel calls `vts-usb` and `vts-session` directly | the window's keys and the local shell in `vts-desktop` |

The last row is worth a second look. A comment in the code speaks of the "SSH channel on the Pi" as one kind of `Transport`. In v0.2.0 nothing on the board implements it. When you explore a code base, search for `impl NAME for` before you believe that an interface is used.

## Where unsafe code may be

Rust code is checked by the compiler for wrong use of memory. Some things cannot be checked, for example a write to the address of a device. They need the word `unsafe`, which means "the author vouches for this". [Chapter 5](05-rust-without-a-system.md) explains it.

A crate can give up this possibility for good, with one line at its top:

[`crates/vts-usb/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs)

```rust
#![forbid(unsafe_code)]
```

From then on, any `unsafe` in this crate is a compile error, and no exception inside the crate can lift it. Nine of our own crates do this: `vts-board`, `vts-fat`, `vts-files`, `vts-sd`, `vts-session`, `vts-setup`, `vts-term`, `vts-tools` and `vts-usb`. So does the fork `vts-sunset`. `vts-core` uses the weaker word `deny`, which allows an exception with a written reason, and has exactly one.

So the USB logic, the file system, the SSH protocol and even the arithmetic of the page tables contain no unsafe code. What remains is mostly in `vts-kernel`, at the hardware. There is some in `vts-crypto`, at the border with C, and in the three other forks, which use it for speed or for buffers. Two crates that never run on the board have some too: `vts-desktop`, which calls macOS, and `vts-crypto-check`, which calls C. If memory is ever damaged, you know where to look first.

## Why it is done this way

**Why not one crate?** It would build, too. But nothing would stop the menu from writing to a device register "only this once". And a program for the board cannot be tested on a Mac, so all the logic would lose its tests.

**Why forks and not plain dependencies?** The originals expect more than is here, for example threads or an operating system, or they do more than is needed. The copies are cut down and changed. The price is that corrections of the originals do not arrive by themselves. [Chapter 26](26-build-and-release.md) shows the check that watches for security reports.

**Why is `vts-kernel` not part of a plain `cargo test`?** It is built for another processor. The workspace leaves it out of its *default members*, the crates that a plain command covers. It has commands of its own, such as `cargo kernel`.

## Common misreadings

**"A crate is a process or a module that is loaded."** In the end, everything is one file and one program. The borders exist only for the compiler and for people.

**"A call through a trait costs time."** Usually not here. For a generic function, the compiler makes a separate copy for each type and calls directly. [Chapter 4b](04b-rust-for-many-types.md) explains when that is so, and when a call goes through a table.

**"Tests on a Mac prove that it works on the board."** They prove the logic. They say nothing about the registers, the caches or the timing. For that there are the emulator, and in the end the board itself. [Chapter 25](25-testing.md) says which test can find what.

## Summary

- One crate knows the hardware. Everything else also runs on a Mac.
- The borders are traits, fulfilled by hardware on the board and by simulations in tests.
- Missing arrows between crates are design decisions, and `Cargo.toml` enforces them.
- Most of our crates forbid unsafe code altogether.

## Try it

1. You want to change how the letter `ґ` is typed. In which crate do you look?
2. You want to find out why a certain USB stick confuses the terminal. Which crate has the decision, and which has the register access?
3. Could `vts-fat` print an error on the screen?

<details>
<summary>Answers</summary>

1. In `vts-core`, in the keyboard layouts (`layout.rs`).
2. The decision is in `vts-usb`, the access in `vts-kernel` (`usb.rs`). You could write a simulated stick that behaves the same way, and look for the cause on a Mac.
3. No. It knows neither a screen nor the kernel. It returns an error value, and its caller decides what a person sees.

</details>

Next: [the machine](03-the-machine.md), if you have never worked close to hardware.
