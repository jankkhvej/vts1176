# 3. The machine

If you have only written programs above an operating system, memory is where your objects live and a device is something behind a library. In this project neither is true. A key press, a pixel and a network packet all begin or end as a number at an address. This chapter explains what stands behind that sentence: bits and masks, addresses, registers, stack and heap, and the three ways in which a processor learns that something has happened. Without it, half the code of the kernel looks like a list of magic numbers.

**You need:** experience as a programmer, and [chapter 1](01-one-key-press.md). No Rust: the examples are tables and pseudocode. **Code:** two small files serve as examples, [`crates/vts-kernel/src/led.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/led.rs) and [`crates/vts-core/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs).

## The question

The kernel makes a small lamp on the board blink. There is no lamp library, no driver and no file to open. What does a program do so that a lamp goes on?

## The idea

### A wall of boxes, and some that are switches

Picture a very long wall of numbered boxes. Each holds one small number. You can look into a box, or put a new number in. That is all a processor can do with the world outside itself: *read the box with this number*, and *write to the box with this number*.

Most boxes only keep what you put in. They are the memory. But some boxes are fakes. Behind their doors is not a store but a piece of machinery. If you put a number into one of them, a lamp goes on. If you look into another, you do not see what somebody put there, but what time it is.

From the outside all doors look alike. The program has to know which is which, and the maker of the chip has written that down in a book, the *datasheet*.

- The number of a box is its *address*.
- A box with machinery behind it is a *register of a device*, or *device register*.
- The method of reaching devices by reading and writing addresses is called *memory-mapped input and output*.

### The answer in two lines

The chip has 54 wires to the outside that have no fixed job. The program decides what each of them is: an input, which it can read, or an output, which it can switch between a low and a high voltage. They are called *general-purpose input/output*, or GPIO, and are numbered from 0 to 53. On this board the lamp is connected to GPIO 16.

> **Which 16?** It is the number that the chip's registers and its datasheet use. It is *not* pin 16 of the connector on the board: that pin belongs to GPIO 23. Nor is it the position of a contact on the chip's case. On this board GPIO 16 does not reach the connector at all. It leads from the chip to the lamp.

When GPIO 16 has once been made an output, two writes are enough to make the lamp blink:

    write the number 0x00010000 to the address 0x20200028     # GPIO 16 low:  lamp on
    write the number 0x00010000 to the address 0x2020001C     # GPIO 16 high: lamp off

The number is the same both times, because it says **which** GPIO is meant: only its bit 16 is set. The address says **what to do** with it. Behind the two addresses are two different registers. One switches outputs to low, the other switches them to high.

So the lamp is not connected to an address. The address selects a register, and the register controls the wire to the lamp. It may look odd that "low" means "on", but the lamp of this board is wired that way.

The rest of this chapter explains these numbers, how GPIO 16 is made an output, and why there are two registers for one lamp.

## The board

Before the details, here is the machine as a whole. This diagram shows the parts and which of them can talk to each other.

```mermaid
flowchart LR
  subgraph chip["BCM2835, the main chip"]
    arm["ARM core:<br/>runs our program"]
    gpu["Graphics processor:<br/>runs the firmware"]
    dev["Timer, interrupt controller,<br/>GPIO, serial port"]
    emmc["Card controller"]
    usb["USB controller"]
  end
  ram["RAM, 256 MB"]
  lan["LAN9512:<br/>USB hub and Ethernet"]
  arm --- ram
  gpu --- ram
  usb --- ram
  arm --- dev
  arm --- emmc
  arm --- usb
  gpu --> hdmi["HDMI: display"]
  emmc --- sd["SD card"]
  usb --- lan
  lan --- kb["Keyboard"]
  lan --- net["Network cable"]
```

