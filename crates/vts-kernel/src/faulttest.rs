//! Deliberate faults, to check that the memory map protects what it
//! should. Chosen with `vts.fault=NAME` on the kernel command line; run by
//! `scripts/qemu-faults.py`, which checks each report.
//!
//! Each test prints what it expects (with the address, where it is known
//! only after linking), then does the forbidden thing. The
//! fault report (exceptions.rs) stops the CPU; if nothing faults, the test
//! says so and the boot carries on.

use core::fmt::Write;
use core::hint::black_box;
use core::ptr::{read_volatile, write_volatile};

use crate::{console, cpu, mmu, watchdog};

/// A constant to try writing. An immutable `static` always lives in
/// `.rodata` (a `const` could be copied to the stack).
static CONSTANT: u32 = 0x5254_4f44;

/// `bx lr`, to be run from a writable (execute-never) place.
static mut RETURN_INSN: [u32; 1] = [0xe12f_ff1e];

pub fn run(name: &str) {
    // Through the boot log, so the board shows on the screen what the test
    // expects (and "NO FAULT" if the access succeeds); the fault report
    // then turns the screen red.
    let mut out = console::Log;
    let _ = write!(out, "fault test {name}: ");
    // SAFETY (all arms): each access is meant to fault and never completes;
    // the fault handler stops the CPU. The addresses are fixed and aligned,
    // so the only possible effect is the fault itself.
    match name {
        "text-write" => {
            let p = run as *const () as *mut u32;
            let _ = write!(
                out,
                "expect a permission fault writing code at {p:#010x?}\r\n"
            );
            unsafe { write_volatile(p, 0) };
        }
        "rodata-write" => {
            let p = core::ptr::addr_of!(CONSTANT) as *mut u32;
            let _ = write!(
                out,
                "expect a permission fault writing constants at {p:#010x?}\r\n"
            );
            unsafe { write_volatile(p, 0) };
        }
        "null-write" => {
            let _ = write!(out, "expect a permission fault writing address 0\r\n");
            unsafe { write_volatile(black_box(0usize) as *mut u32, 0) };
        }
        "exec-data" => {
            let _ = write!(out, "expect a prefetch abort running data\r\n");
            let f: extern "C" fn() =
                unsafe { core::mem::transmute(core::ptr::addr_of_mut!(RETURN_INSN) as *const ()) };
            black_box(f)();
        }
        "stack-overflow" => {
            let guard = mmu::svc_guard_page();
            let _ = write!(
                out,
                "expect a translation fault in the guard page {guard:#010x}..{:#010x}\r\n",
                guard + 0x1000
            );
            black_box(recurse(black_box(u32::MAX)));
        }
        "unmapped-read" => {
            let _ = write!(out, "expect a translation fault reading 0x30000000\r\n");
            unsafe { black_box(read_volatile(black_box(0x3000_0000usize) as *const u32)) };
        }
        "undefined" => {
            let _ = write!(out, "expect an undefined instruction 0xe7f000f0\r\n");
            // A permanently undefined encoding (ARM ARM, A3.13.1).
            unsafe { core::arch::asm!(".inst 0xe7f000f0") };
        }
        "hang" => {
            let _ = write!(
                out,
                "expect the watchdog to restart the board within {} ms\r\n",
                watchdog::TIMEOUT_MS
            );
            // Arm even when the watchdog is off (QEMU resets at once).
            watchdog::arm();
            cpu::disable_irq();
            loop {
                core::hint::spin_loop();
            }
        }
        "out-of-memory" => {
            let _ = write!(
                out,
                "expect a panic: memory allocation failed, heap full\r\n"
            );
            // 1 MB blocks (not written, so it is quick) until the heap is
            // full; never freed.
            let mut blocks = alloc::vec::Vec::new();
            loop {
                blocks.push(black_box(alloc::vec::Vec::<u8>::with_capacity(1 << 20)));
            }
        }
        "svc" => {
            let _ = write!(out, "expect a supervisor call\r\n");
            unsafe { core::arch::asm!("svc #0") };
        }
        _ => {
            let _ = write!(out, "unknown test\r\n");
            return;
        }
    }
    let _ = write!(out, "fault test {name}: NO FAULT\r\n");
}

/// Uses about 1 KB of stack per call until the stack runs out.
#[inline(never)]
fn recurse(n: u32) -> u32 {
    let mut buf = [0u32; 256];
    buf[n as usize % 256] = n;
    black_box(&mut buf);
    if n == 0 {
        0
    } else {
        recurse(n - 1).wrapping_add(buf[0])
    }
}
