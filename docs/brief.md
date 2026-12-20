# VTS1176: project brief

_Project brief, 18 Dec 2026, re-assessed 19 Dec 2026 against current sources (listed at the end). Source of truth for scope and decisions; update it when a decision changes._

## Goal and non-goals

VTS1176 is a bare-metal terminal appliance: power on a Raspberry Pi 1 Model B and land straight in a kitty-compatible terminal, with no operating system underneath. Think DEC VT220, rebuilt for 2026. It is a hobby build published on GitHub, and an experiment in whether Rust is viable for a no-OS application on real hardware.

**Goals**

- Boots from SD card directly into the terminal: online if a network is up, an offline setup menu if not.
- Connects to a host over SSH by default, through the Pi’s built-in Ethernet.
- Long term: the full kitty feature set (keyboard protocol, graphics, truecolor, Unicode), plus DEC VT100/VT220/xterm compatibility modes.
- Written mainly in Rust. C, C++, Swift and assembly via FFI are allowed where they save real work.
- Reuses permissively licensed code wherever it exists. Nothing is written from scratch unless no acceptable library fits (license, no\_std, size, maintenance).

**Non-goals**

- No Linux, RTOS or general-purpose OS, and no local shell. The terminal only talks to remote hosts.
- No newer Pi models. The Pi 1 Model B rev 1 is the only target.
- No GPL code, and no code copied from kitty (GPLv3). kitty’s behaviour is implemented from its public protocol docs.
- No replacement for the Pi’s closed GPU boot firmware (`bootcode.bin`, `start.elf`). It stays on the SD card.

## Hardware facts and limits

The Pi 1 Model B is a single 700 MHz ARMv6 core with 256 MB shared between CPU and GPU, and everything except HDMI, the SD card and the UART sits behind one USB port. No USB driver means no keyboard and no network.

| Part | Fact | What it means for us |
| --- | --- | --- |
| SoC | BCM2835, ARM1176JZF-S at 700 MHz, VFPv2 FPU, 16 KB L1 caches, no L2 for the CPU | Slow by modern standards. Rendering must redraw only changed cells. |
| RAM | 256 MB, split with the GPU (`gpu_mem` in `config.txt`) | Plenty for one terminal. A 2048x1536 32-bit framebuffer alone is 12 MB of GPU memory. |
| USB | One Synopsys DWC2 (DesignWare OTG) controller, wired as host to an on-board LAN9512 | Everything external goes through this. It is the hardest driver in the project. |
| Ethernet | LAN9512 = USB 2.0 hub + 10/100 Ethernet (SMSC95xx family), on that USB bus | Network needs: DWC2 host, USB hub class, then a LAN9512 driver. |
| USB ports | Two Type-A ports, downstream of the LAN9512 hub | Keyboard is also behind the hub. |
| Display | HDMI and composite. Modes set through the GPU firmware (mailbox property calls or `config.txt`) | Any mode the firmware accepts is usable. No display driver to write. |
| Storage | SD card (EMMC controller). Boots via closed GPU firmware: `bootcode.bin`, `start.elf`, `fixup.dat`, then our `kernel.img` | Config and SSH keys live on the FAT boot partition. |
| Debug | Mini UART and PL011 UART on GPIO 14/15 (3.3 V). ARM JTAG on GPIO pins | A 3.3 V USB-serial cable gives boot logs. Worth ordering early. |
| RNG | On-chip hardware random number generator, not described in the public BCM2835 datasheet | Seed for SSH key exchange. Register use and warm-up come from FreeBSD `bcm2835_rng.c`. |
| Clock | No battery-backed real-time clock | Time comes from the network (SNTP) if needed. SSH does not need it. |

**Display plan for the iPad panel (1536x2048 portrait, 9.7 inch, about 264 ppi)**

- Mode (tested 19 Dec 2026): native 1536x2048 at 30 Hz with reduced blanking, set in `config.txt` (`hdmi_cvt=1536 2048 30 1 0 0 1`, `hdmi_group=2`, `hdmi_mode=87`, plus `max_framebuffer_width=1536` and `max_framebuffer_height=2048`). The picture is 1:1 with no scaling; colour order and overscan are correct. 24 Hz also works without visible flicker, so 30 Hz has margin. The panel's own native mode, 1536x2048 at 60 Hz (213.7 MHz pixel clock), is above the Pi 1's HDMI limit of about 1920x1200 at 60 Hz with reduced blanking.
- Fallback: 768x1024 at 60 Hz. The driver board scales it exactly 2x with nearest-neighbour (sharp pixel steps, no blur), so Terminus 8x16 gives the same 128x48 grid at 60 Hz, with chunkier glyphs.
- Without a mode in `config.txt` the firmware picks 1366x768 from the EDID and the board stretches it onto the portrait panel, distorting text. The EDID (read on the Pi) names the vendor "IPS" and the monitor "HDMI" and lists 30 modes; the exact panel and board model remain unknown and do not matter for the plan.
- Rotation: the screen can be mounted in any orientation, so rotation (0, 90, 180 or 270 degrees) is a user setting in `terminal.toml` and the setup menu. The renderer applies it in software while drawing (decided 19 Dec 2026): each cell's glyph is built in a small buffer on the stack and written out one physical line at a time, so no rotated copy of the font is kept, it changes live without a reboot and costs no extra GPU memory. A pre-rotated glyph cache stays an option if measurements on the Pi call for it. The firmware's `display_hdmi_rotate` is not used. In the usual landscape mounting (connectors at the bottom) the picture needs 270 degrees, giving a 2048x1536 logical screen.
- Text size (decided 19 Dec 2026): Terminus 16x32, a 128x48 grid. 2048 / 16 and 1536 / 32 divide exactly, so the grid fills the screen with no margin, and 16x32 is Terminus's largest and most detailed size. Terminus 8x16 at native resolution looks blurry to the eye (1-pixel strokes at 264 ppi, under 1.6 mm tall). 132 columns do not fit at 16x32 (they need 2112 pixels); 14x28 (132x43) and 12x24 (132x60) can be added later as a font-size setting. The host learns the grid size from the SSH `pty-req`, so the non-standard size needs no special handling.
- Layout (decided 19 Dec 2026): the default uses the whole screen for text cells (128x48). An optional layout setting gives a classic 80x24 terminal (1280x768 pixels at 16x32) centred at the top, with 384-pixel margins left and right, and an info panel in the lower half (128x24 cells) showing connection (host, user, SSH state, round-trip latency, reconnect hint), network (link, IPv4/IPv6 address, DHCP lease, RX/TX counters), keyboard and locale (active layout, modifier and lock state, `LANG` sent to the host) and health counters (queue drops, frame-time overruns per loop phase, uptime, last reboot reason). A clock would need network time first.
- Colour depth: 16-bit (RGB565) halves the framebuffer to 6 MB and the memory traffic per redraw. 32-bit is kept for truecolor and graphics later.
- Refresh: the panel shows at most 30 frames per second, so the renderer draws at most once per display frame; the main loop itself keeps its 16 ms frame for input latency.
- Test photos: moiré in close-ups of the native mode's 1-pixel test patterns comes from the camera; the same patterns at 2x scale photograph cleanly.

