//! Deliberate faults, to check that the memory map protects what it
//! should. Chosen with `vts.fault=NAME` on the kernel command line; run by
//! `make qemu`, which checks each report.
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

/// What the hang test leaves in RAM, as if it were a key: the next boot must
/// have cleared it.
const LEFT: u32 = 0x5ec2_e75a;

/// Where: free memory in the heap's region, near its start and further up,
/// and the far end of the main stack.
fn left_at() -> [*mut u32; 3] {
    let stack = mmu::svc_guard().1 as usize + 64;
    [0x0300_0000, 0x0640_0000, stack].map(|at| at as *mut u32)
}

/// After the reset of the hang test: is what it left in RAM gone?
pub(crate) fn check_cleared(name: &str) {
    if name != "hang" {
        return;
    }
    // SAFETY: mapped RAM (see `left_at`), only read.
    let found = left_at().map(|p| unsafe { read_volatile(p) });
    let verdict = if found.contains(&LEFT) {
        "STILL THERE"
    } else {
        "gone"
    };
    let _ = write!(
        console::Log,
        "fault test {name}: what the last run left in RAM is {verdict}\r\n"
    );
}

pub(crate) fn run(name: &str) {
    // Through the boot log, so the board shows on the screen what the test
    // expects (and "NO FAULT" if the access succeeds); the fault report
    // then turns the screen red.
    let mut out = console::Log;
    let _ = write!(out, "fault test {name}: ");
    match name {
        "text-write" => {
            let p = run as *const () as *mut u32;
            let _ = write!(
                out,
                "expect a permission fault writing code at {p:#010x?}\r\n"
            );
            // SAFETY: meant to fault, so it never completes: the handler stops the CPU.
            unsafe { write_volatile(p, 0) };
        }
        "rodata-write" => {
            let p = core::ptr::addr_of!(CONSTANT) as *mut u32;
            let _ = write!(
                out,
                "expect a permission fault writing constants at {p:#010x?}\r\n"
            );
            // SAFETY: meant to fault, so it never completes: the handler stops the CPU.
            unsafe { write_volatile(p, 0) };
        }
        "null-write" => {
            let _ = write!(out, "expect a permission fault writing address 0\r\n");
            // SAFETY: meant to fault, so it never completes: the handler stops the CPU.
            unsafe { write_volatile(black_box(0usize) as *mut u32, 0) };
        }
        "exec-data" => {
            let _ = write!(out, "expect a prefetch abort running data\r\n");
            // SAFETY: the address of an instruction. Calling it is meant to
            // fault: data is execute-never.
            let f: extern "C" fn() =
                unsafe { core::mem::transmute(core::ptr::addr_of_mut!(RETURN_INSN) as *const ()) };
            black_box(f)();
        }
        "stack-overflow" => {
            let (guard, end) = mmu::svc_guard();
            let _ = write!(
                out,
                "expect a translation fault in the guard {guard:#010x}..{end:#010x}\r\n"
            );
            black_box(recurse(black_box(u32::MAX)));
        }
        "stack-leap" => {
            let (guard, end) = mmu::svc_guard();
            let _ = write!(
                out,
                "expect a translation fault in the guard {guard:#010x}..{end:#010x}\r\n"
            );
            black_box(leap(black_box(u32::MAX)));
        }
        "unmapped-read" => {
            let _ = write!(out, "expect a translation fault reading 0x30000000\r\n");
            // SAFETY: meant to fault, so it never completes: the handler stops the CPU.
            unsafe { black_box(read_volatile(black_box(0x3000_0000usize) as *const u32)) };
        }
        "undefined" => {
            let _ = write!(out, "expect an undefined instruction 0xe7f000f0\r\n");
            // Cryptography that is over must not hide the registers.
            black_box(vts_crypto::sha256(b"done"));
            // A permanently undefined encoding (ARM ARM, A3.13.1).
            // SAFETY: meant to fault, so it never completes: the handler stops the CPU.
            unsafe { core::arch::asm!(".inst 0xe7f000f0") };
        }
        "hang" => {
            let _ = write!(
                out,
                "expect the watchdog to restart the board within {} ms\r\n",
                watchdog::TIMEOUT_MS
            );
            for p in left_at() {
                // SAFETY: mapped RAM that nothing uses: the heap has given
                // out only its first few MB, and the stack is nearly empty.
                unsafe { write_volatile(p, LEFT) };
                cpu::clean_dcache(p as usize, 4);
            }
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
        "crypto-abort" => {
            let _ = write!(
                out,
                "expect a translation fault reading 0x30000000, without registers\r\n"
            );
            // In the middle of the C code, with a key at hand.
            // SAFETY: not valid, and only read by the C code: the first read
            // is meant to fault, as above.
            let nothing = unsafe {
                core::slice::from_raw_parts(black_box(0x3000_0000usize) as *const u8, 64)
            };
            black_box(vts_crypto::poly1305(&[0x42; 32], nothing));
        }
        "crypto-panic" => {
            let _ = write!(out, "expect a panic without its message\r\n");
            let _quiet = vts_crypto::quiet();
            #[expect(clippy::panic, reason = "the panic is the test")]
            {
                panic!("the key is {LEFT:#x}");
            }
        }
        "svc" => {
            let _ = write!(out, "expect a supervisor call\r\n");
            // SAFETY: meant to fault, so it never completes: the handler stops the CPU.
            unsafe { core::arch::asm!("svc #0") };
        }
        _ => {
            let _ = write!(out, "unknown test\r\n");
            return;
        }
    }
    let _ = write!(out, "fault test {name}: NO FAULT\r\n");
}

/// Uses 12 KB of stack per call, but touches only the ends of it.
#[inline(never)]
fn leap(n: u32) -> u32 {
    let mut buf = core::mem::MaybeUninit::<[u32; 3072]>::uninit();
    black_box(&mut buf);
    if n == 0 { 0 } else { leap(n - 1) + 1 }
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
