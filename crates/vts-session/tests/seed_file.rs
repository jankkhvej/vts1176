//! When the seed file is read and written, and that it is never replaced.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

use vts_crypto::random::Random;
use vts_files::{Contents, Done, Error, Job};
use vts_session::seed_file::{BYTES, FILE, SeedFile};

/// Ready, with these numbers from the hardware.
fn random(mut word: u32) -> Random {
    let mut random = Random::new();
    while random
        .poll(0, || {
            word = word.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            Some(word ^ word >> 15)
        })
        .is_none()
    {}
    random
}

fn number(random: &mut Random) -> [u8; 32] {
    let mut out = [0; 32];
    random.fill(&mut out).unwrap();
    out
}

fn look() -> Job {
    Job::Read { path: FILE.into() }
}

fn read(bytes: &[u8]) -> Result<Done, Error> {
    Ok(Done::Read(Contents::copy(bytes)))
}

fn saved(job: Option<Job>) -> Vec<u8> {
    match job {
        Some(Job::Save {
            path,
            bytes,
            keep_old: false,
        }) if path == FILE => bytes.to_vec(),
        job => panic!("{job:?}"),
    }
}

#[test]
fn written_once() {
    let (mut r, mut seed) = (random(1), SeedFile::new(false));
    // Nothing happens by itself.
    assert_eq!(seed.take_job(&mut r), None);
    seed.make();
    assert_eq!(seed.take_job(&mut r), Some(look()));
    assert_eq!(seed.take_job(&mut r), None);
    assert_eq!(seed.job_done(Err(Error::NO_FILE), &mut r), None);
    let bytes = saved(seed.take_job(&mut r));
    assert_eq!(bytes.len(), BYTES);
    assert_ne!(bytes, [0; BYTES]);
    // It is not what the generator gives next.
    assert_ne!(number(&mut r)[..], bytes[..]);
    seed.make();
    assert_eq!(seed.take_job(&mut r), None);
    assert_eq!(seed.job_done(Ok(Done::Saved), &mut r), Some(Ok(())));
    seed.make();
    assert_eq!(seed.take_job(&mut r), None);
    // Another terminal makes another one.
    let (mut r, mut seed) = (random(2), SeedFile::new(false));
    seed.make();
    seed.take_job(&mut r);
    seed.job_done(Err(Error::NO_FILE), &mut r);
    assert_ne!(saved(seed.take_job(&mut r)), bytes);
}

#[test]
fn one_that_is_there_is_used_and_stays() {
    let mut seed = SeedFile::new(true);
    seed.make();
    assert_eq!(seed.take_job(&mut random(1)), None);
    // On a card that was put in later.
    let (mut with, mut without) = (random(1), random(1));
    let mut seed = SeedFile::new(false);
    seed.make();
    seed.take_job(&mut with);
    assert_eq!(seed.job_done(read(&[7; BYTES]), &mut with), None);
    seed.make();
    assert_eq!(seed.take_job(&mut with), None);
    let mut same = random(1);
    same.seed_file(&[7; BYTES]);
    let number_with = number(&mut with);
    assert_ne!(number_with, number(&mut without));
    assert_eq!(number_with, number(&mut same));
}

#[test]
fn a_file_of_another_size_is_replaced() {
    for len in [0, BYTES - 1, BYTES + 1] {
        let (mut r, mut seed) = (random(1), SeedFile::new(false));
        seed.make();
        seed.take_job(&mut r);
        assert_eq!(seed.job_done(read(&vec![7; len]), &mut r), None);
        assert_eq!(saved(seed.take_job(&mut r)).len(), BYTES);
    }
}

#[test]
fn errors_and_waiting() {
    let (mut r, mut seed) = (random(1), SeedFile::new(false));
    seed.make();
    seed.take_job(&mut r);
    // It could not be seen whether there is one, so none is written.
    let e = Error::NO_CARD;
    assert_eq!(seed.job_done(Err(e), &mut r), Some(Err(e)));
    assert_eq!(seed.take_job(&mut r), None);
    seed.make();
    assert_eq!(seed.take_job(&mut r), Some(look()));
    seed.job_done(Err(Error::NO_FILE), &mut r);
    // No numbers at the moment.
    r.refresh();
    assert_eq!(seed.take_job(&mut r), None);
    let mut r = random(3);
    saved(seed.take_job(&mut r));
    assert_eq!(seed.job_done(Err(e), &mut r), Some(Err(e)));
    seed.make();
    assert_eq!(seed.take_job(&mut r), Some(look()));
}
