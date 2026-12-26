# Lab 1. Tools and tests

**Goal:** a computer on which everything builds, and a first look at how much of a bare-metal terminal can be tested without the metal.

**You need:** the tools and the tree from [the list of labs](README.md). **Chapters:** [2](../02-code-map.md), [25](../25-testing.md). **Wait:** a few minutes the first time.

## Steps

**1. Test one crate.** Rustup installs the compiler now, if it is not there yet.

```sh
cargo test --locked -p vts-board
```

```text
...
test wdog::tests::timeout_in_1_65536_seconds ... ok
...
test result: ok. 69 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in ...
...
```

`vts-board` holds what the kernel knows about the hardware, written so that it needs no hardware.

**2. Test everything.**

```sh
cargo test --locked 2>&1 | tee ../work/tests.txt | grep '^test result' | awk '{ passed += $4; failed += $6; ignored += $8 } END { print passed, failed, ignored }'
```

```text
1630 0 8
```

**3. Look at the 8 tests that were ignored.**

```sh
grep 'ignored, ' ../work/tests.txt
```

```text
test a_card_of_8_gb ... ignored, attaches disk images, macOS only
test a_small_card ... ignored, attaches disk images, macOS only
test macos_checks_a_card_with_larger_clusters ... ignored, attaches disk images, macOS only
test macos_checks_a_small_card ... ignored, attaches disk images, macOS only
test a_key_that_is_not_known ... ignored, starts sshd
test a_session ... ignored, starts sshd
test card::tests::ejected_without_being_asked ... ignored, attaches disk images, macOS only
test card::tests::what_was_written_is_read ... ignored, attaches disk images, macOS only
```

**4. See how the build defends itself.** Give it the wrong C compiler on purpose, the one that Apple ships:

```sh
VTS_CLANG=/usr/bin/clang cargo build --locked -p vts-crypto
```

```text
error: failed to run custom build command for `vts-crypto v0.2.0 (...)`
...
  thread 'main' (...) panicked at crates/vts-crypto/cbuild.rs:91:5:
  /usr/bin/clang is "Apple clang version 21.0.0 (clang-2100.5.3.3)", but the C code is checked with "clang version 23.1.8" only
...
```

## What to notice

- The kernel itself is not among the tested crates. It builds only for the board, and QEMU tests it. Everything that can be separated from the hardware has been moved out of it.
- The build does not try to manage with a different compiler. The machine code of the cryptography was checked for branches that leak secrets, but only as this one version makes it. [Chapter 21](../21-cryptography.md) has the details.

## If it fails

- **`"/opt/homebrew/opt/llvm/bin/clang" "--version": No such file or directory`:** clang is missing or somewhere else. See [the list of tools](README.md#what-you-need).
- **One test fails, and passes when you repeat it:** check whether another `cargo test` was running in the same tree. At least one test (`the_command_adds_the_line`) works in a fixed directory below `target/`, and two runs can disturb each other there.
- **`failed to calculate checksum of`:** the copy of the tree is not complete. See [the note on `rsync`](README.md#a-tree-of-your-own).

## Clean up

Nothing to undo. `target/` takes several hundred megabytes, and `cargo clean` removes it.

Next: [lab 2](02-inside-the-kernel-image.md) builds the kernel and looks inside.
