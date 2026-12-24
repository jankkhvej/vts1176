//! SHA-256 and SHA-512, in one go or in pieces.

use crate::{SHALLOW, ffi, quiet, wipe, wipe_stack};

macro_rules! hash {
    ($name:ident, $oneshot:ident, $doc:literal, $word:ty, $block:literal, $out:literal,
     $init:ident, $update:ident, $digest:ident) => {
        #[doc = $doc]
        /// Its state is wiped when dropped: it may have hashed secrets.
        pub struct $name {
            state: [$word; 8],
            buf: [u8; $block],
            total_len: u64,
        }

        impl $name {
            /// The hash of nothing so far.
            pub fn new() -> Self {
                let mut state = [0; 8];
                // SAFETY: writes eight words.
                unsafe { ffi::$init(state.as_mut_ptr()) };
                $name {
                    state,
                    buf: [0; $block],
                    total_len: 0,
                }
            }

            /// HACL*'s view of the state; valid while `self` is borrowed.
            fn view(&mut self) -> ffi::HashState<$word> {
                ffi::HashState {
                    block_state: self.state.as_mut_ptr(),
                    buf: self.buf.as_mut_ptr(),
                    total_len: self.total_len,
                }
            }

            /// Add data.
            pub fn update(&mut self, data: &[u8]) {
                let _quiet = quiet();
                for part in data.chunks(1 << 30) {
                    let mut view = self.view();
                    let len = part.len() as u32;
                    // SAFETY: the view points to `self`'s state and block;
                    // `part` is `len` bytes apart from them.
                    let error = unsafe { ffi::$update(&raw mut view, part.as_ptr(), len) };
                    // Only after 2^61 bytes.
                    assert!(error == 0, "too much data for the hash");
                    self.total_len = view.total_len;
                }
            }

            /// The hash of everything so far; more data can follow.
            pub fn digest(&mut self) -> [u8; $out] {
                let _quiet = quiet();
                let mut out = [0; $out];
                let mut view = self.view();
                // SAFETY: as in `update`; `out` has the hash's size.
                unsafe { ffi::$digest(&mut view, out.as_mut_ptr()) };
                wipe_stack::<SHALLOW>();
                out
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                for word in &mut self.state {
                    // SAFETY: a valid, exclusive reference.
                    unsafe { core::ptr::write_volatile(word, 0) };
                }
                wipe(&mut self.buf);
            }
        }

        /// The hash of `data` in one go.
        pub fn $oneshot(data: &[u8]) -> [u8; $out] {
            let mut hash = $name::new();
            hash.update(data);
            hash.digest()
        }
    };
}

hash!(
    Sha256,
    sha256,
    "SHA-256 of data that arrives in pieces.",
    u32,
    64,
    32,
    Hacl_Hash_SHA2_sha256_init,
    Hacl_Hash_SHA2_update_256,
    Hacl_Hash_SHA2_digest_256
);
hash!(
    Sha512,
    sha512,
    "SHA-512 of data that arrives in pieces.",
    u64,
    128,
    64,
    Hacl_Hash_SHA2_sha512_init,
    Hacl_Hash_SHA2_update_512,
    Hacl_Hash_SHA2_digest_512
);
