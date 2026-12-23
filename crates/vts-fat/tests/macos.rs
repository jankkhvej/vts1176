//! Reads volumes that macOS made, with the image file as the disk. macOS
//! only, and slower than the other tests:
//! `cargo test -p vts-fat --test macos -- --ignored`

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::Command;

use vts_fat::{BLOCK, Blocks, Dir, Kind, Volume};

struct Image(File);

impl Blocks for Image {
    type Error = io::Error;

    fn count(&self) -> u32 {
        (self.0.metadata().unwrap().len() / BLOCK as u64) as u32
    }

    fn read(&mut self, first: u32, buf: &mut [u8]) -> io::Result<()> {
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
    let image = here.join("card.img");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/fat_image.py");
    let status = Command::new(script)
        .args([&image, &here.join("files")])
        .arg(megabytes.to_string())
        .status()
        .unwrap();
    assert!(status.success());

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
