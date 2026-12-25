# Lab 6. Calculate, then test

**Goal:** work out five things by hand, and let a test tell you whether you were right. Every one of them is about hardware, and none needs any.

**You need:** [lab 1](01-tools-and-tests.md), paper. **Wait:** seconds for each step.

**Chapters:** [4](../04-rust-to-read.md), [7](../07-memory-and-caches.md), [8](../08-interrupts-and-time.md), [10](../10-heap.md), [15b](../15b-usb-controller.md).

The tests go into the module `tests` at the end of the file that is named, next to the others. Run `git restore .` after each step.

## Steps

**1. Two alarms at the same time.** Read [`pop_expired`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/timerq.rs#L68-L80). `Usb` and `Blink` are both due at 100. Which one comes out first? Write your answer into the test, in `crates/vts-board/src/timerq.rs`:

```rust
// not in the project
#[test]
fn two_at_the_same_time() {
    let mut q: TimerQueue<Id, 3> = TimerQueue::new();
    q.schedule(Id::Usb, 100).unwrap();
    q.schedule(Id::Blink, 100).unwrap();
    assert_eq!(q.pop_expired(100), Some(Id::Blink));
}
```

```sh
cargo test --locked -p vts-board two_at
```

```text
...
assertion `left == right` failed
  left: Some(Usb)
 right: Some(Blink)
...
```

`left` is what the queue did, `right` what the test expected. Now delete the line `self.entries[i] = None;` in `pop_expired` and run `cargo test --locked -p vts-board timerq`. What does a timer do that is never removed? The test `expires_in_deadline_order` answers: the old one comes out again.

**2. A clock that starts again at 0.** The low word of the timer runs from `0xffff_ffff` to 0, about every 72 minutes. [`missed`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/systimer.rs#L36-L41) says whether an alarm time has already passed. Decide what the three assertions must be, then add the test to `crates/vts-board/src/systimer.rs`:

```rust
// not in the project
#[test]
fn my_wrap() {
    // The next number after the largest one is 0.
    assert!(!missed(0, u32::MAX));
    assert!(missed(u32::MAX, 0));
    // 5 microseconds to go, over the wrap.
    let clo = u32::MAX - 2;
    assert!(!missed(clo.wrapping_add(5), clo));
}
```

```sh
cargo test --locked -p vts-board my_wrap
```

```text
...
test systimer::tests::my_wrap ... ok
...
```

Now put the obvious-looking `clo >= value` into `missed`, and run `cargo test --locked -p vts-board missed`:

```text
...
test systimer::tests::missed_handles_wrap ... FAILED
...
```

**3. Translate an address.** The region from `0x2_0000` to `0x2_4000` is read-only, and each address maps to itself. Take the address `0x2_1234`, and work out with [chapter 7](../07-memory-and-caches.md) which entry of the first table it uses, which of the second, and what the last 12 bits do. Then ask the project's own tables. Add this to `crates/vts-board/src/mmu.rs`:

```rust
// not in the project
#[test]
fn by_hand() {
    let regions = [Region::new(0x2_0000, 0x2_4000, Memory::ReadOnly)];
    let (t, _) = Tables::build(&regions, 1).unwrap();
    std::println!("first level  {:#010x}", t.l1.0[0]);
    std::println!("second level {:#010x}", t.l2[0].0[0x21]);
    std::println!("result       {:x?}", translate(&t.l1, &t.l2, L2_BASE, 0x2_1234));
    std::println!("outside      {:x?}", translate(&t.l1, &t.l2, L2_BASE, 0x2_4000));
}
```

```sh
cargo test --locked -p vts-board by_hand -- --nocapture
```

```text
...
first level  0x00100001
second level 0x0002121f
result       Some((21234, ReadOnly))
outside      None
...
```

**4. A broken wire.** On this imaginary board, address line 14 is not connected. Two addresses that differ only in bit 14 then reach the same memory. Will the [quick test of the memory](../10-heap.md#clear-test-hand-over) notice? Add to `crates/vts-board/src/ramsample.rs`:

```rust
// not in the project
#[test]
fn my_broken_board() {
    // Address line 14 is not connected.
    panic!("{:x?}", run(|at| at & !(1 << 14), |_, w| w));
}
```

```sh
cargo test --locked -p vts-board my_broken
```

```text
...
Err(Bad { at: 6800800, wrote: ba4d8800, read: 98b9c800 })
...
```

The test panics on purpose, so that it shows its result. Try other lines: `1 << 3`, `1 << 25`. Is each of them found?

**5. One USB register.** With the table in [chapter 15b](../15b-usb-controller.md#what-the-form-looks-like-in-bits), put together the register `HCCHAR` for this order: read from the keyboard with address 5, endpoint 1, interrupt transfer, full speed, no translator, packets of up to 8 bytes, and the frame number is 6. Put your number in place of `0` in `crates/vts-usb/src/dwc2.rs`:

```rust
// not in the project
#[test]
fn by_hand() {
    let ep = Endpoint { address: 5, number: 1, kind: Kind::Interrupt, speed: Speed::Full, max_packet: 8, tt: None };
    assert_eq!(hcchar(&ep, Dir::In, 6), 0);
}
```

```sh
cargo test --locked -p vts-usb by_hand
```

If you are wrong, the message shows both numbers, but in decimal. Convert the difference to hexadecimal, and you see which field it is.

<details>
<summary>The number</summary>

`0xa15c_8808`. For address 3 it would be `0xa0dc_8808`.

</details>

## What to notice

- In step 1 the result for two equal times is decided by the place in the array, not by urgency. Nothing in the kernel may depend on it.
- In step 2 the wrong version is correct for 72 minutes, except near the end. A test on a real board could run for an hour and find nothing.
- In step 3, `0x0002121f` begins with `0x00021`, the number of the page. The rest are permissions.
- In step 4 the address in the report is not that of the broken wire. The report says only where the memory gave a wrong answer.
- All five functions take numbers and return numbers. The part that touches registers is elsewhere, and small.

## If it fails

- **`cannot find ... in this scope`:** the test is outside the module `tests`. It has to stand before the last `}` of the file.
- **`running 0 tests`:** the filter after the name of the crate does not match your function.

## Clean up

```sh
git restore .
```

Next: [lab 7](07-faults-on-purpose.md).
