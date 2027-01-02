# 25. Testing a machine that is not there

The program runs on a board that few readers have, with a screen, a keyboard, a card and a network that no script can touch. And yet most of it can be tested on an ordinary Mac. This chapter shows how, and it is equally interested in the other question: what does a green test *not* tell you? Whoever does not know this will one day look for a fault in the wrong place.

**You need:** [chapter 2](02-code-map.md) (the seams between crates), [chapter 9](09-faults-and-watchdog.md) (faults and their reports), [chapter 18b](18b-saving-safely.md) (the order of writes). **Code:** [`Makefile`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/Makefile), [`vts-tools/src/suite.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite.rs), [`vts-tools/src/qemu.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/qemu.rs), and the `tests` folders of the crates.

## The question

Most errors of such a program show only when something rare happens: a cable is pulled, a block is not stored, two events come in the wrong order. How do you make rare things happen, thousands of times, without a board?

## The idea

### A flight simulator

Pilots practise the failure of an engine in a simulator. Nobody would switch off a real engine for that. The simulator is good for everything that depends on *decisions*: which lever, in which order. It is bad for everything that depends on the *aircraft*: whether the lever is stiff, how much it shakes. So there are also flights.

Tests work in the same way. The nearer a test is to the real thing, the slower and rarer it is, and the harder it is to make things go wrong on purpose. The further away it is, the more cases it can try, and the less it knows about the real thing.

### Six levels

The diagram has the cheapest level at the top. An error that is found further up saves work further down.

```mermaid
flowchart TD
  a["Compiler, lints:<br/>every build"] --> b["Tests of the<br/>crates on the<br/>Mac, with<br/>simulated<br/>devices"]
  b --> c["Random input<br/>and damage:<br/>thousands<br/>of cases"]
  c --> d["Miri:<br/>memory rules of<br/>the unsafe forks"]
  d --> e["The real kernel<br/>in QEMU, an<br/>emulated<br/>Raspberry Pi"]
  e --> f["The board:<br/>real chips,<br/>real time"]
```

This table is the heart of the chapter. Read above all the last column.

| Level | Finds | Cannot find |
| --- | --- | --- |
| Compiler and lints | wrong types, dangling references, forgotten cases, `unsafe` without a reason | wrong decisions with the right types |
| Tests with simulated devices | mistakes in the logic, unhandled errors, missing deadlines | a device that behaves differently from what the author of the simulation believed |
| Random input and damage | panics, endless loops, cases nobody thought of | wrong results that look plausible, unless there is something to compare with |
| Miri | wrong use of memory in unsafe Rust | anything in C, in assembly, at the hardware |
| QEMU | errors of start-up, page tables, interrupts, and of the crates working together | the board's timing; the LAN9512 chip, which QEMU does not have; peculiarities of the real chips |
| The board | all that | the same error twice, on request |

## Level 1: the compiler as the first test

You have seen its messages in many chapters. Two things are added by the project.

