# 21b. Random numbers, and secrets that vanish

A key is only as good as the randomness from which it was made. And it is only as secret as the memory in which it was left behind. Both problems lie outside the mathematics of the last chapter, and no proof covers them. If this part fails, everything still works. You log in and see your shell, and somebody else can read along.

**You need:** [chapter 21](21-cryptography.md), [chapter 5](05-rust-without-a-system.md) (volatile, panic). **Code:** [`crates/vts-crypto/src/random.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/random.rs), [`crates/vts-crypto/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs), [`crates/vts-board/src/rng.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/rng.rs), [`crates/vts-session/src/seed_file.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-session/src/seed_file.rs).

## The question

How does a machine that does the same thing after each start get numbers that nobody can guess? And how do you erase a value when neither the compiler nor the language promises that there is only one copy?

## The idea

### Three people and one secret number

Three people want to choose a number at random, and none of them trusts the other two. Each writes a number on a piece of paper. All three are put into a machine that makes one number of them, in such a way that every digit of the result depends on every digit of the inputs. If only *one* of the three has chosen in a way that nobody can guess, nobody can guess the result. The other two may even be cheats.

This is the principle of the terminal's random numbers. The machine is a hash function, and the three people are:

| Source | Why it may be good | Why one should not rely on it |
| --- | --- | --- |
| the hardware generator in the chip | made for this purpose, 1,024 bytes in a moment | its inner workings are not published, so nobody outside the maker can check it |
| the moments at which keys are pressed | no person repeats their timing to the microsecond | few at the start; whoever watches the keyboard knows them roughly |
| 32 bytes in a file on the SD card | secret, and different on each card | whoever has the card can read them |

### A stream from one key

