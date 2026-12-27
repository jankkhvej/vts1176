//! A note about the running system that survives a reset, so the next
//! boot can say why the last run ended (brief, Robustness rule 11).
//!
//! The kernel keeps it in RAM that boot does not clear. After a power-on
//! the RAM holds noise, which the magic word and check word reject; a
//! watchdog reset leaves it in place, except where the firmware uses the
//! RAM while it starts (see the kernel's note.rs).

/// Why the last run ended, or what it was doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Still running in this phase: if the next boot finds this, the
    /// watchdog (or the reset button) restarted a stalled system.
    Running(Phase),
    /// Stopped by a processor exception (`vector` as in `fault::Exception`)
    /// at `pc` while in `phase`; `address` is the fault address for
    /// aborts, else 0.
    Exception {
        /// What the system was doing.
        phase: Phase,
        /// The number of the exception.
        vector: u32,
        /// The address of the instruction.
        pc: u32,
        /// The address that could not be accessed.
        address: u32,
    },
    /// Stopped by a Rust panic while in this phase.
    Panic(Phase),
    /// A restart that was wanted: for a new display mode, or by a test.
    Restart(Phase),
}

impl Reason {
    /// What the system was doing.
    pub fn phase(self) -> Phase {
        match self {
            Reason::Running(phase) | Reason::Panic(phase) | Reason::Restart(phase) => phase,
            Reason::Exception { phase, .. } => phase,
        }
    }
}

/// The phases, written once: the enum and the list that a number is looked up in.
macro_rules! phases {
    ($($(#[$doc:meta])* $name:ident = $n:literal,)+) => {
        /// What the system was doing.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u32)]
        pub enum Phase {
            $($(#[$doc])* $name = $n,)+
        }

        impl Phase {
            const ALL: &[Phase] = &[$(Phase::$name,)+];
        }
    };
}

phases! {
    /// From the start of the kernel to the main loop.
    Boot = 1,
    /// Tests of the display.
    DisplayTest = 2,
    /// A deliberate fault, for the tests.
    FaultTest = 3,
    /// The check of the terminal engine.
    EngineCheck = 4,
    /// Main loop phases (brief, Event loop and robustness).
    Render = 5,
    /// The host's output goes through the terminal engine.
    Parser = 6,
    /// Timers, the watchdog kick and the sleep until the next frame.
    Timers = 7,
    /// USB and the keyboard.
    Usb = 8,
    /// Frames, connections and the SSH session.
    Network = 9,
    /// Files on the SD card.
    SdCard = 10,
}

impl Phase {
    /// The phase with this number, as it was kept over the restart.
    pub fn from_u32(n: u32) -> Option<Phase> {
        Phase::ALL.iter().copied().find(|p| *p as u32 == n)
    }

    /// Its name for the log.
    pub fn name(self) -> &'static str {
        match self {
            Phase::Boot => "starting up",
            Phase::DisplayTest => "running the display test",
            Phase::FaultTest => "running a fault test",
            Phase::EngineCheck => "checking the terminal engine",
            Phase::Render => "drawing the screen (main loop)",
            Phase::Parser => "feeding host output to the terminal (main loop)",
            Phase::Timers => "running timers or sleeping (main loop)",
            Phase::Usb => "reading USB and the keyboard (main loop)",
            Phase::Network => "handling network frames (main loop)",
            Phase::SdCard => "using the SD card",
        }
    }
}

/// Where inside its phase the run was, and what it has already done. Kept
/// next to the reason, so a stall or fault can be placed more exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// A step number within the phase (0 = not counted).
    pub step: u8,
    /// A stage within the step, 0 to 15 (0 = not counted). What the
    /// numbers mean is up to the phase.
    pub stage: u8,
    /// A fault test has run since the last power-on, so the next boot
    /// skips it whatever ended that run.
    pub fault_test_done: bool,
    /// Boots since the last one that found no valid note (that one is
    /// boot 1), so restarts can be told apart on the screen.
    pub boot: u32,
}

/// What the last run left: the reason and its progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    /// Why it ended.
    pub reason: Reason,
    /// How far it got.
    pub progress: Progress,
}

const MAGIC: u32 = 0x5654_5331; // "VTS1"
const RUNNING: u32 = 1;
const EXCEPTION: u32 = 2;
const PANIC: u32 = 3;
const RESTART: u32 = 4;

// The first word: kind in bits 7:0, phase in 15:8, the fault-test flag in
// bit 16, stage in 23:20, step in 31:24.
const PHASE_SHIFT: u32 = 8;
const FAULT_TEST_DONE: u32 = 1 << 16;
const STAGE_SHIFT: u32 = 20;
const STEP_SHIFT: u32 = 24;

/// The note as stored: a magic word, the reason and progress in five
/// words (the last is the boot count), and a check word over all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Note {
    magic: u32,
    words: [u32; 5],
    check: u32,
}

fn check(magic: u32, words: &[u32; 5]) -> u32 {
    words
        .iter()
        .fold(magic ^ 0xa5a5_a5a5, |acc, w| acc.rotate_left(7) ^ w)
}

