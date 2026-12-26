//! The files of a release: the image of an SD card, `kernel.img` alone, the licences and the
//! SHA-256 sums.
//!
//! The same input gives the same image: times, serial numbers and the order of the files are
//! fixed. The packed image also depends on the version of `xz`, so the sum of the unpacked one is
//! the one to compare.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::command::{run, sha256, text};
use crate::fat32::{self, Entry};
use crate::{Failed, Result, at, root};

/// The Raspberry Pi firmware, from `boot/` of <https://github.com/raspberrypi/firmware>. It is not
/// in this repository.
const FIRMWARE_RELEASE: &str = "1.20260915";
const FIRMWARE: [(&str, &str); 4] = [
    (
        "bootcode.bin",
        "4245ec23b58158dc3e55f3e065eb4ecc0c0705d76c8db506e9f824941feee32e",
    ),
    (
        "start.elf",
        "32f990801e7765bae6fe5cb940ba5eeff02dd0dac8dc5474db5b3fd345281790",
    ),
    (
        "fixup.dat",
        "7853f2b51e4489f8b3ce6f9c52fd0afdda38c7383961524e0883d34afcb4827b",
    ),
    (
        "LICENCE.broadcom",
        "c7283ff51f863d93a275c66e3b4cb08021a5dd4d8c1e7acc47d872fbe52d3d6b",
    ),
];

/// Make all files in `out` from the firmware's directory and `target/kernel-release.img`. Returns
/// what is in `SHA256SUMS`.
pub fn make(firmware: &Path, out: &Path) -> Result<String> {
    let version = version()?;
    let firmware = read_firmware(firmware)?;
    let kernel = crate::qemu::release_image();
    let kernel = at(&kernel, fs::read(&kernel))?;
    if let Some(path) = path_inside(&kernel) {
        return Err(format!("kernel.img has the path {path} in it").into());
    }
    let texts = licences()?;
    let image = fat32::card(&contents(kernel.clone(), firmware, texts.clone())?)?;

    at(out, fs::create_dir_all(out))?;
    let name = format!("vts1176-{version}.img");
    let packed = format!("{name}.xz");
    for (file, data) in [
        (&*name, &image),
        ("kernel.img", &kernel),
        ("LICENSES.txt", &texts.into_bytes()),
    ] {
        let path = out.join(file);
        at(&path, fs::write(&path, data))?;
    }
    // One thread: with more the file would be cut into blocks.
    run(
        "xz",
        &[
            Path::new("--threads=1"),
            Path::new("--force"),
            Path::new("--keep"),
            &out.join(&name),
        ],
    )?;
    let sums = Command::new("shasum")
        .args(["-a", "256", &packed, "kernel.img", "LICENSES.txt", &name])
        .current_dir(out)
        .output()?;
    let sums = String::from_utf8_lossy(&sums.stdout).into_owned();
    if sums.lines().count() != 4 {
        return Err("shasum did not give four sums".into());
    }
    fs::write(out.join("SHA256SUMS"), &sums)?;
    fs::remove_file(out.join(&name))?;
    Ok(sums)
}

/// Whether there are changes that are not committed.
pub fn changed() -> Result<bool> {
    let args = [
        Path::new("-C"),
        root(),
        Path::new("status"),
        Path::new("--porcelain"),
    ];
    Ok(!text("git", &args)?.is_empty())
}

fn read_firmware(directory: &Path) -> Result<Vec<Entry>> {
    let mut files = vec![];
    for (name, sum) in FIRMWARE {
        let path = directory.join(name);
        let data = at(&path, fs::read(&path))?;
        if sha256(&path)? != sum {
            return Err(
                format!("{name} is not the one of firmware release {FIRMWARE_RELEASE}").into(),
            );
        }
        files.push((name.into(), data));
    }
    Ok(files)
}

/// A path of this computer would be in the release for good, and make it differ elsewhere.
fn path_inside(kernel: &[u8]) -> Option<String> {
    let paths = [
        "/Users/".to_string(),
        "/home/".to_string(),
        root().display().to_string(),
    ];
    paths
        .into_iter()
        .find(|path| kernel.windows(path.len()).any(|w| w == path.as_bytes()))
}

