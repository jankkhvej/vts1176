# 5. Rust without an operating system

The terminal starts with nothing beneath it: no operating system, no `main`, no memory allocator, and devices that are reached through plain addresses. The compiler cannot check what a device does. So there are places in the kernel where a person has to promise something, and the word `unsafe` marks them. When one of these promises is wrong, the person at the terminal sees garbage, a frozen screen or a restart, often far from the mistake. This chapter shows how the project keeps such places few, small and provable.

**You need:** [chapter 3](03-the-machine.md) for registers of devices, memory-mapped addresses and interrupts, and [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) for ownership, borrowing and traits. **Code:** [`vts-kernel/src/mmio.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmio.rs), [`vts-kernel/src/once.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/once.rs), [`vts-kernel/src/cpu.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs), [`vts-kernel/src/uart.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/uart.rs), [`vts-kernel/src/main.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs).

## The question

How can a language that checks everything talk to hardware that it knows nothing about, without giving up its checks everywhere else?

## The idea

### A switch room with a door

Think of a building with a high-voltage switch room. The people in the offices use light switches and need no training. The switch room has one door, a sign on it, and inside a list on the wall: what has to be true before you touch this.

The offices are *safe Rust*. The compiler checks each line. The switch room is an *unsafe block*: `unsafe { ... }`. Inside, a few more operations are allowed. The compiler does not know when they are right, so the author has to. The list on the wall is a comment that begins with `SAFETY:`.

The art is to build the light switch: a function that is unsafe inside, and that nobody can use wrongly from outside. This is a *safe wrapper*.

### What the promise protects

If a promise is broken, the result is *undefined behaviour*. This does not mean "a crash". The compiler builds the program on the assumption that certain things never happen: two exclusive references to one value, a `bool` that is neither 0 nor 1, an access to memory that is gone. If one of them happens after all, nothing that the program does is predictable, also in lines that look correct ([Reference, Behavior considered undefined](https://doc.rust-lang.org/reference/behavior-considered-undefined.html)). A safe wrapper has to make this impossible for every caller, including one who has not read the comment.

### A worked example: one address

The serial port of the board has a register that tells its state. The block of all device registers begins at `0x2000_0000`. The serial port lies `0x20_1000` after that, and its flag register `0x18` further:

| Part | Value |
| --- | --- |
| start of the device registers | `0x2000_0000` |
| serial port | + `0x0020_1000` |
| flag register | + `0x0000_0018` |
| address | `0x2020_1018` |

Bit 5 of the number at this address is 1 while the port's queue is full. For Rust, `0x2020_1018` is a number like any other. That there is a register, that reading it is harmless, and that its value changes without the program: all this is knowledge from a [datasheet](https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf) (chapter 13 there). It has to enter the program somewhere.

The diagram shows where: in one small layer.

```mermaid
flowchart TD
    app["Main loop<br/>and drivers:<br/>mostly<br/>safe code"] --> uart["uart.rs,<br/>timer.rs:<br/>safe code,<br/>names the<br/>registers"]
    uart --> mmio["mmio.rs:<br/>safe functions,<br/>two unsafe<br/>blocks"]
    mmio --> dev["Registers of<br/>the devices:<br/>0x2000_0000<br/>to 0x20ff_ffff"]
    app --> logic["vts-board,<br/>vts-usb, vts-sd:<br/>no unsafe code<br/>possible"]
```

## A program without a system

This is the beginning of the kernel:

[`crates/vts-kernel/src/main.rs`, lines 30 to 39](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs#L30-L39)

```rust
#![no_std]
#![no_main]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(clippy::multiple_unsafe_ops_per_block)]
// ...
extern crate alloc;
```

**`#![no_std]`** changes which library the program uses. The standard library has three layers:

| Layer | Contains | Needs |
| --- | --- | --- |
| `core` | numbers, `Option`, slices, iterators, atomics | nothing |
| `alloc` | `Vec`, `String`, `Box` (one value on the heap) | something that hands out memory |
| `std` | the two above, and files, threads, network, clock | an operating system |

A normal program gets `std`. With `no_std` it gets `core` ([Reference, Preludes](https://doc.rust-lang.org/reference/names/preludes.html#the-no_std-attribute)). `extern crate alloc;` asks for the middle layer by name. The project then has to say who hands out memory, and [chapter 10](10-heap.md) does. This is why you read `use core::fmt::Write;` in the kernel where other Rust programs say `std::fmt`. It is the same thing.

Most of the project's crates are `no_std` too. Where their tests need the full library, two lines add it for the tests only: `#[cfg(test)] extern crate std;`.

**`#![no_main]`** says that there is no function `main`. On a desktop, a piece of start-up code from the system calls `main`. Without this attribute the compiler refuses the kernel with the error E0601: there is no `main`. The real entry is a piece of assembly, `_start`, and it calls a function that begins like this:

[`crates/vts-kernel/src/main.rs`, line 112](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs#L112)

```rust
extern "C" fn kernel_main(boot_tags: usize) -> ! {
```

The type after the arrow is `!`, called *never*. The function does not return, as there is nothing to which it could return. `extern "C"` lets assembly call it, and is explained [below](#assembly-and-extern-c). [Chapter 6](06-power-on.md#the-first-function-in-rust) shows the whole function.

### The target, and building the library

A *target* is the kind of machine for which the compiler produces code. This one is called `armv6-none-eabihf`: an ARM processor of version 6, `none` for no operating system, and `eabihf` for the convention by which functions pass arguments, with floating-point numbers in the registers of the floating-point unit.

Rust sorts targets into tiers of support. This is one of Tier 3, and for these there is no finished library to download ([rustc book, armv6-none-eabihf](https://doc.rust-lang.org/nightly/rustc/platform-support/armv6-none-eabi.html)). So `core` and `alloc` are compiled from source together with the kernel:

[`.cargo/config.toml`, lines 4 to 13](https://github.com/jankkhvej/vts1176/blob/v0.2.0/.cargo/config.toml#L4-L13)

```toml
[alias]
kernel = [
    "build",
    "--package", "vts-kernel",
    "--target", "armv6-none-eabihf",
    "--release",
    "--locked",
    "-Zbuild-std=core,alloc",
    "-Zbuild-std-features=compiler-builtins-mem",
]
```

`cargo kernel` is a short name for all this. The flag `-Zbuild-std` works only with a nightly version of the compiler, so the project uses one, fixed to an exact date in [`rust-toolchain.toml`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/rust-toolchain.toml). The last line adds functions such as `memcpy`. The compiler itself calls them when it has to copy large values.

The overflow checks of [chapter 4b](04b-rust-for-many-types.md#arithmetic-that-may-not-wrap) apply to the library as well, because it is compiled here with the same settings.

## One register, in five versions

Now the switch room. We want two things from the serial port: wait until its queue has room, and send two characters, `H` (72) and `i` (105). *Versions 1 to 4 are not in the project.*

### Version 1: a number is not a pointer

```rust
fn main() {
    let clock = 0x2000_3004 as *const u32;
    let now = *clock;
    println!("{now}");
}
```

`*const u32` is a *raw pointer*: an address with a type, and nothing else. A reference `&u32` is always valid, which is checked while compiling. A raw pointer may be anything. `*mut u32` is the variant for writing. Making one is allowed everywhere. Following it is not:

```text
error[E0133]: dereference of raw pointer is unsafe and requires unsafe block
 --> nounsafe.rs:3:15
  |
3 |     let now = *clock;
  |               ^^^^^^ dereference of raw pointer
  |
  = note: raw pointers may be null, dangling or unaligned; they can violate aliasing rules and cause data races: all of these are undefined behavior
```

This example reads the timer. The fault is the same for every device: the compiler has no reason to believe in this address.

### Version 2: a promise, and a loop that never ends

We know the address from the datasheet, so we promise:

```rust
const FR: *const u32 = 0x2020_1018 as *const u32;
const DR: *mut u32 = 0x2020_1000 as *mut u32;

pub fn wait_plain() { unsafe { while *FR & 0x20 != 0 {} } }
pub fn hi_plain() { unsafe { *DR = 72; *DR = 105; } }
```

It compiles without a warning. This is what the pinned compiler makes of it for the board's processor, at the kernel's optimisation level 2 (the words after `;` are added here):

```text
wait_plain:
	ldr	r0, .LCPI4_0        ; r0 = 0x2020_1018
	ldrb	r0, [r0]            ; read once
	tst	r0, #32             ; bit 5 set?
	bxeq	lr                  ; no: return
.LBB4_1:
	b	.LBB4_1             ; yes: jump here, for ever

hi_plain:
	ldr	r0, .LCPI2_0        ; r0 = 0x2020_1000
	mov	r1, #105
	str	r1, [r0]            ; only the 'i'
	bx	lr
```

The register is read once. If the queue is full at that moment, the program hangs, although the queue empties a moment later. And the `H` has vanished.

This is not an error in the compiler. For ordinary memory both changes are right. Memory that nobody writes does not change, so reading it again is a waste. A value that is overwritten before anybody reads it need not be written. The compiler did not know that this is no ordinary memory. It also read a single byte, where the author had asked for 32 bits.

### Version 3: volatile

A *volatile* access is an access that is itself the purpose. The compiler has to perform it, once for each time that the program reaches it, and in the same order relative to other volatile accesses ([core, `read_volatile`](https://doc.rust-lang.org/core/ptr/fn.read_volatile.html)).

```rust
pub fn wait_volatile() { unsafe { while FR.read_volatile() & 0x20 != 0 {} } }
pub fn hi_volatile() { unsafe { DR.write_volatile(72); DR.write_volatile(105); } }
```

```text
wait_volatile:
	ldr	r0, .LCPI5_0
.LBB5_1:
	ldr	r1, [r0]            ; read all 32 bits, each time
	tst	r1, #32
	bne	.LBB5_1             ; still full: again
	bx	lr

hi_volatile:
	ldr	r0, .LCPI3_0
	mov	r1, #72
	str	r1, [r0]            ; 'H'
	mov	r1, #105
	str	r1, [r0]            ; 'i'
	bx	lr
```

### Version 4: an address that cannot be wrong

Volatile accesses are right, but still unsafe, and every driver would be full of them. We would like a safe function. A first attempt:

```rust
pub fn read(address: usize) -> u32 {
    unsafe { (address as *const u32).read_volatile() }
}
```

This is a light switch with bare wires. It is called safe, and `read(0)` or `read(3)` from anywhere in the program goes to a wrong place. Whoever writes `unsafe` inside a safe function promises for *all* arguments. So the bad arguments have to disappear, and a type does this:

[`crates/vts-kernel/src/mmio.rs`, lines 11 to 28](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmio.rs#L11-L28)

```rust
/// A 32-bit register in the peripheral block. There are no others: the address is checked when
/// this is made, which for a constant is while it is compiled.
#[derive(Clone, Copy)]
pub(crate) struct Reg(usize);

impl Reg {
    /// The register so many bytes from the start of the block.
    pub(crate) const fn at(offset: usize) -> Reg {
        assert!(offset < PERIPHERAL_SIZE && offset.is_multiple_of(4));
        Reg(PERIPHERAL_BASE + offset)
    }

    /// The register so many bytes after this one, the first of a device.
    pub(crate) const fn plus(self, offset: usize) -> Reg {
        assert!(offset < PERIPHERAL_SIZE);
        Reg::at(self.0 - PERIPHERAL_BASE + offset)
    }
}
```

`Reg` is a newtype around an address ([chapter 4](04-rust-to-read.md#a-name-around-one-value)). Its field is private to this file. The only ways to make a `Reg` are `at` and `plus`, and both check: inside the block of the devices, and a multiple of 4. A `Reg` is thus a proof that somebody has looked at the address.

The check costs nothing at run time in most places, because `at` is a `const fn` and the registers are constants. Here is what happens with a wrong number, in a small copy of this type:

```text
error[E0080]: evaluation panicked: assertion failed: offset < 0x0100_0000 && offset.is_multiple_of(4)
  --> reg.rs:11:18
   |
11 | const CLO: Reg = Reg::at(0x3003);
   |                  ^^^^^^^^^^^^^^^ evaluation of `CLO` failed inside this call
   |
note: inside `Reg::at`
  --> reg.rs:6:9
   |
 4 | impl Reg {
 5 |     const fn at(offset: usize) -> Reg {
 6 |         assert!(offset < 0x0100_0000 && offset.is_multiple_of(4));
```

The wrong address is not found on the board, nor in a test. The program does not come into being. [Chapter 5b](05b-rust-at-compile-time.md) is about this and other work that the compiler does in advance.

### Version 5: the project's functions

[`crates/vts-kernel/src/mmio.rs`, lines 30 to 42](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mmio.rs#L30-L42)

```rust
/// Read a register.
pub(crate) fn read(reg: Reg) -> u32 {
    // SAFETY: an aligned address inside the peripheral block (see `Reg`), which is always
    // mapped, before the MMU is on and after. Nothing there is memory of ours.
    unsafe { read_volatile(reg.0 as *const u32) }
}

/// Write a register. It can start a device's own access to the RAM (DMA): whoever gives it an
/// address answers for that.
pub(crate) fn write(reg: Reg, value: u32) {
    // SAFETY: as in `read`.
    unsafe { write_volatile(reg.0 as *mut u32, value) }
}
```

These functions are safe. (The *MMU* in the comment is the unit that translates and protects addresses, see [chapter 7](07-memory-and-caches.md).) The whole contract:

| | |
| --- | --- |
| The promise | the address is aligned, is inside the block of the devices, and is not memory that Rust manages |
| Who keeps it | `Reg::at`, by its checks, and the page tables, which always map this block ([chapter 7](07-memory-and-caches.md)) |
| The safe boundary | the file `mmio.rs`; outside of it nobody needs `unsafe` to use a register |
| What remains | a write can tell a device to copy data into RAM by itself, and the comment gives this duty to the caller |

The last row is honest: the type cannot express everything. The drivers that hand addresses to devices have to be read with more care ([chapter 15b](15b-usb-controller.md)).

With this layer, the driver of the serial port reads like ordinary code:

[`crates/vts-kernel/src/uart.rs`, lines 40 to 80](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/uart.rs#L40-L80)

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
// ...
/// Send one byte. Dropped if the transmit FIFO stays full.
pub(crate) fn write_byte(byte: u8) {
    if wait_clear(FR_TXFF) {
        write(DR, u32::from(byte));
    }
}
```

The *FIFO* in the comment is the queue in the device: first in, first out. `wait_clear` also shows a habit of the project: waiting for a device has a limit. After 100,000 attempts the function gives up, and the character is dropped.

### What volatile does not do

- It is not a tool for sharing a variable with an interrupt handler. For that Rust has the atomic types, which come later in this chapter.
- It does not join several steps into one. If an interrupt comes between a volatile read and a volatile write, a change made by the handler is lost. (An atomic `load` followed by an atomic `store` has the same gap. Only a single operation such as `fetch_add` closes it, or masking the interrupts.)
- It binds the compiler, not the hardware. The chip may let accesses to *different* devices arrive in another order. A *memory barrier* prevents this: [`cpu::dmb()`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L5-L15), used where the program changes from one device to another. The functions of a driver that the rest of the program calls put one before their first access and one after their last. (`write_byte` above has none, because `write_str`, which calls it, has them.) [Chapter 7](07-memory-and-caches.md#where-the-barriers-stand) explains barriers.

## Rust note: unsafe

**Looks like:** a switch that turns off the checks.

**Really is:** permission for a short list of operations. In this project you meet these ([Reference, Unsafety](https://doc.rust-lang.org/reference/unsafety.html) has the full list):

- following a raw pointer,
- calling a function that is marked `unsafe`,
- reading or writing a `static mut`,
- implementing a trait that is marked `unsafe`,
- declaring functions of another language, and assembly.

Types, borrowing and lifetimes are checked inside the block as anywhere else.

The word has two directions. `unsafe { ... }` says: *I have kept the rules.* `unsafe fn` says: *you must keep the rules, and they are written here.* This function copies pixels, 32 bytes at a time:

[`crates/vts-kernel/src/cpu.rs`, lines 76 to 85](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L76-L85)

```rust
/// # Safety
///
/// `src` and `dst` are 4-byte aligned, `len` is a multiple of [`BURST`],
/// `src..src + len` is readable, `dst..dst + len` is writable, and the two
/// do not overlap.
pub(crate) unsafe fn copy_bursts(dst: *mut u8, src: *const u8, len: usize) {
    debug_assert!(dst as usize % 4 == 0 && src as usize % 4 == 0 && len.is_multiple_of(BURST));
    let (mut d, mut s) = (dst, src);
    let end = src.wrapping_add(len);
    while s != end {
```

The section `# Safety` is the contract for the caller. The function cannot check it: it does not know how much memory lies behind a raw pointer. `debug_assert!` checks a part of it, but only in debug builds, and the kernel is always a release build.

**Without it:** drivers would have to be written in another language, and nobody could search for the dangerous places. Here you can. By a count of the lines, the kernel crate contains 83 `unsafe` blocks. The USB logic, the SD card driver, the file system and the terminal session contain none, and `#![forbid(unsafe_code)]` keeps it so.

**Also used in:** the call of C code ([chapter 21](21-cryptography.md)), the heap ([chapter 10](10-heap.md)), the framebuffer ([chapter 12](12-framebuffer.md)).

The project's checks insist on two habits. [One setting](https://github.com/jankkhvej/vts1176/blob/v0.2.0/Cargo.toml#L81) demands an `unsafe` block even inside an `unsafe fn`, so that each dangerous line is marked by itself. [Another](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs#L33) asks for a block for each single operation, with a comment of its own.

## Data for everyone: statics

An interrupt handler gets no arguments. If it wants to tell the main program something, both have to know a place in advance. Such a place is a *static*: a variable that exists as long as the program runs, at a fixed address. (A `const` is different. It is a value without a fixed address, inserted wherever it is used.)

Everybody can reach a static at any time. That contradicts "many readers or one writer", so Rust is strict here. This attempt, not in the project, uses `Cell`, a library type whose content can be changed through a shared reference:

```text
error[E0277]: `Cell<u32>` cannot be shared between threads safely
 --> rc.rs:3:15
  |
3 | static TICKS: Cell<u32> = Cell::new(0);
  |               ^^^^^^^^^ `Cell<u32>` cannot be shared between threads safely
  |
  = help: the trait `Sync` is not implemented for `Cell<u32>`
  = note: if you want to do aliasing and mutation between multiple threads, use `std::sync::RwLock` or `std::sync::atomic::AtomicU32` instead
```

*`Sync`* is a trait without functions, a label: "several threads may use a shared reference to this at the same time". The compiler puts the label on types by itself, if all their parts have it. Each static needs it, except a `static mut`, for which the author alone is responsible. This kernel has no threads, but the compiler does not know that, and an interrupt is similar enough: it comes in the middle of something else.

`Cell` is one of the types with *interior mutability*: they can be changed although only a shared reference exists. All of them are built on one basic type, `UnsafeCell`. Rust normally assumes that data behind a `&T` does not change. `UnsafeCell` lifts this assumption for its content, and leaves it to the author to prevent chaos ([core, `UnsafeCell`](https://doc.rust-lang.org/core/cell/struct.UnsafeCell.html)).

The kernel uses statics in three ways, and the next three sections show one each:

| Need | Means |
| --- | --- |
| a number shared with an interrupt | an atomic |
| a large thing with one user | `TakeOnce` |
| memory that a device reads or writes | `static mut` with raw pointers |

## A counter and an interrupt

The kernel counts the interrupts that it has served. The counter is a `static SERVED: AtomicU32`. An *atomic* is a number that can be changed through a shared reference, and whose operations are never seen half done.

[`crates/vts-kernel/src/irq.rs`, lines 90 to 103](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/irq.rs#L90-L103)

```rust
/// Called from vectors.s in IRQ mode, IRQs masked.
#[unsafe(no_mangle)]
extern "C" fn irq_handler() {
    // ...
    for _ in 0..MAX_PER_IRQ {
        let Some(irq) = pending() else {
            break;
        };
        // Single core and IRQs do not nest: plain load + store is enough.
        SERVED.store(
            SERVED.load(Ordering::Relaxed).wrapping_add(1),
            Ordering::Relaxed,
        );
```

Load, add, store: with threads, this is a classic mistake. If two threads do it at once, one of the two additions is lost. The library has `fetch_add` for this purpose, which does all three as one step. Why not here?

The handler is the only one that writes this counter. There is one processor core, and an interrupt handler is not interrupted by another interrupt here. So nobody can come in between. The comment in the code is the proof.

The difference is visible in the machine code. This is what the pinned compiler produces for the two ways, in a small example:

| `fetch_add(1, ...)` | load, add, store |
| --- | --- |
| `ldrex r1, [r0]` | `ldr r1, [r0]` |
| `add r1, r1, #1` | `add r1, r1, #1` |
| `strex r2, r1, [r0]` | `str r1, [r0]` |
| `cmp r2, #0` | |
| `bne` back to the first line | |

`ldrex` and `strex` are the *exclusive* instructions: `ldrex` leaves a mark, and `strex` stores only if the mark is still there. Otherwise the program tries again. On this processor another `strex` removes the mark. A plain store, such as the `str` in the right column, does not ([ARM1176JZF-S TRM](https://documentation-service.arm.com/static/5e8e294efd977155116a6ca3), 8.2). So `fetch_add` protects a number only if everybody who changes it uses such an operation.

`Ordering::Relaxed` says that this access gives no promise about the order of *other* accesses around it. For a counter that is enough. Stronger orderings, `Acquire` and `Release`, say: "whoever sees this value also sees everything that was written before it". You find them in the heap and in the USB driver ([chapter 15b](15b-usb-controller.md#rust-note-four-numbers-that-two-sides-share)).

Could the counter be a plain `static mut`, then, on a machine with one core? No. If an interrupt handler and the main program use the same variable without atomics, and one of them writes, the language calls this a data race, and that is undefined behaviour. The compiler could keep the variable in a register and never look again. The documentation of [`compiler_fence`](https://doc.rust-lang.org/core/sync/atomic/fn.compiler_fence.html) treats handlers on one core explicitly as such a case.

## A value that is handed out once

The page tables, the buffers of the renderer and the USB controller each have one user. They are too large for the stack, or they exist only once in the machine. We want one `&mut` to them, and never a second one.

The naive way is a mutable static. *Not in the project:*

```text
error: creating a mutable reference to mutable static
 --> smut.rs:4:26
  |
4 |     let ticks = unsafe { &mut TICKS };
  |                          ^^^^^^^^^^ mutable reference to mutable static
  |
  = note: mutable references to mutable statics are dangerous; it's undefined behavior if any other pointer to the static is used or if any other reference is created for the static while the mutable reference lives
  = note: for more information, see <https://doc.rust-lang.org/edition-guide/rust-2024/static-mut-references.html>
  = note: `#[deny(static_mut_refs)]` (part of `#[deny(rust_2024_compatibility)]`) on by default
help: use `&raw mut` instead to create a raw pointer
  |
4 |     let ticks = unsafe { &raw mut TICKS };
  |                           +++
```

(The program was `static mut TICKS: u32 = 0;` with this line in `main`.) Even an unused second `&mut` is undefined behaviour, because the compiler relies on exclusivity. The 2024 edition refuses the line. The project's answer is a type in a file of 42 lines:

[`crates/vts-kernel/src/once.rs`, lines 10 to 26](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/once.rs#L10-L26)

```rust
pub(crate) struct TakeOnce<T> {
    taken: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: `take` hands out the only reference, to one caller. What it gets may be used wherever
// a `T` may be sent.
unsafe impl<T: Send> Sync for TakeOnce<T> {}

impl<T> TakeOnce<T> {
    pub(crate) const fn new(value: T) -> Self {
        TakeOnce {
            taken: AtomicBool::new(false),
            value: UnsafeCell::new(value),
        }
    }

```

One thing after another:

1. The data lies in an `UnsafeCell`, so that it can be changed although the static itself is only shared.
2. `UnsafeCell` does not have the label `Sync`, and so `TakeOnce` would not have it either. The compiler would refuse the static, with the message that you saw above for `Cell`.
3. `unsafe impl ... Sync` sticks the label on by hand. It is `unsafe` because nobody checks it. The comment gives the reason: there is only one reference, and one caller gets it.
4. `T: Send` is the condition: the content must be of a kind that may be handed from one context to another. *`Send`* is the sister of `Sync`.
5. `new` is a `const fn`, so the compiler can compute the static, and it is there from the first moment.

The promise is kept by one method:

[`crates/vts-kernel/src/once.rs`, lines 28 to 42](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/once.rs#L28-L42)

```rust
    #[expect(clippy::mut_from_ref, reason = "only the first call gets it")]
    pub(crate) fn take(&'static self) -> Option<&'static mut T> {
        // Not `swap`: the first call comes before the MMU is on, and exclusive accesses need
        // normal memory. With interrupts masked nothing comes in between.
        let was_masked = cpu::irq_masked();
        cpu::disable_irq();
        let first = !self.taken.load(Ordering::Relaxed);
        self.taken.store(true, Ordering::Relaxed);
        if !was_masked {
            cpu::enable_irq();
        }
        // SAFETY: `first` is true for one call only, so this is the only reference.
        first.then(|| unsafe { &mut *self.value.get() })
    }
}
```

- `&'static mut T` sounds like a contradiction: exclusive, and for ever. It is right for something that is handed out once and never comes back.
- `self.value.get()` returns a raw pointer to the content. `&mut *pointer` makes a reference of it. This is the unsafe step.
- `first.then(|| ...)` gives `Some` on the first call and `None` on all others.
- The closure runs only if `first` is true. So the second reference is never made, not even for a moment.

Why does it not use `swap`, which sets the flag and returns the old value in one step? `swap` uses the exclusive instructions. The first call comes while the *memory management unit* is still off, and these instructions need memory that has been declared as normal memory ([chapter 7](07-memory-and-caches.md)). So `take` masks the interrupts for a moment, and then a load and a store are enough.

A caller has to face the second call, because the type is an `Option`:

[`crates/vts-kernel/src/mainloop.rs`, lines 113 to 121](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L113-L121)

```rust
static SHADOW: TakeOnce<[Cell; MAX_CELLS]> = TakeOnce::new([ZERO_CELL; MAX_CELLS]);
static GLYPHS: TakeOnce<[Glyph; GLYPH_SLOTS]> = TakeOnce::new([Glyph::EMPTY; GLYPH_SLOTS]);

type Buffers = (&'static mut [Cell], &'static mut [Glyph]);

/// The renderer's shadow and glyph buffers; `None` after the first call.
fn take_buffers() -> Option<Buffers> {
    Some((SHADOW.take()?, GLYPHS.take()?))
}
```

A singleton in Python or Go gives everybody the same object. `take` does the opposite: it gives the object to the first one who asks, and nobody else.

### A key that weighs nothing

This static holds nothing:

[`crates/vts-kernel/src/usb.rs`, lines 96 to 97](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L96-L97)

```rust
/// The controller and its buffers, for the one [`Usb`].
static CONTROLLER: TakeOnce<()> = TakeOnce::new(());
```

`()` has no content and takes no memory. It is a *zero-sized type*. Only the flag remains, one byte. But whoever gets the `()` out of it is the only one who may build a `Usb`, and so there can be only one driver for the controller. The value is a key.

The heap uses the same idea. `heap::free()` returns a value of type `Free` once. Its method `clear` overwrites the free memory, and `start(self)` consumes the value and hands the memory to the heap. After that `clear` cannot be called. These lines, tried with a small copy of the type, do not compile:

```rust
free.start();
free.clear();
```

The error is E0382, *borrow of moved value*, as in [chapter 4](04-rust-to-read.md#ownership-and-moves). Memory in use cannot be wiped, and no check at run time is needed for that.

## Memory that a device writes

The graphics processor answers questions through a buffer in RAM. It writes there by itself, behind the back of the program. No `&mut` may exist for such memory while that happens, for `&mut` promises that nobody else writes.

[`crates/vts-kernel/src/mailbox.rs`, lines 63 to 68](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L63-L68)

```rust
#[repr(C, align(32))]
struct Shared([u32; MAX_WORDS]);

const _: () = assert!(align_of::<Shared>() == cpu::CACHE_LINE);

static mut SHARED: Shared = Shared([0; MAX_WORDS]);
```

And its use (`const { assert!(...) }` is a check at compile time, see [chapter 5b](05b-rust-at-compile-time.md)):

[`crates/vts-kernel/src/mailbox.rs`, lines 77 to 96](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mailbox.rs#L77-L96)

```rust
pub(crate) fn call<const N: usize>(msg: &mut Message<N>) -> bool {
    const { assert!(N <= MAX_WORDS) };
    let shared = (&raw mut SHARED).cast::<u32>();
    // ...
    for (i, &word) in msg.0.iter().enumerate() {
        // SAFETY: inside SHARED (N is checked above), which the GPU does not
        // have now. Only this function uses it, and never from an interrupt.
        unsafe { shared.wrapping_add(i).write_volatile(word) };
    }
```

`&raw mut SHARED` gives the address of the static without making a reference on the way. It promises nothing and needs no `unsafe`. `.cast::<u32>()` changes the type of the pointer from the whole struct to a word. Then each word is written with a volatile access. So the pattern for device memory is: `static mut` for the place, `&raw mut` for the address, volatile for the access. [Chapter 7](07-memory-and-caches.md) shows who keeps the promise in the comment, and what the caches have to do with it.

### Rust note: repr

**Looks like:** `#[repr(C, align(32))]` above a struct, a detail for specialists.

**Really is:** a contract about the layout. Normally the compiler may put the fields of a struct in any order. A struct with a `u8`, a `u32` and another `u8` takes 8 bytes with the pinned compiler, since it puts the two small fields together. With `repr(C)` the order is the written one, with gaps where a field needs an address divisible by its size, and the same struct takes 12 ([Reference, Type layout](https://doc.rust-lang.org/reference/type-layout.html)).

- `repr(C)`: somebody outside Rust reads this. For example, assembly stores the registers after a fault, and the struct [`Frame`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/exceptions.rs#L52-L61) describes the same bytes.
- `align(32)`: the address is a multiple of 32. The size is then a multiple of 32 as well. A cache line has 32 bytes, so nothing else shares a line with this buffer. `align(16384)` in [`crates/vts-board/src/mmu.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/mmu.rs#L25-L32) is what the processor demands of a page table.
- `repr(u32)` on an enum fixes the type of its number.

**Without it:** the program compiles and works, until the compiler chooses another order.

**Also used in:** the DMA buffers of USB, the note that survives a reset ([chapter 9](09-faults-and-watchdog.md)), and all structs shared with C.

## Assembly and extern "C"

Some things have no address. The switch that masks interrupts is a part of the processor, and only a special instruction reaches it. `asm!` puts instructions into a Rust function:

[`crates/vts-kernel/src/cpu.rs`, lines 175 to 199](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L175-L199)

```rust
/// Unmask IRQ on the CPU.
#[inline(always)]
pub(crate) fn enable_irq() {
    // SAFETY: only changes the CPSR I bit; the vectors and the IRQ stack
    // are set up before the first call (start.s, exceptions::init). No
    // `nomem`: this is also a compiler barrier, so memory accesses stay on
    // their side of it.
    unsafe { asm!("cpsie i", options(nostack)) }
}

/// Whether IRQ is masked on the CPU (CPSR I bit).
#[inline(always)]
pub(crate) fn irq_masked() -> bool {
    let cpsr: u32;
    // SAFETY: reading the CPSR has no side effects.
    unsafe { asm!("mrs {0}, cpsr", out(reg) cpsr, options(nomem, nostack, preserves_flags)) };
    cpsr & (1 << 7) != 0
}

/// Mask IRQ on the CPU.
#[inline(always)]
pub(crate) fn disable_irq() {
    // SAFETY: only changes the CPSR I bit. A compiler barrier, as above.
    unsafe { asm!("cpsid i", options(nostack)) }
}
```

- The text is assembly for the ARM processor. `{0}` is a placeholder. The compiler chooses a register for it, here one that is stored in `cpsr` afterwards: `out(reg) cpsr`. `in(reg)` would be the other direction.
- The compiler does not understand the text. It believes what the operands and the *options* say. `nostack`: the stack is not used. `preserves_flags`: the flags of the last comparison survive. `nomem`: no memory is read or written.
- **What is missing says something too.** `irq_masked` has `nomem`, the other two do not. So the compiler has to assume that `cpsid i` may read and write any memory, and it does not move memory accesses from one side of it to the other. That is wanted: what stands between `disable_irq` and `enable_irq` has to happen between them. If somebody "tidied" and added `nomem`, the compiler could move an access out ([Reference, Inline assembly](https://doc.rust-lang.org/reference/inline-assembly.html#options)).

A wrong list of operands or options is undefined behaviour. The result is an error in a different place, perhaps in the next version only.

Longer pieces stand in files of their own. `global_asm!(include_str!("start.s"))` puts such a file into the program. For the way from there into Rust, two marks are needed:

- **`extern "C"`** selects the convention by which arguments and results are passed: which register holds the first argument, who saves what. Rust's own convention is not fixed and may change. The one of C is documented, so assembly can rely on it. No C code is involved here.
- **`#[unsafe(no_mangle)]`** keeps the name. Normally the compiler decorates names to make them unique. The attribute counts as unsafe because two functions of the same name would be confused, and nobody checks this.

The other direction is an `unsafe extern "C" { ... }` block. It declares what exists elsewhere. The compiler believes it. This is how Rust calls functions in assembly, and the C code of [chapter 21](21-cryptography.md).

## Panic, the last function

When a check fails, `core` calls a function that the program has to supply:

[`crates/vts-kernel/src/main.rs`, lines 705 to 728](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs#L705-L728)

```rust
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    let mut out = console::Report::start();
    if !out.nested() {
        note::set(Reason::Panic(note::phase()));
    }
    // ...
    if vts_crypto::secrets_in_use() {
        let _ = write!(out, "\r\n    message not shown, it may hold a secret\r\n");
    } else {
        let _ = write!(out, "\r\n    {}\r\n", info.message());
    }
    // ...
    let _ = write!(out, "stopped.\r\n");
    out.hold_then_stop()
}
```

There is exactly one such function in a program ([Reference, Panic](https://doc.rust-lang.org/reference/panic.html)). An index out of range, an overflow, an `expect` on nothing, a full heap: everything ends here. It writes a note that survives the restart, prints a report, and stops. Then the watchdog restarts the board. [Chapter 9](09-faults-and-watchdog.md) shows the whole function and what it leads to.

What to notice:

- The type is `!` again. Nobody returns from here, and there is no `recover` or `except`.
- `let _ = write!(...)` ignores errors in writing the report. What else could be done with them?
- The message has no file name and line. The build removes them, so that no paths get into the image. That is why the kernel records its current *phase*, and the report begins with "panic while" (in the lines left out).

**No `drop` runs.** On a desktop, a panic normally walks back through the callers and destroys their values. For this target a panic is set to *abort*, and there is no way back. A Go programmer should note the contrast to `defer`, which does run in a panic.

The project makes use of this. A guard value marks the time in which secret keys are in use. After a panic it has not been dropped, so the report knows that it has to leave the message out. [Chapter 9](09-faults-and-watchdog.md#rust-note-the-report-that-keeps-a-secret) has the details.

The same fact has a second side. The kernel's main function never returns either, so the variables that live until its end are never dropped. A secret that has to be wiped must live in a function that ends. This is the reason for a small function of its own:

[`crates/vts-kernel/src/main.rs`, lines 500 to 509](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs#L500-L509)

```rust
/// Give the random generator the seed file. In a function of its own, because `main`
/// never returns: here the seed is wiped where it was, and it is not moved.
#[inline(never)]
fn load_seed(card: &mut sd::Card, input: &mut input::Input) {
    let mut seed = Secret::zero();
    match sd::read_seed(card, &mut seed) {
        Ok(true) => {
            input.set_seed(seed.expose());
            let _ = write!(console::Log, "random: seed file in use\r\n");
        }
```

`#[inline(never)]` asks the compiler not to build it into its caller. By the rules of the language this is a request and not a guarantee ([Reference, Code generation](https://doc.rust-lang.org/reference/attributes/codegen.html#the-inline-attribute)). `Secret` overwrites itself in its `drop`, at the end of this function.

A second hook is `#[global_allocator]`. It marks the static that `Vec` and `Box` ask for memory. [Chapter 10](10-heap.md) builds it, and you have already met all its parts: `UnsafeCell`, `unsafe impl Sync`, an atomic flag.

## Why it is done this way

**Why such a small layer for the registers?** For many chips there are libraries that name every register, generated from descriptions by the manufacturer. Here `mmio.rs` has 42 lines. The names and offsets stand in each driver, next to the section of the datasheet, and a reader can compare the two.

**Why not a lock?** On a machine with several cores, `TakeOnce` and the counters would be a mutex. With one core a lock has nobody to wait for. If an interrupt handler waited for a lock that the interrupted code holds, it would wait for ever. So the kernel hands things out once, or masks interrupts for a few instructions.

**What is rare:** `static mut`. The kernel has eight. Four are buffers for devices, three belong to tests, and one holds the log of the start ([`console.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/console.rs#L54-L60)), which only the main code uses.

## Common misreadings

**"`unsafe` code is bad code."** Without it there is no driver. The question is whether the promise is written down, and whether the caller can break it. A safe function that can be misused is worse than an `unsafe fn` with a clear contract.

**"`volatile` is for variables shared with an interrupt."** In some other languages the word has such a meaning. In Rust it is for memory where the access itself has an effect. For sharing there are atomics. The documentation says that volatile accesses behave like ordinary ones as far as concurrency is concerned.

**"`Relaxed` means careless."** It means that only this one number matters. Whether that is enough has to be argued each time.

## Summary

- `no_std` leaves `core`, and `alloc` if somebody supplies memory. `no_main` leaves the entry to assembly.
- `unsafe` allows a few operations and moves the proof to a person. The project keeps such code behind safe functions that no caller can misuse.
- Device registers need volatile accesses, or the compiler removes and combines them. Volatile gives neither atomicity nor order between devices.
- A static must be `Sync`, unless it is a `static mut`. Numbers become atomics, single things a `TakeOnce`, device memory a `static mut` with raw pointers.
- A panic ends in one function, and no `drop` runs on the way.

## Try it

- Volatile or not, in machine code: [lab 4](labs/04-volatile-in-machine-code.md), steps 1 to 3.
- Leave `unsafe` out, and add it where it is forbidden: [lab 3](labs/03-the-compiler-says-no.md), steps 3 and 4.

**1.** `Reg` has a private field. What would change if it were `pub struct Reg(pub usize)`?

<details>
<summary>Answer</summary>

Anybody could write `Reg(3)` and pass it to `read`. The function would still be called safe, but its promise "an aligned address inside the peripheral block" would be false. The visibility of a field is a part of the proof.

</details>

**2.** The interrupt handler counts with load, add and store. Suppose that the main loop also wants to add to `SERVED`. Is the code in the main loop allowed to do it in the same way?

<details>
<summary>Answer</summary>

No. The interrupt can come between the load and the store of the main loop. Then the main loop writes back an old number, and the additions of the handler are lost. It would have to mask the interrupts for these steps. `fetch_add` in the main loop alone would not be enough: the handler uses a plain store, and on this processor that does not make the interrupted `strex` fail. Both sides would have to use `fetch_add`. There would be no undefined behaviour, since the variable is atomic, but the count would be wrong.

</details>

Next: how much of the work and of the checking can be done before the program runs, in [chapter 5b](05b-rust-at-compile-time.md).
