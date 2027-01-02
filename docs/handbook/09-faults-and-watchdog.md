# 9. When things go wrong: faults, panics, watchdog, reset note

An application that crashes leaves an operating system behind, which cleans up and may show a message. When this kernel crashes, nobody is left. This chapter shows how the terminal still tells what happened: with a red report on the screen, a restart by itself and a line in the next boot log. For the person in front of it, the difference is that between "it died" and "it stopped at this address while drawing the screen".

**You need:** [chapter 6](06-power-on.md) (stacks for each mode), [chapter 7](07-memory-and-caches.md) (page table, clean), [chapter 8](08-interrupts-and-time.md) (vector table). **Code:** [`crates/vts-kernel/src/vectors.s`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s), [`crates/vts-kernel/src/exceptions.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs), [`crates/vts-kernel/src/console.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/console.rs), [`crates/vts-kernel/src/watchdog.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/watchdog.rs), [`crates/vts-kernel/src/note.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/note.rs), [`crates/vts-board/src/fault.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/fault.rs), [`crates/vts-board/src/resetnote.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/resetnote.rs).

## The question

How can a program report its own death, if the part that reports may be damaged as well?

## The idea

### Four ways to fail

| What happens | Who notices | Example |
| --- | --- | --- |
| The processor cannot carry out an instruction | the processor, usually at once | a write to an address that is not mapped |
| The program finds that something is impossible | Rust code, which *panics* | an index beyond the end of an array |
| The program hangs | nobody inside | a loop whose end never comes |
| The power fails | nobody | |

The first two leave a moment in which code can still run. The third needs a helper from outside. After all of them the machine starts again, and it would be good to know why.

### Black box, dead man's switch, logbook

The terminal has three devices for this, and all three have models in the world outside.

The *fault report* is the last entry of a black box: what, where, in which state.

The *watchdog* is a dead man's switch. A train driver has to press a pedal again and again. If the presses stop, the train brakes. Nobody has to find out *why* they stopped. Here the main loop presses the pedal, and the brake is a restart of the chip.

The *reset note* is a logbook that lies outside the cabin. The kernel writes into it what it is about to do. After an accident, the next crew opens it.

This diagram shows how the three work together.

```mermaid
flowchart TD
    R["Main loop runs:<br/>note says<br/>'running,<br/>phase X',<br/>and kicks<br/>the watchdog"] -->|"forbidden access"| E["Exception:<br/>note says<br/>'exception at pc'"]
    R -->|"panic"| P["Panic handler:<br/>note says 'panic<br/>in phase X'"]
    R -->|"hangs"| W["Watchdog<br/>runs out"]
    E --> S["Red report<br/>on screen and<br/>serial line"]
    P --> S
    S --> H["Processor stops"]
    H --> W
    W --> B["Restart"]
    B --> N["Next boot reads the note:<br/>'Last reset: ...'"]
    N --> R
```

### A worked example: reading a fault status

When a memory access is refused, the processor leaves two numbers: the address, and a *fault status*. Suppose the status is `0x80f`. In binary that is `1000 0000 1111`.

- Bit 11 is 1: it was a **write**.
- Bit 10 and bits 3 to 0 form the reason: `0` and `1111`. In the table of the manual (ARM1176JZF-S TRM, Table 6-11) this is a *permission fault* on a page. The address exists, but the label in the page table forbids the access.

If the last digit were 7, that is `0111`, the reason would be a *translation fault*: nothing is mapped there.