| Part | What it is | What the terminal does with it |
| --- | --- | --- |
| ARM core | The processor that executes our program. One core, 700 MHz | Everything in this handbook |
| Graphics processor (GPU) | A second processor in the same chip, with a program of its own, the *firmware* | Starts the machine, gives out the framebuffer, sends the picture to the display |
| RAM | 256 MB, shared by both processors | Program, data, picture |
| Timer | A counter that never stops, with four alarms | All times and all waiting |
| Interrupt controller | Collects the signals of all devices | Wakes the ARM core |
| GPIO | 54 wires of the chip that a program can switch or read, or hand over to another part of the chip | The lamp, the serial port, the SD card |
| Serial port (UART) | Sends and receives text bit by bit, with one wire for each direction | The log for developers |
| Card controller | Speaks to the SD card | Settings and keys |
| USB controller | Has a single connection, and the chip LAN9512 is on it. Every other USB device is reached through that chip | See the next row |
| LAN9512 | A USB hub and an Ethernet adapter in one chip | **Keyboard and network share this one connection** |

The speed, the size of the RAM and the parts outside the main chip are from [the project's brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L24-L39). The timer, the interrupt controller and the GPIO are described in the [datasheet of the main chip](https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf). The [data sheet of the LAN9512](https://ww1.microchip.com/downloads/en/DeviceDoc/00002304A.pdf) describes the hub and the Ethernet adapter in one chip.

Two things are missing that you may expect. There is no battery-backed clock, so the machine does not know the date when it starts. And no further program is ever loaded: all the code is in `kernel.img`. The card holds only the files for the start, the settings and the keys.

## Bits, bytes and hexadecimal

### One number, three spellings

A *bit* is a 0 or a 1. Eight bits are a *byte*, which can hold 256 different values, 0 to 255. Four bytes, 32 bits, are a *word* on this processor. A word is the size it likes best: its own registers have it, and so do the registers of the devices.

The bits of a number are counted from the right, beginning with 0. Bit 0 is worth 1, bit 1 is worth 2, and bit 2 is worth 4. In general, bit *n* is worth 2 to the power of *n*.

Long rows of bits are hard to read. So people write them in groups of four. Four bits have 16 possible values, and each gets one sign, from `0` to `9` and then `a` to `f`. This is *hexadecimal*:

| Bits | Hex | Bits | Hex | Bits | Hex | Bits | Hex |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 0000 | 0 | 0100 | 4 | 1000 | 8 | 1100 | c |
| 0001 | 1 | 0101 | 5 | 1001 | 9 | 1101 | d |
| 0010 | 2 | 0110 | 6 | 1010 | a | 1110 | e |
| 0011 | 3 | 0111 | 7 | 1011 | b | 1111 | f |

In the code, `0x` before a number means hexadecimal and `0b` means binary. Underscores may be put anywhere to help the eye. So these are the same number:

    65536  =  0x0001_0000  =  0b1_0000_0000_0000_0000

Hexadecimal is not a different kind of number. It is a spelling in which each digit shows you exactly four bits. That is why addresses and registers are written in it: in `0x00010000` you can see that a single bit is set, and count that it is bit 16. In `65536` you cannot.

Some sizes are worth knowing by sight. `0x1000` is 4 KiB, `0x10_0000` is 1 MiB, and `0x1000_0000` is 256 MiB.

### Bytes that mean something: one cell of the screen

Memory has no types. It holds bytes, and the program decides what they mean. Here is a real example. For each place on the screen the renderer keeps a *cell* of 12 bytes ([`Cell`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L131-L145); a test checks [`the size`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L263)). This is the letter `a` in light grey on black, not bold:

| Byte | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Value | `61` | `00` | `00` | `00` | `c0` | `c0` | `c0` | `00` | `00` | `00` | `00` | any |
| Meaning | character | | | | red | green | blue | attributes | red | green | blue | unused |

What to notice:

- The character is a number of four bytes. The letter `a` has the number `0x61`, as in every program that uses Unicode.
- **The smallest part comes first.** The Ukrainian letter `ґ` has the number `0x0491`, and its four bytes are `91 04 00 00`. This order is called *little-endian*. You meet it whenever you look at raw memory.
- Byte 7 holds separate yes-or-no answers, one for each bit. Seven of its eight bits are used. Bit 0 means *bold*. A bold `a` has `01` there.
- Byte 11 has no meaning. It is there so that every cell begins at an address that is a multiple of four. This is called *alignment*. The gap is called *padding*.

### Addresses and pointers

Every byte of memory has an address. The cells of a screen lie one behind the other. So the address of any cell can be calculated. The grid has 128 columns, and suppose that it begins at `0x0010_0000`. Where is row 10, column 5, if both are counted from 0?

    10 * 128 + 5 = 1285          number of the cell
    1285 * 12    = 15420         = 0x3c3c bytes from the start
    address      = 0x0010_3c3c

This is what happens behind `cells[1285]` in any language. Here you will sometimes see it written out.

A *pointer* is a variable whose value is an address. It says where something is, not what it is. Copying a pointer does not copy the thing. The object variables of Python and JavaScript work like this, but there you never see the number, and you cannot change it. In this kernel you can do both. That is powerful, and dangerous: a pointer that is wrong by one still points somewhere.

## Working with single bits

A device register is seldom one number. The maker of the chip packs many small settings into its 32 bits. A group of bits that belong together is a *field*. To use a field, you need five operations. They exist in most languages, and they work on all bits of a number at once.

| Operation | Sign here | What it does with each bit | Used for |
| --- | --- | --- | --- |
| and | `&` | 1 only if both are 1 | keep some bits, clear the others |
| or | `\|` | 1 if at least one is 1 | set bits |
| not | `!` (in Python and Go `~` and `^`) | turns it over | make a "clear these" mask |
| shift left | `<<` | moves all bits to the left, zeros come in | bring a value to its place |
| shift right | `>>` | moves all bits to the right | bring a field down to bit 0 |

A *mask* is a number whose 1 bits mark the bits you care about. `1 << 16` is a mask for bit 16: a one, moved 16 places to the left. `0b111 << 18` marks the bits 18, 19 and 20.

### Reading a field by hand

Each GPIO can do several jobs. (The datasheet calls them *pins* as well. This handbook says "GPIO 14", so that nobody looks for pin 14 of the connector.) A field of three bits says which job it has. The [datasheet](https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf) (section 6.1, pp. 91 to 94) gives the meaning: `000` is an input, `001` an output, `100` is "alternate function 0", and so on. An *alternate function* means that the wire is handed over to another part of the chip, such as the serial port.

Ten GPIOs share one register. GPIO 10 to 19 are in the register `GPFSEL1`, at the address `0x2020_0004`:

| Bits | 31, 30 | 29 to 27 | 26 to 24 | 23 to 21 | 20 to 18 | 17 to 15 | 14 to 12 | 11 to 9 | 8 to 6 | 5 to 3 | 2 to 0 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GPIO | unused | 19 | 18 | 17 | **16** | 15 | 14 | 13 | 12 | 11 | 10 |

Suppose that you read this register and get `0x0002_4000`. What does GPIO 14 do? Its field begins at bit 12. Note that this is not bit 14: in this register each GPIO takes three bits.

    0x00024000  =  0000 0000 0000 0010 0100 0000 0000 0000

    step 1: shift right by 12     0x00024000 >> 12  =  0x24  =  0b10_0100
    step 2: keep three bits       0x24 & 0b111      =  0b100

The answer is `100`, alternate function 0. For GPIO 14 that is the outgoing wire of the serial port. Do the same for GPIO 15 with a shift of 15, and you get `100` as well: the incoming wire. The other eight GPIOs of this register are `000`, inputs.

### Writing a field by hand

Now make GPIO 16, the one with the lamp, an output. Its field has to become `001`.

**The naive way** is to write the value you want:

    write(GPFSEL1, 0b001 << 18)          # wrong

A register cannot be written in part. This line sets all 32 bits. GPIO 16 is now an output, and GPIO 14 and 15 have become inputs, because their fields are zero now. The serial port is dead. The lamp blinks, and the log has gone silent in a part of the program that nobody has touched.

**The repair** has three steps, called *read, modify, write*:

    v = read(GPFSEL1)                    # 0x00024000
    v = v & !(0b111 << 18)               # clear the field
    v = v | (0b001 << 18)                # put in the new value
    write(GPFSEL1, v)

With numbers:

| Step | Calculation | Result |
| --- | --- | --- |
| the mask | `0b111 << 18` | `0x001c_0000` |
| the mask, turned over | `!0x001c_0000` | `0xffe3_ffff` |
| field cleared | `0x0002_4000 & 0xffe3_ffff` | `0x0002_4000` |
| new value in place | `0b001 << 18` | `0x0004_0000` |
| both together | `0x0002_4000 \| 0x0004_0000` | `0x0006_4000` |

Clearing seems to be without effect here, because the field was already zero. It must not be left out. If the field had been `100` before, the "or" alone would give `101`, which is another function altogether.

You can now read the project's line, although you have not learned any Rust:

[`crates/vts-kernel/src/led.rs`, lines 29 to 30](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/led.rs#L29-L30)

```rust
    let v = read(GPFSEL1) & !(0b111 << FSEL_SHIFT) | 0b001 << FSEL_SHIFT;
    write(GPFSEL1, v);
```

`FSEL_SHIFT` is 18. The shifts are done first, then `&`, then `|`.

## A register is not a variable

You write 5 to a variable. When you read it, you get 5. Nobody else has changed it, and reading does no harm. For a device register, *each* of these statements can be false. Here are real registers of this machine:

| Register | Address | You write | You read | Reading or writing also |
| --- | --- | --- | --- | --- |
| `CLO`, timer | `0x2000_3004` | not possible | the time, a different number each microsecond | |
| `DR`, serial port | `0x2020_1000` | a byte to send | a byte that was *received* | writing sends the byte; reading takes one out of the queue |
| `CS`, timer | `0x2000_3000` | 1 to **clear** a bit | which alarms have gone off | clears the signal |
| `GPSET0`, GPIO | `0x2020_001c` | 1 to switch an output to high | nothing useful | a 0 changes nothing |
| `WDOG`, watchdog | `0x2010_0024` | a time, with a password | the time that is left | every write has to carry the password |

(Datasheet, chapters 6, 12 and 13. The watchdog is not in it; the values come from [FreeBSD's driver](https://raw.githubusercontent.com/freebsd/freebsd-src/main/sys/arm/broadcom/bcm2835/bcm2835_wdog.c).)

Three consequences run through the whole kernel:

1. **Number and order of accesses matter.** Write the same byte to `DR` twice, and it is sent twice. A compiler that "saves" one of two equal writes breaks the program. [Chapter 5](05-rust-without-a-system.md) shows how the compiler is told to keep its hands off. [Chapter 7](07-memory-and-caches.md) does the same with the processor.
2. **You cannot always find out the state by looking.** Some registers cannot be read back. The program has to remember what it wrote.
3. **You cannot test it by thinking.** Only the datasheet or the hardware says what an address does.

### Hardware note: one register to set, another to clear

- **It looks like** a waste: `GPSET0` switches a GPIO to high and `GPCLR0` switches it to low. One register with a 1 or a 0 for each GPIO would do.
- **It really is** a protection. Changing one GPIO in a shared register takes a read, a change and a write. If something else changes another GPIO between the read and the write, that change is lost. With two registers, one write is enough. Each 1 in the number names a GPIO that shall change. Each 0 means "leave this one alone", and not "switch it to low".
- **Without it** every change of a GPIO would have to be protected against interruptions.
- **Also used in** the interrupt controller, which has separate registers to switch sources on and off. (Datasheet, p. 95 and chapter 7.)

This explains the two lines from the beginning. `0x0001_0000` is the mask for bit 16. These two registers have one bit for each GPIO from 0 to 31, so bit 16 stands for GPIO 16. The first address is `GPCLR0`, the second `GPSET0`. Which of them lights the lamp depends on how the lamp is wired. On this board it is on when GPIO 16 is low; the [description of the board in Linux](https://raw.githubusercontent.com/raspberrypi/linux/rpi-6.12.y/arch/arm/boot/dts/broadcom/bcm2835-rpi-b.dts) calls that `GPIO_ACTIVE_LOW`. For blinking it does not matter, and the [`comment in the code`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/led.rs#L5-L9) says so.

### Hardware note: the address in the datasheet is not the address in the code

- **It looks like** a mistake: the datasheet puts the GPIO registers at `0x7E20_0000`, the kernel at `0x2020_0000`.
- **It really is** one place with two numbers. The datasheet uses *bus addresses*, the numbers that the devices use among themselves. The ARM core sees the same registers from `0x2000_0000` on. (Datasheet, 1.2.3, p. 6.)
- **The rule** for device registers: replace the leading `7E` by `20`.
- **Also used in** RAM, with *another* rule. A byte of RAM has two numbers too, and the USB controller has to be told the bus address. [Chapter 7](07-memory-and-caches.md) explains that.

## Registers inside the processor

The word *register* has a second meaning, and the two have little in common. The processor has a few storage places inside itself. They have names, not addresses. At any time a program on this core sees 16 of them, `r0` to `r15`, each holding one word ([ARM1176JZF-S TRM](https://documentation-service.arm.com/static/5e8e294efd977155116a6ca3), 2.9). Three have fixed jobs:

| Name | Also called | Holds |
| --- | --- | --- |
| `r13` | `sp`, stack pointer | the address of the end of the stack in use |
| `r14` | `lr`, link register | the address to go back to after a call |
| `r15` | `pc`, program counter | the address of the instructions being carried out |

The processor calculates only in its registers. To add 1 to a number in memory, it needs three instructions:

    load   r0, [address]
    add    r0, r0, 1
    store  r0, [address]

`counter += 1` looks like one step in every language, and it is three. If something interrupts between the first and the third and changes the same number, that change is lost. Keep this in mind for [chapter 5](05-rust-without-a-system.md) and [chapter 8](08-interrupts-and-time.md).

One more register holds the state of the processor: which mode it is in, and whether interrupts may come. It is called the *status register* (CPSR).

In this handbook, "register" with an address is a device, and "register" with a name such as `r0` or `sp` is in the processor.

## Stack and heap

A program needs memory for its variables. There are two ways to hand it out, and in this kernel you have to know which one you are using.

### The stack

Think of a pile of trays. A function that is called puts a tray on the pile for its local variables. When it returns, its tray is taken away. The last one on is the first one off.

In memory, the pile is one stretch of addresses, and the register `sp` marks its end. On this processor the pile by custom grows **downwards**, towards smaller addresses. In one build of v0.2.0, the main stack covers the 64 KiB from `0x0024_f000` to `0x0025_f000`. Suppose that three functions are called, each with a tray of a different size:

| Step | `sp` | Bytes in use |
| --- | --- | --- |
| at the start | `0x0025_f000` | 0 |
| `a` is called, needs 32 bytes | `0x0025_efe0` | 32 |
| `a` calls `b`, needs 256 bytes | `0x0025_eee0` | 288 |
| `b` returns | `0x0025_efe0` | 32 |

Handing out memory is one subtraction, and giving it back is one addition. Nothing could be faster. But there are two limits:

- **A variable on the stack dies with its function.** Its place is used again by the next call. An address of it that somebody has kept now points into a stranger's data.
- **The stack has a fixed size.** Nobody extends it. A stack that grows too far writes over what lies below. This kernel leaves a gap of 32 KiB below its main stack, and touching the gap stops the program, so that the mistake is noticed. A single function with a tray larger than the gap could step over it, so a check of the finished program refuses such functions ([`link.ld`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/link.ld#L78-L82); [chapter 9](09-faults-and-watchdog.md)).

### The heap

Some things must live longer than the function that made them, or their size is known only while the program runs. They come from the *heap*, a large region from which pieces of any size can be asked for and given back in any order. Somebody has to keep a list of what is free. That is the *allocator*.

In Python or JavaScript nearly everything is on the heap, and a garbage collector gives back what is no longer used. Here there is no collector. Rust decides while compiling where each piece is given back, as [chapter 4](04-rust-to-read.md) shows. On the board the heap [begins at 16 MiB](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/heap.rs#L170). The ARM core has 192 MiB of the RAM, so 176 MiB are left for the heap ([brief, memory pressure](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L126)). It works only from a certain point of the start on, since the kernel has to build it first ([chapter 10](10-heap.md)).

### And a third kind

A *static* is a variable that exists for as long as the program runs, at an address that is fixed when the program is built. The page tables, the network buffers and the counters of the interrupt handler are statics.

| | Stack | Heap | Static |
| --- | --- | --- | --- |
| Lives | until the function returns | until it is given back | for ever |
| Size known | when compiling | when running | when compiling |
| Can run out | yes: a fault | yes: the request is refused | no: it is counted when building |
| Address | changes with each call | changes with each request | fixed |

## Time: what fits into 16 milliseconds

A processor works in steps that a *clock* gives it. According to the brief the ARM core has 700 MHz, 700 million steps a second. One step, a *cycle*, is 1.4 nanoseconds. What does that mean for this terminal?

| Span | In cycles | What it is |
| --- | --- | --- |
| 1 microsecond | 700 | one tick of the timer |
| 87 microseconds | about 61,000 | one character on the serial line (10 bits at 115,200 bits per second) |
| 16 milliseconds | 11,200,000 | one frame: from one start of the main loop's round to the next |

Eleven million sounds like plenty. But the picture on the project's panel has 2048 × 1536 pixels, that is 3,145,728. If a turn of the loop did nothing but draw, it would have 3.6 cycles for each pixel. A cycle is not a finished job, either. Many instructions take more than one, and waiting for memory takes longer still.

So two conclusions stand at the beginning of the whole design. The renderer must not draw what has not changed ([chapter 14](14-renderer.md)). And nobody may wait for a slow device: during a single character on the serial line, the processor could do 61,000 steps of work.

### Caches, in one paragraph

RAM is much slower than the processor. So the processor keeps copies of what it used recently in a small, fast memory of its own, the *cache*. It works in pieces of 32 bytes, called *lines*. This chip has one cache of 16 KiB for instructions and one for data (the sizes are from the project's brief). Usually nobody notices a cache, except by the speed. It becomes visible when somebody else uses the same RAM, such as the graphics processor or the USB controller. The processor has put a new value into its cache, and the other one still sees the old value in the RAM. Or the other way round: the USB controller has put a new value into the RAM, and the processor still sees the old one in its cache. [Chapter 7](07-memory-and-caches.md) is about that.

## How the processor learns that something has happened

A key is pressed, a packet arrives, a character has left the serial port. There are three patterns, and the kernel uses all of them.

**Polling: ask again and again.** The program reads a status register in a loop until a bit changes. The code is short and the order is clear. While it waits, nothing else is done. The kernel polls where the wait is very short, where it happens only at the start, and where it uses no interrupt, as with the SD card. There it asks in small portions between other work. It always limits the waiting. A broken device must not hold it for ever.

**Interrupt: be called.** The device raises a signal. The processor leaves the running program between two instructions, runs a short function, the *interrupt handler*, and returns to where it was. No time is lost with asking, and the processor can even sleep until the signal comes. The price is that the handler can run at *any* point of the program, also in the middle of `counter += 1`. [Chapter 8](08-interrupts-and-time.md) takes this apart.

**Direct memory access: let the device do it.** In the first two patterns the processor itself carries each byte from the device to memory. With *direct memory access* (DMA) the program tells the device an address and a length. The device then reads or writes the RAM by itself and reports when it is finished, usually with an interrupt. The USB controller works like this. For this time the memory belongs to the device. If the program reads it too early, or gives it to somebody else, no error message appears. The data is wrong.

The next diagram compares who does the work.

```mermaid
sequenceDiagram
    participant P as Program
    participant D as Device
    participant M as RAM
    Note over P,D: Polling
    P->>D: finished?
    D-->>P: no
    P->>D: finished?
    D-->>P: yes
    P->>D: fetch the data, word by word
    P->>M: store it
    Note over P,M: DMA with an interrupt
    P->>D: put 64 bytes at this address
    P->>P: other work, or sleep
    D->>M: write 64 bytes
    D-->>P: interrupt: finished
    P->>M: read the data
```

## Who protects whom?

On a laptop, a program that writes to a wrong address is stopped by the operating system, and the other programs go on. Here one program owns everything: code, stacks, heap and every device register lie in one *address space*, the set of all addresses that the processor can use.

| Address | What is there (on the project's board) |
| --- | --- |
| `0x0000_8000` | our program, then its statics and stacks |
| `0x0100_0000` | the heap |
| above the ARM core's part of the RAM | the graphics processor's part, with the framebuffer |
| `0x2000_0000` to `0x20ff_ffff` | device registers |
| most other addresses | nothing |

By default nothing stops a faulty pointer. If it hits the framebuffer, a coloured dot appears. If it hits a device register, a device does something that nobody has asked for. The kernel therefore builds its own protection, in two parts. A part of the processor checks each address ([chapter 7](07-memory-and-caches.md)). It stops writes to code and constants, and every access to addresses where nothing is. It does *not* stop a wrong write to data, to the framebuffer or to a device register, because the kernel itself has to write there. Against those there are only the rules of Rust ([chapter 4](04-rust-to-read.md)).

## Common misreadings

**"A pointer knows what it points to."** It is a number. The type exists only in the program text. Rust checks it for ordinary references, but a device register has nothing that says "I am a clock".

**"The stack is the slow, small memory, and the heap the fast, large one."** Both are the same RAM. They differ in who decides when a piece is free again.

## In larger systems

An operating system gives each program an address space of its own, and only the system itself can reach the device registers. Your program asks the system, and the system asks the device. This kernel leaves out both walls: there is one program, and it is allowed everything. Larger processors have several cores, and the question "who changes this number at the same time?" arises there not only with interrupts. Here there is one core.

## Summary

- A processor reads and writes numbers at addresses. Some addresses are memory, and some are the controls of devices.
- Hexadecimal shows four bits in each digit. Masks and shifts pick out a field of a register.
- To change one field: read, clear with a mask, put in the new value, write. Or use a set or clear register, if there is one.
- A device register is not a variable: reading can change it, writing can mean "clear", and it changes by itself.
- Local variables are on a stack of fixed size and die with their function. The heap is for what lives longer.
- 16 ms are 11.2 million cycles, but only 3.6 for each pixel. So the terminal draws little and does not stand waiting for slow devices.
- A device is asked (polling), calls (interrupt) or moves the data itself (DMA).

## Try it

- Read a device register in QEMU and take its fields apart: [lab 5](labs/05-first-boot.md), steps 5 to 7.
- Read the 12 bytes of a real cell in QEMU: [lab 10](labs/10-cells-pixels-letters.md), steps 1 to 3.

1. The serial port's flag register reads `0x90`. Bit 7 means "send queue empty", bit 5 "send queue full", bit 4 "nothing received", and bit 3 "busy". What is the port doing?

<details>
<summary>Answer</summary>

`0x90` is `1001 0000`, so bits 7 and 4 are set. The send queue is empty, and nothing was received. Bits 5 and 3 are 0: the queue is not full, and the port is not busy, so the last byte has left as well. The port is idle.

</details>

2. GPIO 32 to 53 have a register of their own for "switch to high". The datasheet calls it `GPSET1` and gives the address `0x7E20_0020`. Which number does our program write to which address to switch GPIO 47 to high?

<details>
<summary>Answer</summary>

The leading `7E` becomes `20`, so the address is `0x2020_0020`. GPIO 32 is bit 0 there, so GPIO 47 is bit 15. The number is `1 << 15` = `0x0000_8000`. GPIO 47 must have been made an output before.

</details>

3. A function returns the address of a local array to its caller. What will the caller find there?

<details>
<summary>Answer</summary>

At first perhaps the right data, because nobody has cleared it. After the next call, parts of another function's variables. The error may stay hidden for a long time, and that is what makes it nasty. Rust rejects a function that returns a reference to its own local variable.

</details>

Next: [chapter 4](04-rust-to-read.md) teaches the language in which all this is written.
