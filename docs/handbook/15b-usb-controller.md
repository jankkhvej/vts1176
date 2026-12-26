# 15b. The USB controller: a question on its way through the hardware

[Chapter 15](15-usb.md) ended with the call `ctl.start(...)`: ask the keyboard for its report. This chapter shows what is behind that call on the board. A second machine in the chip does the work, writes into memory while the program is busy with something else, and rings a bell. If this layer makes a mistake, keys get lost or appear twice, and the reason is hard to find.

**You need:** [chapter 5](05-rust-without-a-system.md) for `unsafe`, volatile and atomics, [chapter 7](07-memory-and-caches.md) for caches and barriers, [chapter 8](08-interrupts-and-time.md) for interrupts, [chapter 15](15-usb.md). **Code:** [`crates/vts-kernel/src/usb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs), [`crates/vts-usb/src/dwc2.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs).

## The question

A device writes into the memory of the program, at a moment that the program does not choose. How can Rust, which promises that nobody changes what you read, live with that?

## The idea

You hand a form to a clerk, together with an empty tray for the result. From that moment the tray belongs to the clerk. You may not put anything into it, look into it, or lend it to somebody else. When the bell rings, the tray is yours again.

The clerk is a *channel* of the controller. The tray is a *buffer*, a piece of memory. The bell is an interrupt. All of this chapter is about the question who holds the tray at any moment. This diagram shows one round:

```mermaid
sequenceDiagram
  participant L as Main loop
  participant M as Memory
  participant C as Controller
  participant I as Interrupt handler
  L->>M: clean the cache of the buffer
  L->>C: fill in the form, start
  Note over L: goes on with other work
  C->>M: writes the 8 bytes of the report
  C->>I: bell, channel 1 has stopped
  I->>I: notes the result, returns
  L->>M: at the next look, drop the old cached copy
  M-->>L: the report
```

## Filling in the form

`Usb::start` prepares the channel. First it makes sure that the desk is free. Then it takes care of memory, because the controller reads and writes memory by itself. This is *DMA*, direct memory access. Each channel has [a buffer of its own](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L70-L84).

[`crates/vts-kernel/src/usb.rs`, lines 412 to 441](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L412-L441)

```rust
        if STATE[ch].load(Ordering::Relaxed) != state::IDLE {
            return false;
        }
        let (address, room) = (buffer(ch) as usize, capacity(ch));
        let max = usize::from(ep.max_packet.max(1));
        let len = match dir {
            Dir::Out => {
                let n = out.len().min(room);
                // SAFETY: the channel is idle, so the controller does not
                // use its buffer, and only this struct (of which there is
                // one) touches the buffers on the CPU. `n` bytes fit.
                let to = unsafe { core::slice::from_raw_parts_mut(buffer(ch), n) };
                to.copy_from_slice(&out[..n]);
                n
            }
        // ...
        cpu::clean_dcache(address, len.next_multiple_of(cpu::CACHE_LINE));
        // Nothing to read until this transfer is over.
        self.received[ch] = 0;
```

What to notice:

- For OUT, the data are copied into the channel's buffer. The caller's slice may live on the stack and vanish when the function returns, while the controller is still reading. The buffer is a static and lives for ever.
- `clean_dcache` writes the processor's cached copy to memory. For OUT the reason is plain: the controller looks into memory and not into the cache. For IN there is a second reason, which is often overlooked. If a changed line of this buffer were still in the cache, the processor could write it back later, **on top of** the report that has arrived in the meantime.
- `self.received[ch] = 0` closes the door: from now until the end of the transfer, there is nothing to read in this buffer.

Now the registers. Each channel has a small group of them:

[`crates/vts-kernel/src/usb.rs`, lines 448 to 463](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L448-L463)