/// What is on the card, the firmware's files first.
pub fn contents(kernel: Vec<u8>, firmware: Vec<Entry>, licences: String) -> Result<Vec<Entry>> {
    let boot = |name: &str| {
        let path = root().join("boot").join(name);
        at(&path, fs::read(&path)).map(|data| (name.to_string(), data))
    };
    let mut files = firmware;
    files.push(("kernel.img".into(), kernel));
    files.push(boot("config.txt")?);
    files.push(boot("terminal.example.toml")?);
    files.push(("LICENSES.txt".into(), licences.into_bytes()));
    Ok(files)
}

fn version() -> Result<String> {
    let path = root().join("Cargo.toml");
    let manifest = at(&path, fs::read_to_string(&path))?;
    Ok(value(&manifest, "workspace.package", "version")
        .ok_or("Cargo.toml without a version")?
        .into())
}

/// A string in a section of a TOML file, if it stands on a line of its own in plain quotes, as
/// Cargo writes it. Anything else counts as missing.
fn value<'t>(toml: &'t str, section: &str, key: &str) -> Option<&'t str> {
    let mut lines = toml
        .lines()
        .skip_while(|line| line.trim() != format!("[{section}]"));
    lines.next()?;
    let mut lines = lines.take_while(|line| !line.starts_with('['));
    let value = lines.find_map(|line| line.strip_prefix(key)?.trim_start().strip_prefix('='))?;
    let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
    (!value.contains(['"', '\\'])).then_some(value)
}

/// The copyright notice at the top of a file of ours that was ported.
fn header(path: &str) -> Result<String> {
    let path = root().join(path);
    let text = at(&path, fs::read_to_string(&path))?;
    notice(&text).ok_or_else(|| Failed(format!("{}: no copyright notice", path.display())))
}

/// Either a comment of its own, or the end of the module's documentation.
fn notice(text: &str) -> Option<String> {
    if text.starts_with("/*") {
        return text.split_inclusive("*/").next().map(String::from);
    }
    let comment: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("//!"))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect();
    let comment = comment.join("\n");
    comment
        .find("Copyright (c)")
        .map(|start| comment[start..].into())
}

/// What a part of the release is, its licence, and the texts.
type Part = (String, String, Vec<String>);

/// The licences of all code and data in `kernel.img`, and of the firmware.
pub fn licences() -> Result<String> {
    let mut parts = own_parts()?;
    for (name, version) in linked_crates()? {
        let directory = root().join("vendor").join(format!("{name}-{version}"));
        let places = [
            directory.join("LICENSE-MIT"),
            directory.join("LICENSE"),
            root().join("licenses").join(&name).join("LICENSE-MIT"),
        ];
        let text = places.iter().find(|path| path.exists());
        let text = text.ok_or_else(|| Failed(format!("no licence text for {name} {version}")))?;
        let manifest = directory.join("Cargo.toml");
        let manifest = at(&manifest, fs::read_to_string(&manifest))?;
        let licence = value(&manifest, "package", "license");
        let licence =
            licence.ok_or_else(|| Failed(format!("{name} {version} names no licence")))?;
        parts.push((
            format!("{name} {version}"),
            licence.into(),
            vec![read(text)?],
        ));
    }
    let mut out = format!(
        "VTS1176: licences\n\n\
         kernel.img is made of the parts listed here; where there is a choice of licences,\n\
         the text of the one that is used follows. The source is at\n\
         https://github.com/jankkhvej/vts1176, DEPENDENCIES.md there has the details.\n\n\
         The other files on the SD card image, bootcode.bin, start.elf and fixup.dat, are the\n\
         firmware of the Raspberry Pi, release {FIRMWARE_RELEASE}, unmodified. Its licence is in\n\
         LICENCE.broadcom: it may only be used with a Raspberry Pi.\n"
    );
    let line = "=".repeat(78);
    for (title, licence, texts) in parts {
        out += &format!("\n{line}\n{title}\nLicence: {licence}\n{line}\n");
        for text in texts {
            out += &format!("\n{}\n", text.trim());
        }
    }
    Ok(out)
}

