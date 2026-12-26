# Sources

This page lists the documents on which this handbook and the project rest. For each one it says what it is good for, and where it is wrong or silent. Read it before you change a number in a driver.

The short names in bold are those of the [hardware index](hardware-index.md). All links lead to the publisher of the document. Where only a copy at a third place could be read, the document is named without a link, and the text says so. The links were checked in December 2026, except those to the web pages of Raspberry Pi, which refuse automatic requests. Their text was read in its public source instead.

## How to use a datasheet

You do not read a datasheet from front to back. For one device, look for four things: the base address, the table of registers, the meaning of each field, and any order of steps that the text demands. Then compare with working code, because datasheets contain errors.

Four habits help:

- **Two sources for each number.** If the datasheet and a working driver agree, trust the number. If they differ, find out why.
- **Read the notes and the small print.** The rule about the order of answers from different devices is one short section of the datasheet. The whole kernel follows it.
- **"Reserved" means "we do not tell you".** It does not mean "without effect".
- **A manual for a similar chip is a hint.** It is not proof for yours.

## The chip and the board

| Short name | Document | Good for | Take care |
| --- | --- | --- | --- |
| **Datasheet** | [BCM2835 ARM Peripherals](https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf), Broadcom, 6 February 2012 | Addresses, timer, interrupts, GPIO, serial port, card controller | Contains errors, see below. Some devices are missing. Prints bus addresses only |
| **PL011** | [PrimeCell UART (PL011) TRM](https://documentation-service.arm.com/static/5e8e36c2fd977155116a90b5), ARM DDI 0183G | The serial port, by the company that designed it | Prefer it to the datasheet for the serial port's interrupts |
| **Raspberry Pi** | Documentation: [`config.txt`](https://www.raspberrypi.com/documentation/computers/config_txt.html), [older options](https://www.raspberrypi.com/documentation/computers/legacy_config_txt.html), [hardware and start](https://www.raspberrypi.com/documentation/computers/raspberry-pi.html), [processors](https://www.raspberrypi.com/documentation/computers/processors.html) | Options of the firmware, `kernel.img`, division of the RAM | The detailed order of the start is written for the BCM2837 of a later board, not for this one. The text was read in its [public source](https://github.com/raspberrypi/documentation) |
| **Firmware wiki** | [Mailboxes](https://github.com/raspberrypi/firmware/wiki/Mailboxes), [access](https://github.com/raspberrypi/firmware/wiki/Accessing-mailboxes), [property interface](https://github.com/raspberrypi/firmware/wiki/Mailbox-property-interface) | Questions to the firmware, framebuffer | The page on access calls itself a draft |
| **Devicetree** | [Devicetree Specification 0.4](https://github.com/devicetree-org/devicetree-specification/releases/download/v0.4/devicetree-specification-v0.4.pdf) | The description of the hardware that a loader may pass on | |

### Known mistakes of the datasheet

Raspberry Pi's documentation says that the datasheet contains errors, and refers to a list kept by the community. That list could not be read for this handbook. The following points were found by comparing the datasheet with itself or with the PL011 manual. The table is therefore not complete.

| Page | Mistake | Correct |
| --- | --- | --- |
| 90 | `GPFSEL0` stands twice in the table of registers | once |
| 91 | refers to section 16.2 | 6.2 is probably meant |
| 116 | the bit that switches the fast interrupt on is marked as read-only | the text on the same register says to set it |
| 173 | the two halves of the time are called read-only and marked as writable | read them only |
| 177 | the base of the serial port is printed as `0x7E20100` | `0x7E20_1000`; one digit is missing |
| 177 | the texts for the receive and the transmit interrupt are exchanged | PL011 manual, 2.8.2 and 2.8.3 |
| 196 to 198 | some registers of the ARM timer have one offset in the table and another in the text | the project does not use this timer |
| 204 | the descriptions of two bits about the USB supply voltage seem to be exchanged | the project does not use them |

## The processor

| Short name | Document | Good for | Take care |
| --- | --- | --- | --- |
| **TRM** | [ARM1176JZF-S Technical Reference Manual](https://documentation-service.arm.com/static/5e8e294efd977155116a6ca3), DDI 0301H | Everything about this core: modes, faults, address tables, caches, barriers | Page 1-4 counts seven modes, page 2-17 eight. One line on page 3-84 gives the synchronisation barrier the name of the memory barrier |
| **ARM ARM** | [ARM Architecture Reference Manual](https://documentation-service.arm.com/static/5f8dacc8f86e16515cdb865a), DDI 0100I, 2005 | The instructions, and the rules common to all processors of this generation | Later editions describe later processors. Barrier instructions with names, for example, do not exist here |

The TRM describes a core that a chip maker can configure. It leaves the size of the caches open. The project's brief gives 16 KB for each of them and 700 MHz for the clock.

## USB, keyboard and network adapter

| Short name | Document | Good for | Take care |
| --- | --- | --- | --- |
| **USB 2.0** | Universal Serial Bus Specification 2.0, USB Implementers Forum. No link: a local copy was read | Transfers, hubs, split transactions, all waiting times | Long. Begin with chapters 4, 5, 8 and 9; chapter 11 for hubs |
| **HID 1.11** | [Device Class Definition for Human Interface Devices 1.11](https://www.usb.org/sites/default/files/hid1_11.pdf), same publisher | Reports of keyboards and mice ([chapters 16](../16-usb-host-driver.md), [17](../17-keyboard.md), [17b](../17b-mouse.md)): report descriptors (5.4, 6.2.2), the choice of protocol (7.2.6), the boot formats (appendix B), an example mouse (E.10) | |
| **HUT** | [HID Usage Tables 1.5](https://www.usb.org/sites/default/files/hut1_5.pdf) | The number of each key ([chapter 17](../17-keyboard.md)); what the values of a mouse mean, sections 4 and 12 ([chapter 17b](../17b-mouse.md)) | The numbers of keys are positions on a US keyboard, not letters |
| **Cyclone V manual** | Cyclone V Hard Processor System TRM, Altera (now Intel), chapter 18. No link: only a copy at a university was read | The best public description of the registers of this family of USB controllers | It describes another chip. Number of channels and defaults differ |
| **LAN9512** | [Data sheet DS00002304A](https://ww1.microchip.com/downloads/en/DeviceDoc/00002304A.pdf), Microchip | What the chip is, and its connections | Does not contain the registers of the Ethernet part |
| **LAN950x** | [Data sheet DS00001875E](https://ww1.microchip.com/downloads/aemDocuments/documents/UNG/ProductDocuments/DataSheets/LAN950x-Data-Sheet-DS00001875.pdf), Microchip | Registers and frame format of the related Ethernet chips | The project relies on the relationship |

## Card, file system and display

| Short name | Document | Good for | Take care |
| --- | --- | --- | --- |
| **SD 3.01** | SD Physical Layer Simplified Specification 3.01, SD Association, 2010. No link: only a copy at a university was read | Commands of the card, and their order | There are newer editions. The public version is shortened |
| **FAT** | Microsoft FAT Specification, 30 August 2005. No link: only a copy at a university was read | Structure of the file system | The partition table is not part of it |
| **E-EDID** | VESA Enhanced EDID Standard, Release A, Revision 2, 2006. No link: only a private copy was read | The block in which a display describes itself | |

## Protocols and terminals

| Document | Good for |
| --- | --- |
| [RFC 826](https://www.rfc-editor.org/rfc/rfc826.txt), [2131](https://www.rfc-editor.org/rfc/rfc2131.txt) | ARP and DHCP |
| [RFC 4861](https://www.rfc-editor.org/rfc/rfc4861.txt), [4862](https://www.rfc-editor.org/rfc/rfc4862.txt), [8106](https://www.rfc-editor.org/rfc/rfc8106.txt), [8200](https://www.rfc-editor.org/rfc/rfc8200.txt) | IPv6, and addresses without a server |
| [RFC 9293](https://www.rfc-editor.org/rfc/rfc9293.txt), [6298](https://www.rfc-editor.org/rfc/rfc6298.txt), [5681](https://www.rfc-editor.org/rfc/rfc5681.txt) | TCP, its timer, and its behaviour in a crowded network |
| [RFC 4251](https://www.rfc-editor.org/rfc/rfc4251.txt), [4252](https://www.rfc-editor.org/rfc/rfc4252.txt), [4253](https://www.rfc-editor.org/rfc/rfc4253.txt), [4254](https://www.rfc-editor.org/rfc/rfc4254.txt) | SSH: overview, login, transport, channels |
| [RFC 7748](https://www.rfc-editor.org/rfc/rfc7748.txt), [8731](https://www.rfc-editor.org/rfc/rfc8731.txt), [8032](https://www.rfc-editor.org/rfc/rfc8032.txt), [8709](https://www.rfc-editor.org/rfc/rfc8709.txt) | Key exchange and signatures |
| OpenSSH: [the cipher](https://raw.githubusercontent.com/openssh/openssh-portable/V_10_0_P1/PROTOCOL.chacha20poly1305), [its additions to SSH](https://raw.githubusercontent.com/openssh/openssh-portable/master/PROTOCOL) | What the RFCs do not contain. The cipher is **not** the one of RFC 8439, although the name is similar |
| [ECMA-48](https://ecma-international.org/wp-content/uploads/ECMA-48_5th_edition_june_1991.pdf) | The form of control sequences |
| [A parser for DEC's terminals](https://vt100.net/emu/dec_ansi_parser) | The parser as a diagram of states. It knows neither UTF-8 nor the colon in colours |
| [XTerm Control Sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html) | What programs of today really send ([chapter 13](../13-escape-sequences-and-grid.md)). ["Mouse Tracking"](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h2-Mouse-Tracking) ([chapter 17b](../17b-mouse.md)); OSC 52, under ["Operating System Commands"](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h3-Operating-System-Commands), and ["Bracketed Paste Mode"](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h2-Bracketed-Paste-Mode) ([chapter 14b](../14b-selecting-and-looking-back.md)) |
| [Synchronised output](https://github.com/contour-terminal/vt-extensions/blob/master/synchronized-output.md) | Mode 2026 ([chapter 14](../14-renderer.md)) |
| [GNU Unifont](https://unifoundry.com/unifont/) | The `.hex` format, and 74 of the symbols that the fonts add ([chapter 12b](../12b-fonts.md)) |

## Emulator

| Document | Good for | Take care |
| --- | --- | --- |
| QEMU: [Raspberry Pi boards](https://www.qemu.org/docs/master/system/arm/raspi.html), [USB devices](https://www.qemu.org/docs/master/system/devices/usb.html), [options](https://www.qemu.org/docs/master/system/invocation.html) | What is emulated | The machine `raspi1ap` is a Model A+ with 512 MiB, and its network adapter is not a LAN9512. Its timing says nothing about the speed of the board |

## Code as a source

Sometimes no document exists, and a driver with an open licence is the only description. The project names such an origin in a comment at the place in question.

| Source | Licence | What the project took from it |
| --- | --- | --- |
| [FreeBSD, `bcm2835_wdog.c`](https://github.com/freebsd/freebsd-src/blob/main/sys/arm/broadcom/bcm2835/bcm2835_wdog.c) | BSD | Watchdog: password, fields ([`wdog.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/wdog.rs#L34-L59)) |
| [FreeBSD, `bcm2835_rng.c`](https://github.com/freebsd/freebsd-src/blob/main/sys/arm/broadcom/bcm2835/bcm2835_rng.c) | BSD | Generator of random numbers ([`rng.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/rng.rs#L36-L67)) |
| FreeBSD, `dwc_otgreg.h` and [`dwc_otg.c`](https://github.com/freebsd/freebsd-src/blob/main/sys/dev/usb/controller/dwc_otg.c) | BSD | USB controller: registers from the first, split transactions from the second ([`dwc2.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs#L28-L38) names the parts) |
| FreeBSD, `if_smsc.c`, and the drivers for SD cards | BSD | Only read, for the order of steps and for what the manuals leave out |
| Plan 9, `usbdwc.c` | MIT | Only read, for the set-up of the USB controller and its direct memory access |

The full list of third-party code, with the exact revisions, is in [DEPENDENCIES.md](https://github.com/jankkhvej/vts1176/blob/v0.2.0/DEPENDENCIES.md).

## What is not documented in public

| Fact | Where the project has it from |
| --- | --- |
| The watchdog at `0x2010_0000` | FreeBSD. The length of a tick follows from its conversion of seconds |
| The generator of random numbers at `0x2010_4000` | FreeBSD. How good its numbers are is not documented in any text that was read here |
| Most registers of the USB controller | The datasheet refers to a manual of Synopsys that is not public. FreeBSD and the Cyclone V manual replace it |
| The timer runs at 1 MHz | The project's own statement. The datasheet does not give the rate |
| Interrupts 1, 3 and 9 | The datasheet's table (p. 113) leaves these entries empty, and says that empty entries should not be enabled, because that interferes with the GPU. The kernel [`tests number 3 at the start`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L57-L83) |
| Alarms 0 and 2 belong to the graphics processor | FreeBSD's practice, named in [`timer.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L1-L5) |
| Bit 12 of the reset status means "switched on" | [`Seen on the board`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/wdog.rs#L88-L90) on 24 December 2026. Five days earlier the bit was set after restarts too |
| Power bits of the card controller | The datasheet calls them reserved. FreeBSD sets them ([`regs.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sd/src/regs.rs#L40-L45)) |
| Bus address for the mailbox | The wiki asks for a physical address on this channel. The kernel sends the [`bus address`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L31-L44), and this works on the board |
| Lamp on GPIO 16, on when the wire is low | Raspberry Pi's Linux, [description of the Model B](https://raw.githubusercontent.com/raspberrypi/linux/rpi-6.12.y/arch/arm/boot/dts/broadcom/bcm2835-rpi-b.dts) (`led_act`) |
| Pin 16 of the connector belongs to GPIO 23 | [Raspberry Pi GPIO Pinout](https://pinout.xyz/pinout/pin16_gpio23) |
| 700 MHz, caches of 16 KB | The project's [brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L24-L39) |
| The format of the start parameters (ATAGs), the partition table, RGB565 | No primary document was found for this handbook |

Not public either are the HDMI specification and the manual of the card controller's maker. This handbook therefore says nothing about the signals on the HDMI cable.

## Books and courses

For Rust, the [index of Rust techniques](rust-index.md) links to the official text for each point. Good first stops are [The Rust Programming Language](https://doc.rust-lang.org/book/) and [The Embedded Rust Book](https://doc.rust-lang.org/embedded-book/). The second one describes smaller processors than this one. Their set of registers and their interrupts are different, but the way of thinking is the same.
