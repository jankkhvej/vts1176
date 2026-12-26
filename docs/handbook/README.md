# The VTS1176 handbook

This handbook explains a complete terminal, from the first instruction after power-on to the letter on the screen. The terminal is called VTS1176. It runs on a Raspberry Pi 1 Model B without an operating system, and it is written in Rust.

You do not need to know Rust. You do not need to have worked with hardware, drivers or C. You should have written programs before, in any language, and be comfortable with functions, loops, types and tests. Everything else is explained here, at the place where it is first needed.

The text describes **release v0.2.0**. Each link to the code leads to exactly that version, so line numbers stay right even when the project moves on. The [changelog](../../CHANGELOG.md) lists what has changed for users since then.

## What you will be able to do

After reading it, you can

- open any file of the project, know what it is for, and follow what happens in it;
- say what a processor does with an address, a cache, an interrupt and a page table;
- read Rust, including the parts that look like magic at first;
- change the terminal, build your own kernel and see it run in an emulator.

## How to read

The chapters build on each other. Each begins with one question and follows one event through the real code. Three kinds of sections return:

- **Rust note:** something that Rust does in its own way, and that is easy to overlook. What it looks like, what it really is, and what would happen without it.
- **Hardware note:** the same for a trick of the machine.
- **Common misreadings:** what many people believe at first, and what is true.

You do not have to read everything. Choose a route:

| You are | Route |
| --- | --- |
| new to Rust and to hardware | all chapters in order, with the labs |
| at home in Rust | 1 to 3, 5, then from 6 onwards; look up what surprises you in the [Rust index](reference/rust-index.md) |
| at home with hardware | 1, 2, 4 to 5b, then the parts that interest you |
| in a hurry | 1, 2, 11 and 27 |
| interested in the screen only | 1 to 4, then 12 to 14b. This part runs on a Mac without any hardware |

Chapters whose number ends in *b* continue the one before.

## Contents

### Part I: Orientation

- [1. One key press: the whole terminal at a glance](01-one-key-press.md)
- [2. The crates and their borders](02-code-map.md)

### Part II: Foundations

- [3. The machine](03-the-machine.md)
- [4. Rust for reading this code](04-rust-to-read.md)
- [4b. Rust for many types, and around the code](04b-rust-for-many-types.md)
- [5. Rust without an operating system](05-rust-without-a-system.md)
- [5b. Work done before the program exists](05b-rust-at-compile-time.md)

### Part III: The bare machine

- [6. From power-on to the first line of Rust](06-power-on.md)
- [7. Page tables, caches, barriers and the mailbox](07-memory-and-caches.md)
- [8. Interrupts, timers and sleep](08-interrupts-and-time.md)
- [9. When things go wrong: faults, panics, watchdog, reset note](09-faults-and-watchdog.md)
- [10. The heap without a system](10-heap.md)
- [11. The loop that must never wait](11-main-loop.md)

### Part IV: The screen

- [12. The framebuffer](12-framebuffer.md)
- [12b. Fonts and glyphs](12b-fonts.md)
- [13. Escape sequences and the grid](13-escape-sequences-and-grid.md)
- [14. The renderer](14-renderer.md)
- [14b. Selecting, copying, looking back](14b-selecting-and-looking-back.md)

### Part V: USB, keyboard and mouse

- [15. USB: how a computer asks its devices](15-usb.md)
- [15b. The USB controller: a question on its way through the hardware](15b-usb-controller.md)
- [16. The host driver: enumeration, hubs, split transactions, recovery](16-usb-host-driver.md)
- [16b. The Ethernet chip on the USB bus](16b-ethernet-over-usb.md)
- [17. From a key report to bytes](17-keyboard.md)
- [17b. The mouse](17b-mouse.md)

### Part VI: Files

- [18. The SD card and FAT32](18-sd-and-fat.md)
- [18b. Saving when the plug may be pulled](18b-saving-safely.md)
- [19. One future, polled by hand](19-async-without-a-runtime.md)

### Part VII: The network

- [20. From a frame to a packet](20-ethernet-to-tcp.md)
- [20b. TCP: a reliable stream over an unreliable network](20b-tcp.md)
- [21. Cryptography, and calling C from Rust](21-cryptography.md)
- [21b. Random numbers, and secrets that vanish](21b-secrets-and-randomness.md)
- [22. SSH: agreeing on a key with a stranger](22-ssh.md)
- [22b. SSH: logging in, and a shell that cannot flood us](22b-ssh-login-and-shell.md)
- [23. The session: whom do you trust?](23-session.md)
- [23b. Passwords, key files, and four seconds of work](23b-passwords-and-key-files.md)

### Part VIII: The whole

- [24. Settings, languages and the setup menu](24-settings-and-menu.md)
- [25. Testing a machine that is not there](25-testing.md)
- [26. Build, supply chain, release](26-build-and-release.md)
- [27. The key press again, in full detail](27-key-press-again.md)

### Labs

The [labs](labs/README.md) run on a Mac and in the emulator QEMU. No board is needed. Each step shows what you should see.

### Reference

- [Glossary](reference/glossary.md)
- [Rust index](reference/rust-index.md): each distinctive use of Rust, where it is explained and where it is used
- [Hardware index](reference/hardware-index.md): tricks, memory map, registers
- [Sources](reference/sources.md): the documents behind the facts, and what is not documented anywhere

## What you can rely on

- **Listings are copied from v0.2.0.** Code that is not from the project says so. A line `// ...` marks an omission.
- **Statements about the code** were checked against the code, and statements about hardware and protocols against the documents that are linked. Where no public document exists, the text says so.
- **Measured times** come from the project's [brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md), unless the text says otherwise. They were taken on one board or in the emulator, and the text says which. The emulator's times say little about the board.
- **Labs** show output from real runs. Your times and some addresses will differ.

If you find a mistake, please open an [issue](https://github.com/jankkhvej/vts1176/issues).

Begin with [one key press](01-one-key-press.md).