/// A text, with the ends of lines of Unix, which the one of the font does not have.
fn read(path: &Path) -> Result<String> {
    Ok(at(path, fs::read_to_string(path))?.replace("\r\n", "\n"))
}

/// Everything but the crates from crates.io.
fn own_parts() -> Result<Vec<Part>> {
    let toolchain = PathBuf::from(text("rustc", &["--print", "sysroot"])?);
    let library = toolchain.join("lib/rustlib/src/rust/library");
    let doc = toolchain.join("share/doc");
    let ours = |path: &str| read(&root().join(path));
    let part =
        |title: &str, licence: &str, texts: Vec<String>| (title.into(), licence.into(), texts);
    Ok(vec![
        part("VTS1176", "MIT OR Apache-2.0", vec![ours("LICENSE-MIT")?]),
        part(
            "alacritty_terminal 0.26.0 (modified copy, crates/vts-alacritty)",
            "Apache-2.0",
            vec![ours("crates/vts-alacritty/LICENSE-APACHE")?],
        ),
        part(
            "vte 0.15.0 (modified copy, crates/vts-vte)",
            "Apache-2.0 OR MIT",
            vec![ours("crates/vts-vte/LICENSE-MIT")?],
        ),
        part(
            "xarxa 0.15.0 and xarxa-driver 0.2.0 (modified copy, crates/vts-xarxa)",
            "0BSD",
            vec![ours("crates/vts-xarxa/LICENSE-0BSD.txt")?],
        ),
        part(
            "sunset (modified copy, crates/vts-sunset)",
            "0BSD",
            vec![ours("crates/vts-sunset/LICENSE-0BSD.txt")?],
        ),
        part("HACL*", "MIT", vec![ours("third_party/hacl-star/LICENSE")?]),
        part(
            "bcrypt_pbkdf of OpenBSD (ported, crates/vts-crypto/src/bcrypt.rs)",
            "ISC",
            vec![header("crates/vts-crypto/src/bcrypt.rs")?],
        ),
        part(
            "FreeBSD bcm2835_wdog.c (ported, crates/vts-board/src/wdog.rs)",
            "BSD-2-Clause",
            vec![header("crates/vts-board/src/wdog.rs")?],
        ),
        part(
            "FreeBSD bcm2835_rng.c (ported, crates/vts-board/src/rng.rs)",
            "BSD-2-Clause",
            vec![header("crates/vts-board/src/rng.rs")?],
        ),
        part(
            "FreeBSD dwc_otgreg.h (ported, crates/vts-usb/src/dwc2.rs)",
            "BSD-2-Clause",
            vec![header("crates/vts-usb/src/dwc2.rs")?],
        ),
        part(
            "Terminus Font 4.49.1 (converted; the result is not called by that name)",
            "OFL-1.1",
            vec![ours("assets/fonts/terminus/OFL.TXT")?],
        ),
        part(
            "GNU Unifont 18.0.02 (73 of its characters, converted)",
            "OFL-1.1",
            vec![ours("assets/fonts/unifont/OFL-1.1.txt")?],
        ),
        part(
            "Rust core and alloc libraries",
            "MIT OR Apache-2.0, tables Unicode-3.0",
            vec![
                read(&doc.join("clippy/LICENSE-MIT"))?,
                read(&doc.join("rust/licenses/Unicode-3.0.txt"))?,
            ],
        ),
        part(
            "Rust compiler-builtins",
            "MIT AND Apache-2.0 WITH LLVM-exception",
            vec![read(&library.join("compiler-builtins/LICENSE.txt"))?],
        ),
    ])
}

/// Names and versions of the crates from crates.io in the kernel's part of `cargo-tree.txt`, so
/// that none is forgotten. All of ours but the desktop harness go into the kernel or need
/// nothing else.
fn linked_crates() -> Result<Vec<(String, String)>> {
    crates_in(&read(&root().join("cargo-tree.txt"))?)
        .ok_or_else(|| "cargo-tree.txt is not understood".into())
}

