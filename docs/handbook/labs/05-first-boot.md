# Lab 5. First boot

**Goal:** boot the kernel, read its log, take a picture of its screen, and read three device registers by hand.

**You need:** [lab 2](02-inside-the-kernel-image.md), QEMU. **Chapters:** [3](../03-the-machine.md), [6](../06-power-on.md), [8](../08-interrupts-and-time.md). **Wait:** a minute.

## Steps

**1. Boot.**

```sh
scripts/run-qemu.sh -display cocoa
```

A window shows the screen of the imitated board. The serial log appears in your terminal (long lines are cut here):

```text
VTS1176 0.1.2
imprecise aborts: on
memory: ARM 0x0+0x1c000000, GPU 0x1c000000+0x4000000
mmu: on, 3 page table(s), control 0x0085187d
...
heap: 240 MB at 0x1000000..0x10000000, self-test ok (peak 4100 bytes, 0 in use)
Last reset: power-on (no note from the last run)
...
timer: 10 ms sleep took 12955 us, 1 wake-up interrupt(s)
...
cryptography: ok, 48 ms
...
sd: no card (6 ms)
settings: no terminal.toml, using the defaults
usb: DWC2 0x4f54294a, 8 channels, 4096 words of FIFO
keyboard: layouts us uk ua pl, gui-space switches
main loop: asked for a virtual 640x4096, got 640x2560 at 0x1c100000, window 640x480
...
ssh: NoHost
self-test: Card Keyboard Adapter
setup: open by itself
...
```

There is no card, no keyboard and no host, and the terminal says so. It opens its setup menu instead.

**2. Go through the log with chapter 6 open.** Three lines to start with:

| Line | What it tells |
| --- | --- |
| `mmu: on, 3 page table(s)` | From here on every address is translated ([chapter 7](../07-memory-and-caches.md)). |
| `timer: 10 ms sleep took ..., 1 wake-up interrupt(s)` | The kernel slept once as a test, and an interrupt woke it ([chapter 8](../08-interrupts-and-time.md#trust-but-check-first)). |
| `asked for ... 640x4096, got 640x2560` | The kernel asks for a picture memory, and works with what it gets ([chapter 12](../12-framebuffer.md#trust-nothing-that-comes-back)). |

**3. End it:** Ctrl+A, then X. **Boot again, with a page of samples** in place of a host:

```sh
scripts/run-qemu.sh --cmdline "vts.run=demo" -display cocoa
```

On the board, these words stand in the file `cmdline.txt` on the SD card.

![The demonstration page of the terminal: text styles such as bold, italic, underlined and struck through, the 256 colours as coloured blocks, text in Latin, Cyrillic and Greek letters, line drawing characters, and a status line at the bottom.](images/demo-page.png)

**4. Take a picture yourself.** Press Ctrl+A, then C. The prompt `(qemu)` appears. Type:

```text
screendump ../work/demo.png -f png
```

**5. Read registers.** `xp /1wx` prints one word of 32 bits at a physical address. The first register is the low half of the system timer. Ask twice:

```text
(qemu) xp /1wx 0x20003004
20003004: 0x00605ff9
(qemu) xp /1wx 0x20003004
20003004: 0x00668f4b
```

**6. The version of the USB controller:**

```text
(qemu) xp /1wx 0x20980040
20980040: 0x4f54294a
```

**7. The flags of the serial port.** Take the number apart into bits before you read on.

```text
(qemu) xp /1wx 0x20201018
20201018: 0x00000090
```

`0x90` is `1001 0000`. Bits 7 and 4 are set: nothing is left to send, and nothing has been received ([PL011 flag register, chapter 3](../03-the-machine.md#working-with-single-bits)).

**8. Leave:** `quit`.

## What to notice

- In step 5 the difference of the two numbers is the number of microseconds between your two commands. The counter runs without any help from the kernel.
- In step 6 you see the same number as in the log, `usb: DWC2 0x4f54294a`. The kernel read it from the same address. The upper half is the letters `OT` in ASCII, the sign of this kind of controller.
- Reading a register can change something. The data register of the serial port gives each received byte only once. Whoever reads it first takes the byte away from everybody else.

## If it fails

- **No `(qemu)` prompt:** press Ctrl+A, let go, then C.
- **`qemu-system-arm: Failed to load firmware`:** there is no kernel yet. Build it first, see [lab 2](02-inside-the-kernel-image.md).
- **Your numbers differ:** the timer always does. The addresses in the log belong to the unchanged kernel.

## Clean up

Nothing. QEMU keeps nothing between two boots.

Next: [lab 6](06-calculate-then-test.md).
