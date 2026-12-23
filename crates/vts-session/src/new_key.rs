//! Making an SSH key on the terminal: passphrase, random numbers, file. The
//! secret key never leaves the terminal and its SD card.
//!
//! A key that is on the card already is never replaced; its public part is
//! shown instead. [`NewKey`] does one small thing per call and does not wait.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;

use vts_core::strings::Strings;
use vts_crypto::bcrypt::{Bcrypt, MAX_SALT};
use vts_crypto::random::Random;
use vts_crypto::{Secret, SigningKey, equal, scrubbed};
use vts_files::{Contents, Done, Error, Job, Outcome};

use crate::key_file::{self, FILE, KeyFile, Lock, PUBLIC_FILE, ROUNDS};
use crate::{BCRYPT_STEPS, Password, key_problem};

/// At the end of the public key, where people look to see whose it is.
const COMMENT: &str = "vts1176";

enum State {
    /// Is there a key on the card? Then its job is under way.
    Look,
    Looking,
    Passphrase(Password),
    /// The same again, because nobody sees what they type.
    Again(Password, Password),
    /// There is none: really?
    Without,
    /// Bcrypt is to start, or at work.
    Start(Password),
    Working(Box<Bcrypt<64>>, [u8; MAX_SALT]),
    /// Make the key, without a passphrase.
    Make,
    /// The files of this key are to be saved, first the secret one.
    Save(Arc<SigningKey>, Contents),
    Saving(Arc<SigningKey>),
    SavePublic(Arc<SigningKey>),
    SavingPublic(Arc<SigningKey>),
}

pub(crate) struct NewKey {
    strings: &'static Strings,
    state: State,
}

/// What a call has led to.
#[derive(Default)]
pub(crate) struct Said {
    /// For the screen, with its line ends.
    pub text: String,
    /// For the serial log.
    pub log: &'static str,
    /// It is over.
    pub over: bool,
    /// The new key, once it is on the card.
    pub key: Option<Arc<SigningKey>>,
    /// More to do: at once, or after a slow calculation in the next frame.
    pub again: bool,
    pub slow: bool,
}

impl Said {
    fn text(text: impl Into<String>) -> Self {
        Said {
            text: text.into(),
            ..Said::default()
        }
    }

    fn over(text: String) -> Self {
        Said {
            over: true,
            ..Said::text(text)
        }
    }
}

impl NewKey {
    pub fn new(strings: &'static Strings) -> Self {
        NewKey {
            strings,
            state: State::Look,
        }
    }

    /// A key press.
    pub fn typed(&mut self, bytes: &[u8]) -> Said {
        let s = self.strings;
        let cancel = matches!(bytes, b"\x03" | b"\x04" | b"\x1b");
        match &mut self.state {
            // Too late: a job has to end by itself.
            State::Save(..) | State::Saving(_) | State::SavePublic(_) | State::SavingPublic(_) => {
                return Said::default();
            }
            _ if cancel => return Said::over(format!("\r\n{}\r\n", s.cancelled)),
            State::Without => {
                return match core::str::from_utf8(bytes) {
                    Ok("y" | "Y" | "н" | "Н") => {
                        self.state = State::Make;
                        Said::text(format!("Y\r\n{}\r\n", s.key_making))
                    }
                    Ok("n" | "N" | "т" | "Т") => {
                        self.state = State::Passphrase(Password::new());
                        Said::text(format!("N\r\n{} ", s.key_new_passphrase))
                    }
                    _ => Said::default(),
                };
            }
            State::Passphrase(password) | State::Again(_, password) => {
                if bytes != b"\r" {
                    password.edit(bytes);
                    return Said::default();
                }
            }
            _ => return Said::default(),
        }
        // Enter.
        let (state, text) = match core::mem::replace(&mut self.state, State::Look) {
            State::Passphrase(first) if first.0.is_empty() => {
                (State::Without, format!("{} ", s.key_no_passphrase))
            }
            State::Passphrase(first) => (
                State::Again(first, Password::new()),
                format!("{} ", s.key_passphrase_again),
            ),
            State::Again(first, second) if equal(&first.0, &second.0) => {
                (State::Start(second), format!("{}\r\n", s.key_making))
            }
            _ => (
                State::Passphrase(Password::new()),
                format!("{}\r\n{} ", s.key_passphrases_differ, s.key_new_passphrase),
            ),
        };
        self.state = state;
        Said::text(format!("\r\n{text}"))
    }

