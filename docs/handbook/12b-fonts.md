# 12b. Fonts and glyphs

A terminal draws characters, and a framebuffer knows only coloured dots. This chapter covers what lies between them: where the shapes of the letters come from, how they get into the kernel, and how one of them is found. The boot log depends on it as much as the session does. Without the fonts built into the kernel, a machine whose SD card has failed could not even say so.

**You need:** [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) (lifetimes, closures), [chapter 12](12-framebuffer.md) (pixels and spans). **Code:** [`crates/vts-core/src/font.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/font.rs), [`crates/vts-kernel/build.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/build.rs), [`crates/vts-kernel/src/text.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/text.rs); the font files in [`assets/fonts`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/assets/fonts).

## The question

There is no operating system with a folder of fonts, and at first not even a file system. Where does the picture of the letter A come from?

## The idea

### A letter is a small table of bits

A *glyph* is the picture of one character. The terminal uses a *bitmap font*: each glyph is a grid of ones and zeros, and all glyphs have the same size. This is the A of the font Terminus in its size of 8 by 16 pixels, row 3 to row 12. The empty rows above and below are left out:

    hex  binary     picture
    3C   00111100   ..####..
    42   01000010   .#....#.
    42   01000010   .#....#.
    42   01000010   .#....#.
    42   01000010   .#....#.
    7E   01111110   .######.
    42   01000010   .#....#.
    42   01000010   .#....#.
    42   01000010   .#....#.
    42   01000010   .#....#.

To draw it in red on black, go through the bits. A one becomes `C800`, a zero becomes `0000`. The first row of the picture is the eight numbers

    0000 0000 C800 C800 C800 C800 0000 0000

written to eight neighbouring places in memory. As a run of neighbouring pixels it is one span of [chapter 12](12-framebuffer.md).

The diagram shows both halves of the way: how the glyphs get into the program while it is built, and how pixels get to the display while it runs.

```mermaid
flowchart TB
    subgraph build["While building, on the Mac"]
        direction LR
        bdf["Font file (text)"] --> pack["build.rs packs it"]
        pack --> bin["Packed font in the kernel image"]
    end
    subgraph run["While running, on the Pi"]
        direction LR
        look["Look up the glyph"] --> span["Runs of pixels"]
        span --> fb["Framebuffer in memory"]
        fb --> gpu["GPU reads it 30 times a second"]
        gpu --> hdmi["HDMI signal"]
    end
    build --> run
```

## Where the glyphs come from

The main font is Terminus, in the version 4.49.1. The files are in the folder [`assets/fonts/terminus`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/assets/fonts/terminus), in two sizes (8 by 16 and 16 by 32 pixels), each normal and bold. Every file has 1,356 glyphs: Latin, Polish, Cyrillic, Greek, lines and boxes. Some symbols that terminal programs use are missing, and [a later section](#symbols-that-terminus-does-not-have) shows how the build adds them.

They are text files in a format of Adobe called *BDF*, "Glyph Bitmap Distribution Format". This is the entry of the letter A:

    STARTCHAR A
    ENCODING 65
    SWIDTH 500 0
    DWIDTH 8 0
    BBX 8 16 0 -4
    BITMAP
    00
    00
    3C
    42
    ...
    ENDCHAR

`ENCODING` is the number of the character, and `BBX` begins with the width and the height. After `BITMAP` there is one line for each row, in hexadecimal digits, filled up with zeros on the right to a whole number of bytes ([specification](https://adobe-type-tools.github.io/font-tech-notes/pdfs/5005.BDF_Spec.pdf), version 2.2). You can recognise the picture from above.

### Work done before the program exists

The kernel could contain these text files and read them at start-up. That would cost memory and time at each start, for a result that is always the same. The work is done while the kernel is being built instead. Cargo, the build tool of Rust, compiles a file named `build.rs` first and runs it *on the computer that builds*, here a Mac:

[`crates/vts-kernel/build.rs`, lines 51 to 62](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/build.rs#L51-L62)

```rust
    let read = |src: &str| {
        let path = dir.join(src);
        println!("cargo:rerun-if-changed={}", path.display());
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    };
    let extra = EXTRA.map(read);
    let extra = extra.each_ref().map(String::as_str);
    for &(src, dst, bold) in FONTS {
        let packed = vts_core::font::pack_bdf_with(&read(src), &extra, bold)
            .unwrap_or_else(|e| panic!("{src}: {e:?}"));
        fs::write(out.join(dst), packed).expect("write packed font");
    }
```

`read` is a closure that reads one file. `EXTRA.map(read)` calls it for the two files with added symbols. For each of the four fonts the loop then reads the text, packs it together with those symbols and writes the result to a folder that Cargo has chosen, `OUT_DIR`. The line with `rerun-if-changed` is a message to Cargo: run me again only if this file has changed. If a file cannot be read as a font, because a line is missing or a number makes no sense, the build stops here with an error. A wrong pixel in a well-formed file is not noticed.

The function `pack_bdf_with` belongs to `vts-core`, the same crate that later reads the packed form. Writer and reader of a format thus stand in one file and change together. The writer needs a heap and is of no use on the board, so it exists only if the feature `pack` is switched on, which the build script does.

The packed format is as plain as can be:

| Bytes | Content |
| --- | --- |
| 0 to 3 | the letters `VTSF` |
| 4 to 5 | width |
| 6 to 7 | height |
| 8 to 11 | number of glyphs, n |
| next 4 * n | the character numbers, in ascending order |
| the rest | the bitmaps, in the same order |

The small font has 1,454 glyphs after the symbols have been added, with 16 bytes each: 12 + 1,454 * (4 + 16) = 29,092 bytes. That is the exact size of the file.

### Symbols that Terminus does not have

Programs such as `btop`, coding assistants and many shell prompts draw with symbols that Terminus lacks. The build adds them from two files in the `.hex` format of [GNU Unifont](https://unifoundry.com/unifont/):

| File | Content |
| --- | --- |
| [`symbols.hex`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/assets/fonts/symbols/symbols.hex) | 24 symbols drawn for this project, and the 256 Braille patterns |
| [`unifont-18.0.02-subset.hex`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/assets/fonts/unifont/unifont-18.0.02-subset.hex) | 74 symbols taken unchanged from GNU Unifont 18.0.02 |

A line of such a file is a whole glyph of 8 by 16 pixels: the code point in hexadecimal, a colon, and 32 hexadecimal digits, two for each row. A line that begins with `#` is a comment. This is the sign for "pause", U+23F8:

    23F8:0000000000006C6C6C6C6C6C6C000000

Terminus has Braille patterns of its own, and ours replace them. Programs draw charts with these characters, one dot for each value. Our dots are 2 by 2 pixels and lie 4 pixels apart, across and down, also from one cell to the next. That gives 98 new characters, 24 and 74, and 1,356 + 98 = 1,454 glyphs in each of the four fonts.

The files have only the small, normal shape. The build makes the other three from it:

[`crates/vts-core/src/font.rs`, lines 244 to 260](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/font.rs#L244-L260)

```rust
        let (code, mut rows) = hex_glyph(line).ok_or(BdfError::Extra)?;
        // Lines, blocks and dots have to meet those of the next cell.
        let joins = matches!(code, 0x2500..=0x259f | 0x2800..=0x28ff);
        if bold && !joins {
            rows = rows.map(|row| row | row >> 1);
        }
        let rows = match (width, height) {
            (8, 16) => rows.to_vec(),
            (16, 32) => double(&rows, !joins),
            _ => return Err(BdfError::Extra),
        };
        glyphs.push((code, rows));
    }
    // The sort is stable and the first of equal ones stays: `extra` wins.
    glyphs.append(&mut font);
    glyphs.sort_by_key(|g| g.0);
    glyphs.dedup_by_key(|g| g.0);
```

- **Bold** is each row laid over itself, shifted right by one pixel, so that every stroke becomes wider.
- **Large** is made by `double`: each pixel becomes a square of 2 by 2. It also fills the steps of slanted lines, so that they look less like stairs.
- **Lines, blocks and Braille** get neither change to their shape, because they have to meet the pixels of the neighbouring cell. The code points from U+2500 to U+259F and from U+2800 to U+28FF are only scaled.

When two glyphs have the same code point, the added one wins over that of Terminus. The added glyphs stand first in the list, the sort keeps the order of equal ones, and `dedup_by_key` keeps the first of each. The letters of Terminus are unchanged.

### Rust note: a file inside the program

[`crates/vts-kernel/src/text.rs`, lines 9 to 12](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/text.rs#L9-L12)

```rust
static FONT_8X16: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/font_8x16.bin"));
static FONT_16X32: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/font_16x32.bin"));
static FONT_8X16_BOLD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/font_8x16_bold.bin"));
static FONT_16X32_BOLD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/font_16x32_bold.bin"));
```

**Looks like** reading a file.

**Really is** done by the compiler. [`include_bytes!`](https://doc.rust-lang.org/std/macro.include_bytes.html) takes the bytes of a file at compile time and makes them a constant of the program. `env!("OUT_DIR")` is the value of an environment variable *at compile time*, and `concat!` glues two pieces of text together, also at compile time. When the program runs there is no file and no path. The bytes lie between the other constants in `kernel.img`, in memory that the page tables mark as read only.

The type of these four is `&'static [u8]`: a reference to bytes that are there for as long as the program runs. In the declaration of a `static` the word `'static` may be left out.

**Without it** the kernel would need the SD card, a file system and error handling before it could print its first letter. The first letters might well be the message that the SD card does not work.

**Also used in** the program for the Mac, `vts-desktop`, whose sister macro `include_str!` takes in the font files as text.

### Finding a glyph

`PackedFont` is a view of those bytes. It copies nothing:

[`crates/vts-core/src/font.rs`, lines 135 to 142](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/font.rs#L135-L142)

```rust
#[derive(Clone, Copy)]
pub struct PackedFont<'a> {
    width: u32,
    height: u32,
    count: usize,
    codes: &'a [u8],
    bitmaps: &'a [u8],
}
```

`'a` is a *lifetime*, see [chapter 4](04-rust-to-read.md). The struct holds two slices of somebody else's bytes, and `'a` ties it to them: the compiler refuses a program in which the font would live longer than its data. For the built-in fonts `'a` is `'static`, and the question never arises.

The only constructor, `new`, checks the four letters, the sizes, and that the length is exactly what header and count require. All multiplications there are checked, because a wrong count could otherwise overflow and look right. After that, looking up can be brief. The result has the lifetime `'a` and not that of `&self`: a glyph belongs to the data and may outlive the view.

[`crates/vts-core/src/font.rs`, lines 189 to 212](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/font.rs#L189-L212)

```rust
pub fn glyph(&self, ch: char) -> Option<&'a [u8]> {
    let wanted = ch as u32;
    let (mut lo, mut hi) = (0usize, self.count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let at = mid * 4;
        let code = u32::from_le_bytes([
            self.codes[at],
            self.codes[at + 1],
            self.codes[at + 2],
            self.codes[at + 3],
        ]);
        if code == wanted {
            let len = self.height as usize * self.bytes_per_row();
            return Some(&self.bitmaps[mid * len..(mid + 1) * len]);
        }
        if code < wanted {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    None
}
```

This is a *binary search*: look in the middle and continue in the half that can contain the number. With 1,454 entries it takes at most 11 steps. The code points are read byte by byte with `from_le_bytes`. That makes the function independent of where the bytes lie. A 32-bit load from an address that is not a multiple of four is a trap for the unwary on some processors, and here nobody has to think about it.

If a character is not in the font, `glyph_or_replacement` tries U+FFFD, the official sign for "unknown character", and then the question mark. A host can send any character it likes, and the screen always has something to show.

### Rust note: a function that hands out its results

The reader of BDF files has this signature:

[`crates/vts-core/src/font.rs`, line 42](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/font.rs#L42)

```rust
pub fn read_bdf(src: &str, mut on_glyph: impl FnMut(u32, &[u32])) -> Result<(u32, u32), BdfError> {
```

**Looks like** a function that returns the font. But it returns only the size.

**Really is** a function that calls *you* back, once for each glyph. `impl FnMut(u32, &[u32])` means: any closure that takes a number and a slice of rows, and that may change its surroundings each time it is called. That is what `Mut` stands for.

**Without it** the function would have to collect all glyphs in a list, and for that it would need a heap. This way it works with a small array on the stack, and the caller decides what to do. The function `pack_bdf_with`, which the build script calls, pushes the glyphs into a `Vec`. A kernel could draw them at once. The slice is valid only during the call, and the compiler enforces that.

**Also used in** the damage reports of [chapter 13](13-escape-sequences-and-grid.md) and [chapter 14](14-renderer.md).

## Drawing with it, the slow way

The boot log, the crash report and the display tests draw their text one pixel at a time:

[`crates/vts-kernel/src/text.rs`, lines 154 to 168](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/text.rs#L154-L168)

```rust
    let row_bytes = self.font.bytes_per_row();
    let s = self.scale;
    for gy in 0..self.font.height() {
        let row = &bitmap[gy as usize * row_bytes..(gy as usize + 1) * row_bytes];
        for gx in 0..self.font.width() {
            let on = row[(gx / 8) as usize] & (0x80 >> (gx % 8)) != 0;
            let colour = if on { fg } else { bg };
            for dy in 0..s {
                for dx in 0..s {
                    self.surface.put(x0 + gx * s + dx, y0 + gy * s + dy, colour);
                }
            }
        }
    }
}
```

For each row of the glyph and each pixel in the row, the expression `row[gx / 8] & (0x80 >> (gx % 8))` picks one bit: `gx / 8` finds the byte, and `0x80 >> ...` moves a single one to the place of the pixel, with the leftmost pixel in the highest bit.

This is good code for its purpose. It is short, it can enlarge the glyphs with `scale`, and it can be trusted when everything else has failed. For a terminal it is too slow. On the board, a test page of large text took about 95 ms this way, according to the project's brief (["Memory pressure"](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L126)). The panel of the project shows a new picture every 33 ms, so that page took almost three of them.

What is wrong with it? A page that is completely full has 128 * 48 = 6,144 characters of 16 * 32 = 512 pixels: more than three million pixels. For each of them the program checks the bounds twice, turns the coordinates if the panel is mounted sideways, multiplies, picks a bit, compares it, and makes a store of its own. The remedy is to do each of these things once for many pixels, as the function `write_span` of [chapter 12](12-framebuffer.md) does. [Chapter 14](14-renderer.md) builds on it.

## Why it is done this way

**Why a bitmap font?** Outline fonts such as TrueType describe curves, which must be turned into pixels first. That needs much more code. A bitmap font is finished, and it was drawn for precisely this size.

**Why convert while building?** The result is the same for every start, so one computer can do the work once. A font file that cannot be read then stops the build and not the terminal.

**Why is the font not turned in advance?** The panel may be mounted sideways, and [chapter 14](14-renderer.md) shows how the renderer turns each glyph. A turned copy of every font for every direction would cost memory for something that takes a few instructions.

**What is absent.** The font code knows nothing of colours, of rotation or of the framebuffer. It answers one question: which bits belong to this character?

## Common misreadings

**"`include_bytes!` opens a file when the terminal starts."** The compiler opens it. In the finished kernel there are only the bytes.

**"A character that is missing in the font leaves a gap."** It shows the replacement sign, so that the reader can see that something was there.

**"Unicode support means that the font has all characters."** The terminal understands every character that a host sends. The built-in fonts have pictures for 1,454 of them. Another character, such as most emoji, shows the replacement sign.

## In larger systems

A desktop system draws letters from outlines, smooths their edges with shades between the two colours, and moves neighbouring letters closer together. If a font lacks a character, another font supplies it while the program runs. We leave out all of that. Each letter has its own cell, each pixel is either text or background, and there is one built-in font, completed while it is built.

## Summary

- A glyph is a grid of bits, and all glyphs of a font here have the same size.
- The build script turns text files into a compact table, and the compiler puts the table into the kernel.
- Symbols that Terminus lacks, and our own Braille patterns, are merged into the table while it is built.
- `PackedFont` checks the table once and then only borrows from it.
- Finding a glyph is a binary search with at most 11 steps, and there is always a replacement.

## Try it

- One letter from the font file to the screen: [lab 10](labs/10-cells-pixels-letters.md), steps 5 and 6.

**1.** How large is the packed file of the font with 16 by 32 pixels? It has 1,454 glyphs too.

<details>
<summary>Answer</summary>

A row has 16 bits, or 2 bytes, and a glyph has 32 rows: 64 bytes. With 4 bytes for the character number and 12 for the header: 12 + 1,454 * 68 = 98,884 bytes.

</details>

**2.** Why must the character numbers be in ascending order?

<details>
<summary>Answer</summary>

The binary search looks at the middle entry and drops one half. That is correct only if all smaller numbers are on one side and all larger ones on the other.

</details>

**3.** A row of the letter is `3C`. What does `row[0] & (0x80 >> 2)` give, and what does that mean?

<details>
<summary>Answer</summary>

`0x80 >> 2` is `0x20`, and `3C & 20` in hexadecimal is `20`. It is not zero, so the third pixel from the left has the colour of the text.

</details>

Next: the kernel can draw letters, and [chapter 13](13-escape-sequences-and-grid.md) finds out which letters the host wants, and where.
