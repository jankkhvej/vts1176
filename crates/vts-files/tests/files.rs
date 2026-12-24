//! Jobs on a simulated card (from the tests of `vts-sd`) with a volume (from
//! the tests of `vts-fat`).

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "a test may stop at any mistake"
)]

#[path = "../../vts-fat/tests/common/mod.rs"]
mod common;
#[path = "../../vts-sd/tests/sim/mod.rs"]
mod sim;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use common::{CLUSTER, CLUSTERS, Disk, END, Volume, content, disk};
use sim::{Card, Fault, Kind};
use vts_core::strings::Locale;
use vts_fat::{BLOCK, Blocks, BlocksMut};
use vts_files::{Contents, Done, Error, Files, Job, MAX_BYTES};
use vts_sd::{Regs, Sd};

const NAME: &str = "terminal.toml";
const BAK: &str = "terminal.toml.bak";
const NO_CARD: Error = Error::Fat(vts_fat::Error::Disk(vts_sd::Error::NoCard));

/// Looks at memory that is given back: is there still something of a secret file in it?
struct Watch;

const SECRET: [u8; 8] = *b"SeCrEt!?";

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static LEFT: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: all of it is the system's allocator, which is only asked and looked at.
unsafe impl GlobalAlloc for Watch {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Zeros, so that nothing old is found later.
        // SAFETY: the caller's contract is the same.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        if WATCHING.get() {
            // SAFETY: the block is still ours, and was all zeros at first.
            let block = unsafe { std::slice::from_raw_parts(at, layout.size()) };
            if block.windows(8).any(|w| w == SECRET) {
                LEFT.set(LEFT.get() + 1);
            }
        }
        // SAFETY: the caller's contract; the block came from there.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static WATCH: Watch = Watch;

/// The simulated card keeps what it likes.
fn unwatched<T>(f: impl FnOnce() -> T) -> T {
    let before = WATCHING.replace(false);
    let result = f();
    WATCHING.set(before);
    result
}

/// The slot, which the test can reach while the driver has it.
#[derive(Clone)]
struct Slot(Rc<RefCell<Card>>);

impl Regs for Slot {
    fn read(&mut self, at: usize) -> u32 {
        unwatched(|| (&mut *self.0.borrow_mut()).read(at))
    }

    fn write(&mut self, at: usize, value: u32) {
        unwatched(|| (&mut *self.0.borrow_mut()).write(at, value));
    }

    fn wait_us(&mut self, us: u32) {
        unwatched(|| (&mut *self.0.borrow_mut()).wait_us(us));
    }
}

fn words(block: &[u8; BLOCK]) -> Vec<u32> {
    let words = block.as_chunks::<4>().0.iter();
    words.map(|w| u32::from_le_bytes(*w)).collect()
}

fn block(words: &[u32]) -> [u8; BLOCK] {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    bytes.try_into().unwrap()
}

/// A card with these contents.
fn card(d: &Disk) -> Card {
    let mut card = Card::new(Kind::High, Fault::Nothing);
    card.size = d.count.next_multiple_of(1024);
    card.blank = true;
    card.stored = stored(d);
    card
}

fn stored(d: &Disk) -> HashMap<u32, Vec<u32>> {
    d.blocks.iter().map(|(n, b)| (*n, words(b))).collect()
}

struct Test {
    files: Files<Slot, u32>,
    slot: Slot,
    now: u64,
    /// The mark of the last job.
    who: u32,
}

impl Test {
    /// The driver has not started the card.
    fn new(d: &Disk) -> Self {
        let slot = Slot(Rc::new(RefCell::new(card(d))));
        Test {
            files: Files::new(Sd::new(slot.clone(), 250_000_000)),
            slot,
            now: 1_000,
            who: 0,
        }
    }

    fn start(&mut self, job: Job) -> Result<(), Job> {
        self.files.start(self.who + 1, job)?;
        self.who += 1;
        Ok(())
    }

    fn step(&mut self) -> Option<Result<Done, Error>> {
        self.now += 10;
        let (who, outcome) = self.files.poll(self.now)?;
        assert_eq!(who, self.who);
        Some(outcome)
    }