    /// Do a part of the work. Without random numbers now, later.
    pub fn step(&mut self, random: &mut Random) -> Said {
        let made = match &mut self.state {
            State::Start(passphrase) => {
                let mut salt = [0; MAX_SALT];
                if random.fill(&mut salt).is_err() {
                    return Said::default();
                }
                let mut work = Box::new(Bcrypt::idle());
                work.start(&passphrase.0, &salt, ROUNDS)
                    .expect("a passphrase and a salt");
                self.state = State::Working(work, salt);
                return Said {
                    again: true,
                    ..Said::default()
                };
            }
            State::Working(work, salt) => {
                for _ in 1..BCRYPT_STEPS {
                    work.step();
                }
                let slow = Said {
                    slow: true,
                    ..Said::default()
                };
                // Once the work is done, further steps only return the keys.
                let Some(keys) = work.step() else {
                    return slow;
                };
                make(random, Some(Lock { keys, salt }))
            }
            State::Make => make(random, None),
            _ => return Said::default(),
        };
        let Some((key, file)) = made else {
            return Said::default();
        };
        self.state = State::Save(key, file);
        Said {
            slow: true,
            ..Said::default()
        }
    }

    pub fn take_job(&mut self) -> Option<Job> {
        let (state, job) = match core::mem::replace(&mut self.state, State::Look) {
            State::Look => (State::Looking, Job::Read { path: FILE.into() }),
            // If the card was changed since the look, the key on it stays
            // there as the old file.
            State::Save(key, bytes) => (
                State::Saving(key),
                Job::Save {
                    path: FILE.into(),
                    bytes,
                    keep_old: true,
                },
            ),
            State::SavePublic(key) => {
                let line = key_file::public_line(key.public(), COMMENT) + "\n";
                let job = Job::Save {
                    path: PUBLIC_FILE.into(),
                    bytes: Contents::copy(line.as_bytes()),
                    keep_old: false,
                };
                (State::SavingPublic(key), job)
            }
            other => {
                self.state = other;
                return None;
            }
        };
        self.state = state;
        Some(job)
    }

    pub fn job_done(&mut self, outcome: Outcome) -> Said {
        let s = self.strings;
        match core::mem::replace(&mut self.state, State::Look) {
            State::Looking => {
                let public = match outcome {
                    Err(Error::NO_FILE) => {
                        self.state = State::Passphrase(Password::new());
                        return Said::text(format!("{} ", s.key_new_passphrase));
                    }
                    Err(e) => return Said::over(format!("{FILE}: {}\r\n", e.text(s))),
                    Ok(Done::Saved) => return Said::over(String::new()),
                    Ok(Done::Read(bytes)) => match key_file::read(&bytes) {
                        Ok(KeyFile::Open(key)) => *key.public(),
                        Ok(KeyFile::Locked(locked)) => *locked.public(),
                        Err(problem) => {
                            return Said::over(format!("{FILE}: {}\r\n", key_problem(s, problem)));
                        }
                    },
                };
                Said::over(format!("{}\r\n{}\r\n", s.key_exists, line_of(&public)))
            }
            State::Saving(key) => match outcome {
                Ok(_) => {
                    self.state = State::SavePublic(key);
                    Said {
                        log: "key saved\n",
                        ..Said::default()
                    }
                }
                Err(e) => Said {
                    log: "key not saved\n",
                    ..Said::over(format!("{} {}\r\n", s.key_not_saved, e.text(s)))
                },
            },
            State::SavingPublic(key) => {
                let trouble = match outcome {
                    Ok(_) => String::new(),
                    Err(e) => format!("{PUBLIC_FILE}: {}\r\n", e.text(s)),
                };
                let line = line_of(key.public());
                Said {
                    key: Some(key),
                    ..Said::over(format!("{trouble}{}\r\n{line}\r\n", s.key_saved))
                }
            }
            other => {
                self.state = other;
                Said::default()
            }
        }
    }
}

fn line_of(public: &[u8; 32]) -> String {
    key_file::public_line(public, COMMENT)
}

/// A new key and its file. `None` without random numbers.
fn make(random: &mut Random, lock: Option<Lock>) -> Option<(Arc<SigningKey>, Contents)> {
    scrubbed(|| {
        let mut seed = Secret::<32>::zero();
        let mut check = [0; 4];
        random.fill(seed.expose_mut()).ok()?;
        random.fill(&mut check).ok()?;
        let file = key_file::write(seed.expose(), COMMENT, u32::from_be_bytes(check), lock);
        Some((Arc::new(SigningKey::from_seed(seed.expose())), file))
    })
}
