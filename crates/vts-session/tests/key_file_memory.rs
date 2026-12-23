//! Is anything of a secret key left in memory that was given back? In a file
//! of its own, because it watches all of the test's memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};

use vts_crypto::bcrypt::Bcrypt;
use vts_session::key_file::{self, KeyFile, Lock, ROUNDS};

struct Watch;

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static LEFT: Cell<usize> = const { Cell::new(0) };
    /// What to look for.
    static SECRETS: RefCell<[[u8; 8]; 3]> = const { RefCell::new([[0xa5; 8]; 3]) };
}

// SAFETY: all of it is the system's allocator, which is only asked and looked at.
unsafe impl GlobalAlloc for Watch {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Zeros, so that nothing old is found later.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        if WATCHING.get() {
            // SAFETY: the block is still ours, and was all zeros at first.
            let block = unsafe { std::slice::from_raw_parts(at, layout.size()) };
            SECRETS.with_borrow(|secrets| {
                if block.windows(8).any(|w| secrets.iter().any(|s| w == s)) {
                    LEFT.set(LEFT.get() + 1);
                }
            });
        }
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static WATCH: Watch = Watch;

/// How many blocks with secrets were given back.
fn left_by<T>(f: impl FnOnce() -> T) -> (T, usize) {
    LEFT.set(0);
    WATCHING.set(true);
    let result = f();
    WATCHING.set(false);
    (result, LEFT.get())
}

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
