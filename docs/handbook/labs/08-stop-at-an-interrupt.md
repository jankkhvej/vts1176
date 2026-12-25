# Lab 8. Stop at an interrupt

**Goal:** stop the kernel at its first line of Rust, and then in the middle of an interrupt, and see whom the interrupt has interrupted.

**You need:** [lab 2](02-inside-the-kernel-image.md), Apple's Command Line Tools for `lldb`, and two terminal windows. **Chapters:** [6](../06-power-on.md), [8](../08-interrupts-and-time.md). **Wait:** a minute.

QEMU can play the role of a debugging cable. It listens on a port of your own computer, and the debugger connects to it.

## Steps

**1. First window:** start QEMU, but let the processor wait (`-S`).

```sh
scripts/run-qemu.sh --cmdline "vts.run=demo" -gdb tcp:127.0.0.1:12345 -S
```

**2. Second window:** start the debugger with the ELF file, because it knows the names, and connect.

```sh
lldb target/armv6-none-eabihf/release/vts-kernel
```

```text
(lldb) gdb-remote 127.0.0.1:12345
Process 1 stopped
...
(lldb) register read pc sp cpsr
      pc = 0x00000000
      sp = 0x00000000
    cpsr = 0x400001d3
```

This is the state before the first instruction. There is no stack yet.

**3. Stop at the first Rust function.**

```text
(lldb) breakpoint set --hardware --name kernel_main
(lldb) continue
...
   112 	extern "C" fn kernel_main(boot_tags: usize) -> ! {
-> 113 	    let boot = start_hardware(boot_tags);
...
(lldb) bt
* thread #1, stop reason = breakpoint 1.1
   * frame #0: 0x00060828 vts-kernel`kernel_main(boot_tags=0) at main.rs:113:16
     frame #1: 0x00008078 vts-kernel`_start + 120
```

**4. Stop at the first interrupt.**

```text
(lldb) breakpoint set --hardware --name irq_handler
(lldb) continue
...
(lldb) bt 6
...
     frame #1: 0x000603b4 vts-kernel`irq_handler at irq.rs:85:5
     frame #2: 0x0000815c vts-kernel`irq_entry + 24
     frame #3: 0x00046d5c vts-kernel`vts_kernel::cpu::enable_irq at cpu.rs:182:14 [inlined]
     frame #4: 0x00046d58 vts-kernel`vts_kernel::timer::sleep_unless::<...>(...) at timer.rs:155:9
...
(lldb) register read cpsr
    cpsr = 0x400001d2
```

**5. Let go, and leave.**

```text
(lldb) process detach
(lldb) quit
```

The kernel runs on in the first window. End it with Ctrl+A, then X.

## What to notice

- The whole history of the program at step 3 is one line of assembly. `_start` is the oldest caller there is.
- Read the list in step 4 from bottom to top. The kernel slept, with interrupts masked. It woke, and unmasked them with `enable_irq`. In that moment the waiting interrupt was let in. This is the order that [chapter 8](../08-interrupts-and-time.md#sleep-all-together) explains.
- The last five bits of `cpsr` are the mode of the processor: `10011` in step 2, supervisor mode, and `10010` in step 4, interrupt mode.
- Between frame 3 and frame 2 there is no call. The hardware jumped.

## If it fails

- **The port is in use:** take another number in both windows.
- **`no plugin for the language "rust"`:** expected. The debugger shows few variables, but functions and lines are right.
- **Breakpoints are never reached:** the ELF file and `kernel.img` are not from the same build. Run `scripts/build-kernel.sh`.
- **Pictures and network stand still while the debugger holds the kernel:** the whole machine is stopped.

## Clean up

Nothing.

Next: [lab 9](09-the-loop-and-its-budgets.md).
