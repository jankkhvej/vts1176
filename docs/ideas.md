# Ideas

Ideas that are not part of the MVP or the planned milestones. Each one is kept
short. An idea moves into `brief.md` only when it is decided.

## Period look for the DEC compatibility modes

When a VT52, VT100 or VT220 mode is active (milestone 5 in the brief), the
terminal can show the original text grid (for example 80x24 or 132x24) centred
on the screen, with a frame image of the terminal in the free area.

- The panel is 4:3 like the CRTs of the time, so a frame photo fits its
  proportions.
- The frame is drawn once when the mode is switched on; the renderer only ever
  touches text cells, so it costs nothing per frame.
- Almost everything it needs exists for other reasons: a grid smaller than the
  screen (the 80x24 layout), files from the SD card, and a PNG decoder (kitty
  graphics, milestone 6). New work is only drawing the image and a small table
  of models and grid sizes.
- Frame images are loaded from the SD card. Only frames we draw ourselves, or
  that carry a licence on the allowlist, are bundled. No logos.
- Kept simple: the text grid is centred in the frame with a built-in font. No
  CRT effects (glow, scanlines, curvature) computed per pixel; at most a static
  overlay drawn once.
- Grid sizes other than VT100/VT220 (80x24, 132x24) must be checked against the
  manufacturers' manuals before they are used.

## Screen savers

Optional, instead of plain blanking, before the power-saving timeout switches
the HDMI signal off.

- Classic, cheap ones that touch few pixels per frame: starfield, bouncing
  text, slowly drawn lines, falling characters. Full-screen effects cost too
  much on the Pi 1 until caches and DMA are in use.
- Own designs only; no recreations of screen savers from other products.
- A saver runs in the render phase with the same time budget; the keyboard
  phase still runs first, and any key ends the saver without reaching the host.
- On an IPS LCD a saver is decoration, not burn-in protection. Power saving
  (blank, then HDMI off) is in the MVP; savers are not.

