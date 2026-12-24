//! Deliberate faults (`crates/vts-kernel/src/faulttest.rs`): the report on the console must
//! name the right exception, access and fault status.

use super::{MAIN_LOOP, REPORT, Test, must};
use crate::Result;
use crate::pattern::{check, find};
use crate::qemu::Boot;

/// The names for `vts.fault=` and what each report must have, in order.
pub(super) const REPORTS: [(&str, &[&str]); 12] = [
    (
        "text-write",
        &[r"\*\*\* data abort", "write to 0x", "permission fault"],
    ),
    (
        "rodata-write",
        &[r"\*\*\* data abort", "write to 0x", "permission fault"],
    ),
    (
        "null-write",
        &[
            r"\*\*\* data abort",
            r"write to 0x00000000: permission fault \(page\)",
        ],
    ),
    (
        "exec-data",
        &[
            r"\*\*\* prefetch abort",
            "instruction fetch from 0x",
            r"permission fault \(page\)",
        ],
    ),
    (
        "stack-overflow",
        &[r"\*\*\* data abort", r"translation fault \(page\)"],
    ),
    (
        "stack-leap",
        &[r"\*\*\* data abort", r"translation fault \(page\)"],
    ),
    (
        "unmapped-read",
        &[
            r"\*\*\* data abort",
            r"read of 0x30000000: translation fault \(section\)",
        ],
    ),
    (
        "undefined",
        &[r"\*\*\* undefined instruction", "instruction 0xe7f000f0"],
    ),
    (
        "crypto-abort",
        &[
            r"\*\*\* data abort",
            r"read of 0x30000000: translation fault \(section\)",
            "r0-r12 not shown, they may hold secrets",
        ],
    ),
    (
        "crypto-panic",
        &[
            r"\*\*\* panic while running a fault test",
            "message not shown, it may hold a secret",
            r"heap: \d+ of \d+ bytes in use",
        ],
    ),
    ("svc", &[r"\*\*\* supervisor call"]),
    (
        "out-of-memory",
        &[
            r"\*\*\* panic",
            r"memory allocation of 1048576 bytes \(aligned to 1 byte\) failed",
            r"heap: \d+ of \d+ bytes in use, peak \d+, [1-9]\d* refused",
        ],
    ),
];

pub(super) fn report(t: &mut Test<'_>) -> Result<()> {
    let name = t.name;
    let text =
        t.boot(&Boot::new(format!("vts.fault={name} vts.mode=hello"), "stopped.").seconds(30))?;
    let wanted = REPORTS
        .iter()
        .find(|(n, _)| *n == name)
        .ok_or("a report for this fault")?
        .1;
    check_report(name, wanted, &text)
}

fn check_report(name: &str, wanted: &[&str], text: &str) -> Result<()> {
    must(!text.contains("NO FAULT"), "a fault (the access succeeded)")?;
    check(text, &[wanted, &[r"stopped\."]].concat())?;
    let reported = address(text, "(?:read of|write to) (0x[0-9a-f]+):")?;
    match name {
        "stack-overflow" | "stack-leap" => {
            let start = address(text, r"the guard (0x[0-9a-f]+)\.\.0x")?;
            let end = address(text, r"the guard 0x[0-9a-f]+\.\.(0x[0-9a-f]+)")?;
            let inside = start.is_some() && start <= reported && reported < end;
            must(
                inside,
                &format!("fault address {reported:x?} inside the guard {start:x?}..{end:x?}"),
            )?;
        }
        "text-write" | "rodata-write" => {
            let announced = address(text, "expect .* at (0x[0-9a-f]+)")?;
            let same = announced.is_some() && announced == reported;
            must(
                same,
                &format!("fault at the announced address {announced:x?}, got {reported:x?}"),
            )?;
        }
        _ => {}
    }
    must(!text.contains("the key is"), "no secret in the report")?;
    // Registers are shown except in the cryptography; a panic has none.
    let registers = text.contains("r12 0x");
    must(
        matches!(name, "out-of-memory" | "crypto-panic") || registers != (name == "crypto-abort"),
        "registers (none in crypto-abort)",
    )
}

fn address(text: &str, pattern: &str) -> Result<Option<u32>> {
    let found = find(text, pattern)?;
    Ok(found.and_then(|f| u32::from_str_radix(f.group(1).trim_start_matches("0x"), 16).ok()))
}

/// The test arms the watchdog and stops. QEMU resets at once, because it does not model the
/// time. The next boot must say that the last run was restarted while running a fault test
/// (the reset note has survived), and that a value which the test left in the heap's RAM and on
/// the stack is gone; it holds the boot log for 8 s, skips the test (one per power-on) and goes
/// on to the main loop.
pub(super) fn hang(t: &mut Test<'_>) -> Result<()> {
    let text =
        t.boot(&Boot::new("vts.fault=hang vts.run=demo vts.mode=hello", REPORT).seconds(40))?;
    check(
        &text,
        &[
            "expect the watchdog",
            "VTS1176",
            r"Last reset: restarted while running a fault test.*\[note at 8 MB: yes, at 12 MB: yes\]",
            "holding this screen for 8 s",
            "fault test hang: skipped, one already ran since power-on",
            "what the last run left in RAM is gone",
            MAIN_LOOP,
        ],
    )
}