Model B rev 1 is the earliest board (2011 print, 256 MB). Firmware release 1.20260915 boots the test board (19 Dec 2026); Raspberry Pi publishes no explicit support statement for rev 1, so each firmware update is tested before use. Rev 1 lacks the P5 and P6 headers that rev 2 added, which this project does not need. Revision 0002 boards (the first rev 1 batch) had 140 mA polyfuses on the USB ports; revision 0003 replaced them with links and rev 2 dropped them (eLinux hardware history, a secondary source). A plain keyboard without backlight is the first test keyboard; power-hungry devices may need a powered USB hub. The board revision is read at boot with the firmware's get-board-revision mailbox tag (`0x00010002`; 0002 and 0003 are rev 1). A good 5 V, 1 A or better supply matters too, since undervoltage shows up as USB and Ethernet dropouts. The Pi needs a supply of its own: on a multi-port USB-PD charger shared with the panel it restarted once a few seconds after each power-on (19 Dec 2026, see Hangs).

## Architecture

One Rust binary (`kernel.img`), single core, no OS: an interrupt-driven event loop that polls USB, network and timers and redraws only the cells that changed. C libraries are linked through FFI where a mature permissive one exists.

The USB host driver sits under both the keyboard and the LAN9512 Ethernet chip, which is why it comes first in the plan.

- **Language:** Rust on nightly (pinned to `nightly-2026-12-17`, rustc 1.102.0-nightly, in `rust-toolchain.toml`), target `armv6-none-eabihf`, `#![no_std]` with `alloc`. Startup code in small assembly files (stacks for each processor mode, FPU on, exception vectors); the MMU and caches are switched on from Rust.
- **Concurrency:** no threads, no async runtime, no RTOS. One main loop with tiny interrupt handlers, described under Event loop and robustness.
- **Memory:** flat. One address space where virtual equals physical. The MMU is switched on only because the ARM11 needs it to enable the data cache; it holds one fixed identity map set at boot (RAM cached, peripherals as device memory, framebuffer as normal non-cacheable memory so writes can be buffered; ARMv6 has no separate write-combine type) and never changes. The same map sets access permissions as cheap hardening, using the ARMv6 extended page-table format (`SCTLR.XP = 1`), which adds the execute-never bit: code read-only and executable, read-only data read-only, everything else (data, heap, stacks, peripherals, framebuffer) execute-never, and an unmapped guard page below each stack (one megabyte mapped with small pages for that). Packet and USB buffers come from fixed pools reserved at boot. The heap holds only scrollback and glyphs, each with a hard cap. Done 19 Dec 2026: the tables are computed by `crates/vts-board` (unit-tested on the Mac) from the linker symbols and the ARM/GPU memory split the firmware reports; all of the GPU's memory is mapped normal non-cacheable, so any framebuffer the firmware hands out is covered. Mailbox messages are aligned to whole cache lines and cleaned before and invalidated after each call. Exceptions go through VBAR to entry code with its own abort and undefined-instruction stacks, and for now every exception is fatal: a report on the serial console and on the screen (kind, address, fault status in words, registers), and a "Last reset" line on the next boot screen. `scripts/qemu-faults.py` boots the kernel in QEMU once per deliberate fault (write to code, write to constants, write to address 0, running data, stack overflow into the guard page, unmapped address, undefined instruction, supervisor call, heap exhausted) and checks each report. The heap (done 19 Dec 2026) is [`rlsf`](https://github.com/yvt/rlsf)'s TLSF (two-level segregated fit) allocator over the ARM's RAM from just above the reset note's copy at 16 MB to its end (at most 256 MB, the range the device-tree reader checks), kept clear of a device tree if the firmware put one there; the space between the kernel and 16 MB is kept for the fixed pools. TLSF finds and frees a block in constant time and merges a freed block with its free neighbours, so memory freed by one size of block (grid rows before a resize or font change) serves any other; a first allocator of our own with fixed size classes and no merging was dropped in review for exactly that reason. The region is the hard limit: a request that does not fit fails and Rust panics with the size, and the panic report shows the heap counters. Input from outside must never get that far, so the scrollback drops its oldest lines whenever the heap's bytes in use pass a limit below its size (see Memory pressure under Event loop and robustness). The boot log shows the heap's size and a short self-test. A nested call into the allocator (from an interrupt handler, which must not allocate) is refused instead of corrupting it. Everything else stays static: packet and USB buffers in fixed pools (smoltcp and sunset need no allocator); the heap exists because the terminal engine (the `alacritty_terminal` fork) keeps its grid, scrollback and cell extras in `Vec` and `Arc`.
- **Portability:** the terminal core, renderer and setup menu sit behind small traits (`Display`, `Keyboard`, `Transport`), so the same code runs on the Mac test harness and on the Pi.
- **Terminal core (decided 19 Dec 2026):** `vte` 0.15 (no\_std) for parsing, as our own copy in `crates/vts-vte` since 20 Dec 2026 (an audit found a shift overflow on long legacy `#` colours, a panic with overflow checks on, and a 2 MiB buffer reserved by every parser for synchronized updates; both are fixed in the copy, and the latest release and upstream master still have them), plus a no\_std fork of `alacritty_terminal` 0.26’s grid and term modules in `crates/vts-alacritty` (Apache-2.0; the event loop, PTY, threads and regex search are dropped). The fork also fixes cursor up/down at the scroll-region margins, which upstream gets wrong, adds DECSCNM (reverse screen) and blinking text, which upstream does not support, caps combining characters per cell and can drop the oldest scrollback to free memory. It also carries three fixes from upstream's unreleased master (the kitty keyboard mode stack trimmed the title stack instead of its own, ED 1 left the top line, and a `Row::new` without `unsafe`), stops CBT when no tab stop is left, and `vts-term` never makes the screen narrower than 2 columns, which a wide character needs (an audit of the fork against the published 0.26.0 crate, 20 Dec 2026, found these). `crates/vts-term` puts it behind the `Screen` trait in `vts-core`. Since 20 Dec 2026 the kernel links it (checked at boot, see Memory pressure); it adds about 70 KB to `kernel.img` (code about 63 KB, mostly the fork with 25.8 KB and vte with 15.9 KB, plus 6.5 KB of Unicode width tables). A spike in the desktop harness compared it with `avt` 0.21 on vttest, vim, less, top and generated streams; results in [spike-terminal-core.md](spike-terminal-core.md).
- **Renderer (decided 19 Dec 2026):** `vts_core::render`, shared by the kernel and the desktop harness, draws onto a pixel `Display` (RGB565 on the Pi, 0RGB on the Mac). The terminal engine reports which spans of which rows changed; only those cells are read and compared with a shadow copy of what was last drawn, and only cells that differ are drawn. The shadow is a buffer the caller provides, so no heap is needed. It draws bold text with Terminus bold, single and double underline (curly, dotted and dashed drawn as single until underline styles arrive), strike-through, faint text, blinking text (half a second on, half off) and the cursor as an inverted cell. Underline and strike positions come from the font's own `_` and `-` glyphs. Leftover pixels around the grid become even margins in the default background.
- **Fonts:** one built-in bitmap font compiled into `kernel.img` (Terminus 8x16 and 16x32, normal and bold, converted at build time from the unmodified BDF files), so text works before the SD card driver exists. Once SD and FAT work, any fixed-cell bitmap font (BDF, later PSF2) can be loaded from the card. Any TrueType/OpenType font from the card follows at the Unicode milestone with an on-device rasterizer. Fonts the user puts on their own card are their choice and are not bundled.

### Event loop and robustness

The screen and keyboard always win: every source of outside work (network, USB, host output) goes through a fixed-size queue and gets a fixed slice of each frame, so a ping flood, a misbehaving USB device or a held key can slow only itself, never the terminal.

**Rules every piece of code follows**

