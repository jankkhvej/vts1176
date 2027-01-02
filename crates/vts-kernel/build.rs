//! Build steps for the kernel:
//! - pass the linker script to the linker;
//! - convert the bundled BDF fonts, with the characters they lack added, into
//!   the packed format the renderer uses (`vts_core::font::pack_bdf_with`),
//!   written to OUT_DIR.
//!
//! Reads only files inside this repository, fetches nothing.

use std::env;
use std::fs;
use std::path::PathBuf;

/// BDF file, packed file, bold.
const FONTS: &[(&str, &str, bool)] = &[
    (
        "../../assets/fonts/terminus/ter-u16n.bdf",
        "font_8x16.bin",
        false,
    ),
    (
        "../../assets/fonts/terminus/ter-u32n.bdf",
        "font_16x32.bin",
        false,
    ),
    (
        "../../assets/fonts/terminus/ter-u16b.bdf",
        "font_8x16_bold.bin",
        true,
    ),
    (
        "../../assets/fonts/terminus/ter-u32b.bdf",
        "font_16x32_bold.bin",
        true,
    ),
];

/// Characters that the fonts lack, and our Braille patterns.
const EXTRA: [&str; 2] = [
    "../../assets/fonts/symbols/symbols.hex",
    "../../assets/fonts/unifont/unifont-18.0.02-subset.hex",
];

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));

    println!("cargo:rustc-link-search={}", dir.display());
    println!("cargo:rustc-link-arg-bins=-Tlink.ld");
    println!("cargo:rerun-if-changed=link.ld");

    let read = |src: &str| {
        let path = dir.join(src);
        println!("cargo:rerun-if-changed={}", path.display());
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    };
    let extra = EXTRA.map(read);
    let extra = extra.each_ref().map(String::as_str);
    for &(src, dst, bold) in FONTS {
        let bdf = read(src);
        let packed = vts_core::font::pack_bdf_with(&bdf, &extra, bold).unwrap_or_else(|e| {
            // The error does not say which file: try the extra ones one by one.
            let bad = EXTRA.iter().zip(extra).find(|&(_, text)| {
                vts_core::font::pack_bdf_with(&bdf, &[text], bold).as_ref() == Err(&e)
            });
            let file = bad.map_or(src, |(file, _)| file);
            panic!("{file}: {e:?}")
        });
        fs::write(out.join(dst), packed).expect("write packed font");
    }
}
