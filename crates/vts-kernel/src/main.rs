//! VTS1176 kernel for the Raspberry Pi 1 Model B.
//!
//! Boot: exception vectors, the memory map with MMU and caches, interrupts
//! and the wake-up timer, then the
//! display test (framebuffer sizes and font scales, see demo.rs). With
//! `vts.fault=NAME` on the command line, a deliberate fault first
//! (faulttest.rs).

#![no_std]
#![no_main]

mod atags;
mod cpu;
mod demo;
mod edid;
mod exceptions;
mod faulttest;
mod fb;
mod fdt;
mod irq;
mod mailbox;
mod mmio;
mod mmu;
mod surface;
mod text;
mod timer;
mod uart;

use core::fmt::Write;
use core::panic::PanicInfo;

core::arch::global_asm!(include_str!("start.s"));

/// Called from `_start` with interrupts masked, the stack set, `.bss`
/// cleared and VFP enabled. `boot_tags` is the r2 value from the firmware:
/// the ATAG list address (or a device tree, which we do not use yet).
#[unsafe(no_mangle)]
extern "C" fn kernel_main(boot_tags: usize) -> ! {
    uart::init();
    // Serial console output is a developer log, not user-facing UI, so it is
    // English-only and does not go through the string table.
    uart::write_str(vts_core::NAME);
    uart::write_str("\r\n");
    exceptions::init();
    memory_map();
    irq::init();
    let wakeup = timer::init();
    cpu::enable_irq();
    timer_check(wakeup);

    // The firmware passes either an ATAG list or a device tree in r2.
    let (kind, cmdline) = if fdt::is_fdt(boot_tags) {
        ("device tree", fdt::bootargs(boot_tags))
    } else {
        match atags::cmdline(boot_tags) {
            Some(c) => ("ATAGS", Some(c)),
            // The firmware has been seen to pass r2 = 0; the ATAG list may
            // still be at its standard place.
            None => match atags::cmdline(atags::DEFAULT_ADDR) {
                Some(c) => ("ATAGS found at 0x100", Some(c)),
                None => ("no ATAGS or device tree", None),
            },
        }
    };
    let _ = write!(
        uart::Console,
        "r2 = {boot_tags:#x} ({kind}), cmdline: {cmdline:?}\r\n"
    );
    if let Some(name) = cmdline.and_then(|c| atags::arg(c, "vts.fault")) {
        faulttest::run(name);
    }
    let mode = cmdline
        .and_then(|c| atags::arg(c, "vts.mode"))
        .unwrap_or("not set (no vts.mode in cmdline.txt)");
    demo::run(mode, boot_tags, kind)
}

/// Ask the firmware how the RAM is split, then build the map and turn on
/// the MMU and caches. Without the split only the kernel and the
/// peripherals are mapped, and the display test will fault.
fn memory_map() {
    let split = mailbox::memory_split();
    match &split {
        Some(s) => {
            let _ = write!(
                uart::Console,
                "memory: ARM {:#x}+{:#x}, GPU {:#x}+{:#x}\r\n",
                s.arm.0,
                s.arm.1,
                s.gpu.0,
                s.gpu.1
            );
        }
        None => uart::write_str("memory: no answer from the firmware\r\n"),
    }
    match mmu::init(split.as_ref()) {
        Ok(tables) => {
            let _ = write!(
                uart::Console,
                "mmu: on, {tables} page table(s), control {:#010x}\r\n",
                mmu::control_register()
            );
        }
        Err(e) => {
            let _ = write!(uart::Console, "mmu: not enabled: {e:?}\r\n");
        }
    }
}

/// Sleep 10 ms through the timer interrupt and report how it went: the
/// time should be just over 10 ms with at least one wake-up interrupt.
fn timer_check(wakeup: Result<(), timer::WakeupError>) {
    if let Err(e) = wakeup {
        let _ = write!(
            uart::Console,
            "timer: wake-up interrupt not working ({e:?}), waits busy-wait\r\n"
        );
    }
    let wakeups = timer::WAKEUPS.load(core::sync::atomic::Ordering::Relaxed);
    let start = timer::now();
    timer::delay_ms(10);
    let took = timer::now() - start;
    let woke = timer::WAKEUPS
        .load(core::sync::atomic::Ordering::Relaxed)
        .wrapping_sub(wakeups);
    let _ = write!(
        uart::Console,
        "timer: 10 ms sleep took {took} us, {woke} wake-up interrupt(s)\r\n"
    );
    if let Some(irq) = irq::first_stray() {
        let _ = write!(
            uart::Console,
            "irq: {} stray source(s) disabled, first {irq:?}\r\n",
            irq::STRAY.load(core::sync::atomic::Ordering::Relaxed)
        );
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let _ = write!(uart::Console, "\r\npanic: {}\r\n", info.message());
    cpu::halt()
}
