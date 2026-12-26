# 10. The heap without a system

Lines of text that scroll off the top, a file from the SD card, an SSH session: the terminal does not know in advance how much of each it will need. In a normal program, `Vec` and `Box` get their memory from the operating system. Here the kernel has to supply it. If this fails, there is no scrollback and no session. If it fails quietly, two owners get the same memory, and any part of the program can break any other.

**You need:** [chapter 3](03-the-machine.md) (stack and heap), [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) (ownership, traits, closures), [chapter 5](05-rust-without-a-system.md) (`UnsafeCell`, `Sync`, `TakeOnce`, allocator hook), [chapter 7](07-memory-and-caches.md) (clean). **Code:** [`crates/vts-kernel/src/heap.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs), [`crates/vts-board/src/heaprange.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/heaprange.rs), [`crates/vts-board/src/ramsample.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/ramsample.rs), [`start_memory` in `main.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L209-L237).

## The question

Rust's collections ask a global allocator for memory. What does it take to be that allocator, when all there is at the beginning is a range of addresses?

## The idea

### A warehouse with a floor plan

Imagine an empty warehouse, and customers who want to store crates of any size for any length of time. A bad manager puts each crate at the next free spot. After a week there are gaps everywhere. Each is too small for the crate that has just arrived, although together they would be large enough. This is *fragmentation*.

A better manager does two things:

- Neighbouring gaps are joined as soon as a crate leaves.
- There is a board with hooks, sorted by size. On each hook hang the cards of all gaps of about that size. To find a place, you look at the board, and do not walk through the hall.

This is the idea of *TLSF*, "two-level segregated fit". Free blocks are kept in many lists, one for each range of sizes. Two levels of numbers lead to a list: first the power of two, then a sixteenth of that range. A row of bits says which lists are not empty. The processor finds the first bit that is set with a few instructions, however many blocks there are.

That is the property that matters here. Looking for a block, and giving one back, take **a bounded time**. An allocator that sometimes searches through 10,000 gaps could make the picture stutter at any moment.

### A worked example: 1,024 bytes

A `Vec<u32>` wants room for 256 numbers, that is 1,024 bytes.

1. Each block has a small header of 8 bytes with its size. 1,024 + 8 = 1,032.
2. Sizes are rounded up to multiples of 16: 1,040.
3. First level: 1,040 lies between 1,024 and 2,048.
4. Second level: this range is divided into 16 parts of 64 bytes. 1,040 is in the part from 1,024 to 1,087.
5. In this list there may be a block of 1,024 bytes, which would be too small. So the search begins **one list further**, at 1,088 to 1,151. Each block there is large enough, and none has to be examined.
6. If this list is empty, the bits show the next one that is not. Shortly after the start that is the list with the one large block of about 175 MiB.
7. The block is cut. 1,040 bytes go to the customer, and the rest goes to the list that fits its new size.

Step 5 has a price. A block of 1,072 bytes would have been enough and is passed over. The allocator exchanges a little memory for the promise that it never searches.

This diagram shows the way of a request.

```mermaid
flowchart TD
    A["Request:<br/>1,024 bytes"] --> B["Add header,<br/>round up:<br/>1,040 bytes"]
    B --> C["Compute the<br/>first list where<br/>every block is<br/>large enough"]
    C --> D{"Bits: is a list<br/>from here on<br/>not empty?"}
    D -->|"no"| N["Refuse:<br/>null pointer"]
    D -->|"yes"| E["Take its<br/>first block"]
    E --> F{"Larger than needed?"}
    F -->|"yes"| G["Cut off the rest,<br/>put it into<br/>its own list"]
    F -->|"no"| H["Hand it out"]
    G --> H
```

