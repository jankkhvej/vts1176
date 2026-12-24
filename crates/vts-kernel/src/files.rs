//! Files on the SD card while the main loop runs: gives `vts_files` its time
//! and keeps the order of the accesses to the hardware.
//!
//! With `vts.run=sd-write-test` a file is saved over and over, with a look at it
//! and its backup every few seconds. The power may be cut or the card pulled
//! out at any time: the next look must find the file whole.

use alloc::vec::Vec;
use core::fmt::Write;

use vts_core::strings::Locale;
use vts_files::{Done, Error, Job, Outcome};

use crate::sd::{Card, Emmc};
use crate::text::Line;
use crate::{cpu, timer};

/// Who asked for a job.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Who {
    Session,
    Setup,
    /// The seed file (`vts_session::seed_file`).
    Seed,
    Test,
}

pub(crate) struct Files {
    files: vts_files::Files<Emmc, Who>,
    /// The next job of the session, the setup menu or for the seed file, and what has come of the last
    /// one.
    job: Option<(Who, Job)>,
    outcome: Option<(Who, Outcome)>,
    /// From one to the other.
    asked: bool,
    test: Option<Test>,
}

impl Files {
    pub(crate) fn new(card: Card, test: bool) -> Self {
        Files {
            files: vts_files::Files::new(card),
            job: None,
            outcome: None,
            asked: false,
            test: test.then(Test::new),
        }
    }

    /// Whether the last outcome was fetched, so that `start` can come.
    pub(crate) fn is_free(&self) -> bool {
        !self.asked
    }

    pub(crate) fn start(&mut self, who: Who, job: Job) {
        self.asked = true;
        self.job = Some((who, job));
    }

    /// What has come of the job, once.
    pub(crate) fn take_outcome(&mut self) -> Option<(Who, Outcome)> {
        let outcome = self.outcome.take()?;
        self.asked = false;
        Some(outcome)
    }

    /// Whether `poll` has something to do.
    pub(crate) fn busy(&self) -> bool {
        self.files.busy()
            || self.job.is_some()
            || self.test.as_ref().is_some_and(|t| t.is_due(timer::now()))
    }

    /// Go on with the job until this time. A step is a poll of the card's driver, at
    /// most the copying of one block, so it ends soon after.
    pub(crate) fn poll(&mut self, end: u64) {
        cpu::dmb();
        // The file may be a key.
        let _quiet = vts_crypto::quiet();
        while self.busy() {
            let start = timer::now();
            if start >= end {
                break;
            }
            if !self.files.busy() {
                // The test goes last.
                let next = match (self.job.take(), &mut self.test) {
                    (Some(job), _) => Some(job),
                    (None, Some(test)) => Some((Who::Test, test.next_job(start))),
                    (None, None) => None,
                };
                if let Some((who, job)) = next {
                    let _ = self.files.start(who, job);
                }
            }
            let ended = self.files.poll(start);
            let now = timer::now();
            if let Some(test) = &mut self.test {
                test.longest_step = test.longest_step.max((now - start) as u32);
            }
            match (ended, &mut self.test) {
                (Some((Who::Test, outcome)), Some(test)) => {
                    test.done(outcome, now, self.files.repeated());
                }
                (Some(ended), _) => self.outcome = Some(ended),
                (None, _) => {}
            }
        }
        cpu::dmb();
    }

    /// What the test has to say, for the serial log.
    pub(crate) fn event_line(&mut self) -> Option<Line> {
        self.test.as_mut()?.line.take()
    }
}

const FILE: &str = "vts-write-test.txt";
const BACKUP: &str = "vts-write-test.txt.bak";
/// From one look at the files to the next.
const LOOK_US: u64 = 5_000_000;
/// After an error.
const REST_US: u64 = 1_000_000;

/// What the file has after this many saves: lines with the number, of
/// different lengths in all, from 1 byte to 9 KB.
fn content(number: u32) -> Vec<u8> {
    let len = number.wrapping_mul(1237) as usize % 9000 + 1;
    let line = alloc::format!("save {number}\n");
    line.bytes().cycle().take(len.max(line.len())).collect()
}

