//! The seed file on the SD card: 32 secret bytes that go into the random
//! generator at every start (`vts_crypto::random`), so that it does not depend on
//! the hardware's numbers alone.
//!
//! It is written once, after the user has caused a save in any case, and never
//! again: whoever knows all of the hardware's numbers would know a new one, too.
//! [`SeedFile`] says which jobs that takes and does not wait for them.

use vts_crypto::Secret;
use vts_crypto::random::Random;
use vts_files::{Contents, Done, Error, Job, Outcome};

/// In the root of the SD card.
pub const FILE: &str = "random.seed";
/// Size of the file.
pub const BYTES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Until [`SeedFile::make`].
    Missing,
    /// Another card may be in the slot by now, with a file of its own.
    Look,
    Looking,
    Save,
    Saving,
    /// The generator has it.
    Used,
}

/// Whether the file is there, and what has to be done to make it.
pub struct SeedFile(State);

impl SeedFile {
    /// `used`: the file was there at the start, and the generator has it.
    pub fn new(used: bool) -> Self {
        SeedFile(if used { State::Used } else { State::Missing })
    }

    /// The card can be written, and this is a moment for it.
    pub fn make(&mut self) {
        if self.0 == State::Missing {
            self.0 = State::Look;
        }
    }

    /// The next job. After it comes [`job_done`](Self::job_done).
    pub fn take_job(&mut self, random: &mut Random) -> Option<Job> {
        match self.0 {
            State::Look => {
                self.0 = State::Looking;
                Some(Job::Read { path: FILE.into() })
            }
            State::Save => {
                let mut seed = Secret::<BYTES>::zero();
                // Without numbers now, later.
                random.fill(seed.expose_mut()).ok()?;
                self.0 = State::Saving;
                Some(Job::Save {
                    path: FILE.into(),
                    bytes: Contents::copy(seed.expose()),
                    keep_old: false,
                })
            }
            _ => None,
        }
    }

    /// What has come of the job. Returns what is worth a line in the log.
    pub fn job_done(&mut self, outcome: Outcome, random: &mut Random) -> Option<Result<(), Error>> {
        self.0 = match (self.0, outcome) {
            (State::Looking, Ok(Done::Read(bytes))) => match bytes.first_chunk() {
                Some(seed) if bytes.len() == BYTES => {
                    random.seed_file(seed);
                    State::Used
                }
                // Not one of ours, or damaged.
                _ => State::Save,
            },
            (State::Looking, Err(Error::NO_FILE)) => State::Save,
            // The generator that made it has nothing to gain from it.
            (State::Saving, Ok(_)) => {
                self.0 = State::Used;
                return Some(Ok(()));
            }
            (_, Err(e)) => {
                // The next save is another chance.
                self.0 = State::Missing;
                return Some(Err(e));
            }
            (state, Ok(_)) => state,
        };
        None
    }
}
