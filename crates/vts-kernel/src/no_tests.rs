//! In a release, in the place of tests.rs: there are no tests. The types of those that run in the
//! main loop have no values, so the compiler leaves out what the loop would do with them.

use core::fmt::Write;

use crate::text::Line;
use crate::{Boot, console, fb, sd};

/// Say so, and go on with the terminal.
pub(crate) fn run(boot: &Boot, _card: &mut Option<sd::Card>) {
    let demo = boot.runs("demo");
    for name in ["vts.run", "vts.fault"] {
        if let Some(test) = boot.arg(name).filter(|_| !demo) {
            let _ = write!(
                console::Log,
                "{name}={test}: this is a release, without tests\r\n"
            );
        }
    }
}

pub(crate) fn run_benches(_boot: &Boot, fb: Option<fb::Framebuffer>) -> Option<fb::Framebuffer> {
    fb
}

pub(crate) fn look_at_ram(_boot: &Boot) {}

pub(crate) fn key_test(_boot: &Boot) -> Option<KeyTest> {
    None
}

pub(crate) fn ram_watch(_boot: &Boot) -> Option<Watch> {
    None
}

pub(crate) fn sd_write(_boot: &Boot) -> bool {
    false
}

/// Only tests count their steps.
pub(crate) fn stage_name(_stage: u8) -> Option<&'static str> {
    None
}

pub(crate) struct Turn {
    pub fast: bool,
}

pub(crate) fn turn_name(_turn: Turn) -> &'static str {
    ""
}

pub(crate) enum KeyTest {}

impl KeyTest {
    pub(crate) fn frame(&mut self, _now: u64) -> Option<Turn> {
        match *self {}
    }

    pub(crate) fn turn(&self) -> Option<Turn> {
        match *self {}
    }

    pub(crate) fn picture(&mut self, _now: u64) {
        match *self {}
    }

    pub(crate) fn work(&mut self, _clock: fn() -> u64) {
        match *self {}
    }

    pub(crate) fn event_line(&mut self) -> Option<Line> {
        match *self {}
    }
}

pub(crate) enum Watch {}

impl Watch {
    pub(crate) fn frame(&mut self) {
        match *self {}
    }

    pub(crate) fn event_line(&mut self) -> Option<Line> {
        match *self {}
    }
}
