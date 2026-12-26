# Lab 12. Keyboard on the bus

**Goal:** connect a keyboard to the imitated board, type on it in two languages, pull it out while a key is held, and let thousands of dishonest devices attack the driver.

**You need:** [lab 2](02-inside-the-kernel-image.md). **Chapters:** [15](../15-usb.md), [16](../16-usb-host-driver.md), [17](../17-keyboard.md). **Wait:** a minute, and more for the last step.

## Steps

**1. Boot with a keyboard** on the first port. `vts.keylog=on` writes every key into the log, which only works when no host is set.

```sh
scripts/run-qemu.sh --cmdline "vts.run=demo vts.keylog=on vts.layouts=ua,pl" -device usb-kbd,usb_version=2,port=1 -display cocoa
```

```text
...
keyboard: layouts ua pl, gui-space switches
...
usb: root port device 1, 0627:0001, high speed: keyboard
usb: root port device 1: lights 0x00
...
```

**2. Type.** Open the monitor with Ctrl+A, then C. Its command `sendkey` presses a key and lets it go. Send the keys `g h b d s n`, one after another, and look at the window. Only the first one is shown here:

```text
(qemu) sendkey g
key: 0x0a down, modifiers 0x00
key: 0x0a up, modifiers 0x00
```

The window shows six Cyrillic letters: `привіт`.

**3. Switch the layout, and type two more.** The first command presses the GUI key (Command on a Mac) together with the space bar. In the last one, the right Alt key is held.

```text
(qemu) sendkey meta_l-spc
key: 0xe3 down, modifiers 0x08
key: 0x2c down, modifiers 0x08
key: 0x2c up, modifiers 0x08
key: 0xe3 up, modifiers 0x00
keyboard: layout pl
(qemu) sendkey a
key: 0x04 down, modifiers 0x00
key: 0x04 up, modifiers 0x00
(qemu) sendkey alt_r-a
key: 0xe6 down, modifiers 0x40
key: 0x04 down, modifiers 0x40
key: 0x04 up, modifiers 0x40
key: 0xe6 up, modifiers 0x00
```

The window shows `привітаą`. Leave with `quit`.

**4. Pull the plug while a key is held.** This time the keyboard is behind a hub, and has a name, `k`:

```sh
scripts/run-qemu.sh --cmdline "vts.run=demo vts.keylog=on" -device usb-hub,port=1 -device usb-kbd,id=k,port=1.2
```

In the monitor, hold the key for 4 seconds, and type the second line before they are over:

```text
sendkey a 4000
device_del k
```

Then plug in another keyboard, at another port of the hub:

```text
device_add usb-kbd,id=k2,port=1.5
```

```text
key: 0x04 down, modifiers 0x00
key: 0x04 up, modifiers 0x00
usb: hub 1 port 2 device 2 is gone
usb: hub 1 port 5 device 2, 0627:0001, full speed: keyboard
usb: hub 1 port 5 device 2: lights 0x00
```

**5. Change a layout.** In [`crates/vts-core/src/layout.rs`, lines 235 to 237](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/layout.rs#L235-L237), change `'ę'` to `'é'`. Run `cargo test --locked -p vts-core`:

```text
...
    keyboard::tests::ctrl_and_alt_use_us_positions_on_cyrillic
    layout::tests::polish_letters_on_altgr

test result: FAILED. 143 passed; 2 failed; ...
...
```

Take it back, and change `'π'` two lines above to `'ß'`:

```text
...
test result: ok. 145 passed; 0 failed; ...
...
```

**6. Devices that lie.** This test makes up USB devices that send nonsense, stop answering or vanish. Normally it plays 300 sessions. Let it play 10,000:

```sh
VTS_SESSIONS=10000 cargo test --locked --release -p vts-usb liar -- --nocapture
```

```text
...
10000 sessions, longest wait 1009750 µs: Seen { hubs: 3023, keyboards: 2304, mice: 917, clicks: 5304, networks: 398, behind_it: 2912, deepest: 5, failures: 17191, given_up: 109, keys: 1559150, frames: 26046 }
...
```

## What to notice

- The key that prints `g` on your keyboard is `0x0a` in both layouts. A keyboard sends places, not letters.
- In step 3 the number `0x04` for the key is the same for `a` and `ą`. Only the modifiers differ.
- In step 4 the "up" came although nobody let go of the key. The driver sends it when the keyboard disappears, or the letter would repeat for ever.
- The second keyboard is "device 2" again. The [address was free](../16-usb-host-driver.md#when-a-device-disappears).
- The tests of step 5 know the letters of the Polish alphabet, but not `π` on the key `q`. A green test run says only that nothing broke that somebody had thought of.
- The line of step 6 has more than "passed". It counts what the sessions reached, and the test fails if that is too little. Otherwise a mistake in the test could make it pass without testing anything.

## If it fails

- **No line `usb: ... keyboard`:** compare the option `-device` with step 1, letter by letter.
- **The key log is silent:** `vts.run=demo` or `vts.keylog=on` is missing, or a host is set.
- **`device_del` came too late in step 4:** then you see the "up" before the disappearance and learn nothing. Try a longer time in `sendkey`. If you see neither "down" nor "up", the lines came too fast one after the other, for example because you pasted both.
- **Step 6 with only a few sessions fails:** that is the counter. A few sessions do not reach enough.

## Clean up

```sh
git restore .
```

Next: [lab 13](13-menu-and-settings.md).
