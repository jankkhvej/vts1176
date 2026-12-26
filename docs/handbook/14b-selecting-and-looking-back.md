# 14b. Selecting, copying, looking back

You want to see a line that has scrolled away, take a command out of it and use it again. The terminal has to show things of its own for that: older text, a marked piece, a question. But the screen belongs to the host, and the host does not stop. Without this part, everything that leaves the top row would be lost to the eye, and every long name would have to be typed again.

**You need:** [chapter 13](13-escape-sequences-and-grid.md) (cells, `Screen`, OSC) and [chapter 14](14-renderer.md) (damage and shadow). **Code:** [`crates/vts-core/src/layer.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layer.rs), [`crates/vts-term/src/view.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/view.rs), [`crates/vts-core/src/mouseselect.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouseselect.rs), [`crates/vts-term/src/alacritty.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/alacritty.rs), [`crates/vts-session/src/paste.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/paste.rs).

## The question

How can the terminal show something of its own over a screen that belongs to somebody else, while that somebody goes on writing? And how does a piece of text get from the screen back to the host without doing harm there?

## The idea

### A sheet of glass

Put a sheet of glass on a printed page and write on the glass. The page is unchanged. Whoever looks from above sees your note where you wrote, and the page everywhere else. Take the glass away, and nothing has to be repaired.

Such a sheet is called a *layer* here. It is asked last: the page gives its cells, and the layer replaces some of them on their way to the renderer. The *grid*, the table of cells that the host fills, never learns of it.

A naive program would write its notice into the grid and save the cells below. But the host goes on. It may scroll the text while the notice is there, and then the saved cells belong somewhere else. The program would "repair" the screen with old text in the wrong place.

### Three different means

Not everything that looks like a layer is one. The chapter has three means, and none of them changes a cell of the grid:

| What you see | Means |
| --- | --- |
| Mouse pointer, names of the keyboard layouts, the notice in the corner | A layer replaces cells. |
| Older text | The grid is read from another line on. |
| The selection | Two places are remembered, and the cells between them are read with their colours exchanged. |

### A worked example

A small screen has 6 rows. The host has written the numbers 1 to 20, one in each line, and the cursor waits below the last. So the screen shows 16 to 20 and an empty row, and 15 lines are in the history, the *scrollback*.

You press Shift+Page Up. The view goes up by one row less than the screen has, so 5, and shows 11 to 16. The number 5 is the *offset*. A row of the display shows this line of the grid:

    line = row - offset

Line 0 is the top of the host's screen, and lines above it are negative ([chapter 13](13-escape-sequences-and-grid.md#lines-and-columns-that-cannot-be-mixed-up)). The top row shows line 0 - 5 = -5, which holds "11".

Now the host writes two more lines. All the text moves up by two, and "11" is in line -7. The view stays at its text if the offset grows by the same two: 0 - 7 = -7. The notice in the corner changes from `5/15` to `7/17`, and nothing else on the display moves.

## A screen that wraps a screen

A layer is anything with these three abilities:

[`crates/vts-core/src/layer.rs`, lines 14 to 34](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layer.rs#L14-L34)

```rust
pub trait Layer {
    /// Change what is different in the cells of `row` from column `col` on.
    fn draw(&self, size: (u16, u16), col: u16, row: u16, cells: &mut [Cell]);

    /// Report the cells that the layer has changed since the last call.
    fn take_damage(&mut self, size: (u16, u16), mark: &mut dyn FnMut(Damage));

    /// Where the cursor is shown, if `below` is where the screen has it.
    fn cursor(&self, size: (u16, u16), below: Option<(u16, u16)>) -> Option<(u16, u16)>;

    /// The screen with the layer over it.
    fn over<'a>(&'a mut self, screen: &'a mut dyn Screen) -> Layered<'a>
    where
        Self: Sized,
    {
        Layered {
            layer: self,
            screen,
        }
    }
}
```

`draw` receives cells that the screen below has already filled in, and changes some of them. `take_damage` says which cells have to be looked at again because of the layer. `cursor` may move the cursor or hide it. `size` is passed each time, so no layer has to notice by itself that the screen has another size.

The method `over` has a body in the trait, so every layer gets it as a gift. It puts the two parts together into a `Layered`. And `Layered` is a `Screen` itself:

[`crates/vts-core/src/layer.rs`, lines 81 to 89](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layer.rs#L81-L89)

```rust
fn cells(&self, col: u16, row: u16, out: &mut [Cell]) {
    self.screen.cells(col, row, out);
    self.layer.draw(self.screen.size(), col, row, out);
}

fn take_damage(&mut self, mark: &mut dyn FnMut(Damage)) {
    self.screen.take_damage(mark);
    self.layer.take_damage(self.screen.size(), mark);
}
```

First the screen below, then the layer. The renderer gets a `Screen` as always and has no code for notices, pointers or names. And because the result is a screen, another layer can be put over it. The main loop does that three times:

[`crates/vts-kernel/src/mainloop.rs`, lines 842 to 848](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L842-L848)

```rust
let (pointer, bar) = self.input.overlays();
let mut viewed = self.view.over(&mut self.screen);
let mut pointed = pointer.over(match self.setup.screen() {
    Some(menu) => menu,
    None => &mut viewed,
});
let mut shown = bar.over(&mut pointed);
```

The diagram shows the pile from above, as the renderer meets it.

```mermaid
flowchart TB
    renderer["Renderer"] -->|"cells, take_damage, cursor"| bar["Layered:<br/>LayoutBar,<br/>the last row"]
    bar --> pointer["Layered:<br/>Pointer, one cell"]
    pointer --> which{"Is the setup<br/>menu open?"}
    which -->|no| view["Layered:<br/>View, the notice"]
    which -->|yes| menu["Screen of<br/>the menu"]
    view --> engine["Alacritty:<br/>grid, offset,<br/>selection"]
```

The names of the layouts are topmost, so they are readable over the menu, too. They are the subject of [chapter 17](17-keyboard.md), the pointer that of [chapter 17b](17b-mouse.md). The third user is `View`, the main character of this chapter. Its layer is the notice, a line of up to 80 cells at the right end of the first row, and in copy mode also the place of the cursor. The older text itself is not a layer: it comes from the grid. If the cursor is in the first row in copy mode or during a question, the notice moves to the last row.

### When a layer comes and goes

What must be drawn when a notice appears, grows or disappears? The places where it was, and those where it is:

[`crates/vts-term/src/view.rs`, lines 338 to 354](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/view.rs#L338-L354)

```rust
fn take_damage(&mut self, (cols, rows): (u16, u16), mark: &mut dyn FnMut(Damage)) {
    if !core::mem::take(&mut self.notice.changed) {
        return;
    }
    let len = u16::try_from(self.notice.len).unwrap_or(cols).min(cols);
    let now = (len > 0).then_some((len, self.notice.row(rows)));
    for (len, row) in [self.notice.drawn, now].into_iter().flatten() {
        if row < rows {
            mark(Damage::Span {
                row,
                left: cols.saturating_sub(len),
                right: cols - 1,
            });
        }
    }
    self.notice.drawn = now;
}
```

`self.notice.drawn` is what the renderer was told last time. `[drawn, now].into_iter().flatten()` walks through the two and skips a `None`. When the notice goes, `now` is `None` and only the old place is reported. The renderer reads these cells again, the layer does not replace them any more, and the page below appears. Nobody has saved it, and nobody has restored it. It was there all the time.

### Rust note: a pair of loans that is a screen

[`Layered`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layer.rs#L36-L40) has two fields: `layer: &'a mut dyn Layer` and `screen: &'a mut dyn Screen`.

**Looks like** an object that owns a screen and a layer, as a decorator would in other languages.

**Really is** two borrowed references, and nothing else. `dyn` means that each reference also points to a table of the functions of the real type ([chapter 4b](04b-rust-for-many-types.md#one-version-for-each-type-or-one-for-all)). So one `Layered` fits every pair, also a pair in which the screen is a `Layered`. The lifetime `'a` ties it to both loans: as long as `shown` is in use, nobody else can touch the engine. After the call of the renderer all three wrappers are gone. They are made anew for each picture, on the stack.

`where Self: Sized` on `over` has a technical reason. The method turns `&mut Self` into `&mut dyn Layer`, and for that the compiler must know the real type.

**Without it** the choice between the menu and the engine would need one copy of the renderer for each combination, or an enum with all of them.

**Also used in** `render_until`, which takes its screen as `&mut dyn Screen` for the same reason.

There is a trap in such a wrapper. `Screen` has default bodies for many methods: `is_updating` says `false`, `scrollback_lines` says 0. If `Layered` forgot to pass one of them on, everything would compile, and the default would answer in place of the engine. So `Layered` lists all 19 methods, although most have only one line.

## Looking back while the host goes on

The offset of the example is a field of the grid. When lines go into the history, this code runs:

[`crates/vts-alacritty/src/grid/mod.rs`, lines 324 to 326](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/grid/mod.rs#L324-L326)

```rust
if self.display_offset != 0 || self.held {
    self.display_offset = min(self.display_offset + positions, self.history_size());
}
```

The library kept a view that was scrolled back. The condition `self.held` was added by the project. Copy mode can begin at the very end of the text, where the offset is 0, and there the text must stay, too.

`min` is the limit of the promise. The history has 1,000 lines. When it is full, each new line pushes out the oldest. A view that is at the oldest line cannot go further, and its text begins to move. The same happens when memory runs short and the main loop drops a part of the history ([chapter 13](13-escape-sequences-and-grid.md)).

A change of the offset counts as damage everywhere. The renderer also gets its hint about scrolling ([chapter 14](14-renderer.md#scrolling-as-a-movement-of-the-window)), so going back by a few lines can be a movement of the window in place of a full redraw, if the page has room in that direction. While the view is held, new text from the host gives the hint 0: it moves the text below, but not the picture.

### Two modes and a question

`View` is always in one of these states. The diagram shows the usual ways between them.

```mermaid
stateDiagram-v2
    [*] --> Off
    Off --> Back: Shift+Page Up, wheel up
    Back --> Off: Escape, back at the bottom, any other key
    Off --> Copy: Ctrl+Shift+Space
    Back --> Copy: Ctrl+Shift+Space
    Copy --> Off: Enter, Escape, Ctrl+C
    Off --> Question: paste with line ends
    Question --> Off: any key
```

**Back** is for reading. Shift+Page Up, Shift+Page Down and the wheel move the view. Every other key that is for the host ends it *and* goes there. Escape only ends it. Whoever starts to type wants to be at the prompt, and the first letter must not be lost.

**Copy** is copy mode, for selecting without a mouse. It has a cursor of its own, and all keys belong to it, as the notice says: "Space selects, Enter copies, Esc leaves". The arrows, Page Up, Page Down, Home and End move the cursor, and Ctrl+Home and Ctrl+End go to the first line and to the end. At the edge of the display the text moves instead. No key goes to the host.

[`crates/vts-term/src/view.rs`, lines 217 to 229](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/view.rs#L217-L229)

```rust
b" " => {
    screen.select(Unit::Cells, self.place());
    self.selecting = true;
}
b"\r" => {
    let text = self.selecting.then(|| screen.selected_text()).flatten();
    self.close(screen);
    return text.map_or(Key::Taken, Key::Copied);
}
b"\x1b" | b"\x03" => {
    self.close(screen);
    return Key::Taken;
}
```

The patterns are the same bytes that a host would get: `\x1b` is Escape, `\x03` is Ctrl+C. `self.selecting.then(...)` gives `None` if Space was never pressed. Its closure returns an `Option` itself, so there is an `Option` in an `Option`, and `flatten` makes one of the two. An Enter without a selection leaves copy mode and copies nothing.

The function returns what became of the key. `Key::Host`, `Key::Taken`, `Key::Copied(text)` and `Key::Paste(text)` are the four answers, and the main loop acts on them.

Two more events end both modes. If a program such as `vim` starts or ends, the host changes between its two screens, and what was looked at is not there any more. [`follow`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/view.rs#L148-L154) checks this in each round of the main loop, after the parser. Opening the setup menu closes the view as well. A paste ends only the looking back: in copy mode the paste key and the middle button do nothing.

On the alternate screen, which has no history, Shift+Page Up goes to the program. Copy mode works there, too, within what is shown.

## From two places to a text

### Between two cells

[Chapter 17b](17b-mouse.md) explains how a mouse becomes a pointer; here it is enough that it gives a cell, the half of that cell, and the buttons that are down.

The half matters. A selection has its ends *between* cells, like a cursor in a word processor. In the line `one two`, the `t` is in column 4 and the last `o` in column 6. Press in the left half of the `t` and release in the right half of the `o`: you get `two`. Release in the left half of the `o`, and you get `tw`. Copy mode has no halves, so it always takes the cell under the cursor whole.

The [`Selector`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouseselect.rs#L46-L89) turns buttons into actions: `Start`, `To`, `Copy`, `Paste`. Pressing the left button counts clicks:

[`crates/vts-core/src/mouseselect.rs`, lines 63 to 78](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouseselect.rs#L63-L78)

```rust
let clicks = match self.last {
    Some((at, then, clicks))
        if at == place.at && now.saturating_sub(then) < MULTI_CLICK_US =>
    {
        clicks % 3 + 1
    }
    _ => 1,
};
self.last = Some((place.at, now, clicks));
self.to = Some(place);
let unit = match clicks {
    1 => Unit::Cells,
    2 => Unit::Words,
    _ => Unit::Lines,
};
act(Action::Start(unit, place));
```

The first arm has a condition behind `if`, a *guard*: same cell, and less than half a second since the last click. `clicks % 3 + 1` counts 1, 2, 3 and begins again at 1. One click begins a selection of cells, two of words, three of lines. Letting go copies, without a further key. A click without movement selects nothing, and the clipboard keeps what it had.

A *word* ends at a space, a quotation mark, a bracket, or one of a few other signs such as `:` and `|`. A path such as `/usr/bin/env` is one word. A double click on a bracket takes everything up to its partner, with brackets inside counted.

### Marked, but not changed

The engine remembers the two ends as places in the grid. When cells are read, those between the ends come out with text colour and background exchanged. For the damage it compares the selected part of each row with what it was at the last picture ([`take_damage`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/alacritty.rs#L539-L549)). Only rows in which it differs are reported.

If the text scrolls, the two ends get new line numbers and stay at their words, even beyond the top edge. But what if the host writes on a selected line? Then the marked text would no longer be the one you chose. So the selection disappears. Copying and marking use the same two places, so they cannot tell different stories.

There is a danger in fast dragging. A picture may take several rounds of the loop. If the selection changed in each round, the first rows would be new again before the last were drawn, and the picture would never be complete. [`Pending`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouseselect.rs#L101-L139) holds the newest place, and the notches of the wheel, until the picture is done. The project's brief gives the effect, [measured on the board](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L579): without the waiting one picture took 1.27 s, and with it 32 ms at most.

### Cells are not yet text

A row on the screen is not a line of text. Four differences must be undone:

| In the grid | In the text |
| --- | --- |
| A long line goes on in the next row. The last cell of the row has the flag `WRAPLINE`. | One line, without a break. |
| A row is filled up with blanks to the width of the screen, for example 128 cells. | Blanks after the last character are left out. |
| A wide character takes two cells. The second is a placeholder. | One character, also if only one half was selected. |
| A tab leaves its mark in one empty cell, with blanks up to the next stop. | One tab. |

This is the place where a line end is put in or left out:

[`crates/vts-alacritty/src/term/mod.rs`, lines 639 to 644](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/mod.rs#L639-L644)

```rust
if cols.end >= self.columns() - 1
    && (line_length.0 == 0
        || !self.grid[line][line_length - 1].flags.contains(Flags::WRAPLINE))
{
    text.push('\n');
}
```

`line_length` is the number of cells up to the last one that is not blank. The selection must reach the last column, and the row must not go on in the next one. Then there is a line end.

An example, with 5 columns. The host sends `abcdefgh`, and the screen shows `abcde` and `fgh`. A triple click on the second row copies `abcdefgh`: one line, as the host meant it.

[`selected_text`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/alacritty.rs#L211-L219) then removes a line end at the very end. That is on purpose. Pasted into a shell without the marks described below, a line end is an Enter. A command copied with a triple click would run at once, before you have looked at it.

## The clipboard

The clipboard is a `String` in the main loop: one text, in memory only. It outlives the session, but not a restart. Three sources fill it, and each replaces what was there: the mouse, copy mode and the host.

### OSC 52: the host copies

Suppose you copy a paragraph in an editor on the host. The editor knows the text, also the part that is not on the screen. The terminal has only the cells. So a program can hand the text over, with a command that [xterm's documentation](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h3-Operating-System-Commands) describes as OSC 52, "Manipulate Selection Data".

The text could contain any byte, also one that ends the command. Therefore it is sent as *base64*: three bytes, 24 bits, are cut into four groups of 6 bits, and each group becomes one of 64 harmless characters. Take the text `ls -l`. Its first three bytes are `6C 73 20`:

    01101100 01110011 00100000
    011011 000111 001100 100000
      27      7     12     32
       b      H      M      g

The remaining two bytes give `LWw`, and one `=` fills the group of four. The whole command has 16 bytes:

| Bytes | Characters | Role |
| --- | --- | --- |
| `1B 5D` | ESC `]` | an OSC begins |
| `35 32` | `52` | which one |
| `3B 63` | `;c` | for the clipboard |
| `3B 62 48 4D 67 4C 57 77 3D` | `;bHMgLWw=` | the text in base64 |
| `07` | BEL | the end; ESC and backslash would do, too |

`c` is the clipboard, and `p` and `s` are selections of the X Window System. The terminal has one buffer for all three, and takes a missing name as `c`. Other names, such as xterm's numbered buffers, are ignored.

### Whole or not at all

The parser keeps an OSC in 1,024 bytes and cuts off the rest. For a window title that is harmless. For a command it is not: `rm -r build/old` cut in the middle might be `rm -r build`. So this one command may be longer, on the heap:

[`crates/vts-vte/src/lib.rs`, lines 591 to 604](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/lib.rs#L591-L604)

```rust
fn osc_put_long(&mut self, byte: u8) {
    if !self.is_osc_long() || self.osc_too_long {
        return;
    }
    if self.osc_long.is_empty() {
        self.osc_long.extend_from_slice(&self.osc_raw);
    }
    if self.osc_long.len() < MAX_OSC_CLIPBOARD {
        self.osc_long.push(byte);
    } else {
        self.osc_too_long = true;
        self.osc_long = Vec::new();
    }
}
```

When the fixed buffer is full, its contents move into the `Vec` named `osc_long`. The limit is 87,400 bytes. The base64 of 64 KiB is 87,384 characters, and the other 16 leave room for what stands before it. One byte more, and the memory is given back, the flag `osc_too_long` is set, and the parser swallows the rest in silence. A text arrives whole or not at all.

Then [`clipboard_store`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/mod.rs#L1905-L1924) in the engine looks at the contents. The text must be correct base64, and what comes out must be UTF-8. If either is not so, the clipboard stays as it was. In this the terminal differs from xterm, whose documentation says that such data clear the selection. An empty text is correct, and it empties the clipboard.

### Why the host cannot read it

OSC 52 has a second half. With `?` in place of the text, `xterm` can answer with the contents of the selection. This terminal gives no answer. The setting is [`Osc52::OnlyCopy`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/alacritty.rs#L137-L139).

What is in the clipboard may come from another machine: you copied a line on host A, ended the session and logged in to host B. Host B has no right to it. Nor need it be a program that asks. A file with the right bytes in it, shown with `cat`, is enough.

## Pasting

Shift+Insert or the middle button brings the text to the host, if a shell is open. During the question for a password nothing is pasted.

To the host, pasted text looks like fast typing, and there lies the danger. A shell runs a line when an Enter comes. A text with three lines is three commands, and you may have wanted to read them first.

### Marks around the text

A program can ask the terminal to mark what is pasted. It switches on mode 2004, *bracketed paste*, with `ESC [ ? 2004 h`. From then on a paste comes [between two marks](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h2-Bracketed-Paste-Mode), `ESC [ 200 ~` and `ESC [ 201 ~`. The text "a, line end, b" arrives like this:

| Bytes | Meaning |
| --- | --- |
| `1B 5B 32 30 30 7E` | pasted text begins |
| `61 0D 62` | `a`, Enter, `b` |
| `1B 5B 32 30 31 7E` | pasted text ends |

The program now knows that the `0D` in the middle was not pressed by a person. A shell can put both lines into its input and wait for a real Enter.

### The question

What if the program has not asked for marks? If the text has a line end, the terminal asks its user:

[`crates/vts-term/src/view.rs`, lines 127 to 132](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/view.rs#L127-L132)

```rust
pub fn may_paste(&mut self, text: &str, screen: &mut Alacritty) -> bool {
    self.close(screen);
    let ask = text.contains(LINE_ENDS) && !screen.bracketed_paste();
    self.question = ask.then(|| (String::from(text), lines(text)));
    !ask
}
```

`ask.then(...)` makes a `Some` only if `ask` is true. So a new paste also clears an older question. The notice says: "Paste this? The host may run it. Y: yes, N: no. Lines: 3". Y pastes, N and Escape do not. Any other key ends the question and then does what it always does. So Ctrl+C is not held up by it.

A text without a line end is not asked about, however long it is: it presses no Enter, so a shell does not run it.

The view keeps a *copy* of the text. The host could otherwise change the clipboard with OSC 52 between the question and the Y, and you would agree to one text and send another.

### Security note: a text that breaks out

The marks have a weak point. What if the text itself contains the bytes of the end mark?

    x ESC [ 201 ~ rm -r work <line end>

Sent as it is, the program would see: the paste ends after `x`, and somebody types `rm -r work` and presses Enter. Therefore every character is looked at before it goes out:

[`crates/vts-session/src/paste.rs`, lines 33 to 43](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/paste.rs#L33-L43)

```rust
for c in text.chars() {
    match c {
        // One Enter for each end of a line, however it is written.
        '\n' if last == '\r' => {}
        '\r' | '\n' => clean.push(b'\r'),
        // The others could press keys or end the marks, the 8-bit ones, too.
        c if c.is_control() && c != '\t' => {}
        c => clean.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
    }
    last = c;
}
```

| In the clipboard | To the host | Reason |
| --- | --- | --- |
| LF, CR, or CR followed by LF | one `0D` | Each line end becomes one Enter, and the Enter key sends `0D`. |
| Tab | Tab | Tables and indented text may contain it. |
| all other control characters | nothing | They could press keys or end the marks. |
| everything else | the same, in UTF-8 | |

Without ESC, the attack arrives as `x[201~rm -r work` and an Enter, all of it inside the marks. `is_control` also covers the characters `U+0080` to `U+009F`. That is necessary, because `U+009B` is the old one-character form of `ESC [`.

This is what the terminal does *not* promise:

- The question shows the number of lines, not the text.
- With mode 2004 on, it does not ask at all. The program is responsible then.
- Characters that are not control characters pass, also invisible ones or letters that look like others. The last look at the line, before you press Enter, remains yours.

### A long text, piece by piece

The queue for typed keys has 1,024 bytes, and a paste can have 64 KiB and more. So it does not go through that queue. [`Paste::new`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/paste.rs#L22-L56) makes one block of bytes: what was typed before, the mark, the text, the mark. In each step of the session a piece of it goes out:

[`crates/vts-session/src/lib.rs`, lines 576 to 587](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L576-L587)

```rust
if self.state == State::Shell
    && let Some(paste) = &mut self.pasting
{
    match runner.send_data(paste.next()) {
        Ok(n) => {
            if paste.sent(n) {
                self.pasting = None;
            }
        }
        Err(e) => return self.fail(e),
    }
}
```

[`next`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/paste.rs#L58-L62) gives 4,096 bytes at most, because encrypting them cannot be interrupted. `send_data` says how many it took, perhaps none, if the host is slow. The rest waits for a later step, and the loop goes on: the keyboard is read, the picture is drawn. Keys typed meanwhile collect in `typed` and go out when `pasting` is `None` again, so the order is kept. A second paste is refused until the first is through.

One key must not wait behind 64 KiB of unwanted text: Ctrl+C. It takes the unsent part out of the block:

[`crates/vts-session/src/paste.rs`, lines 72 to 81](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/paste.rs#L72-L81)

```rust
pub(crate) fn stop(&mut self) {
    let mut from = self.sent.clamp(self.text.start, self.text.end);
    let is_inside =
        |at| at < self.text.end && self.bytes.get(at).is_some_and(|b| b & 0xc0 == 0x80);
    while is_inside(from) {
        from += 1;
    }
    self.bytes.drain(from..self.text.end);
    self.text.end = from;
}
```

`clamp` keeps the place of the cut inside the text, so the marks are never cut. The closure `is_inside` recognises the later bytes of a UTF-8 character, which all begin with the bits `10`. The cut moves on to the end of that character. The end mark still goes out. Without it the host would take everything that follows, even the Ctrl+C itself, for a part of the paste. What is already with the host cannot be called back.

## Why it is done this way

**Why do the two modes treat a stray key differently?** In copy mode the letters have no meaning, and one that slipped through to the host could do something. When looking back, typing means "I have read enough".

**What is absent.** There is no search in the history, no selection of a rectangle, and only one clipboard. The library can mark a rectangle, but no key and no button asks for it.

## Common misreadings

**"The selection is a layer."** It looks like one. But it has to follow its text and disappear with it, and only the engine sees that.

**"Bracketed paste makes pasting safe."** It tells the program what was pasted. What the program makes of that is its own affair.

**"The question proves that the terminal is asking."** A host can draw the same words. Your Y would then go to the host as a letter, and nothing would be pasted. Only the setup menu is certain to be the terminal's own ([chapter 23](23-session.md#the-honest-limit)).

## In larger systems

On a desktop, the clipboard is shared by all programs, so one can read what another has put there. That is its purpose, and a risk as well. Here the only other party is the host, which may write and not read.

## The rest

| Part | What it does |
| --- | --- |
| [`Notice`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/view.rs#L294-L324) in `view.rs` | The cells of the notice. On a narrow screen, copy mode shows only the position and leaves out the help. |
| [`stop`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouseselect.rs#L91-L98) in `mouseselect.rs` | The menu has opened while a button was held. What was begun is not copied. |
| [`forget_scroll`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/mouseselect.rs#L135-L138) in `mouseselect.rs` | You have typed: notches of the wheel that still wait must not move the view away again. |
| [`Session::paste`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L477-L493) | Not for the clipboard. The setup menu uses it to type a line for you, such as a public key. A text with any control character is refused. |
| [`crates/vts-alacritty/src/selection.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/selection.rs) | Which cells lie between two ends, for cells, words and lines. |
| [`crates/vts-alacritty/src/term/search.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/search.rs) | Finds the ends of words and lines, and the partner of a bracket. |

## Summary

- A layer replaces cells while they are read. The grid is never changed, so nothing has to be restored.
- `Layered` is a screen that wraps a screen, so layers can be piled up, and the renderer knows none of them.
- Looking back is one number, the offset. It grows with each new line, so the text stays where it is.
- A copied text is not a copy of the cells: wrapped rows are joined, and blanks, placeholders and the last line end are left out.
- The host can fill the clipboard, whole or not at all, and cannot read it.
- Pasted text loses its control characters, long text goes out in pieces, and the terminal asks before lines that could run.

## Try it

**1.** The screen has 6 rows, and you look back with an offset of 5. The host clears its screen's last row and writes a word there. What changes on the display?

<details>
<summary>Answer</summary>

Nothing. The display shows the lines -5 to 0. The last row of the host's screen is line 5.

</details>

**2.** You select a word with the mouse, and the host writes a letter elsewhere on the same line before you let go. What is in the clipboard?

<details>
<summary>Answer</summary>

What was there before. A write on a selected line removes the selection. Letting go finds no selected text and leaves the clipboard alone.

</details>

**3.** A paste of 10,000 bytes in marks is on its way, and the first 4,096 bytes have gone out. You press Ctrl+C. What does the host still receive?

<details>
<summary>Answer</summary>

If the cut falls into a character, the rest of that character. Then the end mark, and then `03`, the Ctrl+C.

</details>

Next: the terminal can show what the host says, and give a part of it back. For everything else it needs a keyboard, and [chapter 15](15-usb.md) begins with the bus on which it hangs.
