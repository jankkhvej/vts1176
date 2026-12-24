//! Compiles vendored C with one exact clang and fixed flags. Shared by the
//! build scripts of vts-crypto and vts-crypto-check (`#[path]`).
//!
//! The compiler is part of what is tested: whether the C stays free of
//! branches on secrets is a property of the machine code, checked for this
//! version. Any other version stops the build. `VTS_CLANG` gives the path if
//! it is not Homebrew's.
//!
//! Runs clang and llvm-ar (from the pinned Rust toolchain) and nothing else;
//! writes only to OUT_DIR.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const CLANG: &str = "/opt/homebrew/opt/llvm/bin/clang";
const CLANG_VERSION: &str = "clang version 23.1.8";

const FLAGS: &[&str] = &[
    "-std=c11",
    "-O2",
    "-Wall",
    "-Werror",
    // No C library: headers come from our own small include directory.
    "-ffreestanding",
    "-nostdlibinc",
    "-ffunction-sections",
    "-fdata-sections",
    "-fno-unwind-tables",
    "-fno-asynchronous-unwind-tables",
];

pub(crate) struct Library<'a> {
    pub name: &'a str,
    /// clang runs here, so no local path gets into the objects.
    pub dir: &'a Path,
    /// Relative to `dir`, or absolute.
    pub sources: &'a [PathBuf],
    pub includes: &'a [PathBuf],
    pub flags: &'a [&'a str],
}

/// The target's flags. The host is only for tests: it gets the same source
/// text as the Pi, without Apple's special cases.
fn target_flags(target: &str) -> &'static [&'static str] {
    match target {
        "armv6-none-eabihf" => &[
            "--target=armv6-none-eabihf",
            "-mcpu=arm1176jzf-s",
            "-mfpu=vfpv2",
            "-marm",
            "-mno-unaligned-access",
        ],
        "aarch64-apple-darwin" => &["--target=arm64-apple-macosx11.0", "-U__APPLE__"],
        _ => panic!("no C flags for target {target}"),
    }
}

fn run(command: &mut Command) -> String {
    let out = command
        .output()
        .unwrap_or_else(|e| panic!("{command:?}: {e}"));
    if !out.status.success() {
        panic!("{command:?}\n{}", String::from_utf8_lossy(&out.stderr));
    }
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Clang's path, after checking its version.
fn clang() -> String {
    println!("cargo:rerun-if-env-changed=VTS_CLANG");
    let path = env::var("VTS_CLANG").unwrap_or_else(|_| CLANG.into());
    println!("cargo:rerun-if-changed={path}");
    let version = run(Command::new(&path).arg("--version"));
    let first = version.lines().next().unwrap_or("");
    let exact = first
        .split_once(CLANG_VERSION)
        .is_some_and(|(_, rest)| rest.is_empty() || rest.starts_with(' '));
    assert!(
        exact,
        "{path} is \"{first}\", but the C code is checked with \"{CLANG_VERSION}\" only"
    );
    path
}

fn llvm_ar() -> PathBuf {
    let rustc = env::var("RUSTC").expect("cargo sets RUSTC");
    let host = env::var("HOST").expect("cargo sets HOST");
    let sysroot = run(Command::new(rustc).args(["--print", "sysroot"]));
    PathBuf::from(sysroot.trim())
        .join("lib/rustlib")
        .join(host)
        .join("bin/llvm-ar")
}

pub(crate) fn build(lib: &Library<'_>) {
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let target = env::var("TARGET").expect("cargo sets TARGET");
    println!("cargo:rerun-if-changed={}", lib.dir.display());
    for include in lib.includes.iter().filter(|p| p.is_absolute()) {
        println!("cargo:rerun-if-changed={}", include.display());
    }
    let clang = clang();
    let mut objects = Vec::new();
    for source in lib.sources {
        if source.is_absolute() {
            println!("cargo:rerun-if-changed={}", source.display());
        }
        let stem = source.file_stem().expect("a file name").to_string_lossy();
        let object = out.join(format!("{}-{stem}.o", lib.name));
        let mut command = Command::new(&clang);
        command
            .current_dir(lib.dir)
            // Homebrew's configuration file would add flags of its own.
            .env_remove("CPATH")
            .env_remove("C_INCLUDE_PATH")
            .arg("--no-default-config")
            .args(target_flags(&target))
            .args(FLAGS)
            .args(lib.flags);
        for include in lib.includes {
            command.arg("-I").arg(include);
        }
        run(command.arg("-c").arg(source).arg("-o").arg(&object));
        objects.push(object);
    }
    let archive = out.join(format!("lib{}.a", lib.name));
    let _ = std::fs::remove_file(&archive);
    // D: no dates or user ids in the archive.
    run(Command::new(llvm_ar())
        .arg("crsD")
        .arg(&archive)
        .args(&objects));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static={}", lib.name);
}
