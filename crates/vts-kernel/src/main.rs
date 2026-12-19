//! VTS1176 kernel for the Raspberry Pi 1 Model B.
//!
//! Boot, print the product name on the serial console, then run the
//! display test (framebuffer sizes and font scales, see demo.rs).

#![no_std]
#![no_main]

mod atags;
mod cpu;
mod demo;
mod edid;
mod fb;
mod fdt;
mod mailbox;
mod mmio;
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
    let mode = cmdline
        .and_then(|c| atags::arg(c, "vts.mode"))
        .unwrap_or("not set (no vts.mode in cmdline.txt)");
    demo::run(mode, boot_tags, kind)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let _ = write!(uart::Console, "\r\npanic: {}\r\n", info.message());
    cpu::halt()
}
