# 13. Escape sequences and the grid

A host sends a terminal one stream of bytes. Letters, colours and cursor movements all travel in it. This chapter follows that stream until it has become a table of characters with colours. No pixel is drawn here. If this part is wrong, `vim` leaves rubbish on the screen, and a hostile file could stop the machine.

**You need:** [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) (`match`, slices, traits, `Option`) and [chapter 10](10-heap.md) (the heap). **Code:** [`crates/vts-vte/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/lib.rs), [`crates/vts-vte/src/ansi.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/ansi.rs), [`crates/vts-alacritty/src/term/mod.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/mod.rs), [`crates/vts-term/src/alacritty.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/alacritty.rs).

## The question

Six bytes arrive: `1B 5B 33 31 6D 41`. How does a red letter A come of them, and what happens if the network delivers only the first three?

## The idea

### One stream, two kinds of content

Most bytes are text. The byte `1B`, called *escape* or ESC, announces that a command follows. Such a command is an *escape sequence*. The six bytes, written as characters:

| Byte | Character | Role |
| --- | --- | --- |
| `1B` | ESC | a command begins |
| `5B` | `[` | it is of the kind *CSI*, "control sequence introducer" |
| `33` | `3` | first digit of a number |
| `31` | `1` | second digit: the number is 31 |
| `6D` | `m` | the *final byte*: which command it is |
| `41` | `A` | text again |