```rust
        let splits = dwc2::hcsplt(ep);
        PART[ch].store(u32::from(splits != 0), Ordering::Relaxed);
        STATE[ch].store(state::RUNNING, Ordering::Relaxed);

        cpu::dmb();
        write(reg::hcint(ch), u32::MAX);
        write(
            reg::hctsiz(ch),
            dwc2::hctsiz(len, dwc2::packets(len, ep.max_packet), pid),
        );
        write(reg::hcdma(ch), mailbox::arm_to_bus(address));
        write(reg::hcsplt(ch), splits);
        let frame = read(reg::HFNUM);
        write(reg::hcchar(ch), dwc2::hcchar(ep, dir, frame));
        cpu::dmb();
        true
```

The order matters. `STATE` says `RUNNING` before the hardware starts, because the bell could ring at once. The last write sets the enable bit in `HCCHAR` and is the start button; everything else must be in place by then. `cpu::dmb()` is a barrier, as [chapter 7](07-memory-and-caches.md) explains. The chip may answer accesses to different devices out of order. Therefore the functions of this driver that the main loop calls, if they touch the controller, put a barrier before their first access and one after their last. For the interrupt handlers, [`irq.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/irq.rs#L90-L124) does the same around them.

`mailbox::arm_to_bus` translates the address. The same memory cell has another number when it is seen from a device: 0x40000000 is added. If you forget this, the controller writes the report to some other place.

## What the form looks like in bits

`HCCHAR`, the "channel characteristics" register, is one number of 32 bits. The function [`hcchar`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs#L209-L235) builds it. Take a full-speed keyboard with address 3, whose reports come from endpoint 1 in packets of up to 8 bytes, plugged directly into the controller:

| Bits | Field | Value | In place |
| --- | --- | --- | --- |
| 31 | enable the channel | 1 | `0x80000000` |
| 29 | run in an odd frame | 1 | `0x20000000` |
| 28 to 22 | device address | 3 | `0x00c00000` |
| 21 to 20 | packets per frame | 1 | `0x00100000` |
| 19 to 18 | kind: 3 is interrupt | 3 | `0x000c0000` |
| 17 | low speed | 0 | `0x00000000` |
| 15 | direction IN | 1 | `0x00008000` |
| 14 to 11 | endpoint | 1 | `0x00000800` |
| 10 to 0 | longest packet | 8 | `0x00000008` |
| | **sum** | | **`0xa0dc8808`** |

A *frame* in this table is a frame of the bus, not of the screen. The host divides time into frames of 1 ms, and at high speed into *microframes* of 125 µs (specification, 5.3.3). A regular transfer has to say in which one it wants to run. The current one was even in this example, so the next is odd.

Because `hcchar` takes plain values and returns a number, it can be tested on a desk. The project does this, with numbers like the one above.

## The bell

The controller works alone. When a channel stops, for whatever reason, it raises interrupt number 9, and the processor leaves the main loop for a moment:

[`crates/vts-kernel/src/usb.rs`, lines 284 to 317](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L284-L317)

```rust
    let halted = read(reg::HAINT) & ALL_CHANNELS;
    for ch in (0..CHANNELS).filter(|ch| halted & 1 << ch != 0) {
        let int = read(reg::hcint(ch));
        write(reg::hcint(ch), int);
        if int & hcint::HALTED == 0 {
            continue;
        }
        match STATE[ch].load(Ordering::Relaxed) {
            state::STOPPING => STATE[ch].store(state::IDLE, Ordering::Relaxed),
            state::RUNNING => {
                let next = dwc2::after_halt(part(PART[ch].load(Ordering::Relaxed)), int);
                // ...
                LEFT[ch].store(read(reg::hctsiz(ch)), Ordering::Relaxed);
                RESULT[ch].store(result, Ordering::Relaxed);
                // With what was stored before it, for the `Acquire` in `poll`.
                STATE[ch].store(state::FINISHED, Ordering::Release);
            }
```

What to notice:

- `HAINT` has one bit for each channel that rang. The loop visits only those. `(0..CHANNELS).filter(...)` is an iterator over the numbers whose bit is set.
- `HCINT` tells *why* the channel stopped, again one bit for each reason. Writing the same value back clears these bits, so that the bell stops ringing.
- `dwc2::after_halt` turns the reasons into a decision. It is an ordinary function without hardware, and it lives above the seam. In one case the job is not over after the first bell. That case has been left out here; it is the subject of split transactions in [chapter 16](16-usb-host-driver.md).
- **The handler does not touch the report.** It notes that the channel is finished, and returns. What the report means is worked out in the main loop, where nothing is in a hurry.

One bell for each transfer is a deliberate choice. The controller could also ring at every start of a frame, 1,000 or 8,000 times a second. That interrupt [stays switched off](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L233-L235). On the board, [about 245 USB interrupts a second](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L274) were counted with one keyboard.

### Rust note: four numbers that two sides share

**Looks like:** `STATE`, `RESULT` and their neighbours are arrays of numbers that somebody forgot to turn into an enum.

**Really is:** the meeting point of the main loop and the interrupt handler. The handler can break in between any two instructions of the loop. An ordinary `static` that both sides change is refused by the compiler. An `AtomicU32` is accepted: each load and each store happens as a whole ([chapter 5](05-rust-without-a-system.md)). Atomics hold numbers and not enums, so the states have [names as constants](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L36-L44).

**Without it:** the program would not compile, or, with `unsafe`, the compiler could assume that nobody else changes the numbers, and keep an old value.

Whole loads and stores are not enough, however. When `poll` sees `FINISHED`, it relies on `RESULT` and `LEFT`, so they have to be written before that. There is one core, and the handler runs with interrupts masked, from its beginning to its end, between two instructions of the loop. The loop therefore never sees a handler that is half done. For most accesses, plain loads and stores are enough for that reason, and `Ordering::Relaxed` asks for no more. The [comment above the statics](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L54-L56) says so.

One thing remains: the order in which the compiler puts the accesses. Within the handler and within `poll`, it may move accesses to different variables past each other, as long as each function alone computes the same. The handler therefore stores `FINISHED` with `Release`, and `poll` loads `STATE` with `Acquire`. `Release` forbids the compiler to move the stores to `LEFT` and `RESULT` to after the store of `FINISHED`. `Acquire` forbids it to move the loads of these two to before the load of `STATE`. The [documentation of `Ordering`](https://doc.rust-lang.org/core/sync/atomic/enum.Ordering.html) gives the promise for the pair: a load with `Acquire` that sees a value stored with `Release` also sees everything that was written before that store.

**Also used in:** the counters of the timer ([chapter 8](08-interrupts-and-time.md)).

The next diagram shows the life of a channel. `STOPPING` is the state that beginners leave out.

```mermaid
stateDiagram-v2
  [*] --> IDLE
  IDLE --> RUNNING: start
  RUNNING --> FINISHED: bell, with a result
  FINISHED --> IDLE: poll takes the result
  RUNNING --> STOPPING: cancel
  STOPPING --> IDLE: bell
  STOPPING --> STOPPING: wanted again after 10 ms, still on, tell it again
  STOPPING --> IDLE: wanted again after 10 ms, is off
```

When a transfer is cancelled, the clerk does not drop the pen at once. The controller may still write into the buffer. If the channel counted as free immediately, the next transfer would share its memory with the old one. So `cancel` sets `STOPPING`, and `start` refuses until the bell has confirmed the stop. If the bell never comes, [`look_after`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L346-L374) examines the register when the channel is wanted again and at least 10 ms have passed: either the channel is off and only the interrupt was missed, or it is told to stop once more. Without this, one lost interrupt would cost a channel until the next restart.

## The answer comes up

Back in the main loop, `Usb::poll` picks up the result:

[`crates/vts-kernel/src/usb.rs`, lines 466 to 494](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L466-L494)

```rust
    fn poll(&mut self, ch: usize) -> Option<Outcome> {
        if STATE[ch].load(Ordering::Acquire) != state::FINISHED {
            return None;
        }
        STATE[ch].store(state::IDLE, Ordering::Relaxed);
            // ...
            code::DONE => {
                    // ...
                    Dir::In => {
                        let len = s.len.saturating_sub(dwc2::bytes_left(hctsiz));
                        // The lines are clean (see `start`); drop them, so
                        // the CPU reads what the controller wrote.
                        let room = len.next_multiple_of(cpu::CACHE_LINE);
                        // SAFETY: whole lines of the channel's buffer.
                        unsafe { cpu::invalidate_dcache(buffer(ch) as usize, room) };
                        (len, dwc2::packets_received(len, s.len, s.max_packet))
                    }
                // ...
                self.received[ch] = len;
                Outcome::Done {
                    len,
                    next: s.pid.after(packets),
                }
            }
```

`Outcome` is the type from the beginning. The length is calculated as "asked for, minus what is still missing", since the controller counts down. Then `invalidate_dcache` throws away the processor's old copy of the buffer. The next read must fetch what the controller has written.

This is the second half of the cache rule. Together, the two halves are: *clean before the start, invalidate after the end*. A driver that forgets one of them may well work for hours, until some other data push a line out of the cache at the wrong moment. An emulator will not show the mistake.

### Rust note: a borrow that guards hardware

Now the report can be read. Look at the comment on `unsafe`:

[`crates/vts-kernel/src/usb.rs`, lines 505 to 512](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L505-L512)

```rust
    fn data(&self, ch: usize) -> &[u8] {
        let len = self.received[ch].min(capacity(ch));
        // SAFETY: after a `start` there is nothing to read until the transfer
        // is over, and the borrow of `self` keeps `start` from being called,
        // so the controller does not write to the buffer meanwhile. `len`
        // bytes are inside it.
        unsafe { core::slice::from_raw_parts(buffer(ch), len) }
    }
```

**Looks like:** a method that returns a slice.

**Really is:** a lock without a lock. The memory behind the slice belongs to a device that writes whenever a transfer runs. A `&[u8]` promises that nobody changes the bytes as long as it exists. So no transfer may be started on this channel while somebody holds the slice.

The signatures in the trait enforce this. `data` takes `&self`, and the slice it returns keeps that borrow alive. `start` takes `&mut self`, which demands that no other borrow exists. Suppose that you write this careless function (it is not in the project):

```rust
pub fn careless(ctl: &mut impl Controller, ep: &Endpoint) -> usize {
    let report = ctl.data(1);
    ctl.start(1, ep, Dir::In, Pid::Data0, &[], 8);
    report.len()
}
```

The compiler answers:

```text
error[E0502]: cannot borrow `*ctl` as mutable because it is also borrowed as immutable
 --> lib.rs:5:5
  |
4 |     let report = ctl.data(1);
  |                  --- immutable borrow occurs here
5 |     ctl.start(1, ep, Dir::In, Pid::Data0, &[], 8);
  |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ mutable borrow occurs here
6 |     report.len()
  |     ------ immutable borrow later used here
```

**Without it:** the program would compile, and now and then a report would change while it is being read. The rule would be a sentence in a manual.

**Also used in:** received network frames. They are handed up without copying, and the same borrow protects them ([chapter 16b](16b-ethernet-over-usb.md)).

### Every promise on this way

The compiler cannot see a device that writes to memory. These are the places where a person had to vouch for something:

| Place | Promise | Who keeps it |
| --- | --- | --- |
| [`start`, copy for OUT](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L420-L423) | the controller does not use this buffer now | the check for `IDLE` directly before |
| [`poll`, invalidate](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L484-L485) | the range is whole cache lines of this buffer | `align(32)` and an assertion while compiling |
| [`data`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L507-L511) | nobody writes while the slice exists | `received` is 0 during a transfer, and the borrow |
| [`buffer`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L91-L92) | the index is inside the array | Rust checks it anyway |

All of them are inside one file. Whoever uses the trait writes no `unsafe`, and the crate above the seam [forbids it completely](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L24).

## Waking the controller

All this needs a controller that is awake. [`init`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L168-L260) runs once during start-up. It is the only part of the driver that is allowed to wait, and each wait has a limit. The controller gets 100 ms for each answer and the firmware 1 s, and once there is a fixed pause of 50 ms:

1. Ask the firmware to switch the power on, through the mailbox.
2. Read the identification register. If the upper half is not `0x4f54`, the letters "OT", no such controller is there.
3. Reset the core and wait until it is ready.
4. Force the role of host. The core can also act as a device.
5. Ask how many channels and how much buffer memory there is, and divide the memory into three queues.
6. Switch on DMA, the bell for halted channels, and the power of the socket.

If any step fails, `init` returns an error, a line goes to the log, and the terminal starts without USB.

### Hardware note: a bit that you clear by writing 1

**Looks like:** the port register `HPRT` is a variable. Read it, set one bit, write it back.

**Really is:** a set of switches with different rules in the same word. Three bits report changes, such as "something was plugged in". They are cleared by writing a **1**. A fourth, `ENABLED`, reads as 1 while the port works, and writing a 1 to it switches the port **off**.

So the harmless pattern "read, change, write back" would confirm events that nobody has looked at, and disconnect every device. The project makes the correct way the short one:

[`crates/vts-usb/src/dwc2.rs`, lines 150 to 154](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs#L150-L154)

```rust
    /// The value to write back without clearing changes or switching the
    /// port off (writing `ENABLED` as 1 disables it).
    pub const fn keep(value: u32) -> u32 {
        value & !(CHANGES | ENABLED)
    }
```

Every write to this register starts from `keep(value)`, which has zeros in the four dangerous places.

**Without it:** the reset of a port would switch the port off, and the search for the reason would start at the keyboard.

**Also used in:** the interrupt bits of each channel, which you saw above, and those of the timer.

## Why it is done this way

- **Why interrupts at all, if the loop polls?** Between two frames the processor sleeps. The bell wakes it when a transfer ends, so that a waiting network frame does not lie there until the next frame of the screen.
- **Why does the handler do so little?** While it runs, nothing else does. It must also never meet a half-changed structure of the main loop. Four atomic numbers for each channel can be understood completely.
- **Why buffers of our own, with a copy?** They have the right alignment and live for ever. For a report of 8 bytes the cost of a copy does not matter. For large network frames that come in there is a way without a copy.
- **What is deliberately absent:** a scheduler for channels, and lists of transfers that the controller works through by itself.

## Common misreadings

**"DMA is only a matter of speed."** It changes who may touch memory, and when. Most of the care in this chapter is about that.

**"The data are there, because the interrupt came."** They are in memory. The processor may still have an old copy in its cache, and would read that.

**"A cancelled transfer is over."** It is over when the controller says so. Until then the buffer is in use.

## In larger systems

A desktop system supports many kinds of controllers behind one interface. Its controllers often work through long lists of transfers in memory. The basic pattern is the same everywhere: hand over a job, be told of its end, take care of the caches.

## Summary

- The controller reads and writes memory by itself. During a transfer, the buffer belongs to it.
- Clean the cache before a transfer, invalidate it afterwards.
- A cancelled channel is free only when it has reported that it has stopped.
- The interrupt handler only records what happened. The main loop decides what it means.
- Rust's borrowing keeps a new transfer from writing into memory that somebody still reads.
- Some register bits are cleared by writing a 1. "Read, change, write back" is wrong for them.

## Try it

- Calculate `HCCHAR` by hand and let a test of `dwc2.rs` check it: [lab 6](labs/06-calculate-then-test.md), step 5.

1. A colleague removes `clean_dcache` from `start` for IN transfers: "we are going to throw the cache away afterwards anyway". What can go wrong?
2. Why does `cancel` not set the channel to `IDLE`?
3. Build the value of `HCCHAR` for the same keyboard with address 5.

<details>
<summary>Answers</summary>

1. The buffer may still have changed lines in the cache, for example from an earlier OUT transfer on the same channel. The processor may write such a line to memory at any time, also after the controller has put the new report there. The later invalidate cannot bring the report back.
2. The controller may still be writing into the buffer. Until the channel reports that it has stopped, a new transfer would use the same memory at the same time.
3. Only the address field changes: 5 shifted left by 22 is `0x01400000`. The sum is `0xa15c8808`.

</details>

Next: [who sits on the bus, and what happens when somebody leaves it](16-usb-host-driver.md).
