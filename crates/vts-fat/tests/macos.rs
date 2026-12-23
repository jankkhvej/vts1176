//! Reads volumes that macOS made, with the image file as the disk, and has macOS check
//! and read what we write. macOS only, and slower than the other tests:
//! `cargo test -p vts-fat --test macos -- --ignored`

#[path = "common/volume.rs"]
mod volume;

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use vts_fat::{BLOCK, Blocks, BlocksMut, Dir, Kind};

use volume::Volume;

struct Image(File);

impl Blocks for Image {
    type Error = io::Error;

    fn count(&self) -> u32 {
        (self.0.metadata().unwrap().len() / BLOCK as u64) as u32
    }

    async fn read(&mut self, first: u32, buf: &mut [u8]) -> io::Result<()> {
        self.0.read_exact_at(buf, u64::from(first) * BLOCK as u64)
    }
}

fn content(len: usize) -> Vec<u8> {
    (0..len as u32)
        .map(|i| (i.wrapping_mul(0x9e37_79b9) >> 24) as u8)
        .collect()
}

/// All files below a directory with what is in them. Those that macOS adds
/// begin with a dot.
fn all(v: &mut Volume<Image>, mut dir: Dir, path: &str, out: &mut Vec<(String, Vec<u8>)>) {
    while let Some(entry) = v.next(&mut dir).unwrap() {
        let path = format!("{path}/{}", entry.name);
        if path.contains("/.") {
            continue;
        }
        match entry.kind {
            Kind::Dir(d) => all(v, d, &path, out),
            Kind::File(mut f) => {
                let mut bytes = vec![0; f.size() as usize];
                assert_eq!(v.read(&mut f, &mut bytes).unwrap(), bytes.len());
                out.push((path, bytes));
            }
        }
    }
}

/// An image `card.img` with the contents of the directory `files`.
fn make(here: &Path, megabytes: u32) -> PathBuf {
    let image = here.join("card.img");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/fat_image.py");
    let status = Command::new(script)
        .args([&image, &here.join("files")])
        .arg(megabytes.to_string())
        .status()
        .unwrap();
    assert!(status.success());
    image
}

fn round_trip(megabytes: u32) {
    let here = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fat-{megabytes}"));
    let _ = fs::remove_dir_all(&here);
    let mut want = vec![
        ("/config.txt".to_string(), b"# config.txt\n".to_vec()),
        ("/empty".to_string(), vec![]),
        ("/kernel.img".to_string(), content(1_000_003)),
        ("/keys/id_ed25519.pub".to_string(), b"key".to_vec()),
        (
            "/keys/deep/er/Ще один файл з довгою назвою.txt".to_string(),
            content(5000),
        ),
        ("/Zażółć gęślą jaźń 🔑.toml".to_string(), content(512)),
    ];
    // A directory of many clusters.
    for i in 0..400 {
        want.push((format!("/many/a file with number {i}.bin"), content(i)));
    }
    for (path, bytes) in &want {
        let path = here.join("files").join(&path[1..]);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let image = make(&here, megabytes);

    let mut v = Volume::mount(Image(File::open(&image).unwrap())).unwrap();
    println!("{megabytes} MB: clusters of {} bytes", v.cluster_bytes());
    let mut got = vec![];
    let root = v.root();
    all(&mut v, root, "", &mut got);
    got.sort();
    want.sort();
    let names = |l: &[(String, Vec<u8>)]| l.iter().map(|f| f.0.clone()).collect::<Vec<_>>();
    assert_eq!(names(&got), names(&want));
    assert!(got == want, "contents differ");
    for (path, bytes) in &want {
        assert_eq!(
            v.open(&path.to_uppercase()).unwrap().size() as usize,
            bytes.len()
        );
    }
    fs::remove_dir_all(&here).unwrap();
}

#[test]
#[ignore = "attaches disk images, macOS only"]
fn a_small_card() {
    round_trip(128);
}

#[test]
#[ignore = "attaches disk images, macOS only"]
fn a_card_of_8_gb() {
    round_trip(8192);
}

/// Collects the writes instead of doing them; reads see them.
struct Later<'a> {
    file: &'a File,
    writes: Vec<(u32, [u8; BLOCK])>,
}

impl Blocks for Later<'_> {
    type Error = io::Error;

    fn count(&self) -> u32 {
        (self.file.metadata().unwrap().len() / BLOCK as u64) as u32
    }

    async fn read(&mut self, first: u32, buf: &mut [u8]) -> io::Result<()> {
        self.file
            .read_exact_at(buf, u64::from(first) * BLOCK as u64)?;
        for (n, out) in (first..).zip(buf.chunks_mut(BLOCK)) {
            if let Some(w) = self.writes.iter().rev().find(|w| w.0 == n) {
                out.copy_from_slice(&w.1);
            }
        }
        Ok(())
    }
}

impl BlocksMut for Later<'_> {
    async fn write(&mut self, block: u32, data: &[u8; BLOCK]) -> io::Result<()> {
        self.writes.push((block, *data));
        Ok(())
    }
}

