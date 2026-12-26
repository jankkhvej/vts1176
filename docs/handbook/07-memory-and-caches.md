# 7. Page tables, caches, barriers and the mailbox

This chapter is about what lies between a line of Rust that stores a number and the memory chip that keeps it. Three things sit there: a map that says what may be done where, a cache that makes copies, and buffers that change the order. The terminal needs all three: without the map there is no cache, and without the cache everything would be slow. But they also produce faults that look like witchcraft. A value was written, and somebody else does not see it.

**You need:** [chapter 3](03-the-machine.md) (addresses, bits, caches in one paragraph), [chapter 5](05-rust-without-a-system.md) (`unsafe`, `volatile`, `asm!`, atomics) and [chapter 6](06-power-on.md) (linker script). **Code:** [`crates/vts-board/src/mmu.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/mmu.rs), [`crates/vts-kernel/src/mmu.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs), [`crates/vts-kernel/src/cpu.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs), [`crates/vts-kernel/src/mailbox.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs), [`crates/vts-kernel/src/once.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/once.rs).

## The question

How can a kernel protect its own code from its own mistakes? And how do two processors, the ARM core and the graphics processor, exchange data in a memory that one of them sees only through copies?

## The idea

### A map with labels

Picture a large building with a doorkeeper on every corridor. The doorkeeper has a list: room 1, reading only. Room 2, reading and writing. Room 3, does not exist. Everyone who wants to enter a room is checked against the list, each time.

The doorkeeper is the *memory management unit* (MMU), a part of the processor. The list is the *page table*, which lies in ordinary memory and is written by the kernel. For each address the table holds two pieces of information:

1. **Where** the data really is. The address that the program uses is the *virtual* address, the one on the memory bus is the *physical* address.
2. **What is allowed** and how the memory behaves: read only, may hold code, may be cached.

Large operating systems use the first to give each program its own private memory. This kernel has no use for that, because it is only one program. Its map is an *identity map*: every address leads to itself. It is built for the second purpose, the labels.

There is one more reason, and it is the stronger one. On this processor [the data cache works only while the MMU is on](https://documentation-service.arm.com/static/5e8e294efd977155116a6ca3) (ARM1176JZF-S TRM, 6.4.3). With the MMU off, each read and write of data goes the long way to memory, strictly in order.

### Two levels of table

The processor can address 4 GiB. A label for every byte would need more memory than there is. So the table works in pieces:

- The *first-level table* has 4,096 entries, one for each MiB.
- If a whole MiB is of one kind, its entry says so. This is called a *section*.
- If a MiB is mixed, its entry points to a *second-level table* with 256 entries, one for each *page* of 4 KiB.

The processor cuts an address into parts to find the entry:

| Bits 31 to 20 | Bits 19 to 12 | Bits 11 to 0 |
| --- | --- | --- |
| which MiB (0 to 4095) | which page in it (0 to 255) | which byte in the page |

In hexadecimal this can be done by eye: three digits, two digits, three digits.

### A worked example: three addresses

The addresses are from a build of v0.2.0.

**`0x00063de0`**, an instruction in the code. The parts are `000`, `63`, `de0`. Entry 0 of the first level is a pointer, because the first MiB holds boot data and code, which carry different labels. Entry `0x63` of the second-level table is `0x0006321e`. The upper 20 bits give the physical page, `0x00063`, the same as before. The rest are the labels: cached, read-only, executable.

**`0x01234567`**, somewhere in the heap. The first part is `012`. The entry is `0x0120041e`. Its last two bits are `10`, which means "section". The whole MiB is cached, may be written, and must not be executed. No second table is needed.

**`0x30000000`**. The first part is `300`. The entry is 0, and that means "nothing here". The processor abandons the access and reports a fault.

This diagram shows the walk through the tables.

```mermaid
flowchart TD
    A["Address"] --> B["Bits 31 to 20:<br/>entry in first-level table"]
    B --> C{"Last two bits<br/>of the entry"}
    C -->|"00"| F["Fault: not mapped"]
    C -->|"10"| S["Section: 1 MiB<br/>with one label"]
    C -->|"01"| D["Bits 19 to 12:<br/>entry in second-level table"]
    D --> E{"Entry is 0?"}
    E -->|"yes"| F
    E -->|"no"| P["Page: 4 KiB<br/>with one label"]
    S --> R{"Access allowed<br/>by the label?"}
    P --> R
    R -->|"no"| G["Fault: permission"]
    R -->|"yes"| O["Access happens"]
```

Would each access to memory now need two more? No. The processor keeps the most recent answers in a small store of its own, the *translation lookaside buffer* (TLB).

## The map of the terminal

The kernel lists its regions once, at the start:

[`crates/vts-kernel/src/mmu.rs`, lines 91 to 128](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L91-L128)

```rust
    add(0, sym!(__text_start), Memory::ReadOnly);
    add(sym!(__text_start), sym!(__text_end), Memory::Code);
    add(sym!(__text_end), sym!(__rodata_end), Memory::ReadOnly);
    add(sym!(__rodata_end), sym!(__stacks_start), Memory::Data);
    // ...
    add(sym!(__svc_stack_bottom), sym!(__stack_top), Memory::Data);
    if let Some(split) = split {
        let page_down = |a: u32| a & !(mmu::PAGE - 1);
        let arm_end = page_down(split.arm.0.saturating_add(split.arm.1));
        add(sym!(__kernel_end), arm_end, Memory::Data);
        let (gpu, size) = split.gpu;
        add(
            page_down(gpu),
            page_down(gpu.saturating_add(size)),
            Memory::Uncached,
        );
    }
    let peripherals = PERIPHERAL_BASE as u32;
    add(
        peripherals,
        peripherals + PERIPHERAL_SIZE as u32,
        Memory::Device,
    );
    (list, n)
```

This is the result. The addresses in the middle come from the linker script and change with every build.

| From | What | Label | Why |
| --- | --- | --- | --- |
| `0` | boot data of the firmware | read-only | a stray write to address 0 is caught |
| `0x8000` | code | read-only, executable | nothing can alter a function |
| after it | constants | read-only | |
| after it | `.data` and `.bss` | read and write | |
| after it | four stacks | read and write | below each lies a guard that is not mapped |
| end of the kernel | rest of the ARM's RAM, with the heap | read and write | |
| above it | the graphics processor's RAM, with the framebuffer | read and write, not cached | the other side must see each write |
| `0x20000000` | 16 MiB of device registers | device | each access must really happen, once, in order |
| all else | nothing | not mapped | every access is a fault |

Only code is executable, and code cannot be written. This rule is often called *W^X*, "write or execute, never both". A bug that writes bytes into a buffer cannot turn them into a program.

### Five labels

[`crates/vts-board/src/mmu.rs`, lines 105 to 125](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/mmu.rs#L105-L125)

```rust
    const fn attributes(self) -> Attributes {
        // TEX 000, C 1, B 1: outer and inner write-back, no allocate on
        // write (the ARM1176 cache never allocates on write anyway).
        // TEX 001, C 0, B 0: outer and inner non-cacheable normal memory.
        // TEX 000, C 0, B 1: shared device.
        let (tex, c, b, apx, xn) = match self {
            Memory::Code => (0b000, 1, 1, 1, 0),
            Memory::ReadOnly => (0b000, 1, 1, 1, 1),
            Memory::Data => (0b000, 1, 1, 0, 1),
            Memory::Uncached => (0b001, 0, 0, 0, 1),
            Memory::Device => (0b000, 0, 1, 0, 1),
        };
        Attributes {
            tex,
            c,
            b,
            apx,
            ap: AP_PRIVILEGED,
            xn,
        }
    }
```

What to notice:

- The function is a `match` that returns a tuple. The numbers are bits from tables in the manual (TRM, Tables 6-1 and 6-2).
- `xn` means *execute never*. Of the five kinds, only `Code` has a 0 there.
- `Code` and `ReadOnly` have `apx` set to 1: nobody may write.
- `Uncached` and `Device` are both without a cache, and yet they are different. *Normal* memory that is not cached may still have its writes collected and merged. *Device* memory may not. For pixels, merging is welcome. For a register that sends a byte with each write, it would be a disaster.

One entry is then a matter of shifting bits into place:

[`crates/vts-board/src/mmu.rs`, lines 132 to 143](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/mmu.rs#L132-L143)

```rust
/// A first-level section descriptor (Figure 6-7): 1 MB at `base`.
pub const fn section(base: u32, memory: Memory) -> u32 {
    let a = memory.attributes();
    (base & 0xfff0_0000)
        | a.apx << 15
        | a.tex << 12
        | a.ap << 10
        | a.xn << 4
        | a.c << 3
        | a.b << 2
        | 0b10
}
```

`|` joins the parts, and `<<` binds more tightly than `|`. `const fn` allows the compiler to calculate such an entry in advance ([chapter 5b](05b-rust-at-compile-time.md)). `build` below calls it while the kernel runs, like any other function.

### Building the tables

`build` asks one question for each MiB: nothing, one kind, or a mixture?

[`crates/vts-board/src/mmu.rs`, lines 247 to 259](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/mmu.rs#L247-L259)

```rust
fn megabyte(regions: &[Region], lo: u32) -> Megabyte {
    let (lo, hi) = (u64::from(lo), u64::from(lo) + u64::from(SECTION));
    let mut touching = regions.iter().filter(|r| r.overlaps(lo, hi));
    match touching.next() {
        None => Megabyte::Unmapped,
        // Regions do not overlap, so one covering the whole megabyte is
        // the only one touching it.
        Some(r) if u64::from(r.start) <= lo && hi <= u64::from(r.end) => {
            Megabyte::Section(r.memory)
        }
        Some(_) => Megabyte::Pages,
    }
}
```

What to notice:

- `touching` is an iterator. Nothing has been computed when the variable is created. `next()` looks for the first region that overlaps the MiB.
- The arm `Some(r) if ...` has a *guard*: it applies only if the region covers the entire MiB. Otherwise the next arm says `Pages`.
- The addresses become `u64` first. The end of the last MiB is `0x1_0000_0000`, which does not fit into 32 bits.

This code never touches the hardware. It is in the crate `vts-board`, which is tested on a Mac. For the tests there is a second function, [`translate`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/mmu.rs#L278-L317), which walks finished tables the way the processor does. So a test can build a map and ask "where does this address lead, and with which label?" without having an MMU.

`build` returns an error for regions that overlap, are empty or do not begin at a page. A wrong map is thus a message in the log, with the MMU left off, and not a mystery.

### Rust note: a static that is only an address

[`crates/vts-kernel/src/mmu.rs`, lines 53 to 58](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L53-L58)

```rust
/// Address of a linker symbol.
macro_rules! sym {
    ($name:ident) => {
        (&raw const $name) as u32
    };
}
```

`macro_rules!` defines a macro ([chapter 5b](05b-rust-at-compile-time.md#code-that-writes-code)). `$name:ident` accepts a name, so `sym!(__text_end)` becomes `(&raw const __text_end) as u32`.

- **It looks like** the conversion of a variable's value to a number.
- **It really is** the conversion of its *address*. The linker script defined `__text_end` as a name for a place. In Rust it is declared as `static __text_end: u8` in an `extern` block, but there is no such byte. `&raw const` takes the address without creating a reference and without reading anything.
- **Without it**, that is, with `__text_end` read as a value, the program would get the first byte of whatever happens to lie there.
- **Also used in** [`crates/vts-kernel/src/exceptions.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs#L23-L31), for the table of exception handlers.

## Switching it on

Everything so far was numbers in memory. Now the processor has to begin to use them:

[`crates/vts-kernel/src/mmu.rs`, lines 177 to 191](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L177-L191)

```rust
    unsafe {
        asm!(
            "mcr p15, 0, {zero}, c7, c7, 0",
            "mcr p15, 0, {zero}, c7, c5, 6",
            "mcr p15, 0, {zero}, c8, c7, 0",
            "mcr p15, 0, {zero}, c7, c10, 4",
            "mcr p15, 0, {zero}, c2, c0, 2",
            "mcr p15, 0, {ttbr}, c2, c0, 0",
            "mcr p15, 0, {dacr}, c3, c0, 0",
            "mrc p15, 0, {ctrl}, c1, c0, 0",
            "orr {ctrl}, {ctrl}, {set}",
            "bic {ctrl}, {ctrl}, {clear}",
            "mcr p15, 0, {ctrl}, c1, c0, 0",
            "mcr p15, 0, {zero}, c7, c5, 4",
            zero = in(reg) 0u32,
```

Each `mcr` writes to a control register of the processor. In order: forget what is in both caches, in the branch predictor and in the TLB. Wait until that is done. Say that one table is enough for all addresses, and where it is. Say that labels are to be checked. Then read the control register, set the bits for MMU, caches and branch prediction, clear some old ones, and write it back. The last line throws away instructions that were already fetched under the old rules. The words in braces are placeholders with names. `zero = in(reg) 0u32` puts a 0 into a register of the compiler's choice, and [the lines after it](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L192-L198) do the same for the others.

There is a moment in it that deserves a pause. The instruction after the switch is fetched through the new map. If the map led somewhere else, the processor would go on at a different place in the middle of the function. With an identity map the next instruction is where it was. The [ARM Architecture Reference Manual](https://documentation-service.arm.com/static/5f8dacc8f86e16515cdb865a) (DDI 0100I, B4.2.3) strongly recommends this for the code that turns the MMU on.

**The promise behind `unsafe`:** the map covers this code, its stack and its data with unchanged addresses. The caller, [`mmu::init`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmu.rs#L134-L145), keeps it, because it has just built the map from the linker's own addresses. The safe boundary is `init`: whoever calls it cannot do anything wrong. A second call gets an error.

### Rust note: `TakeOnce`

The tables take 20 KiB and must live as long as the machine runs. So they are a static, wrapped in the type [`TakeOnce`](05-rust-without-a-system.md#a-value-that-is-handed-out-once) of chapter 5: the first caller of `take` gets the only exclusive reference, and everybody after that gets `None`. That is how a second call of `init` ends in an error.

This call is also the reason for a detail in `take`. An atomic `swap` would read and set the flag in one step. On this processor it is made from *exclusive* load and store instructions, and those are defined only for normal memory (ARM Architecture Reference Manual, A2.9.4). `init` comes before the MMU is on, when all memory counts as strongly ordered. So `take` masks interrupts and uses a plain load and a plain store.

## Caches: two truths about one address

### The picture

You work with a photocopy of a form, because the archive is far away. You make changes on your copy. As long as you alone need the form, that is fine, and much quicker. Then a colleague fetches the form from the archive. They see the old text.

The *cache* is the desk with copies. It is small and close to the processor. It works in *lines* of 32 bytes: whoever needs one byte gets the whole line. If the line is on the desk, a write changes only the copy at first. The line is then *dirty*, and goes to memory later, when its space is needed. This is a *write-back* cache. (If the line is not on the desk, this processor sends the write on to memory and makes no copy.)

The program itself never notices. It always looks at the desk first. The colleague is a device that reads or writes memory **without going through the processor's cache**. Two operations bring the sides together:

- *Clean*: write the changed lines to memory. The copies stay.
- *Invalidate*: throw the copies away. The next read gets the data from memory.

From this follow two rules:

1. Before a device **reads** our memory: clean.
2. After a device has **written** our memory, before we read it: invalidate.

The second rule has a condition. When the device begins to write, the cache must not hold a changed line of that memory. The processor may write such a line back at any time, and that would destroy what the device has just written. So the kernel cleans a buffer before it hands it over, even if the device is only going to write to it.

### Why one is `unsafe` and the other is not

[`crates/vts-kernel/src/cpu.rs`, lines 29 to 40](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L29-L40)

```rust
/// Write the data cache lines holding `[start, start + len)` back to RAM,
/// so a DMA master (the GPU) reads what the CPU wrote.
pub(crate) fn clean_dcache(start: usize, len: usize) {
    for line in lines(start, len) {
        // SAFETY: CP15 c7,c10,1 cleans one line by address. It changes no
        // data as seen by the CPU.
        unsafe {
            asm!("mcr p15, 0, {0}, c7, c10, 1", in(reg) line, options(nostack, preserves_flags));
        }
    }
    dsb();
}
```

[`crates/vts-kernel/src/cpu.rs`, lines 45 to 59](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L45-L59)

```rust
/// # Safety
///
/// Dirty data in those lines is lost: the range must cover whole lines that
/// the CPU has not written to since the last [`clean_dcache`].
pub(crate) unsafe fn invalidate_dcache(start: usize, len: usize) {
    debug_assert!(start.is_multiple_of(CACHE_LINE) && len.is_multiple_of(CACHE_LINE));
    for line in lines(start, len) {
        // SAFETY: CP15 c7,c6,1 invalidates one line by address. The caller
        // owns whole lines (see above), so no other data is discarded.
        unsafe {
            asm!("mcr p15, 0, {0}, c7, c6, 1", in(reg) line, options(nostack, preserves_flags));
        }
    }
    dsb();
}
```

Cleaning does not change what the program itself sees. As long as no device has the memory, at worst it wastes time. So `clean_dcache` is a safe function.

Invalidating can destroy data. Suppose a message of 52 bytes begins in the middle of a line. Next to it, in the same 32 bytes, lies the counter of another part of the program. The counter was just increased, but only in the cache. Now the line is dropped, and the counter has its old value again. Nothing in the source text connects the two.

Hence the contract in the comment, which no compiler can check: *whole lines, and nothing in them written since the last clean*. The function is `unsafe`, so the caller has to vouch for it.

The kernel makes the first half impossible to break by layout. Memory that is shared with a device begins at a multiple of 32 bytes and is a multiple of 32 bytes long. So it has no neighbours in its lines:

[`crates/vts-kernel/src/mailbox.rs`, lines 59 to 68](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L59-L68)

```rust
/// The memory the GPU works on, as whole data cache lines, so that their
/// maintenance touches nothing else. It is never a caller's own memory: an
/// answer that comes too late would overwrite what is there by then. The
/// mailbox passes only the upper 28 bits of its address.
#[repr(C, align(32))]
struct Shared([u32; MAX_WORDS]);

const _: () = assert!(align_of::<Shared>() == cpu::CACHE_LINE);

static mut SHARED: Shared = Shared([0; MAX_WORDS]);
```

`#[repr(C, align(32))]` demands the alignment. The line with `const _` is an assertion that the compiler evaluates: if someone changes one of the two numbers, the kernel does not build.

> [!WARNING]
> `volatile` does not help here. It makes the *compiler* carry out a read or write. The processor then does what it always does, and looks into its cache.

## Buffers and barriers

A write does not wait until the memory chip has accepted it. The processor puts it in a queue, the *write buffer*, and goes on. For ordinary data nobody can tell. With devices there are two problems.

**Order between devices.** The [datasheet of the chip](https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf) (section 1.3) warns that answers from two different devices may arrive in the wrong order. A program could take the answer of the timer for that of the serial port. Within one device the order is kept.

**The end.** Sometimes it matters that something *has happened*, for example that the message is in memory before the other side is told to read it.

A *barrier* is an instruction for such places. There are two kinds:

| Function | Name | Meaning |
| --- | --- | --- |
| [`dmb`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L11-L15) | data memory barrier | accesses before it come before those after it |
| [`dsb`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L24-L27) | data synchronisation barrier | wait here until everything before it is complete |

Later ARM processors have instructions with these names. This one does it by writing to a control register, so the code contains `mcr p15, 0, {0}, c7, c10, 5` (TRM, 3.2.22). That is why the kernel uses `asm!` even for something so small.

### Where the barriers stand

The datasheet asks for a barrier before the first write to a device and another after the last read from it, wherever an access to a different device may come before or after (BCM2835 ARM Peripherals, 1.3). A function cannot know which device its caller was busy with, or which one comes next. So the kernel gives this job to the functions of each device: those through which the rest of the program reaches the interrupt controller, the system timer, the watchdog and the serial port have a `dmb` before their first access and one after their last. Switching off an interrupt source looks like this:

[`crates/vts-kernel/src/irq.rs`, lines 83 to 88](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/irq.rs#L83-L88)

```rust
pub(crate) fn disable(irq: Irq) {
    let (offset, mask) = intc::control(irq, false);
    cpu::dmb();
    write(BASE.plus(offset), mask);
    cpu::dmb();
}
```

The clock is a special case. It is read in the middle of work with other devices, for example while the USB or SD card driver waits for an answer. So [`timer::now`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L85-L94) has the barriers inside, and no caller has to think of them. A few short helpers that run only inside such a function, or inside the interrupt handler, have none of their own.

A missing barrier is hard to find by testing. A fault would show only on the chip and only now and then, and QEMU does everything in order.

### Eight registers in one store

A store of eight registers at once helps with speed. For memory that is not cached, such a store to an address that is a multiple of 32 leaves the processor as one *burst*, one transfer of 32 bytes; elsewhere it leaves as two. A single store is a transfer of its own (TRM, 8.5.24 and 8.5.31). For the framebuffer, which is not cached, the difference is large. [The project measured](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L101) 253 MB/s with single 32-bit writes on the board and 1,018 MB/s with writes of eight words. [`copy_bursts`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L81-L102) does this, and [chapter 14](14-renderer.md) uses it.

## The mailbox: all of it in one call

The graphics processor runs its own firmware. The kernel has to ask it how the RAM is divided, and for a framebuffer, power for the USB controller and the Ethernet address. The way to ask is the *mailbox*: a few registers through which one number of 32 bits can pass.

One number is little. So the kernel writes a message in memory and sends its address. Addresses of messages are multiples of 16, so their lowest four bits are always 0. These bits are used for something else, the number of a *channel*. Channel 8 is for questions about properties. ([Firmware wiki, mailbox property interface](https://github.com/raspberrypi/firmware/wiki/Mailbox-property-interface).)

### One question, word by word

The first question of each boot is `memory_split`: how much memory belongs to whom?

| Word | Sent | Meaning |
| --- | --- | --- |
| 0 | 52 | length of the message in bytes (13 words) |
| 1 | 0 | this is a request |
| 2 | `0x00010005` | question: the ARM's memory |
| 3 | 8 | room for the answer in bytes |
| 4 | 0 | filled in by the answer |
| 5, 6 | 0, 0 | here come start and size |
| 7 to 11 | `0x00010006`, 8, 0, 0, 0 | the same for the graphics processor |
| 12 | 0 | end of the questions |

The answer is written **over the question**. In QEMU word 6 is afterwards `0x1c000000` and word 10 is `0x1c000000`: the ARM has the first 448 MiB, the rest begins there. On the project's board it is 192 MiB for the ARM and 64 MiB for the graphics processor ([the project's brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L126)).

### The journey

The very first question is asked while the MMU and the data cache are still off, because the map cannot be built without its answer. For every later message the caches matter. The next diagram shows the way of such a message through cache and memory.

```mermaid
sequenceDiagram
    participant C as Our code
    participant D as Data cache
    participant M as RAM
    participant G as GPU firmware
    C->>D: write question into SHARED
    C->>M: clean: lines go to RAM
    C->>C: dmb
    C->>G: mailbox: address and channel 8
    G->>M: read question
    G->>M: write answer over it
    G->>C: mailbox: same address and channel
    C->>D: invalidate: drop old lines
    C->>M: read answer (through the cache)
```

And this is the code:

[`crates/vts-kernel/src/mailbox.rs`, lines 90 to 114](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L90-L114)

```rust
    msg.0[0] = size_of_val(&msg.0) as u32;
    msg.0[1] = REQUEST;
    for (i, &word) in msg.0.iter().enumerate() {
        // SAFETY: inside SHARED (N is checked above), which the GPU does not
        // have now. Only this function uses it, and never from an interrupt.
        unsafe { shared.wrapping_add(i).write_volatile(word) };
    }
    // The GPU reads and writes the message in RAM, past the ARM data cache:
    // write our copy back first, and drop the cached lines before reading
    // the answer.
    cpu::clean_dcache(addr, size_of::<Shared>());
    PENDING.store(true, Ordering::Relaxed);
    dmb();
    write(MBOX_WRITE, bus | CHANNEL_PROPERTY);
    if !wait_answer(bus, end) {
        return false;
    }
    // SAFETY: whole lines of SHARED, which were written back above.
    unsafe { cpu::invalidate_dcache(addr, size_of::<Shared>()) };
    for (i, word) in msg.0.iter_mut().enumerate() {
        // SAFETY: as above; the GPU has just given it back.
        *word = unsafe { shared.wrapping_add(i).read_volatile() };
    }
    msg.0[1] == RESPONSE_OK
}
```

What to notice:

- The message is copied into the static `SHARED`, cleaned, sent, awaited, invalidated and copied back. You can tick off the two rules from above.
- The letter must not arrive before its contents. The `dsb()` at the end of `clean_dcache` sees to that: it waits until the cleaned lines have left the processor. The `dmb()` before the write to the mailbox register then follows the rule of the datasheet: a barrier where the program changes from one device to another.
- `bus | CHANNEL_PROPERTY` packs address and channel into one number. This works because the lowest four bits of the address are 0, which `align(32)` guarantees.
- The `unsafe` blocks promise that the GPU does not have `SHARED` at that moment. `call` itself keeps this promise, with the flag `PENDING` that is explained below. So `call` is a safe function and the safe boundary.
- `call` is generic over the length `N` of the message. The line `const { assert!(N <= MAX_WORDS) }` further up is checked by the compiler for each length that is used.

### Why not use the caller's own memory?

The first idea would be to send the address of `msg` itself. It is a local variable of the caller, so it lies on the stack. (This variant is not in the project.)

It works until the firmware takes too long. All waiting is limited here to one second. After that `call` gives up and returns `false`, the caller returns as well, and other functions use the same place on the stack. *Then* the firmware answers, and writes its 52 bytes into the middle of somebody's local variables.

Therefore the message lives in a static that nobody else uses. The flag `PENDING` remembers that an answer is still due. The next call waits a little for it first, so that a late answer is not taken for the answer to a new question:

[`crates/vts-kernel/src/mailbox.rs`, lines 77 to 88](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L77-L88)

```rust
pub(crate) fn call<const N: usize>(msg: &mut Message<N>) -> bool {
    const { assert!(N <= MAX_WORDS) };
    let shared = (&raw mut SHARED).cast::<u32>();
    let addr = shared as usize;
    let bus = arm_to_bus(addr);
    if PENDING.load(Ordering::Relaxed) && !wait_answer(bus, timer::now() + LATE_US) {
        return false;
    }
    let end = timer::now() + ANSWER_US;
    if !wait_status_clear(STATUS_FULL, end) {
        return false;
    }
```

In Rust terms: a device that writes to memory holds a mutable reference that the compiler does not know about. The lifetime of that reference ends when the device has finished, not when the function returns.

### Hardware note: two numbers for one place

`arm_to_bus` adds `0x40000000` to the address before it is sent.

- **It looks like** an address outside the RAM.
- **It really is** the same RAM, as seen by the other parts of the chip. They use *bus addresses*. The upper two bits of a bus address choose the way to the memory: through a second cache of 128 KiB, which belongs mainly to the graphics processor, or around it (BCM2835 ARM Peripherals, 1.2 and the footnote on p. 6).
- **Where the value comes from:** FreeBSD's driver, as the comment in the code says. The firmware wiki asks for the *physical* address on this channel. The kernel sends the bus address, and this works on the board and in QEMU.
- **Also used in** the USB driver ([chapter 15b](15b-usb-controller.md)), whose controller reads and writes memory by itself and needs bus addresses.

The ARM core has no second cache of its own. But by default its accesses pass through this one ([Raspberry Pi documentation, `disable_l2cache`](https://www.raspberrypi.com/documentation/computers/legacy_config_txt.html)). Cleaning the processor's cache does not empty the second one. For a message to the graphics processor that does not matter, as it looks in the same place. For data that has to survive a restart it does, as [chapter 9](09-faults-and-watchdog.md) tells.

## Why it is done this way

- **One map, built once.** It never changes after the start, so no code has to handle the change of a table in use.
- **As coarse as possible.** Where a MiB is uniform it is one section. One entry in the TLB then covers 1 MiB instead of 4 KiB.
- **Logic and switch are separate.** 200 lines of calculation can be tested anywhere. About 30 lines of assembly cannot, and they are kept short.
- **If the firmware does not answer** the question about the memory, only the kernel and the registers are mapped. There is then no heap and no terminal, but the serial log can still say what happened.

## Common misreadings

**"An MMU means virtual memory, processes and swapping."** It can. Here it means permissions and permission to cache.

**"A barrier empties the cache."** No. A barrier orders and waits. Data moves from the cache to memory only through a clean, or when a line is pushed out.

**"Reading address 0 is caught."** Not here. The first page holds boot data, so it is mapped for reading. A *write* to it is a fault.

**"More memory should be mapped, to be on the safe side."** The other way round. An address that is not mapped is a trap for errors. Each region that is mapped without need hides some.

## Summary

- The page table is a list of labels: what may be done with each part of memory. All addresses stay as they are.
- The MMU must be on for the data cache to work.
- Code can be executed but not written; everything else can never be executed.
- Clean before a device reads, invalidate after it has written. Invalidating can lose a neighbour's data, so shared memory consists of whole cache lines.
- Barriers keep the order between devices, and between a message and its announcement.
- Memory that a device may still write to must not be on the stack.

## Try it

- Translate an address by hand and check it with `translate` in a test: [lab 6](labs/06-calculate-then-test.md), step 3.
- Write to the code and to address 0 (`vts.fault=text-write`, `vts.fault=null-write`): [lab 7](labs/07-faults-on-purpose.md), steps 1 to 3.

1. A buffer is 40 bytes long and begins at an address that is a multiple of 32. Is it safe to invalidate it?

<details>
<summary>Answer</summary>

Not by itself. It covers one line and 8 bytes of a second. The other 24 bytes of that line may belong to something else, whose changes would be lost. The buffer has to be extended to 64 bytes.

</details>

2. Which kind of entry does the first-level table have for the MiB that begins at `0x20000000`, and which for the one at `0x21000000`?

<details>
<summary>Answer</summary>

The first is a section with the label `Device`, since the 16 MiB of registers cover it completely. The second lies directly behind them. Its entry is 0, and any access is a fault.

</details>

3. Why is the message cleaned from the cache as the whole `SHARED`, although it may use only 13 of the 40 words?

<details>
<summary>Answer</summary>

The later invalidate drops the whole `SHARED`. Its contract demands that nothing in these lines has been written since the last clean. Cleaning and invalidating the same range keeps the contract for each length of message.

</details>

Next: the machine is fast and protected, but it can only do one thing after another. [Chapter 8](08-interrupts-and-time.md) teaches it to be interrupted, and to sleep.
