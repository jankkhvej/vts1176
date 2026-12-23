//! Files on the SD card for the main loop, which must not wait.
//!
//! [`Files::start`] takes a [`Job`], to read a file or to save one, and each
//! [`Files::poll`] does a little of it: one poll of the card's driver (`vts_sd`)
//! and what `vts_fat` does with one block. So a job goes on from frame to
//! frame, with the same writes in the same order as if the caller had waited,
//! which is what keeps files whole when the power goes.
//!
//! The job is a future that is polled by hand; nothing wakes it, and there is
//! no runtime. There is one job at a time, and its outcome comes back with the
//! mark of whoever asked for it.
//!
//! Each job looks for the volume anew and starts the card if it has to. So a
//! card may be taken out, changed on a computer and put back between two jobs.
//! If it is taken out during one, that job ends with an error.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::future::poll_fn;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use vts_core::strings::Strings;
use vts_fat::{Blocks, BlocksMut, Volume};
use vts_sd::{BLOCK, Regs, Sd, Status};

/// The largest file that a job reads or saves. It is in memory as a whole.
pub const MAX_BYTES: usize = 64 << 10;

/// What to do. Paths are from the root on, like `keys/id_ed25519`.
#[derive(Debug, PartialEq, Eq)]
pub enum Job {
    Read {
        path: String,
    },
    /// See `vts_fat::Volume::save`.
    Save {
        path: String,
        bytes: Vec<u8>,
        keep_old: bool,
    },
}

/// What has come of a job.
#[derive(Debug, PartialEq, Eq)]
pub enum Done {
    Read(Vec<u8>),
    /// The file is on the card.
    Saved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Larger than [`MAX_BYTES`].
    TooLarge,
    Fat(vts_fat::Error<vts_sd::Error>),
}

impl From<vts_fat::Error<vts_sd::Error>> for Error {
    fn from(e: vts_fat::Error<vts_sd::Error>) -> Self {
        Error::Fat(e)
    }
}

impl Error {
    pub const NO_CARD: Error = Error::Fat(vts_fat::Error::Disk(vts_sd::Error::NoCard));
    pub const NO_FILE: Error = Error::Fat(vts_fat::Error::NotFound);

    /// For the user.
    pub fn text(self, strings: &Strings) -> &'static str {
        use vts_fat::Error::*;
        match self {
            Error::TooLarge => strings.file_too_large,
            Error::Fat(Disk(vts_sd::Error::NoCard)) => strings.card_missing,
            Error::Fat(NoVolume | Unsupported) => strings.card_no_volume,
            Error::Fat(Full) => strings.card_full,
            Error::Fat(Protected) => strings.card_read_only,
            Error::Fat(Damaged) => strings.card_damaged,
            Error::Fat(NotFound) => strings.file_missing,
            // The last two are not for the user to put right.
            Error::Fat(Disk(_) | NotWritten | WrongKind | BadName) => strings.card_failed,
        }
    }
}

pub type Outcome = Result<Done, Error>;

type Running = Pin<Box<dyn Future<Output = Outcome>>>;

/// `T` says who asked for a job.
pub struct Files<R, T> {
    disk: Disk<R>,
    job: Option<(T, Running)>,
}

impl<R: Regs + 'static, T> Files<R, T> {
    /// The card may be ready, missing or not started yet.
    pub fn new(card: Sd<R>) -> Self {
        Files {
            disk: Disk(Rc::new(RefCell::new(Shared { card, now: 0 }))),
            job: None,
        }
    }

    /// Whether a job is under way: poll.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Begin with a job. If there is one already, this one comes back.
    pub fn start(&mut self, who: T, job: Job) -> Result<(), Job> {
        if self.busy() {
            return Err(job);
        }
        self.job = Some((who, Box::pin(run(self.disk.clone(), job))));
        Ok(())
    }

    /// Go on with the job. The outcome is said once. `now` is in microseconds.
    pub fn poll(&mut self, now: u64) -> Option<(T, Outcome)> {
        let (_, job) = self.job.as_mut()?;
        self.disk.0.borrow_mut().now = now;
        match job.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Pending => None,
            Poll::Ready(outcome) => self.job.take().map(|(who, _)| (who, outcome)),
        }
    }

    /// Reads and writes that the driver had to repeat since the card was started.
    pub fn repeated(&self) -> u32 {
        self.disk.0.borrow().card.repeated
    }
}

