# 16b. The Ethernet chip on the USB bus

The network cable of the board does not end at the processor. It ends at a chip that is itself a USB device, the LAN9512. Every letter that you type and every line that the host sends crosses the USB bus. This chapter shows how the chip is woken up, how several network frames travel in one USB transfer, and what happens when more arrives than anybody can take.

**You need:** [chapter 15](15-usb.md) for bulk and control transfers, [chapter 16](16-usb-host-driver.md) for the job that sets devices up. **Code:** [`crates/vts-usb/src/lan95xx.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lan95xx.rs), [`crates/vts-usb/src/host/net.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host/net.rs).

## The question

The host may send a flood of data at any moment. The program has little memory and a frame of the screen to draw. Where does the flood go, without a single buffer that grows?

## The idea

### A remote control for registers

The registers of most devices in this handbook have an address in memory. Those of the Ethernet chip do not. The chip is on the other side of a USB cable, even if this cable is a trace on the board. To read a register, you send it a letter and get a letter back.

The letter is a control transfer. The manufacturer has defined two requests for it ([LAN950x data sheet](https://ww1.microchip.com/downloads/aemDocuments/documents/UNG/ProductDocuments/DataSheets/LAN950x-Data-Sheet-DS00001875.pdf), section 5.3.3): `0xa0` writes a register, `0xa1` reads one. The number of the register stands in the field *index*, and 4 bytes of data follow. (The LAN9512 has a data sheet of its own, but the registers are described in the one for the LAN950x family.)

It gets longer. The part that drives the cable, the *PHY*, has registers of its own, and they can be reached only through two registers of the chip. One question to the PHY therefore takes at least three letters: write the question, ask whether it is finished, fetch the answer.

### Several letters in one envelope

A network *frame* is the unit in which Ethernet sends data. It has a header of 14 bytes, up to 1,500 bytes of content, and a checksum of 4 bytes. If each small frame took a USB transfer of its own, most of the time would go into questions and interrupts.

So the chip packs. One bulk read asks for up to 8 KiB. The chip answers with as many frames as it has and as fit. In front of each it puts a word that says how long the frame is and whether it is damaged. Here are two short frames of 60 bytes in one transfer:

| Bytes | Content |
| --- | --- |
| 0 to 3 | status word: length 64 (60 and the checksum), no errors |
| 4 to 5 | padding |
| 6 to 65 | the first frame |
| 66 to 69 | its checksum |
| 70 to 71 | padding up to the next multiple of 4 |
| 72 to 75 | status word of the second frame |
| 76 to 77 | padding |
| 78 to 137 | the second frame |
| 138 to 141 | its checksum |

The two bytes at 4 and 5 look like waste. They are a favour to later code. The header of a frame has 14 bytes, and the IP packet behind it begins with numbers of 4 bytes. With the padding, the packet starts at byte 20, a multiple of 4.

### The queue is the chip

The chip has 20 KB of memory for incoming frames. The driver reads the next load only after everything from the last one has been taken. If the program is busy, frames wait in the chip. If the chip is full, it drops what comes next.

Dropping sounds bad. But something has to be dropped if more arrives than can be processed, and this is the best place for it. It costs no processor time and no memory of the program, and TCP is made to send lost data again ([chapter 20b](20b-tcp.md)). This is one more case of the back-pressure of [chapter 11](11-main-loop.md#the-brake-the-parser-waits-for-the-renderer).

```mermaid
flowchart LR
  cable["Cable"] --> fifo["Memory in<br/>the chip,<br/>20 KB"]
  fifo -->|"one read,<br/>up to 8 KiB"| buf["Buffer of the<br/>USB channel"]
  buf -->|"frame by frame"| stack["TCP/IP code"]
  fifo -.->|"full"| drop["Dropped"]
  stack -.->|"next read only when<br/>the buffer is empty"| fifo
```

## Waking the chip: a program made of data

The chip needs a sequence of more than 20 register accesses before it works, with waits between them. You could give each a `Step` of its own, as in chapter 16. The project does something else. It writes the sequence down as a list of instructions in a tiny language:

[`crates/vts-usb/src/lan95xx.rs`, lines 201 to 214](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lan95xx.rs#L201-L214)

```rust
#[derive(Clone, Copy)]
enum Op {
    Write(u16, u32),
    /// Read, clear these bits, set those, write back.
    Change(u16, u32, u32),
    Read(u16),
    /// Read until the bits in the mask have this value.
    Until(u16, u32, u32),
    /// The same, but carry on if they never do.
    Expect(u16, u32, u32),
    Wait(u64),
    /// Keep the last value read as the chip's id.
    KeepId,
}
```

And this is the beginning of a program in this language:

[`crates/vts-usb/src/lan95xx.rs`, lines 255 to 265](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lan95xx.rs#L255-L265)

```rust
    [
        Op::Expect(reg::PMT_CTL, pmt_ctl::READY, pmt_ctl::READY),
        Op::Read(reg::ID_REV),
        Op::KeepId,
        Op::Change(reg::PMT_CTL, 0, pmt_ctl::PHY_RESET),
        Op::Until(reg::PMT_CTL, pmt_ctl::PHY_RESET, 0),
        // Receiver and transmitter stay off until there is a link.
        Op::Write(reg::MAC_CR, 0),
        Op::Write(reg::ADDRL, u32::from_le_bytes([a, b, c, d])),
        Op::Write(reg::ADDRH, u32::from_le_bytes([e, f, 0, 0])),
        Op::Write(reg::BURST_CAP, BURST_BLOCKS),
```

Read it aloud: "Expect the chip to be ready. Read its identity and keep it. Reset the PHY. Wait until the reset is over. Receiver and transmitter off. Write our address." The data sheet describes the same in several pages of text.

What to notice:

- `Until` gives up with an error if the bit never changes. `Expect` looks just as often, but then carries on. The difference between "must" and "should" has a name.
- The hardware address is six bytes, `a` to `f`. The board has no memory for it next to the chip. The [firmware of the Raspberry Pi is asked](07-memory-and-caches.md) for it instead. Without an answer the network stays off.
- The list is an array with a length in its type, `[Op; 23]`. It is built anew whenever it is needed, on the stack, and costs no permanent memory.

### Rust note: a driver that sends nothing

**Looks like:** `Chip` is the driver of the chip.

**Really is:** only its brain. `Chip` never touches the bus. It says what it wants next, and is told what came of it:

[`crates/vts-usb/src/lan95xx.rs`, lines 186 to 199](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lan95xx.rs#L186-L199)

```rust
/// What to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Then call [`Chip::was_read`].
    Read(u16),
    /// Then call [`Chip::was_written`].
    Write(u16, u32),
    /// Wait this long, then ask again.
    Wait(u64),
    /// This sequence is complete.
    Done,
    /// A bit did not change in time.
    Failed,
}
```

The caller asks `advance()`. If the answer is `Read(r)`, it does the control transfer and reports the value with `was_read(value)`. This split has a name in other languages too: "sans I/O", without input and output.

**Without it:** the sequence could be tested only with a chip, or with a simulation of the entire bus.

**Also used in:** the SSH client, which never sees a socket ([chapter 22](22-ssh.md)).

The other half is [`run_chip`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host/net.rs#L673-L697). It turns each wish into a job of the host driver:

[`crates/vts-usb/src/host/net.rs`, lines 674 to 685](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host/net.rs#L674-L685)

```rust
    fn run_chip(&mut self, now: u64) -> Result<(), Failure> {
        let chip = self.chip()?;
        match chip.advance() {
            lan95xx::Next::Read(r) => {
                self.request(now, lan95xx::READ_REGISTER, 0, r, 4, Step::ChipRead);
            }
            lan95xx::Next::Write(r, value) => {
                self.request(now, lan95xx::WRITE_REGISTER, 0, r, 4, Step::ChipWritten);
                self.buffer[..4].copy_from_slice(&value.to_le_bytes());
            }
            lan95xx::Next::Wait(us) => self.job = Job::Wait(now + us, Step::ChipWaited),
            lan95xx::Next::Failed => return Err(Failure::Timeout),
```

### Has somebody pulled the cable?

Every 500 ms the driver looks at the PHY's status. With a new link it asks for the speed, then switches receiver and transmitter on. There is a small trick in the hardware that helps here. The status bit for the link [stays 0 after a loss until it has been read once](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lan95xx.rs#L440-L446). So a cable that was out for a tenth of a second between two looks does not go unnoticed.

## Frames that come in

While there is a link, one bulk read is on its way or waits for its moment:

[`crates/vts-usb/src/host/net.rs`, lines 255 to 269](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host/net.rs#L255-L269)

```rust
                Ended::Done(n) if self.skip => self.skip = n == len,
                Ended::Done(0) => self.rx.at = now + IDLE_US,
                Ended::Done(n) => (self.held, self.pos) = (n, 0),
                Ended::Broken(0) => self.rx.at = now + IDLE_US,
        // ...
        if !self.rx.running && self.held == 0 && self.link.is_some() && now >= self.rx.at {
            let (ep, pid) = (self.rx.ep, self.rx.pid);
            if ctl.start(RX_CHANNEL, &ep, Dir::In, pid, &[], len) {
                self.rx.running = true;
                // An ECM adapter lets a read wait for the next frame.
```

The second `if` is the back-pressure in one line: `self.held == 0` says that everything from the last read has been taken. `Done(0)` means that the chip had nothing. Then the driver asks again after 2 ms. Without this pause, an idle network would cause one interrupt after the other.

The frames are cut out of the load by this function:

[`crates/vts-usb/src/lan95xx.rs`, lines 500 to 516](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lan95xx.rs#L500-L516)

```rust
    // Each status word is on a 4-byte boundary (5.3.1.1).
    let start = at.next_multiple_of(4);
    let word = burst.get(start..)?.first_chunk()?;
    let status = u32::from_le_bytes(*word);
    let len = (status >> 16 & 0x3fff) as usize;
    let first = start + 4 + RX_OFFSET as usize;
    let Some(frame) = burst.get(first..first + len) else {
        // The lengths no longer make sense; nor will what follows.
        *at = burst.len();
        return Some(None);
    };
    *at = first + len;
    if status & (FILTER_FAILED | ERROR) != 0 || len < HEADER + CHECKSUM {
        return Some(None);
    }
    Some(frame.get(..len - CHECKSUM))
}
```

What to notice:

- **The return type has two layers**, `Option<Option<&[u8]>>`. The outer `None` means "that was the last one". `Some(None)` means "there was one, but it is of no use; go on". `Some(Some(frame))` is a frame. A single `Option` would mix up "damaged" and "finished", and everything after a damaged frame would be lost.
- `burst.get(start..)?.first_chunk()?` fetches 4 bytes as an array, or leaves the function if there are fewer. `first_chunk` learns from the next line that 4 are wanted, because `from_le_bytes` takes exactly 4.
- If a length points beyond the end, nothing that follows can be trusted. `*at = burst.len()` jumps to the end.
- `'a` in the signature ties the frame to the load: no copy is made. [Chapter 15b](15b-usb-controller.md) showed that this borrow also keeps the controller from starting the next read into the same buffer.

### When a read breaks off

A transfer of up to 16 packets can fail in the middle. The controller tells how many got through, and the driver goes on with the right colour, `DATA0` or `DATA1`. But the packets of the failed part are gone. What follows would begin in the middle of a frame, and random content would be taken for a status word.

The driver therefore sets `skip`. It throws everything away up to the next short transfer, for that is where the chip has finished a load. Some frames are lost. Reading on in the wrong place would be far worse.

## Frames that go out

In this direction the program puts 8 bytes in front of a frame: its length, and a mark that this is the first and last piece of it. For 60 bytes that is `3c 30 00 00 3c 00 00 00`. One frame is on its way at a time. If a transfer breaks off, it goes on after the last packet that got through, so that the frame can still arrive complete. After three errors in a row without any progress, the chip counts as failed.

How does the chip know where a frame ends? By the length. That matters when a frame fills its last USB packet exactly. In other protocols an empty packet has to follow, because only a short packet marks the end. According to the data sheet (5.3.1.2), the part of the chip that receives from USB sees only a stream of bytes, and a later part takes the frames out of it. The driver therefore sends no empty packet, and on the board [frames of this size get through](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L283).

## The border to the next chapter

The USB crate ends at two functions. [`Host::receive`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host/net.rs#L389-L434) returns the next frame, without its checksum, or `None`. [`Host::send`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host/net.rs#L443-L476) takes a frame, or says `false` if it cannot, for example because the last one is still on its way or there is no link. Neither of them knows what is inside a frame. [Chapter 20](20-ethernet-to-tcp.md) begins exactly there.

## A second adapter, for the emulator

QEMU imitates this board, but not the Ethernet chip. It offers a USB network adapter of a standard class instead, *CDC-ECM*. The class is described in the [USB class definitions for communications devices](https://www.usb.org/sites/default/files/CDC1.2_WMC1.1_012011.zip), document ECM 1.2. The driver supports it, so that the whole network can be tested without a board. The differences are small:

| | LAN9512 | ECM adapter |
| --- | --- | --- |
| How it is recognised | vendor and product number | class 2, subclass 6 |
| Frames in one transfer | several | one |
| End of a frame | by its length | by a short packet, if need be an empty one (ECM 1.2, 3.3.1) |
| Which frames get through | the chip selects | the driver asks for all and selects by itself |
| Link | checked twice a second | taken as always there |

An enum with two variants, [`Adapter`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host/net.rs#L74-L86), holds the difference. Wherever it matters, a `match` asks for both.

## Why it is done this way

- **Why only one frame out at a time?** It needs one buffer and one state. A terminal sends little: keys, and confirmations for what it receives.
- **Why no pause frames?** Ethernet has a way of telling the other side to stop. The chip is set not to use it. TCP already adapts its speed to losses.
- **Why is only one adapter used, and always the same?** Once the board's own chip has worked, only its port counts. Otherwise somebody could plug in an adapter, wait until the real chip has to recover from an error, and take its place.

## Common misreadings

**"The network is slow, so USB does not matter."** The USB wire is shared by keyboards, mice and network. Its rules, one question at a time and no surprise messages, shape how frames arrive.

**"8 KiB per read means a delay until 8 KiB are there."** No. The chip answers at once with what it has, even if that is nothing.

## Summary

- The registers of the Ethernet chip are reached with control transfers, those of the PHY only through the chip.
- The start-up sequence is a list of data, worked off by a small interpreter that never touches the bus.
- One bulk read brings many frames. Lengths from the chip are checked before they are used.
- The next read starts only when the last one is used up. A flood is stopped in the chip.
- The border to the network code is `Host::receive` and `Host::send`.

## Try it

- Start QEMU with its network adapter and find it in the log: [lab 15](labs/15-network-and-ssh.md), step 1.

1. A burst begins with a status word that claims a length of 9,000 bytes. What does `next_frame` return, and what happens to the frames behind it?
2. Why does `skip` last until a *short* transfer?
3. The program draws for 40 ms and takes no frames. At full speed, 100 Mbit/s, how much arrives in that time? What becomes of it?

<details>
<summary>Answers</summary>

1. `Some(None)`: one useless frame. `at` is set to the end, so the next call returns `None`. The frames behind it are lost, for nobody can say where they begin.
2. A transfer that is shorter than asked for ends a load. The next one starts with a status word. After a full transfer the load may go on, and the beginning would be somewhere in the middle.
3. 100 Mbit/s are 12.5 million bytes a second, so up to 500,000 bytes in 40 ms. About 20 KB fit into the chip and up to 8 KiB may already be in the buffer. The rest is dropped, and TCP sends it again. (In practice TCP does not send that much ahead, because the terminal tells it how much it can take.)

</details>

Next: [from a key report to bytes](17-keyboard.md).
