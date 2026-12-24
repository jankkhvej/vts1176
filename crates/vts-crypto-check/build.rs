//! Compiles the OpenBSD and LibreSSL files (third_party/openbsd-crypto) for
//! the tests, with the compiler and flags of vts-crypto.

use std::env;
use std::path::PathBuf;

#[path = "../vts-crypto/cbuild.rs"]
mod cbuild;

fn main() {
    // These files are for comparing on the Mac, never for the Pi.
    assert_ne!(
        env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("none"),
        "vts-crypto-check must not be built for the kernel"
    );
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../vts-crypto/cbuild.rs");
    let here =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    cbuild::build(&cbuild::Library {
        name: "vts_openbsd",
        dir: &here.join("../../third_party/openbsd-crypto"),
        sources: &[
            "sys/crypto/curve25519.c".into(),
            "sys/crypto/poly1305.c".into(),
            "lib/libc/hash/sha256.c".into(),
            "lib/libc/hash/sha512.c".into(),
            "lib/libc/crypt/blowfish.c".into(),
            "lib/libutil/bcrypt_pbkdf.c".into(),
            "lib/libcrypto/curve25519/curve25519-generic.c".into(),
            // The two files called curve25519.c need different object names.
            here.join("c/libressl_curve25519.c"),
            here.join("c/shim.c"),
        ],
        includes: &[
            here.join("c/include"),
            ".".into(),
            "include".into(),
            "sys".into(),
            "lib/libcrypto/curve25519".into(),
        ],
        flags: &[
            "-include",
            "sys/types.h",
            // The plain C code instead of the assembly files.
            "-U__aarch64__",
            "-Wno-unused",
            // Attributes only OpenBSD's compiler knows (__bounded__).
            "-Wno-unknown-attributes",
            // bcrypt_pbkdf.c hashes a `char *`.
            "-Wno-pointer-sign",
        ],
        declarations: &cbuild::Declarations {
            rust: &here.join("src/lib.rs"),
            headers: &[
                "sys/systm.h",
                "sys/crypto/curve25519.h",
                "sys/crypto/poly1305.h",
                "sha2.h",
                "util.h",
                "lib/libcrypto/curve25519/curve25519.h",
                "lib/libcrypto/curve25519/curve25519_internal.h",
                "shim.h",
            ],
            types: &[("Poly1305", "poly1305_state"), ("Sha2", "SHA2_CTX")],
            keep_const: true,
        },
    });
}
