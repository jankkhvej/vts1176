# 4b. Rust for many types, and around the code

The terminal is tested on a Mac and runs on a Raspberry Pi. The same renderer draws into a window and into the memory of the graphics processor. This is possible because Rust code can be written for types that are chosen later. This chapter shows how, then puts everything together in one complete example, and ends with the things around the code: arithmetic, modules and macros.

**You need:** [chapter 4](04-rust-to-read.md). **Code:** [`crates/vts-board`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board), [`crates/vts-core`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core), [`crates/vts-usb`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-usb).

## The question

How can one piece of code serve a real device and a simulated one, without a price at run time? And what do you need to know to read a whole file of this project, and not only a function?

## Generics

The queue of the main loop's timers does not care what a timer is called. Its type has *parameters*:

[`crates/vts-board/src/timerq.rs`, lines 9 to 35](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/timerq.rs#L9-L35)

```rust
/// A deadline for a timer id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry<T> {
    at: u64,
    id: T,
}

/// The queue was full; the entry was not added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// Up to `N` pending timers, identified by `T` (usually a small enum).
pub struct TimerQueue<T, const N: usize> {
    entries: [Option<Entry<T>>; N],
}
// ...
impl<T: Copy + Eq, const N: usize> TimerQueue<T, N> {
    /// No timer is pending.
    pub const fn new() -> Self {
        TimerQueue { entries: [None; N] }
    }
```

- `T` is a type to be chosen later. In the kernel it is a small enum of timers.
- `const N: usize` is a *number* to be chosen later. `TimerQueue<Id, 4>` and `TimerQueue<Id, 2>` are different types of different size. The queue needs no heap, because its size is known when the program is compiled.
- `[Option<Entry<T>>; N]` is an array of `N` places, each empty or with an entry.
- `impl<T: Copy + Eq, const N: usize>` reads: "for each type `T` that can be copied and compared, and for each `N`". The part after the colon is a *bound*. Inside, only these abilities of `T` may be used, and outside, only types that have them are accepted.
- `Self` is the type of this `impl`. `[None; N]` is an array of `N` times `None`.
- `pub struct Full;` has no fields. It is a reason for an error that needs no further words, and takes no memory.

For each `T` and `N` that is really used, the compiler writes a version of its own, called *monomorphisation*. It is as fast as code written by hand for that type, and each version adds to the size of the program. Go's generics look similar. Python's type hints do not: Python does not check them when the program runs.

## Traits

A *trait* is a set of functions that a type can provide. It is the counterpart of an interface in Go or TypeScript. The driver of the SD card needs three things from its controller:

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

In the kernel, a type that reaches the real registers implements this trait. In the tests, a simulated card does. The driver cannot tell the difference. This is how a driver can be tested on a computer that does not have the hardware, and [chapter 25](25-testing.md) is about it.

A type must say that it implements a trait: `impl Regs for MyType { ... }`. That it has functions of the same names is not enough, unlike in Go or with Python's duck typing. A trait can bring default versions of its functions, and a type can use them or write its own.

Many traits come from the standard library. If you implement `Display`, your type can be printed with `{}`. File names on a memory card can contain anything, so this one removes control characters before a name reaches the screen:

[`crates/vts-fat/src/name.rs`, lines 32 to 45](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/name.rs#L32-L45)

```rust
/// For messages: control characters, which do not belong in a name, become `?`.
impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .try_for_each(|c| f.write_char(c))
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{self}\"")
    }
}
```

`self.chars()` is a private method of `Name` that gives its characters one by one. `try_for_each` writes each of them and stops at the first error. In the second block, `{self}` calls the first.

`Default` gives a default value, `Iterator` makes a type usable in `for`, `From` provides `u32::from(...)` and the conversion in `?`. `Deref` lets a wrapper behave like a reference to its content. So `a == b`, `{}` in a text and `for` are all calls of traits.

### One version for each type, or one for all

A function can accept "anything with this trait" in two ways. (`draw` is invented and not in the project; `enforce` is shortened. `Display` here is not the trait for printing from above. It is the project's own trait with the same name, for a screen that takes pixels, see [chapter 12](12-framebuffer.md).)

```rust
fn draw<D: Display>(display: &mut D)         // generic
fn enforce(screen: &mut dyn Screen, /* ... */) // dyn
```

- With `<D: Display>` (or `impl Display`) the compiler writes one version for each type, and can build small functions into the loop that calls them.
- With `dyn Screen` there is one version for all. The reference has two parts: the address of the value, and the address of a table of its functions. Each call looks up the table while the program runs. This is what a Go interface value does. Rust makes you write `dyn`, so that you see it.

The renderer of [chapter 14](14-renderer.md) uses both in one signature. Writing pixels happens for each line of each character, so the display is generic. The screen is asked for a batch of cells at a time, and it must be possible to wrap any screen in another, so it is `dyn`. In the compiled kernel this function exists twice, once for the real display and once for a display that throws everything away, used to measure.

## Closures

A *closure* is a function without a name that can use the variables around it. The parameters stand between bars: `|x| x + 1` is `lambda x: x + 1` in Python, or `x => x + 1` in JavaScript. `||` is an empty list of parameters.

At start-up the kernel tests samples of the memory. The function that does it gets the two ways to reach the memory as parameters:

[`crates/vts-board/src/ramsample.rs`, lines 42 to 61](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/ramsample.rs#L42-L61)

```rust
/// Test the RAM from `start` to `end` (word aligned), which nothing uses. It is left with
/// zeros in the samples. Returns how many there were.
pub fn test(
    start: usize,
    end: usize,
    mut write: impl FnMut(usize, u32),
    mut read: impl FnMut(usize) -> u32,
) -> Result<usize, Bad> {
    for flip in [0, u32::MAX] {
        samples(start, end).for_each(|at| write(at, word(at) ^ flip));
        for at in samples(start, end) {
            let (wrote, read) = (word(at) ^ flip, read(at));
            if read != wrote {
                return Err(Bad { at, wrote, read });
            }
        }
    }
    samples(start, end).for_each(|at| write(at, 0));
    Ok(samples(start, end).count())
}
```

- `impl FnMut(usize, u32)` accepts any closure that takes an address and a word. The kernel passes closures that touch real memory. The tests pass closures that write to a map and break some bits on purpose.
- The function knows nothing about real addresses, and so this crate can do without unsafe code.
- `^` is exclusive or, so `word(at) ^ flip` is the word, or the word with all bits inverted. `for flip in [0, u32::MAX]` runs the test with both.
- `Bad { at, wrote, read }` is short for `Bad { at: at, wrote: wrote, read: read }`.

A closure borrows what it uses, by the rules of borrowing. The trait says what a caller may expect:

| Trait | The closure | May be called |
| --- | --- | --- |
| `Fn` | only reads what it captured | any number of times |
| `FnMut` | changes what it captured | many times, not at the same time |
| `FnOnce` | may use up what it captured | once |

`move |x| ...` moves the captured values into the closure. This is needed when it lives longer than the function that made it.

## Iterators

`for x in list` works on anything that implements `Iterator`, or that can be turned into an iterator, such as an array, a `Vec` or a range `0..8`. Most loops of the project are written as a chain of steps instead:

```rust
self.entries.iter().flatten().map(|e| e.at).min()
```

Read it from left to right: go through the entries, skip the empty places, take the deadline of each, give me the smallest. This is [`next_deadline`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/timerq.rs#L64-L66) from the timer queue. It returns an `Option`, because an empty queue has no smallest deadline.

The steps are lazy. `map` and `filter` do nothing by themselves; the last step, here `min`, pulls the elements through one at a time. No list is built in between, in contrast to `map` on an array in JavaScript. Python's generators work in a similar way.

| Step | Does |
| --- | --- |
| `iter()`, `iter_mut()` | lend each element for reading, for changing |
| `enumerate()` | adds a counter: `(0, first)`, `(1, second)` |
| `zip(other)` | pairs with a second iterator, stops at the shorter |
| `flatten()` | takes out what is inside, for example the values of the `Some` |
| `filter_map(f)` | `map` and `filter` in one: keeps what `f` returns as `Some` |
| `position(f)` | the index of the first element that fits |
| `collect()` | builds a list; needs the heap, so the kernel seldom uses it |

## One timer, from request to expiry

You have now seen each piece of [`vts-board/src/timerq.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/timerq.rs), and can read all of it. The main loop never waits. If something is to happen later, it puts an entry in this queue and goes on ([chapter 11](11-main-loop.md)).

[`crates/vts-board/src/timerq.rs`, lines 37 to 45](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/timerq.rs#L37-L45)

```rust
    /// Fire `id` at time `at`, replacing an earlier deadline of `id`.
    pub fn schedule(&mut self, id: T, at: u64) -> Result<(), Full> {
        let slot = match self.position(id) {
            Some(i) => i,
            None => self.entries.iter().position(Option::is_none).ok_or(Full)?,
        };
        self.entries[slot] = Some(Entry { at, id });
        Ok(())
    }
```

`schedule` changes the queue, so it takes `&mut self`. It looks for a place: first the one that this timer already has, otherwise the first empty one. Follow the second arm step by step:

1. `position(Option::is_none)` gives `Some(index)` or `None`. A function that exists can be passed by name, without bars.
2. `ok_or(Full)` turns this into `Ok(index)` or `Err(Full)`.
3. `?` takes out the index, or returns `Err(Full)` to the caller.

`Ok(())` is success with nothing to say: `()` is the empty tuple. A full queue is not a panic. The caller gets the `Err` and decides: when a timer has expired and is set again, the main loop [counts a failure](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/mainloop.rs#L1084-L1086). In a few other places it writes `let _ =`, since its queue has four places for four timers and cannot be full.

Later the main loop asks what is due:

[`crates/vts-board/src/timerq.rs`, lines 68 to 80](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/timerq.rs#L68-L80)

```rust
    /// Remove and return the earliest timer whose deadline is at or before
    /// `now`. Call until `None` to collect everything that is due.
    pub fn pop_expired(&mut self, now: u64) -> Option<T> {
        let (i, e) = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.map(|e| (i, e)))
            .filter(|(_, e)| e.at <= now)
            .min_by_key(|(_, e)| e.at)?;
        self.entries[i] = None;
        Some(e.id)
    }
```

The chain numbers the places, drops the empty ones, keeps those that are due, and takes the one with the earliest time. The inner `e.map(|e| (i, e))` works on one `Option`: an entry becomes a pair of index and entry. The `?` at the end leaves with `None` if nothing is due. Then the place is emptied, and the timer's name is returned as the last expression.

Here is a run with four places, taken from the [test in the same file](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/timerq.rs#L110-L125):

| Call | Places afterwards | Returns |
| --- | --- | --- |
| `schedule(Usb, 300)` | Usb 300, –, –, – | `Ok(())` |
| `schedule(Blink, 100)` | Usb 300, Blink 100, –, – | `Ok(())` |
| `schedule(Repeat, 200)` | Usb 300, Blink 100, Repeat 200, – | `Ok(())` |
| `next_deadline()` | unchanged | `Some(100)` |
| `pop_expired(99)` | unchanged | `None` |
| `pop_expired(250)` | Usb 300, –, Repeat 200, – | `Some(Blink)` |
| `pop_expired(250)` | Usb 300, –, –, – | `Some(Repeat)` |
| `pop_expired(250)` | unchanged | `None` |

Each call searches all places. With a fixed, small number of them this is short and always takes about the same time, which matters more here than being fast for thousands of timers.

## Arithmetic that may not wrap

A `u8` ends at 255. What is 250 + 10? In Go it is 4, silently. Python's numbers grow. Rust checks in debug builds and panics; release builds normally leave the check out and wrap, like Go ([Reference, Overflow](https://doc.rust-lang.org/reference/expressions/operator-expr.html#overflow)).

This project switches the check on in its release builds as well, [in `Cargo.toml`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/Cargo.toml#L148-L150). A length that has silently become small is worse than a restart with a report. So the operators tell you what the author expects:

| Written as | Says | `5u32` and 7 |
| --- | --- | --- |
| `a - b` | cannot overflow; if it does, stop | panic |
| `a.checked_sub(b)` | may overflow, for example data from outside | `None` |
| `a.saturating_sub(b)` | stay at the limit | `0` |
| `a.wrapping_sub(b)` | going round is right here | `4294967294` |

A panic from this check reads, in a small test program: `attempt to subtract with overflow`. (If both numbers are written in the source, as in `5u32 - 7`, the compiler already refuses the line.)

Going round is right for clocks. The low half of the system timer returns to 0 after 71 minutes. Has it passed a certain value? A plain `clo >= value` gives the wrong answer around that moment. This does not:

[`crates/vts-board/src/systimer.rs`, lines 35 to 40](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/systimer.rs#L35-L40)

```rust
/// Whether the low counter word `clo`, read after writing `value`, may
/// already be past it, so the match could have been missed. Wrapping
/// comparison over half the 32-bit range.
pub fn missed(value: u32, clo: u32) -> bool {
    clo.wrapping_sub(value).cast_signed() >= 0
}
```

The difference is taken on the circle, and then read as a number with a sign: up to half a circle ahead is positive, the other half negative. With `value` = `0xffff_fff0` and a counter that has gone round to 5, the difference is 21, so the moment has passed. With `value` = 5 and a counter at `0xffff_fff0`, the difference reads as −21: not yet.

## Crates, modules and visibility

- A *crate* is what the compiler builds at once: a library or a program. The project consists of 18, all in the folder [`crates`](https://github.com/jankkhvej/vts1176/tree/v0.1.2/crates). [Chapter 2](02-code-map.md) shows them.
- A *module* is a part of a crate, usually one file. `mod timerq;` in `lib.rs` says: there is a module, in the file `timerq.rs`. A file that no `mod` mentions is not compiled.
- `use vts_core::KeyEvent;` makes a short name available. It loads and runs nothing, in contrast to `import` in Python. The dash in a crate's name becomes an underscore. `crate::` is the root of the present crate, `super::` the module above.
- Everything is private to its module unless it says otherwise. `pub` is for all, `pub(crate)` for the same crate only. Fields too: `pub struct Bell` has a private field `flash`, so no other module can put it into a strange state.

Names with a double colon, such as `Rgb::rgb565` or `systimer::missed`, are paths: *where* `::` *what*. A dot is for a value: `colour.rgb565()`.

The package manager and build tool is called *Cargo*. `Cargo.toml` corresponds to `package.json` or `go.mod`. Here all foreign crates are stored in the repository, and a build does not use the network ([chapter 26](26-build-and-release.md)).

## Macros and attributes

A name with `!` is a *macro*: `println!`, `vec!`, `assert!`, `write!`, `matches!`. It is replaced by other code before the compiler checks types. That is how `println!("{} {name}", x)` can take any number of arguments, and still be checked while compiling. A few macros of the project are defined with `macro_rules!`; each is explained where it appears.

An *attribute*, `#[...]`, says something about the item that follows, and `#![...]` about the whole file or crate. You will meet these:

| Attribute | Meaning |
| --- | --- |
| `#[derive(...)]` | write these standard abilities for me |
| `#[test]` | this function is a test |
| `#[cfg(test)]` | compile the next item only for tests; also with other conditions |
| `#[inline]`, `#[inline(never)]` | suggest to build this function into its callers, or not to |
| `#[expect(..., reason = "...")]` | I know that the checker complains here, and this is why |
| `#![forbid(unsafe_code)]` | no unsafe code in this crate, and no exception to this |

`#[expect]` deserves a second look. The compiler and its companion Clippy have hundreds of *lints*, checks for suspicious code. `#[allow]` would silence one for ever. `#[expect]` silences it, and warns when there is nothing left to silence. The project's settings ask for a reason with each. They are worth reading, since they are often small proofs:

[`crates/vts-fat/src/lib.rs`, lines 588 to 595](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/lib.rs#L588-L595)

```rust
/// Numbers are little-endian. The callers' offsets are inside the block.
#[expect(
    clippy::indexing_slicing,
    reason = "constant offsets, or places in a FAT below 128"
)]
fn short(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
```

Tests stand at the end of the file that they test, in `mod tests` with `#[cfg(test)]`. They can see the private parts, and they are not in the finished program. `cargo test` runs them. When you do not understand a function, look at its tests first: they are examples with real numbers.

## Why it is done this way

The project could have been written with fewer rules. A language with a garbage collector needs a runtime, memory in reserve, and pauses at moments that the program does not choose. The terminal has a budget of milliseconds for each round of its main loop. With ownership, memory is given back at a place that you can point to.

Something is deliberately absent. The crates named at the top of this chapter do not read a clock, do not touch a device and do not wait. Time comes in as a number, `now`; bytes come in as slices; results go out as values. That makes them testable on any computer. It also draws the border at which [chapter 5](05-rust-without-a-system.md) begins.

## Common misreadings

**"If it compiles, it is correct."** The compiler excludes certain kinds of mistake: use after the end, two writers, a forgotten variant. It does not know what a VT220 terminal should do. This is why there are tests.

## In larger systems

Large Rust programs use the same language with more machinery: threads, asynchronous runtimes, crates by the hundred. This project uses little of that. There is one core and one loop, and most crates have few dependencies or none. What you do meet is more care about size and time: arrays instead of lists, numbers with a fixed width, and loops with a limit.

## Summary

- Generic code gets a version of its own for each type. `dyn` uses one version and a table of functions.
- Traits are the seams at which hardware is replaced by a simulation.
- A closure is a function that brings variables along. Iterators chain small steps, and the compiler turns them into loops.
- Plain arithmetic stops on overflow, in releases too. Other intentions are written out: `checked_`, `saturating_`, `wrapping_`.
- What is not `pub` cannot be used outside its module, and `#[expect]` records why a rule is broken.

## Try it

- Reading and changing the timer queue: [lab 6](labs/06-calculate-then-test.md), step 1.

**1.** In `pop_expired`, what would happen if the line `self.entries[i] = None;` were missing? Would the compiler notice?

<details>
<summary>Answer</summary>

It would compile. The same timer would be returned by each call, and a loop that calls "until `None`" would never end. Ownership does not help here, since the timer's name is `Copy`. The test `expires_in_deadline_order` would find it: the second call would return `Blink` again.

</details>

**2.** Why does `schedule` return `Result<(), Full>` and not a `bool`?

<details>
<summary>Answer</summary>

A `bool` can be ignored without a trace, and the reader has to look up what `true` means. An unused `Result` gives a warning, and in this project's checks a warning stops the build. The name `Full` says what went wrong.

</details>

Next: the same language where there is no operating system beneath it, and where the compiler has to take your word, in [chapter 5](05-rust-without-a-system.md).
