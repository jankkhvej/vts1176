//! Images of SD cards made and read with macOS's own tools: a partition table and a FAT32
//! volume. So our FAT32 (`crates/vts-fat`) is checked against another implementation.
//!
//! The image is attached as a disk for that, which needs no root.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::command::{run, text, text_from};
use crate::{Failed, Result, at};

/// Make an image with the contents of a directory.
pub fn make(image: &Path, files: &Path, megabytes: u64) -> Result<()> {
    at(
        image,
        File::create(image).and_then(|f| f.set_len(megabytes << 20)),
    )?;
    attached(image, |disk| {
        run(
            "diskutil",
            &["partitionDisk", disk, "MBR", "MS-DOS FAT32", "VTSTEST", "R"],
        )?;
        // partitionDisk mounts it for the Finder; mount it again.
        let volume = format!("{disk}s1");
        run("diskutil", &["unmount", &volume])?;
        mounted(&volume, &[], |mount| copy_all(files, mount))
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

/// Work with the image as a disk, not mounted.
fn attached<T>(image: &Path, work: impl FnOnce(&str) -> Result<T>) -> Result<T> {
    let mut args = [
        "attach",
        "-nomount",
        "-imagekey",
        "diskimage-class=CRawDiskImage",
    ]
    .map(PathBuf::from)
    .to_vec();
    args.push(image.into());
    let said = text("hdiutil", &args)?;
    let disk = whole_disk(&said).ok_or_else(|| Failed(format!("hdiutil attach said {said:?}")))?;
    let size = at(image, fs::metadata(image))?.len().to_string();
    let result = is_image(disk, &size).and_then(|()| work(disk));
    let detached = detach(disk);
    let value = result?;
    detached?;
    Ok(value)
}

/// The disk in the output of `hdiutil attach`: lines that begin with the disk and, if there
/// is one already, its partition, in any order.
fn whole_disk(said: &str) -> Option<&str> {
    let names = said
        .lines()
        .filter_map(|line| line.split_whitespace().next());
    names
        .filter(|name| name.starts_with("/dev/disk"))
        .min_by_key(|name| name.len())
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

fn detach(disk: &str) -> Result<()> {
    patiently("hdiutil", &["detach", disk])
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

    #[test]
    fn the_disk_and_not_its_partition() {
        let said = "/dev/disk12s1       \tWindows_FAT_32   \t\n/dev/disk12         \tFDisk_partition_scheme \t";
        assert_eq!(whole_disk(said), Some("/dev/disk12"));
        assert_eq!(whole_disk("/dev/disk7 \t \t\n"), Some("/dev/disk7"));
        assert_eq!(whole_disk("hdiutil: no\n"), None);
    }
}
