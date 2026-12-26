# 17. From a key report to bytes

The USB driver delivers 8 bytes that say which keys are down. The host at the other end of the network expects text and control codes. Between the two lie Shift, Caps Lock, four keyboard layouts, keys that repeat when you hold them, and keys that are meant for the terminal itself. If this part is wrong, the terminal is unusable, even if everything else works.

**You need:** [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) for enums, options and closures, [chapter 15](15-usb.md) for how the report arrives. **Code:** [`crates/vts-usb/src/hid.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid.rs), [`crates/vts-core/src/keyboard.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/keyboard.rs), [`crates/vts-core/src/layout.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layout.rs), [`crates/vts-kernel/src/input.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs).

## The question

A keyboard does not know what is printed on its keys, and it does not say that a key was pressed. How does this become `ą`, Ctrl+C or "cursor up"?

## The idea

### A photograph, not a story

A keyboard's *report* is a photograph of the keys. It shows what is down at this moment. If you want to know what happened, you have to compare two photographs.

The terminal asks each keyboard for the simplest format, the *boot protocol*. It was made for the start-up software of PCs, the BIOS, and its layout is fixed. The standard is called *HID*, for human interface devices ([HID 1.11](https://www.usb.org/sites/default/files/hid1_11.pdf), appendix B.1):

| Byte | Content |
| --- | --- |
| 0 | modifiers, one bit for each: left Ctrl, Shift, Alt, GUI, then the four on the right |
| 1 | reserved |
| 2 to 7 | the keys that are down, up to six, 0 for none |

(*GUI* is the key with the Windows or Command symbol.)

The numbers of the keys are *usages*. They come from a list for all input devices, the [HID Usage Tables](https://www.usb.org/sites/default/files/hut1_5.pdf) (chapter 10). A usage names a **position** and not a letter. Usage `04` is the key that has an A on a US keyboard. On a Ukrainian keyboard the same key is a `ф`, and the report still says `04`.

Here are five photographs, and the events that the driver derives from them. This is the output of the real code:

| Report | What the person did | Events |
| --- | --- | --- |
| `02 00 04 00 00 00 00 00` | pressed Shift and A | `e1` down, `04` down (with Shift) |
| `02 00 04 05 00 00 00 00` | pressed B as well | `05` down (with Shift) |
| `00 00 05 00 00 00 00 00` | let go of A and Shift | `04` up, `e1` up |
| `00 00 01 01 01 01 01 01` | pressed too many keys | none |
| `00 00 00 00 00 00 00 00` | let go of everything | `05` up |

In the fourth line the keyboard says "more keys than I can list". The six places then mean nothing. The driver keeps the keys that it knew before.

### Four stations

The way of a key has four stations. Each has one job and does not know the others.

```mermaid
flowchart TB
  r["Report<br/>8 bytes"] -->|"compare"| e["Key event:<br/>usage,<br/>down or up,<br/>modifiers"]
  e -->|"layout"| c["Character<br/>or special key"]
  c -->|"encode"| b["Bytes<br/>for the host"]
  t["Autorepeat"] -->|"the same event again"| c
```

## From photographs to events

This is the comparison, without the part that deals with "too many keys":

[`crates/vts-usb/src/hid.rs`, lines 50 to 70](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid.rs#L50-L70)

```rust
        let old = self.keys;
        for &key in old.iter().filter(|&&k| k >= FIRST_KEY) {
            if !keys.contains(&key) {
                emit(event(key, false, self.modifiers));
            }
        }
        for bit in 0..8 {
            let mask = 1 << bit;
            if (modifiers ^ self.modifiers) & mask != 0 {
                self.modifiers ^= mask;
                let pressed = modifiers & mask != 0;
                emit(event(usage::LEFT_CTRL + bit, pressed, self.modifiers));
            }
        }
        for &key in &keys {
            if key >= FIRST_KEY && !old.contains(&key) {
                emit(event(key, true, modifiers));
            }
        }
        self.keys = keys;
    }
```

What to notice:

- **The order is chosen.** First releases, then modifiers one by one, then presses. If Shift and A arrive in the same photograph, Shift comes first, and the letter is a capital. The keyboard itself gives no order: according to the standard (appendix C), the places in the list mean nothing.
- `modifiers ^ self.modifiers` has a 1 for each modifier that has changed. A press or release of a modifier becomes an event like any other, with the usages `e0` to `e7`.
- `emit` is a function that the caller passes in, `&mut impl FnMut(KeyEvent)`. The method does not return a list. A list of unknown length would need memory from the heap; calling `emit` for each event needs none.
- When a keyboard is pulled out, [`release_all`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/hid.rs#L72-L75) feeds the function a photograph without keys. Every key is released by the ordinary way.

An event is small, and its type is shared by the whole terminal:

[`crates/vts-core/src/lib.rs`, lines 222 to 229](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L222-L229)

```rust
pub struct KeyEvent {
    /// Which key.
    pub usage: u8,
    /// Pressed, not released.
    pub pressed: bool,
    /// The modifiers that are held.
    pub modifiers: Modifiers,
}
```

### An event must not get lost

Between USB and the main loop there is a queue for 128 events. What should happen when it is full? For most queues the answer is to drop something. Here that would be bad. If the event "A is up" is lost, the terminal believes that A is held, and repeats it for ever.

So the driver turns the question around. It asks a keyboard for a report only if there is room for everything that could come:

[`crates/vts-usb/src/host.rs`, lines 750 to 757](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L750-L757)

```rust
    /// Whether one more report can come in and nothing would be dropped: neither
    /// from the polls that are on their way, nor if all keyboards go away.
    fn room_for_report(&self) -> bool {
        let keyboards = self.inputs.iter().flatten().filter(|i| i.is_keyboard());
        let running = keyboards.clone().filter(|k| k.running).count();
        let may_come = keyboards.count() * RELEASE_EVENTS + (running + 1) * REPORT_EVENTS;
        self.keys.len + may_come <= KEY_QUEUE
    }
```

One report can cause at most 20 events: eight modifiers, six keys up, six keys down. A keyboard that is pulled out causes at most 14. The function adds the worst case for all keyboards. If there is no room, nobody asks, and the keyboard waits with its news. [A check while compiling](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L99) makes sure that the queue is large enough for the numbers above.

This is the same idea as with the Ethernet chip in [chapter 16b](16b-ethernet-over-usb.md): do not drop, but stop asking.

## Once in every frame

The main loop collects the events in its first phase. The heart of [`Input::keys`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs#L429-L504):

[`crates/vts-kernel/src/input.rs`, lines 455 to 491](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs#L455-L491)

```rust
            if !idle.key(&ev, now) {
                continue;
            }
            self.repeat.on_event(&ev, now);
            // ...
            // The encoder sees the setup key, too: Ctrl+Shift+F3 is not Ctrl+Shift.
            let bytes = self.encoder.encode(&ev, modes);
            if is_setup_key(&ev, self.setup_f3) {
                self.repeat.stop();
                pressed.setup = true;
                break;
            }
            // ...
            if !bytes.is_empty() {
                send(&bytes);
            }
        }
        if let Some(ev) = self.repeat.poll(now) {
            idle.active(now);
            let bytes = self.encoder.encode_repeat(&ev, modes);
            if repeats && !bytes.is_empty() {
                send(&bytes);
            }
        }
```

For each event, four questions are asked in this order. The last lines of the listing send what the autorepeat has due, if `repeats` allows it.

1. **Did this key only wake the screen?** After some time without a key, without the mouse and without output from the host, the screen goes dark. The key that wakes it is not sent. Think of Ctrl+C: Ctrl already wakes the screen, and the C would interrupt a program that you had not even seen. So [all presses are swallowed](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/idle.rs#L49-L64) until the waking key is up again. Releases always pass, so that the next station knows what is held.
2. **Does it start or end a repetition?** See below.
3. **Which bytes?** The encoder decides. An empty result means "nothing for the host".
4. **Is it a key for the terminal itself?** Print Screen, the setup key, opens the menu of the terminal. What you type after it stays in the queue and goes to the menu. Two more keys are caught here in the same way, in lines left out of the listing: Ctrl+Shift+Space for copying and Shift+Insert for pasting. Others, such as Shift+Page Up, go on as bytes, and a later station keeps them ([chapter 14b](14b-selecting-and-looking-back.md)).

There are at most 16 events for each frame. More wait for the next one.

## From an event to a character

### Layouts are tables

A key has up to four *levels*: alone, with Shift, with AltGr, and with both. *AltGr* is the right Alt key on layouts that need more characters. The data are tables. These are lines of the Polish one:

[`crates/vts-core/src/layout.rs`, lines 235 to 242](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layout.rs#L235-L242)

```rust
    (k(b'q'), ['q', 'Q', 'π', 'Ω']),
    (k(b'w'), ['w', 'W', 'œ', 'Œ']),
    (k(b'e'), ['e', 'E', 'ę', 'Ę']),
    (k(b'r'), ['r', 'R', '©', '®']),
    (k(b't'), ['t', 'T', 'ß', '™']),
    (k(b'i'), ['i', 'I', '→', '↔']),
    (k(b'o'), ['o', 'O', 'ó', 'Ó']),
    (k(b'a'), ['a', 'A', 'ą', 'Ą']),
```

Each row has a key and four characters, all as readable text. `k(b'e')` turns the letter of the US key into its usage while compiling. The Polish and the British table contain only what differs. Whatever is missing there is looked up in a common Latin table:

[`crates/vts-core/src/layout.rs`, lines 82 to 89](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layout.rs#L82-L89)

```rust
    fn row(self, key: u8) -> Option<[char; 4]> {
        match self {
            Layout::Us => None,
            Layout::Uk => find(UK, key).or_else(|| find(LATIN, key)),
            Layout::Polish => find(PL, key).or_else(|| find(LATIN, key)),
            Layout::Ukrainian => find(UA, key),
        }
    }
```

`find` gives an `Option`. `or_else` tries the second table only if the first has nothing. It takes a closure, so that the second search is not even started without need. The US layout uses the first two columns of the Latin table and has no AltGr: there, the right Alt key is an ordinary Alt.

Two special marks appear in the tables. `NONE` means "no such level", and AltGr is then ignored. `DEAD` is a *dead key*. On a typewriter it prints an accent and does not move on, so that the next letter goes under it. This version of the terminal does not combine characters, so [a dead key sends nothing](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layout.rs#L98-L104).

### What is a letter?

Caps Lock works like Shift, but only for letters. With Caps Lock on, `a` becomes `A`, but `1` stays `1`. How does the program know what a letter is, in Ukrainian too? It needs no list:

[`crates/vts-core/src/keyboard.rs`, lines 499 to 504](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/keyboard.rs#L499-L504)

```rust
        let is_letter = match (plain, shifted) {
            (Some(p), Some(s)) => p.is_lowercase() && p.to_uppercase().eq(core::iter::once(s)),
            _ => false,
        };
        let upper = m.shift() != (self.caps_lock && is_letter);
        if upper { shifted } else { plain }
```

A key has a letter if its shifted character is the upper case of its plain one. `ф` and `Ф` belong together, `1` and `!` do not. `to_uppercase()` returns an iterator and not a character, for one small letter can become two large ones: the German `ß` gives `SS`. The comparison with `once(s)` asks: exactly one, and this one?

`m.shift() != (...)` is an exclusive or for truth values. Shift together with Caps Lock gives a small letter again.

The light on the key is a separate matter. The keyboard does not switch it. The computer has to send it a report of one byte. The driver compares what each keyboard shows with [what it should show](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L1728-L1746), so a keyboard that is plugged in later gets the right light too.

## From a character to bytes

Most characters go out as UTF-8. The rest are conventions from the time of real terminals. The host's programs know them from the terminal type, here `xterm-256color`. They are described in the document [XTerm Control Sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html), under "PC-Style Function Keys".

The encoder is one `match`. Some of its arms:

[`crates/vts-core/src/keyboard.rs`, lines 448 to 475](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/keyboard.rs#L448-L475)

```rust
        match ev.usage {
            usage::CAPS_LOCK => self.caps_lock = !self.caps_lock,
            usage::ENTER | usage::KP_ENTER => {
                alt_prefixed(&mut out, m, b'\r');
                if modes.newline {
                    out.push_str(b"\n");
                }
            }
            usage::ESCAPE => alt_prefixed(&mut out, m, ESC),
            usage::BACKSPACE => alt_prefixed(&mut out, m, 0x7f),
            usage::TAB if m.shift() => out.push_str(b"\x1b[Z"),
            usage::TAB => alt_prefixed(&mut out, m, b'\t'),
            usage::UP => cursor_key(&mut out, m, modes, b'A'),
            usage::DOWN => cursor_key(&mut out, m, modes, b'B'),
            // ...
            usage::F1..=usage::F12 => function_key(&mut out, m, ev.usage - usage::F1 + 1),
            _ => {
                if let Some(ch) = self.character(ev.usage, m, altgr) {
                    printable(&mut out, m, ch, us_character(ev.usage, m));
                }
            }
```

The following bytes are the output of the real encoder:

| Keys | US | Polish | Ukrainian |
| --- | --- | --- | --- |
| A | `61` a | `61` a | `d1 84` ф |
| Shift+A | `41` A | `41` A | `d0 a4` Ф |
| right Alt+A | `1b 61` | `c4 85` ą | `d1 84` ф |
| left Alt+A | `1b 61` | `1b 61` | `1b 61` |
| Ctrl+C | `03` | `03` | `03` |
| cursor up | `1b 5b 41` | the same | the same |
| Ctrl + cursor up | `1b 5b 31 3b 35 41` | the same | the same |
| F5 | `1b 5b 31 35 7e` | the same | the same |

How to read them:

- **`1b` is Escape.** With Alt, an Escape goes in front of the character. `1b 5b` is Escape and `[`, the start of a control sequence ([chapter 13](13-escape-sequences-and-grid.md)). The terminal sends such sequences as well as receiving them.
- **Modifiers are a number.** In `ESC [ 1 ; 5 A` the 5 is 1 plus the sum of Shift (1), Alt (2) and Ctrl (4).
- **Ctrl clears bits.** C has the code 0x43, and `0x43 & 0x1f` is 3. Only the lowest five bits of the letter are left.
- **Ctrl+C works on a Ukrainian layout.** The key gives `с` there, a Cyrillic letter that has no control code. With Ctrl or Alt, [the character of the US layout is used](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/keyboard.rs#L524-L531) if the own one is not ASCII.
- **Two modes change the result.** A program on the host can ask for other codes for the cursor keys, and for another end of line. These wishes count only while a session is open. A password in a login prompt always ends with a plain carriage return.

`KeyBytes`, the result, is an array of 8 bytes with a length. The longest sequence has 7. Nothing is taken from the heap, so a key press can never fail for lack of memory.

## Keys that switch the layout

Four layouts are of little use if you cannot change between them. The default is GUI+Space. A short press goes to the layout that you used before, as Alt+Tab does with windows. If you keep GUI down, each further Space moves on through the list.

```mermaid
stateDiagram-v2
  state "Settled" as S
  state "Choosing" as C
  [*] --> S
  S --> C: Space while GUI is down
  C --> C: Space again, next in the list
  C --> S: GUI up, take the choice
  C --> S: another key, take it and type
  C --> S: Escape, keep the old one
```

The state is a single field, `choice: Option<usize>`. `None` is Settled, `Some(place)` is Choosing. The list is kept in the order of last use:

[`crates/vts-core/src/keyboard.rs`, lines 326 to 331](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/keyboard.rs#L326-L331)

```rust
    fn activate(&mut self, layout: usize) {
        self.active = layout;
        if let Some(at) = self.recent.iter().position(|&i| usize::from(i) == layout) {
            self.recent[..=at].rotate_right(1);
        }
    }
```

`rotate_right(1)` moves each element one place to the right and brings the last one to the front. Applied to the part up to the chosen layout, it moves this layout to place 0, and the others keep their order.

Alternatives are Ctrl+Shift, Alt+Shift and Caps Lock. Ctrl+Shift has a problem: it is also the beginning of Ctrl+Shift+C. So the encoder waits. It switches only when one of the two keys is **released** and no other key came in between.

Some details are there for people in a hurry. If you type a letter before you have let go of GUI, it already belongs to the new layout. And the Space that switched stays silent until it is up, even if GUI was released first. Otherwise its repetition would type spaces.

## Keys that you hold

You hold the space bar, and the cursor runs. The keyboard does not do that. In the standard (HID 1.11, appendix F.4), repetition is the task of the computer. This is all of it:

[`crates/vts-core/src/keyboard.rs`, lines 667 to 677](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/keyboard.rs#L667-L677)

```rust
    /// The next repeat, if one is due. Returns at most one event per call
    /// and drops repeats that were missed, so a slow caller never gets a
    /// burst.
    pub fn poll(&mut self, now_us: u64) -> Option<KeyEvent> {
        let held = self.held?;
        if now_us < self.next_us {
            return None;
        }
        self.next_us = now_us + REPEAT_INTERVAL_US;
        Some(held)
    }
```

Half a second after the press, the first repetition is due. After each one, the next is due 33.3 ms later. What to notice:

- **At most one for each call.** If the loop was late by 200 ms, there is no burst of six characters. What was missed stays missed.
- `let held = self.held?;` leaves the function if no key is held. The question mark works for `Option` too.
- The held event is *copied* out of `self.held`. It stays there for the next time.
- If you press Shift while a letter repeats, the repetitions become capitals. `on_event` carries the new modifiers over.

The comment at the constant speaks of 30 repetitions a second. That is the upper limit. The loop asks once for each frame of 16 ms. A pause of 33.3 ms is over only at the third frame, after 48 ms. So with frames of exactly 16 ms the result would be about 21 a second. This is a calculation from the code, and not a measurement on the board.

## To the session, or into a full buffer

The bytes of one frame are collected key by key and then given to whoever is listening: the setup menu, or the SSH session. In a session, each key first passes the view, which takes it while you look back or copy ([chapter 14b](14b-selecting-and-looking-back.md)). Afterwards the buffer is wiped, because it may have contained a password.

In an open session, up to 1,024 bytes wait until SSH can send them. As a rule the network phase of the same frame empties it. If the host accepts nothing for a while, it fills. This happens then:

[`crates/vts-session/src/lib.rs`, lines 453 to 465](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L453-L465)

```rust
            State::Shell => {
                // Ctrl+C is for a paste by mistake, too: the rest of it does not go out.
                if bytes == b"\x03"
                    && let Some(paste) = &mut self.pasting
                {
                    paste.stop();
                }
                if self.typed.len() + bytes.len() > TYPED {
                    self.dropped = self.dropped.wrapping_add(1);
                } else {
                    self.typed.extend_from_slice(bytes);
                }
            }
```

A key that does not fit is dropped *whole*. Half a control sequence would be worse than none. The dropped keys are counted, and the number goes to the serial log. Nobody else is told: the screen shows nothing. The first lines of the arm are about pasting: Ctrl+C also stops a paste that is still on its way.

Repetitions of a held key could fill this buffer by themselves. Then a new key would find no room, even Ctrl+C, and the host would receive all the repetitions before it. So the main loop asks the session first:

[`crates/vts-session/src/lib.rs`, lines 441 to 445](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L441-L445)

```rust
    /// Whether a repeat of a held key may go to [`typed`](Self::typed). Not while bytes wait
    /// there: repeats would fill the room for fresh keys, and run on the host before a Ctrl+C.
    pub fn takes_repeats(&self) -> bool {
        self.typed.is_empty()
    }
```

While typed bytes wait, a due repetition for the host is skipped. It is not saved for later. The main loop [makes the choice](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L652-L660): in the setup menu, a held key repeats as always, and while you look back or copy, repetitions are skipped as long as the last picture is not complete. What the network has already taken still reaches the host before a later Ctrl+C. The desktop program for development follows the same idea and sends [no repetitions as long as earlier bytes are waiting](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-desktop/src/main.rs#L280-L289).

## Where keys come from: the trait `Keyboard`

`vts-core` also defines what a source of keys is:

[`crates/vts-core/src/lib.rs`, lines 231 to 236](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L231-L236)

```rust
/// Input device: a source of key events.
pub trait Keyboard {
    /// Return the next pending key event, or `None` if there is none.
    /// Never waits.
    fn poll(&mut self) -> Option<KeyEvent>;
}
```

The desktop program [implements it](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-desktop/src/window.rs#L189) with the events of a Mac window. It translates the Mac's key codes into the same usages, so that the same encoder and the same layouts run in both programs. The kernel does not need the trait. It has only one source and calls `Host::key` directly.

## Why it is done this way

- **Why the boot protocol?** A full report format has to be described by the keyboard in a small language of its own, and the driver would have to interpret it. The boot format needs eight fixed bytes. The price is six keys at a time, and no media keys.
- **Why does the encoder know no hardware?** It takes an event and returns bytes. Every combination can be tested on any computer, without a keyboard.
- **Why tables in the program and not in a file?** They cannot be missing or damaged. The compiler checks their form.
- **What is deliberately absent:** combining characters with dead keys, and a state for Num Lock. The number block always types digits.

## Common misreadings

**"The keyboard sends letters."** It sends positions. The letter is made in the terminal, and the letter that you see comes back from the host.

**"If the report is the same as before, the key was pressed again."** No. It is still held. A second press needs a report without the key in between.

**"Ctrl+C is a signal."** It is one byte with the value 3. What it does is decided on the host.

## In larger systems

A desktop system reads complete report descriptors, loads layouts from files and has *input methods*, programs that build characters for Chinese or Japanese from many key presses. Applications there get events and characters. A terminal has to go one step further back in history and turn them into bytes.

## The rest of this area

| File | What it does |
| --- | --- |
| [`layoutbar.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layoutbar.rs) | Shows the name of a new layout at the right end of the last line for a second, or the list while you choose. It lies *over* the screen, as a [layer](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layer.rs) that replaces a few cells on their way to the renderer. The real cells stay untouched, so nothing has to be restored. |
| [`idle.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/idle.rs) | Decides when the screen goes dark and which key wakes it. |
| [`input.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs) | Ties USB, encoder, repetition, layout bar, mouse and network together for the main loop. |

## Summary

- A report is a photograph. Events come from the comparison of two.
- Usages name positions. A layout turns a position and the modifiers into a character.
- An event must not be lost, so a keyboard is asked only when there is room for the answer.
- Special keys become escape sequences, as `xterm` defined them.
- The terminal repeats held keys itself, at most one for each frame, and never makes up for lost ones.

## Try it

- Switch on the key log in QEMU, type, and watch usages and layouts: [lab 12](labs/12-keyboard-on-the-bus.md), steps 1 to 3.
- Change one line of a layout table and see which test notices: [lab 12](labs/12-keyboard-on-the-bus.md), step 5.

1. The last report was `00 00 04 05 ...`, the new one is `00 00 05 06 ...`. Which events follow, in which order?
2. Which bytes does Shift+F5 send? F5 is `ESC [ 15 ~`.
3. Why are releases let through while the screen is dark, although presses are swallowed?
4. On a Polish layout, what does AltGr+[ send, and why?

<details>
<summary>Answers</summary>

1. `04` up, then `06` down. `05` was down before and still is; that it has moved to another place means nothing.
2. `ESC [ 15 ; 2 ~`, or `1b 5b 31 35 3b 32 7e`. Shift alone gives 1 + 1 = 2.
3. The later stations must know which keys are up, for example modifiers and the key that switched the layout. A release sends nothing to the host, so letting it through does no harm.
4. Nothing. In the common Latin table this level is a dead key, and dead keys send nothing in this version.

</details>

Next: [the mouse](17b-mouse.md).
