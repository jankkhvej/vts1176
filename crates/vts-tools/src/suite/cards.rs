//! The SD card and what is on it.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::{IN_TIME, KEYBOARD, MAIN_LOOP, REPORT, Test, keys, must, same};
use crate::command::sha256;
use crate::pattern::{check, escape};
use crate::qemu::{self, Boot};
use crate::temp::TempDir;
use crate::{Result, at, card, fat32, release, root};

/// A card made by macOS with this `terminal.toml`, a `config.txt` and more files.
pub(super) fn with(dir: &TempDir, settings: &str, more: &[(&str, &[u8])]) -> Result<PathBuf> {
    make(
        dir,
        &[&[("terminal.toml", settings.as_bytes())], more].concat(),
    )
}

/// A card made by macOS with a `config.txt`.
pub(super) fn with_config(dir: &TempDir) -> Result<PathBuf> {
    make(dir, &[])
}

fn make(dir: &TempDir, contents: &[(&str, &[u8])]) -> Result<PathBuf> {
    let (files, card) = (dir.join("files"), dir.join("card.img"));
    fs::create_dir(&files)?;
    fs::copy(root().join("boot/config.txt"), files.join("config.txt"))?;
    for (name, data) in contents {
        fs::write(files.join(name), data)?;
    }
    card::make(&card, &files, 128)?;
    Ok(card)
}

/// A file on a card; empty if it is not there.
pub(super) fn file(card: &Path, name: &str) -> Result<Vec<u8>> {
    let files = card::read(card, &[name])?;
    Ok(files.into_iter().flatten().next().unwrap_or_default())
}

/// The value of QEMU's `-drive`.
pub(super) fn drive(card: &Path) -> String {
    format!("if=sd,format=raw,file={}", card.display())
}

/// What is wrong in `terminal.toml` is reported, the rest of it counts, and the command line
/// goes first.
pub(super) fn settings_wrong(t: &mut Test<'_>) -> Result<()> {
    let settings = r#"[host]
nmae = "host.example"
user = "user"
[terminal]
rotation = 90
font = "8x15"
[keyboard]
layouts = ["us"]
"#;
    let dir = TempDir::new()?;
    let card = with(&dir, settings, &[])?;
    let boot = Boot::new("vts.layouts=pl,ua vts.mode=hello", REPORT).seconds(40);
    let text = t.boot(&boot.with(&["-drive", &drive(&card)]))?;
    check(
        &text,
        &[
            r"settings: terminal.toml, \d+ bytes, 3 problem\(s\)\n",
            r"terminal.toml, line 2: unknown setting: host.nmae\n",
            r"terminal.toml, line 6: .*: terminal.font\n",
            r"terminal.toml: a setting is missing: host.name\n",
            r"keyboard: layouts pl ua, gui-space switches\n",
            "rotation 90, ",
            r"ssh: NoHost\n",
            r"self-test: Settings Keyboard Adapter\n",
            MAIN_LOOP,
        ],
    )?;
    must(!text.contains("setup: open"), "no menu over the mistakes")
}

pub(super) fn sdhc(t: &mut Test<'_>) -> Result<()> {
    raw(t, 4096, "SDHC/SDXC", false)
}

pub(super) fn sdsc(t: &mut Test<'_>) -> Result<()> {
    raw(t, 1024, "SDSC", false)
}

pub(super) fn pulled(t: &mut Test<'_>) -> Result<()> {
    raw(t, 4096, "SDHC/SDXC", true)
}