1. **Interrupt handlers are tiny.** An interrupt handler acknowledges the hardware, copies a few bytes or a buffer index into a fixed ring, and returns. No allocation, no loops over unbounded data, no waiting. Typical cost: a few microseconds.
2. **Nothing blocks.** Every driver call is a poll that does a bounded amount of work and returns. Waits (USB reset delays, DHCP retries, SSH timeouts) are entries in a timer queue, never busy loops.
3. **Every queue is bounded and says what it drops.** When a queue is full, its policy decides, and the drop is counted on the status screen.
4. **Every phase has a time budget.** The loop reads the 1 MHz system timer and stops a phase when its budget is spent; leftover work waits for the next frame.
5. **Interrupt storms switch to polling.** If a source fires more than its limit (for example, more than 2,000 Ethernet receive interrupts per second), its interrupt is masked and the loop polls it within its budget until the queue drains, then unmasks it. This is the same idea as Linux NAPI.

**One frame of the main loop (target 60 per second, about 16 ms)**

| Order | Phase | Budget per frame | Queue in front of it | When the queue is full |
| --- | --- | --- | --- | --- |
| 1 | Keyboard input: drain key events, generate autorepeat | under 0.5 ms | 64 key events | Drop autorepeat events first; never drop a fresh press or release |
| 2 | Render changed cells to the framebuffer | up to 8 ms | Changed spans per row (from the engine) | Skip to the newest state: intermediate states are never drawn |
| 3 | Terminal parser: feed host output into the grid | up to 4 ms | SSH receive buffer, 64 KB | Stop reading the socket; TCP flow control slows the host down |
| 4 | Network: Ethernet frames to smoltcp, then SSH | up to 3 ms, at most 32 frames | 64 receive frames | Drop new frames (tail drop) |
| 5 | USB housekeeping: hotplug, resets, error recovery | up to 1 ms | Port event flags | Coalesce: one pending event per port |
| 6 | Timers, watchdog kick, then sleep (`wfi`) until the next interrupt | rest of frame | Timer queue | Fixed size; overflow is a bug and is logged |

The budgets are starting values for the 700 MHz ARM11 and get tuned against measurements on the real board.

Done 19 Dec 2026: the interrupt controller (`vts_board::intc`, from the datasheet), an IRQ entry that saves the caller-saved core and VFP registers, and a handler that serves at most 16 sources per interrupt and disables and counts any source without a handler. System timer channel 3 (channels 0 and 2 belong to the GPU) wakes the CPU from `wfi`: arming masks IRQs, treats deadlines closer than 5 µs as expired, re-reads the counter after writing the compare value so a match that has already passed never leaves the CPU asleep for 71 minutes, and caps one sleep at 250 ms so the loop always comes round to kick the watchdog. Before anything sleeps in `wfi`, a boot check polls (for at most 20 ms, IRQs masked) until a test match shows up at the interrupt controller; if it does not, the boot log says why and waits fall back to bounded busy-waiting instead of hanging. `sleep_until` leaves the IRQ mask as it found it. The first source disabled as stray is kept and logged (the controller's "illegal access" bits are ARM-local sources 6 and 7). The timer queue (`vts_board::timerq`) holds a fixed number of entries, one per timer id.

**How each threat is handled**

- **Ping floods and junk traffic.** The LAN9512’s hardware MAC filter drops frames not addressed to us. Receive work is capped per frame, and ICMP echo and ARP replies are rate-limited (10 per second). A flood fills the 64-frame ring and is tail-dropped; keyboard and screen run anyway because they come first.
- **Fast host output (`cat` of a huge file).** The parser takes at most its slice, the renderer draws only the latest screen, and TCP flow control pushes back on the host. Ctrl+C still gets through because keyboard input is phase 1.
- **Holding the space bar.** USB keyboards do not repeat keys; we generate repeats from our own timer, capped at 30 per second. If the SSH send buffer is backed up, pending repeats collapse to one instead of piling up.
- **USB hotplug, errors and broken devices.** Port changes are flags, handled one step at a time by a small state machine with timeouts. A device that keeps failing gets a port reset with growing back-off (100 ms, 1 s, 10 s), and after five failures its port is powered off until it is replugged. The keyboard keeps working if the Ethernet side misbehaves, and the screen keeps working if both do.
- **Controller interrupt load.** The DWC2 can raise start-of-frame interrupts 8,000 times per second; the Raspberry Pi Linux kernel needed a special fast-interrupt workaround for this. We leave start-of-frame interrupts off and schedule split transactions from our own timer.
- **Hangs.** The BCM2835 hardware watchdog (up to about 16 seconds, register use from FreeBSD `bcm2835_wdog.c`) is kicked once per completed loop. If the loop stalls for 2 seconds, the board reboots and shows the stall reason on the next boot screen. A frame-time counter on the status screen shows overruns per phase. Done 19 Dec 2026: the register values are ported from FreeBSD into `vts_board::wdog`; the watchdog is armed at boot with 2 s (`vts.watchdog=off` turns it off). A reset note sits in RAM that boot does not clear, in two copies (the `.noinit` section next to the kernel and a fixed address at 16 MB), each cleaned out of the data cache on every write: the boot sets it to "starting up", each phase to its own name, the fault report and the panic handler to their reason; it also counts boots and records the display test's step and stage (getting a framebuffer, drawing, showing). The next boot shows one "Last reset" line in the log and on the screen: power-on (no valid note), restarted while in a phase (watchdog or reset button), or the fault with its address, plus which copies of the note were found. The watchdog and reset registers are logged as the firmware left them at kernel entry. QEMU 11.1 resets as soon as the watchdog is armed instead of after the timeout, so the QEMU scripts boot with `vts.watchdog=off`, and the fault test `vts.fault=hang` uses that immediate reset to check that the note survives a reset and is reported. A fault test runs once per power-on (a flag in the note), so on the board one boot with `vts.fault=stack-overflow` checks the guard page, the fault report, the watchdog restart and the note across the reset. Until a serial cable is connected the screen carries the diagnostics: the boot log appears on the screen as it is written (Terminus 16x32 on the panel, 270 degrees) and stays for 8 s after a reset that was not a power-on; a fault or panic paints its report (kind, address, fault status, registers, phase) in red on whatever framebuffer is showing and holds it for 15 s while kicking the watchdog, then stops and lets the watchdog reset the board. `vts.hold=SECONDS` sets both holds (up to 10 minutes) and also holds the boot log after a power-on, because the panel stays black for a few seconds after each reset. The title bars show the boot number, the system time, the hold countdown and the watchdog registers, live. The display test, which waits on the firmware without its own time bound, runs with a 10 s watchdog time and kicks at every step. Board results (19 Dec 2026, photos and videos of the panel): the guard page catches the stack overflow and the report is complete; the watchdog restarts a stopped CPU after its time; both copies of the note survive a watchdog reset, and RAM can also survive a short power-off (so a valid note does not prove there was no power cycle, while a longer power-off clears it); kicks reload the watchdog (it reads back about 1.7 s before each 200-250 ms kick); the reset status register reads 0x1000 both after a power-on and after a watchdog reset, so it does not tell them apart; at kernel entry the firmware leaves RSTC 0x3202 and WDOG 0 (the watchdog is not armed). One restart of the first boot after each power-on, at about 5.3 s of system time and also with our watchdog off, came from the power supply: the Pi shared a 100 W multi-port USB-PD charger with the panel, and such chargers can cut all ports briefly when a USB-C device renegotiates its power contract; on its own supply (a power bank) the first boot ran without a restart.
- **Memory pressure.** Pools are fixed, so traffic cannot exhaust memory. When scrollback hits its cap, the oldest lines go. Decided 19 Dec 2026: the cap is two limits. A line limit, and a byte limit for the whole heap (three quarters of it, `vts_core::memory`), because combining characters and hyperlinks make some lines cost far more than others; after each slice of host output the main loop compares the heap's bytes in use with the limit and, above it, drops the older half of the scrollback at once and frees it (repeated checks halve it again). The limit covers the whole heap because the heap counts only bytes in use and the scrollback is the one user that can give memory back; the rest of the heap is small next to it, and if it ever grew that far, losing old lines is better than running out of heap. The last quarter is headroom for a resize and one slice's growth. The grid's row buffer grows 64 rows at a time (upstream: 1,000, megabytes at once on the Pi), and whenever the history shrinks (a trim, `CSI 3 J`, a resize) it keeps at most 64 spare rows for the next lines and frees the rest, so cleared history gives its memory back and new output right after a trim does not allocate again. The engine keeps at most 5 combining characters per cell (xterm allows 0 to 5 with its `combiningChars` resource, default 2); more are dropped, so one cell cannot grow without bound. Glyphs get their own cap when the glyph cache arrives (Unicode milestone). Measured 20 Dec 2026 on the armv6 build (in QEMU, whose byte counts match the board's; its times do not): at 128x48 the engine takes 242 KB with an empty scrollback (main and alternate screen), each line of scrollback about 2.6 KB, and a line whose every cell carries 5 combining marks 7.5 KB more. The 1,000-line scrollback is about 2.8 MB, at most about 10 MB with combining marks, far below the heap limit (about 131 MB on the board, whose firmware gives the ARM 192 MB and the GPU 64 MB; about 179 MB in QEMU), so with this line limit the byte limit is a safety net. The kernel runs a boot check (`engine.rs`) that feeds 1,500 sample lines and 100 lines with combining marks in 4 KB slices through `vts_core::memory::feed`, the call the main loop makes for each slice (feed, then enforce the limit), then forces one trim and drops the engine; the boot log shows the numbers, and `qemu-faults.py` checks that the trim frees memory and that the heap is empty again afterwards. On the board (20 Dec 2026) the engine parses plain text at about 2.5 MB/s (193 KB in 76 ms) and lines full of combining marks at about 1.3 MB/s; the slowest 4 KB slice took 2.1 ms, inside the parser's 4 ms budget per frame. The same board test timed the display test's pages (the framebuffer cleared, then every glyph pixel written on its own, with bounds check and rotation): a full clear of the 6 MB framebuffer takes about 17 ms, a page of 16x32 text about 95 ms against 39 ms for 8x16, and rotation makes no difference. The renderer (`vts_core::render`) must therefore write whole glyph rows rather than single pixels, or a full redraw of the 128x48 grid will not fit its 8 ms budget.

