# 17b. The mouse

You push the mouse a little and click, and a program on the other computer opens the file under the pointer. A mouse sends steps, the screen has cells, and the program reads bytes. This chapter follows one push and one click through all three. Without this part you could still type, but not point at anything.

**You need:** [chapter 16](16-usb-host-driver.md) for how a device is set up, [chapter 17](17-keyboard.md) for reports and for the way of bytes to the host, [chapter 13](13-escape-sequences-and-grid.md) for control sequences. **Code:** [`crates/vts-usb/src/hid/mouse.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs), [`crates/vts-usb/src/host.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs), [`crates/vts-core/src/mouse.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouse.rs), [`crates/vts-core/src/mousereport.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mousereport.rs), [`crates/vts-kernel/src/input.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs).

## The question

A mouse knows neither where it is nor what is on the screen. How does "a little to the right, and click" become "somebody clicked in column 5 of row 3"?

## The idea

### Steps, not places

A mouse says how far it has moved since its last report, and which buttons are down. It never says where it is. Think of a passenger with closed eyes who calls out "two to the right, one down". Somebody else has to keep the map. Here the terminal keeps it, as a position in pixels.

The buttons follow the rule of the keyboard. A report shows [what is down now](17-keyboard.md#a-photograph-not-a-story), and the events come from the comparison of two reports.

The way has five stations:

```mermaid
flowchart TB
  m["Report of the mouse<br/>a few bytes"] -->|"MouseReport::read"| e["Mouse event:<br/>buttons, steps,<br/>notches of the wheel"]
  e -->|"queue, once in a frame"| p["Pointer:<br/>pixels, then a cell"]
  p -->|"cell and buttons"| r["Reporter:<br/>whose is it?"]
  r -->|"the program's"| h["Bytes for the host"]
  r -->|"the terminal's"| s["Selecting, pasting,<br/>looking back"]
```

The mouse event is the common language of the first half:

[`crates/vts-core/src/mouse.rs`, lines 31 to 40](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouse.rs#L31-L40)

```rust
pub struct MouseEvent {
    /// The buttons that are down now, a bit for each.
    pub buttons: u8,
    /// Movement to the right, in the mouse's steps.
    pub dx: i16,
    /// Movement towards the user, which is down on the screen.
    pub dy: i16,
    /// Notches of the wheel, positive away from the user, which is up.
    pub wheel: i16,
}
```

An `i16` is a number with a sign, from −32,768 to 32,767. Down is positive, as on the screen.

### The simple format has no wheel

The keyboard uses the *boot protocol*, the fixed format for the start-up software of PCs. There is one for mice too ([HID 1.11](https://www.usb.org/sites/default/files/hid1_11.pdf), appendix B.2):

| Byte | Content |
| --- | --- |
| 0 | the buttons: bit 0 left, bit 1 right, bit 2 middle; the rest belongs to the device |
| 1 | steps to the right, −127 to 127 |
| 2 | steps down, −127 to 127 |
| 3 and more | whatever the device likes |

There is no wheel in it. A wheel may well be reported in byte 3, but nothing promises that. So the project reads the mouse's own description of its reports, the *report descriptor*. If a mouse is found in it, the mouse sends its own format. If not, the boot protocol remains: movement and three buttons.

## A description in small steps

### Items

A report descriptor is a list of small *items*. The first byte of an item, its prefix, says three things (HID 1.11, 6.2.2.2):

| Bits | Meaning |
| --- | --- |
| 0 and 1 | how many bytes of data follow: 0, 1, 2, or 4 (written as 3) |
| 2 and 3 | the type: 0 main, 1 global, 2 local |
| 4 to 7 | the tag: which item of this type |

Take `75 08`. The prefix is `0111 01 01`: tag 7, type global, one byte of data. It means "report size 8", so the fields that follow have 8 bits each.

The three types behave differently:

- A **global** item sets a value that stays until another item changes it, for example the size of a field.
- A **local** item describes only the next main item. The most important one is the *usage*, a number for what a value means. A usage consists of a *page*, a topic, and a number in it. X is number `30` on page 1, the "generic desktop"; the wheel is number `38`; button 1 is number 1 on page 9 ([HID Usage Tables](https://www.usb.org/sites/default/files/hut1_5.pdf), sections 4 and 12).
- A **main** item does something. *Input* takes the values that hold now, and appends fields to the report. After it, the local ones are forgotten and the global ones stay (section 5.4).

### A real one, byte by byte

These are the 50 bytes of [the first test](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L289-L295). They are the example of the standard (appendix E.10):

| Bytes | Item | Effect in the parser |
| --- | --- | --- |
| `05 01` | usage page 1, generic desktop | page = 1 |
| `09 02`, `a1 01` | usage "mouse", collection | the usage is forgotten at the collection |
| `09 01`, `a1 00` | usage "pointer", collection | the same |
| `05 09` | usage page 9, buttons | page = 9 |
| `19 01`, `29 03` | usage from 1 to 3 | three usages wait: buttons 1, 2 and 3 |
| `15 00`, `25 01` | values from 0 to 1 | not looked at |
| `95 03`, `75 01` | count 3, size 1 | three fields of 1 bit |
| `81 02` | **input**: data, variable, absolute | buttons are at bit 0, 3 bits; the report is 3 bits long |
| `95 01`, `75 05` | count 1, size 5 | one field of 5 bits |
| `81 01` | **input**: constant | padding; the report is 8 bits long |
| `05 01` | usage page 1 | page = 1 |
| `09 30`, `09 31` | usages X and Y | two usages wait |
| `15 81`, `25 7f` | values from −127 to 127 | not looked at |
| `75 08`, `95 02` | size 8, count 2 | two fields of 8 bits |
| `81 06` | **input**: data, variable, relative | X is at bit 8, Y at bit 16, 8 bits each |
| `c0`, `c0` | two ends of collections | nothing more |

A *collection* groups what belongs together. The parser does not need the groups, so a collection only makes it forget the waiting usages. Nobody wrote "Y begins at bit 16" anywhere. It follows from the lengths of everything before it. That is why the padding matters.

Now a report from the same test: `05 ff 03`.

- `05` is `0000 0101`. Buttons 1 and 3 are down, left and middle.
- `ff` is 255 as a plain number. Here it has a sign, and 8 ones in a row mean −1: one step to the left.
- `03` is three steps down.

### Fields that cross a byte

Many mice use 12 bits for each direction. The second descriptor of the tests, [`NUMBERED`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L297-L308), is of this kind. It describes two reports, one for media keys and one for a mouse, and gives them the numbers 1 and 2. Such a number is the first byte of each report. One report of this mouse is `02 ff fe 3f 12 ff`:

| Bits after the number | Bytes | Value |
| --- | --- | --- |
| 0 to 7 | `ff` | all 8 buttons; the terminal uses five of them |
| 8 to 19 | `fe`, and the low half of `3f` | X = `ffe`, which is −2 |
| 20 to 31 | the high half of `3f`, and `12` | Y = `123`, which is 291 |
| 32 to 39 | `ff` | wheel −1: one notch towards you |

The small end comes first here too, so the low half of the shared byte belongs to the earlier field. This is the code that takes a field out:

[`crates/vts-usb/src/hid/mouse.rs`, lines 35 to 49](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L35-L49)

```rust
    fn unsigned(self, report: &[u8]) -> u32 {
        let bit = |i: u32| {
            let byte = usize::try_from(i / 8).ok().and_then(|n| report.get(n));
            byte.is_some_and(|b| b >> (i % 8) & 1 != 0)
        };
        (0..self.bits.min(32))
            .filter(|&i| bit(self.at.saturating_add(i)))
            .fold(0, |value, i| value | 1 << i)
    }

    fn signed(self, report: &[u8]) -> i16 {
        let unused = 32 - self.bits.clamp(1, 32);
        let value = (self.unsigned(report) << unused).cast_signed() >> unused;
        i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
    }
```

What to notice:

- `bit` is a closure that looks at one bit. `get` gives `None` behind the end of the report, and `is_some_and` turns this into "no". So **a bit outside the report is 0**. No description can make this function read foreign memory or panic.
- `fold` puts the bits together: each bit that is set is added at its place.
- `signed` moves the field to the top of a 32-bit number, so that its highest bit becomes the sign. `cast_signed` reads the same bits as a number with a sign. Moving them back down then fills up with copies of the sign. `ffe` becomes `ffe0_0000`, and then `ffff_fffe`, which is −2.

### Protocol note: a table that is a program

**Looks like:** a table of fields, like the descriptors of [chapter 16](16-usb-host-driver.md#descriptors-a-visiting-card-in-bytes).

**Really is:** a small program without loops or conditions. Items change a state, and some of them do something with it. An item can even save the global state and restore it later (*push* and *pop*). So the meaning of two bytes depends on everything before them.

**Without it:** each maker would need a driver of its own, or all mice would have to send the same bytes, as the boot protocol wants it.

**Also used in:** every HID device, from keyboards to game controllers. In this project, only mice.

## The parser, and what it refuses

The parser goes through the items once. [`items`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L124-L149) cuts the bytes into items, with the same [`from_fn`](16-usb-host-driver.md#reading-the-visiting-card) as the list of descriptors. If an item is cut off at the end, the list ends there. [`Parser::item`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L180-L228) is a `match` with an arm for each kind of item that matters. All others are passed over.

At an input item, the first half of [`input`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L244-L260) makes the report longer, and the second half looks for the mouse:

[`crates/vts-usb/src/hid/mouse.rs`, lines 261 to 281](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L261-L281)

```rust
        let relative = flags & 4 != 0;
        let usages = self.usages.get(..self.used).unwrap_or_default();
        for (&usage, i) in usages.iter().zip(0..count) {
            let field = Field {
                at: start.saturating_add(size.saturating_mul(i)),
                bits: size,
            };
            let found = match usage {
                X if relative => &mut self.x,
                Y if relative => &mut self.y,
                WHEEL if relative => &mut self.wheel,
                // The first button; the others follow it.
                _ if usage == PAGE_BUTTON << 16 | 1 && size == 1 => {
                    let bits = (count - i).min(BUTTONS.into());
                    self.buttons.get_or_insert((id, Field { bits, ..field }));
                    continue;
                }
                _ => continue,
            };
            found.get_or_insert((id, field));
        }
```

`zip` pairs each waiting usage with the number of its field. The `match` chooses *where to write*: its value is a `&mut`, a reference to one of three fields of the parser. `X if relative` means "X, but only if the item says steps". A tablet reports X as a place, and that cannot move a pointer by steps. `get_or_insert` writes only if nothing is there yet, so the first X wins.

At the end, [`from_descriptor`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L74-L94) demands X and Y in the same report. A wheel or buttons in another report are ignored.

### A descriptor that lies

A descriptor may be damaged, or made to do damage. These are the limits:

| What the descriptor says | What the parser does |
| --- | --- |
| a field of 4,000,000,000 bits | reads 32 of them at most; the length of the report stops at the largest number (`saturating_mul`, `saturating_add`), so later fields lie outside, and their bits are 0 |
| 4,000,000,000 fields | looks only at fields that have a usage, 16 for one input item at most |
| usages from 1 to `ffff` | takes the first 16 |
| more than 8 numbers of reports | ignores the input items of the others |
| *push* without end | four places; the fifth is ignored, and so is a *pop* with nothing saved |
| 65,535 bytes long | the driver asks for the first 256 |

None of this is an error. The result is either a mouse or no mouse, and no loop depends on a number of the device. [A test](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid/mouse.rs#L398-L418) replaces each byte of both examples by each possible value. The parser must never panic, and a report full of zeros must never move the pointer. A wrong description that makes sense remains possible. The pointer then jumps, which a hostile mouse can do anyway.

## The question to the device

Which device is a mouse? The configuration descriptor says so: class HID, subclass "boot interface", protocol 2 ([`read_configuration`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1443-L1449)). The same descriptor contains the length of the report descriptor. With a mouse without problems, the conversation then goes like this:

```mermaid
sequenceDiagram
  participant H as Host driver
  participant M as Mouse
  H->>M: GET_DESCRIPTOR, report descriptor
  M-->>H: up to 256 bytes
  Note over H: parse it, a mouse is found
  H->>M: SET_PROTOCOL, 1 for its own reports
  M-->>H: accepted
  H->>M: SET_IDLE, 0 for only on a change
  M-->>H: accepted
  Note over H: the mouse is ready
  loop every 4 to 16 ms
    H->>M: anything new?
    M-->>H: a report, or NAK for nothing
  end
```

The step in the middle decides what the mouse will send:

[`crates/vts-usb/src/host.rs`, lines 1670 to 1680](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1670-L1680)

```rust
    fn mouse_descriptor(&mut self, now: u64, slot: usize, len: usize) {
        let descriptor = self.buffer.get(..len).unwrap_or(&self.buffer);
        let own = MouseReport::from_descriptor(descriptor);
        if let Some(Some(input)) = self.inputs.get_mut(slot)
            && let InputKind::Mouse { report, .. } = &mut input.kind
        {
            *report = own.unwrap_or(MouseReport::BOOT);
        }
        let protocol = own.map_or(BOOT_PROTOCOL, |_| REPORT_PROTOCOL);
        self.set_protocol(now, slot, protocol);
    }
```

`own` is an `Option`. `map_or` asks for the boot protocol if it is `None`, and for the *report protocol* if a mouse was found. So the format in the driver and the order to the device belong together. The standard wants the order in any case: a host should not assume in which state a device is (7.2.6). If the mouse refuses the order, the driver goes on all the same.

And when something fails:

- **The mouse states a length of 0:** it is [not asked at all](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1649-L1654), and the boot protocol is used.
- **It refuses** (a STALL): the driver [goes on with 0 bytes](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1017-L1031). In 0 bytes there is no mouse, so this ends in the boot protocol by the ordinary way.
- **The descriptor makes no sense:** the same.
- **It does not answer, or transfers fail:** the device has failed, and [chapter 16](16-usb-host-driver.md#when-something-fails) says what follows.

There are [four places](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L42) for keyboards and mice together. The receiver of a wireless set takes two. If only one is left, [the keyboard gets it](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1514-L1529).

## Movement adds up, clicks do not

A report has arrived. [`poll_inputs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1959-L1968) reads it with the format of this mouse. The event goes into a queue for the main loop, which has only 16 places. What if the main loop is late?

