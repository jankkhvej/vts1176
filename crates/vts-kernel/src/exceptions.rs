//! Exception vectors and the fault report.
//!
//! The vector table and entry code are in vectors.s. Every exception but
//! IRQ is fatal: the reason goes into the reset note, the report to the
//! serial console and onto the screen (red), held there for a while
//! (console.rs), and the CPU stops; the watchdog restarts the board and
//! the next boot shows the reason (brief, Robustness rule 11).
//!
//! The report has no registers if the cryptography was at work: they may
//! hold parts of a key, and the report is on the screen and the serial line.

use core::arch::asm;
use core::fmt::Write;

use vts_board::fault::{self, Exception};
use vts_board::resetnote::Reason;

use crate::{console, note};

// `raw`: the file is plain assembly, its braces are register lists.
core::arch::global_asm!(include_str!("vectors.s"), options(raw));

unsafe extern "C" {
    static __vectors: u8;
    fn unmask_aborts() -> u32;
}

/// Point the Vector Base Address Register at our table (TRM 3.2.43).
pub(crate) fn init() {
    let table = core::ptr::addr_of!(__vectors) as u32;
    // SAFETY: the table is 32-byte aligned code in .text (vectors.s) that
    // stays mapped and unchanged; SCTLR.V is clear, so VBAR is used.
    unsafe {
        asm!(
            "mcr p15, 0, {0}, c12, c0, 0",
            "mcr p15, 0, {1}, c7, c5, 4",
            in(reg) table,
            in(reg) 0u32,
            options(nostack, preserves_flags),
        );
    };
}

/// From now on a bus error of a write that waited in a buffer is reported, too. It comes when the
/// program is already elsewhere ("imprecise"). True: one from before our start was dropped.
pub(crate) fn enable_imprecise() -> bool {
    // SAFETY: follows the C calling convention; called once at the start, after `init`, with
    // interrupts masked and the abort stack set.
    unsafe { unmask_aborts() != 0 }
}

/// The interrupted state as saved by vectors.s.
#[repr(C)]
pub(crate) struct Frame {
    r: [u32; 13],
    pc: u32,
    spsr: u32,
    sp: u32,
    lr: u32,
    _pad: u32,
}

/// Called from vectors.s on the exception's own stack, interrupts masked.
#[unsafe(no_mangle)]
extern "C" fn exception_fault(vector: u32, frame: &Frame) -> ! {
    let mut out = console::Report::start();
    // The note first, in case the report itself fails. A fault while
    // reporting another keeps the first one's note.
    let address = match Exception::from_vector(vector) {
        Some(Exception::DataAbort) => data_fault_registers().1,
        Some(Exception::PrefetchAbort) => instruction_fault_registers().1,
        _ => 0,
    };
    if !out.nested() {
        note::set(Reason::Exception {
            phase: note::phase(),
            vector,
            pc: frame.pc,
            address,
        });
    }
    let name = Exception::from_vector(vector).map_or("unknown exception", Exception::name);
    let _ = write!(
        out,
        "\r\n*** {name} at pc {:#010x}, in {} mode{}\r\n",
        frame.pc,
        mode_name(frame.spsr),
        if out.nested() {
            ", while reporting another fault"
        } else {
            ""
        }
    );
    let (step, stage) = note::progress();
    let _ = write!(out, "    while {}", note::phase().name());
    let _ = crate::progress(&mut out, note::phase(), step, stage);
    let _ = write!(out, "\r\n");
    match Exception::from_vector(vector) {
        Some(Exception::DataAbort) => {
            let (dfsr, dfar) = data_fault_registers();
            let access = if fault::is_write(dfsr) {
                "write to"
            } else {
                "read of"
            };
            let _ = write!(
                out,
                "    {access} {dfar:#010x}: {} (DFSR {dfsr:#x})\r\n",
                fault::status(dfsr)
            );
        }
        Some(Exception::PrefetchAbort) => {
            let (ifsr, ifar) = instruction_fault_registers();
            let _ = write!(
                out,
                "    instruction fetch from {ifar:#010x}: {} (IFSR {ifsr:#x})\r\n",
                fault::status(ifsr)
            );
        }
        Some(Exception::UndefinedInstruction) if frame.spsr & THUMB == 0 => {
            // SAFETY: pc points at the ARM instruction that was just
            // fetched and decoded, so it is mapped and readable (code is
            // read-only, not execute-only).
            let insn = unsafe { core::ptr::read_volatile(frame.pc as *const u32) };
            let _ = write!(out, "    instruction {insn:#010x}\r\n");
        }
        _ => {}
    }
    if vts_crypto::secrets_in_use() {
        let _ = write!(out, "    r0-r12 not shown, they may hold secrets\r\n");
    } else {
        for (i, r) in frame.r.iter().enumerate() {
            let sep = if i % 4 == 3 { "\r\n" } else { "  " };
            let _ = write!(out, "    r{i:<2} {r:#010x}{sep}");
        }
    }
    let _ = write!(
        out,
        "    sp  {:#010x}  lr  {:#010x}  cpsr {:#010x}\r\n",
        frame.sp, frame.lr, frame.spsr
    );
    let _ = write!(out, "stopped.\r\n");
    out.hold_then_stop()
}

const THUMB: u32 = 1 << 5;

fn mode_name(psr: u32) -> &'static str {
    match psr & 0x1f {
        0x10 => "user",
        0x11 => "FIQ",
        0x12 => "IRQ",
        0x13 => "supervisor",
        0x17 => "abort",
        0x1b => "undefined",
        0x1f => "system",
        _ => "unknown",
    }
}

/// DFSR and DFAR (TRM 3.2.17, 3.2.20).
fn data_fault_registers() -> (u32, u32) {
    let (fsr, far): (u32, u32);
    // SAFETY: reading CP15 fault registers has no side effects.
    unsafe {
        asm!(
            "mrc p15, 0, {0}, c5, c0, 0",
            "mrc p15, 0, {1}, c6, c0, 0",
            out(reg) fsr,
            out(reg) far,
            options(nomem, nostack, preserves_flags),
        );
    };
    (fsr, far)
}

/// IFSR and IFAR (TRM 3.2.18, 3.2.21).
fn instruction_fault_registers() -> (u32, u32) {
    let (fsr, far): (u32, u32);
    // SAFETY: reading CP15 fault registers has no side effects.
    unsafe {
        asm!(
            "mrc p15, 0, {0}, c5, c0, 1",
            "mrc p15, 0, {1}, c6, c0, 2",
            out(reg) fsr,
            out(reg) far,
            options(nomem, nostack, preserves_flags),
        );
    };
    (fsr, far)
}