    fn run(&mut self, job: Job) -> Result<Done, Error> {
        self.start(job).unwrap();
        for _ in 0..3_000_000 {
            if let Some(outcome) = self.step() {
                assert!(!self.files.busy());
                assert_eq!(self.step(), None);
                return outcome;
            }
        }
        panic!("no end");
    }

    /// What is on the card now.
    fn disk(&self) -> Disk {
        let card = self.slot.0.borrow();
        let mut d = disk();
        d.blocks = card.stored.iter().map(|(n, w)| (*n, block(w))).collect();
        d
    }

    fn pull_out(&self) {
        self.slot.0.borrow_mut().pull_out();
    }

    fn put_in(&self, d: &Disk) {
        self.slot.0.borrow_mut().put_in(Kind::High, stored(d));
    }

    fn written(&self) -> Vec<(u32, Vec<u32>)> {
        self.slot.0.borrow().written.clone()
    }
}

fn save(bytes: &[u8]) -> Job {
    Job::Save {
        path: NAME.into(),
        bytes: Contents::copy(bytes),
        keep_old: true,
    }
}

fn read(path: &str) -> Job {
    Job::Read { path: path.into() }
}

fn on_disk(d: &Disk, path: &str) -> Option<Vec<u8>> {
    let mut v = Volume::mount(d.clone()).unwrap();
    let mut file = match v.open(path) {
        Err(vts_fat::Error::NotFound) => return None,
        opened => opened.unwrap(),
    };
    let mut bytes = vec![0; file.size() as usize];
    assert_eq!(v.read(&mut file, &mut bytes).unwrap(), bytes.len());
    Some(bytes)
}

/// Writes at once, without a card in between.
struct Direct(Disk, Vec<(u32, Vec<u32>)>);

impl Blocks for Direct {
    type Error = &'static str;

    fn count(&self) -> u32 {
        self.0.count
    }

    async fn read(&mut self, first: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
        self.0.read(first, buf).await
    }
}

impl BlocksMut for Direct {
    async fn write(&mut self, block: u32, data: &[u8; BLOCK]) -> Result<(), Self::Error> {
        self.0.blocks.insert(block, *data);
        self.1.push((block, words(data)));
        Ok(())
    }
}

#[test]
fn saves_and_reads() {
    let mut t = Test::new(&disk());
    assert_eq!(
        t.run(read("config.txt")),
        Ok(Done::Read(Contents::copy(b"# config.txt\r\nkernel=on\r\n")))
    );
    for len in [3000, 0, 1, 5 * CLUSTER, MAX_BYTES] {
        assert_eq!(t.run(save(&content(len))), Ok(Done::Saved));
        assert_eq!(t.run(read(NAME)), Ok(Done::Read(content(len).into())));
    }
    assert_eq!(
        t.run(read(BAK)),
        Ok(Done::Read(content(5 * CLUSTER).into()))
    );
    assert_eq!(on_disk(&t.disk(), NAME), Some(content(MAX_BYTES)));
    assert_eq!(t.files.repeated(), 0);
}

#[test]
fn the_power_may_go_at_every_write() {
    let mut t = Test::new(&disk());
    let (old, new) = (content(3000), content(5000));
    t.run(save(&old)).unwrap();
    let before = t.disk();
    t.slot.0.borrow_mut().written.clear();
    t.run(save(&new)).unwrap();
    let written = t.written();

    // The same writes as without the waiting, for which `vts-fat` has more tests.
    let mut direct = Volume::mount(Direct(before.clone(), vec![])).unwrap();
    direct.save(NAME, &new, true).unwrap();
    assert!(written == direct.disk().1);
    assert!(written.len() > 10);

    let mut now = before;
    let mut switched = 0;
    for i in 0..=written.len() {
        let file = on_disk(&now, NAME).unwrap();
        assert!(file == old || file == new, "after write {i}");
        switched += usize::from(file == new);
        // The next start of the terminal can save again.
        let mut again = Test::new(&now);
        assert_eq!(again.run(save(&new)), Ok(Done::Saved));
        assert_eq!(on_disk(&again.disk(), NAME).unwrap(), new);
        if let Some((n, words)) = written.get(i) {
            now.blocks.insert(*n, block(words));
        }
    }
    assert!(switched > 1 && switched < written.len());
}

