# 14. The renderer

The table of cells is up to date, and the framebuffer is not. The renderer closes the gap: it finds out what must be drawn, turns characters into runs of pixels, and does it in small pieces, so that keyboard and network never wait long. This is where the terminal feels quick or slow. Without the ideas of this chapter every keystroke would cost a complete redraw, and scrolling text would show halves of two pictures.

**You need:** [chapter 11](11-main-loop.md) (budgets), [chapter 12](12-framebuffer.md) (spans), [chapter 12b](12b-fonts.md) (glyphs) and [chapter 13](13-escape-sequences-and-grid.md) (cells and damage). **Code:** [`crates/vts-core/src/render.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs), [`crates/vts-kernel/src/display.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/display.rs), [`crates/vts-kernel/src/mainloop.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs).

## The question

The screen has 6,144 cells, which are 3.1 million pixels. The GPU reads them 30 times a second and waits for nobody. How do we change the picture quickly, and so that nobody sees a half-finished one?

## The idea

Three ideas carry the chapter.

**Remember what you have drawn.** Keep a copy of every cell as it was last drawn, the *shadow*. Before you draw a cell, compare. If the prompt `$ ls` becomes `$ lsof`, two letters and the cursor are drawn, and the rest of the line is left alone.

**Work in pieces.** Draw one row, look at the clock, draw the next. When the time is up, note the row and go on in the next round.

**Paint on the page that nobody sees.** Take a pad with two sheets. While the audience looks at one sheet, you draw on the other. When it is finished, you turn the page.

The diagram shows how a cell passes through two filters before it costs a pixel.

```mermaid
flowchart TB
    damage["Damage: may have changed"] --> read["Read these cells"]
    read --> compare{"Same as in the shadow?"}
    compare -->|yes| skip["Nothing to do"]
    compare -->|no| keep["Note it in the shadow"]
    keep --> mask["Glyph as bits, turned"]
    mask --> span["Bits to pixels"]
    span --> fb["write_span"]
```

## Drawing only what is different

The heart of the renderer is a loop over the rows that have damage. For each it asks the engine for the cells, up to 64 at once, into an array on the stack. Then comes the second filter:

[`crates/vts-core/src/render.rs`, lines 506 to 520](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L506-L520)

```rust
    let i = shadow + (top + row) as usize * self.cols as usize + left as usize;
    let mut k = 0;
    // Most cells are the same: find the next one that is not.
    while let Some(same) = cells[k..]
        .iter()
        .zip(&self.shadow[i + k..])
        .position(|(new, old)| new != old)
    {
        k += same;
        self.shadow[i + k] = cells[k];
        self.draw_cell(display, &mut quads, p, left + k as u16, row, &cells[k]);
        drew = true;
        k += 1;
    }
}
```

`zip` walks through new and old cells side by side, and `position` finds the first pair that differs. That cell is copied into the shadow and drawn, and the search goes on behind it.

Why not leave the damage out and compare everything? That works, and it costs about 1 ms on the board only to read all cells, according to the project's brief. Why not leave out the shadow? Damage reports too much. After `vim` clears the screen and writes the same text again, everything is "damaged" and nothing looks different.

Why not compare with the framebuffer itself? It is not cached, and reading it is slow. The shadow is ordinary memory, with 12 bytes for each cell.

### The cursor needs no code of its own

A cursor that moves must also disappear from its old place. The renderer has no code that wipes the old place. It only makes sure that both places are looked at, and changes the *copied* cell before the comparison:

[`crates/vts-core/src/render.rs`, lines 943 to 947](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L943-L947)

```rust
match shape {
    CursorShape::Block => core::mem::swap(&mut cell.fg, &mut cell.bg),
    CursorShape::Underline => cell.attrs.0 |= Attrs::CURSOR_UNDERLINE,
    CursorShape::Bar => cell.attrs.0 |= Attrs::CURSOR_BAR,
}
```

(`shape` decides: for a block, text colour and background are exchanged.) The changed cell goes into the shadow. When the cursor has moved on, the engine's cell differs from the shadow, and the old place is redrawn like any other change. A blinking cursor works in the same way: in every second half-second the change is left out.

## Stopping in time

A full redraw takes longer than one round of the main loop may last. So the renderer must be able to stop:

[`crates/vts-core/src/render.rs`, lines 521 to 527](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L521-L527)

```rust
if !more() {
    self.next_row = (row + 1) % self.rows;
    done = self.pages[p].spans[..self.rows as usize]
        .iter()
        .all(|&(l, r)| l > r);
    break;
}
```

`more()` asks whether there is time. It is called after each row that had damage, so drawing can go over its budget by one row at most. The next call begins at `next_row`. If it began at the top each time, the lowest rows might never get their turn.

### Rust note: a deadline as a function

The function that contains this loop is declared like this:

[`crates/vts-core/src/render.rs`, lines 434 to 440](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L434-L440)

```rust
pub fn render_until<D: Display>(
    &mut self,
    screen: &mut dyn Screen,
    display: &mut D,
    now_us: u64,
    more: &mut dyn FnMut() -> bool,
) -> Rendered {
```

and the main loop calls it like this:

[`crates/vts-kernel/src/mainloop.rs`, lines 849 to 854](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L849-L854)

```rust
let out =
    picture
        .renderer
        .render_until(&mut shown, &mut picture.display, start, &mut || {
            timer::now() < deadline
        });
```

**Looks like** a function that is passed another function. Why not pass the deadline as a number?

**Really is** a way to keep the clock out. The renderer belongs to a crate that knows no hardware, so it cannot read a timer. The closure `|| timer::now() < deadline` brings the clock along together with the variable `deadline`. `&mut dyn FnMut() -> bool` means: a reference to anything that can be called without arguments and answers yes or no. `Mut` allows it to change something of its own at each call.

**Without it** the renderer would need another trait for clocks. And the tests would need a fake clock. As it is, a test passes a closure that counts down from 3 and says no at zero, so the drawing stops again and again.

**Also used in** `take_damage`, which reports spans to a closure.

### Rust note: `dyn` here, generic there

Look at the signature again. `screen` is a `&mut dyn Screen`, and `display` is a `&mut D` with `D: Display`.

**Looks like** two spellings of one thing: "something with this trait".

**Really is** a decision about cost. With `dyn` the program looks up the function in a table while it runs, and one compiled renderer serves all screens. That is what the main loop needs, as it chooses between the session and the setup menu at that moment. With `D` the compiler makes a separate copy of the drawing code for each kind of display, knows which function is meant, and can build it into the loop.

**Without it** you would pay in the wrong place. The screen is asked once for up to 64 cells, so a table look-up is hardly noticeable. `write_span` is called up to 32 times for *each* cell.

**Also used in** the whole project: `dyn` for rare calls and for choices made at run time, generics in the innermost loops.

## From a letter to a run of pixels

### A letter as numbers

A glyph has 8 or 16 pixels in a row, with one bit for each. The renderer handles a whole row as one 32-bit number, a *mask*. An underline is then a row in which the bits of the whole width of the cell are set. A bar cursor sets the leftmost bits in every row. Text with such lines needs no extra drawing: the lines are put into the masks before a pixel exists.

### Four pixels at a time

The slow way of [chapter 12b](12b-fonts.md) decides for each pixel between text colour and background. Four neighbouring pixels have only 16 possible patterns. For red on black, some of them are:

| Bits | Four ready pixels |
| --- | --- |
| `0000` | `0000 0000 0000 0000` |
| `0011` | `0000 0000 C800 C800` |
| `1100` | `C800 C800 0000 0000` |
| `1111` | `C800 C800 C800 C800` |

The renderer keeps one such table, for the present pair of colours. It is made anew only when the pair changes, and neighbouring cells mostly share theirs. After that a line of 32 pixels is eight look-ups. (On the project's panel, which is mounted on its side, a cell is 32 pixels wide in memory; [see below](#text-on-a-panel-that-lies-on-its-side).)

[`crates/vts-core/src/render.rs`, lines 838 to 847](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L838-L847)

```rust
/// The 32 pixels of `mask`, most significant bit first.
/// A call of its own: inlined into the drawing loop it runs short of
/// registers and takes more instructions, not fewer.
#[inline(never)]
fn expand(&self, mut mask: u32, out: &mut [Four<P>]) {
    for four in out {
        mask = mask.rotate_left(4);
        *four = self.pixels[(mask & 0xf) as usize];
    }
}
```

`rotate_left(4)` turns the number round by four bits, so that the topmost four arrive at the bottom, and `& 0xf` cuts them out. There is no `if` for a pixel anywhere.

The attribute `#[inline(never)]` goes against the usual advice that short functions should be built into their caller. The comment gives the reason. The processor has few registers, and in the middle of the big loop there are none to spare.

### Rust note: four pixels as one thing

The table holds groups, but `write_span` takes a slice of single pixels. This function converts:

[`crates/vts-core/src/render.rs`, lines 790 to 804](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L790-L804)

```rust
/// Four pixels, aligned so that they are copied as whole words.
#[derive(Clone, Copy)]
#[repr(C, align(8))]
struct Four<P>([P; 4]);

impl<P: Copy> Four<P> {
    /// The pixels of `fours` as one slice.
    #[expect(unsafe_code, reason = "the only unsafe code in this crate")]
    fn flat(fours: &[Four<P>]) -> &[P] {
        const { assert!(size_of::<Four<P>>() == 4 * size_of::<P>()) };
        // SAFETY: Four<P> is repr(C) around [P; 4] and, by the assertion
        // above, has no padding, so N of them are 4 * N pixels in a row.
        unsafe { core::slice::from_raw_parts(fours.as_ptr().cast(), fours.len() * 4) }
    }
}
```

**Looks like** a dangerous trick with pointers.

**Really is** a change of view with no work at all. The same bytes are first seen as N groups and then as 4 * N pixels. `repr(C, align(8))` fixes the layout of the group and puts it on an address that is a multiple of 8, so that whole words can be copied.

The `unsafe` promise is "between the groups there are no gaps". Alignment could create gaps, for example if a pixel had three bytes. `const { assert!(...) }` is calculated by the compiler, for each pixel type in use. If there were a gap, the program would not compile. So the promise is kept by a proof and not by care, and `flat` is safe for everybody who calls it.

**Without it** the groups would have to be copied pixel by pixel into another array.

**Also used in** the mailbox, where such an assertion checks the alignment of the message ([chapter 7](07-memory-and-caches.md)). This is the only `unsafe` in the whole crate `vts-core`.

### Letters drawn before

Text consists of few different letters. The renderer keeps the finished masks of up to 256 glyphs:

[`crates/vts-core/src/render.rs`, lines 670 to 683](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L670-L683)

```rust
let key = Glyph::key(cell.ch, bold);
// Bold ASCII falls into the other half of the slots.
// The mask keeps `i` below the length, whatever that is.
let i = (cell.ch as usize ^ usize::from(bold) << 7) & (self.glyphs.len() - 1);
if self.glyphs[i].key != key {
    let mut lines = [[0; 2]; MAX_HEIGHT];
    let lines = &mut lines[..ph.next_multiple_of(8) as usize];
    self.cell_lines(cell, true, lines);
    let slot = &mut self.glyphs[i];
    slot.key = key;
    for (kept, line) in slot.lines.iter_mut().zip(lines) {
        *kept = line[0];
    }
}
```

This is a *cache* in its most basic form. It serves plain and bold characters; one that blinks or has a line in it, such as an underline, is worked out anew each time. The number of the character gives the slot, and each slot holds one glyph. A `key` tells which. If another letter is there, it is overwritten. No list, no search, no clearing up. `& (len - 1)` keeps the slot in range, and bold letters are sent to the other half of the slots by flipping one bit. The key is never 0 for a real glyph, so an array full of zeros is an empty cache.

One more saving follows in the code. If a line of the letter has the same mask as the line before, the pixels are still in the buffer and are only sent again. Straight strokes and blanks consist of such lines.

## Text on a panel that lies on its side

The panel of the project is taller than wide, 1536 by 2048 pixels, and is mounted on its side. The memory does not know that. A row of the *text* is a column of the *panel*. The renderer therefore turns each glyph while it makes the masks. This is the small A, turned by 270 degrees, as it lies in memory:

    ................
    ...#########....
    ..#....#........
    ..#....#........
    ..#....#........
    ..#....#........
    ...#########....
    ................

Rows have become columns. In mathematics that is the *transposition* of a table (here with the lines counted from the other end). Bit by bit, a block of 8 by 8 takes 64 steps. There is a well-known shortcut, and its smallest case shows the idea. To transpose

    a b        a c
    c d   to   b d

you exchange `b` and `c` and leave the rest. In a large table, do it for all blocks of 2 by 2 at once. Then treat each such block as one element and exchange blocks of 2, then blocks of 4. Three rounds, and the table is turned.

[`crates/vts-core/src/render.rs`, lines 910 to 921](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L910-L921)

```rust
fn transpose8(mut top: u32, mut bottom: u32) -> (u32, u32) {
    for v in [&mut top, &mut bottom] {
        let t = (*v ^ *v >> 7) & 0x00aa_00aa;
        *v ^= t ^ t << 7;
        let t = (*v ^ *v >> 14) & 0x0000_cccc;
        *v ^= t ^ t << 14;
    }
    (
        top & 0xf0f0_f0f0 | bottom >> 4 & 0x0f0f_0f0f,
        top << 4 & 0xf0f0_f0f0 | bottom & 0x0f0f_0f0f,
    )
}
```

The two numbers hold eight rows of eight bits. The bit to the right of the diagonal and its partner in the row below are 7 places apart in the number. The line `(*v ^ *v >> 7) & mask` brings partners together. `^`, "exclusive or", gives 1 where two bits *differ*. The mask keeps one of each pair. The next line flips both bits of the pairs that differ, and to flip two different bits is to exchange them. All pairs in the number are handled in the same few instructions.

Would you trust it? A test need not understand it. [`physical_lines_match_single_pixels`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L1205-L1239) turns random patterns in all four directions and compares each pixel with the plain calculation.

The turned masks are kept in the cache, so that a character that is drawn often does not have to be turned each time.

## Never show half a picture

There are two ways to show half a picture, and they need two remedies.

### The text changes while it is drawn

Suppose the time runs out after row 20, the parser then scrolls the text, and drawing goes on at row 21. The screen would show two moments at once, and one line would be missing or double. So the main loop has a rule: *while a state is not completely drawn, the parser does not run.* In the next round the renderer gets the parser's time as well, 13 ms in place of 8. The host's bytes wait in their buffer, and [chapter 20b](20b-tcp.md#the-window-how-a-slow-reader-slows-a-fast-writer) shows how that slows the sender.

Under a flood of text the renderer therefore skips states. Nobody could read them, and the last one is always shown.

### The GPU reads while we write

The GPU reads the framebuffer from top to bottom, all the time. If the text is redrawn while it reads, the upper part of the display shows the new picture and the lower part the old one. This is called *tearing*.

The remedy is the pad with two sheets. The kernel asks the firmware for a framebuffer larger than the display: 4096 by 2048 pixels, 16 MiB. The display shows a *window* into it. The window can be moved with one message through the mailbox, and no pixel is copied. The diagram shows two pictures in a row.

```mermaid
sequenceDiagram
    participant L as Main loop
    participant R as Renderer
    participant F as Framebuffer
    participant G as Firmware and GPU
    Note over G: shows page 1
    L->>R: render_until
    R->>F: draw state 1 on page 0
    R->>F: present, all stores have arrived
    R->>G: move the window to page 0
    Note over G: shows page 0
    L->>L: parse new text
    L->>R: render_until, at least 34 ms after the move
    R->>F: draw state 2 on page 1
    R->>F: present
    R->>G: move the window to page 1
```

The order in the middle is important, and the code says why:

[`crates/vts-core/src/render.rs`, lines 529 to 540](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L529-L540)

```rust
if self.drawing_hidden && done {
    self.drawing_hidden = false;
    drew = true;
    // The page must be complete in memory before it is shown.
    display.present();
    let (x, y) = self.window(p);
    match display.move_window(x, y) {
        Some(free_at) => {
            self.hidden_free_at = free_at;
            self.shown = p;
        }
        None => {
```

Without `present` the last pixels might still be in the write buffer when the page appears.

### Hardware note: the page that is not free yet

**Looks like** the old page is free as soon as the firmware has answered.

**Really is** a matter of up to one frame. The project found on the board that the answer does not wait for the display. The GPU may still be reading the old page. The panel shows 30 frames a second, so one frame is 33.3 ms, and `move_window` returns a time 34 ms ahead:

[`const MOVE_US: u64 = 34_000;`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/display.rs#L14)

**Without it** the renderer would draw on a page that is still being shown, and the tearing would be back.

**Also used in** the return value `waiting`. If the page is needed too early, `render_until` does not wait. It returns at once, and the loop goes on with other work. How the firmware itself changes from one place to the other is not known to us, which is why the code keeps to the safe side.

### Scrolling as a movement of the window

On the project's panel each page has room for 64 rows, and the display shows 48. The 16 *spare rows* have a purpose. If the text goes up by two lines, 46 rows are the same as before, two places higher. They need not be drawn again. The window moves two rows down on the page instead:

| Rows of the page | Before | After scrolling by 2 lines |
| --- | --- | --- |
| 0 to 1 | shown | above the window |
| 2 to 47 | shown | shown, untouched |
| 48 to 49 | spare | shown, drawn anew |
| 50 to 63 | spare | spare |

When the spare rows are used up, the window goes back to row 0 of the page, and this one time everything is drawn again.

How does the renderer know that the text went up by two lines? The engine counts, but the number is only a *hint*. After the move every cell in the window is compared with the shadow at its new place. If the hint is right, nearly all are equal. If it is wrong, more is drawn, and the picture is right all the same. A mistake can cost time and never correctness. This is a good pattern whenever a shortcut depends on information from elsewhere.

### Small changes go straight to the glass

The detour over the hidden page takes time, and somebody who types notices. So small changes are drawn on the visible page: no scrolling, the same background, and damaged spans that cover at most an eighth of the screen, 768 of 6,144 cells. The whole span counts, also the cells in it that turn out to be unchanged.

[`crates/vts-core/src/render.rs`, lines 593 to 603](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L593-L603)

```rust
fn fits_in_place(&self, bg: Rgb) -> bool {
    let page = &self.pages[self.shown];
    let changed: u32 = page.spans[..self.rows as usize]
        .iter()
        .filter(|(left, right)| left <= right)
        .map(|&(left, right)| u32::from(right - left) + 1)
        .sum();
    page.scrolled == 0
        && page.margin == Some(bg)
        && changed <= u32::from(self.cols) * u32::from(self.rows) / 8
}
```

A letter and a cursor are drawn so quickly that hardly anybody can see them half done.

## When is it time to draw?

The function [`draws`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L790-L816) in the main loop decides, and its questions come in this order:

1. Is the screen switched off? Then no.
2. Is the last state unfinished? Then yes, go on.
3. Have fewer than 33.3 ms passed since the last picture was begun? Then no, as the panel could not show more pictures.
4. Is the host in the middle of an update? Then wait, for 47 ms at a time.

The last point is about programs such as `btop`, which clear a part of the screen and fill it again. A program can wrap such a change in `ESC [ ? 2026 h` and `ESC [ ? 2026 l`, a convention called [synchronised output](https://github.com/contour-terminal/vt-extensions/blob/master/synchronized-output.md). The engine processes the text at once, and only the picture waits. [`vts_core::hold`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/hold.rs#L38-L54) answers with one of three things:

| Answer | When | What the loop does |
| --- | --- | --- |
| `Next::Wait` | the picture has waited less than 47 ms | nothing in this round |
| `Next::Draw` | it has waited 47 ms | shows the screen as far as it is; the update goes on |
| `Next::End` | the update has been open for 1 s | takes the update for ended and draws |

So a long update is shown as it stands, again and again, and does not end early. That matters for `tmux`. When the terminal cannot keep up with a fast pane, `tmux` throws away what it has not sent, sometimes the end of an update too, waits, and draws everything anew within the same update. Bytes keep coming, so silence would not tell that the end is lost. After 1 s, for example after a program has crashed, the terminal stops waiting for it.

## Drawing over the screen

Some things that the terminal shows are its own and not the host's: the mouse pointer, the names of the keyboard layouts, the notice that says how far you have looked back. Each is a *layer*, which the renderer sees in place of the cells below while the engine never knows of it ([`crates/vts-core/src/layer.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layer.rs#L13-L34); [chapter 14b](14b-selecting-and-looking-back.md) explains it). The old text itself comes from the engine, which keeps the history.

## Memory from outside

The renderer needs a shadow for two pages and 256 glyph slots, but it never asks the heap. It *borrows* both: the struct has the fields `shadow: &'a mut [Cell]` and `glyphs: &'a mut [Glyph]`. On the Mac they come from a `Vec`. In the kernel they are two statics, 57,344 cells of 12 bytes and 256 slots of 132 bytes. Both consist of zeros at the start, so they take no space in the kernel file ([chapter 6](06-power-on.md)).

A `&mut` to a static must exist only once. [`crates/vts-kernel/src/once.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/once.rs) takes care of that: `TakeOnce::take` returns `Some` at the first call and `None` at each later one.

## Does it work?

The project's brief has these times for the grid of 128 by 48, measured on the board at different stages of the development in December 2026 (["Event loop and robustness"](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L101)):

| Work | Time |
| --- | --- |
| full redraw, first version | 127 ms |
| full redraw, later | 21.3 ms |
| the same without writing to the framebuffer: all spans thrown away | 13.9 ms |
| text goes up by one line | 5.1 to 6.5 ms |

And is the picture right? The program for the Mac from [chapter 13](13-escape-sequences-and-grid.md) checks it. While a script runs, the screen is drawn as on the board: after each piece of text, only what changed. At each `snap` a second renderer draws everything afresh, and both pictures must be equal in every pixel. The two pages have a test of their own, [`two_pages_show_the_same_picture`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/render.rs#L1666). It makes 600 random steps in each direction of rotation, and it also checks that no row of an unfinished page is ever seen.

## Why it is done this way

**Why not redraw everything, as games do?** A full redraw takes 21.3 ms, longer than a round of the loop. It would leave nothing for the network.

**Why not a list of things to draw?** A list would need memory without a fixed limit. One span for each row always fits, and what it reports too much the shadow filters out.

**Why not turn the finished picture?** Every pixel would be moved twice. A glyph is turned once and then used many times.

**What is absent.** The renderer knows no clock, no heap, no Raspberry Pi and no escape sequences. That is why it runs unchanged on a Mac.

## Common misreadings

**"Damage is what gets drawn."** Damage is what gets *read*. The shadow decides about drawing.

**"Two pages make drawing faster."** They make it invisible. It is the spare rows that make scrolling fast.

**"A budget of 8 ms means that the renderer is interrupted after 8 ms."** Nobody interrupts it. It looks at the clock after each row and returns by itself.

**"The terminal shows everything that the host sends."** It processes everything. Under load it shows fewer states, and always the latest one.

## In larger systems

Desktop terminals often let the graphics processor draw: the glyphs are in its memory, and it receives a list of places. Page changes are tied to the pause between two frames, and the driver reports when the old page is free. We have no such report, and use 34 ms in its place.

## The rest of the area

| Module | What it does |
| --- | --- |
| [`crates/vts-core/src/hold.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/hold.rs) | Says whether a picture waits for the end of an update: 47 ms at a time, and at most 1 s for the end. |
| [`crates/vts-core/src/bell.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/bell.rs) | The bell: the screen in inverse colours for 0.1 s, at most once a second, because fast flashing can harm people with photosensitive epilepsy. |
| [`crates/vts-core/src/idle.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/idle.rs) | Switches the screen off after a time without a key or a mouse and without output from the host. The key or click that wakes it is not sent to the host. |
| [`crates/vts-core/src/layoutbar.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layoutbar.rs) | A layer that shows the keyboard layout in the last row. |
| [`crates/vts-core/src/layer.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layer.rs) | The trait `Layer`, and `Layered`, a `Screen` with a layer over it ([chapter 14b](14b-selecting-and-looking-back.md)). |

## Summary

- Damage says what to read, and the shadow says what to draw.
- The renderer works row by row and asks a closure whether there is time left.
- Masks, a table of four pixels and a small cache replace a decision for each pixel.
- A state is drawn completely before the parser goes on, and on a hidden page if it is large, scrolls or changes the background.
- Hints may be wrong without harm, because every cell is compared.

## Try it

- The renderer's two pictures, and the panel on its side: [lab 11](labs/11-escape-sequences.md), steps 4 to 8.

**1.** You type one letter at a prompt. How many cells does the renderer read at least, and how many does it draw?

<details>
<summary>Answer</summary>

The damage covers the old and the new place of the cursor: two cells are read. Both look different. One has the letter in place of the cursor, the other has the cursor. Both are drawn.

</details>

**2.** The text goes up by one line for each picture. Page 0 and page 1 take turns. By how many rows does the window move on page 0 each time it is drawn?

<details>
<summary>Answer</summary>

By two, as long as there are spare rows left. Page 0 was last drawn two pictures ago, and each page counts for itself how far the text has moved since.

</details>

**3.** Why does `render_until` return `waiting` instead of waiting for the hidden page?

<details>
<summary>Answer</summary>

There is one loop for everything. Up to 34 ms of waiting would delay the keyboard and the network, and more than two rounds of the loop would be lost.

</details>

Next: the terminal can show what the host says, and [chapter 14b](14b-selecting-and-looking-back.md) shows how a person selects, copies and looks back through it.
