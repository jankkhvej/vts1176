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
    });
}
