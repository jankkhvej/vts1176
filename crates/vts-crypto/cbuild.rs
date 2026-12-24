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
    pub declarations: &'a Declarations<'a>,
}

/// What the Rust side says about the C code, to be compared with the headers.
pub(crate) struct Declarations<'a> {
    /// The file with the `extern "C"` block and the types.
    pub rust: &'a Path,
    pub headers: &'a [&'a str],
    /// Rust's structs and the C types they stand for.
    pub types: &'a [(&'a str, &'a str)],
    /// Whether `*const` must be `const` in C too.
    pub keep_const: bool,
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

impl Declarations<'_> {
    /// The C type for a type in Rust.
    fn c_type(&self, rust: &str) -> String {
        if let Some(to) = rust.strip_prefix("*mut ") {
            return format!("{} *", self.c_type(to));
        }
        if let Some(to) = rust.strip_prefix("*const ") {
            let constant = if self.keep_const { "const " } else { "" };
            return format!("{constant}{} *", self.c_type(to));
        }
        let c = match rust {
            "u8" => "uint8_t",
            "u32" => "uint32_t",
            "u64" => "uint64_t",
            "i32" => "int32_t",
            "usize" => "size_t",
            "bool" => "bool",
            "c_char" => "char",
            _ => {
                let known = self.types.iter().find(|(name, _)| *name == rust);
                known.unwrap_or_else(|| panic!("no C type for `{rust}`")).1
            }
        };
        c.into()
    }

    /// C code that compiles only if the declarations in Rust fit the headers.
    /// It understands just the plain Rust of these files and refuses the rest.
    fn check(&self) -> String {
        let rust = std::fs::read_to_string(self.rust).expect("the Rust declarations");
        // Without comments, and with one space between words.
        let rust: Vec<&str> = rust
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .flat_map(str::split_whitespace)
            .collect();
        let rust = rust
            .join(" ")
            .replace("pub(crate) ", "")
            .replace("pub ", "");
        let mut c = String::from("#include <stdbool.h>\n#include <stddef.h>\n");
        for header in self.headers {
            c += &format!("#include \"{header}\"\n");
        }

        let mut blocks = rust.split("extern \"C\" { ").skip(1);
        let block = blocks.next().expect("an extern block");
        assert!(blocks.next().is_none(), "more than one extern block");
        let (block, _) = block.split_once('}').expect("the end of the block");
        for function in block.split(';').filter(|f| !f.trim().is_empty()) {
            let parts = function.trim().strip_prefix("fn ").and_then(|f| {
                let (name, rest) = f.split_once('(')?;
                let (parameters, result) = rest.split_once(')')?;
                Some((name, parameters, result.trim()))
            });
            let (name, parameters, result) =
                parts.unwrap_or_else(|| panic!("not understood: `{function}`"));
            let parameters: Vec<String> = parameters
                .split(',')
                .filter(|p| !p.trim().is_empty())
                .map(|p| self.c_type(p.split_once(": ").expect("a type").1.trim()))
                .collect();
            let result = match result.strip_prefix("-> ") {
                Some(result) => self.c_type(result),
                None if result.is_empty() => "void".into(),
                None => panic!("not understood: `{function}`"),
            };
            let parameters = parameters.join(", ");
            c += &format!(
                "_Static_assert(__builtin_types_compatible_p(__typeof__({name}), \
                 {result}({parameters})), \"{name} is declared differently in Rust\");\n"
            );
        }
        for (name, c_name) in self.types {
            c += &self.check_type(&rust, name, c_name);
        }
        c
    }

    /// The same for a struct: either room for the C type,
    /// `struct Name([u8; SIZE]);`, or the same fields, `struct Name<T> { ... }`.
    fn check_type(&self, rust: &str, name: &str, c_name: &str) -> String {
        let (plain, word) = match name.split_once('<') {
            Some((plain, word)) => (plain, word.trim_end_matches('>')),
            None => (name, ""),
        };
        let room = format!("#[repr(C, align(16))] struct {plain}([u8; ");
        if let Some((_, rest)) = rust.split_once(&room) {
            let size = rest.split(']').next().unwrap_or("");
            return format!(
                "_Static_assert(sizeof({c_name}) <= {size} && _Alignof({c_name}) <= 16, \
                 \"{name} in Rust is too small\");\n"
            );
        }
        let (_, rest) = rust
            .split_once(&format!("#[repr(C)] struct {plain}<T> {{ "))
            .unwrap_or_else(|| panic!("no `struct {plain}` that is understood"));
        let (fields, _) = rest.split_once('}').expect("the end of the struct");
        let mirror = format!("rust_{c_name}");
        let mut members = String::new();
        let mut checks = format!("sizeof(struct {mirror}) == sizeof({c_name})");
        for field in fields.split(',').filter(|f| !f.trim().is_empty()) {
            let (field, ty) = field.trim().split_once(": ").expect("a field");
            let ty = self.c_type(&ty.replace("*mut T", &format!("*mut {word}")));
            members += &format!("{ty} {field}; ");
            checks += &format!(
                " && offsetof(struct {mirror}, {field}) == offsetof({c_name}, {field}) \
                 && __builtin_types_compatible_p(__typeof__((({c_name} *)0)->{field}), {ty})"
            );
        }
        format!(
            "struct {mirror} {{ {members}}};\n\
             _Static_assert({checks}, \"{name} is laid out differently in Rust\");\n"
        )
    }
}

pub(crate) fn build(lib: &Library<'_>) {
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let target = env::var("TARGET").expect("cargo sets TARGET");
    println!("cargo:rerun-if-changed={}", lib.dir.display());
    for include in lib.includes.iter().filter(|p| p.is_absolute()) {
        println!("cargo:rerun-if-changed={}", include.display());
    }
    println!("cargo:rerun-if-changed={}", lib.declarations.rust.display());
    let check = out.join("declarations.c");
    std::fs::write(&check, lib.declarations.check()).expect("OUT_DIR is writable");
    let clang = clang();
    let compile = |source: &Path| {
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
        command.arg("-c").arg(source);
        command
    };
    run(compile(&check).arg("-o").arg(out.join("declarations.o")));
    let mut objects = Vec::new();
    for source in lib.sources {
        if source.is_absolute() {
            println!("cargo:rerun-if-changed={}", source.display());
        }
        let stem = source.file_stem().expect("a file name").to_string_lossy();
        let object = out.join(format!("{}-{stem}.o", lib.name));
        run(compile(source).arg("-o").arg(&object));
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