## Candidate dependencies

Every building block has a permissively licensed candidate or is small enough to write ourselves. Status as of 19 Dec 2026.

| Area | Candidate | License | Status |
| --- | --- | --- | --- |
| Rust target | [`armv6-none-eabihf`](https://doc.rust-lang.org/rustc/platform-support/armv6-none-eabi.html) (Tier 3, core + alloc) | MIT / Apache-2.0 | Use, pinned nightly, `-Zbuild-std` |
| Escape parser | [`vte`](https://github.com/alacritty/vte) 0.15.0 (no\_std; latest release Feb 2025) | Apache-2.0 OR MIT | Use: our copy with two fixes in `crates/vts-vte` (decided 20 Dec 2026) |
| Terminal state | [`alacritty_terminal`](https://docs.rs/alacritty_terminal) 0.26 grid and term modules | Apache-2.0 | Use: no\_std fork in `crates/vts-alacritty` (decided 19 Dec 2026) |
| Terminal state, alt | [`avt`](https://github.com/asciinema/avt) 0.21 (no\_std + alloc, one dependency) | Apache-2.0 | Not selected after the spike: the fork passed more of vttest and already has mouse reporting, the kitty keyboard protocol, OSC 52 and OSC 8 |
| TCP/IP | [`smoltcp`](https://github.com/smoltcp-rs/smoltcp) 0.14: DHCPv4, DNS, IPv6 with SLAAC (since 0.13) | 0BSD | Use |
| SSH | [`sunset`](https://github.com/mkj/sunset) 0.6: no\_std, no alloc, client and server, strict kex | 0BSD | Use as a fork: protocol code kept, all crypto replaced (see below) |
| SSH, alt | `russh` | Apache-2.0 | Not selected: needs std and Tokio |
| Crypto | [HACL\*](https://github.com/hacl-star/hacl-star) portable C from `dist/`, pinned commit: X25519, Ed25519, ChaCha20, Poly1305, SHA-2 | MIT (generated C) | Use: one small vendored C crypto core via FFI |
| Crypto, fallback | [Monocypher](https://monocypher.org) 4.0.3 | CC0-1.0 or BSD-2-Clause | Fallback if HACL\* proves too large or slow |
| Crypto | `ed25519-dalek`, `x25519-dalek` and other crypto crates | various | Not selected: HACL\* covers all primitives |
| Post-quantum KEM | `libcrux-ml-kem` | Apache-2.0 | Not selected for now: pre-1.0 |
| USB host | Our own small core; controller logic from the Synopsys DWC2 documentation and FreeBSD `dwc_otg.c` | ours / BSD-2-Clause | Use |
| LAN9512 driver | Our own, from the Microchip LAN9512 datasheet; FreeBSD `if_smsc.c` as reference | ours / BSD-2-Clause | Use |
| SD card | Our own BCM2835 EMMC driver (FreeBSD `bcm2835_sdhci.c` as reference) | ours / BSD-2-Clause | Use |
| FAT32 | Our own small FAT32 (Microsoft FAT specification; FreeBSD `msdosfs` as reference): read files with long names, write small files, rename | ours / BSD-4-Clause reference | Use |
| Config | Our own flat TOML-subset parser | ours | Use |
| Font, MVP | Terminus 4.49.1, 8x16 and 16x32, normal and bold (1,356 glyphs: Latin-1, Latin Extended-A, Cyrillic with Ukrainian letters, Greek, box drawing, block elements) | SIL OFL 1.1 | Use (OFL is allowed for bundled fonts) |
| Font, later | [`fontdue`](https://github.com/mooman219/fontdue) 0.9.5 (no\_std TTF rasterizer) with Noto Sans Mono and monochrome Noto Emoji | MIT OR Apache-2.0 OR Zlib; fonts OFL 1.1 | Use |
| PNG, later | `minipng` 1.0 (no dependencies, no alloc) or `zune-png` 0.5 | 0BSD; MIT OR Apache-2.0 OR Zlib | Chosen at the kitty graphics milestone |
| Kernel heap | [`rlsf`](https://github.com/yvt/rlsf) 0.2.3 (TLSF, no\_std) | MIT OR Apache-2.0 | Use (decided 19 Dec 2026) |
| Host-side window | `minifb` 0.29 (desktop test harness only, not on device) | MIT / Apache-2.0 | Approved 19 Dec 2026, dev only |

Excluded outright: Circle and USPi (GPLv3, the usual Pi bare-metal stacks), Linux `smsc95xx` and U-Boot drivers (GPL), kitty source (GPLv3).

Not selected: `os-terminal` and `embedded-term` (no\_std terminal crates); `avt` (see the spike); TinyUSB; Embedded Xinu as a reference (the headers of its DWC2 and LAN9512 code say they were written from the Linux drivers); CSUD (unmaintained since about 2013); `embedded-sdmmc` (no rename, which safe saves need, and proc-macro dependencies); ChaN FatFs and `fatfs` (a small FAT32 of our own covers what we need); DejaVu Sans Mono (Bitstream Vera licence, not OFL; Noto Sans Mono instead).

**SSH and crypto.** Crypto is one vendored C library, [HACL\*](https://github.com/hacl-star/hacl-star), whose code is machine-checked for correctness, memory safety and constant-time behaviour, instead of a wide tree of crypto crates. HACL\* is in maintenance mode (fixes only), which suits stable primitives; we vendor the portable C from `dist/` at a pinned commit (`Hacl_Curve25519_51`, which builds on 32-bit ARM with a slower 128-bit arithmetic fallback; the `_64` variant uses x86-64 assembly). Randomness comes straight from the BCM2835 hardware RNG.

sunset 0.6 uses Rust crypto crates throughout: in `kex.rs`, `encrypt.rs`, `ssh_chapoly.rs`, `sign.rs` and `mldsa.rs`, and constant-time comparison and zeroing helpers across the code. Our fork replaces all of them with one small crate of our own (`vts-crypto`: HACL\* bindings, constant-time compare, zeroing), keeps the protocol code and strict kex (the Terrapin fix) as upstream, and trims the algorithm list to curve25519-sha256, ssh-ed25519 and chacha20-poly1305@openssh.com. AES-CTR, HMAC, RSA, ECDSA, ML-KEM and ML-DSA are removed. sunset forbids `unsafe`, so the FFI lives in `vts-crypto`. The fork is real work (about five files plus the helpers) and is kept small so upstream changes merge easily.

OpenSSH has used the hybrid post-quantum key exchange mlkem768x25519-sha256 by default since 10.0. Since 10.1 the `ssh` client warns when a non-post-quantum exchange is used, and since 10.6 `sshd` logs it (option `WarnWeakCrypto`). curve25519-sha256 still works and nothing has been deprecated, so the MVP uses it and the server logs one line per connection. Hybrid ML-KEM follows once a vetted ML-KEM implementation exists (HACL\* has none).

**USB references.** The USB core is our own (enumeration, hub, HID boot keyboard, one bulk driver for the LAN9512). The DWC2 controller logic follows the Synopsys documentation, with FreeBSD [`dwc_otg.c`](https://raw.githubusercontent.com/freebsd/freebsd-src/main/sys/dev/usb/controller/dwc_otg.c) (BSD-2-Clause) as the main code reference and Plan 9 [`usbdwc.c`](https://git.9front.org/plan9front/9front/9aee1700a59d85b30fdde643af3efcafc3399c0e/sys/src/9/bcm/usbdwc.c/f.html) (MIT, split transactions for keyboards behind the hub) as the second. The LAN9512 driver is written from the Microchip datasheet first, with FreeBSD `if_smsc.c` as reference.

### Reusing FreeBSD’s Pi drivers

FreeBSD is the main donor for low-level code: it supported the Pi 1 from 2012, and its BCM2835 drivers are BSD-2-Clause. FreeBSD 15.0 retired armv6, so the Pi 1 itself is no longer a FreeBSD target; the drivers are still maintained because newer Pi boards share them, but nobody tests them on a Pi 1 any more. FreeBSD code we reuse is credited in `DEPENDENCIES.md` and the README. The code is written against FreeBSD’s kernel frameworks (newbus, bus\_space, busdma, mutexes, callouts), so it is ported, not dropped in: we keep the register sequences and hardware quirks, and replace the framework calls with a thin shim (plain volatile reads and writes, no locks in a single-threaded loop, timers from our own timer queue). [RTEMS libbsd](https://github.com/RTEMS/rtems-libbsd) runs the FreeBSD USB stack on a small RTOS the same way, which shows the shim approach works.

| FreeBSD file | Purpose | Plan |
| --- | --- | --- |
| `bcm2835_mbox.c`, `bcm2835_mbox_prop.h` | GPU mailbox: framebuffer setup, clocks, power, board info | Port to Rust, small |
| `bcm2835_fb.c`, `bcm2835_fbd.c` | Framebuffer allocation via mailbox | Port to Rust |
| `bcm2835_intr.c` | Interrupt controller | Not needed (decided 19 Dec 2026): written from the datasheet, chapter 7, which describes the pending registers and the shortcut masking in full |
| `bcm2835_rng.c` | Hardware random number generator | Port to Rust |
| `bcm2835_wdog.c` | Watchdog and reset | Ported (register values only), 19 Dec 2026 |
| `bcm2835_dma.c` | DMA engine (later: fast scroll and fill) | Port at milestone 7 |
| `bcm2835_sdhci.c`, `bcm2835_sdhost.c` + FreeBSD `sdhci` | SD card controller | Port; the generic SDHCI layer is the larger part |
| `usb/controller/dwc_otg.c` | DWC2 USB host, including split transactions | Reference for the controller logic in our USB core |
| `usb/net/if_smsc.c` | LAN9512 Ethernet | Reference next to the datasheet |
| `usb/input/ukbd.c` | USB keyboard, HID boot protocol | Reference; the HID boot protocol is simple enough to write directly |
| `fs/msdosfs/` | FAT file system (BSD-4-Clause) | Reference for our own small FAT32 |

The system timer needs no donor: it is a free-running 1 MHz counter with compare registers, fully described in the BCM2835 ARM Peripherals datasheet. Porting FreeBSD’s whole USB stack through a shim would bring tens of thousands of lines, so the USB core is our own (decided 19 Dec 2026).

## Licensing and dependency policy

The project is published under MIT OR Apache-2.0 (the Rust norm, decided 18 Dec 2026), and only code that keeps it freely usable for commercial work goes in.

**License rules**

- Allowed without asking: MIT, Apache-2.0, BSD-2/3-Clause, 0BSD, ISC, Zlib, CC0, public domain. Fonts under SIL OFL are allowed for bundled font files.
- FreeBSD code under BSD-4-Clause (for example `msdosfs`) is allowed; its acknowledgement goes into the README and `DEPENDENCIES.md`.
- Needs the maintainer’s explicit OK first: weak copyleft (MPL-2.0, LGPL), which binds only the borrowed files.
- Not allowed: GPL and AGPL in any version. In practice GPL never grants BSD-style commercial freedom, so it is out.
- kitty (GPLv3): implement from its public protocol documentation only. Never read, copy or port kitty source. The same applies to Linux drivers, U-Boot and Circle/USPi.
- Drivers are written from datasheets first. BSD-licensed code may be read as reference even where its header says it was modelled on a Linux driver (FreeBSD `if_smsc.c`); code whose header says it was written from Linux sources and is not FreeBSD is not used (Embedded Xinu).
- Hardware behaviour comes from datasheets and specs: BCM2835 ARM Peripherals, Synopsys DWC2 notes, Microchip LAN9512 datasheet, USB 2.0 and HID specs, DEC VT220 manuals, ECMA-48, xterm ctlseqs.

**Dependency review**

- Every dependency, including transitive ones, is reviewed before it is added: license, maintenance status, and fit for no\_std.
- A `DEPENDENCIES.md` table in the repo lists each dependency, its license and where it is used.
- `cargo-deny` enforces the license allowlist in CI. C code pulled in via FFI is listed by hand.
- New dependencies need the maintainer’s sign-off before they are merged.

### Supply-chain hardening

Every line that ends up in `kernel.img` is code someone on the project has read, and nothing is fetched from the internet at build time. This matters more for a device that holds SSH keys: in August 2026 a hijacked crates.io account published poisoned versions of `arrayref` and two other crates with a malicious dependency, `proc-macro1`, whose build script downloaded malware ([RUSTSEC-2026-0260](https://rustsec.org/advisories/RUSTSEC-2026-0260); press reports attribute it to a North Korean group).

1. **Small dependency tree.** Prefer one well-understood crate over several; port small pieces (a register map, a driver) into our own source instead of pulling a crate for them. `cargo tree` output is checked into the repo, and any change to it shows up in review.
2. **Vendored and pinned.** All Rust crates are vendored into `vendor/` and built with `--offline --locked`; `Cargo.lock` pins exact versions and checksums. `cargo vendor` copies dependencies for every platform and cannot filter them ([rust-lang/cargo#7058](https://github.com/rust-lang/cargo/issues/7058), open as of Dec 2026), so `scripts/vendor.py` (Python standard library only) replaces each crate that no build for `armv6-none-eabihf` or `aarch64-apple-darwin` uses with a stub: its manifest without build script or targets, an empty library and matching checksums. It also vendors the standard library's own dependencies as stubs, which `-Zbuild-std` needs to resolve `library/Cargo.lock` offline; `core` and `alloc` compile none of them. C code (HACL\*, and any FFI library) is copied into `third_party/` with its upstream commit hash and license file recorded, and compiled by our own build script with fixed flags.
3. **Every import and update is reviewed.** `supply-chain/audits.toml` records an audit for each compiled crate version: its checksum, the date, how much of it was read (`full`, `partial` or `none`) and notes. `scripts/vendor.py` fails when a compiled crate has no matching entry, and crates linked into `kernel.img` must be read in full. Updating a crate means reviewing the diff before the audit entry changes. `cargo-vet` was not selected: it would bring far more build-time code onto the developer's machine than the product itself uses. `cargo-deny` checks licenses, bans unwanted crates and duplicate versions, and checks RustSec advisories in CI.
4. **No unreviewed build-time code.** Build scripts (`build.rs`) and procedural macros run on the developer’s machine with full access, so a crate that has either is allowed only after its build-time code is read, and `cargo-deny` lists the allowed ones. Where a dependency’s derive macro is only a convenience, it is turned off.
5. **Reproducible builds.** A pinned nightly toolchain (`rust-toolchain.toml`), fixed build flags and no timestamps in the image, so two clean builds produce a byte-identical `kernel.img`. CI publishes the image hash with each release.
6. **Signed commits and protected history.** Commits and release tags are signed, the main branch blocks force-pushes and deletion, and CI actions are pinned by commit hash.
7. **Secrets stay on the device.** The SSH private key is generated on the Pi and never leaves the SD card; the repo and CI never hold keys or host names.

## Boot flow and setup menu

The terminal comes up online when the network answers and in its setup menu when it does not. This is our own behaviour, not a VT220 one: per DEC's handbook a VT220 runs a self-test at power-on and shows "VT220 OK", its On-Line and Local states can only be selected in Set-Up, and it enters Set-Up only when the Set-Up key is pressed.

- **Config file:** `terminal.toml` on the FAT boot partition: host, port, user, key path, `TERM` choice, display mode, screen rotation, layout (full screen or 80x24 with info panel), font, colours, keyboard layout. SSH private key and known host keys sit next to it.
- **Network wait:** a bounded wait for link and a DHCP lease (around 10 seconds), with progress shown on screen. A failed SSH connection also lands in setup, with the error shown.
- **Setup key (decided 19 Dec 2026):** host programs expect the whole keyboard (F3 alone is View in mc and Search in htop), so the setup key is one that has no xterm encoding and never reaches the host: **Print Screen** (F13 on Apple keyboards). The fallback for keyboards without it is **Ctrl+Shift+F3**: F3 as a nod to the VT220 Set-Up key (per secondary sources, still to be confirmed in a DEC manual) and Ctrl+Shift as kitty uses it for its own actions (Ctrl+Shift+F2 opens its config). xterm does encode modified function keys, so a host program could in theory receive Ctrl+Shift+F3; the fallback can be turned off. Both keys are configurable in `terminal.toml`. Scroll Lock and Pause/Break stay free for VT220-style local jobs later (Hold Screen, sending BREAK on serial links). Either key opens setup from any state, including a live session.
- **Setup menu:** full-screen, keyboard-only. Edits host, user, network (DHCP or static, IPv6 on or off), display mode, screen rotation, layout, font and colours. Saves to `terminal.toml` and offers to generate an Ed25519 key, showing the public key on screen to copy to the host.
- **Power-on self-test (decided 19 Dec 2026, a nod to the VT220's "VT220 OK"):** at boot the terminal runs quick checks and lists them on screen: a RAM sample test, framebuffer, mailbox, hardware RNG warm-up, USB controller, keyboard found, LAN9512 found, Ethernet link, SD card readable and `terminal.toml` parsed. It ends with "VTS1176 OK" or one plain line per problem, for example "VTS1176 keyboard error" or "Ethernet offline: no link". Problems without which the terminal cannot run (RAM, framebuffer) stop there; the rest are warnings and lead to the setup menu or carry on offline. The checks stay within the boot time target; a full memory test is a separate setup-menu item. The power-on beep comes with the audio milestone.
- Boot time target: under 5 seconds from power to the first screen, most of it spent in the GPU firmware.
- **Config format:** a flat subset of TOML (`[sections]` and `key = value`), read by a small parser of our own (about a hundred lines), because the TOML crates that support no\_std bring a much larger dependency tree. Unknown keys are reported on screen, not fatal.
- **Safe against power loss:** the terminal never writes to the SD card while running. The only writes are explicit saves from the setup menu and the first-use host key, done as write to a temporary file, then rename, with the previous file kept as `terminal.toml.bak`. Pulling the plug at any other moment cannot damage the card’s contents.
- **Host key verification:** on first connection the host key fingerprint is shown and must be confirmed with a key press before it is saved. A changed host key blocks the connection with a full-screen warning; it can only be replaced from the setup menu.
- **Stored secrets:** the SD card is removable, so anyone holding it holds the private key. Setup generates the key with a passphrase by default (asked once per boot); it can be turned off for unattended use, passwords are never stored, and the setup screen suggests restricting the key on the host side (`from=` in `authorized_keys`).
- **Disconnects:** when the session ends or the link drops, the screen keeps its contents and shows a status line offering reconnect (Enter) or setup (Print Screen). SSH keepalives detect dead links within about 30 seconds.

## MVP scope and later milestones

The MVP is done when a cold boot lands in an SSH session on a host from `terminal.toml`, typed on a USB keyboard and shown on the iPad panel.

**MVP includes**

- Boot to screen with a status line and the setup menu.
- USB keyboard (HID boot protocol) with four layouts: US, UK English, Ukrainian and Polish, switched with a hotkey and chosen in setup. Input and output are UTF-8 end to end. Layouts (decided 19 Dec 2026) follow xkeyboard-config: US, UK (`gb`), Polish programmer's (`pl`) and Ukrainian "unicode" (the Windows layout with ґ on the backslash key and AltGr extras such as ₴ and ʼ). On UK, Polish and Ukrainian, Right Alt is AltGr; on US it is Alt. As in xkb, AltGr on a key with no AltGr characters (most Ukrainian letters, Space) gives the key's plain or shifted character. Ctrl and Alt combinations use the US key position when the layout's character is not ASCII, so Ctrl+C and Meta keys work on the Ukrainian layout. Dead keys give nothing until compose is supported. The switch key defaults to GUI+Space and is chosen in setup from GUI+Space, Ctrl+Shift, Alt+Shift and Caps Lock (Shift+Caps Lock is then Caps Lock); fully configurable keys may follow later. It works locally, never reaches the host, and does not autorepeat, even if its modifier is let go before the key.
- Locales from day one: the setup menu, boot screen and status messages in English, Ukrainian and Polish, chosen in setup. The SSH session sends the matching `LANG` (for example `uk_UA.UTF-8` or `pl_PL.UTF-8`), which hosts accept when their SSH server allows `LANG` and `LC_*` (the Debian default, which now also accepts `COLORTERM` and `NO_COLOR`).
- DHCPv4 over the on-board Ethernet, and IPv6 with SLAAC (smoltcp supports it since 0.13).
- SSH client to one configured host (for testing: the Mac with Remote Login on): curve25519-sha256 key exchange, ssh-ed25519 keys, chacha20-poly1305@openssh.com, strict kex; Ed25519 key auth and password auth, host key pinning (trust on first use, stored on the SD card).
- VT100 and xterm core: cursor movement, scroll regions, alternate screen, SGR attributes, 256 colours. Advertise `TERM=xterm-256color`.
- One bitmap font family with Latin, Polish and Cyrillic coverage (Terminus, 8x16 and 16x32), a fixed cell grid, a modest scrollback, and a visual bell (brief screen flash).
- Cursor (decided 20 Dec 2026): a blinking block by default, as on the VT220. Its Set-Up offered a block or an underline cursor (Block Style by default), and DEC's 1983 handbook lists the VT200 family's cursor as a "keyboard-selectable, blinking block character or blinking underline". Block or underline, blinking or steady, chosen in setup; hosts can change it with DECSCUSR (`CSI Ps SP q`, a VT520 sequence that xterm supports) and xterm's mode 12, both of which the engine already parses. The renderer blinks it with the same timer as blinking text. Jump scroll only in the MVP: smooth scroll comes with the DMA milestone (7).
- Other HDMI displays (decided 19 Dec 2026): any mode the firmware sets works, for example a 1920x1080 or 1920x1200 monitor in the automatic mode from its EDID (148.5 and about 154 MHz pixel clock, within the Pi 1's limit). The grid follows the framebuffer size and font (8x16 gives 240x67 at 1080p and 240x75 at 1200 lines; 16x32 gives 120x33 and 120x37), and leftover pixels become an even margin. The font is picked from the pixel density, computed from the physical size in the EDID, or set by hand. Changing the HDMI mode from the setup menu rewrites the display lines in `config.txt` and reboots, because the Pi 1 cannot switch modes at runtime.
- Power saving: after a configurable idle time (no key press and no host output) the screen blanks through the firmware's blank-screen mailbox tag (`0x00040002`); with `hdmi_blanking=1` in `config.txt` the firmware also switches the HDMI signal off, so the panel goes to standby. Any key wakes the screen, and that key press is not sent to the host. To be confirmed on the real board.

**Milestones after the MVP**, in order:

1. Truecolor, bracketed paste, xterm title, USB mouse (HID boot protocol) with mouse reporting, and a clipboard: a local copy buffer filled by mouse selection or a keyboard copy mode, pasted with Shift+Insert, plus OSC 52 so the host can set it.
2. Unicode: UTF-8 everywhere, wide characters, combining marks, TTF fonts via fontdue with a glyph cache (Noto Sans Mono, monochrome Noto Emoji), and the full Unicode range beyond the bitmap font.
3. kitty keyboard protocol (progressive enhancement flags, key release events).
4. Advertise `TERM=xterm-kitty` with fallback to `xterm-256color` when the host lacks the terminfo. Setting chosen in the setup menu.
5. DEC compatibility modes: VT52, VT100, VT220 (soft fonts and NRCS where practical), selectable in setup, plus legacy 8-bit character sets for old hosts (ISO 8859-1, 8859-2, 8859-5, KOI8-U, CP1250, CP1251).
6. kitty graphics protocol (PNG via a permissive no\_std decoder such as `minipng` or `zune-png`, memory capped).
7. Hardware acceleration: DMA engine for scroll and fill first, VideoCore IV (V3D) for glyph blending later. Smooth scroll (DECSCLM, `CSI ? 4 h`; the VT220's Set-Up default) comes with the DMA work (decided 20 Dec 2026). DEC terminals add at most 6 lines per second in smooth scroll (VT220 Programmer Reference Manual, 4.6.11); the VT100 did it by moving the text up one scan line per frame through a hardware offset counter, without moving display memory (VT100 Technical Manual). Here a cell is 32 pixels high and the panel shows 30 frames per second, so 6 lines per second is a step of about 6 pixels per frame, and each step moves the whole scroll region: up to the full 6 MB framebuffer, while the CPU needs about 17 ms just to clear it (board, 20 Dec 2026), twice the render budget. The firmware's virtual offset (mailbox tag `0x00048009`) pans only the whole screen, so it cannot keep a status line or a scroll region's margins still. The DMA engine's 2D mode (`TDMODE`, row lengths and strides; BCM2835 ARM Peripherals, chapter 4; not on the lite channels 7 to 14) can move the region, with the screen rotated as well, while the CPU draws only the new strip. While it scrolls, host output waits in the SSH receive buffer and TCP flow control slows the host, as the VT100 used XOFF. Speeds above 6 lines per second can be a setting; later DEC terminals offered some (to be checked in their manuals).
8. Other links: USB serial adapters, USB Ethernet (CDC-ECM), telnet and raw TCP, maybe Wi-Fi dongles.
9. kitty extras: hyperlinks (OSC 8), underline styles, notifications, and other protocol pieces. Audio: the power-on beep and an audible bell, through PWM audio on the 3.5 mm jack (simpler) or HDMI audio if the panel’s driver board has a speaker.
10. Updates without card swaps: a small first-stage loader verifies an Ed25519-signed `kernel.img` downloaded from the setup menu, keeps the previous image, and falls back to it if the new one fails to boot.
11. Composite video (the Model B's RCA output): 80x25 on a 640x400 framebuffer and 40x25 on 320x400, both with Terminus 8x16 scaled by the GPU to PAL or NTSC (`sdtv_mode`), a margin for the TV's overscan, and an optional monochrome mode (`sdtv_disable_colourburst=1`) for a sharper picture. Needs a TV or monitor with composite input for testing.
12. Post-quantum key exchange (mlkem768x25519-sha256) once a vetted ML-KEM implementation is available.

Ideas that are not planned yet live in [ideas.md](ideas.md).

## Test plan

Most code is tested on the Mac before it touches the Pi; the Pi is for USB, Ethernet and display timing, which only the real board can prove.

1. **Desktop harness (Mac).** The terminal core, renderer and setup menu build as a normal Rust app that draws into a `minifb` window and talks to a local shell over a PTY. Escape-sequence tests use `vttest` and recorded byte streams compared with expected screen snapshots. The harness sets `TERM=xterm-256color`. With `--script FILE --out DIR` it runs headless: a script starts a program, types into it and saves screen snapshots (text and PNG), so vttest runs need no one at the keyboard.
2. **QEMU `raspi1ap` (Mac).** [QEMU](https://qemu.readthedocs.io/en/master/system/arm/raspi.html) (11.2.0, Dec 2026) emulates a Model A+ with 512 MB: the ARM1176 core, UART, system timer, RNG, SD host, DMA, mailbox framebuffer and the DWC2 USB host. Use it for boot, MMU and cache setup and the framebuffer; USB keyboard input on `raspi1ap` is still to be confirmed. It has no Ethernet (no LAN9512), so Ethernet is tested on the real board only.
3. **Real Pi 1 Model B.** Elgato 4K capture card on the HDMI output to see and record the screen (photos of the panel work in the meantime); Ethernet cable to the Mac’s USB network adapter with a DHCP server and an SSH server on the Mac (macOS Internet Sharing or a small `dnsmasq`); Wireshark on the Mac side to watch DHCP and SSH traffic.
4. **Logs.** A 3.3 V USB-serial cable (FTDI or CP2102, under 10 EUR) gives boot and USB driver logs on GPIO 14/15. Until one is connected, log to an on-screen debug pane and to UDP syslog once the network is up.
5. **Kernel loading.** Copy `kernel.img` to the SD card by hand at first. Later, a small network boot loader over TFTP or HTTP from the Mac cuts the card-swap loop.

Each milestone ends with a short video from the capture card showing the feature on the real panel.

## Security model

Running without an operating system removes a lot of code and whole classes of bugs, but not the need for updates.

- **Gone:** a general-purpose kernel, unused drivers, daemons, a shell, a package manager and system libraries. VTS1176 is a client only and opens no listening ports, so there are no network services to attack. There are no users or processes, so there is no privilege escalation, and no distribution patches for code we never run.
- **Still exposed:** our own code that takes untrusted input. The network stack (TCP/IP, DHCP) receives packets from anyone on the LAN. The SSH protocol and crypto layer: flaws keep being found in the protocol itself, not only in implementations (Terrapin, CVE-2023-48795, fixed by the "strict kex" extension on both sides). The terminal parser processes whatever the host sends, including a hostile file shown with `cat`. Also the USB stack, later decoders (PNG for kitty graphics, fonts from the SD card), and the closed Broadcom firmware that loads the image.
- **The outside world moves:** SSH servers change default algorithms and retire old ones. A terminal that is never updated will sooner or later fail to connect to new hosts. This is why signed updates from the setup menu are a milestone.
- **What helps:** Rust removes most memory-safety bugs, which are the bulk of CVEs in C code. The code base is small and fully ours to review. Parsers (network, SSH, terminal) are fuzzed on the Mac in the desktop harness before they reach the Pi.
- **What is missing compared with an OS:** isolation. A parser bug can take over the whole device, as there are no processes or privileges to contain it. The MMU permissions (code read-only, everything else execute-never, stack guard pages, see Memory under Architecture) block the classic inject-and-execute attacks at almost no cost.

## Top risks

USB is the risk that decides the project: until the DWC2 host, hub and LAN9512 drivers work, there is no keyboard and no network.

| Risk | Why it is hard | Mitigation |
| --- | --- | --- |
| DWC2 USB host on BCM2835 | The controller needs software-driven split transactions for low- and full-speed devices behind the high-speed hub, and has known errata | Small USB core of our own from the Synopsys documentation, FreeBSD `dwc_otg.c` (BSD-2) and Plan 9 `usbdwc.c` (MIT) as references; try the keyboard in QEMU first |
| LAN9512 Ethernet | No permissive Rust driver; Linux driver is GPL | Write it from the Microchip datasheet, with FreeBSD `if_smsc.c` (BSD-2) as reference |
| Rust on ARMv6 bare metal | `armv6-none-eabihf` is Tier 3: nightly toolchain, `-Zbuild-std=core,alloc`, few users; most Pi Rust tutorials target 64-bit Pi 3/4 | Pin a nightly version; keep startup assembly small; fall back to `armv5te-none-eabi` if codegen breaks |
| SSH crypto speed | Key exchange and ciphers on a 700 MHz ARM11 without crypto instructions may make connecting slow; HACL\*’s portable Curve25519 uses a slower 128-bit fallback on 32-bit | Benchmark early (an estimate of a few hundred milliseconds per handshake is unmeasured); offer only chacha20-poly1305, curve25519-sha256 and ssh-ed25519, which every current OpenSSH supports |
| sunset fork | Upstream uses Rust crypto crates across five files plus helpers; upstream keeps moving (ML-DSA, P-256 host keys in Dec 2026) | One small `vts-crypto` crate behind the fork’s crypto calls; trim algorithms; merge upstream regularly |
| Display mode on the iPad panel | The driver board may refuse low refresh rates at 2048x1536 | Resolved on 19 Dec 2026: 1536x2048 at 30 Hz and 24 Hz work natively; 768x1024 at 60 Hz with clean 2x scaling is the fallback |
| Rendering speed | A 700 MHz ARM11 cannot redraw 3 million pixels per keystroke | Dirty-cell rendering, pre-rendered glyph atlas, DMA for scrolling |
| SD card and FAT | Needs an EMMC host driver and a FAT32 layer before config can be read | Hard-coded defaults until the SD driver lands; FreeBSD `bcm2835_sdhci.c` and `msdosfs` as references for our own driver and FAT32 |

## Open questions

- [ ] C compiler for HACL\*: which clang builds the vendored C reproducibly for `armv6-none-eabihf` (the Rust toolchain ships none).
- [ ] Board revision of the test Pi (0002 or 0003 for rev 1), read with the get-board-revision mailbox tag.
- [x] Whether a RAM word survives a watchdog reset: yes, both copies of the reset note survive (board, 19 Dec 2026). RAM can also survive a short power-off, so a valid note does not prove there was no power-off.
- [ ] Whether `hdmi_blanking=1` puts this panel into standby.

Decided 19 Dec 2026: the terminal state is the `alacritty_terminal` fork (spike in the desktop harness); the USB host stack is our own small core; the test host is the Mac with Remote Login; the first keyboard is a plain one without backlight.

## Sources

Checked on 18 and 19 Dec 2026.

- [Rust platform support: armv6-none-eabi](https://doc.rust-lang.org/rustc/platform-support/armv6-none-eabi.html)
- [sunset SSH](https://github.com/mkj/sunset), its [Cargo.toml](https://raw.githubusercontent.com/mkj/sunset/main/Cargo.toml) and [LICENSE (0BSD)](https://raw.githubusercontent.com/mkj/sunset/main/LICENSE)
- [OpenSSH release notes](https://www.openssh.org/releasenotes.html) (10.0 default ML-KEM hybrid, 10.1 and 10.6 `WarnWeakCrypto`)
- [HACL\* (Apache-2.0, generated C also MIT)](https://github.com/hacl-star/hacl-star) and [Monocypher news](https://monocypher.org/news)
- [smoltcp](https://github.com/smoltcp-rs/smoltcp) (0BSD, CHANGELOG for SLAAC)
- [vte](https://github.com/alacritty/vte), [alacritty\_terminal](https://crates.io/crates/alacritty_terminal), [avt](https://github.com/asciinema/avt)
- [fontdue](https://github.com/mooman219/fontdue), [DejaVu licence](https://dejavu-fonts.github.io/License.html), [Noto Emoji](https://github.com/googlefonts/noto-emoji)
- [FreeBSD 15.0 release notes](https://www.freebsd.org/releases/15.0R/relnotes/), [FreeBSD if\_smsc.c](https://raw.githubusercontent.com/freebsd/freebsd-src/main/sys/dev/usb/net/if_smsc.c) and [dwc\_otg.c](https://raw.githubusercontent.com/freebsd/freebsd-src/main/sys/dev/usb/controller/dwc_otg.c)
- [ARM1176JZF-S Technical Reference Manual](https://documentation-service.arm.com/static/5e8e294efd977155116a6ca3) (MMU, XN, memory types)
- [Raspberry Pi mailbox property interface](https://github.com/raspberrypi/firmware/wiki/Mailbox-property-interface), [legacy config.txt options](https://www.raspberrypi.com/documentation/computers/legacy_config_txt.html), [revision codes](https://www.raspberrypi.com/documentation/computers/raspberry-pi.html)
- [RUSTSEC-2026-0260](https://rustsec.org/advisories/RUSTSEC-2026-0260)
- [QEMU Raspberry Pi boards](https://qemu.readthedocs.io/en/master/system/arm/raspi.html) and [QEMU download page](https://www.qemu.org/download/)
- [Microchip LAN9512 product page](https://www.microchip.com/en-us/product/lan9512)