The first is a long list of *lints*, checks for code that is allowed but suspicious, in [`Cargo.toml`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/Cargo.toml#L61-L132). While you work they are warnings. In `make quick` they are errors. An exception has to be written down with its reason:

[`crates/vts-kernel/src/mainloop.rs`, lines 429 to 430](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L429-L430)

```rust
    #[expect(clippy::expect_used, reason = "main calls this once")]
    let buffers = take_buffers().expect("main loop runs once");
```

`#[expect]` has an advantage over the better known `#[allow]`: if the reason goes away, because the code has changed, the compiler says so.

The second is `const { assert!(...) }`, a check that is calculated during the build ([chapter 5b](05b-rust-at-compile-time.md)). If it fails, there is no program.

## Level 2: simulated devices

`make test` runs the tests of all crates but the kernel on the Mac. The interesting ones have a simulated counterpart: a card, a USB bus with devices, an SSH server, a disk.

A simulation is only as useful as its faults. The simulated card has a list of them. This is its beginning:

[`crates/vts-sd/tests/sim/mod.rs`, lines 20 to 37](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sd/tests/sim/mod.rs#L20-L37)

```rust
/// What goes wrong, and when.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fault {
    Nothing,
    /// The first `n` reads break off at their second block.
    BadChecksums(u32),
    /// The same, but the card stays silent.
    Silence(u32),
    /// Gone in the middle of the next read.
    PulledOut,
    /// Never powered up.
    NotReady,
    /// This command gets no answer.
    NoAnswer(u32),
    /// Its answer has a bad checksum.
    BadAnswer(u32),
    /// The controller never ends a reset.
    StuckReset,
```

Each test takes a fault, starts the driver, and lets time pass. Time is a number that the test increases. So a deadline of 1.5 seconds takes no time at all.

What does such a test ask? Not only "does the right error come?" but also "does *anything* come?" A loop with an upper limit around the driver turns "it hangs" into a failed test.

### Two promises that a test can hold you to

The simulated controller checks something more. The trait `Regs` has a function that waits, and its comment says "at most 6 µs". The simulation takes it at its word:

[`crates/vts-sd/tests/sim/mod.rs`, lines 429 to 431](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sd/tests/sim/mod.rs#L429-L431)

```rust
    fn wait_us(&mut self, us: u32) {
        assert!(us <= 6, "{us} us is a long wait");
    }
```

And the test for files on the card counts the work in each poll, so that no step can secretly become a large one:

[`crates/vts-files/tests/files.rs`, lines 284 to 299](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-files/tests/files.rs#L284-L299)

```rust
    loop {
        let before = {
            let card = t.slot.0.borrow();
            (card.log.len(), card.written.len())
        };
        let over = t.step();
        let card = t.slot.0.borrow();
        assert!(card.log.len() - before.0 <= 1);
        assert!(card.written.len() - before.1 <= 1);
        polls += 1;
        if over.is_some() {
            break;
        }
    }
    assert!(polls > 200, "{polls}");
}
```

Rules like "nothing may wait" are written in the project's documents. Here they are written in such a way that a violation is noticed.

### Rust note: an allocator that spies

The contents of a key file must not stay in memory after use. How do you test that something is *not* there?

[`crates/vts-files/tests/files.rs`, lines 49 to 63](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-files/tests/files.rs#L49-L63)

```rust
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        if WATCHING.get() {
            // SAFETY: the block is still ours, and was all zeros at first.
            let block = unsafe { std::slice::from_raw_parts(at, layout.size()) };
            if block.windows(8).any(|w| w == SECRET) {
                LEFT.set(LEFT.get() + 1);
            }
        }
        // SAFETY: the caller's contract; the block came from there.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static WATCH: Watch = Watch;
```

**Looks like** a replacement for the memory management.

**Really is** a guard at the exit. In Rust, the allocator is a value that a program can choose, with `#[global_allocator]`. This one passes everything on to the system. But before a block is given back, it searches it for the eight letters of the secret in the test file. Every buffer that somebody has forgotten to wipe is caught, however deep in a library it was made.

**Without it** a test could look only at the buffers that its author thought of.

**Also used in** the tests of the SSH session for its key files. In the kernel, the same attribute installs the heap ([chapter 10](10-heap.md)).

What it cannot see is the stack, and memory that is still in use. For that there is the search in the emulator, below.

## Level 3: rare things by the thousand

### Every place where it can break

If a sequence has 19 writes, then there are 20 moments at which the power can go. So *try all of them*. [Chapter 18b](18b-saving-safely.md) shows this test. The same idea is used for a disk on which each write fails in turn. For a card that is pulled out during a save, the test takes every fifth poll.

When the number of cases is small enough to try them all, this is better than chance. You need not hope to hit the bad one.

### Chance, with a memory

For damaged volumes there are too many cases. Here the test throws dice: it changes a few bytes on a good volume and then tries to save.

[`crates/vts-fat/tests/write.rs`, lines 770 to 800](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-fat/tests/write.rs#L770-L800)

```rust
    for scenario in 0..count {
        let mut r = Rand(scenario);
        let mut d = good.clone();
        for _ in 0..=r.below(6) {
            let block = blocks[r.below(blocks.len() as u32) as usize];
            let value = match r.below(2) {
                0 => special[r.below(special.len() as u32) as usize],
                _ => r.below(256) as u8,
            };
            // The layout stays, or the test could not tell what is out of bounds.
            if block != START && block != 0 {
                d.put(block, r.below(BLOCK as u32) as usize, &[value]);
            }
        }
        // ...
        let _ = v.remove(path);
        assert!(
            v.disk().disk.reads < 60_000,
            "{} reads",
            v.disk().disk.reads
        );
        assert!(v.disk().log.len() < 200);
```

What to notice:

- `Rand(scenario)` is a small generator that starts from the number of the scenario. The dice are therefore the same each time. When a run fails, anybody can run it again and see the same failure.
- Some values are chosen more often: `0`, `0xe5`, `0xff`. They have a meaning in the format, and pure chance would seldom hit them.
- The test does not know what the right answer is on a damaged disk. It asks for less: no panic, no more than 60,000 reads, and *if* `save` says "saved", then the file must be there.

It tries 1,000 scenarios. `VTS_SCENARIOS=100000` in front of the command makes it try more. The forks for SSH and the network have similar tests with broken packets, and the USB logic has a device that answers at random.

### Coverage

`make coverage` shows which lines the tests on the Mac have *never* run. The script says about itself what must be known about this number: "It says what no test reaches, not that the rest is right."

## Level 4: Miri

Safe Rust cannot misuse memory. Unsafe Rust can, and then a test may pass by luck. [*Miri*](https://github.com/rust-lang/miri) is an interpreter that belongs to the Rust project. It runs a program and checks each step against the rules for unsafe code. Is this memory still allocated? Has it been given a value? Is the address aligned? Where a processor would carry on in silence, Miri reports an error.

It is slow (one random session of the terminal takes about ten seconds, says the script), and it can run neither C nor access to hardware. So [`scripts/miri.sh`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/scripts/miri.sh) uses it where it counts: for the forks with unsafe code, and for the terminal that is built on two of them. Crates with `#![forbid(unsafe_code)]` do not need it. The brief says that it found one mistake, in a helper of the tests.

## Level 5: the real kernel in an emulator

*QEMU* is a program that imitates a whole computer. It has an imitation of the Raspberry Pi 1. `make qemu` builds the kernel and starts it there, dozens of times.

What runs is the complete kernel, the same file that can be put on a card for the board: the start-up in assembly, the page tables, the interrupts, the driver for USB. (A release is another file, built without the tests. See the end of this chapter.) Whatever the crates' tests could only believe about each other is now true or not.

### No firmware

On the board, the firmware loads the kernel and passes it the command line. In QEMU nobody does. So the tool plays the firmware:

[`crates/vts-tools/src/qemu.rs`, lines 62 to 70](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/qemu.rs#L62-L70)

```rust
    let mut command = Command::new(PROGRAM);
    command.args(["-M", "raspi1ap", "-bios"]).arg(image);
    // b 0x8000
    command.args(["-device", "loader,data=0xea001ffe,data-len=4,addr=0x0"]);
    command.args([
        "-device",
        &format!("loader,file={},addr=0x100,force-raw=on", tags.display()),
    ]);
    Ok(command)
```

QEMU's machine starts at address 0. There the tool puts a single instruction, `0xea001ffe`, which is a jump to `0x8000`, where the kernel lies. At address `0x100` it puts a list with the command line, in the format that the firmware would use ([chapter 6](06-power-on.md)).

### A test is a conversation

A test starts the machine, listens to the serial line and compares what comes with a list of patterns. This is a deliberate fault with the report that is expected:

[`crates/vts-tools/src/suite/faults.rs`, lines 19 to 25](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite/faults.rs#L19-L25)

```rust
    (
        "null-write",
        &[
            r"\*\*\* data abort",
            r"write to 0x00000000: permission fault \(page\)",
        ],
    ),
```

The kernel is started with `vts.fault=null-write`, writes to address 0, and must report a data abort at exactly this address, for exactly this reason. Twelve such faults are tried. This tests the error message itself, which nobody would otherwise check until it is needed.

Steps can be added: "when this text appears, press a key". The key press goes to QEMU's control channel, and from there to an emulated USB keyboard. For the network tests, the tool plays a small network of its own, with an address server and a router. For each connection it starts a real OpenSSH server on the Mac.

### Tests that end in the middle

[`crates/vts-tools/src/suite/cards.rs`, lines 342 to 345](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite/cards.rs#L342-L345)

```rust
    for found in [nothing, some] {
        check(&t.boot(&boot(at))?, &[found])?;
        good_volume()?;
    }
```

The boot in this loop ends as soon as the text "at save" appears, in other words while files are being saved. QEMU is stopped without warning. Then `fsck_msdos`, the repair program of macOS, looks at the card. The next boot must find a whole file. It is the same question as in the test with the list of writes, asked of the whole system.

### Searching the memory

After the test of a login, the tool has QEMU copy the *entire* memory of the machine to a file. In it, it searches for the passphrase and the key, in pieces of eight bytes ([`crates/vts-tools/src/suite.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite.rs#L358-L394)). None may be there. First it searches for something that must be there, because a test that looks into an empty file would always be content.

### What time is it in the emulator?

QEMU's clock normally follows that of the Mac. If the Mac is busy, the emulated machine gets less done in the same time, and phases look too long. Then a budget is exceeded that is fine on the board. For some tests of the main loop, therefore, the clock is replaced:

[`crates/vts-tools/src/suite.rs`, lines 29 to 36](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite.rs#L29-L36)

```rust
/// QEMU's clock goes on while this computer does something else, so a few overruns say
/// nothing. The board tests check the budgets.
const MAIN_LOOP: &str = r"main loop: render avg \d+ max \d+ us \(\d+ runs, \d overruns\)";
/// With this option the clock counts instructions instead (1,000 are 1 us), so there must be
/// none. Not for tests with work on the SD card: the loop then asks the controller all the time
/// instead of sleeping, which takes minutes (`cards::sd_write_in_time` counts differently). Nor for the hang test, which gets no reset.
const COUNTED: [&str; 2] = ["-icount", "shift=0"];
const IN_TIME: &str = r"main loop: render avg \d+ max \d+ us \(\d+ runs, 0 overruns\)";
```

With `-icount`, time passes with the number of instructions. 1,000 instructions are one microsecond, on any computer, however busy. Now a test can demand *zero* overruns.

> [!WARNING]
> Neither of the two clocks is that of the board. With the counted clock every instruction takes the same time. On the real processor, an instruction that finds its data in the cache is much faster than one that has to wait for the memory. QEMU's numbers are good for comparing two versions of the code. They do not say whether the terminal is fast enough.

Work on the SD card needs a trick. While a file is being saved, the loop asks the controller all the time, and with 1,000 instructions for each microsecond the test would take minutes. So the test [`sd-write-in-time`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite/cards.rs#L371-L392) counts 250 instructions as one microsecond (`-icount shift=2`), and demands that the loop, the renderer and the card keep their times. The other test of saving, `sd-write`, does not demand it, as a busy computer would make it fail.

A third test, [`frame-starts`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite/boots.rs#L84-L96), asks whether each frame of the loop begins at most 16 ms after the one before. It adds `sleep=off`, so that the emulated clock does not wait for the Mac while the kernel sleeps.

### What QEMU does not have

- The network chip of the board, the LAN9512. The tests use another USB network adapter, which QEMU offers. So the code for the real chip is tested only with a simulation of our own, and on the board.
- A watchdog that can be relied on. QEMU 11.1 resets the machine as soon as the watchdog is armed, says a comment in [`crates/vts-tools/src/qemu.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/qemu.rs#L7-L8), so all tests switch it off. Version 11.2.0 waits about 2 seconds, as [lab 7](labs/07-faults-on-purpose.md) shows, and after 0.2.0 the tests leave the watchdog armed ([issue #279](https://github.com/jankkhvej/vts1176/issues/279)).
- The board's caches. The kernel's log shows that the emulated processor even reports other sizes, 64 KiB and 4 KiB in place of 16 KiB each. Do not take a run in QEMU as evidence that a barrier or a cache operation is right. [Chapter 7](07-memory-and-caches.md) shows why they matter on the board.

## Level 6: the board

The project's brief has the reports: which board, which card, what was measured, what remained open. Even here, much runs by itself. [`vts-tools board`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/board.rs#L1-L20) offers itself as an SSH host. The terminal logs in, and a program examines it *through the session*: it writes text, asks for the position of the cursor, and measures how long the answer takes. The serial log supplies the budgets and overruns.

Some things need a person: pulling a cable, looking at the picture, pressing a key.

An error that is found here is worth a second thought: could it have been found further up, if a simulation knew this fault?

## One idea, several levels

The safe save is a good example of how the levels support each other.

| Question | Answered by |
| --- | --- |
| Is the order of the writes right at each moment? | the list of writes, on the Mac |
| Does the version in small steps write the same as the one that waits? | a comparison in the tests of `vts-files` |
| Do other systems understand the result? | `fsck_msdos` on images of cards |
| Does it work with the main loop, the driver and interrupts? | QEMU, stopped in the middle of a save |
| Does it work with a real card? | the board, with six power cuts and one card pulled out |

No row can take the place of another. The first is the only one that is complete, and the last is the only one that is real.

## Why it is done this way

**Why no test service in the cloud?** All checks run on the developer's computer, with `make check` before each merge. The brief gives the reason: the build needs macOS on ARM and one exact version of a compiler for the C code. Only the check for security reports runs daily on GitHub ([chapter 26](26-build-and-release.md)).

**Why test programs in Rust and not in a script language?** The tools for QEMU are a crate without dependencies. It is built with the same compiler. Apart from QEMU it needs only programs that macOS brings along, such as `sshd` and `fsck_msdos`.

**Why are the test functions in the kernel at all?** Deliberate faults and speed tests are part of the kernel, behind the feature `tests`. The kernel of a release is built without them. So that this kernel is tested, too, `make qemu-release` runs the 34 of the 61 cases that do not need them. One more asks for a test and expects the answer "this is a release, without tests".

## Common misreadings

**"It runs in QEMU, so it runs on the board."** That is likely for logic and start-up. For timing, caches and the network chip it says nothing.

**"95 % coverage means 95 % right."** It means that 5 % of the lines have never been run by these tests. Whether the other lines do the right thing depends on what the tests ask.

**"A test that fails now and then is a bad test."** Perhaps. But first ask what it depends on. If it is the load of the computer, the cause is known. If it is chance without a recorded seed, nobody can find out.

**"Safe Rust does not need tests."** The compiler knows nothing about what the program is for. The order of the writes in a save is as safe as any other in the eyes of the compiler.

## In larger systems

Large projects can test on many real devices at once. Many use *fuzzers*, tools that feed a program with pseudo-random input. Some also watch which code the input reaches, and steer towards new places. This project does not use one. Our random tests do not learn, but they need no further tools and give the same result everywhere.

## The rest of the area

| Module | What it does |
| --- | --- |
| `suite/boots.rs`, `suite/usb.rs`, `suite/ssh.rs`, `suite/setup.rs`, `suite/cards.rs`, `suite/faults.rs` | The test cases of [`vts-tools/src/suite.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite.rs), by subject. |
| [`vts-tools/src/lan.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/lan.rs) | The small network behind the emulated adapter. |
| [`vts-tools/src/sshd.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/sshd.rs) | Starts the OpenSSH server with temporary keys. |
| [`vts-tools/src/probe.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/probe.rs) | The program that examines the terminal through a session. |
| [`vts-tools/src/pattern.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/pattern.rs) | A small language for the patterns in expected texts. |
| [`vts-tools/src/card.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/card.rs) | Makes images of cards with the tools of macOS, and reads them with the same tools. |
| [`vts-tools/src/temp.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/temp.rs), [`vts-tools/src/command.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/command.rs) | Temporary folders and calls of other programs. |

## Summary

- Each level finds what the others cannot. Know the last column of the table.
- Simulated devices exist for the sake of their faults.
- Try all cases if you can. Otherwise use chance with a recorded number.
- Rules such as "nothing waits" become reliable when a test counts.
- QEMU runs the real kernel, but not on real time and not with the real network chip.

## Try it

- The first tests: the crates, and one boot in QEMU: [lab 1](labs/01-tools-and-tests.md), steps 1 to 3; [lab 5](labs/05-first-boot.md), step 1.
- A deliberate fault, and the way from its address to the line in the code: [lab 7](labs/07-faults-on-purpose.md), steps 1 and 5.
- Take a safeguard away and see which level notices: [lab 17](labs/17-break-the-machine.md), steps 1 to 6.

1. A colleague forgets the barrier between two devices ([chapter 7](07-memory-and-caches.md)). Which levels can notice?
2. Why do the dice of the random test start from the number of the scenario, and not from the clock?
3. In the driver of the card, somebody exchanges two bits of a register. All tests with the simulated card still pass. How can that be?
4. A phase takes 4 ms in QEMU with the counted clock. What do you know about the board?

<details>
<summary>Answers</summary>

1. Count only on the board, and perhaps only sometimes. Then the note in the code and a second pair of eyes are worth more than any test.
2. The same number gives the same damage again, on any computer. With the clock, a failure could not be repeated, and nobody could check a repair.
3. The simulated controller uses the same constants as the driver, from `vts_sd::regs`. If two bits are exchanged there, both sides change together and still agree with each other. QEMU has a controller written by others, so it has a good chance to notice.
4. That it executes about 4 million instructions. On the board it may take longer or shorter, depending on the caches and the memory. You can compare it with the number of yesterday.

</details>

Next: from tested code to a file that others can trust. [Chapter 26](26-build-and-release.md).
