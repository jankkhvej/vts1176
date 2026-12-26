# 15. USB: how a computer asks its devices

Everything that a person types reaches the terminal through USB, and everything that goes to the network leaves through it. Without this part the screen would still work, but you could neither type nor log in. This chapter explains the rules of the bus, and how the program keeps to them without ever standing still. [Chapter 15b](15b-usb-controller.md) then follows one question down to the registers of the controller and back.

**You need:** [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) for enums and traits, [chapter 8](08-interrupts-and-time.md) for interrupts. **Code:** [`crates/vts-usb/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs), and the part of [`crates/vts-usb/src/host.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs) that reads keyboards and mice.

## The question

A keyboard has something to say only now and then, and it is not allowed to speak first. How does the terminal hear of a key press within a few milliseconds, without ever standing still to listen?

## The idea

### A teacher and a class

Picture a classroom with one strict rule: only the teacher may start to speak. A pupil who has an answer has to wait until the teacher asks. The teacher goes round: "Anna, anything?" "No." "Ben, anything?" "Yes, page 12." If nobody were asked, nobody would ever be heard.

USB works in this way. The computer is the *host*. Everything else is a *device*. Only the host starts a conversation ([USB 2.0 specification](https://www.usb.org/sites/default/files/usb_20_20240604.zip), section 4.4). A keyboard with a new key press keeps it until the host asks.

Several devices share the same bus, so each has an *address*, a number from 1 to 127. Inside a device there are several mailboxes, the *endpoints*. Each has a number, a direction and a kind. Endpoint 0 exists in every device and takes orders. A keyboard has one more, from which its key reports are fetched.

Directions are always named from the host's side. *IN* means towards the host, *OUT* means towards the device. A keyboard's endpoint is therefore an IN endpoint, although the keyboard is the one that sends.

### One question on the wire

The smallest complete exchange is a *transaction*. It normally has three parts, called packets:

1. The host sends a *token*: "device 3, endpoint 1, IN".
2. The device answers with *data*: here 8 bytes about the keys.
3. The host confirms with a *handshake*: "received".

The next diagram shows two such questions. The first finds nothing new, the second brings a key press.

```mermaid
sequenceDiagram
  participant H as Host
  participant K as Keyboard, address 3
  H->>K: IN, endpoint 1
  K-->>H: NAK (nothing new)
  Note over H,K: some milliseconds later
  H->>K: IN, endpoint 1
  K-->>H: DATA0 with 8 bytes
  H->>K: ACK (received)
```

There are few possible answers, and the driver has to deal with all of them (specification, 8.4.5 and 8.5):

| Answer | Meaning | Is it an error? |
| --- | --- | --- |
| data, or *ACK* | it worked | no |
| *NAK* | not now, ask again later | **no**, it is the normal answer of an idle keyboard |
| *STALL* | I refuse, or this endpoint has stopped | yes, repeating does not help |
| silence, or a damaged packet | something went wrong on the wire | yes, repeating may help |

In the code these four lines are an enum:

[`crates/vts-usb/src/lib.rs`, lines 118 to 133](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L118-L133)

```rust
pub enum Outcome {
    /// All packets acknowledged, or a short one came in. `len` bytes moved;
    /// `next` is the data toggle for the next packet.
    Done {
        /// Bytes that were moved.
        len: usize,
        /// The data toggle for the next packet.
        next: Pid,
    },
    /// The device had nothing to say (or no room); try again later.
    Nak,
    /// The device refuses.
    Stall,
    /// No answer, a damaged packet, or a bus error.
    Error,
}
```

What to notice: `Done` carries two values, and the other variants carry none. There is no `len` that could be read by mistake after an error. The compiler also forces every `match` on an `Outcome` that has no catch-all arm to say what happens on `Nak` ([chapter 4](04-rust-to-read.md) explains both).

### Four kinds of transfer

A *transfer* is a job for the bus. It consists of one or more transactions. The specification knows four kinds (section 4.7):

| Kind | For | Used here |
| --- | --- | --- |
| Control | orders and questions to endpoint 0 | to set up every device |
| Interrupt | a little data, asked for regularly | keyboards and mice |
| Bulk | much data, whenever there is time | network frames |
| Isochronous | sound and video, no repetition | not at all |

> [!WARNING]
> *Interrupt transfer* is a misleading name. Nothing interrupts the host. It means that the host asks again and again at a fixed pace. The interrupt of a processor, which you met in [chapter 8](08-interrupts-and-time.md), is something else. This chapter needs both.

A *control transfer* has up to three stages (sections 5.5 and 8.5.3). First comes *SETUP*: 8 bytes that contain the question. Then comes *DATA*, if there is any, in either direction. Last comes *STATUS*: an empty packet in the opposite direction, which says "done". For example, these 8 bytes ask a new device for the first 8 bytes of its description:

| Bytes | Field | Meaning |
| --- | --- | --- |
| `80` | request type | the answer goes towards the host |
| `06` | request | GET_DESCRIPTOR, "describe yourself" |
| `00 01` | value | which description: number 1, the device itself |
| `00 00` | index | not used here |
| `08 00` | length | at most 8 bytes |

Numbers of two bytes have the low byte first, so `00 01` is 0x0100. [Chapter 16](16-usb-host-driver.md) runs whole sequences of such requests.

### The trick with two colours

Suppose that the keyboard sends "A is down", and the host's ACK gets lost. The keyboard does not know that its report has arrived. At the next question it sends the same report again. Without a further rule, the host could not tell a repeated report from a new one with the same content.

The rule is the *data toggle* (section 8.6). Data packets come in two colours, `DATA0` and `DATA1`, and they alternate. If the host expects `DATA1` and gets `DATA0` again, it knows the packet already. It confirms it and throws it away. One bit is enough, because only the last packet can be in doubt.

Both sides have to keep count. The next colour depends on how many packets went through:

[`crates/vts-usb/src/lib.rs`, lines 86 to 97](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L86-L97)

```rust
impl Pid {
    /// The data toggle after `packets` packets that started with `self`.
    /// A SETUP packet counts as DATA0.
    pub fn after(self, packets: u32) -> Pid {
        let one = self == Pid::Data1;
        if one ^ (packets % 2 == 1) {
            Pid::Data1
        } else {
            Pid::Data0
        }
    }
}
```

`one ^ (packets % 2 == 1)` is an exclusive or: the colour changes if the number of packets is odd. A transfer of 8 packets that starts with `DATA0` leaves the next one at `DATA0` again. After 3 packets it is `DATA1`. A driver that loses count does not fail loudly. A packet that goes out in the wrong colour is confirmed and thrown away, and the data are missing without any error.

## The parts, and the seam between them

Between the program and the wire sits the *host controller*, a separate machine inside the chip. It creates packets, checks sums, keeps the timing and repeats. On this board it is a core with the name DWC2, made by Synopsys. The [data sheet of the BCM2835](https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf) (chapter 15) says so, and refers to Synopsys documents which are not public. The comments at the start of `dwc2.rs` name the open sources from which the project took the register layout.

The controller has 8 *channels*. Think of 8 clerks at 8 desks. You hand a clerk a form: which device, which endpoint, which direction, how much, and where in memory the data are. The clerk then does the whole job alone and rings a bell at the end. While one clerk waits for a slow device, the others work.

The terminal uses 7 of them: one for control transfers, four for keyboards and mice, and two for network frames, out and in. Each desk has its own purpose, so there is no queue in front of the clerks.

This division also gives the seam where the code is cut in two. Above it is all the thinking, in the crate `vts-usb`, which has no access to hardware. Below it is a thin layer in the kernel. Between them is a trait:

[`crates/vts-usb/src/lib.rs`, lines 152 to 175](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L152-L175)

```rust
/// The host controller. No call waits.
pub trait Controller {
    /// The root port's state; clears `changed`.
    fn root_port(&mut self) -> RootPort;

    /// Drive or stop the reset signal on the root port.
    fn root_reset(&mut self, on: bool);

    /// Start a transfer on a channel. For [`Dir::Out`], `out` holds the
    /// data; for [`Dir::In`], `in_len` is how much is wanted. With a
    /// transaction translator it must be at most one packet. Returns false
    /// if the channel is still busy.
    fn start(
        &mut self,
        channel: usize,
        ep: &Endpoint,
        dir: Dir,
        pid: Pid,
        out: &[u8],
        in_len: usize,
    ) -> bool;

    /// How the transfer on `channel` ended, once; `None` while it runs.
    fn poll(&mut self, channel: usize) -> Option<Outcome>;
```

Three more methods follow: [`packets_moved`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L179), [`data`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L182) and [`cancel`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L185). What to notice:

- **"No call waits."** `start` hands over the form and returns. `poll` asks "is it finished?" and returns `None` if not. No method could be written that says "read from the keyboard" and returns the keys, because it would have to stand still.
- `start` returns a `bool`. A desk can still be occupied, and the caller has to live with that.
- The host logic takes `ctl: &mut impl Controller`. The compiler builds one version for the real controller and one for the simulated bus of the tests. The choice costs nothing while the program runs.

## The loop asks, and later looks

The main loop calls `Host::poll` in every frame and also while it waits for the next one. For each keyboard and each mouse, this is the end of the function that looks after it:

[`crates/vts-usb/src/host.rs`, lines 1987 to 1997](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1987-L1997)

```rust
            let split = k.ep.tt.is_some();
            if room && now >= k.next && !(split && self.split.is_some()) {
                let len = usize::from(k.ep.max_packet);
                if ctl.start(channel, &k.ep, Dir::In, k.pid, &[], len) {
                    k.running = true;
                    k.next = now;
                    if split {
                        self.split = Some(channel);
                    }
                }
            }
```

`k` is the driver's record of one keyboard or mouse. If its time has come (`now >= k.next`), a transfer is started on its channel: direction IN, with the colour `k.pid`, for as many bytes as its longest packet has. `room` says that the queue for key events has room; for a mouse it is always true ([chapter 17](17-keyboard.md)). `split` is explained in [chapter 16](16-usb-host-driver.md). The function does not wait. At some later call it finds the answer:

[`crates/vts-usb/src/host.rs`, lines 1949 to 1981](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1949-L1981)

```rust
                match outcome {
                    Outcome::Done { len, next } => {
                        k.pid = next;
                        k.errors = 0;
                        let data = ctl.data(channel);
                        let report = data.get(..len).unwrap_or(data);
                        match &mut k.kind {
                            InputKind::Keyboard { state, .. } => {
                                state.report(report, &mut |e| self.keys.push(e));
                            }
                            // ...
                        }
                    }
                    Outcome::Nak => k.errors = 0,
                    Outcome::Stall => device.failed = Some(Failure::Stall),
                    Outcome::Error => {
                        k.errors += 1;
                        if k.errors >= MAX_POLL_ERRORS {
                            device.failed = Some(Failure::Error);
                        }
                    }
                }
                // Keep the pace, but do not catch up on missed polls.
                k.next = (k.next + k.interval).max(now);
```

This is where the table of answers becomes behaviour. `Nak` only resets the counter of errors: the device is alive and has nothing to say. `Error` is counted, and only the fifth in a row is taken seriously. A report from a keyboard goes to the comparison of [chapter 17](17-keyboard.md). The arm left out reads a report from a mouse, which [chapter 17b](17b-mouse.md) explains. The line with `k.next` sets the time for the next question. A device may ask to be polled at a certain pace; the driver [keeps it between 4 and 16 ms](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L2162-L2169).

For each keyboard and mouse, one call of this function collects one answer or starts one question, never more. This is the shape of every driver in the terminal: *look, note, leave*.

## Why it is done this way

- **Why poll and not wait?** One core does everything. A function that waited 8 ms for a keyboard would cost half a frame each time.
- **Why a trait at this place?** Above it are decisions, which can be tested on any computer. Below it are registers, which exist only on the board. The border lies where the sentence "start this and tell me how it ended" is enough for both sides.
- **Why channels with fixed purposes?** A keyboard must not wait because the network is busy. With a desk for each there is nothing to plan and no queue to overflow.
- **What is deliberately absent:** isochronous transfers, and any limit or plan for bandwidth. A terminal has few devices, and none of them has to deliver at an exact moment.

## Common misreadings

**"The keyboard sends an interrupt when a key is pressed."** It cannot. The host asks, and the controller interrupts the processor when a transfer has ended.

**"Many NAKs mean a bad cable."** An idle keyboard answers with NAK all day. A bad cable shows up as silence or damaged packets.

**"The toggle is a checksum."** Damaged packets are found by a checksum, which the controller checks alone. The toggle finds packets that are intact but were sent twice.

## In larger systems

A desktop system plans bandwidth for sound and video, loads drivers when a device appears, and puts idle devices to sleep. The rules of the bus are the same: there, too, a key press waits in the keyboard until it is asked for.

## Summary

- Only the host starts to speak. A keyboard is asked every few milliseconds, and "nothing new" is a normal answer.
- A control transfer has the stages SETUP, DATA and STATUS, and goes to endpoint 0.
- Data packets alternate between two colours, so that a repeated packet is recognised.
- The controller has channels that do whole transfers alone. The terminal gives each a fixed purpose.
- The trait `Controller` separates thinking from hardware, and none of its methods waits.

## Try it

- Watch a keyboard appear on the bus in QEMU, and read the key events in the serial log: [lab 12](labs/12-keyboard-on-the-bus.md), steps 1 and 2.

1. The host reads three packets that start with `DATA1`. All arrive. Which colour does it expect next?
2. A keyboard is asked every 8 ms, and nobody types for a minute. How many errors does the driver count?
3. `start` returns `false`. What does the driver in this chapter do about it?

<details>
<summary>Answers</summary>

1. `DATA0`. Three is odd, so the colour changes.
2. None. Each answer is a NAK, and a NAK even sets the counter back to 0.
3. Nothing at once. `k.running` stays false and `k.next` stays in the past, so the next call tries again.

</details>

Next: [one question on its way through the hardware](15b-usb-controller.md).