So the two numbers together already form a sentence: "Somebody tried to write to a place that is read-only." The program has [a function](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/fault.rs#L55-L77) that builds such sentences.

## A forbidden write, from the instruction to the report

For testing, the kernel can break its own rules on request. (Only a test build can do this. A released kernel does not contain these tests.) With `vts.fault=text-write` on the command line, it writes a zero into its own code:

[`crates/vts-kernel/src/faulttest.rs`, lines 59 to 67](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/faulttest.rs#L59-L67)

```rust
        "text-write" => {
            let p = run as *const () as *mut u32;
            let _ = write!(
                out,
                "expect a permission fault writing code at {p:#010x?}\r\n"
            );
            // SAFETY: meant to fault, so it never completes: the handler stops the CPU.
            unsafe { write_volatile(p, 0) };
        }
```

`run` is the name of the function that contains this code. `run as *const () as *mut u32` turns the function into its address, and then into a pointer to a number. Rust allows the conversion. Only the write needs `unsafe`, and here the promise is a strange one: that it will fail.

The page table says that code is read-only. What follows?

### Step 1: the processor changes sides

The processor does not complete the store. As with an interrupt, it saves a return address and the old status, and changes mode. It jumps into the vector table, this time to the slot for *data aborts*. It is now in abort mode, with the stack pointer for abort mode that `start.s` left there.

### Step 2: save everything

[`crates/vts-kernel/src/vectors.s`, lines 36 to 48](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s#L36-L48)

```asm
.macro fatal vector, adjust
    sub     lr, lr, #\adjust
    sub     sp, sp, #16
    stmfd   sp!, {r0-r12, lr}
    mov     r0, #\vector
    b       fatal_common
.endm

undefined_entry:        fatal 1, 4
svc_entry:              fatal 2, 4
prefetch_abort_entry:   fatal 3, 4
data_abort_entry:       fatal 4, 8
fiq_entry:              fatal 7, 4
```

`.macro` defines a pattern of instructions that is inserted five times, with different numbers. Each kind of fault passes its number on in `r0`. The correction of the address differs: 8 bytes after a data abort, 4 otherwise (TRM, Table 2-8).

All 13 general registers go onto the stack. No interrupted program needs them, since the kernel will never go back. But they are evidence.

### Step 3: a look into the other room

Two important registers are missing: `sp` and `lr` of the interrupted code. They are hidden, because abort mode has its own under the same names. The entry code gets them by going back for a moment:

[`crates/vts-kernel/src/vectors.s`, lines 109 to 128](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s#L109-L128)

```asm
fatal_common:
    mrs     r1, spsr
    str     r1, [sp, #56]
    // Fetch the interrupted mode's sp and lr by switching to that mode for
    // a moment, IRQ and FIQ masked (user mode registers through system
    // mode, which shares them).
    mrs     r2, cpsr
    and     r3, r1, #0x1f
    cmp     r3, #0x10
    moveq   r3, #0x1f
    orr     r3, r3, #0xc0
    msr     cpsr_c, r3
    mov     r4, sp
    mov     r5, lr
    msr     cpsr_c, r2
    str     r4, [sp, #60]
    str     r5, [sp, #64]
    mov     r1, sp
    bl      exception_fault         // never returns
1:  b       1b
```

It takes the mode of the interrupted code from the saved status (`r1`) and sets the bits that mask interrupts (`0xc0`). It changes to this mode, copies `sp` and `lr` into the shared registers `r4` and `r5`, and returns. User mode has no privilege to come back, so the code uses *system* mode instead, which sees the same registers.

### Step 4: into Rust

The result is a block of 18 words on the stack. On the Rust side it has a type:

[`crates/vts-kernel/src/exceptions.rs`, lines 52 to 61](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs#L52-L61)

```rust
/// The interrupted state as saved by vectors.s.
#[repr(C)]
pub(crate) struct Frame {
    r: [u32; 13],
    pc: u32,
    spsr: u32,
    sp: u32,
    lr: u32,
    _pad: u32,
}
```

The assembly passes the address of the block, and Rust receives it as `&Frame`. No `unsafe` block marks this place, and still there is a promise: `vectors.s` must pass the address of a complete `Frame`. The compiler cannot check a call from assembly. `#[repr(C)]` keeps the order of the fields. Without it the compiler could rearrange them, and the report would show the wrong registers. The field `_pad` has no meaning. It makes the size a multiple of 8, which the calling convention demands for the stack.

### Step 5: first the note, then the report

[`crates/vts-kernel/src/exceptions.rs`, lines 65 to 81](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs#L65-L81)

```rust
extern "C" fn exception_fault(vector: u32, frame: &Frame) -> ! {
    let mut out = console::Report::start();
    // The note first, in case the report itself fails. A fault while
    // reporting another keeps the first one's note.
    let address = match Exception::from_vector(vector) {
        Some(Exception::DataAbort) => data_fault_registers().1,
        Some(Exception::PrefetchAbort) => instruction_fault_registers().1,
        _ => 0,
    };
    if !out.nested() {
        note::set(Reason::Exception {
            phase: note::phase(),
            vector,
            pc: frame.pc,
            address,
        });
    }
```

The order is deliberate. The report is a long journey through formatting, fonts and the framebuffer, and any of these could be what is broken. The note is 28 bytes. So it comes first.

What if the report fails with a second fault? Then the processor jumps to the same place again. `Report::start` has set a flag, and finds it set. The second report is *nested*. It goes to the serial line only, does not touch the screen and leaves the first note alone. The first fault is the interesting one.

### Step 6: what a person sees

This is the real output from QEMU, shortened by two lines of registers:

```text
fault test text-write: expect a permission fault writing code at 0x00063de0

*** data abort at pc 0x000642b4, in supervisor mode
    while running a fault test
    write to 0x00063de0: permission fault (page) (DFSR 0x80f)
    r0  0x00063de0      r1  0x00000000      r2  0x00000001      r3  0x00000000
    ...
    r12 0x00000000      sp  0x0025cf78  lr  0x00000002  cpsr 0x60000053
stopped.
```

`pc` is the address of the guilty instruction. With the program file of the same build, a disassembler or `addr2line` can turn it into a function and a line. On the screen the same text is white on red. It stays for 15 seconds, with a countdown in the title, so that it can be photographed. During this time the watchdog is still being kicked. Then this stops, and so does the processor.

## The guard under the stack

The main stack has 64 KiB. Each call of a function takes a piece of it. If calls go too deep, the stack grows beyond its lower end, into memory that belongs to something else. In many systems nothing happens at that moment. The damage shows later, somewhere else.

Here the 32 KiB below the stack are not mapped. The first access there is a fault:

```text
fault test stack-overflow: expect a translation fault in the guard 0x00247000..0x0024f000

*** data abort at pc 0x00108750, in supervisor mode
    while running a fault test
    write to 0x0024ec98: translation fault (page): address not mapped (DFSR 0x807)
```

`0x0024ec98` is 872 bytes below the lower end of the stack at `0x0024f000`. This is also the case for which abort mode needs a stack of its own. The main stack is full.

Why 32 KiB, when one page of 4 KiB is a guard as well? A function reserves all its stack at once, by subtracting a number from `sp`. If it needs 20 KiB and touches only the far end, it can *step over* a guard of 4 KiB without a fault. Some targets have the compiler insert test accesses for this case; this one does not. Therefore a script looks at the finished machine code in every build:

[`scripts/check-frames.sh`, lines 2 to 7](https://github.com/jankkhvej/vts1176/blob/v0.2.0/scripts/check-frames.sh#L2-L7)

```sh
# Fail if a function of the kernel takes more stack at once than the guard
# below the main stack is large.
#
# A function moves the stack pointer by its whole frame, and nothing touches
# the memory in between: this target has no stack probes. A larger frame could
# step over the guard (link.ld) onto the next stack without a fault.
```

```text
stack: the largest frame is 25280 bytes, the guard 32768
```

If a function ever needs as much as the guard, the build fails. An assumption has become a check.

## A panic is the polite version

Rust checks many things while the program runs: indexes, arithmetic, `unwrap` on `None`. If a check fails, the program *panics*. In a kernel without the standard library, the project has to say what that means:

[`crates/vts-kernel/src/main.rs`, lines 705 to 728](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs#L705-L728)

```rust
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    let mut out = console::Report::start();
    if !out.nested() {
        note::set(Reason::Panic(note::phase()));
    }
    let _ = write!(out, "\r\n*** panic while {}", note::phase().name());
    let (step, stage) = note::progress();
    let _ = progress(&mut out, note::phase(), step, stage);
    if vts_crypto::secrets_in_use() {
        let _ = write!(out, "\r\n    message not shown, it may hold a secret\r\n");
    } else {
        let _ = write!(out, "\r\n    {}\r\n", info.message());
    }
    if let Some(s) = heap::stats() {
        let _ = write!(
            out,
            "heap: {} of {} bytes in use, peak {}, {} refused\r\n",
            s.in_use, s.size, s.peak, s.failures
        );
    }
    let _ = write!(out, "stopped.\r\n");
    out.hold_then_stop()
}
```

It is the same pattern: note, report, stop. `heap::stats()` returns `None` if the panic came from inside the allocator, and then this line is left out.

After a panic in a normal Rust program, the stack is unwound: all values are dropped, file handles closed and locks released. For this target, a panic *aborts*. **No `Drop` runs.** Code must not rely on `Drop` for anything that has to happen even in a crash.

### Rust note: the report that keeps a secret

Registers may hold parts of a key, and the report goes to the screen and to a cable. So both handlers first ask `secrets_in_use()`.

- **It looks like** a setting.
- **It really is** a counter. Functions that work with secrets create a value of the type `Quiet` at their beginning. Creating it adds one, and its `Drop` subtracts one ([`crates/vts-crypto/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-crypto/src/lib.rs#L52-L77)).
- **Without it** each function would have to call "secret begins" and "secret ends" by hand, on each path, including the early exits with `?`.
- The rule from above fits in: after a panic `Drop` does not run, so the counter stays above 0, and the secret stays hidden. Here the missing `Drop` is on the safe side.

The test `vts.fault=crypto-panic` panics with a "key" in its message, and the report says:

```text
*** panic while running a fault test
    message not shown, it may hold a secret
```

## The watchdog

[`crates/vts-kernel/src/watchdog.rs`, lines 45 to 64](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/watchdog.rs#L45-L64)

```rust
/// Restart the countdown. Does nothing if the watchdog was not started.
pub(crate) fn kick() {
    if RUNNING.load(Ordering::Relaxed) {
        arm();
    }
}

/// Arm even if the watchdog is off (the hang test).
pub(crate) fn arm() {
    cpu::dmb();
    write(
        PM.plus(wdog::WDOG),
        wdog::wdog(TIMEOUT.load(Ordering::Relaxed)),
    );
    write(
        PM.plus(wdog::RSTC),
        wdog::rstc_arm(read(PM.plus(wdog::RSTC))),
    );
    cpu::dmb();
}
```

The watchdog is a counter in the chip that runs down. At zero, the chip is reset. `arm` writes the time into one register and "full reset at the end" into another. Doing the same again begins the countdown anew. This is called *kicking* the watchdog.

What to notice:

- `write` always goes through functions such as `wdog::wdog(...)`. They add the *password*: `0x5a` in the upper eight bits. FreeBSD's driver sends it with every write. Such a password protects a register from a program that has gone wrong and writes numbers at random.
- `kick` does nothing if the watchdog was not started. So all other code can call it without asking.
- The barriers at the start and the end of `arm` keep these accesses apart from those to other devices ([chapter 7](07-memory-and-caches.md#where-the-barriers-stand)).
- The time field has 20 bits, in units of 1/65,536 of a second. That gives just under 16 seconds at most.

The main loop kicks once per frame, at the beginning, with a limit of 2 seconds. A new frame normally begins 16 milliseconds after the one before. In the running loop, [this is the only kick](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L625-L628). If every driver kicked as well, a driver that hangs in a loop with a kick would never be noticed. Other kicks belong to code outside the loop: the wait for the SD card at the start, where [each state has a deadline](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/sd.rs#L122-L142), the holds that keep a text on the screen, and the tests.

> [!NOTE]
> The public datasheet of the chip does not describe the watchdog. Registers, password and layout are taken from FreeBSD's driver, whose licence allows it. [The file](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/wdog.rs#L29-L36) says exactly from which version. Version 11.1 of the emulator QEMU restarts as soon as the watchdog is armed, says a comment in the code, so tests run with `vts.watchdog=off`. That is version 0.2.0. Version 11.2.0 of QEMU waits about 2 seconds, and after 0.2.0 the tests leave the watchdog armed ([issue #279](https://github.com/jankkhvej/vts1176/issues/279)).

## The reset note

### Memory that nobody clears

After a restart by the watchdog the RAM still has most of its contents, because the power was never off. The kernel clears its own areas at the start. If it leaves a small place alone, this place carries a message from one run to the next.

[`crates/vts-board/src/resetnote.rs`, lines 145 to 159](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/resetnote.rs#L145-L159)

```rust
/// The note as stored: a magic word, the reason and progress in five
/// words (the last is the boot count), and a check word over all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Note {
    magic: u32,
    words: [u32; 5],
    check: u32,
}

fn check(magic: u32, words: &[u32; 5]) -> u32 {
    words
        .iter()
        .fold(magic ^ 0xa5a5_a5a5, |acc, w| acc.rotate_left(7) ^ w)
}
```

What to notice:

- After a real power-on there is noise in this place. How does the reader know a note from noise? By the *magic* number, which spells "VTS1", and by the *check* word, computed from all others. `fold` goes through the words with an accumulator; `rotate_left(7) ^ w` mixes each one in.
- Beyond that, [`read`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/resetnote.rs#L191-L221) rejects unknown kinds and phases and bits that are never set. The result is an `Option<Record>`. A number becomes a `Phase` only through [a search in the list of phases](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/resetnote.rs#L71-L87). To force it into the enum would take `unsafe`, and a number that is no variant would be undefined behaviour at once.
- `Reason` is an enum with data. An `Exception` has an address, a `Panic` has none. Packed into five words it becomes a format; as a Rust type it cannot be read wrongly.

### The trick: "running" is a cause of death

[`crates/vts-board/src/resetnote.rs`, lines 11 to 32](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/resetnote.rs#L11-L32)

```rust
pub enum Reason {
    /// Still running in this phase: if the next boot finds this, the
    /// watchdog (or the reset button) restarted a stalled system.
    Running(Phase),
    // ...
    /// Stopped by a Rust panic while in this phase.
    Panic(Phase),
    /// A restart that was wanted: for a new display mode, or by a test.
    Restart(Phase),
}
```

The main loop writes `Running(phase)` before each phase of its work: `Running(Render)`, `Running(Network)`. In a normal life that has no effect. If the loop hangs, nobody can write "I hang". But the last entry is still there. If the next boot finds `Running`, it knows that the previous run recorded neither a crash nor a wanted restart. Most likely it hung, and in this phase. (The reset button, or a very short power cut that the RAM survives, leaves the same entry.)

```text
Last reset: restarted while running a fault test, by the watchdog or the reset button [note at 8 MB: yes, at 12 MB: yes]
```

This line is from the test `vts.fault=hang`.

### Written through

[`crates/vts-kernel/src/note.rs`, lines 110 to 119](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/note.rs#L110-L119)

```rust
    let note = Note::new(reason, progress);
    if MAPPED.load(Ordering::Relaxed) {
        for at in COPIES {
            // SAFETY: mapped RAM that nothing else uses. The note is only written here,
            // from the main code or from the fatal exception path, which never returns to
            // the main code.
            unsafe { write_volatile(at as *mut Note, note) };
            cpu::clean_dcache(at, size_of::<Note>());
        }
    }
```

The call of `clean_dcache` is the one from chapter 7. Without it the note would be in the processor's cache, and a reset empties the cache. The very last entry, the important one, would be missing. The volatile write sees to it that the compiler does not combine several notes into one, although nobody reads them during this run.

### A place that survives

Why two copies, and why at 8 and 12 MiB? Because the firmware also uses RAM while it starts, and does not say where. [The project measured it](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L117), with 124 restarts of the board after filling the memory with a pattern:

- Everything from the end of the kernel up to the address `0x3e3000`, just below the 4 MiB mark, was overwritten each time.
- From there to 16 MiB nothing was ever lost.
- Just above 16 MiB some cache lines had lost their last writes. The paragraph below says why.
- Higher up, as far as 144 MiB, there was damage in places after most restarts of the second and third test. What writes there is not known.

There was a second surprise. Some words were lost although the processor's cache had been cleaned. They had been *read* shortly before the restart. The explanation in the brief is the second cache from chapter 7, the one of the graphics processor. It keeps lines that the ARM core has read, takes up later writes to them, and is lost at a reset. In normal work the terminal soon reads so much that the note's lines leave this cache. Only a restart right after the start can still cost the last entries.

The measuring program is part of the kernel's test build. It is a good example of the attitude behind this chapter: do not guess what the hardware does, ask it.

## Late faults

One kind of fault does not fit the picture. A write goes into the write buffer, and the program continues. If the bus refuses the write later, the fault arrives when the program is somewhere else. It is called an *imprecise abort*. Its `pc` is not that of the culprit.

The processor starts with these faults masked (TRM, 2.12.11). The kernel unmasks them early, for a report with an inexact address is better than none. But one may already be waiting, caused by whoever ran before. It would kill the new kernel for a fault that is not its own. [`unmask_aborts`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s#L72-L107) solves this with a second vector table that is in force for a few instructions only. Its slot for data aborts notes "there was one" and continues. Then the normal table comes back. The boot log says which case it was: `imprecise aborts: on`, or `imprecise aborts: on, one from before the start was dropped`.

## Why it is done this way

- **Every fault is final.** The kernel does not try to repair and go on. After a forbidden write nobody knows what else is damaged. A fresh start after a few seconds is more honest.
- **Interrupts are masked during the report**, and time is measured by polling. So the report depends on as little as possible.
- **There is no "blue screen" that waits for a key.** Reading a key would need the USB driver. The terminal comes back by itself, even if nobody is there.
- **One endless circle of restarts is prevented.** Suppose the check of the terminal engine crashes at the start. The next boot sees that in the note and [skips it once](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs#L290-L303). Otherwise the board would restart for ever.

## Common misreadings

**"The watchdog repairs hangs."** It ends them. The cause remains, and the note helps to find it.

**"With `Last reset: power-on` everything was fine."** It means that no valid note was found and that a bit in the reset status speaks for a power-on. The reverse is not certain either. RAM can survive a short interruption of power, so a valid note does not prove that the power was on all the time ([the project's brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L648)).

**"Rust programs cannot have memory faults."** Safe Rust prevents most of them. This kernel has `unsafe` code, C code for cryptography, and a stack that is finite. The MMU checks what the compiler cannot.

## The rest of this area

| Module | What it does |
| --- | --- |
| [`crates/vts-kernel/src/faulttest.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/faulttest.rs) | 13 faults on request, from `text-write` to `svc`. Only one of them runs per power-on, which a flag in the note ensures. `exec-data` uses `transmute`, which declares the bytes of one type to be another: here an address of data becomes a function. It is the only `transmute` in the kernel. [Chapter 25](25-testing.md) shows how a tool compares the reports with what is expected |
| [`crates/vts-kernel/src/ramtest.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/ramtest.rs), [`crates/vts-board/src/ramsurvey.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/ramsurvey.rs) | The measurement of what survives a restart. It fills the RAM with a pattern made from each address, restarts 30 times and looks for damage |
| [`crates/vts-board/src/fault.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/fault.rs) | Names and explanations for the numbers of the hardware |

## Summary

- A memory fault changes the processor's mode. The mode's own stack makes a report possible even if the main stack is full.
- The note comes before the report, because the report can fail.
- Unmapped memory below the stack turns silent damage into a fault. A check of each build ensures that no function can step over it.
- The watchdog catches what nobody inside can notice. The running loop kicks it in one place only.
- `Running(phase)`, found after a restart, means "it most likely hung there".
- After a panic no `Drop` runs.

## Try it

- Cause each fault in QEMU and decode the status by hand: [lab 7](labs/07-faults-on-purpose.md), steps 1 to 6.
- Let the kernel hang and read the note on the second boot: [lab 7](labs/07-faults-on-purpose.md), step 8.

1. A report says `DFSR 0x5` and `read of 0x30000000`. What happened?

<details>
<summary>Answer</summary>

Bit 11 is 0, so it was a read. The reason `0101` is a translation fault for a whole section. The first-level table has no entry for this MiB. `0x30000000` lies behind the registers of the devices, where nothing is mapped.

</details>

2. Why is it not enough to write the note only when something goes wrong?

<details>
<summary>Answer</summary>

In a hang, no code of ours recognises that something is going wrong. The entry has to be there beforehand. That is why the loop writes down what it is *about to do*.

</details>

3. Someone moves the kick into the timer interrupt, "because it is more regular there". What is lost?

<details>
<summary>Answer</summary>

A regular timer interrupt would still come while the main loop hangs. The watchdog would be kicked for ever, and the terminal would stay frozen. The kick has to come from the part whose life it is meant to prove.

</details>

Next: memory that is requested while the program runs. [Chapter 10](10-heap.md) builds a heap where there is no system to provide one.
