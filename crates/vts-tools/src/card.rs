//! Images of SD cards made and read with macOS's own tools: a partition table and a FAT32
//! volume. So our FAT32 (`crates/vts-fat`) is checked against another implementation.
//!
//! The image is attached as a disk for that, which needs no root.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::command::{run, text_from};
use crate::{Failed, Result, at};

/// Make an image with the contents of a directory.
pub fn make(image: &Path, files: &Path, megabytes: u64) -> Result<()> {
    at(
        image,
        File::create(image).and_then(|f| f.set_len(megabytes << 20)),
    )?;
    // Not `diskutil partitionDisk`: it mounts the volume for the Finder, whose icon of it can
    // stay on the desktop for good.
    partition(image, megabytes << 11)?;
    attached(image, |disk| {
        let raw = format!("{}s1", disk.replace("/dev/", "/dev/r"));
        run("newfs_msdos", &["-F", "32", "-v", "VTSTEST", &raw])?;
        mounted(&format!("{disk}s1"), &[], |mount| copy_all(files, mount))
    })
}

/// These files from the root of such an image; `None` for one that is not there.
pub fn read(image: &Path, names: &[&str]) -> Result<Vec<Option<Vec<u8>>>> {
    attached(image, |disk| {
        mounted(&format!("{disk}s1"), &["readOnly"], |mount| {
            let file = |name: &&str| {
                let path = mount.join(name);
                path.exists()
                    .then(|| at(&path, fs::read(&path)))
                    .transpose()
            };
            names.iter().map(file).collect()
        })
    })
}

/// One partition for FAT32 on all of the image, where `diskutil` would put it.
fn partition(image: &Path, blocks: u64) -> Result<()> {
    let name = image.to_str().ok_or("the image needs a name in UTF-8")?;
    let size = blocks.checked_sub(64).ok_or("the image is too small")?;
    // It also says that macOS has no boot code for a PC, and goes on without.
    text_from(
        format!("63,{size},0B\n").as_bytes(),
        "fdisk",
        &["-ry", name],
    )?;
    Ok(())
}

/// Work with the image as a disk, not mounted.
fn attached<T>(image: &Path, work: impl FnOnce(&str) -> Result<T>) -> Result<T> {
    let attached = Attached::new(image)?;
    let size = at(image, fs::metadata(image))?.len().to_string();
    let result = is_image(&attached.disk, &size).and_then(|()| work(&attached.disk));
    let ejected = attached.eject();
    let value = result?;
    ejected?;
    Ok(value)
}

/// Attaches the image `$1`, prints the disk and waits for a line or the end of its input.
/// Then it ejects the disk. Now and then macOS still looks at a disk by itself, and then
/// this has to be tried again.
const ATTACH: &str = r#"
trap '' PIPE
said=$(diskutil image attach --noMount "$1" 2>&1) || { echo "$said" >&2; exit 1; }
disk=$(echo "$said" | grep -o '^/dev/disk[0-9]*' | head -n 1)
[ -n "$disk" ] || { echo "no disk in: $said" >&2; exit 1; }
echo "$disk"
read -r _
for _ in 1 2 3 4 5; do
    said=$(diskutil eject "$disk" 2>&1) && exit
    sleep 1
done
echo "$said" >&2
exit 1
"#;

/// An image that is attached as a disk. A shell holds it: its input ends when we do, so it
/// ejects the disk also after a panic or when we are killed.
struct Attached {
    shell: Child,
    disk: String,
}

impl Attached {
    fn new(image: &Path) -> Result<Attached> {
        let mut shell = Command::new("sh")
            .args(["-c", ATTACH, "sh"])
            .arg(image)
            // Ctrl-C is for us and not for the shell.
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut disk = String::new();
        if let Some(out) = shell.stdout.take() {
            BufReader::new(out).read_line(&mut disk)?;
        }
        let disk = disk.trim_end().to_string();
        let attached = Attached { shell, disk };
        if attached.disk.is_empty() {
            attached.eject()?;
            return Err(Failed(format!("{} was not attached", image.display())));
        }
        Ok(attached)
    }

