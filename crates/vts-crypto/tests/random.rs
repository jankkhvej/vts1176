//! The random generator, with hardware that works and hardware that does not.

#![expect(
    clippy::disallowed_methods,
    reason = "a seed makes the test repeatable"
)]

use vts_crypto::random::{Fault, NotReady, Random};

/// Stands in for hardware that works: splitmix64, upper half.
fn good(mut state: u64) -> impl FnMut() -> Option<u32> {
    move || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Some(((z ^ (z >> 31)) >> 32) as u32)
    }
}

/// Poll once a millisecond until there is a result.
fn run(random: &mut Random, mut hardware: impl FnMut() -> Option<u32>) -> Result<(), Fault> {
    for ms in 0..10_000 {
        if let Some(result) = random.poll(ms * 1000, &mut hardware) {
            return result;
        }
    }
    panic!("no result in 10 s");
}

fn bytes(random: &mut Random) -> [u8; 32] {
    let mut out = [0; 32];
    random.fill(&mut out).expect("ready");
    out
}

/// The first 32 bytes after a start with these sources.
fn first(hardware: u64, seed: Option<[u8; 32]>, keys: &[u64]) -> [u8; 32] {
    let mut random = Random::new();
    if let Some(seed) = seed {
        random.seed_file(&seed);
    }
    for &time in keys {
        random.key_event(time);
    }
    assert_eq!(run(&mut random, good(hardware)), Ok(()));
    bytes(&mut random)
}

fn refused(hardware: impl FnMut() -> Option<u32>, fault: Fault) {
    let mut random = Random::new();
    random.seed_file(&[7; 32]);
    random.key_event(1234);
    assert_eq!(run(&mut random, hardware), Err(fault));
    let mut out = [0x55; 8];
    assert_eq!(random.fill(&mut out), Err(NotReady));
    assert_eq!(out, [0x55; 8]);
    // It stays that way, also with good numbers later.
    random.refresh();
    assert_eq!(random.poll(0, good(1)), None);
    assert_eq!(random.fill(&mut out), Err(NotReady));
}

#[test]
fn every_source_changes_the_output() {
    let base = first(1, Some([1; 32]), &[1000, 2000]);
    assert_eq!(base, first(1, Some([1; 32]), &[1000, 2000]));
    let others = [
        first(2, Some([1; 32]), &[1000, 2000]),
        first(1, Some([2; 32]), &[1000, 2000]),
        first(1, None, &[1000, 2000]),
        first(1, Some([1; 32]), &[1000, 2001]),
        first(1, Some([1; 32]), &[1000]),
        first(1, Some([1; 32]), &[]),
    ];
    for (i, other) in others.iter().enumerate() {
        assert_ne!(*other, base, "{i}");
        assert!(!others[..i].contains(other), "{i}");
    }
}

#[test]
fn output_never_repeats_and_is_not_the_hardware() {
    let mut random = Random::new();
    assert_eq!(run(&mut random, good(1)), Ok(()));
    let mut seen = Vec::new();
    for _ in 0..100 {
        let out = bytes(&mut random);
        assert!(!seen.contains(&out));
        seen.push(out);
    }
    let mut hardware = good(1);
    for _ in 0..256 {
        let word = hardware().unwrap().to_le_bytes();
        assert!(!seen.iter().flat_map(|s| s.windows(4)).any(|w| w == word));
    }
}

/// Against values computed apart from this crate, with Python's hashlib and a
/// ChaCha20 written from RFC 8439.
#[test]
fn output_as_documented() {
    let mut random = Random::new();
    random.seed_file(&[7; 32]);
    random.key_event(1000);
    random.key_event(2000);
    assert_eq!(run(&mut random, good(1)), Ok(()));
    let mut out = [0; 80];
    random.fill(&mut out).unwrap();
    assert_eq!(hex(&out), KNOWN[0]);
    // The next call goes on with the next key.
    random.fill(&mut out).unwrap();
    assert_eq!(hex(&out), KNOWN[1]);
}