/// A card of random bytes, read in pieces of three sizes (`sd.rs`): the kernel's checksum must be
/// the one of the file. It can be taken out while it is read, and the boot goes on without it.
fn raw(t: &mut Test<'_>, megabytes: u32, kind: &str, pull: bool) -> Result<()> {
    let dir = TempDir::new()?;
    let card = dir.join("card.img");
    let data = random(megabytes);
    let mut file = at(&card, File::create(&card))?;
    file.write_all(&data)?;
    file.set_len(u64::from(megabytes) << 20)?;
    let mut boot = Boot::new("vts.run=sd-bench vts.mode=hello", REPORT)
        .seconds(40)
        .with(&["-drive", &format!("id=card,{}", drive(&card))]);
    if pull {
        boot = boot.on("sd-bench: 512 bytes", "drive_del card");
    }
    let text = t.boot(&boot)?;
    let ready = format!(
        r"sd: {kind} QEMU!, {megabytes} MB, 25000 kHz, ready in \d+ ms, boot signature found"
    );
    if pull {
        return check(&text, &[&ready, r"sd-bench: failed at \d+: ", MAIN_LOOP]);
    }
    let words = data
        .as_chunks()
        .0
        .iter()
        .map(|word| u32::from_le_bytes(*word));
    let sum = words.fold(0_u32, |sum, word| sum.rotate_left(1) ^ word);
    check(
        &text,
        &[
            &ready,
            "sd-bench: 512 bytes at a time",
            "sd-bench: 65536 bytes at a time",
            &format!("sd-bench: same data every time, 0 reads repeated, checksum {sum:08x}"),
            MAIN_LOOP,
        ],
    )
}

/// 4 MB that look random (xorshift32), with the signature of a boot sector.
fn random(seed: u32) -> Vec<u8> {
    let mut state = seed;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state.to_le_bytes()
    };
    let mut data: Vec<u8> = (0..1 << 20).flat_map(|_| next()).collect();
    data[510..512].copy_from_slice(&[0x55, 0xaa]);
    data
}

/// A card made by macOS, with files as on a boot card: the kernel lists them and reads its own
/// file, whose checksum must be right.
pub(super) fn sd_files(t: &mut Test<'_>) -> Result<()> {
    let long_name = "a file with a long name, żółw 🔑.toml";
    let dir = TempDir::new()?;
    let (files, card) = (dir.join("files"), dir.join("card.img"));
    fs::create_dir_all(files.join("keys"))?;
    let config = fs::read_to_string(root().join("boot/config.txt"))?;
    fs::write(files.join("config.txt"), &config)?;
    fs::copy(t.image, files.join("kernel.img"))?;
    fs::write(files.join(long_name), "x")?;
    card::make(&card, &files, 512)?;
    let boot = Boot::new("vts.run=sd-bench vts.mode=hello", REPORT).seconds(40);
    let text = t.boot(&boot.with(&["-drive", &drive(&card)]))?;
    let first: String = config
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(60)
        .collect();
    check(
        &text,
        &[
            r"fat: FAT32, \d+ MB in clusters of \d+ bytes",
            &format!(
                r#"fat: config.txt, {} bytes, read in \d+ ms: "{}""#,
                config.len(),
                escape(&first)
            ),
            &format!(
                r"sd-bench: kernel.img, \d+ KB/s, SHA-256 {}",
                sha256(t.image)?
            ),
            "sd-bench: done",
            MAIN_LOOP,
        ],
    )?;
    // The directory's order is up to macOS.
    let kernel = fs::metadata(t.image)?.len();
    for listed in [
        format!("config.txt, {} bytes", config.len()),
        format!("kernel.img, {kernel} bytes"),
        "keys/".into(),
        format!("{long_name}, 1 bytes"),
    ] {
        must(
            text.contains(&format!("sd-bench: {listed}\n")),
            &format!("{listed} in the list"),
        )?;
    }
    Ok(())
}

/// What macOS says about the volume on a card: only what is wrong.
fn fsck(card: &Path) -> Result<Vec<String>> {
    let mut file = at(card, File::open(card))?;
    let mut table = [0; 512];
    file.read_exact(&mut table)?;
    let number = |at: usize| {
        table[at..at + 4]
            .iter()
            .rev()
            .fold(0, |n, b| n << 8 | u64::from(*b))
    };
    let dir = TempDir::new()?;
    let volume = dir.join("volume.img");
    file.seek(SeekFrom::Start(number(454) * 512))?;
    std::io::copy(
        &mut file.take(number(458) * 512),
        &mut File::create(&volume)?,
    )?;
    // It ends with an error when something is wrong, but it says what.
    let said = std::process::Command::new("/sbin/fsck_msdos")
        .arg("-n")
        .arg(&volume)
        .output()?;
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    must(said.contains("** "), "a check by fsck_msdos")?;
    Ok(said
        .lines()
        .filter(|line| !harmless(line))
        .map(String::from)
        .collect())
}

