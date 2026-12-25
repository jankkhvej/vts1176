# Lab 14. Card and files

**Goal:** find a file on an SD card with nothing but a hexadecimal viewer, watch a save write by write, and count how often a job is asked to go on.

**You need:** [lab 1](01-tools-and-tests.md). **Chapters:** [18](../18-sd-and-fat.md), [18b](../18b-saving-safely.md), [19](../19-async-without-a-runtime.md). **Wait:** a minute.

## Steps

**1. Make an image of a card with one file.**

```sh
mkdir -p ../work/card-files
cat > ../work/card-files/terminal.toml <<'END'
# My terminal
[host]
name = "box.example" # in the cellar
user = "me"
END
cargo run -q -p vts-tools -- card ../work/card.img ../work/card-files 64
```

Everything that follows is a chain of numbers, each of which leads to the next. All of them have the smallest byte first. If a number differs on your computer, calculate with yours.

**2. The partition table** is at byte 446 of the first block.

```sh
xxd -s 446 -l 66 ../work/card.img
```

```text
000001be: 0001 0100 0bfe ffff 3f00 0000 a1ff 0100  ........?.......
...
000001fe: 55aa                                     U.
```

`3f 00 00 00` at the ninth byte is the block where the volume begins: 63.

**3. The first block of the volume** is at 63 x 512 = 32,256.

```sh
xxd -s $((63 * 512)) -l 64 ../work/card.img
```

```text
00007e00: eb58 9042 5344 2020 342e 3400 0201 2000  .X.BSD  4.4... .
00007e10: 0200 0000 00f8 0000 2000 1000 3f00 0000  ........ ...?...
00007e20: a1ff 0100 f003 0000 0000 0000 0200 0000  ................
00007e30: 0100 0600 0000 0000 0000 0000 0000 0000  ................
```

| Bytes | Value | Meaning |
| --- | --- | --- |
| 13 | `01` | blocks in a cluster: 1 |
| 14, 15 | `20 00` | blocks before the first FAT: 32 |
| 16 | `02` | number of FATs: 2 |
| 36 to 39 | `f0 03 00 00` | blocks in one FAT: 1,008 |
| 44 to 47 | `02 00 00 00` | first cluster of the root directory: 2 |

So the clusters begin at block 63 + 32 + 2 x 1,008 = 2,111, and the first one there has the number 2.

**4. The root directory.** It is in cluster 2, so it starts at block 2,111. Each record has 32 bytes.

```sh
xxd -s $((2111 * 512)) -l 224 ../work/card.img
```

```text
...
00107e60: 4174 0065 0072 006d 0069 000f 00ee 6e00  At.e.r.m.i....n.
00107e70: 6100 6c00 2e00 7400 6f00 0000 6d00 6c00  a.l...t.o...m.l.
00107e80: 5445 524d 494e 7e33 544f 4d20 0098 286b  TERMIN~3TOM ..(k
00107e90: 995d 995d 0000 286b 995d 0f00 4600 0000  .].]..(k.]..F...
...
```

The two lines at `00107e80` are the record of our file. Bytes 26 and 27 are `0f 00`: it begins in cluster 15. Bytes 28 to 31 are its size: `46 00 00 00`, which is 70 bytes. The record before it holds the long name. The short name in yours may have another number, because macOS writes files of its own as well.

**5. The FAT** says what follows cluster 15. Each entry has 4 bytes.

```sh
xxd -s $(((63 + 32) * 512 + 15 * 4)) -l 4 ../work/card.img
```

```text
0000be3c: ffff ff0f                                ....
```

This is the mark for "last cluster". The file has only one.

**6. The file.** Cluster 15 is block 2,111 + (15 - 2) x 1 = 2,124.

```sh
xxd -s $((2124 * 512)) -l 80 ../work/card.img
```

```text
00109800: 2320 4d79 2074 6572 6d69 6e61 6c0a 5b68  # My terminal.[h
00109810: 6f73 745d 0a6e 616d 6520 3d20 2262 6f78  ost].name = "box
...
```

**7. Watch a save.** Append this test to `crates/vts-fat/tests/write.rs`. It saves `new` over `old`, and the simulated disk notes every write. Then it looks at the disk as it would be if the power went after each of them.

