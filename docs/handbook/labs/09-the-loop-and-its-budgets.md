# Lab 9. The loop and its budgets

**Goal:** read the report that the main loop writes about itself, then cut one of its budgets and see how it divides the work differently.

**You need:** [lab 2](02-inside-the-kernel-image.md). **Chapter:** [11](../11-main-loop.md). **Wait:** a few minutes.

> [!IMPORTANT]
> These numbers say nothing about the real board. Here the clock of the machine is made to count instructions: 1,000 instructions are one microsecond. This makes the runs comparable with each other, and with nothing else.

## Steps

**1. Boot with the counted clock,** and wait for about 40 seconds. After its first page, the demonstration prints lines of text.

```sh
scripts/run-qemu.sh --cmdline "vts.run=demo" -icount shift=0
```

**2. Find the reports.** There is one every 5 seconds, as one very long line. Here it is broken into pieces, and shortened:

```text
main loop: render avg 854 max 1773 us (18 runs, 0 overruns), full redraw 4939 us, ...
  parser avg 2 max 11 us, 1 KB/s (0 overruns, waited in 0 frames), ...
  frame work avg 263 max 1774 us (0 overruns);
  usb and keys avg 0 max 1 us (0 overruns), 0 keyboard(s), 0 usb interrupts;
  network avg 0 max 1 us (0 overruns);
  text on the display after avg 23634 max 50624 us;
  heap 520 KB, 0 lines trimmed, 0 flashes, 0 timer overflows, 0 log drops, 0 answers dropped
```

**3. Match each part with a phase** in the picture of [one frame](../11-main-loop.md#one-frame-from-start-to-end). Then find all counters that should be 0. What would each of them mean if it were not?

**4. Give the renderer an eighth of its budget.** In [`crates/vts-kernel/src/mainloop.rs`, line 63](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/mainloop.rs#L60-L64):

```diff
-const RENDER_BUDGET_US: u32 = 8_000;
+const RENDER_BUDGET_US: u32 = 1_000;
```

**5. Predict:** will the average, the maximum and the number of runs rise or fall? Then build, boot and wait again.

```sh
scripts/build-kernel.sh
scripts/run-qemu.sh --cmdline "vts.run=demo" -icount shift=0
```

```text
...
main loop: 640x480 framebuffer, rotation 0, 80x30 cells of 8x16, frame 16 ms, budgets render 1 ms, parser 5 ms, copy bursts
...
main loop: render avg 769 max 1011 us (20 runs, 0 overruns), ...
...
main loop: render avg 733 max 1012 us (21 runs, 0 overruns), ...
```

| Budget | Average | Maximum | Runs in the report |
| --- | --- | --- | --- |
| 8 ms, two reports | 810, 854 | 1,311, 1,773 | 19, 18 |
| 1 ms, two reports | 769, 733 | 1,011, 1,012 | 20, 21 |

## What to notice

- With the small budget, the maximum stays close to 1,000. The renderer stopped, and finished the picture in the next frame. That is why there are more runs. Nothing was left out.
- It goes a little over 1,000, because the renderer looks at the clock only [between pieces of its work](../14-renderer.md#stopping-in-time).
- `0 overruns`, although the maximum is above the budget. The loop counts an overrun only when it is more than 1 ms late, see [chapter 11](../11-main-loop.md#is-the-promise-kept).
- In each run, the first report with lines of text shows a much larger maximum: 4,880 with the big budget, 4,659 with the small one. Here the page gives way to the lines, and more has to be drawn than usual. The small budget is exceeded, because the parser waits while a picture is unfinished, and [its budget goes to the renderer](../11-main-loop.md#the-brake-the-parser-waits-for-the-renderer). The table leaves these reports out.

## If it fails

- **Very large numbers and overruns:** `-icount shift=0` is missing. Then the clock is that of your computer, and every other program on it disturbs the measurement.
- **`budgets render 8 ms` in the second run:** the kernel was not built again.

## Clean up

```sh
git restore .
scripts/build-kernel.sh
```

Next: [lab 10](10-cells-pixels-letters.md).
