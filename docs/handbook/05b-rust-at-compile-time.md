# 5b. Work done before the program exists

Some mistakes are cheap when the compiler finds them and expensive on the board, where they show as a black screen or a silent device. This project moves as much as it can to the cheap side. Sizes, addresses and tables are calculated and checked while the kernel is compiled, and the tests leave no code behind in a release. For the person at the terminal, whole classes of faults cannot occur, because a kernel with them was never built. This chapter shows the tools for that.

**You need:** [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) for generics and macros, and [chapter 5](05-rust-without-a-system.md) for `Reg` and `repr`. **Code:** [`vts-kernel/src/mailbox.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/mailbox.rs), [`vts-kernel/src/usb.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/usb.rs), [`vts-board/src/intc.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/intc.rs), [`vts-kernel/src/no_tests.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/no_tests.rs), [`vts-crypto/src/sha2.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/sha2.rs).

## The question

Which decisions can be taken before the program runs, and how do you read code that is meant for the compiler and not for the processor?

## The idea

Think of a theatre. During rehearsals the scenery is built, measured and corrected. In the evening the actors find everything in its place, and nobody on the stage carries a tape measure.

A Rust program has the same two times. *Compile time* is the rehearsal, on the developer's computer. *Run time* is the evening, on the board. Most code belongs to run time. The keyword `const` marks what belongs to the rehearsal: the compiler itself executes that code and keeps only the result. This is called *constant evaluation*.

A worked example. The serial port needs the number 48,000,000 / (16 × 115,200), in units of 1/64. Multiplied out, this is 48,000,000 × 4 / 115,200, and rounded 1,667. [Chapter 6](06-power-on.md#the-first-words) shows the line of code. The board never divides. The number 1,667 is all that it gets.

The rehearsal also finds mistakes. Suppose that somebody types 400 in place of 4. The product does not fit into 32 bits. *This example is not in the project:*

```rust
const CLOCK_HZ: u32 = 48_000_000;
const BAUD: u32 = 115_200;
const DIVISOR_X64: u32 = (CLOCK_HZ * 400 + BAUD / 2) / BAUD;
```

```text
error[E0080]: attempt to compute `48000000_u32 * 400_u32`, which would overflow
 --> cst.rs:3:27
  |
3 | const DIVISOR_X64: u32 = (CLOCK_HZ * 400 + BAUD / 2) / BAUD;
  |                           ^^^^^^^^^^^^^^ evaluation of `DIVISOR_X64` failed here
```

A panic during the rehearsal is a message from the compiler. The diagram shows the consequence.

```mermaid
flowchart TB
    src["Source code"] --> cfg["Parts are<br/>left out<br/>#91;cfg#93;"]
    cfg --> mac["Macros<br/>become code"]
    mac --> con["Constants<br/>are computed"]
    con -->|"a check fails"| stop["Message,<br/>no kernel"]
    con -->|"all checks hold"| img["Kernel with<br/>finished<br/>numbers"]
```

## Checks while compiling

A function marked `const fn` may be called in both times. `Reg::at` from [chapter 5](05-rust-without-a-system.md#version-4-an-address-that-cannot-be-wrong) is one. When its argument is a constant, its `assert!` runs in the rehearsal. When the argument is known only at run time, the same `assert!` is an ordinary one, and a failure is a panic on the board.

The project uses this in three forms.

### A constant that nobody uses

[`crates/vts-kernel/src/ssh.rs`, lines 39 to 42](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/ssh.rs#L39-L42)

```rust
const RECEIVE: usize = 16 * 1024;
/// 90 bytes of headers for each 1,000 bytes of data; a host that sends much
/// smaller packets does not send so many at once.
const _: () = assert!(RECEIVE + RECEIVE / 1000 * 90 <= RX_FIFO);
```

The SSH connection allows the host to send 16 KiB without waiting. All of that, with its headers, has to fit into the memory of the Ethernet adapter. The last line checks it. The name `_` means that the constant has no name, and its type `()` that there is no result. Only the check matters. Constants like this are always evaluated, even if nothing refers to them ([Reference, Constant items](https://doc.rust-lang.org/reference/items/constant-items.html)). Think of a test that nobody can forget to run.

If somebody later doubles `RECEIVE` and forgets the adapter, there is no kernel, and the message points to this line.

### A block of code as a check

[`crates/vts-kernel/src/usb.rs`, lines 70 to 84](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/usb.rs#L70-L84)

```rust
/// DMA buffers, whole cache lines each.
#[repr(C, align(32))]
struct Buffer<const N: usize>([u8; N]);
const SMALL: usize = CHANNELS - 2;
static mut BUFFERS: [Buffer<MAX_TRANSFER>; SMALL] = [const { Buffer([0; MAX_TRANSFER]) }; SMALL];
static mut TX_BUFFER: Buffer<{ capacity(TX_CHANNEL) }> = Buffer([0; _]);
static mut RX_BUFFER: Buffer<{ capacity(RX_CHANNEL) }> = Buffer([0; _]);
const _: () = {
    assert!(TX_CHANNEL == SMALL && RX_CHANNEL == SMALL + 1);
    let mut ch = 0;
    while ch < CHANNELS {
        assert!(capacity(ch).is_multiple_of(cpu::CACHE_LINE));
        ch += 1;
    }
};
```

What to notice:

- `Buffer<{ capacity(TX_CHANNEL) }>` calls a function *inside a type*. `capacity` is a [`const fn` in the crate `vts-usb`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-usb/src/host/net.rs#L33-L40) that says how large the buffer of a channel has to be. So the driver logic and the kernel cannot disagree about the size: there is one place that knows it.
- `Buffer([0; _])` leaves the length to the compiler, which takes it from the type.
- The last block is a small program with a loop. It checks that each buffer consists of whole cache lines. [Chapter 7](07-memory-and-caches.md) explains what would happen otherwise.
- The loop is a `while` and not a `for`. A `for` calls the trait `Iterator`, and with the pinned compiler calls in constant evaluation are limited to functions marked `const`. This is why you find old-fashioned loops with `ch += 1` in such places.

`[const { Buffer([0; MAX_TRANSFER]) }; SMALL]` is an array of `SMALL` buffers. `[value; N]` normally needs a value that can be copied. A `const { ... }` block is computed for each place anew, so the type does not have to be `Copy`.

### A check for each size

[Chapter 5](05-rust-without-a-system.md#memory-that-a-device-writes) showed the function that sends a message to the graphics processor. Its first line is `const { assert!(N <= MAX_WORDS) };`. `N`, the length of the message, is a part of the type. So the compiler makes one version of the function for each length in use, and runs the check for each version. In a small copy of the function, a message of 48 words gives this:

```text
error[E0080]: evaluation panicked: assertion failed: N <= MAX_WORDS
 --> msgsize.rs:3:13
  |
2 | fn call<const N: usize>(_msg: &mut [u32; N]) {
3 |     const { assert!(N <= MAX_WORDS) };
  |             ^^^^^^^^^^^^^^^^^^^^^^^ evaluation of `call::<48>::{constant#1}` failed here
```

The author of the call gets the message, on their own computer. No caller has to handle an error "message too long", because the function needs no such error.

### Tables that calculate themselves

[`crates/vts-board/src/intc.rs`, lines 59 to 74](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/intc.rs#L59-L74)

```rust
/// GPU interrupts with a shortcut, as masks over pending register 1
/// (interrupts 0..31) and 2 (32..63).
const fn shortcut_mask(bank: u8) -> u32 {
    let mut mask = 0;
    let mut i = 0;
    while i < SHORTCUTS.len() {
        let irq = SHORTCUTS[i].1;
        if irq / 32 == bank {
            mask |= 1 << (irq % 32);
        }
        i += 1;
    }
    mask
}
const SHORTCUTS_1: u32 = shortcut_mask(0);
const SHORTCUTS_2: u32 = shortcut_mask(1);
```

The interrupt controller has two registers with 32 bits each. Eleven sources are also reported in a third place, and the handler must not serve them twice. The masks for this could be typed in by hand as two numbers. Here they are derived from the table `SHORTCUTS`. The kernel contains the two numbers, and the source text contains the reason.

## Leaving code out

`#[cfg(...)]` keeps the next item only if a condition holds. The rest is not compiled at all. A *feature* is such a condition, defined by a crate in its `Cargo.toml`. The kernel has one:

[`crates/vts-kernel/Cargo.toml`, lines 15 to 18](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/Cargo.toml#L15-L18)

```toml
[features]
default = ["tests"]
# The tests and benches that the command line can start (src/tests.rs). A release has none.
tests = []
```

It is on by default, and the build of a release turns it off with [`--no-default-features`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/scripts/build-kernel.sh#L14-L16). Without care, such a switch spreads: each place that calls a test needs a condition of its own. The project has one place:

[`crates/vts-kernel/src/main.rs`, lines 81 to 82](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L81-L82)

```rust
#[cfg_attr(not(feature = "tests"), path = "no_tests.rs")]
mod tests;
```

`cfg_attr` means: if the condition holds, add this attribute. So with the feature the module `tests` is the file `tests.rs`. Without it, `path` names another file, `no_tests.rs`, with functions of the same names that do nothing. The main loop calls the same functions in both cases.

A wrong word in a condition is a danger, as the code would silently disappear. For the features of a crate the compiler knows the list. If you write `feature = "tetss"`, it warns: *unexpected `cfg` condition value*.

### Rust note: a type without values

[`crates/vts-kernel/src/no_tests.rs`, lines 53 to 58](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/no_tests.rs#L53-L58)

```rust
pub(crate) enum KeyTest {}

impl KeyTest {
    pub(crate) fn frame(&mut self, _now: u64) -> Option<Turn> {
        match *self {}
    }
```

- **Looks like** a mistake: an enum without variants, and a `match` without arms.
- **Really is** a type of which no value can exist. The main loop has a field `key_test: Option<KeyTest>`. In a release it can only be `None`. With the pinned compiler such an `Option` takes 0 bytes. `match *self {}` is complete, since it covers all zero cases, and it fits any result type. The compiler can see that code behind `Some` is never reached, and can leave it out.
- **Without it** the main loop would need `#[cfg]` at each of the places where it asks for the test.
- **Also used in** the type `Watch` in the same file. TypeScript has the same idea under the name `never`.

## Code that writes code

[Chapter 4b](04b-rust-for-many-types.md#macros-and-attributes) said that a name with `!` is a macro. With `macro_rules!` a program defines its own. SHA-256 and SHA-512 are two hash functions that differ in the size of their numbers and in the C functions behind them. The project writes both types once:

[`crates/vts-crypto/src/sha2.rs`, lines 5 to 27](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/sha2.rs#L5-L27)

```rust
macro_rules! hash {
    ($name:ident, $oneshot:ident, $doc:literal, $word:ty, $block:literal, $out:literal,
     $init:ident, $update:ident, $digest:ident) => {
        #[doc = $doc]
        /// Its state is wiped when dropped: it may have hashed secrets.
        pub struct $name {
            state: [$word; 8],
            buf: [u8; $block],
            total_len: u64,
        }

        impl $name {
            /// The hash of nothing so far.
            pub fn new() -> Self {
                let mut state = [0; 8];
                // SAFETY: writes eight words.
                unsafe { ffi::$init(state.as_mut_ptr()) };
                $name {
                    state,
                    buf: [0; $block],
                    total_len: 0,
                }
            }
```

and uses this text twice:

[`crates/vts-crypto/src/sha2.rs`, lines 90 to 100](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/sha2.rs#L90-L100)

```rust
hash!(
    Sha256,
    sha256,
    "SHA-256 of data that arrives in pieces.",
    u32,
    64,
    32,
    Hacl_Hash_SHA2_sha256_init,
    Hacl_Hash_SHA2_update_256,
    Hacl_Hash_SHA2_digest_256
);
```

How to read a definition:

- `(...) => { ... }` is a rule: if the call looks like the left side, put the right side in its place.
- `$name:ident` accepts an *identifier* and calls it `$name`. `ty` accepts a type, and `literal` a number or a text. Something of another kind is refused.
- On the right, each `$name` is replaced. `pub struct $name` becomes `pub struct Sha256`, and `[$word; 8]` becomes `[u32; 8]`.

The replacement happens before types are checked. Then the result is checked like code that was typed by hand. This is not a search and replace on text: the macro works on complete pieces of the language, and a name that it invents for a local variable cannot collide with one of the caller.

Why not generics? A generic type can stand for `u32` or `u64`. But each hash also needs its own C functions, and those are names, not types. A trait could gather them, at the price of one more thing to understand.

There is a cost. A macro is harder to read than what it produces, and searching the source for `struct Sha256` finds nothing. The project therefore has only a few, each in one file.

## Why it is done this way

A check at run time needs three things: somebody who runs the code, a case that reaches it, and an idea of what to do when it fails. On a machine with a restart as its last answer, the third is the hardest. A check at compile time needs none of them.

The price is that only what is fixed can be checked. The number of cells on the screen depends on the display that is connected, and the length of a packet on the network. For these the program has `Option`, `Result` and limits.

The third time in this story is the *build script*, a program of its own that runs before the compiler. The project uses one to pack its fonts, and [chapter 12b](12b-fonts.md#work-done-before-the-program-exists) shows it.

## Common misreadings

**"`const fn` means that the function always runs at compile time."** It means that it can. In a constant it must. Anywhere else it is an ordinary function.

**"`const _` is dead code."** It produces no code, and that is the point. It is a condition for the build.

**"A `match` without arms does nothing."** It says that this place cannot be reached, and the compiler has verified it.

## Summary

- `const` code is executed by the compiler, and a panic there stops the build.
- `const _: () = assert!(...)` states a fact about the program. `const { ... }` in a generic function states one for each size in use.
- A feature decides which file stands behind the module `tests`. Types without values keep the main loop free of conditions.
- A macro is a pattern and its replacement, applied before types are checked.

## Try it

- A wrong register that does not compile: [lab 3](labs/03-the-compiler-says-no.md), step 5.

**1.** In the first listing, what is the largest round number of bytes that `RECEIVE` could have if `RX_FIFO` were 20,000?

<details>
<summary>Answer</summary>

`RECEIVE / 1000 * 90` is a whole-number calculation. For 18,000 it gives 18 × 90 = 1,620, and the sum is 19,620, which fits. For 19,000 the sum is 20,710, too much. So 18,000, in steps of a thousand.

</details>

**2.** Could `const { assert!(N <= MAX_WORDS) }` be replaced by `const _: () = assert!(N <= MAX_WORDS);` inside the function?

<details>
<summary>Answer</summary>

No. A constant item inside a function cannot use the parameters of that function, and `N` is one. The block can.

</details>

**3.** A colleague adds a function to `tests.rs` and calls it from the main loop. All tests pass. What will fail, and when?

<details>
<summary>Answer</summary>

The build of the release: `no_tests.rs` has no function of that name. The compiler reports it. It is found only when somebody builds without the feature, so that build has to be a part of the regular checks.

</details>

Next: with these tools in hand, we follow the processor from its first instruction to `kernel_main`, in [chapter 6](06-power-on.md).
