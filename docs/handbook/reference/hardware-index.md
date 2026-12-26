# Hardware index

This page lists the facts and tricks of the hardware that shape the code of this project. Use it when you meet a strange line, such as a write of 1 that clears something, and want to know the reason. The second half is a reference: the memory map, the registers that the kernel uses, and the interrupt numbers.

*Taught in* leads to the chapter that explains the point. *In the code* is the clearest place in release v0.2.0, not the only one. *Document* gives the short name and the place in the text. The [page of sources](sources.md) explains the short names and has the links. "FreeBSD" means that no manual describes the point and that the project took it from a FreeBSD driver. "Project" means that only the project's own comments, brief or tests support it.

## Processor and start

| Fact or trick | What it means | Taught in | In the code | Document |
| --- | --- | --- | --- | --- |
| Start at `0x8000` | The firmware copies `kernel.img` to this address and jumps to its first byte. | [6](../06-power-on.md) | [`link.ld`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/link.ld#L27-L46) | Raspberry Pi, `kernel_address` |
| One stack for each mode | Each mode of the processor has its own `sp`, so each needs a stack before anything can go wrong. | [6](../06-power-on.md#the-first-65-lines) | [`start.s`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/start.s#L16-L29) | TRM 2.9 |
| RAM is not empty | RAM survives a restart. The start clears `.bss`, and it clears the stacks and the heap because old keys may be there. | [6](../06-power-on.md#the-first-65-lines), [10](../10-heap.md#clear-test-hand-over) | [`start.s`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/start.s#L31-L47), [`Free::clear`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/heap.rs#L193-L208) | Project |
| The floating-point unit is off | Two steps switch it on. Until then each of its instructions is a fault. | [6](../06-power-on.md#the-first-65-lines) | [`start.s`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/start.s#L49-L57) | TRM p. 3-51 |
| Movable vector table | One processor register holds the address of the table of emergencies, so address 0 can stay read-only. | [8](../08-interrupts-and-time.md#the-way-of-an-interrupt), [9](../09-faults-and-watchdog.md) | [`exceptions::init`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs#L28-L42) | TRM 3.2.43 |
| Return addresses differ | The saved address is 4 too large after an interrupt, and 8 too large after a data abort. | [8](../08-interrupts-and-time.md#the-way-of-an-interrupt), [9](../09-faults-and-watchdog.md) | [`vectors.s`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s#L34-L48) | TRM Table 2-8 |
| A look into another mode | The fault handler changes its mode for a moment to read the stack pointer of the code that failed. | [9](../09-faults-and-watchdog.md) | [`fatal_common`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s#L109-L128) | TRM 2.9 |
| Late faults | A write may fail long after its instruction has finished. The first such fault after the start may even be from the time before the kernel. | [9](../09-faults-and-watchdog.md#late-faults) | [`unmask_aborts`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s#L72-L107) | TRM pp. 2-46 to 2-47 |
| Fault registers | They say why an access failed, and at which address. | [9](../09-faults-and-watchdog.md) | [`exceptions.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs#L161-L191) | TRM 3.2.17 to 3.2.21 |

## Memory and caches

| Fact or trick | What it means | Taught in | In the code | Document |
| --- | --- | --- | --- | --- |
| No data cache without the MMU | The address table is needed for speed, even if no address is changed. | [7](../07-memory-and-caches.md) | [`mmu::init`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L131-L145) | TRM 6.4 |
| The identity map | Each address leads to itself. The map is used for the labels on it, such as "never run code from here". | [7](../07-memory-and-caches.md#the-map-of-the-terminal) | [`regions`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L80-L129) | TRM 6.4 |
| Nothing under the stack | An unmapped page turns a stack that is too deep into a fault with an address. | [9](../09-faults-and-watchdog.md#the-guard-under-the-stack) | [`link.ld`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/link.ld#L63-L83) | Project |
| Lines of 32 bytes | The cache knows no smaller piece. A shared buffer begins at such a line and fills whole lines. | [7](../07-memory-and-caches.md#caches-two-truths-about-one-address) | [`CACHE_LINE`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L17-L19) | TRM p. 7-3 |
| Clean before a device reads | The new data may be only in the cache. | [7](../07-memory-and-caches.md#caches-two-truths-about-one-address) | [`clean_dcache`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L29-L40) | TRM pp. 3-71 to 3-77 |
| Invalidate before the processor reads | The cache may hold an old copy of what the device has replaced. | [7](../07-memory-and-caches.md#caches-two-truths-about-one-address) | [`invalidate_dcache`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L42-L59) | TRM pp. 3-71 to 3-77 |
| Clean even before receiving | A changed line that the cache writes back later would destroy what the device has written. | [7](../07-memory-and-caches.md), [15b](../15b-usb-controller.md) | [`usb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L437-L439) | Project |
| A write does not fill the cache | A store to an address that is not in the cache goes past it. | [7](../07-memory-and-caches.md), [12](../12-framebuffer.md) | [`copy_bursts`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L66-L102) | TRM p. 6-16 |
| Eight words at once | One instruction stores eight registers. On the board this fills the picture about four times as fast as single words. | [12](../12-framebuffer.md#hardware-note-why-eight-words-at-once) | [`copy_bursts`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L66-L102) | TRM 7.6, 8.5.31; Project |
| Barriers between devices | Answers from two devices may arrive in the wrong order. So the functions through which the rest of the program reaches a device begin and end with a barrier. | [7](../07-memory-and-caches.md#where-the-barriers-stand) | [`disable`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/irq.rs#L83-L88), [`dmb`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L5-L15) | Datasheet 1.3 |
| Two numbers for one place | The processor's RAM address and the device's address for the same byte differ by `0x4000_0000`. | [7](../07-memory-and-caches.md#hardware-note-two-numbers-for-one-place) | [`mailbox.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L31-L44) | Datasheet 1.2; firmware wiki |

## Devices in general

| Fact or trick | What it means | Taught in | In the code | Document |
| --- | --- | --- | --- | --- |
| Device registers at addresses | Reading and writing certain addresses controls a device. | [3](../03-the-machine.md#the-idea), [5](../05-rust-without-a-system.md#one-register-in-five-versions) | [`mmio.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmio.rs#L5-L42) | Datasheet 1.2.3 |
| `7E` becomes `20` | The datasheet prints other addresses than the processor uses. | [3](../03-the-machine.md#hardware-note-the-address-in-the-datasheet-is-not-the-address-in-the-code) | [`PERIPHERAL_BASE`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmio.rs#L5-L9) | Datasheet p. 6 |
| Read, modify, write | One field of a shared register is changed without harming the others. | [3](../03-the-machine.md#writing-a-field-by-hand) | [`led::init`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/led.rs#L26-L32) | Datasheet p. 92 |
| Separate registers to set and to clear | One write changes one GPIO; nothing has to be read before. | [3](../03-the-machine.md#hardware-note-one-register-to-set-another-to-clear) | [`led::toggle`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/led.rs#L34-L41) | Datasheet p. 95 |
| Write 1 to clear | A bit that reports an event is wiped by writing a 1 to it. | [8](../08-interrupts-and-time.md), [15b](../15b-usb-controller.md#hardware-note-a-bit-that-you-clear-by-writing-1) | [`on_interrupt`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L119-L126) | Datasheet p. 172 |
| Writing back what you read switches the port off | In the USB port register one bit means "enabled" when read and "disable" when written as 1. | [15b](../15b-usb-controller.md#hardware-note-a-bit-that-you-clear-by-writing-1) | [`hprt::keep`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs#L137-L154) | Cyclone V manual; FreeBSD |
| A password in each write | Every write to the watchdog carries `0x5a` in the top byte, as in the driver of FreeBSD. The datasheet does not describe these registers. | [9](../09-faults-and-watchdog.md#the-watchdog) | [`wdog.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/wdog.rs#L50-L54) | FreeBSD |
| A pause after each write | Two quick writes to the card controller can lose one of them. | [18](../18-sd-and-fat.md#hardware-note-the-pause-after-each-write) | [`set`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sd/src/lib.rs#L404-L409) | Project |
| Each wait has an end | A broken device must not stop the kernel, so each loop that polls has a limit. | [3](../03-the-machine.md#how-the-processor-learns-that-something-has-happened), [15b](../15b-usb-controller.md) | [`wait_clear`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/uart.rs#L40-L49) | Project |
| Queues in hardware | The serial port takes up to 16 bytes at once, and the loop goes on while they are sent. | [3](../03-the-machine.md#time-what-fits-into-16-milliseconds) | [`write_ready`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/uart.rs#L82-L96) | Datasheet p. 175 |

## Interrupts and time

| Fact or trick | What it means | Taught in | In the code | Document |
| --- | --- | --- | --- | --- |
| No ranking of interrupts | The controller only shows who has rung. Software decides who is first. | [8](../08-interrupts-and-time.md#the-way-of-an-interrupt) | [`next_pending`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/intc.rs#L76-L103) | Datasheet pp. 109 to 114 |
| Shortcut bits | Some sources appear in the first register directly, others only behind a "look there" bit. | [8](../08-interrupts-and-time.md#the-way-of-an-interrupt) | [`SHORTCUTS`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/intc.rs#L44-L57) | Datasheet pp. 113 to 114 |
| A 64-bit clock in two halves | High, low, high again: if the high half has changed, the low one wrapped in between. | [8](../08-interrupts-and-time.md#time) | [`counter`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L96-L108) | Datasheet ch. 12 |
| An alarm in the past | The timer compares for equality. An alarm that is set too late would go off only after 71 minutes. | [8](../08-interrupts-and-time.md#time) | [`missed`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/systimer.rs#L35-L40) | Datasheet ch. 12 |
| Sleep with the bell masked | The sleep instruction wakes for a masked interrupt too. So no signal is lost between the check and the sleep. | [8](../08-interrupts-and-time.md#time) | [`sleep_unless`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L148-L178) | TRM p. 3-85 |
| Two of four alarms are taken | Alarms 0 and 2 are left to the graphics processor. | [8](../08-interrupts-and-time.md#hardware-note-which-number-belongs-to-whom) | [`timer.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L1-L5) | FreeBSD |
| The clock is tested first | The kernel checks at the start that the alarm works before it relies on it. | [8](../08-interrupts-and-time.md#time) | [`timer::init`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L57-L83) | Project |

## Restart

| Fact or trick | What it means | Taught in | In the code | Document |
| --- | --- | --- | --- | --- |
| Watchdog | A countdown restarts the machine unless the main loop winds it up again. | [9](../09-faults-and-watchdog.md#the-watchdog) | [`kick and arm`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/watchdog.rs#L45-L64) | FreeBSD |
| Restart through the watchdog | The kernel restarts the board by setting a very short countdown. | [9](../09-faults-and-watchdog.md#the-watchdog) | [`restart`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/watchdog.rs#L66-L74) | FreeBSD |
| Power-on or restart? | One bit of the reset status was set after a power-on and clear after a restart. An earlier reading showed it set after both, so it is a hint and no proof. | [9](../09-faults-and-watchdog.md#the-reset-note) | [`is_power_on`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/wdog.rs#L88-L95) | Project: seen on the board |
| A letter to the next life | RAM keeps its content during a restart, so the reason for the restart can be left there, in two copies. | [9](../09-faults-and-watchdog.md#the-reset-note) | [`note.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/note.rs#L1-L18) | Project |

## Graphics processor and display

| Fact or trick | What it means | Taught in | In the code | Document |
| --- | --- | --- | --- | --- |
| Mailbox | The kernel puts a form in memory and hands its address to the firmware, which fills in the answer. | [7](../07-memory-and-caches.md#the-mailbox-all-of-it-in-one-call) | [`mailbox::call`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L74-L114) | Firmware wiki |
| Four spare bits | A form begins at a multiple of 16, so the low four bits of its address are free for the channel number. | [7](../07-memory-and-caches.md#the-mailbox-all-of-it-in-one-call) | [`Shared`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L59-L68) | Firmware wiki |
| The picture is memory | A write to the framebuffer appears on the display without a further command. | [12](../12-framebuffer.md) | [`Framebuffer::put`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L221-L231) | Firmware wiki |
| The row is longer than the picture | The distance from one row to the next (*pitch*) is given by the firmware and must not be calculated from the width. | [12](../12-framebuffer.md#asking-for-the-framebuffer) | [`init_virtual`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L66-L109) | Firmware wiki |
| Two bytes for one pixel | 5 bits of red, 6 of green, 5 of blue. | [12](../12-framebuffer.md) | [`rgb565`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L63-L67) | No standard found |
| Two pages | The buffer has room for two pictures. Moving the visible part shows the finished one. | [14](../14-renderer.md#never-show-half-a-picture) | [`set_offset`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L128-L133) | Firmware wiki |
| The page is not free yet | After the move, the display still reads the old page for a while. | [14](../14-renderer.md#hardware-note-the-page-that-is-not-free-yet) | [`MOVE_US`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/display.rs#L11-L14) | Project |

## USB and network

| Fact or trick | What it means | Taught in | In the code | Document |
| --- | --- | --- | --- | --- |
| Only the host speaks first | A keyboard or a mouse never reports by itself. It is asked every few milliseconds. | [15](../15-usb.md#the-idea) | [`interval_us`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L2162-L2169) | USB 2.0, 4.4 |
| "Not now" is not an error | NAK is the usual answer of a keyboard or mouse on which nothing has changed. | [15](../15-usb.md) | [`usb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L305-L312) | USB 2.0, 8.4.5 |
| Two colours of packets | DATA0 and DATA1 take turns, so a repeated packet is recognised. | [15](../15-usb.md#the-trick-with-two-colours) | [`Pid::after`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L75-L97) | USB 2.0, 8.6 |
| The controller reads the RAM itself | It is given a bus address, and the buffer belongs to it until it has finished. | [15b](../15b-usb-controller.md#filling-in-the-form) | [`start`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L400-L464) | Datasheet ch. 15 |
| Split transactions | A fast hub takes a question for a slow keyboard, and the host fetches the answer later. | [16](../16-usb-host-driver.md#split-transactions-how-a-fast-hub-talks-to-a-slow-keyboard) | [`on_alarm`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L323-L338) | USB 2.0, 11.14 |
| A question in disguise | A question to a keyboard or mouse behind a hub is sent as a control transfer, because its answer then waits in the hub. | [16](../16-usb-host-driver.md#hardware-note-a-question-in-disguise) | [`hcchar`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs#L204-L218) | FreeBSD |
| A photograph, not an event | The report of a keyboard says which keys are down. Two reports are compared to find what was pressed. | [17](../17-keyboard.md#from-photographs-to-events) | [`BootKeyboard::report`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid.rs#L30-L70) | HID 1.11, App. B |
| Too many keys | The code 1 in the report means "I cannot tell". The old state is kept. | [17](../17-keyboard.md#from-photographs-to-events) | [`ROLL_OVER`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid.rs#L17-L19) | HID 1.11, App. F |
| A report descriptor | A device describes its reports in a small language of items, which the driver reads for mice. | [17b](../17b-mouse.md#a-description-in-small-steps) | [`from_descriptor`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L74-L94), [`Parser::item`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L180-L228) | HID 1.11, 5.4 and 6.2.2 |
| No wheel in the boot protocol | The fixed report of a mouse has buttons and movement. A wheel is only certain in the report that the descriptor describes. | [17b](../17b-mouse.md#the-simple-format-has-no-wheel) | [`MouseReport::BOOT`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L64-L72) | HID 1.11, App. B.2 |
| Which reports, the device is told | The driver orders the report protocol or the boot protocol, to match the format that it will read. | [17b](../17b-mouse.md#the-question-to-the-device) | [`mouse_descriptor`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1670-L1680) | HID 1.11, 7.2.6 |
| Several frames in one transfer | The Ethernet adapter packs frames together, each with a status word in front. | [16b](../16b-ethernet-over-usb.md#frames-that-come-in) | [`next_frame`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lan95xx.rs#L492-L516) | LAN950x pp. 26, 45 |
| The adapter does not know its address | The Ethernet (MAC) address comes from the firmware, through the mailbox. | [16b](../16b-ethernet-over-usb.md#waking-the-chip-a-program-made-of-data) | [`mac_address`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L194-L207) | LAN9512 p. 18; firmware wiki |

## SD card and random numbers

| Fact or trick | What it means | Taught in | In the code | Document |
| --- | --- | --- | --- | --- |
| One set of wires, two controllers | GPIO 48 to 53, which lead to the card slot, are switched to the controller that the kernel uses, by their function fields. | [18](../18-sd-and-fat.md#getting-to-know-a-card) | [`sd.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/sd.rs#L27-L35) | Project: the datasheet lists these pins only as internal |
| The clock is stopped first | The divider of a clock must not change while the clock runs. | [18](../18-sd-and-fat.md) | [`set_clock`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sd/src/lib.rs#L411-L419) | Project |
| Bytes or blocks | Older cards count addresses in bytes, larger ones in blocks of 512 bytes. | [18](../18-sd-and-fat.md#getting-to-know-a-card) | [`send`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sd/src/lib.rs#L456-L461) | SD 3.01 |
| Bits marked "reserved" | The kernel sets power bits that the datasheet calls reserved. | [18](../18-sd-and-fat.md) | [`POWER_3V3`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sd/src/regs.rs#L40-L45) | FreeBSD |
| Random numbers from a device | The generator is started, then asked whether a word is ready. | [21](../21-cryptography.md) | [`rng.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/rng.rs#L54-L67) | FreeBSD |

## The memory map

These are the addresses as the ARM core uses them. The numbers in the first group depend on the build; the names are those of the linker script. The code is [`regions`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L80-L129) and [`link.ld`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/link.ld#L19-L103). On the project's board the ARM core has 192 MiB of the RAM, and the graphics processor has 64 MiB.

| From | To | What is there | Label in the map |
| --- | --- | --- | --- |
| `0x0000_0000` | `0x0000_8000` | start parameters of the firmware | read-only |
| `0x0000_8000` | `__text_end` | program code | read-only, may run |
| `__text_end` | `__rodata_end` | constants, fonts | read-only |
| `__rodata_end` | `__stacks_start` | statics (`.data`, `.bss`) | data |
| `__stacks_start` | `__kernel_end` | four stacks, with a guard under each | data; guards unmapped |
| `__kernel_end` | `0x0100_0000` | free, but for two copies of the reset note at 8 MiB and 12 MiB | data |
| `0x0100_0000` | end of the ARM core's RAM | heap | data |
| start of the graphics processor's RAM | its end | firmware and framebuffer | uncached |
| `0x2000_0000` | `0x2100_0000` | device registers | device |
| everything else | | nothing | unmapped: an access is a fault |

The four stacks, from low to high addresses:

| Stack for | Size | Guard below it |
| --- | --- | --- |
| undefined instruction, and FIQ | 4 KiB | 4 KiB |
| abort | 4 KiB | 4 KiB |
| interrupt | 8 KiB | 4 KiB |
| supervisor: the kernel itself | 64 KiB | 32 KiB |

## Device registers that the kernel uses

The address of a register is the base of its block plus the offset. The base is the one that the ARM core uses. Only the registers that appear in the code are listed; the devices have more.

| Block | Base | Code | Document |
| --- | --- | --- | --- |
| System timer | `0x2000_3000` | [`timer.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L15-L24) | Datasheet ch. 12 |
| Interrupt controller | `0x2000_b000` | [`intc.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/intc.rs#L22-L35) | Datasheet ch. 7 |
| Mailbox | `0x2000_b880` | [`mailbox.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L14-L23) | Firmware wiki |
| Power management, with the watchdog | `0x2010_0000` | [`wdog.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/wdog.rs#L38-L48) | FreeBSD |
| Random numbers | `0x2010_4000` | [`rng.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/rng.rs#L36-L52) | FreeBSD |
| GPIO | `0x2020_0000` | [`led.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/led.rs#L16-L20), [`sd.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/sd.rs#L27-L35) | Datasheet ch. 6 |
| Serial port (PL011) | `0x2020_1000` | [`uart.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/uart.rs#L9-L27) | Datasheet ch. 13; PL011 |
| Card controller (EMMC) | `0x2030_0000` | [`regs.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sd/src/regs.rs#L5-L20) | Datasheet ch. 5 |
| USB controller (DWC2) | `0x2098_0000` | [`dwc2.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs#L42-L87) | Datasheet ch. 15; Cyclone V manual; FreeBSD |

### System timer

| Offset | Name | Used for |
| --- | --- | --- |
| `0x00` | `CS` | which alarms have gone off; write 1 to clear |
| `0x04`, `0x08` | `CLO`, `CHI` | the time, low and high half |
| `0x10` | `C1` | alarm for the second half of a split transaction |
| `0x18` | `C3` | alarm that wakes the main loop |

### Interrupt controller

| Offset | Name | Used for |
| --- | --- | --- |
| `0x200` | basic pending | first look: who has rung |
| `0x204`, `0x208` | pending 1 and 2 | sources 0 to 31 and 32 to 63 |
| `0x20c` | FIQ control | the fast interrupt stays off |
| `0x210`, `0x214`, `0x218` | enable 1, enable 2, enable basic | a 1 switches a source on |
| `0x21c`, `0x220`, `0x224` | disable 1, disable 2, disable basic | a 1 switches a source off |

### Mailbox

| Offset | Name | Used for |
| --- | --- | --- |
| `0x00` | read | the answer: address and channel |
| `0x18` | status | bit 31: full; bit 30: empty |
| `0x20` | write | the question: address and channel |

### Power management and random numbers

| Block | Offset | Name | Used for |
| --- | --- | --- | --- |
| Power | `0x1c` | `RSTC` | what happens when the time is up |
| Power | `0x20` | `RSTS` | reason of the last reset; only read |
| Power | `0x24` | `WDOG` | the time left, in units of 1/65,536 second |
| Random | `0x00` | control | bit 0 starts the generator |
| Random | `0x04` | status | top byte: number of words that are ready |
| Random | `0x08` | data | the next word |

### GPIO

| Offset | Name | Used for |
| --- | --- | --- |
| `0x04` | `GPFSEL1` | function of GPIO 10 to 19: serial port (14, 15) and lamp (16) |
| `0x10`, `0x14` | `GPFSEL4`, `GPFSEL5` | function of GPIO 40 to 53: SD card (48 to 53) |
| `0x1c`, `0x28` | `GPSET0`, `GPCLR0` | switch a GPIO from 0 to 31 to high, or to low |

### Serial port

| Offset | Name | Used for |
| --- | --- | --- |
| `0x00` | `DR` | a byte to send |
| `0x18` | `FR` | bit 3: busy; bit 5: queue full |
| `0x24`, `0x28` | `IBRD`, `FBRD` | speed: whole and fractional part of the divider |
| `0x2c` | `LCRH` | 8 bits per character, queue on |
| `0x30` | `CR` | port, sender and receiver on |
| `0x38`, `0x44` | `IMSC`, `ICR` | all interrupts off, and old ones cleared |

### Card controller

| Offset | Name | Used for |
| --- | --- | --- |
| `0x04` | `BLKSIZECNT` | size and number of blocks |
| `0x08`, `0x0c` | `ARG1`, `CMDTM` | argument and command; writing the command starts it |
| `0x10` | `RESP0` | the card's answer (four registers) |
| `0x20` | `DATA` | the data, word by word |
| `0x24` | `STATUS` | whether a command or data are under way |
| `0x28`, `0x2c`, `0x3c` | `CONTROL0`, `CONTROL1`, `CONTROL2` | width, power, clock, reset |
| `0x30` | `INTERRUPT` | what has happened; write 1 to clear |
| `0x34`, `0x38` | `IRPT_MASK`, `IRPT_EN` | which events are recorded, and which would interrupt |

### USB controller

| Offset | Name | Used for |
| --- | --- | --- |
| `0x008` | `GAHBCFG` | main switch for interrupts and direct memory access |
| `0x00c` | `GUSBCFG` | play the host |
| `0x010` | `GRSTCTL` | reset, empty the queues |
| `0x014`, `0x018` | `GINTSTS`, `GINTMSK` | what has happened; what may interrupt |
| `0x024`, `0x028`, `0x100` | `GRXFSIZ`, `GNPTXFSIZ`, `HPTXFSIZ` | sizes of the three queues |
| `0x040`, `0x048`, `0x04c` | `GSNPSID`, `GHWCFG2`, `GHWCFG3` | what kind of controller this is |
| `0x400`, `0x408` | `HCFG`, `HFNUM` | clock of the port; number of the current frame |
| `0x414`, `0x418` | `HAINT`, `HAINTMSK` | which channels have rung, and which may |
| `0x440` | `HPRT` | the port: device present, reset, power |
| `0xe00` | `PCGCCTL` | clocks of the controller on |
| `0x500` + 32 × *n* | channel *n* | `HCCHAR` +`0x00`, `HCSPLT` +`0x04`, `HCINT` +`0x08`, `HCINTMSK` +`0x0c`, `HCTSIZ` +`0x10`, `HCDMA` +`0x14` |

## Interrupt numbers

| Number | Source | Used for | Code |
| --- | --- | --- | --- |
| 1 | system timer, alarm 1 | second half of a split transaction | [`ALARM_IRQ`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L34-L35) |
| 3 | system timer, alarm 3 | end of the sleep in the main loop | [`timer::IRQ`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L26-L32) |
| 9 | USB controller | a channel has stopped | [`usb::IRQ`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L27-L28) |

The datasheet's table of sources has empty entries for these three numbers. The [page of sources](sources.md#what-is-not-documented-in-public) says where they come from.

## Registers of the system coprocessor

The processor has a group of registers for its own set-up. They are reached with the instructions `mrc` (read) and `mcr` (write), and the four numbers name the register. Short names in the last column are places in the TRM.

| Numbers | What it is | Used in | TRM |
| --- | --- | --- | --- |
| `c0, c0, 1` | type and size of the caches | [`cache_type`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L157-L173) | 3.2 |
| `c1, c0, 0` | control register: MMU, caches, branch prediction | [`enable`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L147-L200) | 3.2.7 |
| `c1, c0, 1` | auxiliary control, only read | [`auxiliary_control`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L146-L155) | 3.2 |
| `c1, c0, 2` | access to the floating-point unit | [`start.s`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/start.s#L49-L57) | p. 3-51 |
| `c2, c0, 0` and `c2, c0, 2` | where the address table is | [`enable`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L177-L190) | 3.2.13 |
| `c3, c0, 0` | whether the rights in the table are checked | [`DACR`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L165-L167) | 3.2.16 |
| `c5, c0, 0` and `c5, c0, 1` | reason of a data or instruction fault | [`exceptions.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs#L161-L191) | 3.2.17, 3.2.18 |
| `c6, c0, 0` and `c6, c0, 2` | address of a data or instruction fault | [`exceptions.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs#L161-L191) | 3.2.20, 3.2.21 |
| `c7, c0, 4` | sleep until an interrupt | [`wait_for_interrupt`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L201-L208) | p. 3-85 |
| `c7, c5, 4` | forget instructions that were fetched early | [`enable`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L190) | p. 3-79 |
| `c7, c5, 6` and `c7, c7, 0` | empty the branch memory and both caches | [`enable`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L179-L180) | pp. 3-71 to 3-77 |
| `c7, c6, 1` | invalidate one line | [`invalidate_dcache`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L42-L59) | pp. 3-71 to 3-77 |
| `c7, c10, 1` and `c7, c10, 0` | clean one line, or the whole data cache | [`clean_dcache`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L29-L40), [`clean_whole_dcache`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L138-L144) | pp. 3-71 to 3-77 |
| `c7, c10, 5` and `c7, c10, 4` | barriers: keep the order (DMB), wait until finished (DSB) | [`dmb and dsb`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L5-L27) | pp. 3-83 to 3-85 |
| `c8, c7, 0` | forget remembered address translations | [`enable`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L181) | 3.2 |
| `c12, c0, 0` | address of the vector table | [`exceptions::init`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs#L28-L42) | 3.2.43 |

## Mailbox tags

A *tag* is the number of a question to the firmware. The framebuffer's tags are in [`fb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L11-L22).

| Tag | Question | Code |
| --- | --- | --- |
| `0x0001_0003` | Ethernet address of the board | [`mac_address`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L194-L207) |
| `0x0001_0005`, `0x0001_0006` | RAM of the ARM core and of the graphics processor | [`memory_split`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L140-L175) |
| `0x0002_8001` | switch on the USB or card controller | [`power_on`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L177-L192) |
| `0x0003_0002`, `0x0003_0047` | speed of a clock: as set, and as measured | [`clock_rate`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L209-L249) |
| `0x0003_0020` | the display's description of itself (EDID) | [`edid.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/edid.rs#L9) |
| `0x0004_0001`, `0x0004_8001` | allocate or release the framebuffer | [`fb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L11-L22) |
| `0x0004_0003`, `0x0004_8003` | size of the picture: ask, set | [`fb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L11-L22) |
| `0x0004_4004`, `0x0004_8004` | size of the buffer: test, set | [`fb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L11-L22) |
| `0x0004_8005`, `0x0004_0008` | bits per pixel; bytes per row | [`fb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L11-L22) |
| `0x0004_0009`, `0x0004_4009`, `0x0004_8009` | visible part: ask, test, set | [`set_offset`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L128-L133) |
| `0x0004_0002` | display output off or on | [`set_off`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L143-L149) |