For the keyboard, the driver [stops asking](17-keyboard.md#an-event-must-not-get-lost). A mouse needs a different answer, because its events are of two kinds. Two movements can be added: 3 and 4 to the right are 7 to the right. A press and a release cannot.

[`crates/vts-usb/src/host.rs`, lines 1712 to 1725](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1712-L1725)

```rust
        let is_full = self.mouse.len == MOUSE_QUEUE;
        if let Some(last) = self.mouse.last_mut()
            // Too many clicks at once: the last state must be right.
            && (last.buttons == event.buttons || is_full)
        {
            *last = MouseEvent {
                buttons: event.buttons,
                dx: last.dx.saturating_add(event.dx),
                dy: last.dy.saturating_add(event.dy),
                wheel: last.wheel.saturating_add(event.wheel),
            };
        } else {
            self.mouse.push(event);
        }
```

As long as the buttons stay the same, new movement is added to the last event in the queue. Only a change of a button takes a new place. If all 16 places are taken, the last one takes the change as well. Clicks can then get lost, but the final state of the buttons is right, and no button hangs.

One consequence: a press and the movement right after it can become one event. The press is then told at the cell where this movement ended.

**Several mice** are one. Each keeps its own buttons, and [the event carries all of them together](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1701-L1711). If two mice hold the left button and one lets go, it is still down. All move the same pointer. If a mouse is pulled out with a button held, [an empty event](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L841-L847) releases it.

Once in each frame the main loop calls [`Input::mouse`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs#L506-L558), right after the keys. It takes up to 16 events. An event passes `idle` first: the mouse turns on a screen that has gone dark, and [the click that does it goes nowhere](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/idle.rs#L66-L71).

## From steps to cells

### How far is a step?

One pixel for each step was right for slow movements on the board, and too slow for fast ones (the project's brief). So the terminal has an *acceleration*: a fast hand gets more pixels for each step.

[`crates/vts-core/src/mouse.rs`, lines 103 to 106](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouse.rs#L103-L106)

```rust
        let square = |d: i16| u32::from(d.unsigned_abs()).pow(2);
        let way = (square(event.dx) + square(event.dy)).isqrt();
        let speed = u32::try_from(u64::from(way) * 256 * 1000 / time).unwrap_or(u32::MAX);
        (256 + speed.saturating_sub(SLOW) / 2).min(MAX_GAIN)
```

`time` is the time since the last movement, in microseconds. `way` is the length of the movement in any direction, by the theorem of Pythagoras. The result counts in 256ths of a pixel, since the kernel does this with whole numbers: 256 means one pixel for a step.

In words: up to one step in a millisecond, a step is one pixel. Each further step in a millisecond adds half a pixel. Four pixels are the end. For frames of 16 ms:

| Steps in 16 ms | Steps in 1 ms | Pixels for a step | Pixels | Cells, 8 pixels wide |
| --- | --- | --- | --- | --- |
| 7 | 0.44 | 1 | 7 | about 1 |
| 16 | 1 | 1 | 16 | 2 |
| 32 | 2 | 1.5 | 48 | 6 |
| 48 | 3 | 2 | 96 | 12 |
| 80 | 5 | 3 | 240 | 30 |
| 140 | 8.75 | 4 | 560 | 70 |

[The tests](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouse.rs#L270-L284) check these numbers. The speed counts, and not the size of an event: in a long frame more steps add up.

[Three rules](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouse.rs#L94-L102) keep the time honest. After a pause of 50 ms a new movement begins, and counts as 16 ms long. Two events closer than 8 ms count as 8 ms apart. Two events of the same instant share one speed.

### What is left of a pixel

17 steps in 16 ms give 264 256ths for a step, and 17 × 264 = 4,488. That is 17 pixels and 136 256ths. The rest is kept, so that small errors do not add up:

[`crates/vts-core/src/mouse.rs`, lines 83 to 87](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouse.rs#L83-L87)

```rust
        let go = |at: &mut u32, rest: &mut u8, steps: i16, max: u32| {
            let way = i32::from(steps) * gain.cast_signed() + i32::from(*rest);
            [*rest, ..] = way.to_le_bytes();
            *at = at.saturating_add_signed(way >> 8).min(max);
        };
```

`way >> 8` divides by 256. `[*rest, ..] = way.to_le_bytes()` takes the number apart into its four bytes and stores the lowest one: that is the rest. In the next frame the same movement gives 4,488 + 136 = 4,624, which is 18 pixels and 16 256ths. `saturating_add_signed` stops at 0, and `min` at the last pixel, so the pointer stays on the screen.

The cell is a division: a pointer at x = 36 with cells 8 pixels wide is in column 4.

### One cell in inverse video

The pointer is [one cell with its two colours exchanged](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouse.rs#L134-L143), as text consoles show it. The renderer draws only cells, so it needs no new ability.

The pointer is a *layer*. A layer lies over the screen: it changes some cells on their way to the renderer and says which ones have to be drawn again, while the real cells stay untouched. [Selecting, copying, looking back](14b-selecting-and-looking-back.md) explains the trait `Layer`.

If the pointer moves within one cell, nothing is drawn. If it enters another, [two cells are](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouse.rs#L145-L160): the old one and the new one. On the cell of the cursor, only the pointer is shown, for two exchanges of the colours would cancel each other.

Any movement or click shows the pointer. [A key press hides it](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs#L459-L463), since it would lie over the text that you are typing. It is also hidden when the last mouse is gone.

## What the host learns

### Asked, and in which language

The host hears nothing of the mouse unless a program asks. It does so with control sequences in its output, *private modes* that are switched on with `ESC [ ? number h` and off with `l` ([XTerm Control Sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html), "Mouse Tracking"). Two choices are independent of each other. The first is what to report:

| Mode | Reported |
| --- | --- |
| 1000 | presses, releases, the wheel |
| 1002 | movement from cell to cell as well, while a button is held |
| 1003 | all movement from cell to cell |

The second is how the numbers are written:

| Mode | Form of a report | Limit |
| --- | --- | --- |
| none | `ESC [ M`, then a byte for each number, with 32 added | column and row 223 |
| 1005 | the same, with a UTF-8 character for each number | 2,015 |
| 1006 | `ESC [ <`, decimal numbers with `;` between them, `M` or `m` at the end | none that matters |

The oldest form has two weaknesses. A byte ends at 255, and 255 − 32 is 223. And a release is always the button number 3, "none": the program is not told which one was released. Mode 1006 repairs both.

### A click in bytes

The left button goes down in the fifth column of the third row. Inside the terminal this is the cell (4, 2), because it counts from 0; the host counts from 1.

| What happened | With 1006 | In bytes | Oldest form |
| --- | --- | --- | --- |
| left button down | `ESC [ < 0 ; 5 ; 3 M` | `1b 5b 3c 30 3b 35 3b 33 4d` | `1b 5b 4d 20 25 23` |
| left button up | `ESC [ < 0 ; 5 ; 3 m` | `1b 5b 3c 30 3b 35 3b 33 6d` | `1b 5b 4d 23 25 23` |
| wheel, one notch away from you | `ESC [ < 64 ; 5 ; 3 M` | `1b 5b 3c 36 34 3b 35 3b 33 4d` | `1b 5b 4d 60 25 23` |

The spaces in the second column are only for the eye. The first number is a sum:

| Part | Value |
| --- | --- |
| button | 0 left, 1 middle, 2 right, 128 back, 129 forward |
| no button, only movement | 3 |
| wheel | 64 away from you, 65 towards you |
| held keys | Shift 4, Alt 8, Ctrl 16 |
| movement | 32 |

So `ESC [ < 34 ; 7 ; 2 M` says: movement (32) with the right button (2) held, in column 7 of row 2. A wheel has no release, and two notches are two reports.

[`encode`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mousereport.rs#L239-L266) writes these bytes into an array of 20. The longest report has exactly 20.

### Whose button is it?

You may want to select text while a program uses the mouse. The rule of `xterm` is that **with Shift held the mouse belongs to the terminal**. The same holds while the setup menu is open, or while you look back at older text.

This rule alone has a trap. You press the button, the program is told, then you press Shift, and then you let go. If Shift decided about the release too, the program would believe for ever that the button is held. So the decision is made once, at the press, and holds until the release:

```mermaid
stateDiagram-v2
  state "Button is up" as U
  state "Held, the program's" as P
  state "Held, the terminal's" as T
  [*] --> U
  U --> P: press, wanted and told
  P --> U: release, told as well
  P --> T: the program switches the mouse off
  U --> T: any other press
  T --> U: release, not told
```

Two bytes are enough for this: `down`, the buttons at the last event, and `told`, those whose press the host was told.

[`crates/vts-core/src/mousereport.rs`, lines 180 to 187](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mousereport.rs#L180-L187)

```rust
        for (bit, code) in BUTTONS {
            if self.told & bit != 0 && event.buttons & bit == 0 {
                report(code, true, 0);
                self.told &= !bit;
            } else if pressed & bit != 0 && !ours && report(code, false, LONGEST) {
                self.told |= bit;
            }
        }
```

The first branch does not ask for `ours`. A release follows its press, whatever has happened in between. [`ours()`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mousereport.rs#L202-L205) gives the rest, `down & !told`: the buttons for [selecting and pasting](14b-selecting-and-looking-back.md).

[Movement comes first](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mousereport.rs#L162-L179) within an event, with the buttons as they were. It is reported only when the cell has changed. With 1003, movement without a button is code 35, "none" and "movement". While the terminal has a button, the program hears no movement.

### Rust note: take it out, put it back

[`crates/vts-kernel/src/input.rs`, lines 543 to 545](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs#L543-L545)

```rust
                let mut reporter = self.reporter;
                let wheel = reporter.event(&ev, around, &mut |bytes| self.send_to_host(bytes));
                self.reporter = reporter;
```

**Looks like:** a copy that is made for nothing.

**Really is:** an answer to the borrow checker. The reporter calls the closure for each report, and the closure calls a method of `self`. For that it must borrow all of `self`, and the reporter is a part of `self`. Through the closure, the same reporter could be reached a second time while it changes. So the reporter steps outside while it works. It is `Copy` and has 6 bytes.

**Without it:** `self.reporter.event(...)` with the same closure does not compile. The message is "cannot borrow `self.reporter` as mutable because previous closure requires unique access" (error E0501).

**Also used in:** the session copies text for the same kind of reason ([chapter 23](23-session.md#rust-note-copied-because-it-is-borrowed)).

The compiler does not notice if somebody forgets the last line. Each event would then begin with the buttons of the start.

### The wheel, in three ways

| Situation | A notch of the wheel is |
| --- | --- |
| the program asked for the mouse | a report, 64 or 65 |
| it did not, but it fills the screen (`less`, `man`) | three cursor keys, up or down |
| neither, or Shift is held | the terminal's: look back at older text, if there is any |

The programs in the second row know nothing of mice. They use the [alternate screen](13-escape-sequences-and-grid.md), which has no older text to look back at. The behaviour has a mode of its own, [1007](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/alacritty.rs#L457), which is on from the start and which a program can switch off. The keys are `ESC [ A` and `ESC [ B`, or `ESC O A` and `ESC O B` if the program has asked for that form of [the cursor keys](17-keyboard.md#from-a-character-to-bytes).

### When the connection is slow

The bytes for the host wait in the same buffer of 1,024 as the keys. If the mouse filled it, Ctrl+C would find no room. So [256 bytes are only for keys](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L53-L57), and the reporter sees at most the other 768 as its `room`:

| Report | Needs | If there is less |
| --- | --- | --- |
| movement | 512 bytes free | not sent; the next event with room tells the cell where the pointer is then |
| press, notch of the wheel, cursor key for it | 20 bytes free | not sent and not made up for |
| release of a press that was told | nothing | always handed over, and it may use the room for keys |

Movement is given up first because it is the most frequent and the least valuable. A press that found no room was never told, so its release is not told either. The button then counts as the terminal's, as if Shift had been held.

Two more limits: one event sends at most [8 notches](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mousereport.rs#L69-L77), and more are dropped. If all 1,024 bytes are taken, even a release is lost, and the session counts it with [the dropped keys](17-keyboard.md#to-the-session-or-into-a-full-buffer).

## Why it is done this way

- **Why not guess the wheel in byte 3?** It works with some mice. Others put a report number first or use 12 bits, and a wrong guess makes the pointer run away.
- **Why a pointer of one cell?** Programs in a terminal know only cells.
- **What is deliberately absent:** mice without a boot interface, tablets, wheels that turn sideways, a setting for the acceleration, and the mouse modes 9, 1001, 1015 and 1016. The document of `xterm` itself advises against 1015, and says that 1001 needs a program that plays along, or the terminal hangs.

## Common misreadings

**"The mouse sends its position."** It sends steps. The position exists only in the terminal, and two mice share it.

**"Button 2 is the middle one."** That depends on whom you ask. For USB, button 2 is the right one and button 3 the middle one. In a report to the host, code 1 is the middle and code 2 the right one. [A small table](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mousereport.rs#L52-L60) translates.

**"If a program uses the mouse, I can no longer select text."** You can, with Shift held from before the press.

## In larger systems

A desktop system reads the descriptors of all HID devices, with places as well as steps, and with many more usages. Some wheels report parts of a notch, for which the usage tables have a "resolution multiplier" (section 4.3.1). The pointer there is usually a picture that the graphics hardware lays over the image.

## The rest of this area

| File | What it does |
| --- | --- |
| [`mouseselect.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouseselect.rs) | Turns the buttons that are the terminal's into actions: begin a selection, extend it, copy, paste. [Chapter 14b](14b-selecting-and-looking-back.md) explains it. |
| [`alacritty.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/alacritty.rs#L438-L460) | `mouse_modes` translates what the terminal engine has noted about the modes into `MouseModes`. Tracking counts only while a session is open. |

## Summary

- A mouse reports steps and the buttons that are down. The terminal keeps the position.
- The boot protocol has no wheel, so the report descriptor is read. It is a small language with a state. If it is missing or strange, the boot protocol is used.
- No number from a descriptor is trusted: fields outside the report read as 0, and every list has a limit.
- Movement adds up in the queue, clicks keep their places, and the last state of the buttons is always right.
- A program gets reports only if it asks. A button belongs to whoever got its press, until the release.
- On a slow connection, movement is given up first and releases last.

## Try it

[Lab 12](labs/12-keyboard-on-the-bus.md) puts a keyboard on the simulated bus and pulls it out again. It does not cover the mouse; for that, the tests at the end of [`mousereport.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mousereport.rs) show each report as text, with `^` for Escape. Read [`movement`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mousereport.rs#L344-L361) and predict each line before you look at it.

1. A mouse with the first descriptor of this chapter sends `01 80 00`. What has happened?
2. In a descriptor, the padding `95 01 75 05 81 01` is missing after three buttons. At which bit does the parser find X?
3. You turn the wheel two notches towards you while holding Ctrl, over the first cell. The program uses modes 1000 and 1006. What does the host get?
4. You press the left button with Shift held, let go of Shift, and then let go of the button. What does the program hear?

<details>
<summary>Answers</summary>

1. The left button is down, and the mouse has moved 128 steps to the left: `80` is the smallest number with a sign in 8 bits.
2. At bit 3. The mouse will still send X at bit 8 if only its description is wrong. The bits 3 to 10 then give nonsense.
3. Twice `ESC [ < 81 ; 1 ; 1 M`. 65 is the wheel towards you, and Ctrl adds 16.
4. Nothing. The press was the terminal's, so the release is too. With mode 1003 it does not even hear of movement in between.

</details>

Next: [the SD card and its files](18-sd-and-fat.md), chapter 18.
