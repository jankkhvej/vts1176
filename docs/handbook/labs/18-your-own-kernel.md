# Lab 18. Your own kernel

**Goal:** add three things to the kernel that were not there: a greeting in the boot log, two faults, and a line on the screen.

**You need:** [lab 5](05-first-boot.md), [lab 7](07-faults-on-purpose.md). **Chapters:** [4](../04-rust-to-read.md), [6](../06-power-on.md), [9](../09-faults-and-watchdog.md). **Wait:** a minute.

This time, keep your work. You are on a branch of your own.

## Steps

**1. A new word for the command line.** In [`crates/vts-kernel/src/main.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L110-L116), call a new function right after the command line has been logged:

```diff
     let boot = start_hardware(boot_tags);
     log_command_line(&boot);
+    greet(&boot);
     start_watchdog(&boot);
```

Add the function itself further down, above [the comment of `log_command_line`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L239-L241):

```rust
// not in the project
/// `vts.hello=NAME` greets NAME in the boot log.
fn greet(boot: &Boot) {
    if let Some(name) = boot.arg("vts.hello") {
        let _ = write!(console::Log, "hello, {name}, from the kernel\r\n");
    }
}
```

**2. Two new faults.** In [`crates/vts-kernel/src/faulttest.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/faulttest.rs#L171-L172), add two arms to the `match`, before `"svc"`:

```rust
// not in the project
"index" => {
    let _ = write!(out, "expect a panic: index out of bounds\r\n");
    let numbers = [10, 20, 30];
    black_box(numbers[black_box(3usize)]);
}
"wrap" => {
    let _ = write!(out, "expect a panic: a sum that wraps around\r\n");
    black_box(black_box(255u8) + 1);
}
```

**3. Build, and greet yourself.**

```sh
scripts/build-kernel.sh
scripts/run-qemu.sh --cmdline "vts.hello=Ada vts.run=demo"
```

```text
...
r2 = 0x0 (ATAGS found at 0x100), cmdline: vts.hello=Ada vts.run=demo vts.watchdog=off (+0 firmware words)
hello, Ada, from the kernel
...
```

**4. Cause your faults.** What does the kernel say, and what would the same mistakes do in a language that does not check?

```sh
scripts/run-qemu.sh --cmdline "vts.fault=index"
```

```text
...
fault test index: expect a panic: index out of bounds
...
*** panic while running a fault test
    index out of bounds: the len is 3 but the index is 3
heap: 0 of 251658240 bytes in use, peak 3665495, 0 refused
stopped.
```

```sh
scripts/run-qemu.sh --cmdline "vts.fault=wrap"
```

```text
...
fault test wrap: expect a panic: a sum that wraps around
...
*** panic while running a fault test
    attempt to add with overflow
...
stopped.
```

**5. Something to see.** In [`crates/vts-core/src/sample.rs`, line 85](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/sample.rs#L80-L88), change the first line of the sample page. Keep the beginning and the end:

```diff
-    out.put("\x1b[H\x1b[2J\x1b[1mVTS1176\x1b[m main loop demo: no host yet, this page is fed to the terminal engine\r\n\r\n");
+    out.put("\x1b[H\x1b[2J\x1b[1mVTS1176\x1b[m \x1b[1;32mchanged by me\x1b[m, \x1b[4:3mand curly\x1b[m, this page is fed to the terminal engine\r\n\r\n");
```

Build, and boot with `--cmdline "vts.run=demo" -display cocoa`. The first line has bold green text now, and a wavy underline.

**6. Let the strict reader look at it.** The project's own rules for the kernel are checked with:

```sh
cargo kernel-clippy
```

There should be no warning.

**7. Keep it:**

```sh
git commit -am "My first kernel"
```

## What to notice

- `boot.arg` returns an `Option`. Without `vts.hello` there is nothing to greet, and `if let` says so without a special value.
- `write!` works without an operating system. It needs only a type that can take text, here `console::Log`.
- The `\r\n` at the end is necessary. A serial line has no operating system that adds the `\r`.
- `black_box` hides a value from the compiler. Without it, the compiler might find the mistake itself and refuse to build.
- The sum in `wrap` is checked although this is an optimised build. The project has switched that on in [`Cargo.toml`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/Cargo.toml#L150).
- The message has no line number. The kernel is built without them. [Lab 7](07-faults-on-purpose.md) shows how to find the place from an address.

## If it fails

- **`fault test index: unknown test`:** the new arm is not in the kernel that ran, or stands after the arm that catches all other names.
- **No greeting:** look at the line `cmdline:`. If your word is not there, it was not passed on.

## Where to go from here

Some things to try, without a solution here:

- Make `greet` say something else when the last start was after a fault. `boot.last` knows it.
- Add a layout, or a colour to the sample page, and a test for it.
- Read [chapter 27](../27-key-press-again.md), choose one step of the way, and find the test that protects it.
