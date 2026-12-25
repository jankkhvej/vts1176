# Lab 11. Escape sequences and two pictures

**Goal:** send escape sequences to the terminal on your own computer, and then break the rule that keeps its picture right.

**You need:** [lab 1](01-tools-and-tests.md). **Chapters:** [13](../13-escape-sequences-and-grid.md), [14](../14-renderer.md). **Wait:** a minute.

The desktop program runs a script and saves the screen as a picture (`.png`) and as text (`.txt`). No window opens. In these scripts the arguments of `run` are separated by spaces.

## Steps

**1. Colours and styles.** Write `../work/red.vts`:

```text
run /usr/bin/printf \033[31mA\033[0mB\033[1;4mC\033[0m
wait 300
snap red
```

```sh
cargo run -q -p vts-desktop -- --script ../work/red.vts --out ../work/out --cols 20 --rows 4 --font 8x16
cat ../work/out/red.txt
open ../work/out/red.png
```

```text
ABC



-- cursor 3,0
```

**2. The last column.** The screen is 20 columns wide. Send 20 digits, then 21, with the line

```text
run /usr/bin/printf 12345678901234567890
```

in the script. Predict the position of the cursor first.

```text
12345678901234567890



-- cursor 19,0
```

```text
12345678901234567890
1


-- cursor 1,1
```

**3. Change a colour after the text has been written.** Colour 1 is red. This prints a red `A`, and then says that colour 1 is green from now on:

```text
run /usr/bin/printf \033[31mA\033]4;1;#00ff00\007
```

Will the `A` that is already there change? Look at the picture.

**4. A panel on its side.** Run step 1 again with `--rotate 270` at the end of the command. The picture is now 64 pixels wide and 160 high, instead of 160 and 64.

**5. Two pictures.** Write `../work/damage.vts`:

```text
run /bin/cat
wait 300
send abc
wait 300
snap before
send defghijklmnopqrstuvwxyz
wait 300
snap after
```

At each `snap`, the program compares two pictures: the one on which only changes were drawn, and one that was drawn again completely.

```sh
cargo run -q -p vts-desktop -- --script ../work/damage.vts --out ../work/out --cols 20 --rows 4 --font 8x16
echo $?
```

```text
0
```

**6. Forget to report a change.** In [`crates/vts-alacritty/src/term/mod.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-alacritty/src/term/mod.rs#L1088-L1096), the engine is about to go to the next line, because the last column is full. Delete line 1093, which reports the text of the old line as changed:

```diff
         // goes back to the first column of the same line, and the text before it was not reported.
-        self.damage_cursor();
```

Run the command of step 5 again:

```text
vts-desktop: ../work/damage.vts:8: snap: the incrementally drawn screen differs from a full redraw (see after-live.png)
```

`after.txt` has all 26 letters. `after-live.png` does not:

![A black terminal screen with two lines of text. The first line ends after the letters a to d. The letters e to t are missing. The second line shows u to z and the cursor.](images/missing-damage.png)

**7. Ask the tests as well.**

```sh
cargo test --locked --no-fail-fast -p vts-alacritty -p vts-term -p vts-core
```

```text
...
---- tests::text_that_wraps_on_the_last_line_is_damage stdout ----
...
assertion `left == right` failed
  left: [(2, 0, 3)]
 right: [(2, 0, 5)]
...
```

**8. Break the other side.** Run `git restore .`, and delete line 515 of [`crates/vts-core/src/render.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/render.rs#L508-L520), `self.shadow[i + k] = cells[k];`. With it the renderer remembers what it has drawn. Predict: is the picture wrong now? Run the command of step 5, and then `cargo test --locked -p vts-core render`.

## What to notice

- In step 2 the cursor stays *on* the last letter after 20 digits. The line break comes only with the next one. [Chapter 13](../13-escape-sequences-and-grid.md#the-last-column) explains this rule.
- In step 3 the `A` turns green. The cell in the engine's grid holds "colour 1", not "red". Only the renderer's copy has red, green and blue.
- In step 6 the terminal knows the right text. Only the message "columns 4 to 19 are new" was lost, so nobody drew them. On a real screen the letters would appear later, as if by chance, when something else redraws that line. Such mistakes are hard to find by looking.
- In step 8 the picture is right, and step 5 finds nothing. The renderer has forgotten what is on the screen, so it draws too much. Four tests notice. One of them counts the rows that were written: 8 in place of 2. Another one uses two pages, as the kernel does, and there the picture is wrong as well.

## If it fails

- **Quotation marks appear on the screen:** there is no shell that would remove them. Leave them out of the script.
- **The text file is empty:** `wait 300` was too short for a busy computer. Take 1000.

## Clean up

```sh
git restore .
```

Next: [lab 12](12-keyboard-on-the-bus.md).
