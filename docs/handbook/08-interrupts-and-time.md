# 8. Interrupts, timers and sleep

The terminal does nothing most of the time. It waits for a key, a packet or the next picture. This chapter shows how a processor can wait without running in circles, and how a device can tell it that something has happened. When this works, a key press is noticed although the processor was asleep. When it goes wrong, the terminal either burns its time in a loop or falls asleep and misses the one event it was waiting for.

**You need:** [chapter 3](03-the-machine.md) (registers, polling and interrupts as ideas), [chapter 5](05-rust-without-a-system.md) (atomics on one core, `asm!`), [chapter 7](07-memory-and-caches.md) (barriers). **Code:** [`crates/vts-kernel/src/vectors.s`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s), [`crates/vts-kernel/src/irq.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/irq.rs), [`crates/vts-kernel/src/timer.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs), [`crates/vts-board/src/intc.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/intc.rs), [`crates/vts-board/src/systimer.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/systimer.rs), [`crates/vts-board/src/timerq.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/timerq.rs).

## The question

How can one processor be asleep and attentive at the same time?

## The idea

### A doorbell

You are reading, and expect a visitor. You can walk to the door every minute and look. That is *polling*. Or you have a doorbell. When it rings, you put a bookmark into the book, go to the door, take the parcel, come back and read on from the same word.

An *interrupt* is the doorbell. A device raises a signal. The processor stops between two instructions of the running program, notes where it was, and runs a short function, the *interrupt handler*. Then it goes back. The interrupted program notices nothing, except that time has passed.

Three things have to be right:

1. **The bookmark.** Every register must have its old value when the program goes on.
2. **The errand is short.** While you are at the door, you do not hear the bell again.
3. **The bell must be switched off.** If the button stays pressed, it rings again as soon as you sit down.

### Masking

There are moments when you do not want to be disturbed, such as when you are counting money. The processor has a bit for this, the I bit in its status register. While it is set, interrupts are *masked*. A signal is not lost in this time. It stays *pending*, and is taken as soon as the bit is cleared.

### A worked example: how to sleep through your own alarm

The processor can stop its clock until an interrupt comes. The instruction is called *wait for interrupt*, `wfi`. A main loop could use it like this (this version is not in the project):

```rust
if !work_waiting() {
    wait_for_interrupt();
}
```

Now follow the time, in microseconds:

| Time | Main loop | Interrupt |
| --- | --- | --- |
| 100 | asks `work_waiting()`: no | |
| 101 | | a key: the handler runs and notes "work waiting" |
| 102 | the handler has returned; `wait_for_interrupt()` | |
| 102 onwards | asleep, with the key waiting | nothing more to come |

The answer "no" was true at 100 and wrong at 102. The interrupt that should have woken the processor was already over. The key will be noticed when some other interrupt comes along.

The repair sounds like a contradiction: *mask interrupts first, then ask, then sleep.* If the key comes now, its interrupt stays pending, because it is masked. And the processor's manual says that waiting ends [when an interrupt arrives, "whether masked or unmasked"](https://documentation-service.arm.com/static/5e8e294efd977155116a6ca3) (ARM1176JZF-S TRM, 10.2.2). So `wfi` returns at once. Then the mask is lifted, and the handler runs.

| Time | Main loop | Interrupt |
| --- | --- | --- |
| 99 | masks interrupts | |
| 100 | asks: no | |
| 101 | | a key: pending |
| 102 | `wait_for_interrupt()` returns at once | |
| 103 | lifts the mask | the handler runs and notes "work waiting" |

Later in this chapter we shall find precisely this order in the code.

## The way of an interrupt

This diagram shows the journey for the timer, from the wire to the handler and back.

```mermaid
sequenceDiagram
    participant T as Timer
    participant C as Interrupt controller
    participant P as Processor
    participant E as irq_entry (assembly)
    participant H as irq_handler (Rust)
    T->>C: signal 3
    C->>P: one common line
    P->>P: finish the instruction, change to IRQ mode
    P->>E: slot 6 of the vector table, counted from 0
    E->>E: save registers
    E->>H: call
    H->>C: which source?
    C-->>H: number 3
    H->>T: acknowledge
    H-->>E: return
    E->>E: restore registers
    E-->>P: back to the interrupted instruction
```

### Station 1: the controller

Dozens of devices share a single line into the processor. In between sits the *interrupt controller*. It has a bit for each source that says "enabled" and a bit that says "pending". If a source is both, the controller raises the line.

It does not say who it was. The handler has to look into the registers. The [datasheet of the chip](https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf) (chapter 7) describes three of them. The first holds a summary: a few ARM sources, "something in register 1", "something in register 2", and direct bits for eleven sources that are asked for often.

[`crates/vts-board/src/intc.rs`, lines 79 to 103](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/intc.rs#L79-L103)

```rust
pub fn next_pending(
    basic: u32,
    pending_1: impl FnOnce() -> u32,
    pending_2: impl FnOnce() -> u32,
) -> Option<Irq> {
    if basic & BASIC_ARM != 0 {
        return Some(Irq::Arm((basic & BASIC_ARM).trailing_zeros() as u8));
    }
    if let Some(&(_, irq)) = SHORTCUTS.iter().find(|(bit, _)| basic & (1 << bit) != 0) {
        return Some(Irq::Gpu(irq));
    }
    if basic & BASIC_PENDING_1 != 0 {
        let p = pending_1() & !SHORTCUTS_1;
        if p != 0 {
            return Some(Irq::Gpu(p.trailing_zeros() as u8));
        }
    }
    if basic & BASIC_PENDING_2 != 0 {
        let p = pending_2() & !SHORTCUTS_2;
        if p != 0 {
            return Some(Irq::Gpu(32 + p.trailing_zeros() as u8));
        }
    }
    None
}
```

What to notice:

- `trailing_zeros` counts the zero bits at the right end of a number. That is the number of the lowest bit that is set. For `0b1000` it is 3.
- `pending_1` and `pending_2` are not numbers but **functions**. `impl FnOnce() -> u32` means "something that can be called once and gives a `u32`". The slow registers are read only if the summary says that there is something to find.
- `& !SHORTCUTS_1` removes the sources that have a direct bit, so that none is served twice.

### Rust note: a closure in place of a register

- **It looks like** a trick to save time.
- **It really is** also the reason why this function can live in `vts-board` and be tested on a Mac. It does not know where the numbers come from.
- **Without it** the function would have to read addresses that do not exist on a Mac, or read both registers each time.
- **Also used in** the random number generator, where the closure takes an `Option` and can read and write ([`crates/vts-board/src/rng.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/rng.rs#L54-L67)), and the memory test ([chapter 10](10-heap.md)).

A test uses this in a nice way. It passes a function that panics if it is called:

[`crates/vts-board/src/intc.rs`, lines 122 to 129](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/intc.rs#L122-L129)

```rust
    fn never() -> u32 {
        panic!("GPU pending register read without its basic bit")
    }

    #[test]
    fn nothing_pending() {
        assert_eq!(next_pending(0, never, never), None);
    }
```

In the kernel, the same places are filled with real registers:

[`crates/vts-kernel/src/irq.rs`, lines 54 to 64](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/irq.rs#L54-L64)

```rust
pub(crate) fn pending() -> Option<Irq> {
    cpu::dmb();
    let basic = read(BASE.plus(reg::PENDING_BASIC));
    let irq = intc::next_pending(
        basic,
        || read(BASE.plus(reg::PENDING_1)),
        || read(BASE.plus(reg::PENDING_2)),
    );
    cpu::dmb();
    irq
}
```

The two calls of `cpu::dmb` are *barriers*: they keep the accesses to the controller apart from those to other devices ([chapter 7](07-memory-and-caches.md#where-the-barriers-stand)).

### Hardware note: which number belongs to whom

The kernel uses three sources: 1 and 3 for two channels of the system timer, 9 for USB. If you look for them in the public datasheet, you will not find them. Its table of sources has gaps at these places (p. 113), and it says that such sources should not be enabled, because that interferes with the graphics processor. According to the [comment in the code](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L26-L32), these three belong to devices that the firmware leaves to the kernel, and nothing of the kind was seen on the board. The numbers are constants of the project, in the same file and in [`crates/vts-kernel/src/usb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L27-L28). At the start the kernel tests whether number 3 is right, as we shall see.

### Station 2: the vector table

When the processor takes an interrupt, it does four things in hardware. It stores the return address and the old status in registers of the new mode. It changes to IRQ mode and masks further interrupts. Then it jumps to a fixed place in the *vector table*.

[`crates/vts-kernel/src/vectors.s`, lines 12 to 24](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s#L12-L24)

```asm
    .section .text.vectors, "ax"
    .arm
    .balign 32
    .global __vectors
__vectors:
    b       .                       // reset: never taken through VBAR
    b       undefined_entry
    b       svc_entry
    b       prefetch_abort_entry
    b       data_abort_entry
    b       .                       // reserved
    b       irq_entry
    b       fiq_entry
```

The table is eight instructions long. Each is a jump, and its position decides when it is used: the seventh is for interrupts. The others are for faults, and belong to [chapter 9](09-faults-and-watchdog.md). `.balign 32` puts the table at a multiple of 32, because the register that holds its address has no lower bits (TRM, 3.2.43).

### Station 3: the bookmark

[`crates/vts-kernel/src/vectors.s`, lines 50 to 70](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/vectors.s#L50-L70)

```asm
// IRQ, taken in IRQ mode with IRQ masked (no nesting). Saves what a Rust
// function may change (AAPCS: r0-r3, r12, lr; VFP d0-d7 and FPSCR), calls
// irq_handler, restores, and returns to the interrupted instruction with
// its CPSR (SPSR_irq). 6 + 16 + 2 words keep sp 8-byte aligned.
// ...
irq_entry:
    sub     lr, lr, #4
    push    {r0-r3, r12, lr}
    vpush   {d0-d7}
    vmrs    r0, fpscr
    push    {r0, r1}
    bl      irq_handler
    pop     {r0, r1}
    vmsr    fpscr, r0
    vpop    {d0-d7}
    pop     {r0-r3, r12, lr}
    movs    pc, lr
```

What to notice:

- IRQ mode has its own `sp`, so `push` uses the interrupt stack. The interrupted function's stack is not touched.
- Not all registers are saved. The calling convention (AAPCS in the comment) divides them into two groups. Some may be changed by any function (`r0` to `r3`, `r12`, `lr`, half of the floating-point registers). The others must be preserved by whoever uses them, and so `irq_handler` does that by itself.
- In an ordinary call the *caller* saves the first group if it still needs it. The interrupted code did not call anybody. So the entry code does it on its behalf.
- `sub lr, lr, #4`: the hardware stores an address that is four bytes too far. This is a leftover of how the processor fetches instructions in advance (TRM, 2.12.2).
- `movs pc, lr` does two things at once. It jumps back, and the letter `s` with `pc` as the target also restores the old status register. The mode and the mask change back in the same step.

The lines left out explain why the entry does not clear the *exclusive monitor*, the mark that `ldrex` leaves for `strex` ([chapter 5](05-rust-without-a-system.md#a-counter-and-an-interrupt)): no variable that the main program changes with these two is written by a handler with a plain store.

Why could this not be an ordinary Rust function? The compiler creates code that follows the convention for calls, and an interrupt is not a call.

### Station 4: the handler

[`crates/vts-kernel/src/irq.rs`, lines 92 to 124](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/irq.rs#L92-L124)

```rust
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
        if irq == timer::IRQ {
            timer::on_interrupt();
        } else if irq == timer::ALARM_IRQ {
            timer::on_alarm();
            usb::on_alarm();
        } else if irq == usb::IRQ {
            usb::on_interrupt();
        } else {
            disable(irq);
            // ...
        }
    }
    // From the last source back to that work.
    cpu::dmb();
}
```

What to notice:

- **Barriers.** The interrupted program may have been in the middle of work with another device. `pending` begins and ends with a barrier, so one stands before the first access here and one between each source and the next. The `dmb` at the end leads from the last source back to that work. The datasheet asks for the same: a handler that reads from a device should start with a barrier, and one that writes to a device should end with one (BCM2835 ARM Peripherals, 1.3; [chapter 7](07-memory-and-caches.md#where-the-barriers-stand)).
- **The loop has a limit.** Several sources can be pending, so the handler looks again after each. But a faulty device could keep signalling for ever. After 16 rounds the handler returns, so no loop inside it is endless. This does not help against a signal that never stops: the processor takes the next interrupt at once, and in the end the watchdog restarts the board ([chapter 9](09-faults-and-watchdog.md)).
- **Unknown sources are switched off.** If nobody can acknowledge a signal, it would come again at once, without end. This is called an *interrupt storm*. The handler disables the source at the controller. The lines left out here count it and remember the first one for the log.
- **`load` and then `store`** would be wrong on a machine with several cores: two of them could read the same old value. Here there is one core, and a handler is not interrupted by another. The `AtomicU32` is still needed. Safe Rust allows a change to a static only through a type that is made for sharing ([chapter 5](05-rust-without-a-system.md#a-counter-and-an-interrupt)).

The timer's own handler is two statements long. It acknowledges and counts:

[`crates/vts-kernel/src/timer.rs`, lines 119 to 126](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L119-L126)

```rust
/// Called by the IRQ handler: acknowledge the match.
pub(crate) fn on_interrupt() {
    write(CS, MATCH_3);
    WAKEUPS.store(
        WAKEUPS.load(Ordering::Relaxed).wrapping_add(1),
        Ordering::Relaxed,
    );
}
```

`CS` is the timer's status register. Writing a 1 to a bit *clears* it. This is common in hardware. It allows one bit to be cleared without touching the others: write a 1 there and a 0 elsewhere.

This is typical of the whole kernel. **Handlers take note, and the main loop does the work.** They do not allocate memory, do not wait, and do not draw. The USB handler stores the result of a transfer in a static, and the main loop picks it up. [The brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L77) makes it a rule.

## Time

### One counter

The *system timer* is a counter that starts with the chip and is increased by one each microsecond. It has 64 bits, so it does not overflow in the life of a person. (The datasheet describes the registers in chapter 12. It does not give the rate of 1 MHz. That number comes from the project.)

The processor can read only 32 bits at once. That holds a trap. Assume the counter is at `0x0000_0001_FFFF_FFFF`:

1. Read the upper half: `1`.
2. The counter goes on to `0x0000_0002_0000_0000`.
3. Read the lower half: `0`.
4. The result is `0x0000_0001_0000_0000`, more than 71 minutes in the past.

The repair is to read the upper half twice, in a private function, `counter`:

[`crates/vts-kernel/src/timer.rs`, lines 101 to 108](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L101-L108)

```rust
    loop {
        let hi = read(CHI);
        let lo = read(CLO);
        if let Some(t) = systimer::combine(hi, lo, read(CHI)) {
            return t;
        }
    }
}
```

The rest of the kernel calls [`now`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L85-L94), which is `counter` between two barriers, because the time is often asked for in the middle of work with another device ([chapter 7](07-memory-and-caches.md#where-the-barriers-stand)).

`combine` returns `None` if the two upper halves differ, and the loop reads again. The error would occur once in 71 minutes, and only if a read falls into the wrong microsecond. No test on the board would find it. The [test on the Mac](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/systimer.rs#L81-L85) does it in one line.

### An alarm clock

The timer has four *compare registers*. When the lower half of the counter is **equal** to such a value, the timer signals. The kernel uses channel 3 to wake itself, and channel 1 as an alarm for the USB driver. Channels 0 and 2 are left alone. The comment in the code says that they belong to the graphics processor's firmware, and names FreeBSD, which avoids them as well.

"Equal" is the word to watch. If you want to be woken in 3 microseconds, and need 4 to write the register, then the value has passed when it gets there. The next time the counter has this value is after 71 minutes. If no other interrupt came, the processor would sleep that long. In the main loop the watchdog would restart the board after 2 seconds.

Two functions in `vts-board` guard against that. The first rejects times that are too near, and limits those that are too far:

[`crates/vts-board/src/systimer.rs`, lines 26 to 33](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/systimer.rs#L26-L33)

```rust
/// Decide between sleeping until `deadline` and not sleeping at all.
pub fn compare(deadline: u64, now: u64) -> Arm {
    if deadline < now + MIN_WAIT_US {
        Arm::Expired
    } else {
        Arm::Compare(deadline.min(now + MAX_SLEEP_US) as u32)
    }
}
```

The second, [`missed`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/systimer.rs#L38-L40), answers a question *after* the register has been written: has the counter already passed the value? A direct comparison `clo >= value` would fail when the counter wraps from `0xFFFF_FFFF` to 0. [Chapter 4b](04b-rust-for-many-types.md#arithmetic-that-may-not-wrap) shows the function and how it goes round.

### Sleep, all together

[`crates/vts-kernel/src/timer.rs`, lines 151 to 178](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L151-L178)

```rust
pub(crate) fn sleep_unless(deadline: u64, ready: impl FnOnce() -> bool) {
    if !WAKEUP_WORKS.load(Ordering::Relaxed) {
        return;
    }
    // ...
    let was_masked = cpu::irq_masked();
    cpu::disable_irq();
    if !ready()
        && let Arm::Compare(value) = systimer::compare(deadline, now())
    {
        write(C3, value);
        cpu::dmb();
        if !systimer::missed(value, read(CLO)) {
            cpu::wait_for_interrupt();
        }
    }
    if was_masked {
        // ...
        write(CS, MATCH_3);
    }
    cpu::dmb();
    if !was_masked {
        cpu::enable_irq();
    }
}
```

You can now read this function line by line:

1. If the test at the start has failed, do not sleep at all.
2. Remember whether interrupts were masked, and mask them.
3. Ask `ready()`. **This happens under the mask.** For the main loop, `ready` is `usb::finished`: has a USB transfer ended that nobody has picked up yet?
4. If the time is not yet over, write the compare register. Then comes a barrier. For these two accesses it is only a precaution, because both go to the timer, and within one device the order is kept anyway.
5. Look at the clock again. If the moment is over, do not sleep.
6. Sleep.
7. A barrier closes the work with the timer. Then lift the mask. Now the pending handler runs. (If interrupts were masked before the call, they stay masked, and the match is acknowledged here.)

The function may return early, and says so in its comment. Any interrupt ends the sleep. The caller has to look at the clock. `delay_ms` shows this pattern: a loop `while now() < end`.

`if !ready() && let Arm::Compare(value) = ...` combines a condition and a pattern. This is a *let chain*. The parts are evaluated from left to right, and the second is not touched if the first is false.

### Trust, but check first

What if number 3 were the wrong number for the timer? Then the first `wfi` would last for ever, before there is anything on the screen that explains it. So `timer::init` tests the way first, while interrupts are masked:

[`crates/vts-kernel/src/timer.rs`, lines 60 to 74](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/timer.rs#L60-L74)

```rust
pub(crate) fn init() -> Result<(), WakeupError> {
    cpu::dmb();
    write(CS, MATCH_3);
    irq::enable(IRQ);
    let start = now();
    write(C3, (start + 1000) as u32);
    cpu::dmb();
    while now() - start < CHECK_US {
        if irq::pending() == Some(IRQ) {
            write(CS, MATCH_3);
            cpu::dmb();
            WAKEUP_WORKS.store(true, Ordering::Relaxed);
            return Ok(());
        }
    }
```

It sets an alarm for one millisecond ahead, and *polls* the controller until the signal is visible there. If nothing comes within 20 milliseconds, a flag stays false, and all waiting is done in loops. The processor then never rests, but the terminal works. The log has a line for it.

## Many alarms, one clock

The main loop has several things to do at fixed times: a status line every second, a light that is switched twice a second. It does not need a compare channel for each. A small list is enough, and the sleep goes to the earliest entry.

The list is `TimerQueue<T, N>`, an array of `N` places, each empty or holding a time and a name. [Chapter 4b](04b-rust-for-many-types.md#one-timer-from-request-to-expiry) reads its code line by line. Nothing is allocated, and nothing can grow. With four entries, a search through all of them is faster than any clever structure would be.

The names are an `enum`, [`TimerId`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L124-L133). This is unlike `setTimeout` in JavaScript: no function is stored, only a name. The main loop asks `pop_expired` and decides in a `match` what to do. So everything still happens at one place, in a known order.

At the end of each frame the loop sleeps until the next one, at most 16 ms:

[`crates/vts-kernel/src/mainloop.rs`, lines 1290 to 1307](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L1290-L1307)

```rust
        while timer::now() < wake {
            note::set(Reason::Running(Phase::Usb));
            self.input.poll_usb();
            note::set(Reason::Running(Phase::Network));
            self.input.network(wake, &mut self.serial);
            // ...
            note::set(Reason::Running(Phase::Timers));
            let until = self.input.next_deadline().map_or(wake, |t| t.min(wake));
            timer::sleep_unless(until, usb::finished);
        }
    }
```

It calls `sleep_unless` in a loop: wake up, see to USB and the network, sleep again. The same clock measures how long each part of the loop took. [`PhaseStats`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/phases.rs#L1-L31) keeps the last, the longest and the average time, and counts how often a budget was exceeded. [Chapter 11](11-main-loop.md) has the whole picture.

## Why it is done this way

- **No nesting.** A handler cannot be interrupted by another one. That costs a little delay, and removes a whole class of errors.
- **No priorities.** The controller offers none in hardware. The order in `next_pending` is fixed.
- **At most 250 ms of sleep.** Even with nothing to do, the loop comes round, so that the watchdog of the next chapter is kept quiet.
- **The fast interrupt (FIQ) is not used.** The processor has a second, quicker kind. It is switched off at the controller. If it came all the same, it would be reported as a fault.

## Common misreadings

**"A masked interrupt is lost."** It is delayed. The device keeps its signal until somebody acknowledges it. What can be lost is a *second* event of the same kind in the meantime, as there is only one bit.

**"`sleep_unless` sleeps until the time given."** At the latest until then. Any interrupt ends it.

**"Atomics make this safe against interrupts."** Only for a single value. If a handler and the main loop share two values that belong together, the order in which they are written matters, or interrupts have to be masked.

**"Polling is bad."** The kernel polls where the wait is short and limited, as in the mailbox. It also polls the SD card, for which no interrupt is used.

## In larger systems

Operating systems with many programs use the timer interrupt to take the processor away from a program that has run for long enough. Here nobody takes it away. There is one loop, and each part of it has to stop by itself. Chapter 11 shows how this is kept in check.

## Summary

- An interrupt stops the program between two instructions. The entry code saves what a called function may change.
- Handlers acknowledge, take note and return. The work is done by the main loop.
- Unknown sources are switched off, and the loop in the handler has a limit.
- To sleep safely: mask, ask, set the alarm, check the clock, sleep, unmask. It works because `wfi` also wakes for a masked interrupt.
- An alarm that compares for equality needs a second look at the clock.

## Try it

- Find the line about the 10 ms sleep in the boot log, and break the numbers of the timer in a copy of the code to see the fallback: [lab 5](labs/05-first-boot.md), step 2; [lab 17](labs/17-break-the-machine.md), step 3.
- Write a test for `systimer::missed` near the wrap of the counter: [lab 6](labs/06-calculate-then-test.md), step 2.
- Stop the kernel in the middle of an interrupt, and see whom it has interrupted: [lab 8](labs/08-stop-at-an-interrupt.md), step 4.

1. In `sleep_unless`, why is `read(CLO)` compared again, although `compare` has already rejected times that are too near?

<details>
<summary>Answer</summary>

`compare` worked with a time that was read earlier. Between that and the write to the register, some time passes. How much is not guaranteed: the way to the device may be busy. Five microseconds are normally enough. "Normally" is not good enough if the price is a restart, or a sleep of up to 71 minutes before the watchdog runs.

</details>

2. What would happen if `on_interrupt` only counted, and did not write to `CS`?

<details>
<summary>Answer</summary>

The match bit would stay set, so the timer would keep signalling. The handler would serve it 16 times, return, and be called again immediately. The main program would hardly move, or not at all. Then nobody feeds the watchdog, and it restarts the board.

</details>

3. `TimerQueue` replaces the old time if the same name is scheduled again. What would go wrong if it added a second entry?

<details>
<summary>Answer</summary>

The queue has as many places as there are names. A second entry would take the place of another timer, and at some point `schedule` would return `Full`. The work would also be done twice.

</details>

Next: some interruptions are not visitors but emergencies. [Chapter 9](09-faults-and-watchdog.md) follows a fault from the forbidden write to the message on the next start.
