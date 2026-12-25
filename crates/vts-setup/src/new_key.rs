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
use vts_session::key_file::{self, FILE, KeyFile, Lock, PUBLIC_FILE, ROUNDS};
use vts_session::{BCRYPT_STEPS, Password, key_problem};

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
    /// Only the text is left to read.
    Over,
}

pub(crate) struct NewKey {
    strings: &'static Strings,
    state: State,
    /// For the user, with line ends between its parts.
    text: String,
    /// The public key, as the host needs it.
    line: String,
}

impl NewKey {
    pub(crate) fn new(strings: &'static Strings) -> Self {
        NewKey {
            strings,
            state: State::Look,
            text: String::new(),
            line: String::new(),
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn line(&self) -> &str {
        &self.line
    }

    /// What the user can have typed into a session with this key press: 1 for the line itself,
    /// for an editor, 2 for a shell command that adds it to `authorized_keys`. Neither has an
    /// Enter: nobody here knows what runs on the host, so the user looks first.
    ///
    /// The command goes to `sh`, so it does not matter which shell reads it. As
    /// OpenSSH's `ssh-copy-id` does, it ends the last line of the file first if it has no end.
    pub(crate) fn to_type(&self, bytes: &[u8]) -> Option<String> {
        match bytes {
            _ if self.line.is_empty() => None,
            b"1" => Some(self.line.clone()),
            b"2" => Some(format!(
                "sh -c 'umask 077; mkdir -p ~/.ssh; cd ~/.ssh && {{ [ -z \"$(tail -c 1 authorized_keys 2>/dev/null)\" ] || echo; echo \"{}\"; }} >> authorized_keys'",
                self.line
            )),
            _ => None,
        }
    }

    /// Whether the user is to type something behind the text.
    pub(crate) fn asks(&self) -> bool {
        matches!(
            self.state,
            State::Passphrase(_) | State::Again(..) | State::Without
        )
    }

    /// A key press, as the bytes that a host would get. True: the user wants to go back.
    pub(crate) fn typed(&mut self, bytes: &[u8]) -> bool {
        let s = self.strings;
        let cancel = matches!(bytes, b"\x03" | b"\x04" | b"\x1b");
        match &mut self.state {
            // Too late: a job has to end by itself.
            State::Save(..) | State::Saving(_) | State::SavePublic(_) | State::SavingPublic(_) => {
                return false;
            }
            State::Over => return cancel || bytes == b"\r",
            _ if cancel => return true,
            State::Without => {
                match core::str::from_utf8(bytes) {
                    // The keys at their places on the Ukrainian layout, too.
                    Ok("y" | "Y" | "н" | "Н") => self.go(State::Make, s.key_making),
                    Ok("n" | "N" | "т" | "Т") => {
                        self.go(State::Passphrase(Password::new()), s.key_new_passphrase);
                    }
                    _ => {}
                }
                return false;
            }
            State::Passphrase(password) | State::Again(_, password) => {
                if bytes != b"\r" {
                    password.edit(bytes);
                    return false;
                }
            }
            _ => return false,
        }
        // Enter.
        match core::mem::replace(&mut self.state, State::Look) {
            State::Passphrase(first) if first.bytes().is_empty() => {
                self.go(State::Without, s.key_no_passphrase);
            }
            State::Passphrase(first) => {
                self.go(State::Again(first, Password::new()), s.key_passphrase_again);
            }
            State::Again(first, second) if equal(first.bytes(), second.bytes()) => {
                self.go(State::Start(second), s.key_making);
            }
            _ => {
                let text = format!("{}\n{}", s.key_passphrases_differ, s.key_new_passphrase);
                self.go(State::Passphrase(Password::new()), text);
            }
        }
        false
    }

    fn go(&mut self, state: State, text: impl Into<String>) {
        self.state = state;
        self.text = text.into();
    }

    /// Do a part of the work. Without random numbers now, later; if there will be none, this
    /// is the end. True: there is a new text.
    pub(crate) fn work(&mut self, random: &mut Random) -> bool {
        let waits = matches!(
            self.state,
            State::Start(_) | State::Working(..) | State::Make
        );
        if waits && random.has_failed() {
            self.go(State::Over, self.strings.key_no_random);
            return true;
        }
        self.make_key(random);
        false
    }

    fn make_key(&mut self, random: &mut Random) {
        let made = match &mut self.state {
            State::Start(passphrase) => {
                let mut salt = [0; MAX_SALT];
                if random.fill(&mut salt).is_err() {
                    return;
                }
                let mut work = Box::new(Bcrypt::idle());
                #[expect(
                    clippy::expect_used,
                    reason = "the passphrase is not empty and the salt has its size"
                )]
                work.start(passphrase.bytes(), &salt, ROUNDS)
                    .expect("a passphrase and a salt");
                self.state = State::Working(work, salt);
                return;
            }
            State::Working(work, salt) => {
                for _ in 1..BCRYPT_STEPS {
                    work.step();
                }
                // Once the work is done, further steps only return the keys.
                let Some(keys) = work.step() else {
                    return;
                };
                make(random, Some(Lock { keys, salt }))
            }
            State::Make => make(random, None),
            _ => return,
        };
        if let Some((key, file)) = made {
            self.state = State::Save(key, file);
        }
    }

    pub(crate) fn take_job(&mut self) -> Option<Job> {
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
                let line = line_of(key.public()) + "\n";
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

    /// Returns the new key, once it is on the card.
    pub(crate) fn job_done(&mut self, outcome: Outcome) -> Option<Arc<SigningKey>> {
        let s = self.strings;
        match core::mem::replace(&mut self.state, State::Over) {
            State::Looking => {
                let file = match outcome {
                    Err(Error::NO_FILE) => {
                        self.go(State::Passphrase(Password::new()), s.key_new_passphrase);
                        return None;
                    }
                    Err(e) => Err(e.text(s)),
                    Ok(Done::Read(bytes)) => match key_file::read(&bytes) {
                        Ok(KeyFile::Open(key)) => Ok(*key.public()),
                        Ok(KeyFile::Locked(locked)) => Ok(*locked.public()),
                        Err(problem) => Err(key_problem(s, problem)),
                    },
                    Ok(Done::Saved) => return None,
                };
                match file {
                    Ok(public) => {
                        self.text = s.key_exists.into();
                        self.line = line_of(&public);
                    }
                    Err(why) => self.text = format!("{FILE}: {why}"),
                }
            }
            State::Saving(key) => match outcome {
                Ok(_) => self.state = State::SavePublic(key),
                Err(e) => self.text = format!("{} {}", s.key_not_saved, e.text(s)),
            },
            State::SavingPublic(key) => {
                self.text = match outcome {
                    Ok(_) => s.key_saved.into(),
                    Err(e) => format!("{PUBLIC_FILE}: {}\n{}", e.text(s), s.key_saved),
                };
                self.line = line_of(key.public());
                return Some(key);
            }
            other => self.state = other,
        }
        None
    }
}

fn line_of(public: &[u8; 32]) -> String {
    key_file::public_line(public, COMMENT)
}

/// A new key and its file. `None` without random numbers.
fn make(random: &mut Random, lock: Option<Lock<'_>>) -> Option<(Arc<SigningKey>, Contents)> {
    scrubbed(|| {
        let mut seed = Secret::<32>::zero();
        let mut check = [0; 4];
        random.fill(seed.expose_mut()).ok()?;
        random.fill(&mut check).ok()?;
        let file = key_file::write(seed.expose(), COMMENT, u32::from_be_bytes(check), lock);
        Some((Arc::new(SigningKey::from_seed(seed.expose())), file))
    })
}
