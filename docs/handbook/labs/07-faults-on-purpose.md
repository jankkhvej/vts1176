# Lab 7. Faults on purpose

**Goal:** crash the kernel in several ways, take the report apart, and find the line of code that did it.

**You need:** [lab 2](02-inside-the-kernel-image.md). **Chapters:** [7](../07-memory-and-caches.md), [9](../09-faults-and-watchdog.md), [10](../10-heap.md), [25](../25-testing.md). **Wait:** seconds for each fault. The kernel for tests has all faults built in; a released one has none.

End QEMU after each step with Ctrl+A, then X.

## Steps

**1. Write into the program itself.**

```sh
scripts/run-qemu.sh --cmdline "vts.fault=text-write"
```

```text
...
fault test text-write: expect a permission fault writing code at 0x00063de0

*** data abort at pc 0x000642b4, in supervisor mode
    while running a fault test
    write to 0x00063de0: permission fault (page) (DFSR 0x80f)
    r0  0x00063de0      r1  0x00000000      r2  0x00000001      r3  0x00000000
...
stopped.
```

**2. Decode `0x80f` by hand** with [the worked example of chapter 9](../09-faults-and-watchdog.md#a-worked-example-reading-a-fault-status), then compare with the text of the report. Which bit says "write"?

**3. Write to address 0.** In many systems this is the classic null pointer.

```sh
scripts/run-qemu.sh --cmdline "vts.fault=null-write"
```

```text
...
*** data abort at pc 0x000642d4, in supervisor mode
    while running a fault test
    write to 0x00000000: permission fault (page) (DFSR 0x80f)
...
```

**4. Use more stack than there is.**

```sh
scripts/run-qemu.sh --cmdline "vts.fault=stack-overflow"
```

```text
...
fault test stack-overflow: expect a translation fault in the guard 0x00247000..0x0024f000

*** data abort at pc 0x00108750, in supervisor mode
    while running a fault test
    write to 0x0024ec98: translation fault (page): address not mapped (DFSR 0x807)
...
```

**5. From the address to the source.** The report of step 1 says `pc 0x000642b4`. Ask LLVM who that is:

```sh
/opt/homebrew/opt/llvm/bin/llvm-symbolizer --obj=target/armv6-none-eabihf/release/vts-kernel 0x642b4
```

```text
core::ptr::write_volatile::<u32>
.../library/core/src/ptr/mod.rs:2274:9
vts_kernel::faulttest::run
.../crates/vts-kernel/src/faulttest.rs:0:0
```

**6. Try the others.** Before each one, guess what the report will say. All of them except `hang` end with `stopped.`

| `vts.fault=` | First line of the report, and the status |
| --- | --- |
| `rodata-write` | `data abort`, permission fault (page), DFSR `0x80f` |
| `exec-data` | `prefetch abort`, permission fault (page), IFSR `0xf` |
| `stack-leap` | `data abort`, translation fault (page), DFSR `0x807` |
| `unmapped-read` | `data abort`, translation fault (section), DFSR `0x5` |
| `undefined` | `undefined instruction` |
| `svc` | `supervisor call` |
| `crypto-abort` | `data abort`, and `r0-r12 not shown, they may hold secrets` |
| `crypto-panic` | `panic`, and `message not shown, it may hold a secret` |

**7. Fill the heap.**

```sh
scripts/run-qemu.sh --cmdline "vts.fault=out-of-memory"
```

```text
...
*** panic while running a fault test
    memory allocation of 1048576 bytes (aligned to 1 byte) failed
heap: 250612736 of 251658240 bytes in use, peak 250612736, 1 refused
stopped.
```

Check the sum: how many blocks of 1,048,576 bytes were given out, and how much remains for the rest? Would one more have fitted?

**8. Hang.** The kernel stops feeding the watchdog, is restarted, and has to tell what happened.

```sh
scripts/run-qemu.sh --cmdline "vts.fault=hang vts.run=demo"
```

```text
...
Last reset: power-on (no note from the last run)
...
fault test hang: expect the watchdog to restart the board within 2000 ms
...
Last reset: restarted while running a fault test, by the watchdog or the reset button [note at 8 MB: yes, at 12 MB: yes]
...
fault test hang: skipped, one already ran since power-on
fault test hang: what the last run left in RAM is gone
...
```

## What to notice

- Steps 1 and 3 give the same kind of fault, "permission", and step 4 another one, "translation". Address 0 exists in the map, because the firmware has left data there, but it is read-only. The guard below the stack is a hole in the map.
- The report of step 4 needs a stack, although the stack is what broke. The processor has [a second one for this](../09-faults-and-watchdog.md#step-2-save-everything).
- In step 5 there are two answers for one address. The small function `write_volatile` was built into its caller, which is called *inlining*. Line 0 means that the compiler could not say which line it was.
- In step 7: 239 x 1,048,576 + 3,072 = 250,612,736. That leaves 1,045,504 bytes, less than one more block.
- In step 8 the memory still held the note after the restart. That is what [chapter 9](../09-faults-and-watchdog.md#the-reset-note) builds on.

## If it fails

- **Other addresses:** the kernel is not the unchanged one. Look at the first lines: the test says what address it expects.
- **`unknown test`:** a spelling mistake. The kernel reports it and boots on.
- **The restart in step 8 comes at once,** and not after about 2 seconds: that is an older QEMU. Version 11.1 does not imitate the time of the watchdog.
- **`llvm-symbolizer` prints `??`:** the file and the running kernel do not belong together. Build again.

## Clean up

Nothing.

Next: [lab 8](08-stop-at-an-interrupt.md).
