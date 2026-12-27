//! The tests and benches that the command line can start (`vts.run`, `vts.fault`). A release is
//! built without the feature `tests`, and then no_tests.rs is in the place of this file.

use core::fmt::Write;

use crate::{
    Boot, console, cpu, cryptobench, demo, faulttest, fb, fbbench, note, pan, parserbench, ramtest,
    sd, timer,
};

pub(crate) use crate::demo::stage_name;
pub(crate) use crate::keytest::{KeyTest, name as turn_name};
pub(crate) use crate::ramtest::Watch;

/// How long `vts.run=all` keeps the bench's results on the screen
/// (unless `vts.hold` is set).
const ALL_BENCH_HOLD_S: u32 = 90;

/// The tests and benches of `vts.run` and `vts.fault` that come before the terminal. Most of
/// them never return.
#[inline(never)]
pub(crate) fn run(boot: &Boot, card: &mut Option<sd::Card>) {
    // A fault test runs once per power-on: after the reset it causes (the
    // watchdog restarts the stopped board), and after any later one, the
    // boot carries on to the display test.
    if let Some(name) = boot.arg("vts.fault") {
        if note::fault_test_done() {
            let _ = write!(
                console::Log,
                "fault test {name}: skipped, one already ran since power-on\r\n"
            );
            faulttest::check_cleared(name);
        } else {
            note::mark_fault_test_done();
            faulttest::run(name);
        }
    }
    match boot.arg("vts.run") {
        Some("ram-test") if note::boot() <= ramtest::RESTARTS => {
            ramtest::run(card.take(), boot.ram_end, boot.reserved)
        }
        Some("display-test") => {
            let mode = boot
                .arg("vts.mode")
                .unwrap_or("not set (no vts.mode in cmdline.txt)");
            demo::run(
                mode,
                boot.tags,
                boot.kind,
                boot.last_reset.as_str(),
                console::take_framebuffer(),
            )
        }
        Some("crypto-bench") => cryptobench::run(),
        Some("parser-bench") => parserbench::run(),
        Some("sd-bench") => {
            if let Some(card) = card.as_mut().filter(|c| c.info().is_some()) {
                sd::bench(card);
            }
        }
        Some("pan-test") => {
            pan::run(console::take_framebuffer(), false);
            cpu::halt()
        }
        _ => {}
    }
}

/// The benches that draw on the framebuffer. What is left of it is for the terminal.
#[inline(never)]
pub(crate) fn run_benches(boot: &Boot, fb: Option<fb::Framebuffer>) -> Option<fb::Framebuffer> {
    match boot.arg("vts.run") {
        Some("fb-bench") => {
            fbbench::run(fb, None);
            cpu::halt()
        }
        // One boot for a whole board test: the bench (results held for a
        // photo), one pass of the pan test, then the main loop.
        Some("all") => {
            // vts.hold, if set, also sets how long the results stay.
            let hold = boot
                .arg("vts.hold")
                .and_then(|s| s.parse().ok())
                .unwrap_or(ALL_BENCH_HOLD_S);
            pan::run(fbbench::run(fb, Some(hold)), true);
            None
        }
        _ => fb,
    }
}

/// What of the RAM has survived the restart, before anything is cleared.
pub(crate) fn look_at_ram(boot: &Boot) {
    if boot.runs("ram-test") {
        ramtest::look(boot.ram_end, boot.reserved);
    }
}

/// The demo page is there first, for a while.
const KEY_TEST_WAIT_US: u64 = 3_000_000;

/// The part of the key test that runs in the main loop.
pub(crate) fn key_test(boot: &Boot) -> Option<KeyTest> {
    boot.runs("key-test")
        .then(|| KeyTest::new(timer::now(), KEY_TEST_WAIT_US))
}

/// The part of the RAM tests that runs in the main loop.
pub(crate) fn ram_watch(boot: &Boot) -> Option<Watch> {
    (boot.runs("ram-watch") || boot.runs("ram-test"))
        .then(Watch::new)
        .flatten()
}
/// Whether to save a file again and again while the main loop runs (files.rs).
pub(crate) fn sd_write(boot: &Boot) -> bool {
    boot.runs("sd-write-test")
}