async fn run<R: Regs>(disk: Disk<R>, job: Job) -> Outcome {
    if matches!(&job, Job::Save { bytes, .. } if bytes.len() > MAX_BYTES) {
        return Err(Error::TooLarge);
    }
    let mut volume = mount(disk).await?;
    match job {
        Job::Read { path } => {
            let mut file = volume.open(&path).await?;
            let len = usize::try_from(file.size()).unwrap_or(usize::MAX);
            if len > MAX_BYTES {
                return Err(Error::TooLarge);
            }
            let mut bytes = alloc::vec![0; len];
            volume.read(&mut file, &mut bytes).await?;
            Ok(Done::Read(bytes))
        }
        Job::Save {
            path,
            bytes,
            keep_old,
        } => {
            volume.save(&path, &bytes, keep_old).await?;
            Ok(Done::Saved)
        }
    }
}

/// Find the volume. A card that was taken out and put back does not
/// answer until it is started again, which only the first read shows.
async fn mount<R: Regs>(disk: Disk<R>) -> Result<Volume<Disk<R>>, vts_fat::Error<vts_sd::Error>> {
    if disk.is_started() {
        match Volume::mount(disk.clone()).await {
            Err(vts_fat::Error::Disk(_)) if !disk.is_started() => {}
            mounted => return mounted,
        }
    }
    disk.start().await?;
    Volume::mount(disk).await
}

struct Shared<R> {
    card: Sd<R>,
    /// The time of this poll.
    now: u64,
}

/// The card as a disk for `vts_fat`. Borrowed only within a poll.
struct Disk<R>(Rc<RefCell<Shared<R>>>);

impl<R> Clone for Disk<R> {
    fn clone(&self) -> Self {
        Disk(self.0.clone())
    }
}

impl<R: Regs> Disk<R> {
    fn is_started(&self) -> bool {
        self.0.borrow().card.info().is_some()
    }

    async fn start(&self) -> Result<(), vts_sd::Error> {
        {
            let Shared { card, now } = &mut *self.0.borrow_mut();
            card.start(*now);
        }
        self.finish(&mut []).await
    }

    /// Until the driver is done, one of its polls each time.
    async fn finish(&self, buf: &mut [u8]) -> Result<(), vts_sd::Error> {
        poll_fn(|_| {
            let Shared { card, now } = &mut *self.0.borrow_mut();
            match card.poll(*now, buf) {
                // Every state of the driver has a deadline, so this ends.
                Status::Busy => Poll::Pending,
                Status::Ready => Poll::Ready(Ok(())),
                Status::Failed(e) => Poll::Ready(Err(e)),
                Status::Off => Poll::Ready(Err(vts_sd::Error::NotReady)),
            }
        })
        .await
    }
}

impl<R: Regs> Blocks for Disk<R> {
    type Error = vts_sd::Error;

    fn count(&self) -> u32 {
        self.0.borrow().card.info().map_or(0, |i| i.blocks)
    }

    async fn read(&mut self, first: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
        {
            let Shared { card, now } = &mut *self.0.borrow_mut();
            card.read(first, buf.len(), *now)?;
        }
        self.finish(buf).await
    }
}

impl<R: Regs> BlocksMut for Disk<R> {
    async fn write(&mut self, block: u32, data: &[u8; BLOCK]) -> Result<(), Self::Error> {
        {
            let Shared { card, now } = &mut *self.0.borrow_mut();
            card.write(block, *now)?;
        }
        self.finish(&mut data.clone()).await
    }
}
