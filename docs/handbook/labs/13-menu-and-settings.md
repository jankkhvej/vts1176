# Lab 13. Menu and settings

**Goal:** change a setting in the real menu without a board, look at what it did to the file, and give the kernel a file full of mistakes.

**You need:** [lab 2](02-inside-the-kernel-image.md). **Chapter:** [24](../24-settings-and-menu.md). **Wait:** a minute.

## Steps

**1. Make a directory that plays the SD card,** with a settings file:

```sh
mkdir -p ../work/card
cat > ../work/card/terminal.toml <<'END'
# My terminal
[host]
name = "box.example" # in the cellar
user = "me"
END
```

**2. Open the menu.** It runs in your own terminal window, which should have at least 80 columns and 30 rows:

```sh
cargo run -q -p vts-setup --example menu -- ../work/card
```

**3. Change the host.** The menu starts on "Save and close", so Enter would end it at once. Press Tab to go to the host, then Enter to edit it. Ctrl+U clears the line. Type `pi.example` and press Enter. Press Home to go back to the top, and Enter to save.

**4. Compare the file with its backup.**

```sh
ls ../work/card
diff ../work/card/terminal.toml.bak ../work/card/terminal.toml
```

```text
terminal.toml
terminal.toml.bak
3c3
< name = "box.example" # in the cellar
---
> name = "pi.example" # in the cellar
```

**5. A file with mistakes.** Make a second directory:

```sh
mkdir -p ../work/wrong
cat > ../work/wrong/terminal.toml <<'END'
[host]
nmae = "host.example"
user = "user"
[terminal]
rotation = 90
font = "8x15"
[keyboard]
layouts = ["us"]
END
```

Find the mistakes yourself first. What will the terminal do about each of them?

**6. Make an image of an SD card from it.** The project's tool uses macOS's own programs for that. The image is a file of 64 MB; it is attached for a moment and removed again.

```sh
cargo run -q -p vts-tools -- card ../work/wrong.img ../work/wrong 64
```

**7. Boot with this card.**

```sh
scripts/run-qemu.sh --cmdline "vts.layouts=pl,ua" -drive if=sd,format=raw,file=../work/wrong.img
```

```text
...
sd: SDSC QEMU!, 64 MB, 25000 kHz, ready in 5 ms, boot signature found
settings: terminal.toml, 110 bytes, 3 problem(s)
settings: terminal.toml, line 2: unknown setting: host.nmae
settings: terminal.toml, line 6: this value is not possible, the default is used: terminal.font
settings: terminal.toml: a setting is missing: host.name
keyboard: layouts pl ua, gui-space switches
main loop: 640x480 framebuffer, rotation 90, 60x40 cells of 8x16, ...
ssh: NoHost
self-test: Settings Keyboard Adapter
...
```

**8. Forget a translation.** In [`crates/vts-core/src/strings.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/strings.rs#L597-L603), delete line 602 of the Polish texts:

```diff
     connecting: "Łączenie z",
-    name_not_found: "Nie znaleziono adresu dla",
     could_not_connect: "Host nie odpowiada.",
```

```sh
cargo check --locked -p vts-core
```

```text
error[E0063]: missing field `name_not_found` in initializer of `Strings`
   --> crates/vts-core/src/strings.rs:597:21
    |
597 | const PL: Strings = Strings {
    |                     ^^^^^^^ missing `name_not_found`
...
```

## What to notice

- In step 4 only the value changed. The comment is still there, and so is the spacing. The menu [changes the bytes of the value](../24-settings-and-menu.md#finding-and-changing-a-value) and does not write the file anew.
- In step 7 one spelling mistake makes two messages: a setting that nobody knows, and one that is missing.
- The settings that were right count: the picture is rotated by 90 degrees. The keyboard layouts come from the command line, which goes first.
- The terminal does not refuse to start. A screen that is rotated and has the wrong font can still show what is wrong.
- In step 8 the languages are values of one struct. A missing text is a missing field, so there is nothing to test.

## If it fails

- **The menu closes at once:** you pressed Enter before Tab.
- **The menu looks broken:** make the window larger, and start it again.
- **The `card` tool reports an error from `hdiutil` or `diskutil`:** look with `diskutil list` for a disk image that is still attached.

## Clean up

```sh
git restore .
rm -r ../work/card ../work/wrong ../work/wrong.img
```

Next: [lab 14](14-card-and-files.md).
