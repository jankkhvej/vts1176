//! A note about the running system that survives a reset, so the next
//! boot can say why the last run ended (brief, Robustness rule 11).
//!
//! The kernel keeps it in RAM that boot does not clear. After a power-on
//! the RAM holds noise, which the magic word and check word reject; a
//! watchdog reset leaves it in place, if the firmware does not clear the
//! RAM (still to be confirmed on the board).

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
        phase: Phase,
        vector: u32,
        pc: u32,
        address: u32,
    },
    /// Stopped by a Rust panic.
    Panic,
}

/// What the system was doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Phase {
    Boot = 1,
    DisplayTest = 2,
    FaultTest = 3,
}

impl Phase {
    fn from_u32(n: u32) -> Option<Phase> {
        [Phase::Boot, Phase::DisplayTest, Phase::FaultTest]
            .into_iter()
            .find(|p| *p as u32 == n)
    }

    pub fn name(self) -> &'static str {
        match self {
            Phase::Boot => "starting up",
            Phase::DisplayTest => "running the display test",
            Phase::FaultTest => "running a fault test",
        }
    }
}

const MAGIC: u32 = 0x5654_5331; // "VTS1"
const RUNNING: u32 = 1;
const EXCEPTION: u32 = 2;
const PANIC: u32 = 3;

/// The note as stored: a magic word, the reason in four words, and a
/// check word over all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Note {
    magic: u32,
    words: [u32; 4],
    check: u32,
}

fn check(magic: u32, words: &[u32; 4]) -> u32 {
    words
        .iter()
        .fold(magic ^ 0xa5a5_a5a5, |acc, w| acc.rotate_left(7) ^ w)
}

impl Note {
    pub fn new(reason: Reason) -> Note {
        let words = match reason {
            Reason::Running(phase) => [RUNNING, phase as u32, 0, 0],
            Reason::Exception {
                phase,
                vector,
                pc,
                address,
            } => [EXCEPTION | (phase as u32) << 8, vector, pc, address],
            Reason::Panic => [PANIC, 0, 0, 0],
        };
        Note {
            magic: MAGIC,
            words,
            check: check(MAGIC, &words),
        }
    }

    /// The reason, or `None` for noise (no valid note).
    pub fn reason(&self) -> Option<Reason> {
        if self.magic != MAGIC || self.check != check(self.magic, &self.words) {
            return None;
        }
        match self.words {
            [RUNNING, phase, _, _] => Phase::from_u32(phase).map(Reason::Running),
            [kind, vector, pc, address] if kind & 0xff == EXCEPTION => Phase::from_u32(kind >> 8)
                .map(|phase| Reason::Exception {
                    phase,
                    vector,
                    pc,
                    address,
                }),
            [PANIC, _, _, _] => Some(Reason::Panic),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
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
            Reason::Panic,
        ] {
            assert_eq!(Note::new(reason).reason(), Some(reason));
        }
    }

    #[test]
    fn noise_and_damage_are_rejected() {
        let zero = Note {
            magic: 0,
            words: [0; 4],
            check: 0,
        };
        assert_eq!(zero.reason(), None);
        let mut note = Note::new(Reason::Running(Phase::FaultTest));
        note.words[1] ^= 1 << 4;
        assert_eq!(note.reason(), None, "flipped bit");
        let mut note = Note::new(Reason::Panic);
        note.words[0] = 9;
        note.check = check(MAGIC, &note.words);
        assert_eq!(note.reason(), None, "unknown kind");
        let mut note = Note::new(Reason::Running(Phase::Boot));
        note.words[1] = 77;
        note.check = check(MAGIC, &note.words);
        assert_eq!(note.reason(), None, "unknown phase");
    }
}