The project did not write this algorithm. It uses the library [`rlsf`](https://github.com/yvt/rlsf), version 0.2.3. [An allocator of its own](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md?plain=1#L63) was dropped in review, because it could not join free blocks of different sizes. What the project did write is everything around it: which memory, in which state, for whom.

## Before the heap: which memory?

The firmware has said where the ARM's RAM ends ([chapter 7](07-memory-and-caches.md)). The heap goes from 16 MiB to there. On the board that makes 176 MiB. Below 16 MiB are the kernel, its stacks and the two copies of the reset note.

One guest may be in the way. If the firmware passes a device tree, it may lie in this RAM. [`heap_region`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/heaprange.rs#L7-L28) cuts the region in two around it and gives the heap the larger part.

### Rust note: a value that is a permission

The RAM needs three treatments, in this order: clear it, test it, hand it over. After the handover, clearing it would destroy everything on the heap. How do you prevent a call in the wrong order? The usual answer is a comment, or a flag checked at run time. Here it is the type:

[`crates/vts-kernel/src/heap.rs`, lines 172 to 178](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs#L172-L178)

```rust
/// The RAM that the heap will get, and that nothing uses yet.
pub(crate) struct Free {
    /// Where the ARM's RAM ends, if the firmware has said.
    end: Option<usize>,
    /// A device tree that the firmware left in RAM (see `vts_board::heaprange`).
    reserved: Option<(usize, usize)>,
}
```

[`crates/vts-kernel/src/heap.rs`, lines 184 to 190](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs#L184-L190)

```rust
pub(crate) fn free(arm_ram_end: Option<u32>, reserved: Option<(usize, usize)>) -> Option<Free> {
    FREE.take()?;
    // Not above the RAM the device-tree check covers (only QEMU's 512 MB
    // machine has more than the Pi 1's 256 MB).
    let end = arm_ram_end.map(|end| (end as usize).min(crate::boottags::RAM_END));
    Some(Free { end, reserved })
}
```

- **It looks like** a small struct with a few addresses.
- **It really is** a permission slip: *who holds a `Free` may treat the RAM as unused*. `free()` issues it once, by means of a `TakeOnce<()>`. This static protects no value. `()` is empty. Only the "once" matters.
- `clear(&mut self)` and `sample(&mut self)` borrow the slip. `start(self)`, without `&`, **takes it away**. After that the variable no longer exists for the compiler.
- **Without it** a later change could call `clear` after `start`, and it would compile. Now it does not. This example is not in the project:

```rust
let block = free.start();
free.clear();   // error[E0382]: borrow of moved value: `free`
```

- **Also used in** the fault report: [`hold_then_stop(self)`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/console.rs#L379) takes the report, so nothing can be written to it afterwards.

This is a small form of a pattern called *typestate*: the state of a thing is visible in the types, and forbidden transitions do not compile. The full form has a type of its own for each state.

## Clear, test, hand over

[`crates/vts-kernel/src/main.rs`, lines 210 to 237](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L210-L237)

```rust
fn start_memory(boot: &Boot) {
    // Only this function asks for it.
    let Some(mut free) = heap::free(boot.ram_end, boot.reserved) else {
        return;
    };
    let start = timer::now();
    let cleared = free.clear();
    // ...
    let start = timer::now();
    match free.sample() {
        Ok(n) => {
            let took = timer::now() - start;
            let _ = write!(console::Log, "memory: {n} samples fine, {took} us\r\n");
        }
        // Nothing can be trusted any more, so there is no terminal either.
        #[expect(clippy::panic, reason = "see above")]
        Err(bad) => panic!(
            "VTS1176 memory error at {:#x}: wrote {:#010x}, read {:#010x}",
            bad.at, bad.wrote, bad.read
        ),
    }
    heap_check(free);
}
```

**`let ... else`** at the top leaves the function if there is no slip.

**Clearing.** The heap of the previous run may have held keys, and RAM survives a restart. So all of it is overwritten with zeros. That is a matter of security, and also makes errors repeatable. `clear` does more than its region: it covers every place where an *earlier* heap can have been, even if the device tree lay elsewhere then. Afterwards the whole data cache is cleaned, for zeros in the cache do not erase anything in the RAM.

**Testing.** The test does not try each cell. That would take too long. It asks a more modest question: is this RAM grossly broken? You have seen this function in [chapter 4b](04b-rust-for-many-types.md#closures), as an example of closures. Here is what it does for the memory:

[`crates/vts-board/src/ramsample.rs`, lines 44 to 61](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-board/src/ramsample.rs#L44-L61)

```rust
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

What to notice:

- All samples are written **before** the first is read. If one address line does not work, two addresses lead to the same cell, and the second write destroys the first. Writing and reading one by one would not find that.
- The value depends on the address, so each sample is different.
- The second round uses the opposite bits (`^ u32::MAX`), so each bit has been 0 once and 1 once.
- The first samples are one word in the middle and those whose addresses differ from it in a single bit. They test the address lines. The others are spread over the whole region, one in every 32 KiB. There are so many that they do not fit into the caches. Otherwise the test would examine the cache and not the RAM.
- `write` and `read` are closures. In the kernel they go to addresses, in the tests to a `HashMap` that plays broken RAM.

If a sample is wrong, the kernel panics. This is unusual, as the kernel otherwise avoids panics. The reason is in the comment: nothing can be trusted any more. According to [the brief](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md?plain=1#L460), the test takes 4 ms on the board.

**Handing over.** `start` gives the range to the library:

[`crates/vts-kernel/src/heap.rs`, lines 230 to 243](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs#L230-L243)

```rust
    pub(crate) fn start(self) -> Option<(usize, usize)> {
        let (start, end) = self.region()?;
        let block = core::ptr::slice_from_raw_parts_mut(start as *mut u8, end - start);
        let block = NonNull::new(block)?;
        HEAP.with(|h| {
            // SAFETY: start..end is mapped RAM (mmu.rs maps the kernel's end to
            // the end of the ARM's RAM), above the kernel, its stacks and the
            // note, clear of the device tree, and nothing else uses it: there is one `Free`,
            // and it ends here.
            let len = unsafe { h.pool.insert_free_block_ptr(block) };
            h.stats.size = len.map_or(0, |l| l.get());
            (start, end)
        })
    }
```

`slice_from_raw_parts_mut` makes a raw pointer that also knows a length, and `NonNull` is a raw pointer that is known not to be null. Neither promises that the memory is usable.

`insert_free_block_ptr` is `unsafe`. The promise is: this memory is mapped, nobody else uses it, and that will stay so. Who keeps it? The linker script (the kernel ends below 3 MiB), the page table (the range is RAM), and `Free` (there is one, and it ends here). The safe boundary is `start`.

## Becoming the global allocator

[`crates/vts-kernel/src/heap.rs`, lines 78 to 91](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs#L78-L91)

```rust
#[global_allocator]
static HEAP: KernelHeap = KernelHeap {
    heap: UnsafeCell::new(Heap {
        pool: Tlsf::new(),
        stats: Stats {
            size: 0,
            in_use: 0,
            peak: 0,
            allocations: 0,
            failures: 0,
        },
    }),
    busy: AtomicBool::new(false),
};
```

`#[global_allocator]` marks the one static to which all of `alloc` turns. `Vec`, `Box` and `String` contain no reference to this kernel. The compiler connects them.

The type must implement the trait `GlobalAlloc`, and there is a snag. Its methods take `&self`, a *shared* reference. An allocator changes its lists with every call. So the lists are in an `UnsafeCell`, and something else must ensure that no two calls work on them at once:

[`crates/vts-kernel/src/heap.rs`, lines 96 to 109](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs#L96-L109)

```rust
impl KernelHeap {
    /// Run `f` on the heap, or return `None` if it is already in use.
    fn with<R>(&self, f: impl FnOnce(&mut Heap) -> R) -> Option<R> {
        if self.busy.swap(true, Ordering::Acquire) {
            NESTED.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        // SAFETY: `busy` was false and is now true, so this is the only
        // reference to the heap until it is cleared below.
        let r = f(unsafe { &mut *self.heap.get() });
        self.busy.store(false, Ordering::Release);
        Some(r)
    }
}
```

What to notice:

- Everything goes through `with`. It is the only place that makes a `&mut Heap` from the cell. That is also what allows [`unsafe impl Sync for KernelHeap`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs#L74-L76), without which the static would not compile.
- `swap(true)` sets the flag and returns the old value in a single step. If it was already `true`, somebody is in the middle of a change.
- Who can that be, with one core and no threads? An interrupt handler that allocates, although the rules forbid it. Or the panic handler, if the panic arose inside the allocator.
- A mutex would *wait* here. The interrupted code could never continue to release it, and the kernel would hang for ever. So the second caller is **refused**.

Here `swap` is allowed, in contrast to [`TakeOnce`](07-memory-and-caches.md#rust-note-takeonce). The MMU has been on for some time when the first allocation comes.

### The answer "no"

[`crates/vts-kernel/src/heap.rs`, lines 116 to 128](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs#L116-L128)

```rust
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.with(|h| match h.pool.allocate(layout) {
            Some(p) => {
                h.served(layout);
                p.as_ptr()
            }
            None => {
                h.refused();
                core::ptr::null_mut()
            }
        })
        .unwrap_or_default()
    }
```

This function belongs to an [`unsafe impl GlobalAlloc`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs#L111-L115). With `unsafe impl`, the author of the allocator makes a promise to every user of memory: each block is large enough, is aligned as requested, and belongs to nobody else. The library keeps it, on the range that `Free` stands for. The word `unsafe` before `fn` is a condition for the other side: the caller must not ask for 0 bytes ([core, `GlobalAlloc`](https://doc.rust-lang.org/core/alloc/trait.GlobalAlloc.html)). `Vec` and `Box` keep to that, so ordinary code never meets it.

- **It looks like** a careless default value: `unwrap_or_default()` on an `Option<*mut u8>`.
- **It really is** the answer that the trait asks for. The default of a raw pointer is the null pointer, and `GlobalAlloc` uses null to say "no memory".
- What follows is up to the caller. `Vec::push` treats it as an error that cannot be repaired, and panics. `try_reserve` would return it as a `Result`.

The refusal while freeing is more interesting. `dealloc` cannot return an error. If the heap is busy, the block is not freed. It is lost until the next start. This is a *leak*, and Rust considers leaks safe: nothing points to memory that belongs to somebody else. Lost memory is better than broken memory.

### A sum that works out

This is the report of the test `vts.fault=out-of-memory`. It requests blocks of 1 MiB and never frees them:

```text
*** panic while running a fault test
    memory allocation of 1048576 bytes (aligned to 1 byte) failed
heap: 250612736 of 251658240 bytes in use, peak 250612736, 1 refused
stopped.
```

The heap has 240 MiB in QEMU, and one could expect 240 blocks. How many were there? 239 × 1,048,576 = 250,609,664. The remaining 3,072 bytes are the list in which the test keeps its blocks: a `Vec` with room for 256 entries of 12 bytes. A `Vec` consists of pointer, capacity and length, each 4 bytes here. For the 240th block the memory was not enough, because headers, rounding and that list had already taken some.

## Nobody should ever get to the wall

A failed allocation usually means panic, and panic means restart. If the server on the other side could fill the heap by sending text, it could restart the terminal at will.

The allocator cannot prevent this, because it does not know what the memory is for. The protection is one floor higher. The scrollback has a limit in lines. There is also a limit for all the bytes in use on the heap, three quarters of its size, and the scrollback has to give way when it is passed ([`vts_core::memory`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-core/src/memory.rs#L1-L40)). After each portion of text from the server, the loop compares the number `in_use` with this limit. If it is too high, the older half of the lines goes. So the counters in [`Stats`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/heap.rs#L37-L50) are not only for the log. They are an input for a decision. [Chapter 13](13-escape-sequences-and-grid.md) continues from there.

## Why it is done this way

- **Heap only where sizes are unknown.** Buffers for USB and network packets are fixed statics. They exist whether or not the heap is full, and their addresses do not change.
- **One region, one limit.** There is no growing and no returning of memory to a system. The size is known at the start.
- **No allocation in interrupt handlers.** The flag `busy` is the net below this rule. The counter `NESTED` should always be 0.
- **The heap is tested at each start.** [`heap_check`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L632-L662) lets a `Vec` grow to 1,000 numbers, adds a `Box`, checks the sum and frees both. The log then says `peak 4100 bytes, 0 in use`: 1,024 places of 4 bytes, and the 4 bytes of the box.

## Common misreadings

**"Rust has no garbage collector, so the heap is a feature of the language."** The language knows nothing of a heap. `alloc` is a library, and it needs somebody who fulfils `GlobalAlloc`. Without one, a program that uses `Vec` does not build.

**"Memory that is freed is erased."** No. It keeps its contents until somebody overwrites it. Secrets are erased by their own type before they are freed ([chapter 21b](21b-secrets-and-randomness.md)). The clearing at the start is a second line of defence, for the case of a crash.

**"In use" is what the heap has really spent.** The counters add up what was *requested*. Headers and rounding come on top, and the counters do not show them. Nor is the gap in the report above, 1,045,504 bytes, all spent on them. Most of it is free, only too little for one more block.

## In larger systems

An operating system has at least two layers. The kernel gives pages to each process, and a library inside the process divides them. The process sees a huge address space, and can get more pages later. Here there is one layer and one address space. That makes the arithmetic clear: what is not in the 176 MiB does not exist.

## Summary

- TLSF finds and frees blocks in bounded time and joins neighbours. It pays with a little unused space.
- `Free` is a permission slip in the form of a type. After `start` it is used up, and the RAM can no longer be cleared by mistake.
- The RAM is cleared and sampled before it is used. All samples are written before the first is read.
- One flag guards the allocator. A nested call is refused, never made to wait.
- Null means "no memory", and usually ends in a panic. So input from outside has a limit of its own, well below the size of the heap.

## Try it

- Fill the heap in QEMU and check the numbers of the report: [lab 7](labs/07-faults-on-purpose.md), step 7.
- Give `ramsample::test` a RAM with a broken address line, on the Mac: [lab 6](labs/06-calculate-then-test.md), step 4.

1. A `Vec<u8>` with capacity 100 is requested. How many bytes does its block take?

<details>
<summary>Answer</summary>

100 + 8 for the header = 108, rounded up to a multiple of 16: 112 bytes. The counter `in_use` grows by 100.

</details>

2. Why does `with` store `false` at the end, and not use a guard with `Drop`, as a mutex does?

<details>
<summary>Answer</summary>

A guard helps if the function can be left early, through `return`, `?` or an unwinding panic. Here there is one way out. In a panic nothing is unwound, so `Drop` would not run either. The flag then stays `true`, and `heap::stats()` returns `None` in the panic report instead of looking at half-changed lists.

</details>

3. `Free::clear` takes `&mut self`, although it changes no field. Why?

<details>
<summary>Answer</summary>

It changes the memory for which the slip stands. `&mut` says that nobody else can use the slip at the same time, for example for a test of the same RAM. The compiler checks this for the slip, and so indirectly for the memory.

</details>

Next: everything is ready. [Chapter 11](11-main-loop.md) enters the loop that keeps the terminal alive.