The final byte `m` means "change the look of the text that follows", a command called *SGR*, "select graphic rendition". The number 31 stands for red. The standard [ECMA-48](https://ecma-international.org/publications-and-standards/standards/ecma-48/) defines it in section 8.3.117. The sequence draws nothing: it is like taking a red pen into the hand.

### A table of cells

The terminal keeps a *grid*: a table with one *cell* for each place on the screen, 128 columns and 48 rows on the project's panel. A cell holds a character and how it is to look. A *cursor* marks where the next character goes. Commands change this table, the cursor or the pen.

The diagram shows the stations of this chapter.

```mermaid
flowchart TB
    host["Bytes from the host"] --> parser["Parser: where does a command begin and end?"]
    parser --> meaning["Processor: what does it mean?"]
    meaning --> term["Term: change grid, cursor, pen"]
    term --> damage["Damage: which cells changed?"]
    damage --> renderer["Renderer (chapter 14)"]
    term --> answers["Answers to the host"]
```

## Finding the commands

### A machine with fourteen states

A first attempt could wait until a whole command is in memory and then compare it with a list. But a packet may end anywhere, even inside a number. The program would have to keep the beginning and start over each time.

The parser remembers something smaller instead: *what it is in the middle of*. That is a *state machine*. It is always in one of a few states. Each byte is looked at once, and the pair of state and byte decides what to do and which state comes next. The states follow a well-known [description](https://vt100.net/emu/dec_ansi_parser) by Paul Williams of the terminals made by the company DEC. The diagram shows the most important ones.

```mermaid
stateDiagram-v2
    [*] --> Ground
    Ground --> Escape: ESC
    Escape --> CsiEntry: left bracket
    Escape --> OscString: right bracket
    Escape --> Ground: a letter
    CsiEntry --> CsiParam: digit
    CsiEntry --> Ground: final byte, run it
    CsiParam --> CsiParam: digit or semicolon
    CsiParam --> Ground: final byte, run it
    CsiParam --> CsiIgnore: malformed
    CsiIgnore --> Ground: final byte, forget it
    OscString --> Ground: BEL, or ESC and backslash
```

*OSC*, "operating system command", carries text such as a window title, a colour definition or text for the clipboard. The other states serve forms with extra characters, and commands that this terminal reads and ignores.

In the code a state is a `match` over the byte. This is the state directly after `ESC [`:

[`crates/vts-vte/src/lib.rs`, lines 205 to 231](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/lib.rs#L205-L231)

```rust
fn advance_csi_entry<P: Perform>(&mut self, performer: &mut P, byte: u8) {
    match byte {
        0x00..=0x17 | 0x19 | 0x1C..=0x1F => performer.execute(byte),
        0x20..=0x2F => {
            self.action_collect(byte);
            self.state = State::CsiIntermediate
        },
        0x30..=0x39 => {
            self.action_paramnext(byte);
            self.state = State::CsiParam
        },
            // ...
            self.state = State::CsiParam
        },
        0x40..=0x7E => self.action_csi_dispatch(performer, byte),
        _ => self.anywhere(performer, byte),
    }
}
```

`0x40..=0x7E` is a range pattern: every byte from `40` to `7E`, both included. The compiler checks that the `match` covers all 256 values. Here is our example, byte by byte:

| Byte | State before | Action | State after |
| --- | --- | --- | --- |
| `1B` | `Ground` | forget old numbers | `Escape` |
| `5B` | `Escape` | none | `CsiEntry` |
| `33` | `CsiEntry` | number = 0 * 10 + 3 | `CsiParam` |
| `31` | `CsiParam` | number = 3 * 10 + 1 | `CsiParam` |
| `6D` | `CsiParam` | hand over (31, `m`) | `Ground` |
| `41` | `Ground` | print `A` | `Ground` |

Now cut the stream after the third byte. The parser is in `CsiParam` with the number 3, and that is all it remembers. The next bytes may come a second later, and the result is the same.

### Numbers without an end

What if a host sends `ESC [ 99999999999 m`? The number is collected in a `u16`, which ends at 65,535:

[`crates/vts-vte/src/lib.rs`, lines 526 to 534](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/lib.rs#L526-L534)

```rust
fn action_paramnext(&mut self, byte: u8) {
    if self.params.is_full() {
        self.ignoring = true;
    } else {
        // Continue collecting bytes into param.
        self.param = self.param.saturating_mul(10);
        self.param = self.param.saturating_add((byte - b'0') as u16);
    }
}
```

`saturating_mul` and `saturating_add` stop at the largest value. An ordinary `*` would panic here, as the kernel is built with overflow checks, and one line of text could halt the terminal. All other sizes are limited too: 32 numbers for a command, 2 extra characters, 1,024 bytes for an OSC. A command with more numbers or extra characters than that is not carried out at all, and an OSC is cut.

There is one exception. OSC 52 carries text for the clipboard, encoded in *base64*, which writes 3 bytes as 4 characters. Only such a sequence may grow past 1,024 bytes: the parser then collects it on the heap, up to [`MAX_OSC_CLIPBOARD`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/lib.rs#L55-L57), 87,400 bytes, enough for 64 KiB of text. A longer one is dropped whole, because a text that is cut is worse than none. The memory is given back as soon as the sequence ends. What happens to the text afterwards is the subject of [chapter 14b](14b-selecting-and-looking-back.md).

### Text, the fast way

Most bytes are ordinary text, and a state machine that touches each of them is slow. In the state `Ground` the parser takes a short cut:

[`crates/vts-vte/src/lib.rs`, lines 665 to 677](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/lib.rs#L665-L677)

```rust
let num_bytes = bytes.len();
let plain_chars = memchr::memchr(0x1B, bytes).unwrap_or(num_bytes);

// If the next character is ESC, just process it and short-circuit.
if plain_chars == 0 {
    self.state = State::Escape;
    self.reset_params();
    return 1;
}

match str::from_utf8(&bytes[..plain_chars]) {
    Ok(parsed) => {
        Self::ground_dispatch(performer, parsed);
```

`memchr` is a library function that searches for one byte, several bytes at a time. Everything before the next ESC is text in one piece. `str::from_utf8` checks the piece once, and then the characters are printed in a tight loop.

The check is necessary because the text is in *UTF-8*, where a character has 1 to 4 bytes. The Polish `ż` is `C5 BC`. If a packet ends after `C5`, the parser puts that byte aside (`partial_utf8`) and joins it with the first byte of the next packet. Broken bytes become the replacement sign `U+FFFD`, with one exception: a single byte from `80` to `9F` that belongs to no character is taken as a control code of the old 8-bit kind.

One line in this function is `unsafe`:

[`crates/vts-vte/src/lib.rs`, lines 692 to 695](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/lib.rs#L692-L695)

```rust
let valid_bytes = err.valid_up_to();
// SAFETY: `from_utf8` has found the bytes up to `valid_up_to` to be valid.
let parsed = unsafe { str::from_utf8_unchecked(&bytes[..valid_bytes]) };
Self::ground_dispatch(performer, parsed);
```

In Rust, a `&str` is *always* valid UTF-8, and the library relies on it. `from_utf8_unchecked` makes a `&str` without looking. The promise is "these bytes are valid", and the line before keeps it: `valid_up_to()` is the result of a check that has already been done. The safe boundary is this function, as nobody outside can bring in another length.

The parser has one more kind of `unsafe`, in [`osc_dispatch`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/lib.rs#L638-L655). It needs an array of up to 16 slices and does not want to fill it first. `MaybeUninit<T>` is a place for a `T` that may not have a value yet. Reading such a place too early would be undefined behaviour, and not some old bytes. So the type hides the value, and the author promises that the first `osc_num_params` places have been written. The loop directly above keeps that promise.

## From commands to meaning

The parser knows that a command has the final byte `m` and the number 31. It does not know what that means. It calls a method of a trait named `Perform`, with names such as `print` and `csi_dispatch`. The next layer, `Processor`, implements that trait and translates: `csi_dispatch` with the letter `A` becomes `move_up`. These clear names form a second trait, `Handler`, and the terminal implements that one.

Both layers are generic, so the compiler makes one version with direct calls for the types in use ([chapter 4b](04b-rust-for-many-types.md)). The layers add no search for the right method while the program runs.

### Rust note: the specification as patterns

This function translates the numbers of the command `m`:

[`crates/vts-vte/src/ansi.rs`, lines 1911 to 1937](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/ansi.rs#L1911-L1937)

```rust
while let Some(param) = params.next() {
    let attr = match param {
        [0] => Some(Attr::Reset),
        [1] => Some(Attr::Bold),
        // ...
        [4, 3] => Some(Attr::Undercurl),
        [4, 4] => Some(Attr::DottedUnderline),
        [4, 5] => Some(Attr::DashedUnderline),
        [4, ..] => Some(Attr::Underline),
        [5] => Some(Attr::BlinkSlow),
        // ...
        [31] => Some(Attr::Foreground(Color::Named(NamedColor::Red))),
```

**Looks like** a table from the manual.

**Really is** one, and it is executed. `param` is a slice, because a number may have parts after a colon: `4:3` means "underline, curly" and arrives as `[4, 3]`. A *slice pattern* compares length and content at once. `[4, 2]` matches exactly two numbers, 4 and 2. `[4, ..]` matches a 4 followed by anything, or by nothing. The arms are tried in order, so the general case comes last.

**Without it** you would write `if param.len() == 2 && param[0] == 4 && param[1] == 2` for each line. Forget one length check, and the index is out of range: a panic, caused by a host.

**Also used in** the choice of the command itself, `match (action, intermediates)`, with arms such as `('A', [])` and `('m', [])`.

The result is `Attr::Foreground(Color::Named(Red))`: still a name and not a colour value.

## Writing into the grid

### The pen

The terminal's type is `Term`. Its cursor holds a position and a complete cell, the `template`. For `ESC [ 31 m` only `template.fg` changes. No cell on the screen does. When the A arrives, the pen is copied into the grid. (The middle of the function, about wide characters, is left out.)

[`crates/vts-alacritty/src/term/mod.rs`, lines 1143 to 1179](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/mod.rs#L1143-L1179)

```rust
fn write_at_cursor(&mut self, c: char) {
    let c = self.grid.cursor.charsets[self.active_charset].map(c);
    let fg = self.grid.cursor.template.fg;
    let bg = self.grid.cursor.template.bg;
    let flags = self.grid.cursor.template.flags;
    let extra = self.grid.cursor.template.extra.clone();

    let mut cursor_cell = self.grid.cursor_cell();
    // ...
    cursor_cell.c = c;
    cursor_cell.fg = fg;
    cursor_cell.bg = bg;
    cursor_cell.flags = flags;
    cursor_cell.extra = extra;
}
```

### The last column

After a character the cursor moves one column to the right. What about the last column? If it went to the next line at once, a text that fills the last line exactly would scroll the screen for nothing. So the cursor stays, and a flag is set:

[`crates/vts-alacritty/src/term/mod.rs`, lines 1309 to 1313](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/mod.rs#L1309-L1313)

```rust
if self.grid.cursor.point.column + 1 < columns {
    self.grid.cursor.point.column += 1;
} else {
    self.grid.cursor.input_needs_wrap = true;
}
```

Only the *next* character looks at `input_needs_wrap` and changes the line first. This is known as the *pending wrap*.

### Who owns what

The diagram shows the types and what each contains.

```mermaid
classDiagram
    class Term {
        grid
        inactive_grid
        mode
        colors
        damage
    }
    class Grid {
        cursor
        raw
    }
    class Cursor {
        point
        template
        input_needs_wrap
    }
    class Storage {
        inner
        zero
    }
    class Row {
        inner
        occ
    }
    class Cell {
        c
        fg
        bg
        flags
        extra
    }
    Term *-- "2" Grid
    Grid *-- "2" Cursor
    Grid *-- Storage
    Storage *-- "many" Row
    Row *-- "many" Cell
    Cursor *-- Cell : template
```

`Term` has two grids. An editor such as `vim` switches to the second, the *alternate screen*, with `ESC [ ? 1049 h`, and back when it ends. `mem::swap` exchanges the two fields, and the shell's text is there again. The second grid has no history.

### Lines and columns that cannot be mixed up

A position has two numbers, and they are often exchanged by mistake. Here they are separate types:

[`crates/vts-alacritty/src/index.rs`, lines 134 to 137](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/index.rs#L134-L137)

```rust
/// Newtype to avoid passing values incorrectly.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Default, Ord, PartialOrd)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Line(pub i32);
```

These are two newtypes ([chapter 4](04-rust-to-read.md#a-name-around-one-value)). For the compiler, `Line(3)` and `Column(3)` have nothing in common, and `grid[column]` in the place of `grid[line]` does not compile. `Line` is signed: 0 is the top of the screen, and -1 is the newest line that has scrolled away.

### Scrolling without moving

When the text goes up by one line, 47 rows with 128 cells each have to be somewhere else. The program does not copy them. It keeps the rows in a *ring*. Suppose a screen of 3 lines and a history of 2, which makes 5 slots. The field `zero` is the number of the slot with the bottom line, and the lines above it follow in the next slots, round and round:

| Slot | `zero` = 0 | after scrolling, `zero` = 4 |
| --- | --- | --- |
| 0 | line 2 (bottom) | line 1 |
| 1 | line 1 | line 0 (top) |
| 2 | line 0 (top) | line -1 (history) |
| 3 | line -1 (history) | line -2 (oldest) |
| 4 | line -2 (oldest) | line 2 (bottom), emptied |

No text has moved. One number has changed, and the oldest line was cleared to become the new bottom line. All else is arithmetic at each access:

[`crates/vts-alacritty/src/grid/storage.rs`, lines 261 to 269](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/grid/storage.rs#L261-L269)

```rust
debug_assert!(positive < self.len);

let zeroed = self.zero + positive;

// Use if/else instead of remainder here to improve performance.
//
// Requires `zeroed` to be smaller than `self.inner.len() * 2`,
// but both `self.zero` and `requested` are always smaller than `self.inner.len()`.
if zeroed >= self.inner.len() { zeroed - self.inner.len() } else { zeroed }
```

If a program keeps a status line at the bottom, that line must not move along. After the turn it is exchanged with the row that took its place. Only two small headers are swapped, as each `Row` points to its cells on the heap.

### Rust note: an index with a side effect

**Looks like** reading or writing an element: `row[column].c = 'A'`.

**Really is** a call of a function that a type can define itself, through the traits `Index` and `IndexMut`:

[`crates/vts-alacritty/src/grid/row.rs`, lines 190 to 196](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/grid/row.rs#L190-L196)

```rust
impl<T> IndexMut<Column> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Column) -> &mut T {
        self.occ = max(self.occ, *index + 1);
        &mut self.inner[index.0]
    }
}
```

`*index` is the number inside the `Column`: the type implements the trait `Deref`, which decides what `*` gives. Whoever asks for a changeable cell also moves the mark `occ` ("occupied"). Cells from `occ` on have not been touched since the row was last cleared. So clearing a row with a prompt of 10 characters clears 10 cells and not 128, unless the background colour is a new one.

**Without it** each function that writes would have to keep the mark up to date itself, and one of them would forget it.

**Also used in** `Grid`, which can be indexed with a `Line` or with a whole position.

### Rust note: rare extras behind one pointer

Some cells need more: a combining accent, a coloured underline, a link. Most do not. The field for it is `extra: Option<Arc<CellExtra>>`.

**Looks like** two wrappers around some data.

**Really is** one pointer, which is null in most cells. An `Arc` is a pointer to shared data on the heap with a counter of its owners. It is never null, so the compiler can use the null value for `None`, and in practice the `Option` costs no extra byte. A test of the project fails if a cell grows beyond 24 bytes on a 64-bit computer.

When the pen with a link is copied into 40 cells, all 40 share one `CellExtra`. What if one of them then gets an accent? The answer is in `push_zerowidth`:

[`crates/vts-alacritty/src/term/cell.rs`, lines 179 to 185](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/cell.rs#L179-L185)

```rust
pub fn push_zerowidth(&mut self, character: char) {
    if self.zerowidth().is_some_and(|z| z.len() >= MAX_ZEROWIDTH) {
        return;
    }
    let extra = self.extra.get_or_insert(Default::default());
    Arc::make_mut(extra).zerowidth.push(character);
}
```

If there are other owners, `Arc::make_mut` makes a copy first, for this cell alone. That is *copy on write*. The limit of five accents is there because a host could otherwise add accents to one cell until the memory is full.

**Without it** each cell would carry room for things that it hardly ever has, or the code would have to count the owners by hand.

**Also used in** programs with threads, for which `Arc` is made. It comes from the original library. Our program has one thread.

### Wide characters

A Chinese character takes two cells: the first has the flag `WIDE_CHAR`, the second is a placeholder. A letter written over one half must also clear the other, which is the part left out above.

## Which cells changed?

To draw all 6,144 cells after each letter would be a waste. The terminal therefore notes the *damage*: for each line, the first and the last column that may have changed.

[`crates/vts-alacritty/src/term/mod.rs`, lines 172 to 186](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/mod.rs#L172-L186)

```rust
#[inline]
pub fn undamaged(line: usize, num_cols: usize) -> Self {
    Self { line, left: num_cols, right: 0 }
}
// ...
#[inline]
pub fn expand(&mut self, left: usize, right: usize) {
    self.left = cmp::min(self.left, left);
    self.right = cmp::max(self.right, right);
}
```

In `undamaged`, `left` is one past the last column, `right` is 0. That is an impossible span, on purpose. The first call of `expand` with the column 7 gives min(128, 7) = 7 and max(0, 7) = 7. "Nothing yet" needs no special case.

Printing an ordinary letter does not record any damage at all. When the renderer asks, `damage` compares where the cursor was last time and where it is now, and marks both ends. Text on one line lies between them. The price is a rule: every function that moves the cursor in another way must first mark where it is. In two cases the original library did not report what had changed, and the project closed these gaps. One forgotten mark is one stale letter on the glass.

Damage may report too much, and never too little. [Chapter 14](14-renderer.md) has a second filter that makes up for the excess.

## The border: the `Screen` trait

The rest of the terminal does not know the types above. It sees the trait [`Screen`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/screen.rs#L17-L117). These are its main methods:

| Method | Meaning |
| --- | --- |
| `feed`, `feed_to_update_end` | here are bytes from the host |
| `size`, `cursor`, `cursor_style` | what is there to draw? |
| `cells(col, row, out)` | fill `out` with finished cells |
| `bracketed_paste`, `mouse_modes` | what has the program on the host asked for? |
| `take_damage(mark)` | tell `mark` what changed, then forget it |
| `take_reply(buf)` | answers for the host |

`take_damage` does not return a list, which would need the heap. It calls a closure for each span, the pattern of [chapter 12b](12b-fonts.md).

The type `Alacritty` implements the trait, and `cells` is where names become colours. Our `Named(Red)` is the colour number 1. Unless the host has redefined it, the theme of the terminal decides: `cd0000`. The order of the steps matters: bold text in one of the first eight colours takes the bright variant, dim takes two thirds, inverse exchanges text and background, and hidden text keeps only its background. The cell that comes out is another type, `vts_core::Cell`. It has 12 bytes and holds final colours. A cell inside a selection comes out in inverse.

Because names are resolved this late, a host can redefine red and all red text on the screen changes with it. A full reset (`ESC c`) and a soft reset (`ESC [ ! p`) give the 256 numbered colours their values from the theme back.

The type `Alacritty` also offers what the trait leaves out, for the main loop: selecting text, moving through the history, the text that a host has put into the clipboard, and the window title. A host sets the title with OSC 0 or 2, and it cannot ask for it: the answer would be typed into the program that runs there.

## Answers

Some sequences are questions. After `ESC [ 6 n` the host expects the position of the cursor. If it is in the first row and the fifth column, the answer is `ESC [ 1 ; 5 R`, counted from 1.

`Term` knows nothing of the network. It calls a listener, and that puts the answer into a queue:

[`crates/vts-term/src/alacritty.rs`, lines 56 to 61](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/alacritty.rs#L56-L61)

```rust
struct Listener(Rc<RefCell<Shared>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let mut s = self.0.borrow_mut();
        match event {
```

The queue holds 4,096 bytes. An answer that does not fit is dropped whole, as half of one would look to the host like typed letters.

### Rust note: two owners and a late check

**Looks like** a heap of punctuation: `Rc<RefCell<Shared>>`.

**Really is** two tools for one problem. `Term` owns the listener, and the adapter `Alacritty` must read what the listener wrote. So the data need two owners. `Rc` provides them: a pointer with a counter, and the data live until the last owner is gone. But data with two owners cannot be changed, and the listener gets only `&self`. `RefCell` moves the borrow check from the compiler to the running program: `borrow_mut()` gives access and notes it, and a second one at the same moment is a panic.

**Without it** the queue would have to be a global variable.

**Also used in** no other type of this area, and that is a good sign. A `RefCell` is a promise that you check by thinking: here, no code calls back into the listener while it holds the borrow. `Rc` refuses to be sent to another thread, so the counter needs no protection.

## Input that costs too much

`ESC [ J` clears the screen from the cursor to the end, with three bytes. Text of 1,024 bytes can contain more than 300 of them. The main loop of [chapter 11](11-main-loop.md) reads the clock only between two pieces of text, so such a piece could take far longer than planned. The parser therefore stops early after a command that may be a lot of work:

[`crates/vts-vte/src/ansi.rs`, lines 1604 to 1611](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/ansi.rs#L1604-L1611)

```rust
// Added for VTS1176: for `advance_to_sync`. These can change the whole screen, and the
// last two copy a title.
self.terminated |= match (action, intermediates) {
    ('J' | 'L' | 'M' | 'S' | 'T', []) => true,
    ('h' | 'l', [b'?']) => params.iter().any(|p| matches!(p[0], 3 | 47 | 1047 | 1049)),
    ('t', []) => params.iter().next().is_some_and(|p| matches!(p[0], 22 | 23)),
    _ => false,
};
```

The caller learns how many bytes were used, looks at the clock, and continues or not. Also, the command that repeats a character stops after one screenful.

The grid keeps 1,000 lines of history, which the user can [look back through](14b-selecting-and-looking-back.md). A plain line of 128 cells takes about 2.6 KB (["Memory pressure"](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L126) in the project's brief), one full of accents much more. So the main loop looks at the use of the heap after each piece of text. Above three quarters, [`crates/vts-core/src/memory.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/memory.rs) drops the older half of the history.

## Trying it without a board

The program `vts-desktop` runs the same parser, grid and renderer on a Mac, in a window with a shell or from a script. This script prints a red A, an ordinary B and a bold, underlined C:

```text
run /usr/bin/printf \033[31mA\033[0mB\033[1;4mC\033[0m
wait 300
snap red
```

Saved as `red.vts`, it runs with

```text
cargo run -p vts-desktop -- --script red.vts --out out --cols 20 --rows 4 --font 8x16
```

and leaves the picture `out/red.png` and the text file `out/red.txt`, with `ABC` and `-- cursor 3,0`. [Chapter 14](14-renderer.md) shows what else a `snap` checks.

The harshest test is [`crates/vts-term/tests/random_input.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/tests/random_input.rs). It invents sessions out of text, broken commands and absurd numbers, and feeds each whole and in random pieces. Both screens must be equal in the end.

## Why it is done this way

**Why a library, and why a copy of it?** Terminals have decades of special cases, and Alacritty, a widely used terminal, has solved them. The project keeps modified copies of its parser and grid that need only `core` and `alloc`. Threads, processes and the search with regular expressions are gone.

**What did the project change besides?** It bounded what a host can make the terminal do, closed the gaps in the damage, and corrected some commands. Each place is marked "for VTS1176" in the code, and [`DEPENDENCIES.md`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/DEPENDENCIES.md) has the origin.

**What is absent.** The engine never waits, never reads the clock and never draws.

## Common misreadings

**"The parser needs a complete sequence."** It needs one byte at a time.

**"`ESC [ 31 m` changes the colour on the screen."** It changes the pen. Text that is already there stays as it is.

**"Two types named `Cell` are a mistake."** One says what the host meant, the other says what is to be seen.

## In larger systems

On a desktop, Alacritty runs the parser in a thread of its own and protects the grid with a lock. Here one loop calls the parser and the renderer in turn, so there is no lock to wait for.

## The rest of the area

| Module | What it does |
| --- | --- |
| [`crates/vts-vte/src/params.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-vte/src/params.rs) | The numbers of a command and their parts, in fixed arrays. |
| [`crates/vts-alacritty/src/grid/resize.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/grid/resize.rs) | A new screen size: long lines are broken anew. |
| [`crates/vts-alacritty/src/term/color.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/color.rs) | The 269 colours that a host can redefine. |
| [`crates/vts-alacritty/src/event.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/event.rs) | What `Term` can tell its listener: answers, bell, title, text for the clipboard. |
| [`crates/vts-alacritty/src/selection.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/selection.rs), [`crates/vts-alacritty/src/term/search.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/term/search.rs) | What a selection covers, and where a word or a wrapped line begins and ends ([chapter 14b](14b-selecting-and-looking-back.md)). |
| [`crates/vts-alacritty/src/vi_mode.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-alacritty/src/vi_mode.rs) | Moving with the keys of the editor `vi`. It came with the library, and the terminal does not use it. |
| [`crates/vts-term/src/view.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/view.rs) | Looking back through the history and selecting with the keyboard ([chapter 14b](14b-selecting-and-looking-back.md)). |
| [`crates/vts-term/src/reply.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/reply.rs) | The queue of answers. |
| [`crates/vts-core/src/sample.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/sample.rs) | Text for the demo and for measurements, made without a host. |
| [`crates/vts-core/src/selftest.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/selftest.rs) | The list of parts that the terminal shows after it is switched on. |
| [`crates/vts-kernel/src/engine.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/engine.rs) | A check at start-up: memory for each line and speed of the parser on the board. |
| [`crates/vts-desktop/src/main.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-desktop/src/main.rs) and its neighbours | The program for the Mac: window, script, pictures, and the *PTY*, through which a program believes that it talks to a terminal. |

## Summary

- The parser is a state machine: one byte at a time, fixed memory, and input may be cut anywhere.
- Commands change the pen, the cursor or the table of cells. They never draw.
- Scrolling changes one number in a ring of rows.
- Damage records which cells may have changed: sometimes too many, never too few.
- Everything a host can ask for has a limit, in memory and in time.

## Try it

- Escape sequences in the program for the Mac, `vts-desktop`: [lab 11](labs/11-escape-sequences.md), steps 1 to 3.

**1.** The screen has 128 columns, and the host sends exactly 128 letters to an empty line. Where is the cursor? What happens at letter 129?

<details>
<summary>Answer</summary>

It is still in the last column, with `input_needs_wrap` set. Letter 129 first moves the cursor to the start of the next line and is then written there.

</details>

**2.** In the table of the ring, the text scrolls once more. Which slot becomes the bottom line?

<details>
<summary>Answer</summary>

`zero` goes from 4 to 3. Slot 3 held the oldest line, it is cleared, and it is now the bottom line.

</details>

**3.** What does the state machine do with `ESC [ 3`, followed by `ESC [ 1 m A`?

<details>
<summary>Answer</summary>

The second ESC abandons the unfinished command: ESC starts a new command from almost any state. The numbers are reset, `ESC [ 1 m` makes the pen bold, and a bold A is printed.

</details>

Next: the table of cells is up to date, and [chapter 14](14-renderer.md) brings it to the screen without wasting a millisecond.