/// What `fsck_msdos` says about a good volume, too: its steps, its questions, which `-n` answers,
/// and that the count of free clusters is open, which is on purpose.
fn harmless(line: &str) -> bool {
    let question = line
        .split_once('?')
        .is_some_and(|(q, _)| !q.is_empty() && !q.contains(' '));
    line.is_empty()
        || line == ": no"
        || question
        || line.starts_with("** ")
        || line.starts_with("Warning: Free space in FSInfo block is unset")
        || line.contains(" KiB free")
}

/// The card of a release (`release.rs`, without the firmware): macOS finds nothing wrong with it,
/// the kernel reads it, the menu opens by itself and saves a host on it.
pub(super) fn release_card(t: &mut Test<'_>) -> Result<()> {
    let files = release::contents(fs::read(t.image)?, vec![], release::licences()?)?;
    let made = fat32::card(&files)?;
    must(fat32::card(&files)? == made, "the same image twice")?;
    fat32::check(&made)?;
    let dir = TempDir::new()?;
    let card = dir.join("card.img");
    fs::write(&card, &made)?;
    let mut said = fsck(&card)?;

    // The kernel of a release has no `sd-bench`, but it reads `config.txt` at each boot.
    let bench = t.image != qemu::release_image();
    let boot = if bench {
        Boot::new("vts.run=sd-bench vts.mode=hello", "sd-bench: done")
    } else {
        Boot::new("vts.mode=hello", "settings: no terminal.toml")
    }
    .seconds(40);
    let mut text = t.boot(&boot.with(&["-drive", &drive(&card)]))?;
    let boot = Boot::new("vts.mode=hello", "setup: closed\r\n")
        .seconds(40)
        .with(&["-drive", &drive(&card)])
        .with(&KEYBOARD)
        .wait("setup: open by itself")
        .on(REPORT, keys("tab ret b o x ret home ret"));
    text += &t.boot(&boot)?;
    said.extend(fsck(&card)?);

    let mut want = vec!["fat: FAT32, 253 MB in clusters of 2048 bytes".to_string()];
    let config = files.iter().find(|(name, _)| name == "config.txt");
    let config = config.ok_or("no config.txt on the card")?;
    want.push(format!(
        r"fat: config.txt, {} bytes, read in",
        config.1.len()
    ));
    if bench {
        want.extend(
            files
                .iter()
                .map(|(name, data)| format!(r"sd-bench: {}, {} bytes\n", escape(name), data.len())),
        );
        want.push(format!(
            r"sd-bench: kernel.img, \d+ KB/s, SHA-256 {}",
            sha256(t.image)?
        ));
    }
    want.push("settings: no terminal.toml, using the defaults".into());
    want.push(r"setup: open by itself\n".into());
    want.push(r"setup: closed\n".into());
    check(&text, &want.iter().map(String::as_str).collect::<Vec<_>>())?;
    must(
        said.is_empty(),
        &format!("a good volume, but macOS says {said:?}"),
    )?;
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    for ((name, data), got) in files.iter().zip(card::read(&card, &names)?) {
        must(got.as_ref() == Some(data), &format!("{name} as it was"))?;
    }
    let settings = file(&card, "terminal.toml")?;
    same(
        "the new settings",
        &String::from_utf8_lossy(&settings).as_ref(),
        &"[host]\nname = \"box\"\n",
    )
}

const SAVED: &str = r"sd-write-test: at save \d+, [1-9]\d* saves, \d+ ms each, longest \d+ ms, longest step \d+ us, 0 repeated, file and backup right\n";