#[test]
fn each_poll_does_little() {
    // At most one block to or from the card, and at most two commands.
    let mut t = Test::new(&disk());
    t.start(save(&content(9000))).unwrap();
    let mut polls = 0;
    loop {
        let before = {
            let card = t.slot.0.borrow();
            (card.log.len(), card.written.len())
        };
        let over = t.step();
        let card = t.slot.0.borrow();
        assert!(card.log.len() - before.0 <= 1);
        assert!(card.written.len() - before.1 <= 1);
        polls += 1;
        if over.is_some() {
            break;
        }
    }
    assert!(polls > 200, "{polls}");
}

#[test]
fn one_job_at_a_time() {
    let mut t = Test::new(&disk());
    assert!(!t.files.busy());
    assert_eq!(t.step(), None);
    t.start(save(b"one")).unwrap();
    assert!(t.files.busy());
    t.step();
    assert_eq!(t.start(save(b"two")), Err(save(b"two")));
    while t.step().is_none() {}
    assert_eq!(on_disk(&t.disk(), NAME).unwrap(), b"one");
}

#[test]
fn no_card_and_then_one() {
    let mut t = Test::new(&disk());
    t.pull_out();
    for _ in 0..2 {
        assert_eq!(t.run(save(b"x")), Err(NO_CARD));
        assert_eq!(t.run(read(NAME)), Err(NO_CARD));
    }
    t.put_in(&disk());
    assert_eq!(t.run(save(b"x")), Ok(Done::Saved));
}

#[test]
fn a_card_changed_between_two_jobs() {
    let mut t = Test::new(&disk());
    t.run(save(b"on the first card")).unwrap();
    // Another card. It does not answer until it is started.
    let mut other = disk();
    other.chain(&[10], b"another config.txt, 25 by");
    t.pull_out();
    t.put_in(&other);
    assert_eq!(
        t.run(read("config.txt")),
        Ok(Done::Read(Contents::copy(b"another config.txt, 25 by")))
    );
    assert_eq!(t.run(read(NAME)), Err(Error::Fat(vts_fat::Error::NotFound)));
    // Taken out and put back while nobody looks, then saved to.
    t.pull_out();
    t.put_in(&other);
    assert_eq!(t.run(save(b"on the second card")), Ok(Done::Saved));
    assert_eq!(on_disk(&t.disk(), NAME).unwrap(), b"on the second card");
}

#[test]
fn pulled_out_at_every_moment() {
    let mut start = Test::new(&disk());
    let (old, new) = (content(2000), content(2500));
    start.run(save(&old)).unwrap();
    let before = start.disk();
    let mut ended = false;
    let mut errors = 0;
    for moment in (0..).step_by(5) {
        let mut t = Test::new(&before);
        t.run(read(NAME)).unwrap();
        t.start(save(&new)).unwrap();
        let mut outcome = None;
        for _ in 0..moment {
            outcome = outcome.or(t.step());
        }
        if outcome.is_some() {
            assert_eq!(outcome, Some(Ok(Done::Saved)));
            ended = true;
            break;
        }
        t.pull_out();
        if moment % 2 == 1 {
            // Back at once: the card has forgotten that it was started.
            t.put_in(&t.disk());
        }
        let polls = (0..3_000_000).find(|_| {
            outcome = t.step();
            outcome.is_some()
        });
        assert!(polls.is_some(), "no end at {moment}");
        let d = t.disk();
        let file = on_disk(&d, NAME).unwrap();
        match outcome {
            // Only the last answer was on its way.
            Some(Ok(_)) => assert!(file == new, "at {moment}"),
            _ => {
                assert!(file == old || file == new, "at {moment}");
                errors += 1;
            }
        }
        // Back in the slot, it goes on.
        t.put_in(&d);
        assert_eq!(t.run(save(&new)), Ok(Done::Saved), "at {moment}");
        assert_eq!(on_disk(&t.disk(), NAME).unwrap(), new);
    }
    assert!(ended && errors > 50, "{errors} errors");
}

#[test]
fn errors_of_the_card() {
    // Repeated by the driver, and nobody notices.
    let mut t = Test::new(&disk());
    t.slot.0.borrow_mut().fault = Fault::BadWrites(1);
    assert_eq!(t.run(save(b"x")), Ok(Done::Saved));
    assert_eq!(t.files.repeated(), 1);
    // Always.
    t.slot.0.borrow_mut().fault = Fault::BadWrites(u32::MAX);
    let bad = Error::Fat(vts_fat::Error::Disk(vts_sd::Error::Checksum));
    assert_eq!(t.run(save(b"y")), Err(bad));
    t.slot.0.borrow_mut().fault = Fault::Nothing;
    assert_eq!(t.run(read(NAME)), Ok(Done::Read(Contents::copy(b"x"))));
}

