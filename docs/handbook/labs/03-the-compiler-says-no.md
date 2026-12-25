# Lab 3. The compiler says no

**Goal:** break seven rules of Rust in the real code of the terminal, one at a time, and read what the compiler answers. The seventh mistake gets past it.

**You need:** [lab 2](02-inside-the-kernel-image.md). **Chapters:** [4](../04-rust-to-read.md), [5](../05-rust-without-a-system.md), [5b](../05b-rust-at-compile-time.md), [19](../19-async-without-a-runtime.md), [20b](../20b-tcp.md). **Wait:** a minute in all.

Before each command, say what you expect. After each step, run `git restore .`.

`cargo kernel` is a shortcut from [`.cargo/config.toml`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/.cargo/config.toml#L5-L13) that builds the kernel without making an image.

## Steps

**1. Give a value away and use it again.** The SD card's driver goes to the main loop at the end of [`kernel_main`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L112-L123). Drop it shortly before:

```diff
     tests::run(&boot, &mut card);
+    drop(card);
     run_terminal(&boot, card, file, crypto_ok)
```

```sh
cargo kernel
```

```text
error[E0382]: use of moved value: `card`
   --> crates/vts-kernel/src/main.rs:123:25
    |
118 |     let mut card = sd::init();
    |         -------- move occurs because `card` has type `Option<Sd<Emmc>>`, which does not implement the `Copy` trait
...
122 |     drop(card);
    |          ---- value moved here
123 |     run_terminal(&boot, card, file, crypto_ok)
    |                         ^^^^ value used here after move
...
```

**2. Forget a case.** In [`crates/vts-core/src/render.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/render.rs#L55-L63), delete the line for 270 degrees:

```diff
             Rotation::R180 => 180,
-            Rotation::R270 => 270,
         }
```

```sh
cargo check --locked -p vts-core
```

```text
error[E0004]: non-exhaustive patterns: `Rotation::R270` not covered
  --> crates/vts-core/src/render.rs:57:15
   |
57 |         match self {
   |               ^^^^ pattern `Rotation::R270` not covered
...
help: ensure that all possible cases are being handled by adding a match arm with a wildcard pattern or an explicit pattern as shown
   |
60 ~             Rotation::R180 => 180,
61 ~             Rotation::R270 => todo!(),
   |
...
```

**3. Leave out `unsafe`.** In [`crates/vts-kernel/src/cpu.rs`, line 14](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/cpu.rs#L14), delete the word `unsafe`, and leave the braces. Then `cargo kernel`:

```text
...
error[E0133]: use of inline assembly is unsafe and requires unsafe block
  --> crates/vts-kernel/src/cpu.rs:14:7
...
   = note: inline assembly is entirely unchecked and can cause undefined behavior
...
```

**4. Add `unsafe` where it is forbidden.** Append this to the end of `crates/vts-board/src/timerq.rs`:

```rust
// not in the project
pub fn peek() -> u32 {
    unsafe { *(0x2000_3004 as *const u32) }
}
```

```sh
cargo check --locked -p vts-board
```

```text
error: usage of an `unsafe` block
...
note: the lint level is defined here
   --> crates/vts-board/src/lib.rs:13:11
    |
 13 | #![forbid(unsafe_code)]
    |           ^^^^^^^^^^^
...
```

**5. Name a register that cannot exist.** In [`crates/vts-kernel/src/timer.rs`, line 17](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/timer.rs#L15-L21):

```diff
-const CLO: Reg = BASE.plus(0x04);
+const CLO: Reg = BASE.plus(0x06);
```

```sh
cargo kernel
```

```text
error[E0080]: evaluation panicked: assertion failed: offset < PERIPHERAL_SIZE && offset.is_multiple_of(4)
  --> crates/vts-kernel/src/timer.rs:17:18
   |
17 | const CLO: Reg = BASE.plus(0x06);
   |                  ^^^^^^^^^^^^^^^ evaluation of `timer::CLO` failed inside this call
...
```

Now try to go around the check, with `const CLO: Reg = Reg(0x2000_3004);`:

```text
error[E0423]: cannot initialize a tuple struct which contains private fields
...
14 | pub(crate) struct Reg(usize);
   |                       ^^^^^ private field
...
```

**6. Break a sum.** In [`crates/vts-kernel/src/ssh.rs`, line 39](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/ssh.rs#L33-L42), let the host send twice as much at once:

```diff
-const RECEIVE: usize = 16 * 1024;
+const RECEIVE: usize = 32 * 1024;
```

`cargo kernel`:

```text
error[E0080]: evaluation panicked: assertion failed: RECEIVE + RECEIVE / 1000 * 90 <= RX_FIFO
  --> crates/vts-kernel/src/ssh.rs:42:15
...
```

**7. Hold a borrow for too long.** In [`crates/vts-files/src/lib.rs`, lines 300 to 306](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-files/src/lib.rs#L300-L306), take away a pair of braces that looks useless:

```diff
     async fn read(&mut self, first: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
-        {
-            let Shared { card, now } = &mut *self.0.borrow_mut();
-            card.read(first, buf.len(), *now)?;
-        }
+        let Shared { card, now } = &mut *self.0.borrow_mut();
+        card.read(first, buf.len(), *now)?;
         self.finish(buf).await
     }
```

```sh
cargo test --locked -p vts-files
```

It compiles. Then:

```text
...
---- a_card_changed_between_two_jobs stdout ----

thread 'a_card_changed_between_two_jobs' (...) panicked at crates/vts-files/src/lib.rs:280:53:
RefCell already borrowed
...
test result: FAILED. 1 passed; 11 failed; 0 ignored; 0 measured; 0 filtered out; finished in ...
...
```

## What to notice

- In step 1 the message tells the story of the value in order: where it was made, where it went, where it was missed.
- In step 2 the compiler proposes `todo!()`. That would compile, and panic on a screen that is turned by 270 degrees. The project's own lints warn about `todo!`.
- In steps 5 and 6 no program ran. The compiler itself did the sum, because the result is a constant. Try `0x0c` in step 5: it compiles, although it is a different register. The type proves that the address is possible, not that it is the one you meant.
- In step 7 the rule is the same as in chapter 4, many readers or one writer. But `RefCell` checks it while the program runs, so the compiler has nothing to object to. The braces ended the borrow before the `.await`. In the kernel, this mistake would stop the terminal at the first access to the card. The tests find it on your desk.

## If it fails

- **`cargo kernel` succeeds:** the change was not saved, or `git restore .` came too early. Look at `git diff`.
- **Errors in other files:** a change from an earlier step is still there.

## Clean up

```sh
git restore .
```

Next: [lab 4](04-volatile-in-machine-code.md) shows a mistake that no compiler reports.