const KNOWN: [&str; 2] = [
    "44a4bdd9efc333312400ddf09a0a7521b7449bfdd47eb7b27841e65a4d86267cce602d37f84c63d2e3574a3c62d04c110c367ce3b850dc1ecbb18f3d072b4e566245ab1489cb065928d1884ecaeedcac",
    "3bca9feb0dc79e90df453d5d20b5c5b4fe3a752868690a28d6f1e421755b08300cda323c6aaa628cfa6b8d2e87b6c27797186ae591e3a3894234944c35ea5ace1ea8c9bcd5d8ab313a49ab3bed58b08c",
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn nothing_before_the_check_or_while_refreshing() {
    let mut random = Random::new();
    let mut out = [0; 8];
    assert_eq!(random.fill(&mut out), Err(NotReady));
    let mut hardware = good(1);
    // 256 words, at most 32 per call.
    for i in 0..7 {
        assert_eq!(random.poll(i, &mut hardware), None);
        assert_eq!(random.fill(&mut out), Err(NotReady));
    }
    assert_eq!(random.poll(7, &mut hardware), Some(Ok(())));
    assert_eq!(random.fill(&mut out), Ok(()));
    // Once ready it leaves the hardware alone.
    assert_eq!(random.poll(8, || panic!("not asked for")), None);
    random.refresh();
    assert_eq!(random.fill(&mut out), Err(NotReady));
    assert_eq!(run(&mut random, hardware), Ok(()));
    assert_eq!(random.fill(&mut out), Ok(()));
}

#[test]
fn a_refresh_uses_all_sources_and_the_old_key() {
    let start = |hardware| {
        let mut random = Random::new();
        assert_eq!(run(&mut random, good(hardware)), Ok(()));
        random
    };
    let again = |mut random: Random, hardware, key| {
        if let Some(time) = key {
            random.key_event(time);
        }
        random.refresh();
        assert_eq!(run(&mut random, good(hardware)), Ok(()));
        bytes(&mut random)
    };
    let base = again(start(1), 2, None);
    assert_ne!(again(start(3), 2, None), base);
    assert_ne!(again(start(1), 4, None), base);
    assert_ne!(again(start(1), 2, Some(5)), base);
}

#[test]
fn silent_hardware_is_refused() {
    refused(|| None, Fault::Silent);
    // Also when it stops in the middle of a block.
    let mut hardware = good(1);
    let mut left = 100;
    refused(
        move || {
            left -= i32::from(left > 0);
            (left > 0).then(&mut hardware).flatten()
        },
        Fault::Silent,
    );
}

#[test]
fn slow_hardware_is_not_silent() {
    let mut random = Random::new();
    let mut hardware = good(1);
    // One word every 1.9 s.
    for i in 0..255 {
        let mut one = Some(hardware().unwrap());
        assert_eq!(random.poll(i * 1_900_000, || one.take()), None);
        assert_eq!(random.poll(i * 1_900_000 + 1_800_000, || None), None);
    }
    assert_eq!(random.poll(255 * 1_900_000, hardware), Some(Ok(())));
}

#[test]
fn constant_hardware_is_refused() {
    for word in [0, u32::MAX, 0xdead_beef] {
        refused(move || Some(word), Fault::Repeats);
    }
}

#[test]
fn repeating_hardware_is_refused() {
    // The longest period that shows in one block, and shorter ones.
    for period in [2, 16, 100, 254] {
        let mut hardware = good(9);
        let words: Vec<u32> = (0..period).map(|_| hardware().unwrap()).collect();
        let mut words = words.into_iter().cycle();
        refused(move || words.next(), Fault::Repeats);
    }
}

/// Every block is good by itself, but the hardware starts over after 256 or 300 words.
#[test]
fn hardware_that_starts_over_is_refused() {
    for period in [256, 300] {
        let mut next = good(1);
        let words: Vec<_> = (0..period).filter_map(|_| next()).collect();
        let mut again = words.iter().copied().cycle();
        let mut random = Random::new();
        assert_eq!(run(&mut random, || again.next()), Ok(()));
        assert!(!random.has_failed());
        random.refresh();
        assert_eq!(run(&mut random, || again.next()), Err(Fault::Repeats));
        assert!(random.has_failed());
    }
}

#[test]
fn one_pair_of_equal_words_is_chance() {
    let mut random = Random::new();
    let mut hardware = good(1);
    let mut words: Vec<u32> = (0..256).map(|_| hardware().unwrap()).collect();
    words[200] = words[3];
    let mut words = words.into_iter();
    assert_eq!(run(&mut random, || words.next()), Ok(()));
}

#[test]
fn stuck_bits_are_refused() {
    for bit in [0, 13, 31] {
        let mut low = good(1);
        refused(move || low().map(|w| w & !(1 << bit)), Fault::Stuck);
        let mut high = good(1);
        refused(move || high().map(|w| w | 1 << bit), Fault::Stuck);
    }
    // A counter: its upper bits do not change.
    let mut n = 0;
    refused(
        move || {
            n += 1;
            Some(n)
        },
        Fault::Stuck,
    );
}

#[test]
fn good_hardware_passes() {
    for seed in 0..2000 {
        assert_eq!(
            run(&mut Random::new(), good(seed * 0x1_0000)),
            Ok(()),
            "{seed}"
        );
    }
}

#[test]
fn secrets_are_in_use_as_long_as_a_guard_lives() {
    // Other tests run at the same time and use guards too, so only "yes" can
    // be checked here; the kernel's fault test checks both.
    let guard = vts_crypto::quiet();
    assert!(vts_crypto::secrets_in_use());
    drop(guard);
}

#[test]
fn a_generator_for_one_connection() {
    use vts_crypto::random::Generator;
    let mut a = Generator::from_seed(&[7; 32]);
    let mut b = Generator::from_seed(&[7; 32]);
    let (mut x, mut y, mut z) = ([0; 40], [0; 40], [0; 40]);
    a.fill(&mut x);
    b.fill(&mut y);
    assert_eq!(x, y);
    a.fill(&mut z);
    assert_ne!(x, z);
    // Not ready: no generator either.
    assert!(Random::new().generator().is_err());
}

#[test]
fn scrubbed_returns_the_result_and_ends_the_quiet() {
    let sum = vts_crypto::scrubbed(|| {
        assert!(vts_crypto::secrets_in_use());
        1 + 2
    });
    assert_eq!(sum, 3);
}