```rust
// not in the project
#[test]
fn my_writes() {
    let one = save(&with_info(&root()), NAME, b"old", true);
    let mut v = volume(one.clone());
    v.save(NAME, b"new", true).unwrap();
    let log = v.disk().log.clone();
    let mut now = one;
    for (i, (block, data)) in log.iter().enumerate() {
        now.blocks.insert(*block, *data);
        let text = |name| files(&now).get(name).map(|b| String::from_utf8_lossy(b).into_owned());
        println!("{} block {block:6}  {:?}  {:?}", i + 1, text(NAME), text(BAK));
    }
}
```

```sh
cargo test --locked -p vts-fat --test write my_writes -- --nocapture
```

```text
...
1 block 141187  Some("old")  Some("")
2 block   1193  Some("old")  Some("")
3 block     95  Some("old")  Some("")
4 block    642  Some("old")  Some("")
5 block 141187  Some("new")  Some("")
6 block 141187  Some("new")  Some("old")
...
```

**8. Give each write its name:** directory, contents, first FAT, second FAT. Compare with [the table in chapter 18b](../18b-saving-safely.md#one-save-write-by-write). What happens if you exchange two of them is a part of [lab 17](17-break-the-machine.md).

**9. A card with a bad contact.** Append this to `crates/vts-sd/tests/card.rs`. The first reads break off with a wrong checksum:

```rust
// not in the project
#[test]
fn my_bad_card() {
    for bad in 0..6 {
        let mut card = Card::new(Kind::High, Fault::BadChecksums(bad));
        let (mut sd, mut now, _) = start(&mut card);
        let before = now;
        let mut buf = [0; 3 * BLOCK];
        sd.read(5, buf.len(), now).unwrap();
        let status = run(&mut sd, &mut now, &mut buf);
        println!("{bad} bad: {status:?}, repeated {}, {} us", sd.repeated, now - before);
    }
}
```

```sh
cargo test --locked -p vts-sd my_bad -- --nocapture
```

```text
...
0 bad: Ready, repeated 0, 70 us
1 bad: Ready, repeated 1, 170 us
2 bad: Ready, repeated 2, 270 us
3 bad: Failed(Checksum), repeated 2, 310 us
4 bad: Failed(Checksum), repeated 2, 310 us
5 bad: Failed(Checksum), repeated 2, 310 us
...
```

The time is that of the simulation. More faults to try are in [`enum Fault`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/tests/sim/mod.rs#L20-L24).

**10. Poll a job by hand.** A save is an `async` job, and nobody runs it but the caller. Append to `crates/vts-files/tests/files.rs`:

```rust
// not in the project
#[test]
fn my_polls() {
    for len in [100, 1000, 9000] {
        let mut t = Test::new(&disk());
        t.start(save(&content(len))).unwrap();
        let mut polls = 1;
        while t.step().is_none() {
            polls += 1;
        }
        println!("{len} bytes: {polls} polls, {} writes", t.written().len());
    }
}
```

```sh
cargo test --locked -p vts-files my_polls -- --nocapture
```

```text
...
100 bytes: 1958 polls, 4 writes
1000 bytes: 1968 polls, 5 writes
9000 bytes: 2512 polls, 53 writes
...
```

## What to notice

- In steps 2 to 6 you did what the driver does, and each number could have been wrong. That is why the code [checks every one of them](../18-sd-and-fat.md#the-file-system-from-blocks-to-names).
- In step 7 the third column changes in one write, from `old` to `new`. At no moment is there half a file.
- In step 9 three attempts are the limit. The driver neither gives up at once nor tries for ever.
- In step 10 even the smallest save needs almost 2,000 polls. Between any two of them, the main loop could draw a picture or handle a key.

## If it fails

- **Your numbers in steps 2 to 6 lead nowhere:** check the order of the bytes. `f0 03` is `0x03f0`, not `0xf003`.
- **The `card` tool reports an error from `hdiutil` or `diskutil`:** look with `diskutil list` for a disk image that is still attached.

## Clean up

```sh
git restore .
rm -r ../work/card.img ../work/card-files
```

Next: [lab 15](15-network-and-ssh.md).
