//! bcrypt_pbkdf: the examples of OpenBSD's own test
//! (regress/lib/libutil/bcrypt_pbkdf), the table of pi, and what is left
//! behind. The comparison with OpenBSD's code is in vts-crypto-check.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

use vts_crypto::bcrypt::{Bcrypt, Unsuitable};
use vts_crypto::blowfish_pi::PI;

fn derive<const N: usize>(passphrase: &[u8], salt: &[u8], rounds: u32) -> String {
    let mut work = Box::new(Bcrypt::<N>::idle());
    work.start(passphrase, salt, rounds).unwrap();
    let mut steps = 1;
    let mut percent = 0;
    while work.step().is_none() {
        assert!((percent..100).contains(&work.percent()));
        percent = work.percent();
        steps += 1;
    }
    assert_eq!(work.percent(), 100);
    // 130 steps for each round of each block.
    assert_eq!(steps, 130 * rounds as usize * N.div_ceil(32));
    let keys = work.step().unwrap().expose();
    keys.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn examples_of_openbsd() {
    assert_eq!(
        derive::<32>(b"password", b"salt", 4),
        "5bbf0cc293587f1c3635555c27796598d47e579071bf427e9d8fbe842aba34d9"
    );
    assert_eq!(
        derive::<16>(b"password", b"\0", 4),
        "c12b566235eee04c212598970a579a67"
    );
    assert_eq!(
        derive::<16>(b"\0", b"salt", 4),
        "6051be18c2f4f82cbf0efee5471b4bb9"
    );
    assert_eq!(
        derive::<16>(b"pass\0wor", b"sa\0l", 4),
        "c2bffd9db38f6569efef4372f4de83c0"
    );
    assert_eq!(
        derive::<64>(b"password", b"salt", 8),
        "e1367ec5151a33faac4cc1c144cd23fa15d5548493ecc99b9b5d9c0d3b27bec7\
         6227ea66088b849b20ab7aa478010246e74bba51723fefa9f9474d6508845e8d"
    );
    assert_eq!(
        derive::<16>(b"password", b"salt", 42),
        "833cf0dcf56db65608e8f0dc0ce882bd"
    );
}

#[test]
fn progress_is_told_after_each_round() {
    let mut work = Box::new(Bcrypt::<64>::idle());
    work.start(b"password", b"salt", 2).unwrap();
    let mut told = Vec::new();
    while work.step().is_none() {
        told.push(work.percent());
    }
    told.dedup();
    assert_eq!(told, [0, 25, 50, 75]);
}

#[test]
fn unsuitable_input_is_refused() {
    let mut work = Box::new(Bcrypt::<64>::idle());
    assert!(work.step().is_none(), "nothing was started");
    for (passphrase, salt, rounds) in [
        (&b""[..], &b"salt"[..], 1),
        (b"p", b"", 1),
        (b"p", &[1; 17], 1),
        (b"p", b"salt", 0),
    ] {
        assert_eq!(work.start(passphrase, salt, rounds), Err(Unsuitable));
    }
    assert!(work.step().is_none(), "nothing was started");
}

/// The bytes of `work` that are not zero.
fn left<const N: usize>(work: &Bcrypt<N>) -> usize {
    let len = size_of_val(work);
    let start = std::ptr::from_ref(work).cast::<u8>();
    // SAFETY: inside the value; without padding, as all of it is words.
    (0..len)
        .filter(|&i| unsafe { start.add(i).read_volatile() } != 0)
        .count()
}

#[test]
fn only_the_keys_are_left_and_can_be_cleared() {
    let mut work = Box::new(Bcrypt::<64>::idle());
    work.start(b"password", b"salt", 2).unwrap();
    while work.step().is_none() {}
    // The keys, the salt and a few counters.
    let after = left(&work);
    assert!((50..100).contains(&after), "{after}");

    // Stopped in the middle, or when done.
    for steps in [0, 1, 2, 131, 400, 519, 520] {
        work.start(b"password", b"salt", 2).unwrap();
        for _ in 0..steps {
            work.step();
        }
        work.clear();
        assert!(left(&work) < 16, "after {steps}: {}", left(&work));
        assert!(work.step().is_none());
    }
}

/// Fixed-point numbers: the part before the point, then words after it.
type Fixed = Vec<u32>;

fn divide(n: &mut Fixed, by: u32) {
    let mut rest = 0;
    for word in n {
        let value = rest << 32 | u64::from(*word);
        *word = (value / u64::from(by)) as u32;
        rest = value % u64::from(by);
    }
}

/// `a` + `b` or `a` - `b`.
fn add(a: &mut Fixed, b: &Fixed, minus: bool) {
    let mut carry = i64::from(minus);
    for (a, b) in a.iter_mut().zip(b).rev() {
        let b = if minus { !*b } else { *b };
        let sum = i64::from(*a) + i64::from(b) + carry;
        *a = sum.cast_unsigned() as u32;
        carry = sum >> 32;
    }
}

/// `times` * arctan(1 / `x`).
fn arctan(times: u32, x: u32, words: usize) -> Fixed {
    let mut power = vec![0; words];
    power[0] = times;
    divide(&mut power, x);
    let mut sum = power.clone();
    let mut n = 1;
    while power.iter().any(|&w| w != 0) {
        divide(&mut power, x * x);
        n += 2;
        let mut term = power.clone();
        divide(&mut term, n);
        add(&mut sum, &term, n % 4 == 3);
    }
    sum
}

#[test]
fn the_table_is_pi() {
    // Machin: pi = 16 arctan(1/5) - 4 arctan(1/239). Two more words for the
    // rounding.
    let words = 1 + PI.len() + 2;
    let mut pi = arctan(16, 5, words);
    add(&mut pi, &arctan(4, 239, words), true);
    assert_eq!(pi[0], 3);
    assert_eq!(pi[1..=PI.len()], PI);
}
