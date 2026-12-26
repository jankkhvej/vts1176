# 16. The host driver: enumeration, hubs, split transactions, recovery

Plug in a keyboard, and a moment later you can type. Pull out the hub on which it sits, plug it into another port, and you can type again. This chapter explains the part that makes this work: it finds devices, gives them addresses, learns what they are, and cleans up when they fail or disappear. Without it there would be neither a keyboard nor a network, because on this board the Ethernet chip is a USB device too.

**You need:** [chapter 15](15-usb.md) for the rules of the bus. [Chapter 15b](15b-usb-controller.md) helps, but it is not needed. **Code:** [`crates/vts-usb/src/host.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs), and for split transactions [`crates/vts-usb/src/dwc2.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs).

## The question

To set up one device takes a dozen questions, with waits of up to 100 ms between them. The main loop allows no waiting. How do you write a long conversation in a program that is never allowed to stand still?

## The idea

### A front desk

A hotel gives every guest a room number. A new guest has none yet, so the desk says "the gentleman at the door". This works as long as only one guest stands at the door.

A new USB device is in the same position. After its *reset*, a signal that puts it into a known state, it answers at address 0, "the one at the door". The host asks what it is, gives it an address of its own, and from then on the device answers only there. This procedure is called *enumeration* ([USB 2.0](https://www.usb.org/sites/default/files/usb_20_20240604.zip), section 9.1.2). Because address 0 is one single place, only one device can be enumerated at a time.

A *hub* is a corridor with more doors. It is itself a device with an address. The host asks it "has anything changed at door 3?" and tells it "reset door 3".

On this board, there is always at least one hub. The BCM2835 has a single USB connection. The chip LAN9512 sits on it and contains a hub. One of the hub's ports leads to the Ethernet part inside the same chip, and the others to the two sockets of the board.

```mermaid
flowchart TD
  c["Controller in the BCM2835<br/>(root port)"]
  h["Hub in the LAN9512<br/>address 1"]
  e["Ethernet part<br/>address 2"]
  k["Keyboard<br/>address 3"]
  o["Another hub, plugged in<br/>address 4"]
  k2["Second keyboard<br/>address 5"]
  c -->|"480 Mbit/s"| h
  h -->|"inside the chip"| e
  h -->|"socket"| k
  h -->|"socket"| o
  o --> k2
```

The addresses in the picture are an example. A device gets the first number that is free.

### Descriptors: a visiting card in bytes

A device describes itself in *descriptors*, small blocks of bytes. Each begins with its own length and its kind. A keyboard sends, among others, these (shortened, with invented numbers):

| Bytes | Meaning |
| --- | --- |
| `09 02 22 00 01 01 ...` | 9 bytes, kind 2: a *configuration*. All that follows is 0x0022 = 34 bytes long |
| `09 04 00 00 01 03 01 01 00` | 9 bytes, kind 4: *interface* 0 with one endpoint. Class 3 is input devices, subclass 1 "boot", protocol 1 keyboard |
| `09 21 ...` | 9 bytes, kind 0x21: more about an input device, among it the length of its *report descriptor* |
| `07 05 81 03 08 00 0a` | 7 bytes, kind 5: *endpoint* 1, direction IN, interrupt transfers, packets of up to 8 bytes, wants to be asked every 10 ms |

The length at the front has a purpose. A program that does not know a kind can skip the block. But it is also a trap: these bytes come from outside, and a length of 0 would make a careless loop run for ever.

### The conversation as a list of next steps

The natural way to write enumeration would be this (not in the project):

```rust
fn enumerate(&mut self) -> Result<(), Failure> {
    sleep_ms(100);              // let the contacts settle
    self.reset_port()?;
    let head = self.ask_device(8)?;
    self.set_address(3)?;
    sleep_ms(5);
    // ...
}
```

It reads well, and it cannot be used. During `sleep_ms` the screen would freeze and other keyboards would be deaf. An operating system would give this function a thread of its own. Here there are no threads.

The way out is to write down, at every pause, *what comes next*, and to return. When the pause is over, somebody reads the note and goes on. A function that pauses at ten places turns into ten short pieces and a note. This is a *state machine*.

## The note and its reader

This is the note:

[`crates/vts-usb/src/host.rs`, lines 442 to 446](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L442-L446)

```rust
enum Job {
    Idle,
    Wait(u64, Step),
    Request(Step),
}
```

`Wait(until, step)` means: at this time, go on with `step`. `Request(step)` means: when the control transfer on its way has ended, go on with `step`. [`Step`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L381-L440) is a list of all places at which a conversation can go on. Some of them carry what has to be remembered:

[`crates/vts-usb/src/host.rs`, lines 401 to 419](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L401-L419)

```rust
    ResetSent,
    AskReset,
    ResetStatus,
    ResetCleared {
        speed: Speed,
    },
    Enumerate(Speed),
    DeviceHead,
    AddressSet,
    AskDevice,
    DeviceDescriptor,
    /// The configuration descriptors, one after the other until one is of
    /// use.
    ConfigHead {
        index: u8,
    },
    ConfigDescriptor {
        index: u8,
    },
```

### Rust note: a state that carries its data

**Looks like:** a list of constants.

**Really is:** a type in which each state has exactly the data that belong to it. `ResetCleared` knows the speed of the new device, because the next step needs it. In the state `AddressSet` there is no speed, and no code can read one by mistake.

**Without it:** you would have a number for the state and a handful of fields beside it, of which only some are valid at any time. A comment would have to say which.

**Also used in:** the LAN9512 ([chapter 16b](16b-ethernet-over-usb.md)), and the kernel's side of the SSH connection ([chapter 22b](22b-ssh-login-and-shell.md#the-states-around-it)).

`match` on a `Step` has to handle every variant. If somebody adds one and forgets to say what it does, the driver does not compile.

The reader of the note is `Host::poll`, which the main loop calls again and again:

[`crates/vts-usb/src/host.rs`, lines 685 to 705](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L685-L705)

```rust
        self.poll_inputs(now, ctl);
        self.poll_net(now, ctl);
        for _ in 0..4 {
            match self.job {
                Job::Idle => {
                    if !self.next_job(now, root, ctl) {
                        break;
                    }
                }
                Job::Wait(until, step) => {
                    if now < until {
                        break;
                    }
                    self.advance(now, step, Ok(0), root, ctl);
                }
                Job::Request(step) => {
                    let split = self.control.as_ref().is_some_and(|c| c.ep.tt.is_some());
                    let Some(result) = self.run_control(now, ctl) else {
                        break;
                    };
                    self.advance(now, step, result, root, ctl);
```

What to notice:

- **Two ways to leave early.** If the time has not come, or the transfer is still running, `break` ends the round. The function returns, and the terminal does something else.
- `for _ in 0..4` limits the work. Even if everything were ready at once, one call takes at most four steps. A test checks that [one call starts only a few transfers](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host/tests.rs#L1059-L1068).
- Keyboards, mice and the network come first. They have channels of their own, so they run *beside* the current job. You can type on one keyboard while another is being set up.

`advance` then runs the arm of a large `match`, and that arm writes the next note. Here are three arms in a row:

[`crates/vts-usb/src/host.rs`, lines 1066 to 1073](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1066-L1073)

```rust
            Step::DeviceHead => self.device_head(now, len)?,
            Step::AddressSet => {
                self.job = Job::Wait(now + ADDRESS_RECOVERY_US, Step::AskDevice);
            }
            Step::AskDevice => {
                self.get_descriptor(now, descriptor::DEVICE, 18, Step::DeviceDescriptor);
            }
            Step::DeviceDescriptor => self.device_descriptor(now, len)?,
```

Read them as sentences. "The first 8 bytes are here: look at them, and send the address." "The device has its address: wait 5 ms." "The wait is over: ask for the whole description." The question mark hands a failure on to one place that deals with all of them.

If you know `async` and `await` from another language: this is what a compiler makes out of such a function. Here it is written by hand. [Chapter 19](19-async-without-a-runtime.md) shows the other way, for the SD card.

## A new device, step by step

This diagram shows the enumeration of a keyboard on a hub port. Each arrow from the host is a control transfer.

```mermaid
sequenceDiagram
  participant H as Host driver
  participant B as Hub
  participant K as New keyboard
  H->>B: what about port 3?
  B-->>H: connected, and that is new
  Note over H: wait 100 ms, look again
  H->>B: reset port 3
  B->>K: reset signal
  Note over H: ask every 10 ms until it is over
  H->>K: address 0: your first 8 bytes?
  K-->>H: packets of 8 bytes, ...
  H->>K: address 0: you are number 3
  Note over H: wait 5 ms
  H->>K: address 3: device, configuration?
  K-->>H: descriptors
  H->>K: use this configuration
  H->>K: boot protocol, report only changes
  Note over H,K: ready, regular questions begin
```

Each step has a reason:

- **100 ms, then a second look.** A plug does not make contact cleanly. The contacts bounce, and power has to settle (USB 2.0, 7.1.7.3).
- **Only 8 bytes at first.** The host does not yet know how long the device's packets may be. The answer to that is in byte 7, and 8 bytes fit into a single packet of every device (5.5.3).
- **5 ms after the address.** The device is allowed [2 ms to get used to its new number](https://www.usb.org/sites/default/files/usb_20_20240604.zip) (9.2.6.3). The driver adds some room.
- **Up to four configurations.** A device may offer several. The driver takes the first one that it has a use for.

On the root port there is no hub to talk to. The driver does the same through the controller, with a reset of 60 ms.

### Reading the visiting card

The blocks are cut out by an iterator:

[`crates/vts-usb/src/host.rs`, lines 2121 to 2133](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L2121-L2133)

```rust
/// The descriptors in a configuration, each at least 2 bytes long; ends at
/// one that makes no sense.
fn descriptors(mut rest: &[u8]) -> impl Iterator<Item = &[u8]> {
    core::iter::from_fn(move || {
        let size = usize::from(*rest.first()?);
        if size < 2 {
            return None;
        }
        let (d, after) = rest.split_at_checked(size)?;
        rest = after;
        Some(d)
    })
}
```

`from_fn` makes an iterator from a closure: each call gives the next item, or `None` at the end. `move` lets the closure own `rest`, so that it can shorten it each time. There are three ways out: nothing is left, a length below 2, or a length that points beyond the end (`split_at_checked` then gives `None`). In every other case `rest` becomes shorter, so the loop must end. That is the whole defence against the length of 0.

What each block means is decided by a *slice pattern*. This is the start of the `match` in `read_configuration`:

[`crates/vts-usb/src/host.rs`, lines 1425 to 1450](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1425-L1450)

```rust
            match *d {
                [
                    _,
                    descriptor::INTERFACE,
                    number,
                    setting,
                    _,
                    class,
                    subclass,
                    protocol,
                    _,
                    ..,
                ] => {
                    // ...
                    // Class HID, boot interface.
                    if setting == 0
                        && [class, subclass] == [3, 1]
                        && matches!(protocol, KEYBOARD | MOUSE)
                    {
                        interface = Some((number, protocol, 0));
                    }
                }
```

The pattern describes the block: anything, then the constant for "interface", then a number, a setting, and so on. `_` is a byte that does not matter, and `..` means "and perhaps more". The arm runs only if the slice is long enough **and** has the right kind. There is no index, so no index can be wrong. In a language without such patterns you would check the length first, and then write `d[5]`, `d[6]`, `d[7]` and hope that both parts stay in agreement.

`[class, subclass] == [3, 1]` with a protocol of 1 or 2 is the question "is this a keyboard or a mouse that knows the boot protocol?" The *boot protocol* is a report format with a fixed layout ([chapter 17](17-keyboard.md)).

### What a device becomes

The arm above only takes a note. The interrupt IN endpoint that follows completes it. A HID descriptor between the two adds the length of the report descriptor. The driver keeps the first keyboard and the first mouse that it finds. At the end of the list, the device gets its *role*:

| What the configuration holds | Role |
| --- | --- |
| the interface of a hub | `Hub` |
| a boot keyboard | `Keyboard` |
| a boot mouse | `Mouse` |
| both, for example the receiver of a wireless set | `KeyboardAndMouse` |
| none of these, but a network adapter | `Network` |
| nothing that the driver can use | `Unused` |

Each keyboard and each mouse takes one of 4 slots, and with it a channel of its own. A device with both takes two. If only one slot is free, [the keyboard gets it](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1496-L1536) and the mouse is left out. If no slot is free, the device counts as failed.

### Two or three more questions for keyboards and mice

After "use this configuration", the driver sets up the device's slots [one after the other](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1637-L1667):

| Step | Keyboard | Mouse |
| --- | --- | --- |
| `MouseDescriptor`: fetch the report descriptor | not asked | asked, if its length is known |
| `ProtocolSet`: choose the reports | boot protocol | its own reports if the descriptor describes a mouse, else boot protocol |
| `IdleSet`: report only changes | asked | asked |

Each of these steps carries the number of the slot. A mouse is asked for its report descriptor because the boot protocol has no wheel. [Chapter 17b](17b-mouse.md) explains how the descriptor is read. After the last slot, the device is ready.

## One question to a device

The arrows in the diagram are control transfers with the stages SETUP, DATA and STATUS. They form a small state machine inside the large one. Its heart is what happens when a part has gone well:

[`crates/vts-usb/src/host.rs`, lines 2066 to 2093](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L2066-L2093)

```rust
            Outcome::Done { len, next } => match self.stage {
                Stage::Setup => {
                    self.pid = Pid::Data1;
                    self.stage = if self.len > 0 {
                        Stage::Data
                    } else {
                        Stage::Status
                    };
                }
                Stage::Data => {
                    // ...
                    self.pos += n;
                    self.pid = next;
                    if self.pos >= self.len || n < self.chunk {
                        (self.stage, self.pid) = (Stage::Status, Pid::Data1);
                    }
                }
                Stage::Status => return Some(Ok(self.pos)),
            },
```

And what happens when it has not:

- **NAK:** try again after 1 ms.
- **Error:** start the whole question again from SETUP. A device must accept a new SETUP at any time, so this always leads back to firm ground. The third error ends it.
- **STALL:** the device refuses. For a few requests that is acceptable. Some keyboards and mice refuse one of the three requests above, and work all the same. A mouse that refuses to give its report descriptor is read in the boot protocol.
- **One second in all.** This limit includes every repetition.

One detail shows how careful such code has to be. Assume that a device has sent two packets of an answer and then says NAK. "Try again" would go on with the third packet. But the first two were never handed to the program. The rest would be stored at the beginning of the buffer, and every number in it would be wrong. So the driver starts this question from the beginning. This has [not been seen on the board](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L259), but it is handled and tested.

## Split transactions: how a fast hub talks to a slow keyboard

A keyboard talks at 1.5 or 12 Mbit/s. The hub on the board is connected with 480 Mbit/s. If the host spoke slowly for the keyboard, the network frames on the same wire would have to wait.

Think of a letter to a slow office. You do not stand at the counter until it is answered. You hand it in, do other things, and come back later to ask for the reply. A fast hub has a counter of this kind, the *transaction translator* (USB 2.0, 11.14). The host hands in the question with a *start-split*. It fetches the answer with a *complete-split*. In between, the fast wire is free.

```mermaid
sequenceDiagram
  participant H as Host controller
  participant T as Translator in the hub
  participant K as Slow keyboard
  H->>T: start-split: ask keyboard 3
  T-->>H: ACK, accepted
  Note over H,T: the fast wire is free for others
  T->>K: IN, slowly
  K-->>T: 8 bytes, slowly
  H->>T: complete-split: what came of it?
  T-->>H: NYET, not yet
  Note over H: 125 µs later
  H->>T: complete-split: and now?
  T-->>H: the 8 bytes
```

*NYET* is a handshake with the meaning "not yet". The driver asks at most 41 times, 125 µs apart, which is about 5 ms.

These short pauses are too short for the main loop, which may be busy with a picture. So the interrupt handler does this part by itself. When the start-split has been accepted, it sets the timer's alarm for 125 µs. The alarm sends the complete-split. The decision what to do next is a function without any hardware:

[`crates/vts-usb/src/dwc2.rs`, lines 368 to 389](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs#L368-L389)

```rust
    if int & COMPLETE != 0 && part != Part::StartSplit {
        return Next::Done;
    }
    if int & (AHB_ERROR | TRANSACTION_ERROR | BABBLE | TOGGLE_ERROR) != 0 {
        return Next::Error;
    }
    // Too late for its (micro)frame: nothing was sent, so try again.
    if int & (NAK | FRAME_OVERRUN) != 0 {
        return Next::Nak;
    }
    match part {
        Part::StartSplit if int & ACK != 0 => Next::CompleteSplit(0),
        Part::CompleteSplit(n) if int & NYET != 0 => {
            if n < MAX_COMPLETE_SPLITS {
                Next::CompleteSplit(n + 1)
            } else {
                Next::Error
            }
        }
        Part::CompleteSplit(_) if int & ACK != 0 => Next::Done,
        _ => Next::Error,
    }
```

What to notice:

- The first line has a trap in it. The bit `COMPLETE` after a *start*-split says only that the hub has accepted the form. Whoever reads it as "done" gets an empty report each time.
- Four errors end the attempt. `AHB_ERROR` is a failure on the bus inside the chip, over which the controller reaches the RAM. `TRANSACTION_ERROR` covers damaged or missing packets, and `BABBLE` a device that goes on talking when its time is over. `TOGGLE_ERROR` is a packet of the wrong colour ([chapter 15](15-usb.md)).
- `Part::CompleteSplit(n)` counts the attempts inside the state. With each NYET, `n + 1` moves into the next state.
- `match` arms can have a condition: `Part::StartSplit if int & ACK != 0`. The last arm, `_`, says that everything unexpected is an error.

### Hardware note: a question in disguise

**Looks like:** a keyboard's report is fetched with an interrupt transfer, as its descriptor says.

**Really is:** between the host and the hub, the driver [sends it as a control transfer](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/dwc2.rs#L204-L213). For regular transfers, the hub throws the answer away if it is not fetched within a few microframes of 125 µs. For control transfers it keeps the answer until somebody asks. A loop that also draws and encrypts cannot promise to be back within microseconds. The comment in the code names FreeBSD as the source of the idea.

**Without it:** key reports would get lost whenever the program was busy, and nobody could say why.

Two more rules keep this simple enough to trust. Only one split transaction is on its way at any time; `self.split` notes whose it is. And when a question of the current job has gone through a translator, the keyboards and mice get their turn before the next one.

On the board, every ordinary keyboard and mouse uses this path. In QEMU none does, because its hub is a slow one.

## When something fails

### Broken, or gone?

A device that does not answer may be broken. It may also lie on your desk, unplugged. At first sight both look the same. The right reactions are very different: a broken device should be tried again with patience, while a device that was replaced should be greeted at once.

So the driver asks the witness. When a device that was already in use fails, the driver asks the hub about the port before it counts the failure:

[`crates/vts-usb/src/host.rs`, lines 1155 to 1161](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1155-L1161)

```rust
        let (status, change) = self.status_reply(len)?;
        if status & port::CONNECTED != 0 && change & port::C_CONNECTION == 0 {
            self.fail(now, self.at, why, ctl);
        } else {
            self.clear_change(now, status, change, change & port::CHANGES, ctl);
        }
        Ok(())
```

If the port still has the device and nothing has changed, the device has failed. Otherwise it was unplugged, and the record of the port is cleared. (A failure while a device is being set up is counted at once. If the device was pulled out, the next look at the port clears the record.) The hub itself can be the one that was pulled out. Therefore a [failed hub is dealt with before the devices on it](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L914-L926).

### Patience with a limit

A failed device is removed, and its port is tried again after a pause. The pauses grow: 100 ms, 1 s, 10 s and 10 s. After the fifth failure the port is given up until the device is unplugged. A device that has worked for 30 seconds starts with a clean record. This growing pause is called a *back-off*.

```mermaid
stateDiagram-v2
  state "Empty" as E
  state "Setting up" as S
  state "Ready" as R
  state "Backing off" as B
  state "Given up" as G
  [*] --> E
  E --> S: plugged in
  S --> R: all questions answered
  S --> B: failure
  R --> B: failure
  B --> S: pause is over
  B --> G: fifth failure
  R --> E: pulled out
  B --> E: pulled out
  G --> E: pulled out
```

There is no field with these names in the code. The states follow from the [record of the port](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L268-L276): is there a child, how many failures, when may it be tried, has it been given up?

Two traps are worth knowing:

- **A port that has been given up keeps its power.** You might expect it to be switched off. But a hub does not notice that something is unplugged from a port without power, and the port would stay dead for ever.
- **The port of a failed device is disabled at once** if it is a port of a hub. The old device may still listen at its address, and the next device might get the same number.

### Clearing the counter

The translator in the hub has little space: the specification asks for at least two places for such transactions, and no more (11.17.4). If the driver gives up halfway, a finished answer may lie there for ever and block a place. So the driver [remembers what it left behind](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L349-L379) and tells the hub to clear it, before anything else happens (11.17.5). It does not do so for each error, because a repetition for the same endpoint uses the same place.

### When a device disappears

`remove` forgets a device and everything behind it. A hub may have hubs behind it, so this is a tree. The usual tool for a tree is a function that calls itself. Here it is a loop that goes over the list of devices, five times, once for each level that is allowed. That needs a fixed amount of stack, whatever is plugged in.

One line in it is about people: the keys that were held when the keyboard was pulled out [are released](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L837-L847). Otherwise a letter would repeat without end, and there would be no key to let go of. A mouse button that was held counts as let go, too.

## Devices that lie

A USB device is a small computer that somebody else has programmed. Some have mistakes, and some are built to attack. The crate treats every byte as foreign:

| What a device may do | What the driver does |
| --- | --- |
| send a descriptor with length 0, or one beyond the end | stops reading there |
| claim a packet size of 0 or 65 | refuses the device |
| announce 255 configurations and answer each one slowly | looks at four, and allows 5 s for everything |
| give a report descriptor in which no mouse can be found | reads the mouse in the boot protocol |
| be a hub with 255 ports | uses seven |
| form an endless chain of hubs | refuses more than five in a row |
| never answer | gives up after 1 s |

There are places for 8 devices, and 4 for keyboards and mice. All lists have a fixed size, so a device cannot use up the memory. A lint in the crate also [warns about every index without a check](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/lib.rs#L17-L21).

The tests replace the bus with a simulated one. One of the simulated devices answers at random. It passes [300 sessions in each run](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host/tests/liar.rs), and a well-behaved keyboard on the same hub has to keep working all the while. What cannot be excluded is a device that behaves perfectly and says that it is a keyboard. It can type, like any keyboard.

[Chapter 25](25-testing.md) explains how a simulated clock lets a minute pass in a moment.

## Why it is done this way

- **Why is each port asked every 100 ms, although hubs can report changes?** Hubs have an endpoint for that. It would need a channel for every hub, and the channels are few. Asking in turn needs only the channel for control transfers, and nobody notices a tenth of a second.
- **Why one job at a time?** Address 0 demands it for the first steps. For the rest, one conversation is far simpler to follow than several. The price is that a slow device holds up others, so its enumeration has a limit of 5 s.
- **Why addresses that follow from the place in a list?** Address = index + 1. There is no second table that could disagree with the first.
- **What is deliberately absent:** drivers for storage or sound, and any power saving. Of the report descriptors, only those of mice are read. The terminal needs keyboards, mice and one network chip.

## Common misreadings

**"A hub passes everything on, so the host need not know about it."** It has to know a great deal. It resets ports through the hub, asks it for changes, and gives it slow transactions to translate.

**"STALL means that the device has crashed."** It means "no" to this one request. On the board, the hub also answers STALL for a device that has been pulled out.

**"A state machine is needed because of the interrupts."** It is needed because nothing may wait. On a system with threads the same driver could be a plain sequence.

## In larger systems

A desktop system does the same enumeration, and then has to choose among many drivers, by class or by vendor and product. A driver that reads the full report descriptor of a keyboard can also use reports with more keys than the six of the boot protocol.

## Summary

- A new device answers at address 0. Therefore devices are set up one at a time.
- A long conversation without waiting is a state machine: do a step, note the next one, return.
- Rust's enums give each state its own data, and `match` makes sure that none is forgotten.
- Slice patterns and checked splits read foreign bytes without a single index.
- A fast hub translates for slow devices. The question is handed in and the answer fetched later.
- Before a failure of a working device is counted, the hub is asked whether the device is still there. Then come growing pauses, and an end.

## Try it

- Pull out a keyboard in QEMU while a key is held, plug it in again, and read the log: [lab 12](labs/12-keyboard-on-the-bus.md), step 4.
- Run the lying device with more sessions: [lab 12](labs/12-keyboard-on-the-bus.md), step 6.

1. Two new keyboards are plugged in at the same moment. Why does the driver not talk to both at address 0?
2. A device sends this configuration: a correct first block, then `00 00 00`. What does the driver do?
3. A keyboard that worked stops answering. Why does the driver ask the hub about the port before it counts a failure?
4. A device answers each request after 0.9 s. When does the driver lose patience?

<details>
<summary>Answers</summary>

1. Both would answer at once, and the signals would destroy each other. Only one port is reset at a time, and a device listens to address 0 only after its reset.
2. The iterator ends at the block of length 0. The first block has been read. If nothing useful was in it, the device gets the role `Unused` and is left alone.
3. A device that was pulled out has not failed. Counting it would punish the next device in the same socket with a pause.
4. No single request breaks the limit of 1 s, but the whole enumeration may take 5 s. The first answer after that, the sixth, is no longer accepted, and the device counts as failed.

</details>

Next: [a USB device that carries the network](16b-ethernet-over-usb.md).
