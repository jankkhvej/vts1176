//! The power-on self-test: a list of the terminal's parts on the screen, and at its end
//! "VTS1176 OK" (after the VT220's "VT220 OK") or a line for each problem.
//!
//! The parts are checked by those who know them. Here is only what is shown and when: a
//! line for each part, in a fixed order, as soon as its result is known. Some things take
//! a while to be found after power-on, such as a keyboard, so what has not been found when
//! the time is over is missing.

use core::fmt::{self, Write};

use crate::NAME;
use crate::strings::SelfTest as Strings;

/// In the order of the list: the slow ones last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The RAM.
    Memory,
    /// It answers questions.
    Firmware,
    /// The display.
    Screen,
    /// The SD card.
    Card,
    /// `terminal.toml` has no mistakes.
    Settings,
    /// The USB controller.
    Usb,
    /// The cryptography computes what it should.
    Cryptography,
    /// The random number generator.
    Random,
    /// A keyboard.
    Keyboard,
    /// The network adapter.
    Adapter,
    /// The network cable's link.
    Link,
}

const PARTS: usize = 11;

impl Part {
    /// All of them, in the order of the list.
    pub const ALL: [Part; PARTS] = [
        Part::Memory,
        Part::Firmware,
        Part::Screen,
        Part::Card,
        Part::Settings,
        Part::Usb,
        Part::Cryptography,
        Part::Random,
        Part::Keyboard,
        Part::Adapter,
        Part::Link,
    ];

    /// Without that part there is nothing to say about this one.
    fn needs(self) -> Option<Part> {
        match self {
            Part::Settings => Some(Part::Card),
            // It is computed, too.
            Part::Random => Some(Part::Cryptography),
            Part::Keyboard | Part::Adapter => Some(Part::Usb),
            Part::Link => Some(Part::Adapter),
            _ => None,
        }
    }

