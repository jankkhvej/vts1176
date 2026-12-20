//! Build steps for the kernel:
//! - pass the linker script to the linker;
//! - convert the bundled BDF fonts into the packed format the renderer
//!   uses (`vts_core::font::pack_bdf`), written to OUT_DIR.
//!
//! Reads only files inside this repository, fetches nothing.

use std::env;
use std::fs;
use std::path::PathBuf;

const FONTS: &[(&str, &str)] = &[
    ("../../assets/fonts/terminus/ter-u16n.bdf", "font_8x16.bin"),
    ("../../assets/fonts/terminus/ter-u32n.bdf", "font_16x32.bin"),
    (
        "../../assets/fonts/terminus/ter-u16b.bdf",
        "font_8x16_bold.bin",
    ),
    (
        "../../assets/fonts/terminus/ter-u32b.bdf",
        "font_16x32_bold.bin",
    ),
];

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));

    println!("cargo:rustc-link-search={}", dir.display());
    println!("cargo:rustc-link-arg-bins=-Tlink.ld");
    println!("cargo:rerun-if-changed=link.ld");

    for (src, dst) in FONTS {
        let path = dir.join(src);
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let packed =
            vts_core::font::pack_bdf(&text).unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
        fs::write(out.join(dst), packed).expect("write packed font");
    }
}
