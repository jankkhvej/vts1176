//! The driver against a simulated controller with a simulated card, whose
//! faults are set by each test.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

mod sim;

use sim::{Card, Fault, Kind, SIZE, content};
use vts_sd::regs::divider;
use vts_sd::{BLOCK, Error, Info, Sd, Status};

const BASE_HZ: u32 = 250_000_000;

/// Poll until it is over, 10 us apart; the result and the time it took.
fn run(sd: &mut Sd<&mut Card>, now: &mut u64, buf: &mut [u8]) -> Status {
    for _ in 0..1_000_000 {
        *now += 10;
        match sd.poll(*now, buf) {
            Status::Busy => {}
            over => return over,
        }
    }
    panic!("no end");
}

fn start(card: &mut Card) -> (Sd<&mut Card>, u64, Status) {
    let mut now = 5_000_000;
    let mut sd = Sd::new(card, BASE_HZ);
    sd.start(now);
    let status = run(&mut sd, &mut now, &mut []);
    (sd, now, status)
}

fn check(buf: &[u8], first: u32) {
    for (i, w) in buf.as_chunks::<4>().0.iter().enumerate() {
        let i = i as u32;
        assert_eq!(u32::from_le_bytes(*w), content(first + i / 128, i % 128));
    }
}

#[test]
fn starts_and_reads_all_kinds_of_cards() {
    for kind in [Kind::Old, Kind::Standard, Kind::High] {
        let mut card = Card::new(kind, Fault::Nothing);
        let (mut sd, mut now, status) = start(&mut card);
        assert_eq!(status, Status::Ready, "{kind:?}");
        let info = Info {
            blocks: SIZE,
            high_capacity: kind == Kind::High,
            name: *b"SIM42",
            clock_hz: 25_000_000,
        };
        assert_eq!(sd.info(), Some(info));
        for (first, blocks) in [(0, 1), (7, 3), (SIZE - 1, 1), (0, SIZE as usize)] {
            let mut buf = vec![0; blocks * BLOCK];
            sd.read(first, buf.len(), now).unwrap();
            assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Ready);
            check(&buf, first);
        }
        assert_eq!(sd.repeated, 0);
        let commands = &card.log[..4];
        assert_eq!(commands, [0, 8, 55, 41]);
    }
}

/// Blocks of a card without CCS have addresses in bytes, so what is above 4 GB cannot be
/// reached: the address would be that of another block.
#[test]
fn refuses_a_standard_card_that_is_too_large() {
    for (kind, size, fine) in [
        (Kind::Standard, 1 << 23, true),
        (Kind::Standard, (1 << 23) + 1024, false),
        (Kind::High, (1 << 23) + 1024, true),
    ] {
        let mut card = Card::new(kind, Fault::Nothing);
        card.size = size;
        let (_, _, status) = start(&mut card);
        let want = match fine {
            true => Status::Ready,
            false => Status::Failed(Error::Unsupported),
        };
        assert_eq!(status, want, "{kind:?} with {size} blocks");
    }
}

#[test]
fn refuses_blocks_that_are_not_there() {
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (mut sd, now, _) = start(&mut card);
    for (first, len) in [
        (0, 0),
        (0, 100),
        (SIZE, BLOCK),
        (SIZE - 1, 2 * BLOCK),
        (u32::MAX, BLOCK),
        (0, 0x1_0000 * BLOCK),
    ] {
        assert_eq!(sd.read(first, len, now), Err(Error::Range));
    }
    sd.read(0, BLOCK, now).unwrap();
    assert_eq!(sd.read(0, BLOCK, now), Err(Error::NotReady));
}

#[test]
fn start_errors() {
    for (kind, fault, error) in [
        (Kind::None, Fault::Nothing, Error::NoCard),
        (Kind::High, Fault::NotReady, Error::Timeout),
        (Kind::High, Fault::WrongEcho, Error::Unsupported),
        (Kind::High, Fault::StuckReset, Error::Controller),
        (Kind::High, Fault::NoClock, Error::Controller),
        (Kind::High, Fault::Inhibited, Error::Controller),
        (Kind::High, Fault::Locked, Error::Locked),
        (Kind::High, Fault::NoAnswer(55), Error::Timeout),
        (Kind::High, Fault::NoAnswer(7), Error::Timeout),
        (Kind::Old, Fault::NoAnswer(55), Error::NoCard),
        (Kind::High, Fault::BadAnswer(8), Error::Checksum),
        (Kind::High, Fault::BadAnswer(9), Error::Checksum),
    ] {
        let mut card = Card::new(kind, fault);
        let (mut sd, now, status) = start(&mut card);
        assert_eq!(status, Status::Failed(error), "{kind:?} {fault:?}");
        assert!(now < 7_000_000, "{fault:?} took {now}");
        assert_eq!(sd.poll(now, &mut []), Status::Off);
        assert_eq!(sd.info(), None);
        assert_eq!(sd.read(0, BLOCK, now), Err(Error::NotReady));
    }
}