/// Files are saved over and over while the main loop runs. QEMU is stopped in the middle, twice:
/// the next boot must find a whole file, and macOS nothing worse than clusters that no file uses.
/// The last time keys are typed meanwhile.
pub(super) fn sd_write(t: &mut Test<'_>) -> Result<()> {
    let dir = TempDir::new()?;
    let card = with_config(&dir)?;
    let at = "sd-write-test: at save";
    let boot = |until| {
        Boot::new("vts.run=sd-write-test vts.keylog=on vts.mode=hello", until)
            .seconds(50)
            .with(&["-drive", &drive(&card)])
            .with(&KEYBOARD)
    };
    let nothing = "sd-write-test: found the file of save None, the backup of save None, both whole";
    let some = r"sd-write-test: found the file of save Some\(\d+\), the backup of save Some\(\d+\), both whole";
    let good_volume = || {
        let said = fsck(&card)?;
        let bad = |s: &&String| !s.contains("orphan") && !s.contains("after end of directory");
        let bad: Vec<_> = said.iter().filter(bad).collect();
        must(
            bad.is_empty(),
            &format!("a good volume, but macOS says {bad:?}"),
        )
    };
    for found in [nothing, some] {
        check(&t.boot(&boot(at))?, &[found])?;
        good_volume()?;
    }
    let last = boot("sd-write-test: end")
        .on(at, keys("a"))
        .on(at, keys("b"))
        .wait(at)
        .wait("main loop: sd card")
        .on("overruns)", "quit");
    check(
        &t.boot(&last)?,
        &[
            some,
            SAVED,
            "key: 0x04 down",
            "key: 0x04 up",
            SAVED,
            "key: 0x05 down",
            "key: 0x05 up",
            SAVED,
            // Not here whether that was in time, but in the next test: a busy computer also makes
            // it late.
            r"main loop: sd card avg \d+ max \d+ us per frame \([1-9]\d* frames, \d+ overruns\)\n",
        ],
    )?;
    good_volume()
}

/// While files are saved the phase of the card keeps its time, and so do the others. The clock
/// counts instructions, 250 in a microsecond: so a driver that does too much at once is noticed,
/// and a computer that is busy with something else is not. With 1,000, as in the other tests, the
/// polling of the card would take minutes.
pub(super) fn sd_write_in_time(t: &mut Test<'_>) -> Result<()> {
    let dir = TempDir::new()?;
    let card = with_config(&dir)?;
    let boot = Boot::new("vts.run=sd-write-test vts.mode=hello", "nothing")
        .seconds(60)
        .with(&["-drive", &drive(&card)])
        .with(&["-icount", "shift=2"])
        .wait("main loop: sd card")
        .on("overruns)", "quit");
    check(
        &t.boot(&boot)?,
        &[
            &format!(r"{IN_TIME}.*frame work avg \d+ max \d+ us \(0 overruns\)"),
            r"main loop: sd card avg \d+ max \d+ us per frame \([1-9]\d* frames, 0 overruns\)\n",
        ],
    )
}

/// The card is taken out while files are saved: that ends with an error, again and again, and the
/// terminal goes on.
pub(super) fn sd_write_pulled(t: &mut Test<'_>) -> Result<()> {
    let dir = TempDir::new()?;
    let card = with_config(&dir)?;
    let boot = Boot::new(
        "vts.run=sd-write-test vts.keylog=on vts.mode=hello",
        "key: 0x04 up",
    )
    .seconds(50)
    .with(&["-drive", &format!("id=card,{}", drive(&card))])
    .with(&KEYBOARD)
    .on("sd-write-test: at save", "drive_del card")
    .wait("sd-write-test: error")
    .wait("sd-write-test: error")
    .on(REPORT, keys("a"));
    check(
        &t.boot(&boot)?,
        &[
            SAVED,
            r"sd-write-test: error after \d+ ms: .*\n",
            r"sd-write-test: error after \d+ ms: there is no SD card\. ",
            MAIN_LOOP,
            "key: 0x04 up",
        ],
    )
}
