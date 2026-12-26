//! Build steps for the kernel:
//! - pass the linker script to the linker;
//! - convert the bundled font into the packed format the renderer
//!   uses (`vts_core::font::pack_hex`), written to OUT_DIR.
//!
//! Reads only files inside this repository, fetches nothing.

use std::env;
use std::fs;
use std::path::PathBuf;

/// Our own symbols come first, so they win over Unifont's.
const FONT: [&str; 2] = [
    "../../assets/fonts/symbols/symbols.hex",
    "../../assets/fonts/unifont/unifont-18.0.02-narrow.hex",
];

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));

    println!("cargo:rustc-link-search={}", dir.display());
    println!("cargo:rustc-link-arg-bins=-Tlink.ld");
    println!("cargo:rerun-if-changed=link.ld");

    let [symbols, unifont] = FONT.map(|src| {
        let path = dir.join(src);
        println!("cargo:rerun-if-changed={}", path.display());
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    });
    let packed = vts_core::font::pack_hex(&[&symbols, &unifont])
        .unwrap_or_else(|line| panic!("font: cannot read the line {line:?}"));
    fs::write(out.join("font_8x16.bin"), packed).expect("write packed font");
}