    /// Its name and what to say if there is a problem.
    fn texts(self, s: &Strings) -> (&'static str, &'static str) {
        match self {
            Part::Memory => (s.memory, s.no_memory),
            Part::Firmware => (s.firmware, s.no_firmware),
            Part::Screen => (s.screen, s.no_screen),
            Part::Card => (s.card, s.no_card),
            Part::Settings => (s.settings, s.no_settings),
            Part::Usb => (s.usb, s.no_usb),
            Part::Cryptography => (s.crypto, s.no_crypto),
            Part::Random => (s.random, s.no_random),
            Part::Keyboard => (s.keyboard, s.no_keyboard),
            Part::Adapter => (s.adapter, s.no_adapter),
            Part::Link => (s.link, s.no_link),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Unknown,
    Ok,
    Problem,
    /// The part that it needs has a problem.
    Skipped,
}

/// What is known about each part, and how much of it was told.
pub struct SelfTest {
    states: [State; PARTS],
    /// Lines of the list that are on the screen.
    listed: usize,
    /// What is not known by then counts as a problem.
    end: u64,
}

impl SelfTest {
    /// Nothing is known yet. What is still unknown at `end` counts as missing.
    pub fn new(end: u64) -> Self {
        SelfTest {
            states: [State::Unknown; PARTS],
            listed: 0,
            end,
        }
    }

    /// The result for a part. The first one counts.
    pub fn set(&mut self, part: Part, ok: bool) {
        let state = &mut self.states[part as usize];
        if *state == State::Unknown {
            *state = if ok { State::Ok } else { State::Problem };
        }
    }

    /// Write what has become known. True: that was all, and the verdict is written, too.
    /// Do not call it again after that.
    pub fn tell(
        &mut self,
        now: u64,
        s: &Strings,
        out: &mut impl Write,
    ) -> Result<bool, fmt::Error> {
        for part in Part::ALL.into_iter().skip(self.listed) {
            let needed = part.needs().map(|p| self.states[p as usize]);
            let state = &mut self.states[part as usize];
            if matches!(needed, Some(State::Problem | State::Skipped)) {
                *state = State::Skipped;
            } else if *state == State::Unknown {
                if now < self.end {
                    return Ok(false);
                }
                *state = State::Problem;
            }
            let result = match state {
                State::Ok => "OK",
                State::Problem => s.problem,
                _ => "-",
            };
            // The results stand in a column of their own.
            write!(out, "  {}\x1b[28G{result}\r\n", part.texts(s).0)?;
            self.listed += 1;
        }
        out.write_str("\r\n")?;
        let mut fine = true;
        for part in self.problems() {
            fine = false;
            write!(out, "\x1b[1m{NAME}:\x1b[0m {}\r\n", part.texts(s).1)?;
        }
        if fine {
            write!(out, "\x1b[1m{NAME} OK\x1b[0m\r\n")?;
        }
        out.write_str("\r\n")?;
        Ok(true)
    }

    /// The parts that have a problem of their own.
    pub fn problems(&self) -> impl Iterator<Item = Part> {
        Part::ALL
            .into_iter()
            .filter(|p| self.states[*p as usize] == State::Problem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::Locale;
    use alloc::string::String;
    use alloc::vec::Vec;

    const END: u64 = 5_000;

    fn tell(test: &mut SelfTest, now: u64) -> (bool, String) {
        let mut out = String::new();
        let over = test.tell(now, &Locale::EnUs.strings().self_test, &mut out);
        (over.unwrap(), out)
    }

    fn all_but(missing: &[Part]) -> SelfTest {
        let mut test = SelfTest::new(END);
        for part in Part::ALL.into_iter().filter(|p| !missing.contains(p)) {
            test.set(part, true);
        }
        test
    }

    #[test]
    fn the_order_of_the_list_is_the_one_of_the_states() {
        for (i, part) in Part::ALL.into_iter().enumerate() {
            assert_eq!(part as usize, i);
            // What a part needs is known before it.
            assert!(part.needs().is_none_or(|p| (p as usize) < i));
        }
    }

    #[test]
    fn all_is_well() {
        let (over, out) = tell(&mut all_but(&[]), 0);
        assert!(over);
        assert_eq!(out.matches("\x1b[28GOK\r\n").count(), PARTS);
        assert!(out.starts_with("  Memory\x1b[28GOK\r\n  Firmware\x1b[28GOK\r\n"));
        assert!(out.ends_with("\r\n\r\n\x1b[1mVTS1176 OK\x1b[0m\r\n\r\n"));
    }

    #[test]
    fn each_line_comes_once_and_in_order() {
        let mut test = all_but(&[Part::Card, Part::Keyboard]);
        let (over, out) = tell(&mut test, 0);
        assert!(!over);
        assert!(out.ends_with("  Screen\x1b[28GOK\r\n"), "{out:?}");
        assert_eq!(tell(&mut test, 1), (false, String::new()));
        test.set(Part::Card, true);
        let (over, out) = tell(&mut test, 2);
        assert!(
            !over && out.starts_with("  SD card\x1b[28GOK\r\n"),
            "{out:?}"
        );
        // Found just in time.
        test.set(Part::Keyboard, true);
        let (over, out) = tell(&mut test, END - 1);
        assert!(
            over && out.starts_with("  Keyboard\x1b[28GOK\r\n"),
            "{out:?}"
        );
        assert!(out.contains("VTS1176 OK"));
    }

    #[test]
    fn what_is_not_found_in_time_is_missing() {
        let mut test = all_but(&[Part::Keyboard, Part::Link]);
        assert!(!tell(&mut test, END - 1).0);
        let (over, out) = tell(&mut test, END);
        assert!(over);
        assert!(test.problems().eq([Part::Keyboard, Part::Link]));
        assert!(!out.contains("VTS1176 OK"));
        assert!(out.contains("  Keyboard\x1b[28Gproblem\r\n"));
        let s = &Locale::EnUs.strings().self_test;
        for text in [s.no_keyboard, s.no_link] {
            assert_eq!(out.matches(text).count(), 1, "{text}");
        }
    }

    #[test]
    fn one_cause_is_one_problem() {
        let mut test = all_but(&[Part::Usb, Part::Keyboard, Part::Adapter, Part::Link]);
        test.set(Part::Usb, false);
        // Nothing to wait for.
        let (over, out) = tell(&mut test, 0);
        assert!(over);
        assert!(test.problems().eq([Part::Usb]));
        assert_eq!(out.matches("\x1b[28G-\r\n").count(), 3);
    }

    #[test]
    fn wrong_cryptography_is_not_blamed_on_the_random_numbers() {
        let mut test = all_but(&[Part::Cryptography, Part::Random]);
        test.set(Part::Cryptography, false);
        let (over, out) = tell(&mut test, 0);
        assert!(
            over && out.contains("  Random numbers\x1b[28G-\r\n"),
            "{out:?}"
        );
        assert!(test.problems().eq([Part::Cryptography]));
    }

    #[test]
    fn without_a_card_nothing_is_said_about_the_settings() {
        let mut test = all_but(&[Part::Card]);
        test.set(Part::Card, false);
        let (_, out) = tell(&mut test, 0);
        assert!(out.contains("  Settings\x1b[28G-\r\n"), "{out:?}");
        assert!(test.problems().eq([Part::Card]));
    }

    #[test]
    fn the_first_result_counts() {
        let mut test = all_but(&[Part::Card]);
        test.set(Part::Card, false);
        test.set(Part::Card, true);
        test.set(Part::Memory, false);
        tell(&mut test, 0);
        assert!(test.problems().eq([Part::Card]));
    }

    #[test]
    fn texts_fit_in_every_language() {
        for s in Locale::ALL.map(|l| &l.strings().self_test) {
            let mut names = Vec::new();
            for part in Part::ALL {
                let (name, problem) = part.texts(s);
                assert!(name.chars().count() <= 24, "{name}");
                assert!(problem.ends_with('.'), "{problem}");
                assert!(!names.contains(&name), "{name}");
                names.push(name);
            }
        }
    }
}
