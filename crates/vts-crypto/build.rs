//! Compiles the five HACL* files (third_party/hacl-star) with cbuild.rs.

use std::env;
use std::path::PathBuf;

mod cbuild;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=cbuild.rs");
    let here =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let sources = [
        "Chacha20",
        "Curve25519_51",
        "Ed25519",
        "Hash_SHA2",
        "MAC_Poly1305",
    ]
    .map(|name| PathBuf::from(format!("src/Hacl_{name}.c")));
    cbuild::build(&cbuild::Library {
        name: "vts_hacl",
        dir: &here.join("../../third_party/hacl-star"),
        sources: &sources,
        includes: &[
            "src".into(),
            "karamel/include".into(),
            "karamel/krmllib/dist/minimal".into(),
            here.join("c/include"),
        ],
        flags: &[
            "-include",
            "vts_config.h",
            // HACL* passes some unused parameters and variables around.
            "-Wno-unused",
        ],
        declarations: &cbuild::Declarations {
            rust: &here.join("src/ffi.rs"),
            headers: &[
                "Hacl_Chacha20.h",
                "Hacl_Curve25519_51.h",
                "Hacl_Ed25519.h",
                "Hacl_Hash_SHA2.h",
                "Hacl_MAC_Poly1305.h",
                "internal/Hacl_Hash_SHA2.h",
                "internal/Hacl_Streaming_Types.h",
            ],
            types: &[
                ("HashState<u32>", "Hacl_Streaming_MD_state_32"),
                ("HashState<u64>", "Hacl_Streaming_MD_state_64"),
            ],
            // HACL* has no `const` on its inputs.
            keep_const: false,
        },
    });
}
