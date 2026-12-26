# 4. Rust for reading this code

Every key you press at this terminal passes through Rust code that must not stop, must not wait, and must not write into the wrong memory. Much of what keeps it correct is not in comments but in the types, and the compiler checks it before the program exists. This chapter teaches the language up to the point where you can read the ordinary, safe part of the project: most of it.

**You need:** [chapter 3](03-the-machine.md) for bits, addresses, stack and heap. **Code:** [`crates/vts-board`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board), [`crates/vts-core`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core), [`crates/vts-usb`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-usb), [`crates/vts-fat`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat). These crates contain no unsafe code apart from one block in `vts-core`, and their tests run on an ordinary computer.

You do not have to remember all of this chapter. Read it once, then return to a heading when a later chapter uses it.

| Part | Headings |
| --- | --- |
| Values | [Functions and numbers](#functions-and-numbers), [Structs and methods](#structs-and-methods), [Enums and match](#enums-and-match), [Option, Result and the question mark](#option-result-and-the-question-mark) |
| Who holds what | [Ownership and moves](#ownership-and-moves), [Drop](#drop-the-end-of-a-value), [Borrowing](#borrowing), [Slices and strings](#slices-and-strings), [Lifetimes](#lifetimes), [Patterns that take data apart](#patterns-that-take-data-apart) |

Traits, generics, closures and the rest follow in [chapter 4b](04b-rust-for-many-types.md).

## The question

How can a program with no garbage collector and no operating system be sure that nobody uses memory that is gone, or changes data that somebody else is reading? And how do you read a language that answers this in its types?

## The idea

Think of a library with one unusual rule: each book has exactly one owner. The owner may lend it. Either many people read it at the same time, or one person writes in it, alone. Nobody may still hold a loan when the owner throws the book away.

Rust applies this rule to every value.

- *Owner*: the variable, field or list element that holds the value. When the owner goes away, the value is destroyed at that point.
- *Move*: the owner gives the value to somebody else, and may not use the old name any more.
- *Borrow*: a loan. `&value` lends it for reading, `&mut value` lends it for writing, exclusively.

The part of the compiler that checks this is the *borrow checker*. It works while the program is compiled. The finished kernel contains no trace of it, and no collector that looks for unused memory.

A worked example. A list holds three deadlines, `[300, 100, 200]`. Somebody borrows the first element, so they hold the address of the `300`. Now a fourth deadline is added. A growing list may need a larger piece of memory: the old elements are copied and the old piece is given back. The borrowed address now points to memory that belongs to nobody. In Rust, the second step does not compile while the first loan is in use. You will see the message under [Borrowing](#borrowing).

The next diagram shows what can happen to a value between its creation and its end.

```mermaid
stateDiagram-v2
    state "owned" as owned
    state "lent to readers" as shared
    state "lent to one writer" as unique
    state "destroyed" as gone
    [*] --> owned: created
    owned --> owned: moved to a new owner
    owned --> shared: borrow with &
    shared --> owned: last reader is finished
    owned --> unique: borrow with &mut
    unique --> owned: writer is finished
    owned --> gone: owner goes away
```

There is no arrow from *lent* to *destroyed*, and none between the two kinds of loan. That is the whole safety rule.

## Functions and numbers

The terminal keeps old lines of text, the scrollback, until memory becomes scarce. This function decides how many of them to drop:

[`crates/vts-core/src/memory.rs`, lines 29 to 39](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/memory.rs#L29-L39)

```rust
/// How many of the `lines` of scrollback to drop when `in_use` bytes of
/// the heap are in use against a limit of `limit`: none while within the
/// limit, else the older half (rounded up, so one line goes too).
/// Repeated checks converge: each one halves what is left.
pub const fn lines_to_drop(in_use: usize, limit: usize, lines: usize) -> usize {
    if in_use <= limit {
        0
    } else {
        lines.div_ceil(2)
    }
}
```

What to notice:

- `fn` declares a function. Each parameter has a type after a colon, and `->` names the type of the result.
- **There is no `return`.** The last expression of a block, without a semicolon, is its value. `if` is an expression as well, so the whole `if ... else ...` is the result. `return` exists and is used to leave early.
- `///` starts a documentation comment. `//` starts an ordinary one.
- `pub` makes the function visible outside its module, which is usually one file. `const` allows the compiler to call it while compiling; [chapter 5](05-rust-without-a-system.md) uses that. At run time it is an ordinary function.
- `lines.div_ceil(2)` calls a method on a number: divide and round up. With 7 lines the result is 4.

### Number types say their size

`usize` is a number type. Unlike Python's `int` and unlike JavaScript's `number`, each type has a fixed size, as in Go:

| Type | Holds | Used here for |
| --- | --- | --- |
| `u8`, `u16`, `u32`, `u64` | whole numbers from 0, in 8 to 64 bits | bytes, pixels, device registers, microseconds |
| `i32` and its family | the same with a sign | differences, scroll directions |
| `usize` | as wide as an address: 32 bits on the Pi, 64 on a current Mac | lengths, indexes, addresses |
| `bool`, `char` | true or false; one Unicode character (4 bytes) | |

The compiler never converts between them silently. Adding a `u16` to a `u32` is an error. There are three ways to convert, and the choice tells you what the author knew:

- `u32::from(x)`: always fits. If it could fail, this would not compile. (`::` leads into a type or module: this is the function `from` that belongs to `u32`.)
- `u16::try_from(x)`: may fail, so the result has to be checked.
- `x as u16`: cuts off what does not fit. If `x` is a `u32` with the value 70,000, the result is 4464. (Written directly, `70_000 as u16` is refused: the compiler sees that the number does not fit.)

`0x3f` is hexadecimal, `0b101` binary, `b'A'` the byte 65, and `1 << 3` a number with bit 3 set ([chapter 3](03-the-machine.md)).

### Names do not change unless they say so

`let` gives a value a name. The name cannot be assigned to again unless it is declared with `let mut`. This is stronger than `const` in JavaScript: without `mut`, the inside of the value cannot be changed through that name either. (A few library types make an exception; chapter 5 explains them. And a name that holds a loan for writing can change what was lent, as [Borrowing](#borrowing) shows.) `const` names a value that the compiler knows, such as `pub const FLASH_US: u64 = 100_000;`.

The type after the name is often left out, because the compiler infers it. The type is still fixed: `let` is not a Python variable that may hold a number now and a string later.

## Structs and methods

A *struct* is a group of named fields. This one is a colour:

[`crates/vts-core/src/lib.rs`, lines 39 to 64](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/lib.rs#L39-L64)

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

impl Rgb {
    /// Every bit the other way: as far from this colour as another can be.
    pub const fn inverse(self) -> Rgb {
        Rgb {
            r: !self.r,
            g: !self.g,
            b: !self.b,
        }
    }
    // ...
    pub const fn rgb565(self) -> u16 {
        (self.r as u16 >> 3) << 11 | (self.g as u16 >> 2) << 5 | self.b as u16 >> 3
    }
}
```

- `impl Rgb { ... }` contains the functions that belong to the type. The data and the functions are written apart. There is no class and no inheritance.
- `self` is the value on which the method is called: `colour.inverse()`. A function in `impl` without `self` is called through the type, as `Rgb::new(...)` would be. By convention `new` makes a new value; it is not a keyword.
- `Rgb { r: ..., g: ..., b: ... }` creates a value. All fields must be given. There is no half-filled object.
- `!` inverts all bits of a number, or a `bool`.
- `#[derive(...)]` asks the compiler to write standard abilities: `PartialEq` for `==`, `Debug` for printing in logs, `Default` for a default value. `Clone` and `Copy` are explained under [Ownership and moves](#ownership-and-moves).

`rgb565` packs three numbers of 8 bits into one of 16: 5 bits of red, 6 of green, 5 of blue. `as` binds more tightly than `>>`, and `<<` more tightly than `|`. For the light grey with all three channels at `0xc0`:

| Channel | Shifted right | Moved into place |
| --- | --- | --- |
| red | `0xc0 >> 3` = `0x18` | `0x18 << 11` = `0xc000` |
| green | `0xc0 >> 2` = `0x30` | `0x30 << 5` = `0x0600` |
| blue | `0xc0 >> 3` = `0x18` | `0x0018` |
| all, joined with `\|` | | `0xc618` |

The test in [the same file](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/lib.rs#L260-L268) expects exactly this value.

### A name around one value

Sometimes a struct has one field without a name:

[`crates/vts-core/src/lib.rs`, lines 66 to 94](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/lib.rs#L66-L94)

```rust
/// Drawing attributes of a cell, beyond its colours. A bit set; combine
/// the constants with `|`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attrs(pub u8);

impl Attrs {
    /// Drawn with the bold font, if there is one.
    pub const BOLD: u8 = 1 << 0;
    // ...
    /// Whether `bit`, one of the constants, is set.
    pub fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}
```

The field is reached with `.0`. This is the *newtype* pattern. In memory `Attrs` is one byte, but the compiler does not accept any other byte where an `Attrs` is expected. The project uses it for modifier keys, register addresses, passwords and more. A constant can also belong to a type; from outside it is written `Attrs::BOLD`.

## Enums and match

An *enum* is a type whose value is exactly one of several variants. Python and TypeScript have enums too, but in Rust each variant can carry data of its own:

[`crates/vts-core/src/bell.rs`, lines 14 to 31](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/bell.rs#L14-L31)

```rust
/// When to flash the screen.
#[derive(Default)]
pub struct Bell {
    flash: Flash,
    /// When the next bell counts.
    next: u64,
    /// Flashes so far.
    pub flashes: u32,
}

#[derive(Default)]
enum Flash {
    #[default]
    Off,
    /// To be drawn, or being drawn.
    Wanted,
    Until(u64),
}
```

When the host sends a bell character, the screen flashes in inverse colours. `Flash` has three states. Only one of them has a time, and the time exists only in that state. There is no field `until` that means nothing while the flash is off, and nobody can read it by mistake. `#[default]` marks the variant that `Default` gives, here `Off`. The closest thing elsewhere is a discriminated union in TypeScript. Go has no direct equivalent.

`match` looks at an enum and has *arms*, which together have to cover every variant. Like `if`, it is an expression: the value of the chosen arm is the value of the whole `match`.

[`crates/vts-core/src/render.rs`, lines 55 to 71](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/render.rs#L55-L71)

```rust
    /// The rotation in degrees.
    pub fn degrees(self) -> u32 {
        match self {
            Rotation::R0 => 0,
            Rotation::R90 => 90,
            Rotation::R180 => 180,
            Rotation::R270 => 270,
        }
    }

    /// Logical size of a display with physical size `size`.
    pub fn logical(self, (w, h): (u32, u32)) -> (u32, u32) {
        match self {
            Rotation::R0 | Rotation::R180 => (w, h),
            Rotation::R90 | Rotation::R270 => (h, w),
        }
    }
```

`Rotation` is an enum with four variants and no data: [`R0`, `R90`, `R180` and `R270`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/render.rs#L31-L41). Here `Rotation::R0 | Rotation::R180` is one arm for two of them. `logical` also takes its second parameter apart: `(w, h)` gives names to the two halves of a pair. Such a pair is a *tuple*.

### Break the rule: forget a variant

*This example is not in the project.* It decides whether a USB device needs a special kind of transfer, and forgets one speed:

```rust
enum Speed {
    High,
    Full,
    Low,
}

fn needs_split(speed: Speed) -> bool {
    match speed {
        Speed::High => false,
        Speed::Full => true,
    }
}
```

```text
error[E0004]: non-exhaustive patterns: `Speed::Low` not covered
  --> arm.rs:8:11
   |
 8 |     match speed {
   |           ^^^^^ pattern `Speed::Low` not covered
   |
note: `Speed` defined here
  --> arm.rs:1:6
   |
 1 | enum Speed {
   |      ^^^^^
...
 4 |     Low,
   |     --- not covered
   = note: the matched value is of type `Speed`
help: ensure that all possible cases are being handled by adding a match arm with a wildcard pattern or an explicit pattern as shown
   |
10 ~         Speed::Full => true,
11 ~         Speed::Low => todo!(),
   |
```

A `match` must be *exhaustive*: it must cover every possible value. In Python, JavaScript and Go a forgotten case is found when it happens. Here the program does not exist until the case is handled. The benefit comes later: when somebody adds a state to a driver, the compiler lists each `match` that has to learn about it.

An arm `_ => ...` catches everything else. It is convenient, and it switches this help off. That is why the drivers of this project often list all the states, even those for which nothing is done. An arm can have a condition, `Some(n) if n > 0 => ...`, called a *guard*.

Three shorter forms appear all the time:

- `if let Some(x) = value { ... }`: do something for one variant only.
- `matches!(value, Flash::Off)`: is it this variant? The result is a `bool`.
- `if let Some(a) = x && a > 3 { ... }`: patterns and conditions chained with `&&`. This works since the 2024 edition of the language, which the project uses ([Edition Guide](https://doc.rust-lang.org/edition-guide/rust-2024/let-chains.html)).

## Option, Result and the question mark

In Python any variable may hold `None`, and in JavaScript `null` or `undefined`. A Rust variable cannot. If a value can be missing, its type says so. `Option<T>` is an ordinary enum from the standard library:

```rust
enum Option<T> {
    None,
    Some(T),
}
```

`T` stands for any type, so `Option<u64>` is a time or nothing. The system timer uses it to say "read again":

[`crates/vts-board/src/systimer.rs`, lines 42 to 47](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/systimer.rs#L42-L47)

```rust
/// Combine two reads of the high word around one of the low word into a
/// 64-bit time: if the high word changed, the low word wrapped in between
/// and is read again by the caller. Returns `None` in that case.
pub fn combine(hi_before: u32, lo: u32, hi_after: u32) -> Option<u64> {
    (hi_before == hi_after).then(|| u64::from(hi_before) << 32 | u64::from(lo))
}
```

The timer has 64 bits but is read in halves of 32. If the high half changed between two reads, the low half has started again from 0, and the combination would be wrong by 71 minutes. The function answers `None`. `(condition).then(|| value)` gives `Some(value)` if the condition is true, and otherwise `None`. The part `|| value` is a small function without a name; see [Closures](04b-rust-for-many-types.md#closures).

You cannot forget the check. This example, not in the project, tries to calculate with an `Option` directly. (The `!` in `println!` marks a [macro](04b-rust-for-many-types.md#macros-and-attributes). This one prints a line, and later `vec!` makes a list.)

```rust
fn next_deadline() -> Option<u64> {
    Some(100)
}

fn main() {
    let wait = next_deadline() - 40;
    println!("{wait}");
}
```

The compiler answers ``cannot subtract `{integer}` from `Option<u64>` `` (error E0369). In JavaScript, `undefined - 40` is `NaN`, and the mistake travels on.

`Result<T, E>` is the same idea for something that can fail. It is `Ok(value)` or `Err(reason)`. There are no exceptions. A function that can fail says so in its type. If you call it and ignore the result, the compiler warns; in this project's normal checks a warning stops the build.

### What you do with one

| Written as | Meaning |
| --- | --- |
| `x?` | take the value, or return the `None` or `Err` to my caller |
| `x.unwrap_or(7)` | the value, or 7 |
| `x.map(...)` | change the value if there is one |
| `x.ok_or(Full)` | make a `Result` from an `Option`: `None` becomes `Err(Full)` |
| `x.is_some()`, `x.is_none()` | only ask |
| `x.unwrap()`, `x.expect("...")` | the value, or stop the program with a panic |

`?` is the most frequent. It is what `if err != nil { return err }` does in Go, in one character. The function around it has to return the same kind of thing: an `Option` for a `?` on an `Option`, a `Result` for a `?` on a `Result`. With errors it does one more thing: it converts the reason into the caller's error type, if such a conversion was written ([the Rust book, 9.2](https://doc.rust-lang.org/book/ch09-02-recoverable-errors-with-result.html)).

`unwrap` is for tests. In the kernel a panic restarts the board, so [chapter 9](09-faults-and-watchdog.md) treats it as the last resort. Checks in the build flag each use of `unwrap` in the project's own crates.

`Option` often costs no memory. A reference can never be the address 0, so the compiler uses that value for `None`. With this project's compiler, `Option<&u8>` is as large as `&u8`, and `Option<char>` as large as `char`. `Option<u32>` has no spare value and needs 8 bytes instead of 4.

## Ownership and moves

Now the rule from the beginning, in code. *This example is not in the project.*

```rust
struct Frame {
    bytes: Vec<u8>,
}

fn send(frame: Frame) {
    println!("sent {} bytes", frame.bytes.len());
}

fn main() {
    let frame = Frame { bytes: vec![1, 2, 3] };
    send(frame);
    println!("{}", frame.bytes.len());
}
```

`Vec<u8>` is a list of bytes that can grow, like a Python list or a Go slice with `append`. The numbers are on the heap; the `Vec` itself holds an address, a length and a capacity. `send(frame)` *moves* the frame: `send` is its owner now, and when `send` ends, the frame is destroyed. The last line uses a name that owns nothing.

```text
error[E0382]: borrow of moved value: `frame`
  --> moved.rs:12:20
   |
10 |     let frame = Frame { bytes: vec![1, 2, 3] };
   |         ----- move occurs because `frame` has type `Frame`, which does not implement the `Copy` trait
11 |     send(frame);
   |          ----- value moved here
12 |     println!("{}", frame.bytes.len());
   |                    ^^^^^^^^^^^ value borrowed here after move
   |
note: consider changing this parameter type in function `send` to borrow instead if owning the value isn't necessary
  --> moved.rs:5:16
   |
 5 | fn send(frame: Frame) {
   |    ----        ^^^^^ this parameter takes ownership of the value
   |    |
   |    in this function
note: if `Frame` implemented `Clone`, you could clone the value
  --> moved.rs:1:1
   |
 1 | struct Frame {
   | ^^^^^^^^^^^^ consider implementing `Clone` for this type
...
11 |     send(frame);
   |          ----- you could clone this value
```

Read such a message from the arrows. Line 10 says why the type moves, line 11 where it moved, line 12 where it was used again. In Python, JavaScript and Go this program works, since both names point to the same object and a collector keeps it alive. The price there is a collector, and the uncertainty about who else may change the object.

Two repairs are possible. Lend the frame, `send(&frame)`, with `fn send(frame: &Frame)`. Or make a second one with `frame.clone()`, which copies the numbers too. An assignment or the passing of an argument never copies heap data in Rust. Such a copy always takes a call that you can see, such as `clone` or `to_vec`.

### Copy types

Small values without an owner's duty are copied instead of moved. For numbers, `bool`, `char` and shared references, `let b = a;` leaves both usable. A struct joins them with `#[derive(Clone, Copy)]`, as `Rgb` did. This is allowed only if all its fields are `Copy`. A struct with a `String` or `Vec` in it cannot be, because then two owners would give back the same memory. The compiler says so (error E0204).

So when you read `let x = y;`, ask for the type. For `Rgb` it is a copy. For `Frame` it is a handover.

### Moving on purpose

A method can take `self` by value, and then it uses its object up (unless the type is `Copy`). In [chapter 10](10-heap.md) a value stands for the free memory of the board, and `start(self)` gives it to the heap. After that nobody can clear this memory any more, since nobody has the value. A handover in the type system replaces a rule in a manual.

## Drop: the end of a value

When an owner goes out of *scope*, that is, at the closing brace of its block, the value is destroyed. If its type has a function `drop`, that function runs first. A program for the developer's computer uses this for a temporary directory:

[`crates/vts-tools/src/temp.rs`, lines 12 to 43](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-tools/src/temp.rs#L12-L43)

```rust
/// A new directory in `TMPDIR` that only the user can read. It goes away with the value.
pub struct TempDir(PathBuf);
// ...
impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("{} is left over: {e}", self.0.display());
        }
    }
}
```

`impl Drop for TempDir` means: this is how `TempDir` does what `Drop` asks for. (`Drop` is a *trait*, explained in [chapter 4b](04b-rust-for-many-types.md#traits).) The directory exists as long as the value. Nobody calls a clean-up function, and nobody can forget it, whether the function ends normally, with `return` or with `?`.

This resembles `with` in Python or `defer` in Go. The difference is that it belongs to the value and not to the place where it is used. It is not like Python's `__del__`: the moment is fixed. Fields are destroyed after their struct, in the order in which they are declared, and local variables in the opposite order of their declaration ([Reference, Destructors](https://doc.rust-lang.org/reference/destructors.html)).

Three things to remember:

- `let _guard = make();` keeps the value to the end of the block, although nobody uses the name. `let _ = make();` does not keep it: a temporary value is destroyed at the end of the statement. In this project `let _ =` mostly throws away a `Result` on purpose.
- A value that has moved away is not destroyed here. Its new owner does that.
- **On the board, `drop` does not run after a panic. Nor does it run for a value that lives until the end of a function, if that function never returns.** Values made inside a loop or an inner block are dropped there as usual. [Chapter 5](05-rust-without-a-system.md#panic-the-last-function) returns to this.

## Borrowing

Most functions need a value only for a moment, so they borrow it. A *reference* is an address of which the compiler knows two things: that it is valid, and what may be done with it.

| Written as | Name | Allows | How many at once |
| --- | --- | --- | --- |
| `&value` | shared reference | reading | any number |
| `&mut value` | exclusive reference | reading and changing | one, and no shared one beside it |

`*r` is the value to which `r` refers. It is needed for assignments such as `*r = 5`; methods find it by themselves.

Methods show their needs in the first parameter. This is often the most useful thing in a signature:

| First parameter | The method |
| --- | --- |
| `&self` | only looks |
| `&mut self` | changes the object |
| `self` | uses it up, or copies it if the type is `Copy` |
| `mut self` | the same, and may change the value, which is now its own |

In `vts-usb` a new report from a keyboard is compared with the last one. The signature says that the memory of the last report changes, that the new report is only read, and that nothing is kept:

[`crates/vts-usb/src/hid.rs`, line 32](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-usb/src/hid.rs#L32)

```rust
    pub fn report(&mut self, report: &[u8], emit: &mut impl FnMut(KeyEvent)) {
```

(The last parameter is a function that is called for each key event. [Closures](04b-rust-for-many-types.md#closures) explains it.)

### Break the rule: change what somebody reads

This is the list of deadlines from the beginning. *It is not in the project.*

```rust
fn main() {
    let mut deadlines = vec![300, 100, 200];
    let first = &deadlines[0];
    deadlines.push(400);
    println!("{first}");
}
```

```text
error[E0502]: cannot borrow `deadlines` as mutable because it is also borrowed as immutable
 --> borrowed.rs:4:5
  |
3 |     let first = &deadlines[0];
  |                  --------- immutable borrow occurs here
4 |     deadlines.push(400);
  |     ^^^^^^^^^^^^^^^^^^^ mutable borrow occurs here
5 |     println!("{first}");
  |                ----- immutable borrow later used here
```

A loan lasts until its last use, not to the end of the block. If you delete the line with `println!`, the program compiles, because `first` is no longer in use when the list grows. Swapping lines 4 and 5 helps as well.

In Python, changing a list while a loop runs over it gives surprising results. In Go, `append` may or may not move the data, and an old slice may or may not see the change. Here the question does not arise.

The rule is useful even where no memory is freed. In [chapter 15b](15b-usb-controller.md#rust-note-a-borrow-that-guards-hardware) a method lends out the buffer that the USB controller fills. While somebody reads it, the method that would start the next transfer cannot be called, because it needs `&mut self`. A race with the hardware has become a message from the compiler.

## Slices and strings

A *slice* is a loan of a row of elements: an address and a length. Its type is `&[u8]` for bytes, or `&mut [u8]` if they may be changed.

| Type | What it is |
| --- | --- |
| `[u8; 6]` | an array: exactly 6 bytes, the length is part of the type |
| `Vec<u8>` | a list on the heap that can grow; owns its bytes |
| `&[u8]` | a view of some bytes that belong to somebody else |
| `String` | text on the heap that can grow; owns it |
| `&str` | a view of text |

`&data[4..8]` is a slice of four elements, 4 to 7. `4..=8` would include the 8, and `&data[4..]` goes to the end. Go's slices look alike, but a Rust slice cannot grow and does not keep the data alive. A function that takes `&[u8]` also accepts `&v` for a `Vec<u8>`, and one that takes `&str` accepts `&s` for a `String`: the compiler makes the view.

Text is always valid UTF-8. A `&str` is therefore more than bytes, and a function that has bytes must check them: `core::str::from_utf8(bytes)` returns a `Result`. Text is not indexed by character number.

An index outside a slice, `data[99]`, is a panic. It never reads the neighbouring memory. Code that handles data from outside, for example from a USB device, avoids even this. `data.get(99)` returns an `Option`, and `split_at_checked` cuts a slice in two or answers `None`.

## Lifetimes

If a function returns a reference, how long is it valid? Usually the compiler works it out: with one reference going in and one coming out, the second borrows from the first. When several go in, the author has to say it, except in a method with `&self` or `&mut self`: there the result borrows from the object, unless the author says otherwise. The kernel reads its options from one line of text such as `vts.rotate=90 vts.lang=pl_PL`:

[`crates/vts-board/src/atags.rs`, lines 46 to 51](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/atags.rs#L46-L51)

```rust
/// Value of `key=value` in a command line.
pub fn arg<'a>(cmdline: &'a str, key: &str) -> Option<&'a str> {
    cmdline
        .split_ascii_whitespace()
        .find_map(|word| word.strip_prefix(key)?.strip_prefix('='))
}
```

`'a` is a *lifetime*. Read the signature like this: "the result is a piece of `cmdline`, and is valid as long as `cmdline` is; it has nothing to do with `key`." The name `'a` has no meaning of its own.

The body cuts the line into words and tries each one. `find_map` calls the function between the parentheses for each word, and stops at the first that gives `Some`. Watch the `?` in it. It leaves only this small function, not `arg`: a word that does not begin with `key` gives `None`, and the search goes on with the next word.

A lifetime does nothing at run time, and it never makes a value live longer. It describes, and the compiler checks the description. This version, not in the project, returns a piece of a text that ends with the function:

```rust
fn first_word(line: &str) -> &str {
    let copy = line.to_uppercase();
    copy.split(' ').next().unwrap_or("")
}
```

```text
error[E0515]: cannot return value referencing local variable `copy`
 --> dangling.rs:3:5
  |
3 |     copy.split(' ').next().unwrap_or("")
  |     ----^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
  |     |
  |     returns a value referencing data owned by the current function
  |     `copy` is borrowed here
```

With a garbage collector, a reference keeps its object alive. Here it is the other way round: the object has to outlive the reference, or the program does not compile.

A struct can hold references too, and then its type carries the lifetime:

[`crates/vts-core/src/font.rs`, lines 127 to 134](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/font.rs#L127-L134)

```rust
#[derive(Clone, Copy)]
pub struct PackedFont<'a> {
    width: u32,
    height: u32,
    count: usize,
    codes: &'a [u8],
    bitmaps: &'a [u8],
}
```

A `PackedFont` does not contain the glyphs, but looks at bytes that belong to somebody else. So it cannot outlive them. In the kernel these bytes are part of the program, and the type is `PackedFont<'static>`. `'static` means "as long as the program runs". `&'static str` is the type of each text in quotation marks. `<'_>` means "some lifetime, and it does not matter here which".

## Patterns that take data apart

`let`, `match` and `if let` all use *patterns*. A pattern has the form of a value, with names at the places that you want to have. It is like destructuring in JavaScript or Python, but the compiler checks whether it always fits.

Here is a whole parser for data from outside. The boot firmware leaves a list of tags in memory. Each starts with 8 bytes: its size in words of 4 bytes, and its kind. One of them holds the command line.

[`crates/vts-board/src/atags.rs`, lines 20 to 44](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/atags.rs#L20-L44)

```rust
/// The command line, if `memory` starts with a valid ATAG list with one.
pub fn cmdline(memory: &[u8]) -> Option<&str> {
    let mut rest = memory;
    for i in 0..MAX_TAGS {
        let (header, _) = rest.split_first_chunk::<8>()?;
        let [a, b, c, d, tag @ ..] = *header;
        let size = u32::from_le_bytes([a, b, c, d]) as usize;
        let tag = u32::from_le_bytes(tag);
        if i == 0 && tag != ATAG_CORE {
            return None;
        }
        if tag == ATAG_NONE {
            return None;
        }
        let (whole, next) = rest.split_at_checked(size.checked_mul(4)?)?;
        // A size below 2 does not even cover the header.
        let body = whole.get(8..)?;
        if tag == ATAG_CMDLINE {
            let line = body.split(|&b| b == 0).next()?;
            return core::str::from_utf8(line).ok();
        }
        rest = next;
    }
    None
}
```

What to notice:

- `split_first_chunk::<8>()` cuts off the first 8 bytes as an array of type `&[u8; 8]`, or gives `None` if there are fewer. The result is a pair, and `_` says that its second half is not needed. `::<8>` passes a value for the type's parameter; read it as "with 8".
- `let [a, b, c, d, tag @ ..] = *header;` takes this array apart. `..` stands for the rest, and `tag @ ..` gives the rest the name `tag`. As the array has 8 elements, `tag` has 4, and the compiler knows it. This line cannot fail.
- `u32::from_le_bytes` makes a number from 4 bytes, the lowest first.
- `let tag = ...` uses the name `tag` a second time. This is allowed and creates a new variable that hides the old one, called *shadowing*. It is common when the same thing changes its form.
- `for i in 0..MAX_TAGS` counts from 0 to one below `MAX_TAGS`, and so limits the loop. Damaged data cannot keep the machine busy for ever.
- `size.checked_mul(4)?` multiplies, or leaves with `None` if the result is too large. The size comes from outside and could be anything.
- `|&b| b == 0` is a small function that says where to cut the text. `next()` takes the first piece.
- **Five times something can be missing, and each time `?` ends the function with `None`.** `.ok()` does the same for text that is not valid UTF-8: it turns a `Result` into an `Option`. There is no index that could be out of range.

Two more forms belong here. `let ... else` names the good case and leaves otherwise. The `else` part must leave: `return`, `break`, `continue` or a panic. From the USB crate, with a slice pattern in the middle:

[`crates/vts-usb/src/hid.rs`, lines 32 to 35](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-usb/src/hid.rs#L32-L35)

```rust
    pub fn report(&mut self, report: &[u8], emit: &mut impl FnMut(KeyEvent)) {
        let Some((&modifiers, rest)) = report.split_first() else {
            return;
        };
```

`split_first` returns `Some((first, rest))` or `None`. The report is empty? Return. Otherwise go on with two names and no further nesting. The line `Some((&modifiers, rest))` takes the first byte by value; `&` in a pattern removes one reference.

And a slice can be matched by its beginning. When a user types a password, arrow keys arrive as several bytes that start with the escape character. The arm [`[0x1b, ..] => {}`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-session/src/password.rs#L36) ignores them: "the byte `0x1b`, followed by anything".

## Common misreadings

**"`&mut` means that something is changed."** Not quite. It means that nobody else can look at the value during this loan. Permission to change follows from that.

**"A move copies the object to a new place, so it is slow."** A move copies at most the bytes of the value itself. For a `Vec` with a megabyte in it these are the address, length and capacity: 12 bytes on the Pi. Often the compiler removes even this copy. (For large arrays inside a value, a move can indeed copy a lot. [Chapter 21b](21b-secrets-and-randomness.md#version-3-a-move-leaves-a-copy) shows why this matters for secrets.)

**"The code avoids errors because it has no `unwrap`."** The errors are still there. They are in the types, and somebody has decided for each what happens. Look for `?`, `unwrap_or` and `let ... else` to find the decisions.

## Summary

- Each value has one owner. It moves, is lent, or ends; the compiler checks all three.
- Many readers or one writer, never both. `&self`, `&mut self` and `self` tell you what a method does with its object.
- `Option` and `Result` put "missing" and "failed" into the type. `?` passes them on.
- Enums carry data, and `match` has to cover every variant.
- Patterns take data from outside apart without an index that could be out of range.

## Try it

- Breaking the rules of ownership on purpose: [lab 3](labs/03-the-compiler-says-no.md), steps 1 and 7.

**1.** `fn arg<'a>(cmdline: &'a str, key: &str) -> Option<&'a str>`. A caller builds the key in a temporary `String`, calls `arg`, and drops the `String`. May they use the result afterwards?

<details>
<summary>Answer</summary>

Yes. The signature ties the result to `cmdline` only. If both parameters had the lifetime `'a`, the compiler would refuse this use.

</details>

**2.** `split_first_chunk::<8>()` is called with 5 bytes. What does it return, and what does the `?` behind it do?

<details>
<summary>Answer</summary>

It returns `None`, because there are fewer than 8 bytes. The `?` then ends the function at once, and the function itself returns `None`. Nothing is read beyond the 5 bytes.

</details>

Next: code that works for many types, and the tools that hold a large program together, in [chapter 4b](04b-rust-for-many-types.md).