/// Which save these contents are from. `None` if they are not whole.
fn number(text: &[u8]) -> Option<u32> {
    let line = text.split(|b| *b == b'\n').next()?;
    let line = core::str::from_utf8(line).ok()?;
    let number = line.strip_prefix("save ")?.parse().ok()?;
    (content(number) == text).then_some(number)
}

#[derive(Clone, Copy)]
enum Step {
    ReadFile,
    ReadBackup { file: Option<u32> },
    Save,
}

struct Test {
    step: Step,
    /// Not before this time.
    due: u64,
    /// When the job began, and the last look.
    began: u64,
    looked: u64,
    /// The save that comes next. 0: not known, look first.
    next: u32,
    /// What the backup must have, if that is known.
    backup: Option<u32>,
    /// Since the last look.
    saves: u32,
    busy_us: u64,
    longest_us: u64,
    longest_step: u32,
    line: Option<Line>,
}

impl Test {
    fn new() -> Self {
        Test {
            step: Step::ReadFile,
            due: 0,
            began: 0,
            looked: 0,
            next: 0,
            backup: None,
            saves: 0,
            busy_us: 0,
            longest_us: 0,
            longest_step: 0,
            line: None,
        }
    }

    /// It waits until its last line is on its way.
    fn is_due(&self, now: u64) -> bool {
        self.line.is_none() && now >= self.due
    }

    fn next_job(&mut self, now: u64) -> Job {
        self.began = now;
        match self.step {
            Step::ReadFile => Job::Read { path: FILE.into() },
            Step::ReadBackup { .. } => Job::Read {
                path: BACKUP.into(),
            },
            Step::Save => Job::Save {
                path: FILE.into(),
                bytes: content(self.next).into(),
                keep_old: true,
            },
        }
    }

    fn done(&mut self, outcome: Result<Done, Error>, now: u64, repeated: u32) {
        let mut line = Line::new();
        let bytes = match outcome {
            Ok(Done::Read(bytes)) => bytes.to_vec(),
            Ok(Done::Saved) => return self.saved(now),
            // The first time there are no files.
            Err(Error::Fat(vts_fat::Error::NotFound)) if !matches!(self.step, Step::Save) => {
                Vec::new()
            }
            Err(e) => {
                let _ = write!(
                    line,
                    "sd-write-test: error after {} ms: {} ({e:?})\r\n",
                    (now - self.began) / 1000,
                    e.text(Locale::EnUs.strings()),
                );
                *self = Test {
                    due: now + REST_US,
                    line: Some(line),
                    ..Test::new()
                };
                return;
            }
        };
        let found = number(&bytes);
        // A backup that was only just made is still empty.
        let may_be_empty = matches!(self.step, Step::ReadBackup { .. }) || self.next == 0;
        if found.is_none() && !(bytes.is_empty() && may_be_empty) {
            let _ = write!(line, "sd-write-test: FAILED, a file is not whole\r\n");
            self.line = Some(line);
            self.due = u64::MAX;
            return;
        }
        let Step::ReadBackup { file } = self.step else {
            self.step = Step::ReadBackup { file: found };
            return;
        };
        let _ = if self.next == 0 {
            write!(
                line,
                "sd-write-test: found the file of save {file:?}, the backup of save {found:?}, both whole\r\n"
            )
        } else {
            let right = file == Some(self.next - 1) && found == self.backup;
            write!(
                line,
                "sd-write-test: at save {}, {} saves, {} ms each, longest {} ms, longest step {} us, {repeated} repeated, file and backup {}\r\n",
                self.next - 1,
                self.saves,
                self.busy_us / 1000 / u64::from(self.saves).max(1),
                self.longest_us / 1000,
                self.longest_step,
                if right { "right" } else { "WRONG" },
            )
        };
        *self = Test {
            step: Step::Save,
            looked: now,
            next: file.map_or(1, |n| n + 1),
            backup: found,
            line: Some(line),
            ..Test::new()
        };
    }

    fn saved(&mut self, now: u64) {
        let took = now - self.began;
        self.saves += 1;
        self.busy_us += took;
        self.longest_us = self.longest_us.max(took);
        self.backup = self.next.checked_sub(1).filter(|n| *n > 0);
        self.next += 1;
        if now - self.looked >= LOOK_US {
            self.step = Step::ReadFile;
        }
    }
}
