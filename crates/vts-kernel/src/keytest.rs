//! Does the work on a key disturb the terminal (`vts.run=key-test`)?
//!
//! The demo's text scrolls, first a line at a time and then as fast as it
//! can. Every 10 s the work that making or unlocking an SSH key takes
//! (`vts_session`) is switched on or off, with a heading on the screen, so
//! the two can be compared by eye or on a slow-motion recording. The serial log gets
//! how long it was from one picture to the next and from one frame of the loop
//! to the next.
//!
//! While a key is unlocked there is no text from the host yet. Only a key that is made
//! in the setup menu during a session can meet it.

use alloc::boxed::Box;
use core::fmt::Write;

use vts_board::phases::PhaseStats;
use vts_crypto::bcrypt::Bcrypt;
use vts_session::BCRYPT_STEPS;
use vts_session::key_file::ROUNDS;

use crate::text::Line;

const TURN_US: u64 = 10_000_000;
/// A frame that starts later than this after the last one was held up.
const LATE_US: u32 = 17_000;

/// What the next ten seconds are like.
#[derive(Clone, Copy)]
pub(crate) struct Turn {
    /// Text as fast as it can, not a line at a time.
    pub fast: bool,
    /// Work on a key.
    pub key: bool,
}

const TURNS: [Turn; 4] = [
    Turn {
        fast: false,
        key: false,
    },
    Turn {
        fast: false,
        key: true,
    },
    Turn {
        fast: true,
        key: false,
    },
    Turn {
        fast: true,
        key: true,
    },
];

pub(crate) struct KeyTest {
    work: Box<Bcrypt<64>>,
    working: bool,
    /// Turns begun so far, and when the next one comes.
    turns: usize,
    due: u64,
    /// From one frame's start to the next, and from one picture to the next.
    frames: PhaseStats,
    late: u32,
    pictures: PhaseStats,
    key_work: PhaseStats,
    last_frame: Option<u64>,
    last_picture: Option<u64>,
    line: Option<Line>,
}

impl KeyTest {
    /// The demo page is there first, for `wait` us.
    pub(crate) fn new(now: u64, wait: u64) -> Self {
        KeyTest {
            work: Box::new(Bcrypt::idle()),
            working: false,
            turns: 0,
            due: now + wait,
            frames: PhaseStats::new(),
            late: 0,
            pictures: PhaseStats::new(),
            key_work: PhaseStats::new(),
            last_frame: None,
            last_picture: None,
            line: None,
        }
    }

    pub(crate) fn turn(&self) -> Option<Turn> {
        let begun = self.turns.checked_sub(1)?;
        Some(TURNS[begun % TURNS.len()])
    }

    /// At the start of a frame. `Some` when a new turn begins.
    pub(crate) fn frame(&mut self, now: u64) -> Option<Turn> {
        if let Some(last) = self.last_frame.replace(now) {
            let us = (now - last) as u32;
            self.frames.record(us, LATE_US);
            self.late += u32::from(us > LATE_US);
        }
        if now < self.due {
            return None;
        }
        self.report();
        self.due = now + TURN_US;
        self.turns += 1;
        (self.frames, self.pictures) = (PhaseStats::new(), PhaseStats::new());
        self.key_work = PhaseStats::new();
        self.late = 0;
        (self.last_frame, self.last_picture) = (None, None);
        self.work.clear();
        self.working = false;
        self.turn()
    }

    /// A new picture is on the display.
    pub(crate) fn picture(&mut self, now: u64) {
        if let Some(last) = self.last_picture.replace(now) {
            self.pictures.record((now - last) as u32, u32::MAX);
        }
    }

    /// The part of the work that comes in one frame.
    pub(crate) fn work(&mut self, clock: fn() -> u64) {
        if !self.turn().is_some_and(|t| t.key) {
            return;
        }
        let start = clock();
        for _ in 0..BCRYPT_STEPS {
            // Again and again: one key takes only four seconds.
            if !self.working || self.work.step().is_some() {
                self.working = self.work.start(b"key-test", &[7; 16], ROUNDS).is_ok();
            }
        }
        self.key_work.record((clock() - start) as u32, u32::MAX);
    }

    fn report(&mut self) {
        let Some(turn) = self.turn() else {
            return;
        };
        let mut line = Line::new();
        let _ = write!(
            line,
            "key-test: {}, {}: {} pictures, avg {} max {} us apart; {} frames, avg {} max {} us apart, {} late; key work max {} us\r\n",
            speed(turn),
            work(turn),
            self.pictures.runs,
            self.pictures.average_us(),
            self.pictures.max_us,
            self.frames.runs,
            self.frames.average_us(),
            self.frames.max_us,
            self.late,
            self.key_work.max_us,
        );
        self.line = Some(line);
    }

    /// The numbers of the last turn, once.
    pub(crate) fn event_line(&mut self) -> Option<Line> {
        self.line.take()
    }
}

fn speed(turn: Turn) -> &'static str {
    if turn.fast { "fast text" } else { "slow text" }
}

fn work(turn: Turn) -> &'static str {
    if turn.key {
        "WITH key work"
    } else {
        "without key work"
    }
}

/// For the status line.
pub(crate) fn name(turn: Turn) -> &'static str {
    match (turn.fast, turn.key) {
        (false, false) => "slow, no key",
        (false, true) => "slow + KEY WORK",
        (true, false) => "fast, no key",
        (true, true) => "fast + KEY WORK",
    }
}
