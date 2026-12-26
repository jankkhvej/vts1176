# 27. The key press again, in full detail

[Chapter 1](01-one-key-press.md) followed one key press through the terminal in ten steps, and asked you to believe a lot. You now know each part. This chapter goes the same way once more, with the names of the functions, the real bytes and the real order in time. It adds little that is new. Its purpose is to let you see that the parts make a whole, and to give you a thread for your own reading of the code.

**You need:** the chapters before, or the courage to follow links. **Code:** almost every crate.

## The question

You press **A** at a shell prompt. Which functions run, in which order, what do the bytes look like at each border, and how long may each part take?

## The way out

The terminal is idle. The main loop has done its work for this frame and is in [`sleep`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L1283-L1307). The processor stands still at the instruction `wfi`, waiting for an interrupt ([chapter 8](08-interrupts-and-time.md)).

### 1. A question on the bus

Every 4 to 16 ms, depending on what the keyboard asks for, [`poll_inputs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1920) starts a transfer: "anything new?" Up to now the keyboard has answered "no" (a NAK, [chapter 15](15-usb.md)). This time it sends its report, 8 bytes:

| Byte | 0 | 1 | 2 | 3 to 7 |
| --- | --- | --- | --- | --- |
| Value | `00` | `00` | `04` | `00 00 00 00 00` |
| Meaning | no Shift, no Ctrl | reserved | key 4 is down | no other keys |

The controller writes these bytes into memory without the processor. When it has finished, it raises an interrupt. The handler [`on_interrupt`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L279-L321) notes the result in a few atomics and returns. If the keyboard is slower than the hub it is plugged into, the question has two halves, a *split transaction*. Then the handler also sets an alarm, 125 µs ahead, and the interrupt of that alarm starts the second half ([chapter 16](16-usb-host-driver.md#split-transactions-how-a-fast-hub-talks-to-a-slow-keyboard)).

### 2. From a report to an event

The interrupt has woken the processor. `sleep` is a loop that serves USB and the network until the next frame is due. (It is due [16 ms after the current one began](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/pace.rs#L9-L12), or at once if the work took longer. A timer can start it sooner.) So `sleep` now calls [`Usb::poll`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/usb.rs#L466-L499). Once the transfer is over, this function throws away what the cache believes about the buffer, because the controller has written behind its back ([chapter 7](07-memory-and-caches.md)). Only then are the 8 bytes read.

[`BootKeyboard::report`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid.rs#L34-L70) compares them with the last report. Key 4 was not there before, so it emits an event: `KeyEvent { usage: 4, pressed: true, modifiers: 0 }`. The event goes into a queue with 128 places. There it stays until the next frame begins.

### 3. From an event to a byte

A new frame starts, and its first phase is [`keyboard`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L640-L768). Through [`Input::keys`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs#L431-L504) it takes the event out of the queue and asks [`KeyEncoder::encode`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/keyboard.rs#L441-L478) for the bytes. Key 4 is no special key, so the active layout decides ([chapter 17](17-keyboard.md)):

| Layout | Character | Bytes |
| --- | --- | --- |
| US, UK, Polish | `a` | `61` |
| Ukrainian | `ф` | `d1 84` |

We go on with `61`. The loop collects it, and the [view](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/view.rs#L177-L200), which could keep a key for itself while you look back, lets it pass to the host. The byte reaches [`Session::typed`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L449-L470), which looks at its state. At a password prompt of the terminal, the byte would go no further than a buffer that is wiped after use. Here a shell is open, and the byte joins those that wait for the host. At most 1,024 bytes can wait. A key that finds no room is dropped and counted ([chapter 17](17-keyboard.md)).

### 4. From a byte to a packet

The renderer and the parser have their turn first, and then comes the phase `network`. Inside it, [`carry`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/ssh.rs#L367-L396) lets the session take one step. The session hands the byte to the SSH client ([chapter 22b](22b-ssh-login-and-shell.md)):

[`crates/vts-session/src/lib.rs`, lines 588 to 592](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L588-L592)

```rust
        if self.state == State::Shell && self.pasting.is_none() && !self.typed.is_empty() {
            match runner.send_data(&self.typed) {
                Ok(n) => {
                    self.typed.drain(..n);
                }
```

`send_data` says how many bytes it took, and only these are removed. What did not fit stays for the next time. `self.pasting.is_none()` keeps the byte behind a paste that is still on its way.

Now the byte is wrapped, layer by layer. This is the worked example of the chapter: how large does one letter become?

| Layer | Adds | Bytes | Sum |
| --- | --- | --- | --- |
| Your letter | | 1 | 1 |
| SSH message | kind of message (1), channel (4), length of the data (4) | 9 | 10 |
| SSH packet | length (4), size of the padding (1), padding (5) | 10 | 20 |
| Encryption | Poly1305 tag, the seal of [chapter 21](21-cryptography.md) | 16 | 36 |
| TCP | header without options | 20 | 56 |
| IPv4 | header without options | 20 | 76 |
| Ethernet | two hardware addresses, type | 14 | 90 |
| LAN9512 | two command words for the chip | 8 | 98 |

So 98 bytes go to the chip for one letter, with an IPv6 address of the host even 118. What the USB bus itself adds to each packet is not counted here. The padding makes the part after the length field a multiple of 8 bytes, and at least 4 bytes of padding are required. That is why there are 5 here: 1 + 10 + 5 = 16.

[`Port::transmit`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/net.rs#L107-L119) puts the frame into a queue, and `Host::send` passes it to the USB controller. The letter leaves over the same bus on which it arrived.

## At the host

The host decrypts the packet and gives the byte to its terminal device, on whose other side the shell waits. Normally something there echoes the letter: the terminal device itself, or a shell that edits the line. Which of them it was, we cannot see and need not know. One packet comes back, with at least the byte `61`. A modern shell often sends more, for example commands that colour the word you are typing.

## The way back

### 5. From a frame to plain text

The LAN9512 keeps the frame in its own memory until a transfer fetches it. Then the layers come off in reverse order. [`Network::run`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/net.rs#L289-L362) copies the frame into a buffer of the pool, and the stack checks addresses, checksums and sequence numbers ([chapter 20](20-ethernet-to-tcp.md), [20b](20b-tcp.md)). SSH checks the seal *before* it uses what is inside, apart from the length, without which it could not find the seal ([chapter 22](22-ssh.md#the-one-number-that-must-be-believed-too-early)). If a single bit has changed, the connection ends. The byte `61` arrives in the text buffer of the session.

This may happen in the network phase or while the loop sleeps. In both cases the byte now waits for the parser.

### 6. From a byte to a cell

In the next frame, [`parser`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L899-L936) runs, provided that the last picture is complete. `61` is no control byte and begins no escape sequence, so it is printed: the engine writes `a` into the cell under the cursor, with the current colours, and moves the cursor one place to the right ([chapter 13](13-escape-sequences-and-grid.md)).

### 7. From a cell to light

The parser comes *after* the renderer in the loop. So the new state is drawn in the frame after that. It can be a little later if something was drawn shortly before, because at least 33.3 ms lie between the beginnings of two pictures ([chapter 14](14-renderer.md)). A look that finds nothing to draw does not count. A program can also wrap its changes in a *synchronised update*. Then a picture that is due [waits for the end of the update](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/hold.rs#L40-L54), but not for ever: the first frame that begins 47 ms or more after the picture was due, normally the third one after that moment, draws the update as far as it is ([chapter 14](14-renderer.md)). The renderer reads the damaged cells and compares them with its shadow. Two differ: the one with the letter, and the one with the cursor. For a change this small, the hidden page is not used. The pixels go straight into the visible one, and the graphics processor reads them the next time it passes.

You see the letter.

## The same story as a timeline

The next diagram shows one possible course, with a host that answers within a few milliseconds. Here each frame begins 16 ms after the one before it. Most boxes on the line of the main loop name the frame and its phase.

```mermaid
sequenceDiagram
  participant K as Keyboard
  participant L as Main loop
  participant H as Host
  Note over L: frame 1, in sleep
  L->>K: anything new?
  K-->>L: key 4 is down
  Note over L: event waits in the queue
  Note over L: frame 2, keyboard phase
  L->>L: event becomes byte 61
  Note over L: frame 2, network phase
  L->>H: encrypted packet
  H-->>L: echo, arrives during the sleep
  Note over L: frame 3, render phase: nothing new yet
  Note over L: frame 3, parser phase
  L->>L: byte 61 becomes a cell
  Note over L: frame 4, render phase
  L->>L: cell becomes pixels
```

From the report to the pixels, two to three frames pass, that is, 32 to 48 ms, plus the time that the network and the host need beyond the rest of a frame, plus the rest of the 33.3 ms if another picture was drawn shortly before. The time before the report, until the keyboard is asked, and the time that the display needs are not included. The sum takes frames of 16 ms and no synchronised update. This is a calculation from the order of the phases, not a measurement.

Could it be quicker? Yes, if the parser ran before the renderer, or if a key started a frame at once. The order chosen has another advantage: a frame first finishes the picture of what is already known, and then takes in something new. The price is one frame, 16 ms.

## What was *not* needed

The missing things say as much about the design as those that are there:

- **No memory was requested for a queue that could grow.** Each buffer on the way has a fixed limit.
- **Nobody waited.** Each function on the way returned at once, with a result or with "not yet".
- **No thread was involved.** What looks like seven programs at work is one loop that comes round.
- **Little `unsafe`, and in known places.** It is in the kernel, at the registers, the interrupts, the cache, the USB buffers, the heap and the pixels. It is also at the border with C, in one block of `vts-core`, and in three of the forks. The logic of USB, the session and the SSH protocol contain none.

## Where to go from here

You could now read the code itself. These entrances have proved useful in writing this handbook:

| If you want to | begin with |
| --- | --- |
| see everything at once | [`mainloop.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs), from `run` downwards |
| understand the start | [`start.s`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/start.s), then [`main.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs) from `kernel_main` |
| know why something is as it is | the [project brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md), which has reasons and measurements |
| see how a part should behave | its tests: they are short stories with an expected end |
| change something | the last of the [labs](labs/README.md), and then the [rules of the project](https://github.com/jankkhvej/vts1176/blob/v0.2.0/CLAUDE.md) |

## Summary

- One letter crosses the USB bus twice on its way out: 8 bytes in as a report, 98 bytes out as a frame with the chip's command words.
- Each border between the parts has one plain form: a report, an event, bytes, a frame, a cell, a span of pixels.
- The order of the phases decides how long an echo takes to appear, at best two to three frames.
- The design shows in what is missing: no waiting, no threads, no queue without a limit.

## Try it

1. You hold **Shift** and press **A**. What do the reports look like, and what is different on the way out?
2. The host is a compiler that floods the screen with text while you press **Ctrl+C**. Why does your key still get through?
3. Which single number would you change to make the echo appear sooner, and what would it cost?

<details>
<summary>Answers</summary>

1. The first report has bit 1 set in byte 0 (`02`), for the left Shift key, and no key. The second one also has `04` in byte 2. The event for key 4 carries the modifier, the layout gives `A`, and the byte is `41` in place of `61`. From there on nothing is different.
2. The keyboard phase comes first in every frame, whatever the parser still has to do. The parser and the renderer have budgets, so the next frame comes soon. And the network phase sends your byte even while the host's text waits: the two directions do not depend on each other. Repetitions of a held key cannot fill the buffer, because they are skipped while typed bytes wait. If the host takes nothing for a long while and you go on typing, the 1,024 bytes can still fill, and then a new key is dropped ([chapter 17](17-keyboard.md)). What the host had sent before your key still appears first.
3. For example the length of a frame. With 8 ms, the same number of frames would take half the time. But a frame would then hold only half the work, the budgets of the phases would no longer fit, and the loop would look for work twice as often when there is none.

</details>

This was the last chapter. The [labs](labs/README.md) let you try things out, the [glossary](reference/glossary.md) has the terms, and the [Rust index](reference/rust-index.md) and the [hardware index](reference/hardware-index.md) lead back to each trick.
