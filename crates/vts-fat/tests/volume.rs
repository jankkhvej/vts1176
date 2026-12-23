//! Volumes made by a small formatter of the tests' own, whole and broken.
//! `macos.rs` has volumes made by macOS.

use std::collections::HashMap;

use vts_fat::{BLOCK, Blocks, Entry, Error, Kind, MAX_ENTRIES, Volume};

const START: u32 = 63;
const RESERVED: u32 = 32;
const CLUSTERS: u32 = 70_000;
const FAT_BLOCKS: u32 = (CLUSTERS + 2).div_ceil(128);
const PER_CLUSTER: u32 = 2;
const SIZE: u32 = RESERVED + 2 * FAT_BLOCKS + CLUSTERS * PER_CLUSTER;
const CLUSTER: usize = PER_CLUSTER as usize * BLOCK;
const END: u32 = 0x0fff_ffff;

#[derive(Clone)]
struct Disk {
    blocks: HashMap<u32, [u8; BLOCK]>,
    count: u32,
    /// Blocks read, and the number at which reading fails (once).
    reads: u32,
    fail_at: Option<u32>,
}

impl Blocks for Disk {
    type Error = &'static str;

    fn count(&self) -> u32 {
        self.count
    }

    fn read(&mut self, first: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
        assert!(!buf.is_empty() && buf.len().is_multiple_of(BLOCK));
        for (i, out) in buf.chunks_mut(BLOCK).enumerate() {
            let n = first + i as u32;
            assert!(n < self.count, "block {n} is not on the disk");
            self.reads += 1;
            if self.fail_at == Some(self.reads) {
                out.fill(0xee);
                return Err("broken");
            }
            out.copy_from_slice(self.blocks.get(&n).unwrap_or(&[0; BLOCK]));
        }
        Ok(())
    }
}

