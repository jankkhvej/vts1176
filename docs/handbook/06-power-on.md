# 6. From power-on to the first line of Rust

When you switch the terminal on, a processor starts that has no operating system, no loader and no working stack. This chapter follows it from the first instruction to the first function written in Rust, and then through the list of things that function sets up. For the person at the terminal, this is the time before the boot log appears. If one step is missing or in the wrong place, there is usually no error message at all: the screen stays black.

**You need:** [chapter 3](03-the-machine.md) (addresses, registers, stack), [chapter 4](04-rust-to-read.md) and [chapter 5](05-rust-without-a-system.md) (`no_std`, `extern "C"`, `asm!`). **Code:** [`crates/vts-kernel/src/start.s`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/start.s), [`crates/vts-kernel/link.ld`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/link.ld), [`crates/vts-kernel/src/main.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs), [`scripts/build-kernel.sh`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/scripts/build-kernel.sh).

## The question

A program normally begins when an operating system has loaded it, given it memory and called `main`. Who does this work when the program *is* the lowest layer?

## The idea

### A stage set in the dark

Picture an actor who is led onto a dark stage, placed on a chalk mark and told to begin. The script has no preface. The first line on the page is the first thing that happens. The actor may not lean on a table before checking that somebody has put one there.

The chalk mark is an address: `0x8000`. The script is a file, `kernel.img`, copied to that address byte for byte. The processor is set to that address and reads whatever is there as its first instruction.

Such a file is a *flat image*. It has no header, no list of functions and no note that says where to begin. An ordinary program file has all of these, and a loader reads them. Here the only agreement is: *the first byte of the file goes to 0x8000, and it is the first byte of an instruction.*

### A worked example: the first eight bytes

These are the first eight bytes of a `kernel.img` built from v0.1.2:

    db 00 0e f1  78 d0 9f e5

An ARM instruction takes four bytes. The least significant byte comes first in memory, so the first instruction is the number `0xf10e00db`. It lies at address `0x8000`, the second, `0xe59fd078`, at `0x8004`. Taken apart by a disassembler, they are:

| Address | Number | Instruction | In words |
| --- | --- | --- | --- |
| `0x8000` | `f10e00db` | `cpsid if, #0x1b` | switch interrupts off and go to processor mode `0x1b` |
| `0x8004` | `e59fd078` | `ldr sp, [pc, #0x78]` | load the stack pointer from a constant nearby |

These are the first two instructions of the file `start.s`, which we shall read below. Nothing came before them that belongs to the project.

### What a language expects to find

Rust, like most compiled languages, takes some things for granted when a function is called:

1. There is a *stack*: the register `sp` points to the end of free memory for local variables.
2. Statics have their initial values. A `static X: u32 = 0` reads as 0.
3. The processor can execute every instruction that the compiler may choose, including those for floating-point numbers.

None of this is true at power-on. No Rust function can create these conditions, because it would need them itself. That is why the first 65 lines are written in assembly language, the readable form of machine instructions.

This diagram shows who acts in which order.

```mermaid
sequenceDiagram
    participant G as GPU firmware
    participant M as RAM
    participant S as _start (assembly)
    participant K as kernel_main (Rust)
    participant L as main loop
    G->>M: copy kernel.img to 0x8000
    G->>S: ARM core begins at 0x8000
    S->>S: a stack for each processor mode
    S->>M: zeros into .bss and the stacks
    S->>S: floating-point unit on
    S->>K: call, with the address of the boot data
    K->>K: serial port, vectors, memory map
    K->>K: screen, heap, interrupts, checks
    K->>L: run, never returns
```

## Before our first instruction

On this chip the graphics side starts first. The files `bootcode.bin`, `start.elf` and `fixup.dat` on the SD card are firmware for it, supplied by the maker of the board. The firmware also reads `config.txt`, before the ARM core runs. ([Raspberry Pi documentation, boot folder and config.txt](https://www.raspberrypi.com/documentation/computers/config_txt.html).)

The official step-by-step description of the boot is written for a later chip. For the Raspberry Pi 1 the documentation says only parts of it, so this handbook does not claim more.

The project's `config.txt` contains the agreement about the chalk mark:

[`boot/config.txt`, lines 6 to 9](https://github.com/jankkhvej/vts1176/blob/v0.1.2/boot/config.txt#L6-L9)

```text
# Our image, loaded as a 32-bit kernel. 0x8000 is the firmware default for
# 32-bit kernels; it is stated here because the linker script depends on it.
kernel=kernel.img
kernel_address=0x8000
```

`0x8000` is also [the firmware's own default for 32-bit kernels](https://www.raspberrypi.com/documentation/computers/legacy_config_txt.html). The file states it all the same, because another file of the project depends on the number.

What is the state of the processor at that moment? The core's manual describes it after a reset: supervisor mode, interrupts masked, memory management and caches off ([ARM1176JZF-S TRM](https://documentation-service.arm.com/static/5e8e294efd977155116a6ca3), 2.12.5 and Table 3-39). However, the firmware runs a small stub of its own first. The code therefore relies on little, and sets what it needs.

## The plan of the building: the linker script

The compiler translates each function without knowing where in memory it will end up. The *linker* puts all pieces together and gives them addresses. For an ordinary program its default plan is fine. Here the project supplies the plan, in the file `link.ld`.

[`crates/vts-kernel/link.ld`, lines 27 to 46](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/link.ld#L27-L46)

```text
SECTIONS
{
    . = 0x8000;
    __text_start = .;

    .text : {
        KEEP(*(.text.boot))     /* _start must be the first instruction */
        *(.text .text.*)
    }

    . = ALIGN(PAGE_SIZE);
    __text_end = .;

    .rodata : {
        *(.rodata .rodata.*)
    }

    .ARM.exidx : ALIGN(4) {
        *(.ARM.exidx .ARM.exidx.*)
    }
```

What to notice:

- The dot is the *location counter*: "the address where the next thing goes". `. = 0x8000;` sets it to the chalk mark.
- `__text_start = .;` gives the current address a name. No memory is used. It is a *linker symbol*, and [chapter 7](07-memory-and-caches.md) shows how Rust code asks for its address.
- `.text`, `.rodata` and so on are *sections*: groups of similar content. `.text` is code, `.rodata` constants.
- `KEEP(*(.text.boot))` comes first. The assembly file puts `_start` into the section `.text.boot`, so it becomes the first thing in the image. `KEEP` tells the linker not to throw it away, even if nothing in the program refers to it.
- `ALIGN(PAGE_SIZE)` rounds the counter up to a multiple of 4 KiB, so that code and constants can have different access rights later.

The rest of the plan holds what may change:

[`crates/vts-kernel/link.ld`, lines 51 to 61](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/link.ld#L51-L61)

```text
    .data : {
        *(.data .data.*)
    }

    .bss (NOLOAD) : ALIGN(4) {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    }
```

`.data` holds statics that begin with a value other than zero. `.bss` holds those that begin as zero. There is no point in storing hundreds of kilobytes of zeros in a file, so `.bss` is marked `NOLOAD`: it has addresses, but no bytes in the image. In a build of v0.1.2 it covers about 895 KiB. Somebody has to write these zeros at the start, and that is a task for `_start`.

Behind `.bss` come the stacks. The last lines of the file are checks. If the image grows beyond 3 MiB, the build stops with a sentence that says so:

[`crates/vts-kernel/link.ld`, lines 101 to 103](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/link.ld#L101-L103)

```text
/* The RAM test writes from 3 MB on (ramtest.rs), the reset note's copies are at 8 and
 * 12 MB (note.rs) and the heap starts at 16 MB (heap.rs). */
ASSERT(__kernel_end <= 0x00300000, "kernel image and stacks must end below 3 MB")
```

## The first 65 lines

### A stack for each mode

[`crates/vts-kernel/src/start.s`, lines 13 to 29](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/start.s#L13-L29)

```asm
_start:
    // r2 must survive until kernel_main: the code below uses r4-r6 only.

    // Stacks, each with a guard page below it (link.ld). CPS switches mode
    // with IRQ and FIQ masked. FIQ is never enabled; should one arrive, its
    // handler only reports it, like an undefined instruction, so the two
    // share a stack.
    cpsid   if, #0x1b               // undefined instruction mode
    ldr     sp, =__und_stack_top
    cps     #0x11                   // FIQ mode
    ldr     sp, =__und_stack_top
    cps     #0x17                   // abort mode
    ldr     sp, =__abt_stack_top
    cps     #0x12                   // IRQ mode
    ldr     sp, =__irq_stack_top
    cps     #0x13                   // supervisor mode: the kernel runs here
    ldr     sp, =__stack_top
```

What to notice:

- The processor has several *modes*. Normal kernel code runs in *supervisor* mode. When an interrupt comes, the processor changes to *IRQ* mode by itself; after a forbidden memory access, to *abort* mode.
- Most registers are shared by all modes, but each of these modes has **its own `sp`**. Registers of this kind are called *banked*: one name, but a different box in each mode. (TRM, 2.9.)
- So the code visits each mode once and leaves a stack pointer there. `cps #0x17` means "change processor state to mode `0x17`". Then `ldr sp, =__abt_stack_top` loads an address from the linker script.
- It loads the **top** of each stack, because a stack grows towards lower addresses.
- The last mode is `0x13`, supervisor, and there the kernel stays.

Why several stacks? Suppose the main stack is full, and the next write goes to a forbidden address. The processor enters abort mode to report this. If abort mode used the same full stack, the report would fail for the same reason. [Chapter 9](09-faults-and-watchdog.md) shows this case.

The comment about `r2` in the first line matters too. The firmware passes the address of a list of boot data in register `r2`. Assembly has no variables and no compiler that looks after them. The only protection is that the author did not use `r2`.

### Zeros

[`crates/vts-kernel/src/start.s`, lines 31 to 47](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/start.s#L31-L47)

```asm
    // Clear .bss (both ends are 4-byte aligned by the linker script).
    ldr     r4, =__bss_start
    ldr     r5, =__bss_end
    mov     r6, #0
1:  cmp     r4, r5
    strlo   r6, [r4], #4
    blo     1b

    // Clear the stacks, all of them with the guard pages between: RAM
    // survives a reset, and the last run may have left parts of keys there.
    // Nothing is on them yet, and the MMU is off. The heap follows in
    // heap.rs.
    ldr     r4, =__stacks_start
    ldr     r5, =__kernel_end
2:  cmp     r4, r5
    strlo   r6, [r4], #4
    blo     2b
```

Here is how to read the loop. `cmp` compares the current address `r4` with the end `r5`. `strlo` means "store, if lower": it writes the zero in `r6` to the address in `r4` and then adds 4 to `r4`. `blo 1b` means "branch, if lower, to the label 1, looking backwards". In words: write a zero, go on by four bytes, repeat until the end.

The second loop does the same for the stacks. No language asks for that. The reason is in the comment: memory keeps its contents over a restart. The program works with passwords and keys, and after a crash parts of them could still lie on the old stack.

### Floating point

[`crates/vts-kernel/src/start.s`, lines 49 to 60](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/start.s#L49-L60)

```asm
    // Enable VFP: full access to coprocessors 10 and 11 (CPACR), wait for
    // the change to take effect, then set FPEXC.EN.
    mrc     p15, 0, r4, c1, c0, 2
    orr     r4, r4, #(0xf << 20)
    mcr     p15, 0, r4, c1, c0, 2
    mov     r4, #0
    mcr     p15, 0, r4, c7, c5, 4   // flush prefetch buffer (ARMv6 ISB)
    mov     r4, #0x40000000
    vmsr    fpexc, r4

    mov     r0, r2                  // kernel_main(boot_tags)
    bl      kernel_main             // never returns
```

The floating-point unit is a *coprocessor*, off at power-on. `mrc` reads a system register into `r4`, `mcr` writes one. Four of the numbers after the name (here `0`, `c1`, `c0` and `2`) select the register; the manual lists them. The code allows access to coprocessors 10 and 11, waits until that is in force, and sets the enable bit (TRM, 3.2.9).

The kernel does hardly any arithmetic with fractions, so why now? The target is `armv6-none-eabihf`, and the letters `hf` mean *hard float*. The compiler may use floating-point registers in any function, for example to copy a few bytes. Without these lines, a harmless function could stop the machine.

The last two lines call Rust. By the calling convention the first argument travels in `r0`, so the address of the boot data moves from `r2` to `r0`. `bl` is "branch with link", a call that remembers where to return. If the function returned, the processor would run into the lines after it, so there is a loop that sleeps for ever.

## The first function in Rust

[`crates/vts-kernel/src/main.rs`, lines 106 to 123](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L106-L123)

```rust
core::arch::global_asm!(include_str!("start.s"));

/// Called from `_start` with interrupts masked, the stack set, `.bss`
/// cleared and VFP enabled. `boot_tags` is the r2 value from the firmware:
/// the ATAG list address (or a device tree, which we do not use yet).
#[unsafe(no_mangle)]
extern "C" fn kernel_main(boot_tags: usize) -> ! {
    let boot = start_hardware(boot_tags);
    log_command_line(&boot);
    start_watchdog(&boot);
    check_engine(boot.last);
    let crypto_ok = crypto_check();
    let mut card = sd::init();
    let file = load_settings(card.as_mut().filter(|c| c.info().is_some()));
    hold_log(&boot);
    tests::run(&boot, &mut card);
    run_terminal(&boot, card, file, crypto_ok)
}
```

What to notice:

- `global_asm!(include_str!("start.s"))` puts the text of the assembly file into the crate at compile time. There is no separate assembler step in the build.
- `#[unsafe(no_mangle)]` and `extern "C"` were explained in [chapter 5](05-rust-without-a-system.md): keep the name `kernel_main`, and use the calling convention that the assembly expects.
- `-> !` is the *never type*. This function does not return. The compiler checks it: the last expression, `run_terminal(...)`, has the type `!` as well.
- The function is a table of contents. Each line is a stage of the boot.

### Rust note: `-> !`

- **It looks like** a return type with a strange name.
- **It really is** a type without any value. A function that promises to return one can never return. It has to loop, stop the processor or panic.
- **Without it** the compiler would demand a value of some type at the end, and callers would need code for a case that cannot happen.
- **Also used in** `cpu::halt`, `watchdog::restart`, `mainloop::run`, the panic handler and the fault handler.

There is a consequence that surprises people. A function that never returns never cleans up. Its local variables stay on the stack as long as the machine runs. This is why `start_hardware` is a function of its own, marked `#[inline(never)]`: when it returns, its stack space is free again. According to [the project's brief](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md?plain=1#L83), such changes brought the permanent frames from 35.9 KB down to 16.4 KB of a 64 KB stack.

## The order of the start

`start_hardware` brings up one thing after another. The order is not a matter of taste. Each step needs an earlier one:

| Step | Function | Why at this point |
| --- | --- | --- |
| 1 | [`watchdog::registers`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/watchdog.rs#L95-L101) | Read what the firmware left behind, before anything changes it |
| 2 | [`uart::init`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/uart.rs#L52-L72) | From here on there is a voice: text on the serial line |
| 3 | [`exceptions::init`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/exceptions.rs#L29-L42) | From here on a forbidden access gives a report |
| 4 | [`rng::start`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/rng.rs#L22-L27) | The random number generator needs time to warm up |
| 5 | [`memory_map`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L571-L603) | Ask how the RAM is divided, then switch on memory management and caches |
| 6 | [`note::init`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/note.rs#L35-L52) | Read why the last run ended; needs mapped memory |
| 7 | [`console::init_screen`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/console.rs#L174-L185) | The log so far appears on the screen |
| 8 | [`boottags::cmdline`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/boottags.rs#L18-L30) | Read the options from the SD card's `cmdline.txt` |
| 9 | [`start_memory`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L210-L237) | Clear and test RAM, start the heap: `Vec` works from here |
| 10 | [`irq::init`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/irq.rs#L60-L66), [`timer::init`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/timer.rs#L55-L76) | Switch all interrupt sources off, then one on |
| 11 | [`cpu::enable_irq`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/cpu.rs#L177-L183) | Now interrupts may come |

After it returns, `kernel_main` arms the watchdog, checks the terminal engine and the cryptography, looks at the SD card and enters the main loop.

> [!NOTE]
> The watchdog, a timer that restarts a stuck machine, is armed only after `start_hardware`. A hang in the steps above is not caught by it. `vts.watchdog=off` on the command line decides whether it is armed at all, and the command line has to be read first.

### The first words

Step 2 deserves a closer look, because a serial port is the first thing most people write for a new board. Bits go out one after another over a wire, 115,200 each second. The port gets a clock of 48 MHz and has to divide it:

48,000,000 / (16 × 115,200) = 26.04

The hardware wants this as a whole number and a fraction in 64ths. The compiler does the sum:

[`crates/vts-kernel/src/uart.rs`, lines 29 to 34](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/uart.rs#L29-L34)

```rust
/// UART reference clock. Pinned to 48 MHz by `init_uart_clock` in
/// config.txt (also the firmware default).
const UART_CLOCK_HZ: u32 = 48_000_000;
const BAUD: u32 = 115_200;
/// Divisor = clock / (16 * baud), as a 16.6 fixed-point number, rounded.
const DIVISOR_X64: u32 = (UART_CLOCK_HZ * 4 + BAUD / 2) / BAUD;
```

The result is 1,667, which is 26 × 64 + 3. `init` writes 26 into one register and 3 into the other. The division happens while the kernel is compiled; the running program contains only the finished numbers. (The rule is in [BCM2835 ARM Peripherals](https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf), chapter 13, p. 183.)

Sending a byte shows a habit that runs through the whole kernel:

[`crates/vts-kernel/src/uart.rs`, lines 40 to 49](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/uart.rs#L40-L49)

```rust
/// Poll `FR` until `mask` bits are clear. Returns false after SPIN_LIMIT
/// polls.
fn wait_clear(mask: u32) -> bool {
    for _ in 0..SPIN_LIMIT {
        if read(FR) & mask == 0 {
            return true;
        }
    }
    false
}
```

Before a byte is written, the code asks whether the queue in the hardware has room. A loop "until there is room" could last for ever if the port were broken. A fault in the least important part would then stop the machine. So the loop has a limit, and a byte that cannot be sent is dropped.

### The boot data

Register `r2` holds the address of data left by the firmware. It can have two forms: a list called *ATAGS*, or a *device tree*, a binary description of the hardware. From either the kernel wants one thing, the command line.

[`crates/vts-board/src/atags.rs`, lines 22 to 33](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/atags.rs#L22-L33)

```rust
    let mut rest = memory;
    for i in 0..MAX_TAGS {
        let (header, _) = rest.split_first_chunk::<8>()?;
        let [a, b, c, d, tag @ ..] = *header;
        let size = u32::from_le_bytes([a, b, c, d]) as usize;
        let tag = u32::from_le_bytes(tag);
        if i == 0 && tag != ATAG_CORE {
            return None;
        }
        if tag == ATAG_NONE {
            return None;
        }
```

The list is a row of items. Each begins with its own length, counted in words of four bytes, and a number that says what it is. To get to the next item, you add the length.

This is data from outside. A damaged length could point anywhere. So the function never trusts it: `split_first_chunk`, `split_at_checked` and `checked_mul` give an `Option` instead of reading out of bounds or wrapping around, and `?` turns every doubt into "there is no command line". The number of items is limited as well. The reader for device trees, [`fdt::bootargs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/fdt.rs#L28-L62), works the same way.

## What you see

This is the beginning of the serial log of v0.1.2 in the emulator QEMU, with one long line cut:

```text
VTS1176 0.1.2
imprecise aborts: on
memory: ARM 0x0+0x1c000000, GPU 0x1c000000+0x4000000
mmu: on, 3 page table(s), control 0x0085187d
cpu: control 0x0085187d, aux control 0x00000007, ...
memory: 240 MB cleared in 64 ms
memory: 7706 samples fine, 8086 us
heap: 240 MB at 0x1000000..0x10000000, self-test ok (peak 4100 bytes, 0 in use)
Last reset: power-on (no note from the last run)
power management at entry: RSTC 0x00000102, RSTS 0x00001000, WDOG 0x00000000 (0 ms)
timer: 10 ms sleep took 12722 us, 1 wake-up interrupt(s)
r2 = 0x0 (ATAGS found at 0x100), cmdline: vts.watchdog=off (+0 firmware words)
watchdog: off (vts.watchdog=off)
```

You can now match lines with the table of steps. The next chapters explain the rest. QEMU emulates a board with 512 MiB of RAM, and its times are not those of the real board.

## From source to `kernel.img`

The build has four stages, all in [`scripts/build-kernel.sh`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/scripts/build-kernel.sh):

1. `cargo kernel` compiles. This is not a Cargo command but an alias, defined in [`.cargo/config.toml`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/.cargo/config.toml#L4-L13). For this target no ready-made standard library exists, so `core` and `alloc` are compiled from source as a part of the build (`-Zbuild-std`).
2. [`crates/vts-kernel/build.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/build.rs) runs on your computer during that build. It hands `link.ld` to the linker and packs the fonts.
3. [`scripts/check-frames.sh`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/scripts/check-frames.sh) looks at the finished machine code for functions that need too much stack. Chapter 9 says why.
4. `llvm-objcopy -O binary` strips everything a loader would have read. What is left is the flat image.

## Why it is done this way

- **As little assembly as possible.** `start.s` sets the stacks, writes zeros and switches one unit on. Everything else is Rust, including the memory map, because there the compiler can check something.
- **No second stage.** Some kernels copy themselves to another address or load a second program. This one runs where the firmware puts it.
- **`.data` needs no copying.** On many small controllers the program lies in flash memory, and initial values must be copied to RAM first. Here the firmware has put the whole image into RAM, so `.data` is already where it belongs.
- **The order is written down, not computed.** There is no list of drivers with dependencies. One function of about 50 lines can be read from top to bottom.

## Common misreadings

**"The kernel starts with `main`."** There is no `main`. The attribute `#![no_main]` says so. The first instruction is the first one in the image, and the linker script decides which one that is.

**"Statics are zero because Rust guarantees it."** Rust guarantees it on the condition that somebody keeps the promise. Normally the operating system does. Here it is a loop of three instructions.

**"After `cpsid if` nothing can interrupt us."** Ordinary interrupts are masked, but a forbidden memory access or an unknown instruction is not an interrupt that can wait. Until step 3 the project's own handlers are not installed. This is one reason to keep that stretch short.

## The rest of this part of the kernel

| Module | What it does |
| --- | --- |
| [`console.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/console.rs#L66-L90) | `Log` accepts formatted text. It sends each line to the serial port and, once there is one, to the screen. The last 48 lines are kept, so that those from before the screen can be painted later |
| [`led.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/led.rs#L1-L9) | Makes the green light blink from the main loop. A light that stays the same says that the loop has stopped, even without a cable |
| [`crates/vts-kernel/src/rng.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/rng.rs), [`crates/vts-board/src/rng.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/rng.rs) | Start and read the hardware random number generator. The public datasheet does not describe it, so offsets and order are taken from FreeBSD's driver. [Chapter 21](21-cryptography.md) uses the numbers |
| [`crates/vts-kernel/src/boottags.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/boottags.rs) | Decides which of the two forms of boot data is present. If `r2` is 0, which has been seen, it looks at the usual address `0x100` |
| [`crates/vts-kernel/src/tests.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/tests.rs), [`crates/vts-kernel/src/no_tests.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/no_tests.rs) | The same module in two versions. The build for users has the second one, without the built-in tests. [Chapter 25](25-testing.md) tells more |

## Summary

- The image is flat. Its first four bytes are the first instruction, and `link.ld` makes sure that this is `_start`.
- Assembly provides what Rust takes for granted: stacks, zeroed statics, a working floating-point unit.
- Each processor mode that is used gets a stack of its own.
- `kernel_main` never returns, so everything big happens in functions that do.
- Every step of the start has its place because a later step needs it. Loops that wait for hardware have a limit.

## Try it

- Boot the kernel in QEMU and explain each line of the log: [lab 5](labs/05-first-boot.md), steps 1 and 2.
- Compare the first bytes of `kernel.img` with the disassembly: [lab 2](labs/02-inside-the-kernel-image.md), steps 3 and 4.

1. What would happen if `KEEP(*(.text.boot))` stood after `*(.text .text.*)`?

<details>
<summary>Answer</summary>

Some other function would be placed at `0x8000`. The processor would run it without a stack and with random values in its registers. The build would succeed, because every symbol has an address. Nothing in the image says where to begin, so nobody would notice before the start.

</details>

2. `start.s` clears the stacks while it is running. Why does this not destroy anything?

<details>
<summary>Answer</summary>

It has only loaded stack pointers and has not stored anything on a stack yet. The loop keeps its addresses in registers. The first use of a stack comes with the call of `kernel_main`.

</details>

3. Why does `start_hardware` read the watchdog's registers before it sets up the serial port, although it can only print them later?

<details>
<summary>Answer</summary>

They describe how the firmware left the machine, and that is lost as soon as somebody writes to them. The values are kept in a local variable and logged near the end of the function.

</details>

Next: the machine runs, but slowly and without protection. [Chapter 7](07-memory-and-caches.md) switches on memory management and the caches.
