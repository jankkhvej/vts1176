//! Is anything of a secret key left in memory that was given back?

mod watch;

use vts_crypto::bcrypt::Bcrypt;
use vts_session::key_file::{self, KeyFile, Lock, ROUNDS};
use watch::{SECRETS, left_by};

#[test]
fn nothing_of_a_key_is_left_in_memory() {
    let seed: [u8; 32] = std::array::from_fn(|i| (i * 7 + 131) as u8);
    let open = key_file::write(&seed, "me", 1, None).to_vec();

    // The seed as it is and in the text of an open file, where the line with
    // it differs from that of another key.
    let other = key_file::write(&[1; 32], "me", 1, None).to_vec();
    let last = (0..open.len()).rfind(|&i| open[i] != other[i]).unwrap();
    // The very last difference is in the public key after the seed, about
    // 44 characters long; the seed's own text is before it.
    let text = open[last - 80..last - 72].try_into().unwrap();
    let keys = [
        seed[..8].try_into().unwrap(),
        seed[20..28].try_into().unwrap(),
        text,
    ];
    SECRETS.set(keys);
    assert_eq!(left_by(|| drop(open.clone())).1, 1, "the test works");
    assert_eq!(left_by(|| drop(seed.to_vec())).1, 1, "the test works");

    assert_eq!(left_by(|| key_file::write(&seed, "me", 1, None)).1, 0);
    assert_eq!(left_by(|| drop(key_file::read(&open))).1, 0);
    // Read as far as different places.
    for at in 0..open.len() {
        let mut bad = open.clone();
        bad[at] = if bad[at] == b'A' { b'B' } else { b'A' };
        assert_eq!(left_by(|| drop(key_file::read(&bad))).1, 0, "{at}");
    }

    let salt = [3; 16];
    let mut work = Box::new(Bcrypt::idle());
    work.start(b"passphrase", &salt, ROUNDS).unwrap();
    while work.step().is_none() {}
    let keys = work.step().unwrap();
    let lock = Lock { keys, salt: &salt };
    let (locked, left) = left_by(|| key_file::write(&seed, "me", 1, Some(lock)));
    assert_eq!(left, 0);
    let Ok(KeyFile::Locked(locked)) = key_file::read(&locked) else {
        panic!("not locked")
    };
    let (key, left) = left_by(|| locked.open(keys));
    assert!(key.is_ok());
    assert_eq!(left, 0);
}