impl Disk {
    fn put(&mut self, block: u32, at: usize, bytes: &[u8]) {
        self.blocks.entry(block).or_insert([0; BLOCK])[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Change the boot sector.
    fn boot(mut self, at: usize, bytes: &[u8]) -> Self {
        self.put(START, at, bytes);
        self
    }

    /// Set an entry in both FATs, with something in the bits that mean nothing.
    fn link(&mut self, cluster: u32, next: u32) {
        for fat in 0..2 {
            let block = START + RESERVED + fat * FAT_BLOCKS + cluster / 128;
            self.put(
                block,
                cluster as usize % 128 * 4,
                &(next | 0xa000_0000).to_le_bytes(),
            );
        }
    }

    fn fill(&mut self, cluster: u32, bytes: &[u8]) {
        let first = START + RESERVED + 2 * FAT_BLOCKS + (cluster - 2) * PER_CLUSTER;
        for (i, part) in bytes.chunks(BLOCK).enumerate() {
            self.put(first + i as u32, 0, part);
        }
    }

    /// Put bytes into these clusters and link them.
    fn chain(&mut self, clusters: &[u32], bytes: &[u8]) {
        for (i, part) in bytes.chunks(CLUSTER).enumerate() {
            self.fill(clusters[i], part);
        }
        for pair in clusters.windows(2) {
            self.link(pair[0], pair[1]);
        }
        self.link(*clusters.last().unwrap(), END);
    }
}

fn short(name: &[u8; 11], attributes: u8, cluster: u32, size: u32) -> [u8; 32] {
    let mut e = [0; 32];
    e[..11].copy_from_slice(name);
    e[11] = attributes;
    e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    e[28..].copy_from_slice(&size.to_le_bytes());
    e
}

/// The entries of a long name, for this short one.
fn long(name: &str, alias: &[u8; 11]) -> Vec<[u8; 32]> {
    let mut sum = 0u8;
    for b in alias {
        sum = (if sum & 1 != 0 { 0x80u8 } else { 0 })
            .wrapping_add(sum >> 1)
            .wrapping_add(*b);
    }
    let mut units: Vec<u16> = name.encode_utf16().collect();
    if units.len() % 13 != 0 {
        units.push(0);
        units.resize(units.len().next_multiple_of(13), 0xffff);
    }
    let count = units.len() / 13;
    let entry = |(i, part): (usize, &[u16])| {
        let mut e = [0; 32];
        e[0] = (i as u8 + 1) | if i + 1 == count { 0x40 } else { 0 };
        e[11] = 0x0f;
        e[13] = sum;
        let bytes: Vec<u8> = part.iter().flat_map(|u| u.to_le_bytes()).collect();
        e[1..11].copy_from_slice(&bytes[..10]);
        e[14..26].copy_from_slice(&bytes[10..22]);
        e[28..32].copy_from_slice(&bytes[22..]);
        e
    };
    units.chunks(13).enumerate().map(entry).rev().collect()
}

fn content(len: usize) -> Vec<u8> {
    (0..len as u32)
        .map(|i| (i.wrapping_mul(0x9e37_79b9) >> 24) as u8)
        .collect()
}

const LONG: &str = "Ключ для сервера – 🔑 żółw.toml";
const BIG: usize = 5 * CLUSTER + 700;

/// The root directory: more than one cluster, its second one far away.
fn root() -> Vec<[u8; 32]> {
    let mut e = vec![short(b"VTS1176    ", 0x08, 0, 0)];
    e.push(short(b"CONFIG  TXT", 0x20, 10, 25));
    let mut lower = short(b"CMDLINE TXT", 0x20, 0, 0);
    lower[12] = 0x18;
    e.push(lower);
    e.push(short(b"\xe5ELETED TXT", 0x20, 10, 25));
    e.extend(long(LONG, b"____~1  TOM"));
    e.push(short(b"____~1  TOM", 0x20, 20, BIG as u32));
    e.push(short(b"KEYS       ", 0x10, 30, 0));
    // Long enough for the second cluster.
    for i in 0..30 {
        e.push(short(
            format!("FILE{i:02}  BIN").as_bytes().try_into().unwrap(),
            0x20,
            0,
            0,
        ));
    }
    e
}

fn disk() -> Disk {
    disk_with(&root())
}

fn disk_with(root: &[[u8; 32]]) -> Disk {
    let mut d = Disk {
        blocks: HashMap::new(),
        count: START + SIZE,
        reads: 0,
        fail_at: None,
    };
    let mut partition = [0; 16];
    partition[4] = 0x0c;
    partition[8..12].copy_from_slice(&START.to_le_bytes());
    partition[12..].copy_from_slice(&SIZE.to_le_bytes());
    d.put(0, 462, &partition);
    d.put(0, 510, &[0x55, 0xaa]);
    d.put(START, 0, &[0xeb, 0x58, 0x90]);
    d.put(START, 11, &[0, 2, PER_CLUSTER as u8, RESERVED as u8, 0, 2]);
    d.put(START, 32, &SIZE.to_le_bytes());
    d.put(START, 36, &FAT_BLOCKS.to_le_bytes());
    d.put(START, 44, &2u32.to_le_bytes());
    d.put(START, 510, &[0x55, 0xaa]);
    let clusters: Vec<u32> = (0..(root.len() * 32).div_ceil(CLUSTER).max(1) as u32)
        .map(|i| if i == 0 { 2 } else { CLUSTERS + 2 - i })
        .collect();
    d.chain(&clusters, &root.concat());
    d.chain(&[10], b"# config.txt\r\nkernel=on\r\n");
    d.chain(&[20, 21, 400, 399, 22, 60_000], &content(BIG));
    let mut keys = vec![
        short(b".          ", 0x10, 30, 0),
        short(b"..         ", 0x10, 0, 0),
    ];
    keys.extend(long("id_ed25519.pub", b"ID_ED2~1PUB"));
    keys.push(short(b"ID_ED2~1PUB", 0x20, 40, 3));
    d.chain(&[30], &keys.concat());
    d.chain(&[40], b"key");
    d
}

type Read<T> = Result<T, Error<&'static str>>;

fn list(v: &mut Volume<Disk>, mut dir: vts_fat::Dir) -> Read<Vec<String>> {
    let mut names = vec![];
    while let Some(Entry { name, .. }) = v.next(&mut dir)? {
        names.push(name.to_string());
    }
    Ok(names)
}

/// Read a file in pieces of this size.
fn read(v: &mut Volume<Disk>, path: &str, piece: usize) -> Read<Vec<u8>> {
    let mut file = v.open(path)?;
    let mut all = vec![];
    loop {
        let mut buf = vec![0; piece];
        match v.read(&mut file, &mut buf)? {
            0 => return Ok(all),
            n => all.extend(&buf[..n]),
        }
    }
}

fn mount(d: Disk) -> Read<Volume<Disk>> {
    Volume::mount(d)
}

fn mount_error(d: Disk) -> Error<&'static str> {
    mount(d).err().expect("mounted")
}

#[test]
fn lists_and_reads() {
    let mut v = mount(disk()).unwrap();
    assert_eq!(
        (v.size(), v.cluster_bytes()),
        (CLUSTERS * PER_CLUSTER, 1024)
    );
    let root = v.root();
    let names = list(&mut v, root).unwrap();
    assert_eq!(
        names[..5],
        ["CONFIG.TXT", "cmdline.txt", LONG, "KEYS", "FILE00.BIN"]
    );
    assert_eq!(names.len(), 34);
    assert_eq!(
        read(&mut v, "config.txt", 100).unwrap(),
        b"# config.txt\r\nkernel=on\r\n"
    );
    assert_eq!(read(&mut v, "/keys//ID_ed25519.pub", 100).unwrap(), b"key");
    assert_eq!(read(&mut v, "cmdline.txt", 100).unwrap(), b"");
    let Kind::Dir(keys) = v.find("Keys").unwrap().kind else {
        panic!("not a directory");
    };
    assert_eq!(list(&mut v, keys).unwrap(), ["id_ed25519.pub"]);
    // Pieces that fit blocks and clusters, and others that do not.
    let upper = "КЛЮЧ ДЛЯ СЕРВЕРА – 🔑 ŻÓŁW.TOML";
    for piece in [1, 7, 512, 513, 1000, 1024, 1536, 4096, 100_000] {
        assert_eq!(read(&mut v, upper, piece).unwrap(), content(BIG), "{piece}");
    }
}

#[test]
fn what_is_not_there() {
    let mut v = mount(disk()).unwrap();
    for (path, error) in [
        ("nothing.txt", Error::NotFound),
        ("", Error::NotFound),
        ("/", Error::NotFound),
        ("eleted.txt", Error::NotFound),
        ("vts1176", Error::NotFound),
        ("keys/..", Error::NotFound),
        ("keys", Error::WrongKind),
        ("config.txt/x", Error::WrongKind),
    ] {
        assert_eq!(v.open(path).unwrap_err(), error, "{path}");
    }
}

#[test]
fn long_names_of_all_lengths() {
    for len in [1, 12, 13, 14, 26, 254, 255] {
        let name: String = ('a'..='z').cycle().take(len).collect();
        let mut e = long(&name, b"A~1        ");
        e.push(short(b"A~1        ", 0x20, 0, 0));
        let mut v = mount(disk_with(&e)).unwrap();
        let root = v.root();
        assert_eq!(list(&mut v, root).unwrap(), [name]);
    }
}

#[test]
fn damaged_long_names_give_way_to_the_short_one() {
    let alias = b"LONGNA~1TXT";
    let whole = {
        let mut e = long("a long name of three parts.txt", alias);
        e.push(short(alias, 0x20, 0, 0));
        e
    };
    let mut broken: Vec<Vec<[u8; 32]>> = vec![];
    // One part missing, twice there, or in the wrong place.
    for i in 0..3 {
        let mut e = whole.clone();
        e.remove(i);
        broken.push(e);
        let mut e = whole.clone();
        e.insert(i, whole[i]);
        broken.push(e);
    }
    let mut e = whole.clone();
    e.swap(1, 2);
    broken.push(e);
    // Wrong checksum, type, number.
    for (i, at, value) in [
        (1, 13, 0),
        (0, 13, 0),
        (2, 12, 1),
        (0, 0, 0x40),
        (0, 0, 0x7f),
    ] {
        let mut e = whole.clone();
        e[i][at] = value;
        broken.push(e);
    }
    // About another entry, or a deleted one in between.
    let mut e = whole.clone();
    e.insert(3, short(b"\xe5THER   TXT", 0x20, 0, 0));
    broken.push(e);
    // Empty, or longer than allowed.
    let mut e = whole.clone();
    e[2][1..3].fill(0);
    broken.push(e);
    let mut e = long(&"x".repeat(256), alias);
    e.push(short(alias, 0x20, 0, 0));
    broken.push(e);
    for (i, e) in broken.into_iter().enumerate() {
        let mut v = mount(disk_with(&e)).unwrap();
        let root = v.root();
        let names = list(&mut v, root).unwrap();
        // The first part twice is a new start, which is fine.
        let want = if i == 1 {
            "a long name of three parts.txt"
        } else {
            "LONGNA~1.TXT"
        };
        assert_eq!(names, [want], "case {i}");
    }
}

#[test]
fn names_cannot_control_the_terminal() {
    let mut e = long("a\x1b[2J\u{9b}b", b"A~1        ");
    e.push(short(b"A~1        ", 0x20, 0, 0));
    e.push(short(b"\x05\x1bX     \x7f\x90 ", 0x20, 0, 0));
    let mut v = mount(disk_with(&e)).unwrap();
    let root = v.root();
    assert_eq!(list(&mut v, root).unwrap(), ["a?[2J?b", "_?X.?_"]);
}

#[test]
fn finds_the_volume() {
    // The type of partition for CHS addresses, and another partition before it.
    let mut d = disk();
    d.put(0, 462 + 4, &[0x0b]);
    d.put(0, 446 + 4, &[0x83]);
    assert!(mount(d).is_ok());
    // A FAT32 partition without a volume in front of the good one.
    let mut d = disk();
    d.put(0, 446, &[0, 0, 0, 0, 0x0c, 0, 0, 0, 5, 0, 0, 0, 9, 0, 0, 0]);
    assert!(mount(d).is_ok());
    // One that begins where the disk ends.
    let mut d = disk();
    let mut beyond = [0; 16];
    beyond[4] = 0x0c;
    beyond[8..12].copy_from_slice(&d.count.to_le_bytes());
    d.put(0, 446, &beyond);
    assert!(mount(d).is_ok());
    // A disk without partitions: everything moves to the front.
    let mut d = disk();
    d.blocks = d
        .blocks
        .into_iter()
        .filter(|b| b.0 != 0)
        .map(|(n, b)| (n - START, b))
        .collect();
    d.count = SIZE;
    assert_eq!(
        read(&mut mount(d).unwrap(), "keys/id_ed25519.pub", 9).unwrap(),
        b"key"
    );
    // None at all.
    for at in [510, 462 + 4] {
        let mut d = disk();
        d.put(0, at, &[0]);
        assert_eq!(mount_error(d), Error::NoVolume);
    }
    let mut d = disk();
    d.count = 0;
    assert_eq!(mount_error(d), Error::NoVolume);
}

#[test]
fn volumes_that_make_no_sense() {
    let d = disk;
    let many = |n: u32| n.to_le_bytes();
    for (disk, error) in [
        // Not FAT32.
        (d().boot(510, &[0]), Error::NoVolume),
        (d().boot(0, &[0]), Error::NoVolume),
        (d().boot(11, &[1]), Error::NoVolume),
        (d().boot(13, &[0]), Error::NoVolume),
        (d().boot(13, &[3]), Error::NoVolume),
        (d().boot(14, &[0]), Error::NoVolume),
        (d().boot(16, &[0]), Error::NoVolume),
        (d().boot(17, &[1]), Error::NoVolume),
        (d().boot(22, &[1]), Error::NoVolume),
        // Larger sectors, a later version.
        (d().boot(11, &[0, 8]), Error::Unsupported),
        (d().boot(42, &[1]), Error::Unsupported),
        // Larger than its partition, no room for files, FAT too small or too large.
        (d().boot(32, &many(SIZE + 1)), Error::Damaged),
        (
            d().boot(32, &many(RESERVED + 2 * FAT_BLOCKS)),
            Error::Damaged,
        ),
        (d().boot(32, &many(0)), Error::Damaged),
        (d().boot(36, &many(FAT_BLOCKS - 1)), Error::Damaged),
        (d().boot(36, &many(u32::MAX)), Error::Damaged),
        (d().boot(36, &many(0x8000_0000)), Error::Damaged),
        // The third of two FATs.
        (d().boot(40, &[0x82]), Error::Damaged),
        // The root directory nowhere.
        (d().boot(44, &many(0)), Error::Damaged),
        (d().boot(44, &many(CLUSTERS + 2)), Error::Damaged),
    ] {
        assert_eq!(mount_error(disk), error);
    }
    // The last cluster there is.
    assert!(mount(d().boot(44, &many(CLUSTERS + 1))).is_ok());
    // Fewer clusters than the specification wants for FAT32.
    let small = RESERVED + 2 * FAT_BLOCKS + 100 * PER_CLUSTER;
    let mut v = mount(d().boot(32, &many(small))).unwrap();
    assert_eq!(read(&mut v, "config.txt", 9).unwrap().len(), 25);
    // A card that is smaller than it says.
    let mut cut = disk();
    cut.count -= 1;
    assert_eq!(mount_error(cut), Error::Damaged);
}

#[test]
fn uses_the_fat_that_is_kept_up_to_date() {
    let mut d = disk().boot(40, &[0x81]);
    // The first one is old: the file ends too early there.
    d.put(START + RESERVED, 20 * 4, &END.to_le_bytes());
    assert_eq!(
        read(&mut mount(d.clone()).unwrap(), LONG, 512).unwrap(),
        content(BIG)
    );
    let old = d.boot(40, &[0]);
    assert_eq!(
        read(&mut mount(old).unwrap(), LONG, 512),
        Err(Error::Damaged)
    );
}

#[test]
fn broken_chains_of_files() {
    // Free, reserved, bad, beyond the end, and ended too early.
    for next in [0, 1, 0x0fff_fff7, CLUSTERS + 2, END] {
        let mut d = disk();
        d.link(21, next);
        let mut v = mount(d).unwrap();
        assert_eq!(read(&mut v, LONG, 512), Err(Error::Damaged), "{next:#x}");
    }
    // A circle: wrong data, but an end.
    let mut d = disk();
    d.link(400, 20);
    let mut v = mount(d).unwrap();
    assert_eq!(read(&mut v, LONG, 512).unwrap().len(), BIG);
    // Files that start nowhere or are larger than the volume.
    let e = [
        short(b"A          ", 0x20, 0, 5),
        short(b"B          ", 0x20, CLUSTERS + 2, 5),
        short(b"C          ", 0x20, 10, u32::MAX),
        short(b"D          ", 0x10, 0, 0),
    ];
    let mut v = mount(disk_with(&e)).unwrap();
    for name in ["a", "b", "c", "d/e"] {
        assert_eq!(read(&mut v, name, 512), Err(Error::Damaged), "{name}");
    }
}

#[test]
fn a_file_larger_than_the_volume_is_not_read() {
    // Its chain is a circle, so only the size gives it away.
    let mut d = disk_with(&[short(b"A          ", 0x20, 10, SIZE * 512 + 1)]);
    d.link(10, 10);
    let mut v = mount(d).unwrap();
    let mut file = v.open("a").unwrap();
    let reads = v.disk().reads;
    assert_eq!(v.read(&mut file, &mut [0; 5000]), Err(Error::Damaged));
    assert_eq!(v.disk().reads, reads);
}

#[test]
fn a_directory_that_has_ended_stays_so() {
    // What comes after the first free entry is old.
    let old = [
        short(b"A          ", 0x20, 0, 0),
        [0; 32],
        short(b"OLD        ", 0x20, 0, 0),
    ];
    // Without a free entry the chain ends it, with any of these marks.
    let full = vec![short(b"A          ", 0x20, 0, 0); CLUSTER / 32];
    let mut disks = vec![(disk_with(&old), 1)];
    for mark in [0x0fff_fff8, 0x0fff_fffb, 0x0fff_ffff] {
        let mut d = disk_with(&full);
        d.link(2, mark);
        disks.push((d, full.len()));
    }
    for (d, count) in disks {
        let mut v = mount(d).unwrap();
        let mut dir = v.root();
        for _ in 0..count {
            assert!(v.next(&mut dir).unwrap().is_some());
        }
        for _ in 0..3 {
            assert!(v.next(&mut dir).unwrap().is_none());
        }
    }
}

#[test]
fn a_directory_in_a_circle_ends() {
    let mut e = root();
    // No free entry that ends it.
    e.resize_with(32, || short(b"X          ", 0x20, 0, 0));
    let mut d = disk_with(&e);
    d.link(2, 2);
    let mut v = mount(d).unwrap();
    assert_eq!(v.find("nothing").unwrap_err(), Error::Damaged);
    let reads = v.disk().reads;
    assert!(reads <= MAX_ENTRIES / 16 * 2 + 10, "{reads} blocks");
}

#[test]
fn an_error_of_the_disk_changes_nothing() {
    // Each block that is read fails once; the same call again goes on.
    let mut works = 0;
    for fail_at in 1.. {
        let mut d = disk();
        d.fail_at = Some(fail_at);
        let mut v = match mount(d.clone()) {
            Ok(v) => v,
            Err(e) => {
                assert_eq!(e, Error::Disk("broken"));
                continue;
            }
        };
        let mut errors = 0;
        let mut dir = v.root();
        let mut names = 0;
        loop {
            match v.next(&mut dir) {
                Ok(Some(_)) => names += 1,
                Ok(None) => break,
                Err(e) => {
                    assert_eq!(e, Error::Disk("broken"));
                    errors += 1;
                }
            }
        }
        assert_eq!(names, 34);
        let mut file = match v.open(LONG) {
            Ok(f) => f,
            Err(_) => {
                errors += 1;
                v.open(LONG).unwrap()
            }
        };
        let mut all: Vec<u8> = vec![];
        let mut buf = [0; 1300];
        loop {
            match v.read(&mut file, &mut buf) {
                Ok(0) => break,
                Ok(n) => all.extend(&buf[..n]),
                Err(_) => errors += 1,
            }
        }
        assert_eq!(all, content(BIG));
        assert!(errors <= 1);
        if errors == 0 {
            break;
        }
        works += 1;
    }
    assert!(works > 15, "only {works} places");
}

/// Random numbers that are the same every time.
struct Rand(u64);

impl Rand {
    fn below(&mut self, n: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(0x5851_f42d_4c95_7f2d)
            .wrapping_add(0x1405_7b7e_f767_814f);
        ((self.0 >> 33) % u64::from(n)) as u32
    }
}

/// Everything that can be done with a volume, with a limit on the blocks it may
/// take.
fn walk(d: Disk) {
    let Ok(mut v) = mount(d) else { return };
    let mut dirs = vec![v.root()];
    let mut seen = 0;
    while let Some(mut dir) = dirs.pop() {
        while let Ok(Some(entry)) = v.next(&mut dir) {
            let _ = entry.name.to_string();
            seen += 1;
            if seen > 300 {
                return;
            }
            match entry.kind {
                Kind::Dir(d) => dirs.push(d),
                Kind::File(mut f) => {
                    let before = v.disk().reads;
                    let _ = v.read(&mut f, &mut [0; 5000]);
                    assert!(v.disk().reads - before < 40);
                }
            }
        }
    }
    let _ = v.open(LONG);
    assert!(v.disk().reads < 40_000, "{} blocks", v.disk().reads);
}

/// `VTS_SCENARIOS=100000 cargo test --release -p vts-fat --test volume random` for more.
#[test]
fn random_damage() {
    let count = std::env::var("VTS_SCENARIOS").map_or(2_000, |s| s.parse().unwrap());
    let good = disk();
    let mut blocks: Vec<u32> = good.blocks.keys().copied().collect();
    blocks.sort();
    // Bytes that mean something in a boot sector, an entry or a FAT.
    let special = [
        0, 1, 2, 0x0f, 0x10, 0x40, 0x41, 0x7f, 0x80, 0xe5, 0xf7, 0xf8, 0xff,
    ];
    for scenario in 0..count {
        let mut r = Rand(scenario);
        let mut d = good.clone();
        for _ in 0..=r.below(6) {
            let block = blocks[r.below(blocks.len() as u32) as usize];
            // The boot sector's fields are in its first 64 bytes.
            let range = if block == START { 64 } else { BLOCK as u32 };
            for _ in 0..=r.below(4) {
                let value = match r.below(2) {
                    0 => special[r.below(special.len() as u32) as usize],
                    _ => r.below(256) as u8,
                };
                d.put(block, r.below(range) as usize, &[value]);
            }
        }
        walk(d);
    }
}