#[test]
fn failed_reads_are_repeated() {
    for fault in [Fault::BadChecksums(2), Fault::Silence(2)] {
        let mut card = Card::new(Kind::High, fault);
        let (mut sd, mut now, _) = start(&mut card);
        let mut buf = [0; 3 * BLOCK];
        sd.read(5, buf.len(), now).unwrap();
        assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Ready, "{fault:?}");
        check(&buf, 5);
        assert_eq!(sd.repeated, 2);
    }
}

#[test]
fn a_read_that_never_works_leaves_the_card_usable() {
    for (fault, error) in [
        (Fault::BadChecksums(3), Error::Checksum),
        (Fault::Silence(3), Error::Timeout),
    ] {
        let mut card = Card::new(Kind::Standard, fault);
        let (mut sd, mut now, _) = start(&mut card);
        let mut buf = [0; 2 * BLOCK];
        sd.read(5, buf.len(), now).unwrap();
        assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Failed(error));
        assert_eq!(sd.poll(now, &mut buf), Status::Ready);
        // The fault is over now.
        sd.read(9, buf.len(), now).unwrap();
        assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Ready);
        check(&buf, 9);
    }
}

#[test]
fn an_error_from_the_card_is_passed_on() {
    let mut card = Card::new(Kind::High, Fault::Refused(1 << 21));
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    let status = run(&mut sd, &mut now, &mut buf);
    assert_eq!(status, Status::Failed(Error::Card(1 << 21 | 4 << 9)));
}

#[test]
fn a_transfer_that_ends_early_is_no_success() {
    let mut card = Card::new(Kind::High, Fault::EarlyEnd);
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; 2 * BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    let status = run(&mut sd, &mut now, &mut buf);
    assert_eq!(status, Status::Failed(Error::Controller));
}

#[test]
fn a_card_that_does_not_stop_is_given_up() {
    let mut card = Card::new(Kind::High, Fault::NoStop);
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; 2 * BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    let status = run(&mut sd, &mut now, &mut buf);
    assert_eq!(status, Status::Failed(Error::Checksum));
    assert_eq!(sd.poll(now, &mut buf), Status::Off);
}

#[test]
fn a_transfer_without_an_end_is_given_up() {
    let mut card = Card::new(Kind::High, Fault::NoEnd);
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    let status = run(&mut sd, &mut now, &mut buf);
    assert_eq!(status, Status::Failed(Error::Timeout));
}

#[test]
fn a_card_that_is_pulled_out_is_noticed_and_can_come_back() {
    let mut card = Card::new(Kind::High, Fault::PulledOut);
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; 4 * BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    assert_eq!(
        run(&mut sd, &mut now, &mut buf),
        Status::Failed(Error::NoCard)
    );
    assert_eq!(sd.poll(now, &mut buf), Status::Off);
    sd.start(now);
    assert_eq!(
        run(&mut sd, &mut now, &mut []),
        Status::Failed(Error::NoCard)
    );
    // Back in the slot.
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (_, _, status) = start(&mut card);
    assert_eq!(status, Status::Ready);
}

#[test]
fn a_buffer_that_is_too_small_is_an_error() {
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (mut sd, mut now, _) = start(&mut card);
    sd.read(0, 2 * BLOCK, now).unwrap();
    let status = run(&mut sd, &mut now, &mut [0; BLOCK]);
    assert_eq!(status, Status::Failed(Error::Range));
}

fn write(sd: &mut Sd<&mut Card>, now: &mut u64, block: u32, value: u8) -> Status {
    let mut data = [value; BLOCK];
    data[0] = !value;
    sd.write(block, *now).unwrap();
    run(sd, now, &mut data)
}

/// Whether the block has what `write` wrote there.
fn has(sd: &mut Sd<&mut Card>, now: &mut u64, block: u32, value: u8) -> bool {
    let mut data = [0; BLOCK];
    sd.read(block, BLOCK, *now).unwrap();
    assert_eq!(run(sd, now, &mut data), Status::Ready);
    data[0] == !value && data[1..].iter().all(|b| *b == value)
}

#[test]
fn writes_and_reads_back() {
    for kind in [Kind::Old, Kind::Standard, Kind::High] {
        let mut card = Card::new(kind, Fault::Nothing);
        let (mut sd, mut now, _) = start(&mut card);
        for (block, value) in [(0, 1), (7, 2), (SIZE - 1, 3), (7, 4)] {
            assert_eq!(write(&mut sd, &mut now, block, value), Status::Ready);
            assert!(has(&mut sd, &mut now, block, value), "{kind:?} {block}");
        }
        // The neighbours are as before.
        let mut buf = [0; 2 * BLOCK];
        sd.read(5, buf.len(), now).unwrap();
        run(&mut sd, &mut now, &mut buf);
        check(&buf, 5);
        assert_eq!(sd.repeated, 0);
        // Every write is followed by a question whether the block is stored.
        assert!(card.log.windows(2).all(|w| w[0] != 24 || w[1] == 13));
    }
}

