# Lab 10. Cells, pixels, letters

**Goal:** see the three forms in which the terminal handles a picture: a letter as 12 bytes in memory, a letter as a pattern in a font file, and pixels on the screen.

**You need:** [lab 2](02-inside-the-kernel-image.md), [lab 5](05-first-boot.md). **Chapters:** [3](../03-the-machine.md), [12](../12-framebuffer.md), [12b](../12b-fonts.md). **Wait:** a minute.

## Steps

**1. Find the cells.** The renderer keeps a copy of all cells on the screen, called `SHADOW`. Ask the ELF file where it is (`B` and `E` are from [lab 2](02-inside-the-kernel-image.md#steps)):

```sh
$B/llvm-nm -C $E | grep SHADOW
```

```text
0016d2c4 b vts_kernel::mainloop::SHADOW
```

**2. Boot the sample page,** wait until you see it, and open the monitor with Ctrl+A, then C.

```sh
scripts/run-qemu.sh --cmdline "vts.run=demo" -display cocoa
```

**3. Print the first two cells,** 24 bytes. The page begins with `VTS1176`.

```text
(qemu) xp /24xb 0x0016d2c4
0016d2c4: 0x56 0x00 0x00 0x00 0xc0 0xc0 0xc0 0x01
0016d2cc: 0x00 0x00 0x00 0x00 0x54 0x00 0x00 0x00
0016d2d4: 0xc0 0xc0 0xc0 0x01 0x00 0x00 0x00 0x00
```

With the table of [the 12 bytes of a cell](../03-the-machine.md#bytes-that-mean-something-one-cell-of-the-screen), explain each of them. Then look at cell 22. Its address is `0x0016d2c4` + 22 x 12 = `0x0016d3cc`:

```text
(qemu) xp /12xb 0x0016d3cc
0016d3cc: 0x3a 0x00 0x00 0x00 0xc0 0xc0 0xc0 0x00
0016d3d4: 0x00 0x00 0x00 0x00
```

Which character is it? What is different about its style?

**4. Now the pixels.** The log says where the picture is:

```text
main loop: asked for a virtual 640x4096, got 640x2560 at 0x1c100000, window 640x480
```

A row of 640 pixels with 2 bytes each has 1,280 bytes. Row 88 goes through the line of coloured blocks. So the pixel at column `x` is at `0x1c100000` + 88 x 1,280 + 2 x `x`. Print two pixels at each of the columns 0, 24 and 48:

```text
(qemu) xp /2hx 0x1c11b800
1c11b800: 0x0000 0x0000
(qemu) xp /2hx 0x1c11b830
1c11b830: 0xc800 0xc800
(qemu) xp /2hx 0x1c11b860
1c11b860: 0x0660 0x0660
```

Take them apart into [5 bits of red, 6 of green and 5 of blue](../12-framebuffer.md#one-pixel-in-16-bits), and compare with the picture. Leave with `quit`.

**5. Change a letter.** Open `assets/fonts/terminus/ter-u16n.bdf` and find `STARTCHAR A` (line 810). After `BITMAP`, each line is one row of 8 pixels in hexadecimal. Draw it on squared paper. Then give the letter a pointed top, in lines 818 and 819:

```diff
 BITMAP
 00
 00
-3C
-42
+18
+24
 42
```

**6. Look at it.** Write `../work/letter.vts`:

```text
run /usr/bin/printf AAAA-aaaa
wait 300
snap letter
```

```sh
cargo run -q -p vts-desktop -- --script ../work/letter.vts --out ../work/out --cols 12 --rows 2 --font 8x16
open ../work/out/letter.png
```

The desktop program uses the terminal's own engine, renderer and fonts, without a kernel. The four capital letters have a point now.

## What to notice

- `0x56` is `V`, and `c0 c0 c0` is light grey, the colour of the text. The byte after it holds the style: 1 is bold.
- The bytes of the *character* say nothing about how it looks, and the pixels say nothing about which character it was. Only the font connects them, and only in one direction.
- `0xc800` is `11001 000000 00000`: 25 of 31 parts of red, and nothing else.
- You did not build a kernel to see the new letter. The font is a part of the program, and `cargo` noticed that its file had changed.

## If it fails

- **Other bytes at the address of `SHADOW`:** the running kernel and the ELF file are not from the same build, or the page was not there yet.
- **All pixels are 0:** the kernel has [two pages](../14-renderer.md#never-show-half-a-picture) and shows one at a time. Add 1,280 x 1,280 = `0x190000` to the address, and try again.
- **The letter has not changed:** there are several font files. The size `8x16` uses `ter-u16n.bdf`.

## Clean up

```sh
git restore .
```

Next: [lab 11](11-escape-sequences.md).
