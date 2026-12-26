# 12. The framebuffer

This chapter is about the last few centimetres of the journey: how a number written to memory becomes a coloured dot. Everything the person at the terminal sees passes through the code described here, including the boot log and the report of a crash. If the *framebuffer* is set up wrongly, the machine may work perfectly and the panel still shows a slanted smear, or nothing.

**You need:** [chapter 3](03-the-machine.md) (addresses, bits, caches), [chapter 5](05-rust-without-a-system.md) (`unsafe`, `volatile`, `asm!`) and [chapter 7](07-memory-and-caches.md) (memory types, barriers, the mailbox). **Code:** [`crates/vts-kernel/src/fb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs), [`crates/vts-kernel/src/display.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/display.rs), [`crates/vts-kernel/src/cpu.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs).

## The question

The processor can do little more than store numbers at addresses. How does it turn a dot on a panel red?

## The idea

### A wall of numbered boxes

Picture a wall of pigeonholes, one for each dot of the screen. Each hole holds a slip with a colour on it. A camera moves along the wall, row by row, from the top left to the bottom right, and shows on the screen what it reads. When it has reached the end it begins again, and it never stops.

You change the picture by changing slips. You do not tell the camera, and it does not ask you.

The wall is the *framebuffer*: a piece of ordinary memory in which each group of bytes is the colour of one dot, a *pixel*. The camera is the graphics processor (GPU) of the BCM2835. It reads the framebuffer over and over and sends what it finds down the HDMI cable. On the project's 9.7 inch panel it does so 30 times a second.

Two consequences follow, and the rest of this part of the handbook is about living with them:

- A store instruction is all that it takes to draw. There is no function to call and no reply.
- The camera does not wait. If you are halfway through a change when it comes past, it shows half a change. [Chapter 14](14-renderer.md) deals with that.

### One pixel in 16 bits

A colour is usually given as three numbers from 0 to 255 for red, green and blue: 24 bits. The project stores a pixel in 16 bits instead, in the format *RGB565*: the upper five bits of red, the upper six of green, the upper five of blue.

| Bits 15 to 11 | Bits 10 to 5 | Bits 4 to 0 |
| --- | --- | --- |
| red (5 bits) | green (6 bits) | blue (5 bits) |

Take the red that programs get for `ESC [ 31 m`: red 205, green 0, blue 0, or `cd 00 00` in hexadecimal. The upper five bits of `cd` (1100 1101) are 11001, which is 25. Shifted left by 11 places that is `C800`. So the pixel is the number `0xC800`. The three bits that were cut off are lost, and the red on the panel is very slightly darker than asked.

### From a position to an address

The rows of the screen lie one after another in memory. The distance in bytes from the start of one row to the start of the next is called the *pitch*. It is at least the width times two bytes, but it can be more: the row may be padded, or the buffer may be wider than the part you see.

The address of pixel (x, y) is therefore

    base + y * pitch + x * 2

An example with real sizes. The panel is 1536 pixels wide, but the terminal asks for a buffer 4096 pixels wide, for a reason that chapter 14 explains. If the firmware gives rows without padding, the pitch is 4096 * 2 = 8192 bytes. Pixel (100, 200) is then at base + 200 * 8192 + 100 * 2 = base + 1,638,600.

Now suppose someone uses the visible width in place of the pitch: 200 * 3072 instead of 200 * 8192. The pixel lands in row 75. Each row is wrong by a different amount, and the picture is torn into slanted stripes. Hence the rule: always calculate with the pitch that the firmware reports.

## Asking for the framebuffer

The display belongs to the GPU, not to the ARM processor on which our code runs. Its *firmware*, the program that the maker of the chip supplies, sets the HDMI signal before the kernel starts. It takes the mode from `config.txt` or from what the display says about itself. The kernel can only ask for a framebuffer.

It asks through the *mailbox* of [chapter 7](07-memory-and-caches.md): it puts a message in memory, tells the GPU where it is, and waits for the same memory to come back filled in. A message is a row of 32-bit words that holds one or more requests, called *tags*. The [description of the mailbox property interface](https://github.com/raspberrypi/firmware/wiki/Mailbox-property-interface) by the makers of the Raspberry Pi lists them.

| Tag | Request | Used for |
| --- | --- | --- |
| `0x00040003` | get physical size | which mode is on? |
| `0x00048003` | set physical size | the part that is shown |
| `0x00048004` | set virtual size | the whole buffer |
| `0x00048005` | set depth | 16 bits for each pixel |
| `0x00040001` | allocate buffer | where is it, how large? |
| `0x00040008` | get pitch | bytes from row to row |
| `0x00048009` | set virtual offset | which part is shown |
| `0x00040002` | blank screen | screen off and on |
| `0x00048001` | release buffer | give it back |

Setting up the buffer needs five of them, and they go in one message:

[`crates/vts-kernel/src/fb.rs`, lines 75 to 89](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L75-L89)

```rust
let ((width, height), (vw, vh)) = (phys, virt);
#[rustfmt::skip]
let mut msg = Message([
    0, 0,                                         // size, request code
    TAG_SET_PHYSICAL_SIZE, 8, 0, width, height,   // [2..7)
    TAG_SET_VIRTUAL_SIZE, 8, 0, vw, vh,           // [7..12)
    TAG_SET_DEPTH, 4, 0, DEPTH,                   // [12..16)
    TAG_ALLOCATE_BUFFER, 8, 0, 16, 0,             // [16..21): align 16 -> base, size
    TAG_GET_PITCH, 4, 0, 0,                       // [21..25)
    0,                                            // end tag
    0, 0, 0,                                      // padding to 16 bytes
]);
if !mailbox::call(&mut msg) {
    return Err(Error::Mailbox);
}
```

What to notice:

- The array is the message, word for word. Each tag starts with its number, the size of its value in bytes, and a word that is 0 in a request. Then comes the value. The comments give the positions, because the answers arrive in the same places.
- The *physical size* is what the display shows, and the *virtual size* is the whole buffer. If they are equal, you see all of it.
- `#[rustfmt::skip]` tells the formatting tool to leave this one statement alone. Its layout carries meaning.
- `16` after the allocate tag asks for an address that is a multiple of 16.

### Trust nothing that comes back

The firmware may answer with other values than those asked for. The documentation says so, and it does happen: in one test of the project in December 2026, the firmware limited the width to twice that of the display. So the kernel reads the answer and checks it before anybody may draw:

[`crates/vts-kernel/src/fb.rs`, lines 90 to 109](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L90-L109)

```rust
    let m = &msg.0;
    let (width, height, depth, bus, pitch) = (m[10], m[11], m[15], m[19], m[24]);
    if depth != DEPTH || bus == 0 || width == 0 || height == 0 || pitch / 2 < width {
        return Err(Error::Rejected);
    }
    // The safe functions below rely on it. The firmware gives the size (m[20]) in bytes.
    if pitch.checked_mul(height).is_none_or(|bytes| bytes > m[20]) {
        return Err(Error::Rejected);
    }
    if virt != phys && m[9] & TAG_RESPONSE == 0 {
        return Err(Error::Rejected);
    }
    let fb = Framebuffer {
        base: mailbox::bus_to_arm(bus),
        width,
        height,
        pitch,
    };
    Ok((fb, (m[5], m[6])))
}
```

Read the conditions as a list of ways to go wrong:

1. The depth is not 16. All colours would be nonsense.
2. The address is 0. There is no buffer.
3. The rows overlap: `pitch / 2 < width`.
4. The rows reach past the end of what was allocated. `checked_mul` multiplies and gives `None` if the result does not fit in 32 bits. `is_none_or(...)` is true if there is no value *or* the value fails the test. Both cases end in an error.
5. The firmware did not know the tag for the virtual size. (This is checked only if the program has asked for a virtual size that differs from the visible one.) An answered tag has bit 31 of its third word set. An unknown one is left as it was, and then the values in it are our own question, not an answer.

`bus_to_arm` converts the address. The GPU counts memory from another starting point than the ARM does, and [chapter 7](07-memory-and-caches.md) explains why.

If the firmware reports no display size at all, the kernel takes 1024 by 768 (`FALLBACK_SIZE`). That happens in an emulator.

### Rust note: a value that proves something

Look at the type that this function returns:

[`crates/vts-kernel/src/fb.rs`, lines 30 to 38](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L30-L38)

```rust
/// Memory of the GPU that is on the display, or a part of it. The functions that draw rely on
/// the fields, so only this file sets them.
pub(crate) struct Framebuffer {
    base: usize,
    width: u32,
    height: u32,
    /// Bytes per line.
    pitch: u32,
}
```

**Looks like** a record with four numbers.

**Really is** a certificate. None of the four fields has the word `pub`, so only code in this file can create a `Framebuffer` or change one. Outside a crash there is one way to a new one, the function above, which performs all checks. A second function cuts a part out of an existing one. The third, `from_parts`, serves the crash report, which gets four plain numbers. It is marked `unsafe`: there the caller promises what the checks would have found. Therefore: whoever holds a `Framebuffer` holds proof that the checks have passed. A function that receives one does not need to repeat them.

**Without it** every function that draws would have to check the four numbers again, or trust that somebody else has done so. The first is slow and the second goes wrong in the end.

**Also used in** `PackedFont` in [chapter 12b](12b-fonts.md), whose only constructor checks the data. The privacy of fields is a rule about files, more exactly about modules, and not about objects. That is why a comment on the type says "only this file sets them".

## The slow way to draw

The most direct function sets one pixel:

[`crates/vts-kernel/src/fb.rs`, lines 221 to 232](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fb.rs#L221-L232)

```rust
/// Set one pixel; out-of-range positions are ignored.
#[inline]
pub(crate) fn put(&self, x: u32, y: u32, colour: u16) {
    if x < self.width && y < self.height {
        let addr = self.base + (y * self.pitch) as usize + x as usize * 2;
        // SAFETY: x < width and y < height, and init checked that
        // pitch >= width * 2, so the address is inside the buffer the
        // firmware allocated for us.
        unsafe { write_volatile(addr as *mut u16, colour) }
    }
}

```

It checks that the position is on the screen, calculates the address with the formula from above, and stores two bytes. `write_volatile` is the store that the compiler must not remove or combine, as [chapter 5](05-rust-without-a-system.md) explained: the program never reads the framebuffer, so an ordinary store could look useless to it.

The `unsafe` block has a promise next to it, the `SAFETY` comment. The promise is "this address belongs to the framebuffer". Two parties keep it together: the `if` guards x and y, and the certificate guards everything else. From outside, `put` is a safe function: whatever numbers you pass, nothing but the framebuffer can be touched.

The boot log, the crash report and the display tests draw their text this way, one pixel at a time. [Chapter 12b](12b-fonts.md) shows that code and what it costs: about 95 ms for a page of large text. For each pixel the program checks the bounds, multiplies, and makes a store of its own. The remedy is to do each of these things once for many pixels.

## The border: the `Display` trait

The fast way does not live in the kernel. It lives in a crate that knows nothing of the Raspberry Pi, and it is separated from the hardware by this *trait*:

[`crates/vts-core/src/lib.rs`, lines 181 to 199](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L181-L199)

```rust
/// Output device: a framebuffer, addressed in its own (physical)
/// orientation. The renderer ([`render`]) applies screen rotation, so a
/// display never needs to know about it.
pub trait Display {
    /// The device's pixel format (RGB565 on the Pi, 0RGB on the desktop).
    type Pixel: Copy + Default;

    /// Size in pixels: (width, height).
    fn size(&self) -> (u32, u32);

    /// Convert a colour to the device's pixel format.
    fn pixel(&self, c: Rgb) -> Self::Pixel;

    /// Write `pixels` from (x, y) to the right. The caller keeps the span
    /// inside the framebuffer.
    fn write_span(&mut self, x: u32, y: u32, pixels: &[Self::Pixel]);

    /// Make everything written since the last call visible.
    fn present(&mut self);
```

(The last method, `move_window`, belongs to [chapter 14](14-renderer.md).)

A trait lists what a type must be able to do. This one says: a display has a size, it can translate a colour into its own kind of pixel, it can take a *span*, and it can be told that a picture is complete. A span is a horizontal run of ready pixels.

What to notice:

- The smallest unit is a run and not a pixel. This one decision removes most of the repeated work. The bounds are checked once for each span, and the address is calculated once.
- There is no "read pixel". Nothing in the program reads the framebuffer back. Memory that is not cached is slow to read, and the renderer keeps its own notes.
- There is no "rotate". The renderer turns the picture and the display never knows.

### Rust note: an associated type

**Looks like** a type alias inside a trait: `type Pixel: Copy + Default;`.

**Really is** a blank that each implementation fills in once. For the Pi's framebuffer `Pixel` is `u16`. For the window on the Mac it is `u32`, as that has 32 bits for each pixel. Code that says `D::Pixel` means "whatever kind of pixel the display `D` has". The words after the colon are conditions: a pixel can be copied like a number, and it has a default value.

**Without it** you would have to choose one format for all displays and convert in the innermost loop. The other way is to write `Display<Pixel>` with a parameter. Then one type could be a display for several formats at once, and each use would have to say which one it means.

**Also used in** the standard library, all the time: `Iterator` has `type Item`.

Outside its tests, the project has five types that implement the trait: the framebuffer of the Pi, a canvas in memory and a window on the Mac, and two for measurements, of which one throws all pixels away. That last one is how the project finds out how much time the calculation takes without the memory.

## The fast way: copying a span

This is the whole of `write_span` on the Pi:

[`crates/vts-kernel/src/display.rs`, lines 72 to 91](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/display.rs#L72-L91)

```rust
fn write_span(&mut self, x: u32, y: u32, pixels: &[u16]) {
    // The renderer keeps spans on the screen; clip anyway, as the
    // writes below are raw.
    if y >= self.fb.height() || x >= self.fb.width() {
        return;
    }
    let n = pixels.len().min((self.fb.width() - x) as usize);
    // This runs for each line of each cell, and overflow checks here
    // made a full redraw 20 % slower. After the test above no sum can
    // wrap: the pixel is inside the buffer, which fb::init checked.
    let line = y.wrapping_mul(self.fb.pitch()) as usize;
    let at = (self.fb.base().wrapping_add(line)).wrapping_add(x as usize * 2);
    // SAFETY: x < width, y < height and x + n <= width, and fb::init
    // checked that pitch >= width * 2, so all n pixels are inside the
    // buffer the firmware allocated for us; `at` is 2-byte aligned
    // (the buffer is 16-byte aligned, pitch and x * 2 are even). The
    // framebuffer is normal non-cacheable memory (see mmu.rs), so plain
    // stores reach it, and nothing else in the program reads it.
    unsafe { copy_span(self.copy, at as *mut u8, pixels.as_ptr().cast(), n * 2) }
}
```

First it clips: a span that starts outside is dropped, and one that is too long is cut. Then it calculates the address, once. Then it copies.

### Rust note: `wrapping_mul` as a promise

**Looks like** the programmer wants numbers to wrap round from the largest value to zero.

**Really is** the opposite: a note that they cannot. The kernel is built with overflow checks. Every `*` and `+` is followed by a test and stops the machine if the result does not fit. `write_span` runs up to 32 times for each character, and the comment records the price: the checks made a complete redraw 20 % slower. After the clipping no sum can overflow any more, so the checks can only cost. `wrapping_mul` and `wrapping_add` are arithmetic without the check.

**Without it** the choice would be between the slower code and switching the checks off for a whole crate.

**Also used in** counters that are meant to wrap, such as serial numbers. Read the comment to see which of the two meanings applies.

The copying itself is one more function further on, and it is short:

[`crates/vts-kernel/src/cpu.rs`, lines 81 to 102](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/cpu.rs#L81-L102)

```rust
pub(crate) unsafe fn copy_bursts(dst: *mut u8, src: *const u8, len: usize) {
    debug_assert!(dst as usize % 4 == 0 && src as usize % 4 == 0 && len.is_multiple_of(BURST));
    let (mut d, mut s) = (dst, src);
    let end = src.wrapping_add(len);
    while s != end {
        // SAFETY: the caller's contract covers the 32 bytes at `s` and
        // `d`; both are word aligned, as LDM and STM need. The registers in
        // the lists are declared as clobbered, so `s` and `d` live in
        // others.
        unsafe {
            asm!(
                "ldm {s}!, {{r0, r1, r2, r3, r4, r5, r8, r10}}",
                "stm {d}!, {{r0, r1, r2, r3, r4, r5, r8, r10}}",
                s = inout(reg) s,
                d = inout(reg) d,
                out("r0") _, out("r1") _, out("r2") _, out("r3") _,
                out("r4") _, out("r5") _, out("r8") _, out("r10") _,
                options(nostack, preserves_flags),
            );
        }
    }
}
```

This is assembly language inside Rust, which chapter 5 introduced. `ldm` means "load multiple": it reads 32 bytes from the address in `s` into eight registers. `stm`, "store multiple", writes the eight registers to the address in `d`. The exclamation mark moves the address on by 32. So two instructions do what would otherwise be sixteen.

The lines below the two instructions are the contract with the compiler:

- `inout(reg) s` says: put `s` into a register of your choice, and take the changed value back.
- `out("r0") _` says: this register is overwritten and I do not want the result. The compiler will keep nothing of value there. Forget one of these lines, and the program fails somewhere else entirely, whenever the compiler had something in that register.
- `options(nostack, preserves_flags)` says what the code leaves alone.
- `{{` stands for a real brace. ARM assembly puts lists of registers in braces, and a single `{` would begin a placeholder such as `{s}`.

The function is `unsafe`, and its comment lists what the caller must guarantee: both addresses are multiples of 4, the length is a multiple of 32, and the two areas are valid and do not overlap. The caller, `copy_span`, tests the first one and gives this function only whole blocks of 32 bytes. What is left over goes through the ordinary copy function, and so does everything if one of the addresses is not a multiple of 4. It is `unsafe` as well and passes the last condition on, to `write_span`. There the clipping proves that the target is inside the framebuffer, so `write_span` is the safe boundary.

### Hardware note: why eight words at once

**Looks like** saving a few instructions.

**Really is** a matter of how the processor talks to memory. The framebuffer is not cached, so every store must leave the processor. Stores wait in a queue called the *write buffer*. The [ARM1176JZF-S Technical Reference Manual](https://developer.arm.com/documentation/ddi0301/h/) (DDI 0301H, section 7.6) describes it as a set of addresses and a set of data words, and says that for a sequence of words it keeps one address together with the size of the store multiple. Eight words in one `stm` thus need one address entry instead of eight. The same holds on the way out: a single `str` is a transfer of its own (section 8.5.24), while a store of eight words to a 32-byte boundary goes out as one *burst*, one address followed by four transfers of 64 bits (section 8.5.31). To any other address it is split into two.

**Without it** the same bytes take about four times as long. The project measured the rates into the framebuffer on the board (["Event loop and robustness"](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L101)):

| Stores | MB per second |
| --- | --- |
| 16 bits at a time | 176 |
| 32 bits at a time | 253 |
| 8 words at a time | 1,018 |

**Also used in** clearing large areas of memory at start-up (`clear_bursts`).

Would it help to make the framebuffer cached? The project considered it and measured. Section 6.6 of the same manual says, below Table 6-3, that the processor "does not support Inner Allocate on Write": a store to an address that is not in the cache does not bring it into the cache. So the pixels would go to the write buffer all the same. Stores to cached memory that was not in the cache reached 177, 253 and 1,204 MB per second: no gain for single stores, and about 18 % for eight words at a time. In return, the kernel would have to push the cache out to memory after each picture. The framebuffer stays uncached.

### When is a picture finished?

Stores that wait in the write buffer are not in memory yet. So the trait has `present`, and on the Pi it is one line:

[`crates/vts-kernel/src/display.rs`, lines 93 to 96](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/display.rs#L93-L96)

```rust
fn present(&mut self) {
    // Drain the write buffer, so the frame is in memory for the GPU.
    cpu::dsb();
}
```

`dsb` is the *data synchronisation barrier* of [chapter 7](07-memory-and-caches.md): the processor goes on only when all earlier stores have arrived.

A sharp reader may object. `write_volatile` was needed for single pixels, and here the pixels are copied with ordinary stores. Could the compiler not drop them, as nobody reads them? There are two answers. The burst copy is assembly, which the compiler does not take apart. The rest is protected by the barrier: it is an `asm!` block without the option `nomem`. The [Rust Reference](https://doc.rust-lang.org/reference/inline-assembly.html) defines that option as "does not read from or write to any memory accessible outside of the assembly code". As it is missing, the compiler must allow for the possibility that the block reads the framebuffer, and so the stores before it have to be made.

## Why it is done this way

**Why 16 bits for a pixel?** The panel has 1536 * 2048 pixels, about 3.1 million. With 16 bits a picture is 6 MiB, with 32 bits 12 MiB, and each redraw would have to move twice as much. For text the difference in colour is hardly visible.

**Why not let the GPU draw?** The chip has a 3D unit, and using it is a project of its own. Stores to memory were enough to reach the goal.

**What is absent.** The framebuffer code knows nothing of characters, and nothing here knows what a terminal is.

## Common misreadings

**"The kernel sends the picture to the display."** It does not. It writes to memory, and the GPU reads that memory in its own rhythm.

**"`write_volatile` makes the pixel arrive."** It only makes sure that the compiler issues the store. When the value reaches memory is a matter for the write buffer and for the barrier.

**"Uncached memory is always the slow choice."** For reading, yes. For writing on this processor the difference is small, and it saves the work of cleaning the cache.

**"The width in the message is the width of a row."** The width counts visible pixels. The pitch is the distance between rows.

## In larger systems

On a desktop computer, programs do not see the framebuffer. They draw into buffers of their own, a *compositor* puts the windows together, and a driver switches the display to the finished picture during the pause between two frames. We leave out all of it: there is one program, and its picture fills the screen.

## The rest of the area

| Module | What it does |
| --- | --- |
| [`crates/vts-kernel/src/surface.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/surface.rs) | A view of the framebuffer that turns coordinates by 0, 90, 180 or 270 degrees, one pixel at a time. The boot log, the crash report and the tests draw through it. |
| [`crates/vts-kernel/src/edid.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/edid.rs) | Asks the firmware for the *EDID*, blocks of 128 bytes in which a display describes itself. |
| [`crates/vts-board/src/edid.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/edid.rs) | Takes an EDID apart: maker, name, and up to 40 modes. The data come from outside, so every index is checked, and a test damages an EDID at random many times over. |
| [`crates/vts-kernel/src/demo.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/demo.rs) | The display test (`vts.run=display-test`): five screens in four rotations, with patterns for sharpness and the list of modes from the EDID. |
| [`crates/vts-kernel/src/pan.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/pan.rs) | An experiment (`vts.run=pan-test`) that moves the visible part of a wide framebuffer. It led to the two pages of chapter 14. |
| [`crates/vts-kernel/src/fbbench.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/fbbench.rs) | The measurements (`vts.run=fb-bench`) behind the table of store rates, and complete redraws into memory, into nothing and into the framebuffer. |

## Summary

- The framebuffer is memory. The GPU reads it all the time and turns it into the HDMI signal.
- A pixel is 16 bits, RGB565. Its address is base plus y times pitch plus x times two.
- The firmware grants the framebuffer. The kernel checks every number in the answer, and the private fields of `Framebuffer` carry the proof onwards.
- Drawing is fast if it works on runs of pixels: one check, one address, eight words for each store.

## Try it

- Pixels in memory: [lab 10](labs/10-cells-pixels-letters.md), step 4.

**1.** A buffer has a pitch of 8192 bytes. What does the kernel write, and to which offset, to set pixel (3, 2) to pure green?

<details>
<summary>Answer</summary>

Offset 2 * 8192 + 3 * 2 = 16,390. Pure green has all six green bits set and nothing else: `0x07E0`.

</details>

**2.** The glyph has rows of 16 bits, and the text is drawn at 0 degrees with the font of 16 by 32. How many `stm` instructions does one row of a letter need? How many with the font of 8 by 16?

<details>
<summary>Answer</summary>

16 pixels of 2 bytes are 32 bytes: one `stm`. With the small font a row is 16 bytes, which is less than one step of `copy_bursts`, so the ordinary copy function does all of it.

</details>

**3.** Why would it be a mistake to make the field `pitch` of `Framebuffer` public?

<details>
<summary>Answer</summary>

Any code could then change it, and a `Framebuffer` would no longer prove that its rows lie inside the allocated memory. `put` and `write_span` rely on that in their `unsafe` blocks. They would be safe functions that can write anywhere.

</details>

Next: a letter is many pixels in the right places, and [chapter 12b](12b-fonts.md) shows where its shape comes from.