#[test]
fn refuses_to_write_outside_the_card() {
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (mut sd, now, _) = start(&mut card);
    for block in [SIZE, u32::MAX] {
        assert_eq!(sd.write(block, now), Err(Error::Range));
    }
    sd.write(0, now).unwrap();
    assert_eq!(sd.write(0, now), Err(Error::NotReady));
    let mut card = Card::new(Kind::None, Fault::Nothing);
    let (mut sd, now, _) = start(&mut card);
    assert_eq!(sd.write(0, now), Err(Error::NotReady));
}

#[test]
fn failed_writes_are_repeated() {
    for fault in [Fault::BadWrites(2), Fault::SilentWrites(2)] {
        let mut card = Card::new(Kind::High, fault);
        let (mut sd, mut now, _) = start(&mut card);
        assert_eq!(write(&mut sd, &mut now, 9, 5), Status::Ready, "{fault:?}");
        assert_eq!(sd.repeated, 2);
        assert!(has(&mut sd, &mut now, 9, 5));
    }
}

#[test]
fn a_write_that_never_works_leaves_the_card_usable() {
    const WRITE_PROTECTED: u32 = 1 << 26;
    for (fault, error) in [
        (Fault::BadWrites(3), Error::Checksum),
        (Fault::SilentWrites(3), Error::Timeout),
        (Fault::NoRoom, Error::Timeout),
        (
            Fault::NotStored(WRITE_PROTECTED),
            Error::Card(WRITE_PROTECTED | 4 << 9),
        ),
    ] {
        let mut card = Card::new(Kind::High, fault);
        let (mut sd, mut now, _) = start(&mut card);
        let before = now;
        let status = write(&mut sd, &mut now, 9, 5);
        assert_eq!(status, Status::Failed(error), "{fault:?}");
        assert!(now - before < 5_000_000, "{fault:?} took {}", now - before);
        assert_eq!(sd.poll(now, &mut []), Status::Ready);
        let mut buf = [0; BLOCK];
        sd.read(9, BLOCK, now).unwrap();
        assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Ready);
        check(&buf, 9);
    }
}

#[test]
fn waits_for_a_slow_card_but_not_forever() {
    let mut card = Card::new(Kind::High, Fault::SlowStore(1000));
    let (mut sd, mut now, _) = start(&mut card);
    assert_eq!(write(&mut sd, &mut now, 9, 5), Status::Ready);
    assert_eq!(sd.repeated, 0);
    assert!(has(&mut sd, &mut now, 9, 5));

    let mut card = Card::new(Kind::High, Fault::SlowStore(u32::MAX));
    let (mut sd, mut now, _) = start(&mut card);
    let before = now;
    sd.write(9, now).unwrap();
    // It does not answer CMD12 meanwhile, and stays busy: given up.
    let status = run(&mut sd, &mut now, &mut [5; BLOCK]);
    assert_eq!(status, Status::Failed(Error::Timeout));
    assert_eq!(sd.poll(now, &mut []), Status::Off);
    assert!(now - before < 5_000_000);
}

#[test]
fn a_card_that_is_pulled_out_while_writing_is_noticed() {
    let mut card = Card::new(Kind::High, Fault::PulledOutWriting);
    let (mut sd, mut now, _) = start(&mut card);
    let status = write(&mut sd, &mut now, 9, 5);
    assert_eq!(status, Status::Failed(Error::NoCard));
    assert_eq!(sd.poll(now, &mut []), Status::Off);
}

#[test]
fn a_block_to_write_that_is_too_short_is_an_error() {
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (mut sd, mut now, _) = start(&mut card);
    sd.write(9, now).unwrap();
    let status = run(&mut sd, &mut now, &mut [0; BLOCK - 1]);
    assert_eq!(status, Status::Failed(Error::Range));
}

#[test]
fn dividers() {
    // Datasheet: bits 15:8 are the low, 7:6 the high part of half the ratio.
    assert_eq!(divider(250_000_000, 25_000_000), (5 << 8, 25_000_000));
    assert_eq!(divider(250_000_000, 400_000), (0x39 << 8 | 1 << 6, 399_361));
    assert_eq!(divider(50_000_000, 25_000_000), (1 << 8, 25_000_000));
    assert_eq!(divider(20_000_000, 25_000_000), (0, 20_000_000));
    for base in [
        50_000_000,
        99_999_999,
        100_000_000,
        200_000_000,
        250_000_000,
    ] {
        for hz in [400_000, 25_000_000] {
            assert!(divider(base, hz).1 <= hz);
        }
    }
}
