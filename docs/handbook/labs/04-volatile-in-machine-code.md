# Lab 4. Volatile in machine code

**Goal:** see with your own eyes that the compiler removes accesses to memory, and that `volatile` stops it.

**You need:** [lab 1](01-tools-and-tests.md). **Chapters:** [5](../05-rust-without-a-system.md), [21b](../21b-secrets-and-randomness.md). **Wait:** seconds.

You will not run these programs. You read what the compiler has made of them. The machine code is that of your Mac, but the rule is the same for the board.

## Steps

**1. Write `../work/volatile.rs`.** Both functions do the same four things: write 1, write 2, read, read again.

```rust
// not in the project
use std::ptr::{read_volatile, write_volatile};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plain(p: *mut u32) -> u32 {
    unsafe {
        p.write(1);
        p.write(2);
        p.read().wrapping_add(p.read())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn device(p: *mut u32) -> u32 {
    unsafe {
        write_volatile(p, 1);
        write_volatile(p, 2);
        read_volatile(p).wrapping_add(read_volatile(p))
    }
}
```

**2. Predict.** How many times does `plain` touch the memory? How many times does `device`?

**3. Compile to assembly, inside the project's directory,** so that the project's compiler is used:

```sh
rustc --edition 2024 -O --crate-type lib --emit asm -o ../work/volatile.s ../work/volatile.rs
grep -vE '^[[:space:]]*\.' ../work/volatile.s
```

```text
...
_device:
	mov	w8, #1
	str	w8, [x0]
	mov	w8, #2
	str	w8, [x0]
	ldr	w8, [x0]
	ldr	w9, [x0]
	add	w0, w9, w8
	ret
...
_plain:
	mov	w8, #2
	str	w8, [x0]
	mov	w0, #4
	ret
```

`str` stores to memory, `ldr` loads from it, and `x0` holds the address `p`.

**4. The same trap with a secret.** A key has to disappear from memory after use. Write `../work/wipe.rs`:

```rust
// not in the project
use std::ptr::write_volatile;

pub fn plain(bytes: &mut [u8; 32]) {
    for b in bytes {
        *b = 0;
    }
}

pub fn volatile(bytes: &mut [u8; 32]) {
    for b in bytes {
        unsafe { write_volatile(b, 0) };
    }
}

unsafe extern "C" {
    fn work(key: *mut u8);
}

#[unsafe(no_mangle)]
pub fn with_plain() {
    let mut key = [0; 32];
    unsafe { work(key.as_mut_ptr()) };
    plain(&mut key);
}

#[unsafe(no_mangle)]
pub fn with_volatile() {
    let mut key = [0; 32];
    unsafe { work(key.as_mut_ptr()) };
    volatile(&mut key);
}
```

```sh
rustc --edition 2024 -O --crate-type lib --emit asm -o ../work/wipe.s ../work/wipe.rs
grep -vE '^[[:space:]]*\.' ../work/wipe.s
```

```text
_with_plain:
...
	bl	_work
	ldp	x29, x30, [sp, #32]
	add	sp, sp, #48
	ret

_with_volatile:
...
	bl	_work
	strb	wzr, [sp]
	strb	wzr, [sp, #1]
	strb	wzr, [sp, #2]
...
	strb	wzr, [sp, #31]
	ldp	x29, x30, [sp, #32]
	add	sp, sp, #48
	ret
```

`bl _work` is the call of the function that uses the key. `strb wzr` stores one byte with the value 0.

## What to notice

- `plain` has one access left of four. The compiler proved that nobody can see the 1, and that both reads must give 2. It returns 4 without asking the memory.
- For ordinary memory that is correct, and fast. For a device it is fatal. Suppose that `p` is the data register of a serial port: the first letter would never be sent, and the received letter never read.
- `device` has all four accesses, in their order.
- No warning appeared. The compiler cannot know that an address belongs to a device.

- In `with_plain`, nothing at all happens after the call. The key stays on the stack, because the compiler saw that nobody reads the zeros. [`wipe` in `vts-crypto`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L43-L50) is therefore the volatile version. The reasons are in [chapter 21b](../21b-secrets-and-randomness.md#secrets-that-vanish).

In the project, all accesses to device registers go through [two functions in `mmio.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/mmio.rs#L30-L42), so nobody can forget it.

## If it fails

- **`plain` has all accesses, too:** the option `-O` is missing. Without it the compiler does not optimise.
- **Other registers or another order of the functions:** that may happen with another compiler. Count the `str` and `ldr`.

## Clean up

Delete the four files in `../work`, or keep them for experiments: what happens to a loop that waits until `p.read()` is not 0?

Next: [lab 5](05-first-boot.md) switches the machine on.