    fn eject(mut self) -> Result<()> {
        // A line, because a program that another thread starts can have our end of the pipe,
        // too. An error means that the shell has ended, and then it says why.
        if let Some(mut input) = self.shell.stdin.take() {
            let _ = input.write_all(b"\n");
        }
        let done = self.shell.wait_with_output()?;
        if done.status.success() {
            return Ok(());
        }
        let why = String::from_utf8_lossy(&done.stderr);
        Err(Failed(format!("disk image {}: {why}", self.disk)))
    }
}

/// Only ever a disk that is our file.
fn is_image(disk: &str, size: &str) -> Result<()> {
    if about(disk, "VirtualOrPhysical")? == "Virtual" && about(disk, "Size")? == size {
        return Ok(());
    }
    Err(Failed(format!("{disk} is not the image")))
}

/// What macOS knows about a disk or volume.
fn about(disk: &str, key: &str) -> Result<String> {
    let list = run("diskutil", &["info", "-plist", disk])?;
    text_from(&list, "plutil", &["-extract", key, "raw", "-o", "-", "-"])
}

/// Now and then macOS still looks at a disk by itself, and then this has to wait.
fn patiently(program: &str, args: &[&str]) -> Result<()> {
    for _ in 0..4 {
        if run(program, args).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_secs(1));
    }
    run(program, args).map(drop)
}

/// Work with a volume of an attached image, out of the Finder's sight.
fn mounted<T>(volume: &str, options: &[&str], work: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    patiently(
        "diskutil",
        &[&["mount"], options, &["nobrowse", volume]].concat(),
    )?;
    let result = about(volume, "MountPoint").and_then(|mount| {
        if mount.is_empty() {
            return Err(Failed(format!("{volume} is not mounted")));
        }
        work(Path::new(&mount))
    });
    let unmounted = run("diskutil", &["unmount", volume]);
    let value = result?;
    unmounted?;
    Ok(value)
}

/// Only names and contents: with more, macOS would add files of its own.
fn copy_all(from: &Path, to: &Path) -> Result<()> {
    for entry in at(from, fs::read_dir(from))? {
        let source = entry?.path();
        let Some(name) = source.file_name() else {
            continue;
        };
        let target = to.join(name);
        if source.is_dir() {
            at(&target, fs::create_dir(&target))?;
            copy_all(&source, &target)?;
        } else {
            at(&target, fs::write(&target, at(&source, fs::read(&source))?))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::TempDir;

    /// Whether the disk is still that image; its number may already be another disk's.
    fn is_there(disk: &str, size: &str) -> bool {
        is_image(disk, size).is_ok()
    }

    fn gone(disk: &str, size: &str) -> bool {
        (0..100).any(|_| {
            thread::sleep(Duration::from_millis(100));
            !is_there(disk, size)
        })
    }

    #[test]
    #[ignore = "attaches disk images, macOS only"]
    fn what_was_written_is_read() {
        let dir = TempDir::new().unwrap();
        let (files, image) = (dir.join("files"), dir.join("a card.img"));
        fs::create_dir_all(files.join("keys")).unwrap();
        fs::write(files.join("keys/a"), "one").unwrap();
        make(&image, &files, 65).unwrap();
        let got = read(&image, &["keys/a", "b"]).unwrap();
        assert_eq!(got, [Some(b"one".to_vec()), None]);
        assert!(Attached::new(&dir.join("not there")).is_err());
    }

    /// As when the tool is killed: only the end of the pipe tells the shell.
    #[test]
    #[ignore = "attaches disk images, macOS only"]
    fn ejected_without_being_asked() {
        // A size that no other test has, so that the disk cannot be taken for another one.
        let (dir, size) = (TempDir::new().unwrap(), 67 << 20);
        let image = dir.join("card.img");
        File::create(&image).unwrap().set_len(size).unwrap();
        let size = size.to_string();

        let attached = Attached::new(&image).unwrap();
        let disk = attached.disk.clone();
        assert!(is_there(&disk, &size));
        drop(attached);
        assert!(gone(&disk, &size));

        let mut disk = String::new();
        let failed = attached_and_failed(&image, &mut disk);
        assert!(failed.is_err() && !is_there(&disk, &size));
    }

    fn attached_and_failed(image: &Path, name: &mut String) -> Result<()> {
        attached(image, |disk| {
            *name = disk.into();
            Err("a mistake".into())
        })
    }
}