fn crates_in(tree: &str) -> Option<Vec<(String, String)>> {
    let (_, tree) = tree.split_once("--target armv6-none-eabihf")?;
    let tree = tree.split("\n# ").next()?;
    let mut crates = vec![];
    for part in tree
        .split("\n\n")
        .filter(|part| !part.starts_with("vts-desktop "))
    {
        for line in part.lines() {
            // The branches of the tree, and then "name v1.2.3"; ours have a path after it.
            let Some((_, entry)) = line.split_once("── ") else {
                continue;
            };
            let entry = entry
                .trim_end_matches(" (*)")
                .trim_end_matches(" (proc-macro)");
            if let Some((name, version)) = entry.split_once(" v")
                && !version.contains(' ')
            {
                crates.push((name.to_string(), version.to_string()));
            }
        }
    }
    crates.sort();
    crates.dedup();
    (!crates.is_empty()).then_some(crates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crates_of_the_kernel() {
        let tree = "# cargo tree --target armv6-none-eabihf\n\n\
                    vts-a v0.1.1 (./crates/vts-a)\n├── one v1.0.0\n│   └── two v0.2.0-rc.1 (proc-macro) (*)\n\
                    └── vts-b v0.1.1 (./crates/vts-b) (*)\n\n\
                    vts-desktop v0.1.1 (./crates/vts-desktop)\n└── window v3.0.0\n\n\
                    vts-b v0.1.1 (./crates/vts-b)\n└── one v1.0.0 (*)\n\n\
                    # cargo tree --target other\n\nvts-a v0.1.1 (./crates/vts-a)\n└── three v3.0.0\n";
        let crates = crates_in(tree).unwrap();
        let crates: Vec<_> = crates
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        assert_eq!(crates, [("one", "1.0.0"), ("two", "0.2.0-rc.1")]);
        assert_eq!(crates_in("nothing"), None);
    }

    #[test]
    fn notices() {
        assert_eq!(
            notice("/* Copyright */\ncode /* */").unwrap(),
            "/* Copyright */"
        );
        let text = "//! About it.\n//!\n//! Copyright (c) 2012 A\n//!\n//! Terms.\n\nuse x;\n";
        assert_eq!(notice(text).unwrap(), "Copyright (c) 2012 A\n\nTerms.");
        assert_eq!(notice("//! About it.\n"), None);
    }

    #[test]
    fn values_in_toml() {
        let toml = "[package]\nname = \"a\"\nlicense-file = \"b\"\nlicense = \"MIT\" \nx = \"a\\\"b\"\n[lib]\npath = \"c\"\n";
        assert_eq!(value(toml, "package", "license"), Some("MIT"));
        assert_eq!(value(toml, "package", "path"), None);
        assert_eq!(value(toml, "package", "x"), None);
        assert_eq!(value(toml, "bin", "name"), None);
    }

    #[test]
    fn licences_of_all_parts() {
        let texts = licences().unwrap();
        for title in [
            "\nVTS1176\n",
            "\nHACL*\n",
            "\nrlsf 0.2.3\n",
            "\nLicence: ISC\nCopyright",
        ] {
            let title = title.replace("ISC\n", &format!("ISC\n{}\n\n", "=".repeat(78)));
            assert!(texts.contains(&title), "{title}");
        }
        assert!(texts.matches("\nLicence: ").count() > 13 && !texts.contains('\r'));
    }

    #[test]
    fn paths_of_this_computer() {
        assert_eq!(path_inside(b"nothing /usr/ here"), None);
        assert_eq!(path_inside(b"x/Users/x"), Some("/Users/".into()));
        assert!(path_inside(root().display().to_string().as_bytes()).is_some());
    }

    #[test]
    fn other_firmware_is_refused() {
        let dir = crate::temp::TempDir::new().unwrap();
        assert!(read_firmware(dir.path()).is_err());
        fs::write(dir.join("bootcode.bin"), "x").unwrap();
        assert!(
            read_firmware(dir.path())
                .unwrap_err()
                .0
                .contains("not the one of firmware release")
        );
    }
}