#[test]
fn a_full_card_stays_as_it_is() {
    let mut d = disk();
    for c in 2..CLUSTERS + 2 {
        let fat = common::START + common::RESERVED + c / 128;
        let at = c as usize % 128 * 4;
        if d.blocks.get(&fat).is_none_or(|b| b[at..at + 4] == [0; 4]) {
            d.link(c, END);
        }
    }
    let mut t = Test::new(&d);
    assert_eq!(t.run(save(b"x")), Err(Error::Fat(vts_fat::Error::Full)));
    assert!(t.written().is_empty());
}

#[test]
fn too_large() {
    let mut d = disk();
    let clusters: Vec<u32> = (1000..1000 + (MAX_BYTES / CLUSTER) as u32 + 1).collect();
    d.chain(&clusters, &content(MAX_BYTES + 1));
    d.chain(
        &[2],
        &common::short(b"LARGE   BIN", 0x20, 1000, MAX_BYTES as u32 + 1),
    );
    let mut t = Test::new(&d);
    assert_eq!(t.run(read("large.bin")), Err(Error::TooLarge));
    assert_eq!(t.run(save(&content(MAX_BYTES + 1))), Err(Error::TooLarge));
    assert!(t.written().is_empty());
}

#[test]
fn nothing_of_a_file_is_left_in_memory() {
    // Two whole blocks and a part of one.
    let text = SECRET.repeat(150);
    let mut other = text.clone();
    other.extend_from_slice(&SECRET);
    let new = |text: &[u8]| Job::Save {
        path: "key".into(),
        bytes: Contents::copy(text),
        keep_old: false,
    };
    let mut t = Test::new(&disk());
    WATCHING.set(true);
    // The watch works.
    drop(text.clone());
    assert_eq!(LEFT.take(), 1);
    t.run(new(&text)).unwrap();
    assert_eq!(LEFT.take(), 0, "after saving");
    let written = unwatched(|| t.written().len());
    t.run(new(&text)).unwrap();
    assert_eq!(LEFT.take(), 0, "after comparing");
    t.run(new(&other)).unwrap();
    assert_eq!(LEFT.take(), 0, "after saving over it");
    let read = t.run(Job::Read { path: "key".into() }).unwrap();
    assert!(read == Done::Read(Contents::copy(&other)));
    drop(read);
    assert_eq!(LEFT.take(), 0, "after reading");
    // Given up at any moment, by the card or by the caller.
    let mut u = Test::new(&disk());
    let mut errors = 0;
    for moment in 0.. {
        for card_fails in [false, true] {
            unwatched(|| u = Test::new(&disk()));
            u.start(new(&text)).unwrap();
            for _ in 0..moment {
                u.step();
            }
            if u.files.busy() && card_fails {
                unwatched(|| u.pull_out());
                while u.step().is_none() {}
                errors += usize::from(unwatched(|| !u.written().is_empty()));
            }
            u.files = unwatched(|| Test::new(&disk())).files;
            assert_eq!(LEFT.take(), 0, "at {moment}, {card_fails}");
        }
        if unwatched(|| u.written().len()) == written {
            break;
        }
    }
    assert!(errors > 10, "{errors}");
    WATCHING.set(false);
}

#[test]
fn errors_have_a_text() {
    use vts_fat::Error::*;
    let en = Locale::EnUs.strings();
    for (error, text) in [
        (NO_CARD, en.card_missing),
        (Error::TooLarge, en.file_too_large),
        (Error::Fat(Full), en.card_full),
        (Error::Fat(NoVolume), en.card_no_volume),
        (Error::Fat(Protected), en.card_read_only),
        (Error::Fat(Damaged), en.card_damaged),
        (Error::Fat(NotFound), en.file_missing),
        (Error::Fat(Disk(vts_sd::Error::Timeout)), en.card_failed),
        (Error::Fat(NotWritten), en.card_failed),
    ] {
        assert_eq!(error.text(en), text);
    }
}