impl Note {
    /// The note for `reason` and `progress`. A stage above 15 is stored
    /// as 15.
    pub fn new(reason: Reason, progress: Progress) -> Note {
        let (kind, rest) = match reason {
            Reason::Running(_) => (RUNNING, [0, 0, 0]),
            Reason::Exception {
                vector,
                pc,
                address,
                ..
            } => (EXCEPTION, [vector, pc, address]),
            Reason::Panic(_) => (PANIC, [0, 0, 0]),
            Reason::Restart(_) => (RESTART, [0, 0, 0]),
        };
        let mut first = kind
            | (reason.phase() as u32) << PHASE_SHIFT
            | u32::from(progress.stage.min(15)) << STAGE_SHIFT
            | u32::from(progress.step) << STEP_SHIFT;
        if progress.fault_test_done {
            first |= FAULT_TEST_DONE;
        }
        let words = [first, rest[0], rest[1], rest[2], progress.boot];
        Note {
            magic: MAGIC,
            words,
            check: check(MAGIC, &words),
        }
    }

    /// The record, or `None` for noise (no valid note).
    pub fn read(&self) -> Option<Record> {
        if self.magic != MAGIC || self.check != check(self.magic, &self.words) {
            return None;
        }
        let [first, vector, pc, address, boot] = self.words;
        // Bits 19:17 are never set.
        if first & 0x000e_0000 != 0 {
            return None;
        }
        let phase = Phase::from_u32(first >> PHASE_SHIFT & 0xff)?;
        let reason = match first & 0xff {
            RUNNING => Reason::Running(phase),
            EXCEPTION => Reason::Exception {
                phase,
                vector,
                pc,
                address,
            },
            PANIC => Reason::Panic(phase),
            RESTART => Reason::Restart(phase),
            _ => return None,
        };
        let progress = Progress {
            step: (first >> STEP_SHIFT) as u8,
            stage: (first >> STAGE_SHIFT & 0xf) as u8,
            fault_test_done: first & FAULT_TEST_DONE != 0,
            boot,
        };
        Some(Record { reason, progress })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let progress = [
            Progress::default(),
            Progress {
                step: 17,
                stage: 3,
                fault_test_done: true,
                boot: 2,
            },
            Progress {
                step: 255,
                stage: 15,
                fault_test_done: false,
                boot: u32::MAX,
            },
        ];
        for reason in [
            Reason::Running(Phase::Boot),
            Reason::Running(Phase::DisplayTest),
            Reason::Exception {
                phase: Phase::FaultTest,
                vector: 4,
                pc: 0xb360,
                address: 0x4_0e78,
            },
            Reason::Exception {
                phase: Phase::DisplayTest,
                vector: 1,
                pc: 0x8000,
                address: 0,
            },
            Reason::Panic(Phase::Boot),
            Reason::Panic(Phase::DisplayTest),
            Reason::Running(Phase::EngineCheck),
            Reason::Panic(Phase::EngineCheck),
            Reason::Running(Phase::Render),
            Reason::Panic(Phase::Parser),
            Reason::Running(Phase::Timers),
            Reason::Restart(Phase::Timers),
            Reason::Running(Phase::Usb),
            Reason::Panic(Phase::Usb),
            Reason::Running(Phase::Network),
            Reason::Panic(Phase::Network),
            Reason::Running(Phase::SdCard),
            Reason::Panic(Phase::SdCard),
        ] {
            for progress in progress {
                assert_eq!(
                    Note::new(reason, progress).read(),
                    Some(Record { reason, progress })
                );
            }
        }
    }

    #[test]
    fn stage_is_capped() {
        let progress = Progress {
            step: 1,
            stage: 200,
            fault_test_done: false,
            boot: 7,
        };
        let read = Note::new(Reason::Running(Phase::Boot), progress).read();
        assert_eq!(read.map(|r| r.progress.stage), Some(15));
        assert_eq!(read.map(|r| r.progress.step), Some(1));
        assert_eq!(read.map(|r| r.progress.boot), Some(7));
    }

    #[test]
    fn noise_and_damage_are_rejected() {
        let zero = Note {
            magic: 0,
            words: [0; 5],
            check: 0,
        };
        assert_eq!(zero.read(), None);
        let mut note = Note::new(Reason::Running(Phase::FaultTest), Progress::default());
        note.words[0] ^= 1 << 4;
        assert_eq!(note.read(), None, "flipped bit");
        let mut note = Note::new(Reason::Panic(Phase::Boot), Progress::default());
        note.words[0] = note.words[0] & !0xff | 9;
        note.check = check(MAGIC, &note.words);
        assert_eq!(note.read(), None, "unknown kind");
        let mut note = Note::new(Reason::Running(Phase::Boot), Progress::default());
        note.words[0] = note.words[0] & !0xff00 | 77 << 8;
        note.check = check(MAGIC, &note.words);
        assert_eq!(note.read(), None, "unknown phase");
        let mut note = Note::new(Reason::Running(Phase::Boot), Progress::default());
        note.words[0] |= 1 << 18;
        note.check = check(MAGIC, &note.words);
        assert_eq!(note.read(), None, "unused bit set");
        let mut note = Note::new(Reason::Running(Phase::Boot), Progress::default());
        note.words[4] = 5;
        assert_eq!(note.read(), None, "boot count changed, check word not");
    }
}
