//! The C functions of HACL* that are used (third_party/hacl-star/src). The
//! C parameters are not `const`, but inputs are never written to.
//!
//! build.rs reads this file and compares it with the C headers.

/// `Hacl_Streaming_MD_state_32` (with `u32`) and `_64` (with `u64`): where the hash state and the
/// buffer are, and how many bytes went in. Built for each call, never kept.
#[repr(C)]
pub(crate) struct HashState<T> {
    /// Eight words.
    pub block_state: *mut T,
    /// One block: 64 or 128 bytes.
    pub buf: *mut u8,
    pub total_len: u64,
}

unsafe extern "C" {
    pub(crate) fn Hacl_Curve25519_51_secret_to_public(public: *mut u8, secret: *const u8);
    pub(crate) fn Hacl_Curve25519_51_ecdh(
        out: *mut u8,
        secret: *const u8,
        public: *const u8,
    ) -> bool;

    pub(crate) fn Hacl_Ed25519_expand_keys(expanded: *mut u8, seed: *const u8);
    pub(crate) fn Hacl_Ed25519_sign_expanded(
        signature: *mut u8,
        expanded: *const u8,
        len: u32,
        message: *const u8,
    );
    pub(crate) fn Hacl_Ed25519_verify(
        public: *const u8,
        len: u32,
        message: *const u8,
        signature: *const u8,
    ) -> bool;

    pub(crate) fn Hacl_Chacha20_chacha20_encrypt(
        len: u32,
        out: *mut u8,
        input: *const u8,
        key: *const u8,
        nonce: *const u8,
        counter: u32,
    );
    pub(crate) fn Hacl_MAC_Poly1305_mac(out: *mut u8, input: *const u8, len: u32, key: *const u8);

    pub(crate) fn Hacl_Hash_SHA2_sha256_init(state: *mut u32);
    pub(crate) fn Hacl_Hash_SHA2_update_256(
        state: *mut HashState<u32>,
        input: *const u8,
        len: u32,
    ) -> u8;
    pub(crate) fn Hacl_Hash_SHA2_digest_256(state: *mut HashState<u32>, out: *mut u8);
    pub(crate) fn Hacl_Hash_SHA2_sha512_init(state: *mut u64);
    pub(crate) fn Hacl_Hash_SHA2_update_512(
        state: *mut HashState<u64>,
        input: *const u8,
        len: u32,
    ) -> u8;
    pub(crate) fn Hacl_Hash_SHA2_digest_512(state: *mut HashState<u64>, out: *mut u8);
}
