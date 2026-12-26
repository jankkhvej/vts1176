# 18. The SD card and FAT32

The settings, the SSH keys, the list of known hosts and the terminal's own program are files on an SD card. To read one, this program has to talk to the card, and then find the file among numbered blocks. This chapter covers both. Without a card the terminal still starts, but it knows no host and has to be set up by hand each time.

**You need:** [chapter 3](03-the-machine.md) (registers, bits, polling), [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) (enums, traits), [chapter 11](11-main-loop.md) (why nothing may wait). **Code:** [`vts-sd/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/lib.rs), [`vts-kernel/src/sd.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/sd.rs), [`vts-fat/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/lib.rs). Saving is the subject of [the next chapter](18b-saving-safely.md).

## The question

A card knows nothing about files. It has numbered blocks of 512 bytes, it takes its time, and it can be pulled out at any moment. How do we get from there to "the contents of `terminal.toml`", without ever waiting?

## The idea

### A shop with one counter

An SD card is a small computer that serves one customer at a time. You hand in a slip with a number and one argument: "17, block 2048". This is a *command*, written CMD17. The card answers on one wire that it has understood. A moment later the goods come over four other wires, 512 bytes at a time, with a checksum.

You do not stand at the counter until the goods arrive. You note "slip 17 handed in, answer not here yet", go away, and look again later. When the answer is there, you note "waiting for the goods". This note is the *state*, and code that is written in this way is a *state machine*: at each look it compares the world with its note, does at most one small thing, and changes the note.

### Files are a list of links

A *file system* turns blocks into files. This one is called *FAT32*. It is old and widespread. The computers that people have can read our card, and the firmware of the Raspberry Pi can, too.

FAT32 joins neighbouring blocks into *clusters*, for example 4 blocks to one cluster of 2 KiB. A file occupies a number of clusters, which need not be neighbours. A large table, the *file allocation table* (FAT), has one entry of 32 bits for each cluster. It says which cluster comes next in the same file. So a file is a linked list, and all the links are kept in one place.

A *directory* is a file, too. Its contents are records of 32 bytes. Each has a name, a size in bytes, and the number of the first cluster.

### A worked example

These are the real numbers for a card made by the project's tool, with a `terminal.toml` of 3,000 bytes. Clusters are counted from 2, for historical reasons.

| Where | Content |
| --- | --- |
| directory (cluster 2) | `terminal.toml`, 3,000 bytes, first cluster 3 |
| FAT entry 3 | 4: the file goes on in cluster 4 |
| FAT entry 4 | "end" |
| cluster 3 | bytes 0 to 2,047 |
| cluster 4 | bytes 2,048 to 2,999, then 1,096 bytes that mean nothing |

To read the file you go through the directory until the name fits, and take the number 3. You read cluster 3 and look up entry 3. Then you read cluster 4, look up entry 4, and stop. The size in the directory says how much of the last cluster belongs to the file.

A FAT entry can have these values, according to Microsoft's [FAT specification](reference/sources.md) (page 16):

| Value (lower 28 bits) | Meaning |
| --- | --- |
| `0` | the cluster is free |
| `2` and more | the next cluster |
| `0x0FFFFFF7` | damaged, do not use |
| `0x0FFFFFF8` and above | the end of the file |

## The card: one state machine

The crate `vts-sd` has the driver. A version that waits would be shorter (not in the project):

```rust
fn read_block(&mut self, block: u32, buf: &mut [u8; 512]) {
    self.send_command(17, block);
    while !self.answer_is_here() {}
    while !self.data_is_here() {}
    self.copy_data(buf);
}
```

Each `while` stops the whole terminal, and if the card has been pulled out in this moment, for ever. In the real driver, each of these loops is a state:

[`crates/vts-sd/src/lib.rs`, lines 134 to 153](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/lib.rs#L134-L153)

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Off,
    Ready,
    Failed(Error),
    /// The whole controller is being reset.
    Reset,
    /// The clock was set up; goes on with the step once it runs.
    Clock(Step),
    /// Nothing to do until this time.
    Pause(u64, Step),
    /// The command and data lines are being reset.
    Lines(Step),
    /// The command goes out when the lines are free.
    Issue(Step),
    /// The command is out, the answer not yet in.
    Answer(Step),
    /// Blocks are coming in, or one is going out.
    Data,
}
```

What to notice:

- A state carries what belongs to it. `Pause` has the time at which it ends and the step that follows. `Off` has nothing. There is no way to be in `Off` with a left-over time.
- `Step` is another `enum`, with a name for each command of the start-up and of a transfer. `Answer(Step::Size)` reads as "waiting for the answer to the question about the size".

The following diagram shows how a read goes through the states when all is well.

```mermaid
stateDiagram-v2
  [*] --> Ready
  Ready --> Issue: read is asked for
  Issue --> Answer: lines are free, command sent
  Answer --> Data: the card has understood
  Data --> Data: one block copied
  Data --> Ready: transfer complete
```

The next one shows the ways out of `Answer` and `Data` when something goes wrong.

```mermaid
stateDiagram-v2
  Issue --> Answer: command sent
  Answer --> Lines: error or no answer
  Data --> Lines: error or no data
  Lines --> Issue: stop, ask how the card is, try again
  Answer --> Failed: third failure
  Failed --> Ready: error was told
  Failed --> Off: the card is gone
```

`read` only notes what is wanted:

[`crates/vts-sd/src/lib.rs`, lines 267 to 288](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/lib.rs#L267-L288)

```rust
    pub fn read(&mut self, first: u32, len: usize, now: u64) -> Result<(), Error> {
        if self.state != State::Ready {
        // ...
        if !len.is_multiple_of(BLOCK) || !(1..=MAX_BLOCKS).contains(&count) || !on_card {
            return Err(Error::Range);
        }
        self.transfer = Transfer {
            write: false,
            first,
            count,
            done: 0,
            tries: 1,
        };
        self.issue(Step::Transfer, now);
        Ok(())
    }
```

All work is done by `poll`. This is its form, with some of the states:

[`crates/vts-sd/src/lib.rs`, lines 320 to 373](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/lib.rs#L320-L373)

```rust
    pub fn poll(&mut self, now: u64, buf: &mut [u8]) -> Status {
        match self.state {
            // ...
            State::Pause(until, next) => {
                if now >= until {
                    self.issue(next, now);
                }
                return Status::Busy;
            }
            // ...
            State::Issue(step) => {
                // CMD12 ends a transfer, so it does not wait for one, and a card
                // that stores a block answers CMD13.
                let lines = match step {
                    Step::Stop | Step::Stored | Step::Check => CMD_INHIBIT,
                    _ => CMD_INHIBIT | DAT_INHIBIT,
                };
                if self.regs.read(STATUS) & lines == 0 {
                    self.send(step);
                    self.enter(State::Answer(step), now + ANSWER_US);
                }
            }
            State::Answer(step) => self.answer(step, now),
            State::Data => self.data(buf, now),
        }
```

And its end, which is as important as the rest:

[`crates/vts-sd/src/lib.rs`, lines 374 to 387](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/lib.rs#L374-L387)

```rust
        // Still the same after its time: the deadline moves with each new
        // state and with each block.
        if now >= self.deadline {
            match self.state {
                State::Answer(step) => self.no_answer(step, Error::Timeout, now),
                State::Data => self.recover(Error::Timeout, now),
                State::Reset | State::Clock(_) | State::Lines(_) | State::Issue(_) => {
                    self.give_up(Error::Controller);
                }
                State::Off | State::Ready | State::Failed(_) | State::Pause(..) => {}
            }
        }
        Status::Busy
    }
```

**Every state in which the driver waits has a deadline.** If the card does not answer or send within half a second, the state is left with an error. (The controller's own work has 0.1 s, and the storing of a block 1 s.) This one rule replaces many worries. A card that is pulled out, a card that hangs and a socket with bad contacts all look the same: time is up.

The caller gives the time as an argument. The driver has no clock of its own, so a test can let ten seconds pass in no time.

### Copying a block

[`crates/vts-sd/src/lib.rs`, lines 681 to 692](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/lib.rs#L681-L692)

```rust
        } else if done < count && flags & READ_RDY != 0 {
            // Cleared first: the next block sets it again.
            self.set(INTERRUPT, READ_RDY);
            let at = done * BLOCK;
            let Some(block) = buf.get_mut(at..at + BLOCK) else {
                return self.recover(Error::Range, now);
            };
            for word in block.as_chunks_mut::<4>().0 {
                *word = self.regs.read(DATA).to_le_bytes();
            }
            self.transfer.done += 1;
            self.deadline = now + DATA_US;
```

The controller has a register `DATA`, through which a block is read, 4 bytes at each access. `to_le_bytes` takes the number apart, lowest byte first. The longest work of one poll in a read is this loop: 128 accesses. On the board the longest poll took 23 µs in the project's [reading test](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md?plain=1#L326).

Look at the order. The flag `READ_RDY` says "a block is ready". It is cleared *before* the block is read. As soon as the block has been read, the controller may announce the next one with the same flag. If we cleared it after that, we would delete the news of a block that we have not seen, and wait until the deadline.

`get_mut(at..at + BLOCK)` returns `None` if the caller's buffer is too short. Then the transfer is stopped properly, instead of a panic in the middle of it.

And one thing cannot be seen here: the bytes in the buffer do not count yet. A wrong checksum may be reported after the data. Only the status `Ready` says that all of it is right.

### Hardware note: the pause after each write

[`crates/vts-sd/src/lib.rs`, lines 404 to 409](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/lib.rs#L404-L409)

```rust
    /// Two writes within two card clocks can get lost in this controller,
    /// so there is a pause after each.
    fn set(&mut self, at: usize, value: u32) {
        self.regs.write(at, value);
        self.regs.wait_us(self.gap_us);
    }
```

**Looks like** a leftover from somebody's debugging.

**Really is** a peculiarity of this chip's controller. It can lose a write that follows another within two clocks of the card. Clocks of the *card*: at 400 kHz that is 5 µs, an eternity for the processor. The [datasheet](https://datasheets.raspberrypi.com/bcm2835/bcm2835-peripherals.pdf) (chapter 5) does not mention it. The comment at the top of the file names FreeBSD's driver as the source.

**Without it** a command could, for example, go out with the argument of the last one.

**Also used in:** this is the only place in the driver that waits, and the trait `Regs` limits it to 6 µs.

## Getting to know a card

After power-on, the controller does not know what is in the slot. The start-up is a conversation. The commands and their order are part of the SD standard ([simplified specification 3.01](reference/sources.md), chapter 4).

```mermaid
sequenceDiagram
  participant D as Driver
  participant C as Card
  Note over D,C: clock 400 kHz, one data line
  D->>C: CMD0, everybody go to idle
  D->>C: CMD8, do you know version 2?
  C-->>D: the same pattern back, or silence from an old card
  loop up to 1.5 s, every 5 ms
    D->>C: CMD55 and ACMD41, are you powered up?
    C-->>D: not yet, or yes and I am high capacity
  end
  D->>C: CMD2, CMD3, who are you, and what is your address?
  D->>C: CMD9, how large are you?
  D->>C: CMD7, you are selected
  D->>C: CMD55 and ACMD42, then CMD55 and ACMD6, use four data lines
  Note over D,C: clock 25 MHz, four data lines
  D->>C: CMD16, blocks of 512 bytes
```

Three details in the code deserve a look.

**Silence is an answer.** Cards from before version 2 of the standard do not know CMD8 and say nothing. So a missing answer to CMD8 means "old card, go on". A missing answer to the CMD55 that follows means "no card". A missing answer later means "it was there, and now it is not". [`no_answer`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/lib.rs#L629-L650) makes these distinctions.

**The same argument means two things.** To a card of high capacity (SDHC and SDXC) the address of a read is the number of a *block*. To an old one (SDSC) it is the number of a *byte*. With the wrong choice, a read could succeed and deliver data from the wrong place. That is also why the driver refuses an old card that claims to be larger than 4 GiB. Its byte addresses would not fit into 32 bits, and a write would go to a wrong block.

**Slowly at first.** The clock begins at 400 kHz, because the standard allows no more until the card is identified. 25 MHz follows later. The card in the project's test was ready 30 ms after the start.

## When something goes wrong

A transfer that fails is not given up at once. `recover` resets the lines, sends CMD12 ("stop"), asks for the card's state with CMD13, and tries the transfer again, three times in all. Each repetition is counted. The tests for the card write this number to the log.

The kernel starts the card at boot, by polling until it is ready. `finish` in [`crates/vts-kernel/src/sd.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/sd.rs#L122-L141) is the loop that waits. It is allowed to, as there is no main loop yet, and it kicks the watchdog in each round. In the main loop the same driver is polled in small portions.

### Rust note: hardware as a parameter

[`crates/vts-sd/src/lib.rs`, lines 40 to 48](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/lib.rs#L40-L48)

```rust
/// Access to the controller.
pub trait Regs {
    /// The register at this offset ([`regs`]).
    fn read(&mut self, at: usize) -> u32;
    /// Write the register at this offset.
    fn write(&mut self, at: usize, value: u32);
    /// Wait for a few microseconds (at most 6).
    fn wait_us(&mut self, us: u32);
}
```

**Looks like** a detour for "read an address".

**Really is** the line between what can be tested on a Mac and what cannot. The driver is a type `Sd<R>`, where `R` is anything that offers these three functions. On the board that is `Emmc`, a struct without any content, whose functions access the real registers:

[`crates/vts-kernel/src/sd.rs`, lines 37 to 47](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/sd.rs#L37-L47)

```rust
pub(crate) struct Emmc;

impl Regs for Emmc {
    fn read(&mut self, at: usize) -> u32 {
        read(EMMC.plus(at))
    }

    fn write(&mut self, at: usize, value: u32) {
        write(EMMC.plus(at), value);
    }

```

A struct without fields takes no memory. The compiler makes a version of the driver for this one `R`, so no table is looked up while the program runs.

In the tests, `R` is [a simulated controller with a card](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/tests/sim/mod.rs#L10-L65), which can be told to misbehave in more than twenty ways: silence, wrong checksums, a card that is pulled out between two blocks, a write after which the card reports that it could not store the block.

**Without it** the error paths would be untested, as no real card fails on request. And as `vts-sd` has the line `#![forbid(unsafe_code)]`, it is certain that all access goes through the trait.

**Also used in** the USB driver ([chapter 15b](15b-usb-controller.md)) and the disk below.

## The file system: from blocks to names

The crate `vts-fat` does not know that there is an SD card. It asks for blocks through a trait of its own, `Blocks`. Its functions are `async`. For this chapter, read `.await` as "here the block is fetched, however long that takes". [Chapter 19](19-async-without-a-runtime.md) explains what is behind it.

### Finding the volume

Block 0 of a card is the *partition table*. It says where on the card the volume begins. `Volume::mount` takes the first partition of type FAT32 that holds a volume, or the whole card if there is no table. The first block of the volume then has the measurements: blocks in a cluster, size and number of the tables, the cluster of the root directory.

Nothing of this is believed. [`layout`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/lib.rs#L517-L582) checks that the parts fit into the volume, that the table is large enough for all clusters, that the root directory exists. All later calculations rest on these numbers, so a lie is caught here.

### One step in a chain

[`crates/vts-fat/src/lib.rs`, lines 447 to 469](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/lib.rs#L447-L469)

```rust
    /// The cluster after this one in its chain, `None` after the last one.
    async fn after(&mut self, cluster: u32) -> Result<Option<u32>, B::Error> {
        self.first_block(cluster)?;
        let block = self.load(self.layout.fat + cluster / 128).await?;
        // The highest four bits mean nothing.
        match long(block, (cluster % 128) as usize * 4) & 0x0fff_ffff {
            0x0fff_fff8.. => Ok(None),
            next => {
                // Free (0), reserved (1), bad or beyond the volume.
                self.first_block(next)?;
                Ok(Some(next))
            }
        }
    }

    /// Where a cluster is on the disk, if there is such a cluster.
    fn first_block(&self, cluster: u32) -> Result<u32, B::Error> {
        let l = &self.layout;
        if !(2..=l.last_cluster).contains(&cluster) {
            return Err(Error::Damaged);
        }
        Ok(l.data + (cluster - 2) * l.blocks_per_cluster)
    }
```

You can follow the example from above: `after(3)` returns `Some(4)`, and `after(4)` returns `None`.

- An entry has 4 bytes, so a block of 512 bytes holds 128. Entry 1,000 is in block 7 of the table, at position 104, because 1,000 = 7 * 128 + 104.
- `& 0x0fff_ffff` cuts off the upper four bits. They are reserved, so nothing may depend on them.
- `0x0fff_fff8..` is a pattern for "this number and everything above".
- `first_block(next)?` is there only for its check. If the entry says "free", "damaged" or a number beyond the volume, the result is `Error::Damaged`. A file with such a link is broken, and it is better to say so than to deliver somebody else's data.

In `first_block` you see the reason for "counted from 2": the subtraction is part of the format.

### Damaged on purpose

What happens if entry 4 says 3? Then the chain is a circle, and a program that follows it never ends. FAT32 cannot rule this out. It can come from a power cut during a careless write, or from somebody who prepares such a card.

The defence is counting. A directory ends with an error after 65,536 records. A file that claims to be larger than the whole volume is refused, and one that is smaller ends with its size, however its chain runs.

But there is a second danger. The volume keeps one block in memory, so that the table is not read again for each step. Some work only follows the links and reads no contents, for example the checks before a save. In a circle of two entries in one block, every look is then answered from memory. The card is never asked, and so the function never gives control back. The whole terminal would stand still until the counting ends it. This is the remedy:

[`crates/vts-fat/src/lib.rs`, lines 471 to 485](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/lib.rs#L471-L485)

```rust
    async fn load(&mut self, block: u32) -> Result<&[u8; BLOCK], B::Error> {
        self.hits += 1;
        if self.cached != Some(block) {
            self.hits = 0;
            // Whatever a failed read leaves behind does not count.
            self.cached = None;
            self.disk.read(block, self.block.expose_mut()).await?;
            self.cached = Some(block);
        } else if self.hits >= HITS {
            self.hits = 0;
            pause().await;
        }
        Ok(self.block.expose())
    }
}
```

After 256 looks at the same block, `pause` gives the others a turn. [Chapter 19](19-async-without-a-runtime.md) shows how. (`self.block` is a `Secret`, a buffer that is wiped when it is dropped, and `expose` gives access to its bytes: see [chapter 21b](21b-secrets-and-randomness.md#secrets-that-vanish).)

### Names

A record has room for 8 characters and 3 more after the dot, in capitals. `terminal.toml` does not fit. FAT32 keeps the real name in additional records *before* that of the file, 13 characters in each, the last part first. Each has a checksum of the short name. A program that does not know long names may delete only the short record. The checksum then shows that the parts left behind are orphans. [`Long`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/name.rs#L60-L128) collects the parts and falls back to the short name if one is missing. Upper and lower case count as the same when a name is looked up.

## Why it is done this way

**Why polling and not interrupts or DMA?** The controller can announce a finished block by interrupt. But a terminal reads a few small files. Polling is less code, there is no sharing of data with a handler, and one step takes microseconds.

**Why blocks of 512 bytes, and one at a time?** One poll must be short. Larger reads of several blocks are possible with one command, and faster: the brief measured 1.6 MB/s in pieces of 512 bytes and 10.7 MB/s in pieces of 64 KB. Still, each poll copies one block at most.

**Why a file system of our own?** The brief [lists two others](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md?plain=1#L160) that were not selected, because a small one covers what is needed. It reads files, removes them, and saves small ones in one special way. It makes no directories and formats no cards.

**What is absent:** no faster modes of the card, no other partition tables, no other file systems.

## Common misreadings

**"FAT is a list of files."** The list of files is the directory. The FAT says which cluster follows which.

**"If the card has answered the command, the data is right."** The answer says that the command was understood. The data has its own checksum and is complete only at `Ready`.

**"A state machine is a complicated way to write a loop."** It is a loop that can be left at any time and continued later. That is the price for not waiting. [Chapter 19](19-async-without-a-runtime.md) shows how the compiler can write such a machine for us.

## In larger systems

An operating system has a general layer for block devices below its file systems, keeps many blocks in memory, reads ahead and sorts writes for speed. All that costs memory, and it changes the order of writes. Here the order is what matters, as the next chapter shows.

## The rest of the area

| Module | What it does |
| --- | --- |
| [`vts-sd/src/regs.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/regs.rs) | Offsets and bits of the controller's registers, and the divider for the clock. |
| [`vts-sd/src/csd.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sd/src/csd.rs) | Takes the card's own description apart: size and product name. |
| [`vts-fat/src/name.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/name.rs) | Reads and writes long names, makes short names such as `TERMIN~1.TOM`. |
| [`vts-kernel/src/sd.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/sd.rs) | Sets up the GPIOs of the card slot, the power and the clock; reads the settings and the seed for the random numbers during the boot; has a speed test. |

## Summary

- The driver is a state machine. Each poll does at most one small step.
- Every state that waits has a deadline, so a card that is pulled out ends in an error and not in a stop.
- The card is asked what it can do. Even silence is an answer.
- A file is a chain of clusters. The directory has the start, the FAT has the links.
- Every number on the card is checked before it is used, and chains cannot run for ever.

## Try it

- A hexadecimal look at a card image: partition table, directory, FAT: [lab 14](labs/14-card-and-files.md), steps 1 to 6.
- The simulated card and its faults: [lab 14](labs/14-card-and-files.md), step 9.

1. The blocks of a volume have 512 bytes, 8 to a cluster. The data area begins at block 10,000. Where does cluster 5 begin?
2. Which block of the FAT has the entry of cluster 300, and at which byte in it?
3. Why does the driver not treat a missing answer to CMD8 as "no card"?
4. A file has the size 5,000 and clusters of 2 KiB, but its chain ends after two clusters. What does `read` return?

<details>
<summary>Answers</summary>

1. At 10,000 + (5 - 2) * 8 = 10,024.
2. 300 = 2 * 128 + 44. So it is in block 2 of the table (counted from 0), at byte 44 * 4 = 176.
3. Old cards do not know this command and stay silent. Whether there is a card shows at the next command, which every card has to answer.
4. `Error::Damaged`, as soon as it gets to the third cluster, which the file needs. At the end of the second, `after` returns `None`, and `ok_or(Error::Damaged)` turns that into the error.

</details>

Next: reading leaves the card as it was. [Writing](18b-saving-safely.md) can be interrupted by a pulled plug at any moment.