/// What macOS says about a volume, without what it always says.
fn fsck(volume: &Path) -> Vec<String> {
    let done = Command::new("/sbin/fsck_msdos")
        .arg("-n")
        .arg(volume)
        .output()
        .unwrap();
    let text = String::from_utf8(done.stdout).unwrap() + &String::from_utf8_lossy(&done.stderr);
    text.lines()
        .filter(|l| !l.starts_with("** ") && !l.contains(" KiB free ") && !l.is_empty())
        // We leave the count of free clusters open, which the specification
        // allows; and the questions, which `-n` answers.
        .filter(|l| !l.contains("Free space in FSInfo block is unset"))
        .filter(|l| !matches!(l.trim(), "Fix?" | ": no"))
        .map(String::from)
        .collect()
}

/// Save files, with a look by macOS after every single write.
fn checked_by_macos(megabytes: u32) {
    let here = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fat-write-{megabytes}"));
    let _ = fs::remove_dir_all(&here);
    fs::create_dir_all(here.join("files/keys")).unwrap();
    fs::write(here.join("files/kernel.img"), content(300_000)).unwrap();
    fs::write(here.join("files/terminal.toml"), "# made on the Mac\n").unwrap();
    let image = make(&here, megabytes);

    // fsck wants the volume alone, without the partition table.
    let card = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&image)
        .unwrap();
    let mut table = [0; BLOCK];
    card.read_exact_at(&mut table, 0).unwrap();
    let number = |at: usize| u32::from_le_bytes(table[at..at + 4].try_into().unwrap());
    let start = u64::from(number(454)) * BLOCK as u64;
    let alone = here.join("volume.img");
    let mut bytes = vec![0; number(458) as usize * BLOCK];
    card.read_exact_at(&mut bytes, start).unwrap();
    fs::write(&alone, &bytes).unwrap();
    let volume = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&alone)
        .unwrap();
    assert_eq!(fsck(&alone), [""; 0], "before");

    let mut steps: Vec<(String, Option<Vec<u8>>)> = vec![];
    for (i, len) in [5000, 100, 0, 9000].into_iter().enumerate() {
        steps.push(("terminal.toml".into(), Some(content(len))));
        steps.push(("keys/id_ed25519".into(), Some(content(400 + i))));
    }
    // Until the directories have to grow.
    for i in 0..12 {
        steps.push((
            format!("keys/another file, number {i}"),
            Some(content(i * 100)),
        ));
    }
    steps.push(("keys/another file, number 3".into(), None));
    let mut said = std::collections::BTreeSet::new();
    let mut writes = 0;
    for (path, bytes) in &steps {
        let mut v = Volume::mount(Later {
            file: &volume,
            writes: vec![],
        })
        .unwrap();
        match bytes {
            Some(bytes) => v.save(path, bytes, true).unwrap(),
            None => v.remove(path).unwrap(),
        }
        for (block, data) in std::mem::take(&mut v.disk().writes) {
            let at = u64::from(block) * BLOCK as u64;
            volume.write_all_at(&data, at).unwrap();
            card.write_all_at(&data, start + at).unwrap();
            writes += 1;
            said.extend(fsck(&alone));
        }
        assert_eq!(fsck(&alone), [""; 0], "after {path}");
    }
    println!("{megabytes} MB, {writes} writes");

    // macOS reads the files.
    let hdiutil = |args: &[&str]| {
        let done = Command::new("hdiutil").args(args).output().unwrap();
        assert!(done.status.success(), "{done:?}");
        String::from_utf8(done.stdout).unwrap()
    };
    let text = hdiutil(&[
        "attach",
        "-readonly",
        "-nobrowse",
        "-imagekey",
        "diskimage-class=CRawDiskImage",
        image.to_str().unwrap(),
    ]);
    // Lines of device, kind and the place where it is mounted.
    let disk = text.split_whitespace().next().unwrap().to_string();
    let mounted = text
        .lines()
        .find_map(|l| Some(Path::new(&l[l.find("/Volumes/")?..])))
        .expect("not mounted");
    let mut want = std::collections::BTreeMap::new();
    want.insert("kernel.img".to_string(), Some(content(300_000)));
    for (path, bytes) in steps {
        if path == "terminal.toml"
            && let Some(old) = want.get(&path).cloned()
        {
            want.insert(format!("{path}.bak"), old);
        }
        want.insert(path, bytes);
    }
    let got: Vec<_> = want
        .keys()
        .map(|path| fs::read(mounted.join(path)).ok())
        .collect();
    hdiutil(&["detach", &disk]);
    for ((path, want), got) in want.iter().zip(got) {
        assert!(got == *want, "{path}");
    }
    // Clusters that nobody uses, and a new file that is not yet part of its
    // directory. Never anything about a file that is there.
    for line in &said {
        let harmless = ["orphan", "has entries after end of directory"];
        assert!(
            harmless.iter().any(|h| line.contains(h)) || line.ends_with('?'),
            "macOS says: {line}"
        );
    }
    fs::remove_dir_all(&here).unwrap();
}

#[test]
#[ignore = "attaches disk images, macOS only"]
fn macos_checks_a_small_card() {
    checked_by_macos(64);
}

#[test]
#[ignore = "attaches disk images, macOS only"]
fn macos_checks_a_card_with_larger_clusters() {
    checked_by_macos(1024);
}
