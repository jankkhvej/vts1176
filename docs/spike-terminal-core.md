# Spike: terminal state engine (MVP step 2.3)

_19 Dec 2026. Decision: the no_std fork of `alacritty_terminal` 0.26
(`crates/vts-alacritty`), driven by `vte` 0.15. `avt` 0.21 was compared and
not selected._

## Setup

Both engines ran in the desktop harness behind the same small interface
(`vts_core::screen::Screen`: feed bytes, read cells and cursor, key modes,
answers to host queries). A harness mode fed one program's output to both at
once and listed every cell that differed (character and resolved colours).
Inputs:

- vttest 2.7 (20251205): menus 1 (cursor movement), 2 (screen features),
  3 (character sets), 6 (terminal reports) and 8 (insert/delete).
- vim, less and macOS `top` on an 80x24 grid.
- A generated 9 MB stream (256 colours, Polish and Ukrainian text, screen
  clears) and a 40 MB single SGR sequence (`CSI 1;1;1;...m`).
- Unit tests: the same byte streams whole and split one byte per read.

Where the engines disagreed, the expected result was taken from the DEC
manuals (vt100.net) or worked out from the bytes vttest sent.

## Results

| Check | alacritty fork | avt |
| --- | --- | --- |
| vim, less, top | identical screens | identical screens |
| DECCOLM (`CSI ? 3 l`): VT220 manual says the screen is erased and the cursor homed | yes | ignored, old screen stays |
| DECSC/DECRC keep the character set (vttest 2, save/restore cursor) | yes | lost: line drawing turns into `q` |
| DEC Special Graphics 0x5F (blank) | blank | `_` |
| SGR 8 (concealed) | yes | not supported |
| CUU/CUD stop at the scroll region margins (VT100 User Guide) | **no** in 0.26.0 and master; fixed in our fork | yes |
| CUU/CUD in origin mode (DECOM) | **double offset** upstream; fixed in our fork | yes |
| RI at the top margin (vttest 2, soft scroll down) | yes | wrong lines |
| Answers DA1, DA2, DSR, colour and size queries | yes, built in | no; our adapter answered DA1, DA2, DSR 5/6 |
| Input | bytes | text only; our adapter decoded UTF-8 across reads |
| Mouse reporting, kitty keyboard protocol, OSC 52, OSC 8, underline styles (milestones 1, 3, 9) | present (source search only) | not present (source search only) |
| Throughput on the Mac, 9 MB stream | about 220 MB/s | about 200 MB/s |
| Peak heap, 128x48 with 1,000 lines of scrollback | 5.5 MB | 2.6 MB |
| 40 MB SGR sequence | bounded (2.4 MB) | bounded (0.3 MB) |
| Parser buffers | OSC 1 KB, 32 params, fixed | OSC 1 KB |
| Crates added | vte, arrayvec, memchr, bitflags, cursor-icon, log, unicode-width, base64 | unicode-width |
| Our code to maintain | about 7,000 lines of fork | none beyond an adapter |

Both build for `armv6-none-eabihf` with `core` and `alloc` only.

## Why the fork

It needed one fix (vertical moves and the scroll region) where avt needed
several, it answers host queries itself, and it already has the pieces the
later milestones need (mouse, kitty keyboard, clipboard, hyperlinks). The
cost is a larger crate tree and about twice the memory, both acceptable on a
256 MB board, and a fork to keep in step with upstream.

## Changes in the fork after the decision

- DECSCNM (`CSI ? 5 h/l`, reverse video for the whole screen) is kept as a
  terminal mode in the fork, answered by DECRQM and cleared by RIS. As in
  xterm, it swaps the default foreground and background; explicit colours
  stay. Upstream alacritty decided not to support it
  (alacritty/alacritty#8897); vttest's "light background" screens need it.
  Switching it marks the whole screen as changed, so the renderer redraws
  every cell.
- Blinking text: SGR 5 and 6 set a `BLINK` cell flag, SGR 25 clears it
  (upstream ignores blink). Slow and rapid blink look the same.
- Known difference kept as is: `vte` 0.15 reads SGR 21 as "not bold"; ECMA-48
  and xterm define it as double underline. `CSI 4:2 m` gives a double
  underline.
- After a run of all vttest menus (24 Dec 2026, issue #169): soft reset
  (DECSTR), the alternate screen modes 47, 1047 and 1048, and DECCOLM only
  after mode 40 has allowed it, as in xterm. `tput init` for
  `xterm-256color` sends `CSI ? 3 l`, which cleared the screen. When it is
  allowed, DECCOLM still only clears the screen and resets the margins; the
  width stays. Upstream does that without mode 40.

## Running vttest in the harness

The harness grid does not change width on DECCOLM, so vttest must be told
the real geometry, `LINESxMIN.MAX` columns. For the default 128x48 window:
`vttest 48x128.128`; with `--cols 80 --rows 24`: `vttest 24x80.80`. With
vttest's default `24x80.132` the 132-column screens of menu 1 are drawn
wrongly, and the bottom `+` line of the 80-column frame lands too far to the
right: vttest never asks for the size and counts on a right margin at column
80. The same is true on the board.

The harness can also run vttest without a window: `vts-desktop --script
crates/vts-desktop/scripts/vttest-1-2.vts --out DIR` types the menu choices
and RETURNs and saves every screen of menus 1 and 2 as text and PNG. Add
`--rotate 90` (or 180, 270) to check screen rotation. While the script runs
the screen is also drawn incrementally, as in the main loop, and each
snapshot fails if that picture differs from a full redraw.

## Follow-ups

- Synchronized updates (mode 2026) are processed at once, not buffered. Done
  24 Dec 2026: the kernel's main loop draws no new picture until the update
  ends (see the brief); the harness does not wait for it.
- Everything linked into `kernel.img` must be read in full. Done 20 Dec
  2026: vte (now forked into `crates/vts-vte`), memchr, arrayvec, bitflags,
  cursor-icon, log, unicode-width, base64 and the alacritty fork were
  reviewed in full (`supply-chain/audits.toml`, issue #20).
- Memory on the Pi and the code size of the engine: measured on the armv6
  build, see the brief (Memory pressure).