The mixed result is a key of 32 bytes. Often more numbers are needed. ChaCha20 makes as much noise from a key as one wants ([chapter 21](21-cryptography.md#stream-cipher-a-secret-noise)). To somebody without the key it looks like chance.

Suppose somebody later gets hold of the memory with the key. Could they calculate all numbers that were given out before? Not if the key is replaced after each use, and the new one is a part of the noise:

```mermaid
flowchart TB
  k1["key 1"] --> n1["noise of ChaCha20"]
  n1 -->|"first 32 bytes"| k2["key 2,<br/>overwrites key 1"]
  n1 -->|"the rest"| o1["numbers for the caller"]
  k2 --> n2["noise"]
  n2 -->|"first 32 bytes"| k3["key 3,<br/>overwrites key 2"]
  n2 -->|"the rest"| o2["more numbers"]
```

From key 3 there is no way back to key 2, since that would mean to undo ChaCha20. This is called *fast key erasure*. (ChaCha20 makes its noise in blocks of 64 bytes. The code takes the new key from the first block and the numbers from the second block on. The rest of the first block is not used.)

## From the hardware to a number

### The device

The hardware generator has three registers that matter: control, status and data. The highest 8 bits of the status say how many words are waiting. The whole driver is this:

[`crates/vts-board/src/rng.rs`, lines 54 to 67](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/rng.rs#L54-L67)

```rust
/// Start the generator, at its normal speed. Numbers come once it has warmed up. `reg` reads a
/// register, or writes it if it gets a value.
pub fn start(mut reg: impl FnMut(usize, Option<u32>) -> u32) {
    reg(STATUS, Some(WARM_UP));
    let ctrl = reg(CTRL, None);
    reg(CTRL, Some(ctrl & !CTRL_2X | CTRL_ENABLE));
}

/// The next random word, or `None` if there is none yet. `reg` as in
/// [`start`].
pub fn next(mut reg: impl FnMut(usize, Option<u32>) -> u32) -> Option<u32> {
    // Bits 31:24 count the words that wait.
    (reg(STATUS, None) >> 24 != 0).then(|| reg(DATA, None))
}
```

The datasheet of the chip does not describe this device. The register values come from the FreeBSD project, as the comment at the start of the file says. There is an option for double speed. The project switches it off, because nobody has documented what it does to the numbers. `reg` is a closure that reads or writes a register. In the kernel it is the real one, in a test an invented one.

The generator needs some time to warm up. So the kernel starts it early in the boot, and collects the numbers later in the network phase, at most 32 words in each round.

### Checked before use

The numbers come in blocks of 1,024 bytes. Each block is examined:

[`crates/vts-crypto/src/random.rs`, lines 261 to 285](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/random.rs#L261-L285)

```rust
/// Look for equal words, for bits that do not change, and for the start of the last block.
fn check(block: &[u8; BLOCK], last: &[u8; REPEAT]) -> Result<(), Fault> {
    if block.windows(REPEAT).step_by(4).any(|w| w == last) {
        return Err(Fault::Repeats);
    }
    let (words, _) = block.as_chunks::<4>();
    let mut pairs = 0;
    for (i, a) in words.iter().enumerate() {
        pairs += words[..i].iter().filter(|b| *b == a).count() as u32;
    }
    if pairs > MAX_PAIRS {
        return Err(Fault::Repeats);
    }
    let half = words.len() as u32 / 2;
    for bit in 0..32 {
        let ones: u32 = words
            .iter()
            .map(|w| u32::from_le_bytes(*w) >> bit & 1)
            .sum();
        if ones.abs_diff(half) > MAX_BIAS {
            return Err(Fault::Stuck);
        }
    }
    Ok(())
}
```

- The start of the last block must not appear again. `windows(REPEAT)` slides over the block, `step_by(4)` moves it on by a word at a time, and `any` asks whether one of the pieces is equal. This finds a generator that begins again from the start.
- At most one pair of equal words is allowed among 256. With good numbers, two pairs happen once in about 35 billion blocks.
- Each of the 32 bits should be 1 in about half of the words. A distance of more than 64 from the expected 128 does not happen by chance. A bit that is stuck shows itself in this way.

If a check fails, or if no word comes for 2 seconds, the generator is refused until the next start. Then the network stays off. There is no fallback to the clock, for a clock can be guessed.

Be clear about what this can find. It finds a *broken* generator. A malicious one could calculate its numbers from a key that its maker knows. They would pass each of these tests, and every other. Against that only the other two sources help.

### Mixed

[`crates/vts-crypto/src/random.rs`, lines 248 to 259](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/random.rs#L248-L259)

```rust
/// key = SHA-512(name, key, source, length, data), the first half.
fn mix(key: &mut Secret<32>, source: Source, data: &[u8]) {
    let _quiet = quiet();
    let mut hash = Sha512::new();
    hash.update(b"VTS1176 random 1");
    hash.update(key.expose());
    hash.update(&[source as u8]);
    hash.update(&(data.len() as u64).to_le_bytes());
    hash.update(data);
    let digest = Secret::take(&mut hash.digest());
    key.expose_mut().copy_from_slice(&digest.expose()[..32]);
}
```

The new key is a hash of the old key and the new input. Small things in it have a reason:

- The number of the source goes in. So the same bytes from two sources count as different.
- The length goes in before the data. A hash function sees one long row of bytes and no gaps: `ab` and then `c` looks the same as `a` and then `bc`. With the length in the row, there is only one way to read it.
- The hardware is mixed in first and the key presses afterwards. A malicious source that comes *last* and knows all the others could try many values and choose the one whose result it likes.

And this is how numbers are drawn, the diagram from above in code:

[`crates/vts-crypto/src/random.rs`, lines 236 to 246](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/random.rs#L236-L246)

```rust
/// Fill `out` from the key, and replace the key.
fn draw(key: &mut Secret<32>, out: &mut [u8]) {
    let _quiet = quiet();
    // The key is used only here and only once, so the nonce can stay.
    let nonce = [0; 12];
    let mut next = Secret::<32>::zero();
    chacha20(key.expose(), &nonce, 0, next.expose_mut());
    out.fill(0);
    chacha20(key.expose(), &nonce, 1, out);
    key.expose_mut().copy_from_slice(next.expose());
}
```

In the last chapter it was said that a nonce must never be used twice with the same key. Here the nonce is always zero. That is right, because the *key* is never used twice.

### One generator for each purpose

`Random` hands out a `Generator` of its own for each connection, and one for the TCP/IP code. A generator is nothing but a key and the function `draw`. This has three advantages. A connection in progress never waits for the hardware. The network code cannot find out anything about the numbers of SSH. And in a test a generator starts from a fixed seed, so that a whole SSH connection is the same each time, byte by byte.

For each new connection the kernel asks for a fresh block from the hardware. While it is being collected, `Random` has the state `Collecting` and gives out nothing:

```mermaid
stateDiagram-v2
  [*] --> Collecting
  Collecting --> Ready: block complete and good
  Ready --> Collecting: refresh, for a new connection
  Collecting --> Failed: silent, repeats or stuck
  Ready --> Failed: the cryptography calculates wrongly
  Collecting --> Failed: the cryptography calculates wrongly
  Failed --> Failed: until the next start
```

The functions of `Random` that give out numbers return a `Result` with the error `NotReady`. The compiler warns if nobody looks at it, so it is hard to take zeros for random numbers by mistake.

## The seed file

The third source is a file `random.seed` on the SD card. The kernel reads it at the start, before the first number is made. But who writes it?

The terminal writes nothing to the card on its own initiative, for a card can be damaged if the power fails at that moment. So it waits for an opportunity. When the user accepts a host key or makes an SSH key, the card is written anyway. Right after that, the seed file is written too, if there is none:

```mermaid
stateDiagram-v2
  [*] --> Used: file found at the start
  [*] --> Missing: no file
  Missing --> Look: the user has caused a save
  Look --> Looking: read the card once more
  Looking --> Used: there is one, it is mixed in
  Looking --> Save: there is none that fits
  Save --> Saving: 32 random bytes
  Saving --> Used: saved
  Looking --> Missing: error, try at the next save
  Saving --> Missing: error, try at the next save
```

Why does it look once more? Somebody may have put another card in since the start, and that card may have a file of its own.

The file is written once and never replaced. That sounds wrong, since fresh is better than old. But think of an attacker who knows all numbers of the hardware generator. A new file would be calculated from those. The old one was perhaps made at a time when they did not know them. To replace it could only make things worse.

## Secrets that vanish

Now the other half. A password was typed, a key was calculated. When they are no longer needed, they should not lie around in memory. Memory is not erased when it is freed ([chapter 10](10-heap.md)). A later mistake, a crash report or a restart might bring the old contents to light.

We want to erase 32 bytes. *Versions 1 and 2 are not in the project.*

### Version 1: write zeros

```rust
fn wipe(bytes: &mut [u8]) {
    bytes.fill(0);
}
```

This is correct Rust, and it may do nothing. If the compiler sees that nobody reads these bytes afterwards, it may leave the writes out. For the visible result of the program they do not matter ([chapter 5](05-rust-without-a-system.md#version-2-a-promise-and-a-loop-that-never-ends) shows the same with a device). The project's function is this:

[`crates/vts-crypto/src/lib.rs`, lines 43 to 50](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L43-L50)

```rust
/// Overwrite `bytes` with zeros, also when nothing reads them again.
pub fn wipe(bytes: &mut [u8]) {
    for b in bytes {
        // SAFETY: a valid, exclusive reference.
        unsafe { ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}
```

`write_volatile` is a write that has to take place. That is all that is needed here. The last line, `compiler_fence`, is sometimes taken for the thing that prevents the removal. It is not: according to its [documentation](https://doc.rust-lang.org/core/sync/atomic/fn.compiler_fence.html) it only puts accesses into an order with regard to an interrupt handler on the same core.

### Version 2: remember to call it

```rust
let mut key = make_key();
use_it(&key)?;      // leaves the function on an error
wipe(&mut key);
```

On an error the last line is never reached. So the wiping belongs into the value itself:

[`crates/vts-crypto/src/lib.rs`, lines 79 to 114](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L79-L114)

```rust
/// Bytes that are overwritten when dropped. No `Debug`, `Clone` or `Copy`,
/// so that they do not end up in a log or a forgotten copy.
///
/// Rust may still copy the bytes when a value is moved, so make them where
/// they stay.
pub struct Secret<const N: usize>([u8; N]);

impl<const N: usize> Secret<N> {
    /// All zeros, to be filled where it stays.
    pub const fn zero() -> Self {
        Secret([0; N])
    }
// ...
}

impl<const N: usize> Drop for Secret<N> {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}
```

- `Drop` runs at the end of the value's life, whichever way leads there: the end of the block, `return` or `?`.
- The length is a part of the type: `Secret<32>`, `Secret<64>`.
- What is *missing* is just as important. There is no `Debug`, so `{:?}` in a log message does not compile. There is no `Clone` and no `Copy`, so nobody makes a second one by accident. To get at the bytes one has to write `expose()`, and that word can be searched for.

`Drop` does not run after a panic. For that case there is a different protection, which follows below.

### Version 3: a move leaves a copy

Here is the trap that is special to Rust. *Moving* a value means that its bytes may be copied to a new place, and that the compiler forbids the use of the old one. It does not mean that the old bytes are erased.

```mermaid
flowchart LR
  subgraph before["Before the move"]
    a1["place A:<br/>5f 3c 91"]
  end
  subgraph after["After the move"]
    a2["place A: still<br/>5f 3c 91,<br/>nobody may<br/>use it"]
    b2["place B:<br/>5f 3c 91,<br/>the owner"]
  end
  subgraph done["After drop"]
    a3["place A: still<br/>5f 3c 91"]
    b3["place B:<br/>00 00 00"]
  end
  before --> after --> done
```

`drop` runs once, for the owner at place B. Place A is on the stack, in the frame of a function that has ended. The comment at `Secret` says so honestly: "Rust may still copy the bytes when a value is moved". This is no theory. According to the project's brief, a search through the whole memory in QEMU found such a copy of the seed file.

Two habits help. First, a secret is made where it will stay:

```rust
let mut secret = Box::new(Secret::zero());   // a place on the heap, with zeros
random.fill(secret.expose_mut());            // the secret is written there directly
```

(This is a shortened version of the lines in [`kex.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sunset/src/kex.rs#L175-L180).) If the box is moved afterwards, only the address is copied.

Second, after work with secrets the stack is wiped as well.

### Wiping the stack

When a function returns, its variables remain in the memory below the caller's part of the stack, until the next function overwrites them. That holds for C functions, too, and HACL\* leaves intermediate results there. So this function is called directly afterwards:

[`crates/vts-crypto/src/lib.rs`, lines 138 to 148](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L138-L148)

```rust
/// Overwrite `WORDS` words of stack below the caller's frame, where the C
/// function it has just called kept its variables.
#[inline(never)]
fn wipe_stack<const WORDS: usize>() {
    let mut area = [const { MaybeUninit::<u32>::uninit() }; WORDS];
    for word in &mut area {
        // SAFETY: a valid, exclusive reference.
        unsafe { ptr::write_volatile(word, MaybeUninit::new(0)) };
    }
    compiler_fence(Ordering::SeqCst);
}
```

It takes a large array on the stack. Since it is called from the same place as the C function before, its array lies where the variables of the C function were. Then it writes zeros into it.

### Rust note: MaybeUninit

**Looks like** a complicated way to say "an array".

**Really is** a type for memory that has no value yet. In Rust each variable has to have a valid value before it is read. To read memory that was never written is undefined behaviour, and not merely "some random number": the compiler may assume that it does not happen. `MaybeUninit<u32>` is a box of the size of a `u32` that may be empty. It makes no promise about its content, so it is allowed to exist without one.

An ordinary `[0; WORDS]` would also work here, but the compiler would first fill the array with zeros in the usual way, and then the loop would write them again. The compiler may also leave out the first filling, as nobody reads those zeros. With `uninit()` nothing is written until the volatile loop does it.

`[const { ... }; WORDS]` is an array of `WORDS` elements, whose value is worked out at compile time ([chapter 5b](05b-rust-at-compile-time.md)).

The `unsafe` in the loop has a small promise: `word` is a valid address that nobody else uses. A `&mut` always fulfils it.

**Without it** one would read or claim something about memory that does not exist yet, or pay for filling it twice.

**Also used in** the packet pool of [chapter 20](20-ethernet-to-tcp.md), whose bookkeeping is empty until the first use, and in the parser for escape sequences.

### A function around secrets

For code outside of the crate there is a wrapper:

[`crates/vts-crypto/src/lib.rs`, lines 150 to 166](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L150-L166)

```rust
/// Stack that [`scrubbed`] overwrites, in words.
const SCRUBBED: usize = 8 * 1024 / 4;

/// Run `f`, which works on secrets, and then overwrite the stack it has
/// used: moving a [`Secret`] can leave copies there. For code outside of
/// this crate; `f` must not need more than 8 KB of stack.
pub fn scrubbed<R>(f: impl FnOnce() -> R) -> R {
    // Not inlined, so that everything `f` does is below this frame.
    #[inline(never)]
    fn call<R>(f: impl FnOnce() -> R) -> R {
        f()
    }
    let _quiet = quiet();
    let result = call(f);
    wipe_stack::<SCRUBBED>();
    result
}
```

`scrubbed` takes a closure, runs it and then overwrites 8 KiB of stack. The inner function `call` is marked `#[inline(never)]`. Otherwise the compiler could build the closure into `scrubbed` itself, and its variables would lie *above* the area that is wiped. `FnOnce` means that the closure is called once and may use up what it has captured.

How does one know that 8 KiB are enough? It was measured. The kernel's test `vts.run=crypto-bench` [paints the stack](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/cryptobench.rs#L54-L84) with a pattern, calls a function, and looks how far down the pattern is gone. Then it searches for the secrets, which it knows because it has chosen them. It also runs a careless function that wipes nothing, and expects to find something. A search that never finds anything proves little until one has seen it succeed.

### The last trap: things that grow

A `Vec` or `String` that grows moves to a larger place and gives the old one back, with its contents. So a password is typed into a buffer that has its final size from the beginning. It holds 256 bytes. What does not fit is not accepted.

## After a crash

A crash report shows the registers of the processor and the message of the panic. Both can contain a piece of a key. `Drop` does not help, because it does not run. The solution is a guard:

[`crates/vts-crypto/src/lib.rs`, lines 55 to 77](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L55-L77)

```rust
/// While one of these lives, the CPU's registers may hold secrets and must
/// not be shown.
pub struct Quiet(());

/// Every function here that handles secrets does this by itself. Code that
/// works on a [`Secret`] outside of this crate has to hold one too.
pub fn quiet() -> Quiet {
    QUIET.fetch_add(1, Ordering::Relaxed);
    compiler_fence(Ordering::SeqCst);
    Quiet(())
}

impl Drop for Quiet {
    fn drop(&mut self) {
        compiler_fence(Ordering::SeqCst);
        QUIET.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether the registers may hold secrets now. For the crash report.
pub fn secrets_in_use() -> bool {
    QUIET.load(Ordering::Relaxed) != 0
}
```

Every function that handles secrets begins with `let _quiet = quiet();`. That raises a counter. At the end of the function the guard is dropped, and the counter goes down again. The crash report asks `secrets_in_use()`, and in that case leaves out [the registers](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/exceptions.rs#L129-L130) and [the message](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L714-L718).

After a panic no guard is dropped any more. Here this is exactly right: the counter stays up, and the report stays quiet.

Memory keeps its contents during a restart. So each start clears the memory in which the stack and the heap can have been, before it is used again. According to the brief, that takes 171 ms for 175 MB ([line 205](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md#L205)).

## What remains

It would be wrong to claim that no secret is left anywhere. This is what the project states or what follows from the code:

- The user's SSH key stays in memory, once unlocked, until the terminal is switched off. Otherwise the passphrase would be needed for each new connection.
- The keys of a connection exist as long as the connection.
- Old contents of files can remain on the SD card. A card moves its blocks around internally, and software cannot erase one for certain.
- Nothing here protects against somebody who can read the memory while the terminal runs. There is one program and one memory, without walls inside.

## Why it is done this way

**Why not trust the hardware generator?** Probably it is good. But the cost of the other sources is small, and the damage would be complete: whoever knows the numbers knows each key.

**Why is there no estimate of how much chance a source contains?** Such estimates are hard to justify. Here everything is mixed in, and nothing is counted. The hardware is required in any case.

**Why not a library for wiping?** There are such crates. The function has a few lines, and the hard part, the stack and the moves, would have remained.

## Common misreadings

**"Mixing in a bad source makes the result worse."** Not with a hash and an unknown key. In the worst case it changes nothing. Only a source that knows all others and comes last could do harm, which is why the order matters.

**"A value that has moved is gone."** The name is gone. The bytes are still there.

**"`Drop` always runs."** Not after a panic, not in a function that never returns, and not for a value in a `static`. [Chapter 5](05-rust-without-a-system.md#panic-the-last-function) shows how the kernel deals with it when it reads the seed file.

## In larger systems

An operating system collects random events from many devices and gives all programs one generator. Its own memory is separated from that of the programs, and it erases pages before another program gets them. Secrets can be locked in memory so that they are never written to a disk. This terminal has neither other programs nor a swap file, but also no wall between its own parts.

## The rest of the crate

| Module | What it does |
| --- | --- |
| [`ssh.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/ssh.rs) | Puts ChaCha20 and Poly1305 together as SSH does it ([chapter 22](22-ssh.md#the-packet)). |
| [`bcrypt.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/bcrypt.rs) | Makes a key from a passphrase, slowly and in small steps ([chapter 23b](23b-passwords-and-key-files.md#the-key-file)). |
| [`blowfish_pi.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/blowfish_pi.rs) | The start table for `bcrypt`: digits of pi. A test calculates pi anew and compares. |
| [`selftest.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/selftest.rs) | The chain of all functions for the check at each start. |
| [`vts-kernel/src/rng.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/rng.rs) | Connects the driver of the generator with the real registers, with a barrier before and after. |

## Summary

- The random numbers come from three sources, mixed by a hash. One good source is enough.
- The hardware is checked for faults. Malice cannot be found by a test.
- Each draw replaces the key, so old numbers cannot be calculated from the present memory.
- Volatile writes erase, `Drop` makes sure that it happens, and a missing `Clone` prevents copies.
- A move leaves the old bytes behind. So secrets are made in their final place, and the stack is wiped after use.
- While secrets are in use, a crash report leaves out what could show them.

## Try it

- Compile the two versions of `wipe` and compare the machine code: [lab 4](labs/04-volatile-in-machine-code.md), step 4.
- Search the stack for a secret with `vts.run=crypto-bench` in QEMU: [lab 16](labs/16-secrets-and-keys.md), step 3.

**1.** The hardware generator is replaced by one that always gives the same 1,024 bytes, which look random. Which check notices, and when?

<details>
<summary>Answer</summary>

The first block, at the start of the terminal, passes all checks. The kernel remembers its first 16 bytes. The second block is collected for the first connection. The same 16 bytes appear again, and the generator is refused before SSH has drawn a single number. Only the TCP/IP code has a generator made from the first block. The key presses up to then and the seed file, if there is one, are mixed into that.

</details>

**2.** A colleague adds `#[derive(Clone)]` to `Secret` because a test would be shorter. What do you say?

<details>
<summary>Answer</summary>

The clone would be wiped as well, as it is a `Secret` too. But from then on copies can be made anywhere without attracting attention, and each one is another place where the bytes can be found, for a longer time. The missing `Clone` forces everybody to think about it.

</details>

**3.** Why does `scrubbed` return the value `result`, although it could contain a secret?

<details>
<summary>Answer</summary>

It has to return something, or the work would be for nothing. The caller has to make sure that the result is not the bare secret but, for example, a `Box` whose content stays in its place. The comments at functions such as `x25519` say that they should be called inside of `scrubbed`.

</details>

Next: all parts are ready. [Chapter 22](22-ssh.md) builds a protected connection from them.
