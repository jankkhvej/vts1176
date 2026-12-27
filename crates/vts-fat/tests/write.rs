//! Saving files: what is on the disk afterwards, and after a power cut at
//! every single write.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

mod common;

use std::collections::{BTreeMap, HashMap, HashSet};

use common::*;
use vts_fat::{BLOCK, Blocks, BlocksMut, Dir, Error, Kind, MAX_ENTRIES};

const INFO: u32 = START + 1;
const FAT: u32 = START + RESERVED;
const DATA: u32 = FAT + 2 * FAT_BLOCKS;

/// A disk that remembers what was written, in order.
#[derive(Clone)]
struct Recorder {
    disk: Disk,
    log: Vec<(u32, [u8; BLOCK])>,
    /// The write that fails, and whether it reaches the disk all the same.
    fail_at: Option<(usize, bool)>,
    /// Takes writes and drops them.
    worn_out: bool,
}

impl Recorder {
    fn new(disk: Disk) -> Self {
        Recorder {
            disk,
            log: vec![],
            fail_at: None,
            worn_out: false,
        }
    }
}

impl Blocks for Recorder {
    type Error = &'static str;

    fn count(&self) -> u32 {
        self.disk.count
    }

    async fn read(&mut self, first: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
        self.disk.read(first, buf).await
    }
}

impl BlocksMut for Recorder {
    async fn write(&mut self, block: u32, data: &[u8; BLOCK]) -> Result<(), Self::Error> {
        // Never the partition table, the boot sector or another partition.
        let fine = block == INFO || (FAT..START + SIZE).contains(&block);
        assert!(fine, "block {block} is not for us");
        self.log.push((block, *data));
        let fails = self.fail_at.filter(|f| f.0 == self.log.len());
        if !self.worn_out && fails.is_none_or(|f| f.1) {
            self.disk.blocks.insert(block, *data);
        }
        match fails {
            Some(_) => Err("broken"),
            None => Ok(()),
        }
    }
}

type Files = BTreeMap<String, Vec<u8>>;

fn number(d: &Disk, block: u32, at: usize) -> u32 {
    let block = d.blocks.get(&block).unwrap_or(&[0; BLOCK]);
    u32::from_le_bytes(block[at..at + 4].try_into().unwrap())
}

fn fat(d: &Disk, copy: u32, cluster: u32) -> u32 {
    let block = FAT + copy * FAT_BLOCKS + cluster / 128;
    number(d, block, cluster as usize % 128 * 4) & END
}

/// The clusters of a chain; it must not lead anywhere wrong.
fn chain(d: &Disk, first: u32) -> Vec<u32> {
    let mut all = vec![first];
    loop {
        match fat(d, 0, *all.last().unwrap()) {
            END => return all,
            next => {
                assert!((2..CLUSTERS + 2).contains(&next), "{first} leads to {next}");
                all.push(next);
            }
        }
        assert!(all.len() < 5000, "a circle");
    }
}

/// Check the whole volume, without the code under test: every
/// chain as long as its file, no cluster in two of them, short names only once, the
/// long names whole. Returns how many clusters are used by nobody.
fn check(d: &Disk) -> usize {
    let mut owned = HashSet::new();
    let mut own = |clusters: &[u32]| {
        for c in clusters {
            assert!(owned.insert(*c), "cluster {c} is used twice");
        }
    };
    let mut dirs = vec![2];
    while let Some(dir) = dirs.pop() {
        let clusters = chain(d, dir);
        own(&clusters);
        let bytes: Vec<u8> = clusters
            .iter()
            .flat_map(|c| (0..PER_CLUSTER).map(move |i| DATA + (c - 2) * PER_CLUSTER + i))
            .flat_map(|b| *d.blocks.get(&b).unwrap_or(&[0; BLOCK]))
            .collect();
        let mut names = HashSet::new();
        let mut parts: Vec<[u8; 32]> = vec![];
        for e in bytes.as_chunks::<32>().0 {
            match (e[0], e[11]) {
                (0, _) => break,
                (0xe5, _) => assert!(parts.is_empty(), "a long name without a file"),
                (_, 0x0f) => parts.push(*e),
                (_, attributes) => {
                    assert!(names.insert(e[..11].to_vec()), "a short name twice");
                    let alias: &[u8; 11] = e[..11].try_into().unwrap();
                    if !parts.is_empty() {
                        let units: Vec<u16> = parts
                            .iter()
                            .rev()
                            .flat_map(|p| [&p[1..11], &p[14..26], &p[28..]].concat())
                            .collect::<Vec<u8>>()
                            .chunks(2)
                            .map(|u| u16::from_le_bytes([u[0], u[1]]))
                            .take_while(|u| *u != 0)
                            .collect();
                        assert_eq!(parts, long(&String::from_utf16(&units).unwrap(), alias));
                        parts.clear();
                    }
                    let first = u32::from(u16::from_le_bytes([e[20], e[21]])) << 16
                        | u32::from(u16::from_le_bytes([e[26], e[27]]));
                    let size = u32::from_le_bytes(e[28..].try_into().unwrap()) as usize;
                    if attributes & 0x08 != 0 || e[0] == b'.' {
                        continue;
                    }
                    if attributes & 0x10 != 0 {
                        dirs.push(first);
                    } else if size == 0 {
                        assert_eq!(first, 0);
                    } else {
                        let clusters = chain(d, first);
                        assert_eq!(clusters.len(), size.div_ceil(CLUSTER), "{alias:?}");
                        own(&clusters);
                    }
                }
            }
        }
        assert!(parts.is_empty(), "a long name without a file");
    }
    // Blocks of the FAT that were never written have only free clusters.
    (0..FAT_BLOCKS)
        .filter(|b| d.blocks.contains_key(&(FAT + b)))
        .flat_map(|b| b * 128..(b + 1) * 128)
        .filter(|c| (2..CLUSTERS + 2).contains(c))
        .filter(|c| fat(d, 0, *c) != 0 && !owned.contains(c))
        .count()
}

fn same_fats(d: &Disk) -> bool {
    let empty = [0; BLOCK];
    let block = |b| d.blocks.get(&b).unwrap_or(&empty);
    (FAT..FAT + FAT_BLOCKS).all(|b| block(b) == block(b + FAT_BLOCKS))
}

/// All files, by path.
fn files(d: &Disk) -> Files {
    fn walk(v: &mut Volume<Disk>, mut dir: Dir, path: &str, out: &mut Files) {
        while let Some(entry) = v.next(&mut dir).unwrap() {
            let path = format!("{path}{}", entry.name);
            match entry.kind {
                Kind::Dir(d) => walk(v, d, &format!("{path}/"), out),
                Kind::File(mut f) => {
                    let mut bytes = vec![0; f.size() as usize];
                    assert_eq!(v.read(&mut f, &mut bytes).unwrap(), bytes.len());
                    assert!(out.insert(path, bytes).is_none(), "a name twice");
                }
            }
        }
    }
    let mut v = Volume::mount(d.clone()).unwrap();
    let mut out = Files::new();
    let root = v.root();
    walk(&mut v, root, "", &mut out);
    out
}

fn volume(d: Disk) -> Volume<Recorder> {
    Volume::mount(Recorder::new(d)).unwrap()
}

/// The disk with an FSInfo sector.
fn with_info(root: &[[u8; 32]]) -> Disk {
    let mut d = disk_with(root).boot(48, &[1]);
    for (at, value) in [
        (0, 0x4161_5252u32),
        (484, 0x6141_7272),
        (488, 1234),
        (492, 77),
        (508, 0xaa55_0000),
    ] {
        d.put(INFO, at, &value.to_le_bytes());
    }
    d
}

const NAME: &str = "terminal.toml";
const BAK: &str = "terminal.toml.bak";

/// Save and look at everything; nothing else may have changed.
fn save(d: &Disk, path: &str, bytes: &[u8], keep_old: bool) -> Disk {
    let mut want = files(d);
    let lost = check(d);
    let mut v = volume(d.clone());
    v.save(path, bytes, keep_old).unwrap();
    let after = v.disk().disk.clone();
    let old = want.insert(path.into(), bytes.into());
    if let Some(old) = old.filter(|old| keep_old && old != bytes) {
        want.insert(format!("{path}.bak"), old);
    }
    assert!(files(&after) == want, "{path}");
    assert_eq!(check(&after), lost, "lost clusters");
    assert!(same_fats(&after));
    after
}

#[test]
fn saves_and_keeps_the_old_one() {
    let mut d = with_info(&root());
    for len in [100, 5000, 0, CLUSTER, CLUSTER + 1, 1, 0, 3 * CLUSTER] {
        d = save(&d, NAME, &content(len), true);
        d = save(&d, "KEYS/id_ed25519", &content(len + 1), false);
    }
    assert!(files(&d).contains_key(BAK));
    assert!(!files(&d).contains_key("KEYS/id_ed25519.bak"));
    // The count of free clusters and the hint are unknown now.
    assert_eq!((number(&d, INFO, 488), number(&d, INFO, 492)), (!0, !0));
    // Files that others made, whatever their case.
    let mut v = volume(d.clone());
    v.save("CONFIG.txt", b"new", true).unwrap();
    let all = files(&v.disk().disk);
    assert_eq!(all["CONFIG.TXT"], b"new");
    assert!(all["CONFIG.txt.bak"].starts_with(b"# config.txt"));
}

#[test]
fn the_same_contents_are_not_written_again() {
    let d = save(&with_info(&root()), NAME, &content(3000), true);
    let d = save(&d, NAME, &content(3001), true);
    let mut v = volume(d);
    v.save(NAME, &content(3001), true).unwrap();
    assert_eq!(v.disk().log.len(), 0);
    let mut other = content(3001);
    other[3000] ^= 1;
    v.save(NAME, &other, true).unwrap();
    assert_ne!(v.disk().log.len(), 0);
}

#[test]
fn removes() {
    let d = with_info(&root());
    // A long name over two blocks, made by somebody else.
    let mut e = vec![short(b"X          ", 0x20, 0, 0); 14];
    e.extend(long("a long name of three parts.txt", b"LONGNA~1TXT"));
    e.push(short(b"LONGNA~1TXT", 0x20, 20, BIG as u32));
    e[..14]
        .iter_mut()
        .enumerate()
        .for_each(|(i, e)| e[1] = b'A' + i as u8);
    for (d, path) in [
        (d.clone(), "CONFIG.TXT"),
        (d.clone(), "KEYS/id_ed25519.pub"),
        (d.clone(), "cmdline.txt"),
        (disk_with(&e), "a long name of three parts.txt"),
    ] {
        let mut want = files(&d);
        assert!(want.remove(path).is_some());
        let lost = check(&d);
        let mut v = volume(d);
        v.remove(path).unwrap();
        let log = v.disk().log.clone();
        let after = v.disk().disk.clone();
        assert!(files(&after) == want);
        assert!(check(&after) <= lost);
        assert!(same_fats(&after));
        assert_eq!(v.remove(path), Err(Error::NotFound));
        // The long name's last part goes with the short name or after it.
        assert!(log.len() < 40);
    }
}

/// Do something, and then look at the disk as it is when the power goes
/// after each of the writes. `look` gets the files that are there.
fn cut_everywhere(
    d: &Disk,
    sound: bool,
    act: impl Fn(&mut Volume<Recorder>) -> Result<(), Error<&'static str>>,
    look: impl Fn(&Files, usize),
) -> usize {
    let mut v = volume(d.clone());
    act(&mut v).unwrap();
    let log = v.disk().log.clone();
    let done = files(&v.disk().disk);
    let mut now = d.clone();
    for i in 0..=log.len() {
        if i != 0 {
            now.blocks.insert(log[i - 1].0, log[i - 1].1);
        }
        if sound {
            let _ = check(&now);
        }
        look(&files(&now), i);
        // Doing it again ends well.
        let mut again = volume(now.clone());
        match act(&mut again) {
            Ok(()) | Err(Error::NotFound) => {}
            Err(e) => panic!("{e:?}"),
        }
        let after = &again.disk().disk;
        if sound {
            let _ = check(after);
        }
        for (path, bytes) in files(after) {
            if !path.ends_with(".bak") {
                assert_eq!(done.get(&path), Some(&bytes), "{path}");
            }
        }
    }
    log.len()
}

#[test]
fn a_power_cut_at_every_write() {
    let empty = with_info(&root());
    let one = save(&empty, NAME, &content(3000), true);
    let two = save(&one, NAME, &content(2500), true);
    for (d, len) in [
        (&empty, 2000),
        (&one, 2000),
        (&two, 2000),
        (&two, 0),
        (&two, 5 * CLUSTER),
    ] {
        for keep_old in [true, false] {
            let new = content(len + 7);
            let before = files(d);
            let writes = cut_everywhere(
                d,
                true,
                |v| v.save(NAME, &new, keep_old),
                |now, i| {
                    for (path, bytes) in &before {
                        if path != NAME && path != BAK {
                            assert_eq!(now.get(path), Some(bytes), "{path} after write {i}");
                        }
                    }
                    let (old, bak) = (before.get(NAME), before.get(BAK));
                    let file = now.get(NAME);
                    assert!(file == old || file == Some(&new), "after write {i}");
                    // The backup is the one before, the old file, or new and empty.
                    let now_bak = now.get(BAK);
                    let fresh = bak.is_none() && now_bak.is_some_and(|b| b.is_empty());
                    assert!(now_bak == bak || now_bak == old || fresh, "after write {i}");
                    assert!(now.len() <= before.len() + 2);
                },
            );
            assert!(writes > 4, "only {writes} writes");
        }
    }
}

#[test]
fn a_power_cut_while_removing() {
    let mut e = vec![short(b"X          ", 0x20, 0, 0); 14];
    e[..]
        .iter_mut()
        .enumerate()
        .for_each(|(i, e)| e[1] = b'A' + i as u8);
    e.extend(long("a long name of three parts.txt", b"LONGNA~1TXT"));
    e.push(short(b"LONGNA~1TXT", 0x20, 20, BIG as u32));
    let d = disk_with(&e);
    let before = files(&d);
    let path = "a long name of three parts.txt";
    let mut v = volume(d.clone());
    v.remove(path).unwrap();
    let mut now = d;
    for (block, data) in v.disk().log.clone() {
        now.blocks.insert(block, data);
        // Whole, or gone; the other files stay.
        for (name, bytes) in files(&now) {
            assert_eq!(before.get(&name), Some(&bytes), "{name}");
        }
    }
    assert_eq!(files(&now).len(), before.len() - 1);
}

#[test]
fn an_error_at_every_write() {
    let d = save(&with_info(&root()), NAME, &content(3000), true);
    let before = files(&d);
    let new = content(2500);
    for reached in [false, true] {
        for fail_at in 1.. {
            let mut v = volume(d.clone());
            v.disk().fail_at = Some((fail_at, reached));
            let result = v.save(NAME, &new, true);
            let now = files(&v.disk().disk);
            assert!(now[NAME] == before[NAME] || now[NAME] == new);
            if result.is_ok() {
                assert!(fail_at > 10);
                break;
            }
            assert_eq!(result, Err(Error::Disk("broken")));
            // The same volume goes on: nothing old is left in its memory.
            v.save(NAME, &new, true).unwrap();
            let now = files(&v.disk().disk);
            assert_eq!(now[NAME], new);
            assert_eq!(now["CONFIG.TXT"], before["CONFIG.TXT"]);
            check(&v.disk().disk);
            assert!(same_fats(&v.disk().disk), "write {fail_at}");
        }
    }
}

#[test]
fn a_card_that_drops_writes_is_noticed() {
    let mut v = volume(with_info(&root()));
    v.disk().worn_out = true;
    assert_eq!(v.save(NAME, b"x", true), Err(Error::NotWritten));
    assert_eq!(v.disk().log.len(), 1);
}

#[test]
fn directories_grow() {
    // Every number of entries around the ends of blocks and clusters, with
    // rubbish behind the end.
    let per_cluster = CLUSTER / 32;
    for used in 0..=per_cluster {
        for rubbish in [false, true] {
            let mut e: Vec<[u8; 32]> = (0..used)
                .map(|i| {
                    short(
                        format!("F{i:03}    TXT").as_bytes().try_into().unwrap(),
                        0x20,
                        0,
                        0,
                    )
                })
                .collect();
            if rubbish && used < per_cluster {
                e.push([0; 32]);
                e.resize_with(per_cluster, || short(b"RUBBISH    ", 0x20, 9, 9));
            }
            let d = disk_with(&e);
            let before = files(&d);
            assert_eq!(before.len(), used);
            cut_everywhere(
                &d,
                true,
                |v| v.save(NAME, b"text", true),
                |now, i| {
                    let others = now.iter().filter(|f| f.0 != NAME);
                    assert!(others.eq(before.iter()), "{used} files, write {i}");
                },
            );
            let mut d = d;
            // Until there is a third cluster.
            for i in 0..30 {
                d = save(&d, &format!("another file {i}"), &content(i), true);
            }
        }
    }
}

#[test]
fn a_new_cluster_of_a_directory_is_empty() {
    let full = vec![short(b"X          ", 0x20, 0, 0); CLUSTER / 32];
    let mut d = disk_with(&full);
    // Something old in the cluster that will be taken.
    d.fill(3, &[0x41; CLUSTER]);
    let mut v = volume(d);
    v.save("NEW", b"", false).unwrap();
    let after = &v.disk().disk;
    assert_eq!(chain(after, 2), [2, 3]);
    let first = DATA + PER_CLUSTER;
    assert_eq!(after.blocks[&first][32..], [0; BLOCK - 32]);
    assert_eq!(after.blocks[&(first + 1)], [0; BLOCK]);
}

#[test]
fn gaps_of_all_sizes_in_all_places() {
    // The new file needs two entries, in one block.
    let per_cluster = CLUSTER / 32;
    for at in 0..per_cluster {
        for size in 1..=4.min(per_cluster - at) {
            let e: Vec<[u8; 32]> = (0..per_cluster)
                .map(|i| {
                    let mut e = short(b"F       TXT", 0x20, 0, 0);
                    e[1..4].copy_from_slice(format!("{i:03}").as_bytes());
                    if (at..at + size).contains(&i) {
                        e[0] = 0xe5;
                    }
                    e
                })
                .collect();
            let after = save(&disk_with(&e), NAME, b"text", false);
            let first = (0..size - 1).any(|i| (at + i) % 16 != 15);
            let grown = chain(&after, 2).len() > 1;
            assert_eq!(first, !grown, "{size} free entries at {at}");
        }
    }
}

#[test]
fn deleted_entries_are_used_again() {
    let mut d = with_info(&root());
    let clusters = chain(&d, 2).len();
    for i in 0..200 {
        d = save(&d, "a name of some length", &content(i), false);
        let mut v = volume(d);
        v.remove("a name of some length").unwrap();
        d = v.disk().disk.clone();
    }
    assert_eq!(chain(&d, 2).len(), clusters);
}

#[test]
fn short_names_are_unique() {
    let mut d = with_info(&root());
    let names = [
        "terminal.toml",
        "terminal.tomb",
        "Terminal.Tom.1",
        "termin al.tom",
        "a.b.c",
        ".profile",
        "+,;=[]",
        "UPPER.TXT",
        "UPPER",
        "lower.txt",
        "TERMIN~2.TOM",
        "known_hosts",
        "known_ho",
        "x".repeat(165).as_str(),
    ]
    .map(String::from);
    for name in &names {
        d = save(&d, name, name.as_bytes(), true);
    }
    let shorts: Vec<String> = chain(&d, 2)
        .iter()
        .flat_map(|c| (0..PER_CLUSTER).map(move |i| DATA + (c - 2) * PER_CLUSTER + i))
        .filter_map(|b| d.blocks.get(&b))
        .flat_map(|b| b.as_chunks::<32>().0)
        .filter(|e| e[0] != 0 && e[0] != 0xe5 && e[11] == 0x20)
        .map(|e| String::from_utf8_lossy(&e[..11]).into_owned())
        .collect();
    for want in [
        "TERMIN~1TOM",
        "TERMIN~2TOM",
        "AB~1    C  ",
        "~1      PRO",
        "______~1   ",
        "UPPER   TXT",
        "UPPER      ",
        "LOWER   TXT",
        "KNOWN_~1   ",
        "KNOWN_HO   ",
        "XXXXXX~1   ",
    ] {
        assert!(shorts.iter().any(|s| s == want), "{want} in {shorts:?}");
    }
    // Many of the same kind: two digits, and three.
    for i in 0..120 {
        d = save(&d, &format!("terminal {i}.toml"), b"", true);
    }
}

#[test]
fn what_cannot_be_saved() {
    let mut e = root();
    e.push(short(b"LOCKED  TXT", 0x21, 10, 25));
    let mut v = volume(with_info(&e));
    let long = "x".repeat(166);
    for (path, error) in [
        ("", Error::BadName),
        ("keys/", Error::BadName),
        (" a", Error::BadName),
        ("a.", Error::BadName),
        ("a ", Error::BadName),
        ("..", Error::BadName),
        ("a:b", Error::BadName),
        ("a\\b", Error::BadName),
        ("a\nb", Error::BadName),
        ("żółw.toml", Error::BadName),
        (&long, Error::BadName),
        ("keys", Error::WrongKind),
        ("config.txt/x", Error::WrongKind),
        ("nowhere/x", Error::NotFound),
        ("locked.txt", Error::Protected),
    ] {
        assert_eq!(v.save(path, b"x", true), Err(error), "{path:?}");
    }
    for (path, error) in [
        ("nothing", Error::NotFound),
        ("keys", Error::WrongKind),
        ("locked.txt", Error::Protected),
    ] {
        assert_eq!(v.remove(path), Err(error), "{path:?}");
    }
    assert_eq!(v.disk().log.len(), 0);
}

#[test]
fn a_full_volume_stays_as_it_is() {
    let mut d = with_info(&root());
    let free: Vec<u32> = (2..CLUSTERS + 2).filter(|c| fat(&d, 0, *c) == 0).collect();
    // All but five clusters, the last one of the volume among them.
    for c in &free[..free.len() - 5] {
        d.link(*c, END);
    }
    let mut v = volume(d.clone());
    assert_eq!(
        v.save(NAME, &content(3 * CLUSTER + 1), true),
        Err(Error::Full)
    );
    assert_eq!(v.disk().log.len(), 0);
    save(&d, NAME, &content(3 * CLUSTER), true);
}

#[test]
fn a_directory_has_an_end() {
    // As many entries as a directory may have, all in use.
    let e: Vec<[u8; 32]> = (0..MAX_ENTRIES)
        .map(|i| {
            short(
                format!("{i:08}   ").as_bytes().try_into().unwrap(),
                0x20,
                0,
                0,
            )
        })
        .collect();
    let mut v = volume(disk_with(&e));
    assert_eq!(v.save(NAME, b"x", true), Err(Error::Full));
    v.save("00000007", b"x", false).unwrap();
}

#[test]
fn only_the_fat_in_use_is_written() {
    // The second one is in use, the first one is old and stays so.
    let mut d = with_info(&root()).boot(40, &[0x81]);
    d.put(FAT, 0, &[0x77; BLOCK]);
    let mut want = files(&d);
    let mut v = volume(d);
    v.save(NAME, &content(3000), true).unwrap();
    let after = v.disk().disk.clone();
    assert_eq!(after.blocks[&FAT], [0x77; BLOCK]);
    want.insert(NAME.into(), content(3000));
    assert!(files(&after) == want);
    // Only one block of the FAT was needed, and nothing outside of it.
    let written = v.disk().log.iter().map(|w| w.0);
    let in_fats = written.filter(|b| *b < DATA).collect::<HashSet<_>>();
    assert_eq!(in_fats, [INFO, FAT + FAT_BLOCKS].into());
}

#[test]
fn reserved_bits_of_the_fat_stay() {
    let mut d = with_info(&root());
    // The first free cluster.
    for copy in 0..2 {
        d.put(
            FAT + copy * FAT_BLOCKS,
            3 * 4,
            &0x5000_0000u32.to_le_bytes(),
        );
    }
    let d = save(&d, NAME, b"x", false);
    assert_eq!(number(&d, FAT, 3 * 4), 0x5fff_ffff);
    let mut v = volume(d);
    v.remove(NAME).unwrap();
    assert_eq!(number(&v.disk().disk, FAT, 3 * 4), 0x5000_0000);
}

#[test]
fn something_else_in_place_of_fsinfo_is_left_alone() {
    let mut d = with_info(&root());
    d.put(INFO, 484, &[0]);
    let d = save(&d, NAME, b"x", true);
    assert_eq!(number(&d, INFO, 488), 1234);
}

#[test]
fn damaged_volumes_are_not_made_worse() {
    // The root directory's clusters are marked as free: they would be the next to be used.
    let mut d = with_info(&root());
    d.link(2, 0);
    let mut v = volume(d);
    assert_eq!(v.save(NAME, b"x", true), Err(Error::Damaged));
    assert_eq!(v.disk().log.len(), 0);
    let mut d = with_info(&root());
    d.link(2, 0);
    let mut v = volume(d);
    assert_eq!(v.save("keys/a", b"x", true), Err(Error::Damaged));
    assert_eq!(v.disk().log.len(), 0);
    // The same for a directory below it.
    let mut d = with_info(&root());
    d.link(30, 0);
    let mut v = volume(d);
    assert_eq!(v.save("keys/a", b"x", true), Err(Error::Damaged));
    assert_eq!(v.remove("KEYS/id_ed25519.pub"), Err(Error::Damaged));
    assert_eq!(v.disk().log.len(), 0);

    // A file whose chain is longer or shorter than it says: its clusters are not given back.
    for size in [CLUSTER as u32, 3 * CLUSTER as u32] {
        let mut d = with_info(&[short(b"A          ", 0x20, 50, size)]);
        d.link(50, 51);
        d.link(51, END);
        let mut v = volume(d);
        v.save("a", b"new", false).unwrap();
        let after = &v.disk().disk;
        assert_eq!((fat(after, 0, 50), fat(after, 0, 51)), (51, END));
        assert_eq!(files(after)["A"], b"new");
    }
    // The clusters of the file and of its backup count as free, so the new contents land in them.
    for (free, len) in [([3, 50], 5), ([50, 3], 5), ([3, 4], 5), ([3, 4], 2000)] {
        for keep_old in [true, false] {
            let mut d = with_info(&[
                short(b"A          ", 0x20, free[0], 5),
                short(b"A       BAK", 0x20, free[1], 5),
            ]);
            d.link(50, END);
            let mut v = volume(d);
            v.save("a", &content(len), keep_old).unwrap();
            let after = &v.disk().disk;
            let mut file = Volume::mount(after.clone()).unwrap();
            let mut buf = vec![0; len];
            let mut open = file.open("a").unwrap();
            assert_eq!(file.read(&mut open, &mut buf).unwrap(), len);
            assert!(buf == content(len));
            if keep_old {
                check(after);
            }
        }
    }
    // The file and its backup share their clusters.
    let mut d = with_info(&[
        short(b"A          ", 0x20, 50, 5),
        short(b"A       BAK", 0x20, 50, 5),
    ]);
    d.link(50, END);
    let mut v = volume(d);
    v.save("a", b"new", true).unwrap();
    let after = &v.disk().disk;
    check(after);
    assert_eq!(files(after)["A"], b"new");
    assert_eq!(files(after)["A.BAK"].len(), 5);
}

/// `VTS_SCENARIOS=100000 cargo test --release -p vts-fat --test write random` for more.
#[test]
fn random_damage() {
    let count = std::env::var("VTS_SCENARIOS").map_or(1_000, |s| s.parse().unwrap());
    let good = save(&with_info(&root()), NAME, &content(3000), true);
    let mut blocks: Vec<u32> = good.blocks.keys().copied().collect();
    blocks.sort();
    let special = [
        0, 1, 2, 0x0f, 0x10, 0x40, 0x7f, 0x80, 0xe5, 0xf7, 0xf8, 0xff,
    ];
    let mut results = HashMap::new();
    for scenario in 0..count {
        let mut r = Rand(scenario);
        let mut d = good.clone();
        for _ in 0..=r.below(6) {
            let block = blocks[r.below(blocks.len() as u32) as usize];
            let value = match r.below(2) {
                0 => special[r.below(special.len() as u32) as usize],
                _ => r.below(256) as u8,
            };
            // The layout stays, or the test could not tell what is out of bounds.
            if block != START && block != 0 {
                d.put(block, r.below(BLOCK as u32) as usize, &[value]);
            }
        }
        let mut v = volume(d);
        let path = [NAME, "KEYS/id_ed25519.pub", "new file"][r.below(3) as usize];
        let new = content(r.below(4000) as usize);
        let saved = v.save(path, &new, r.below(2) == 0);
        if saved.is_ok() {
            let mut f = v.open(path).unwrap();
            let mut buf = vec![0; new.len()];
            v.read(&mut f, &mut buf).unwrap();
            assert!(buf == new, "scenario {scenario}");
        }
        let _ = v.remove(path);
        assert!(
            v.disk().disk.reads < 60_000,
            "{} reads",
            v.disk().disk.reads
        );
        assert!(v.disk().log.len() < 200);
        *results.entry(format!("{saved:?}")).or_insert(0) += 1;
    }
    println!("{results:?}");
    assert!(results["Ok(())"] > count / 2);
}

/// The disk is always ready, but a chain that runs in a circle within one
/// block needs no disk: the caller gets a turn all the same.
#[test]
fn a_circle_does_not_hold_up_the_caller() {
    use std::pin::pin;
    use std::task::{Context, Waker};
    let size = (CLUSTERS - 100) * CLUSTER as u32;
    let mut d = with_info(&[short(b"A          ", 0x20, 50, size)]);
    d.link(50, 51);
    d.link(51, 50);
    let mut v = volume::wait(vts_fat::Volume::mount(Recorder::new(d))).unwrap();
    let mut pauses = 0;
    let mut job = pin!(v.save("a", b"new", false));
    while job
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending()
    {
        pauses += 1;
    }
    assert!(pauses >= (CLUSTERS - 100) / 256, "{pauses} pauses");
}

/// First cluster and size of a file, from its entry.
fn entry_of(d: &Disk, name: &str) -> (u32, u32) {
    let size = u32::try_from(files(d)[name].len()).unwrap();
    let fits = |e: &&[u8; 32]| e[11] != 0x0f && e[0] != 0xe5 && e[28..] == size.to_le_bytes();
    let mut found = d
        .blocks
        .iter()
        .filter(|(block, _)| **block >= DATA)
        .flat_map(|(_, data)| data.as_chunks::<32>().0)
        .filter(fits);
    let e = found.next().unwrap();
    assert!(
        size != 0 && found.next().is_none(),
        "sizes are all different"
    );
    (u16::from_le_bytes([e[26], e[27]]).into(), size)
}

/// The file with a backup, both with contents of their own.
fn with_backup() -> Disk {
    let d = save(&with_info(&root()), NAME, &content(3000), true);
    save(&d, NAME, &content(2500), true)
}

/// The chain is longer than the size says. The file can still be read, but its clusters may
/// belong to something else as well, so they cannot become the backup. The good one stays.
#[test]
fn a_damaged_file_does_not_cost_the_backup() {
    let mut d = with_backup();
    let main = chain(&d, entry_of(&d, NAME).0);
    d.link(*main.last().unwrap(), 5000);
    d.link(5000, END);
    let before = files(&d);
    let mut v = volume(d);
    v.save(NAME, &content(100), true).unwrap();
    let d = &v.disk().disk;
    let after = files(d);
    assert_eq!(after[BAK], before[BAK]);
    assert_eq!(after[NAME], content(100));
    // Not given back either.
    assert!(main.iter().all(|c| fat(d, 0, *c) != 0));
}

/// The same with the power going after each write.
#[test]
fn a_power_cut_with_a_damaged_file() {
    let mut d = with_backup();
    let main = chain(&d, entry_of(&d, NAME).0);
    d.link(*main.last().unwrap(), 5000);
    d.link(5000, END);
    let before = files(&d);
    let new = content(100);
    let writes = cut_everywhere(
        &d,
        false,
        |v| v.save(NAME, &new, true),
        |now, i| {
            assert!(now[NAME] == before[NAME] || now[NAME] == new, "write {i}");
            assert!(now[BAK] == before[BAK], "write {i}");
        },
    );
    assert!(writes > 0);
}

/// The backup's chain is damaged: it gets the old contents, and no power cut costs the file.
#[test]
fn a_power_cut_with_a_damaged_backup() {
    let mut d = with_backup();
    let backup = chain(&d, entry_of(&d, BAK).0);
    d.link(*backup.last().unwrap(), 5000);
    d.link(5000, END);
    let before = files(&d);
    let new = content(100);
    let writes = cut_everywhere(
        &d,
        false,
        |v| v.save(NAME, &new, true),
        |now, i| {
            assert!(now[NAME] == before[NAME] || now[NAME] == new, "write {i}");
            assert!(
                now[BAK] == before[BAK] || now[BAK] == before[NAME],
                "write {i}"
            );
        },
    );
    assert!(writes > 0);
    // Its clusters are not given back.
    let mut v = volume(d);
    v.save(NAME, &new, true).unwrap();
    let after = &v.disk().disk;
    assert_eq!(files(after)[BAK], before[NAME]);
    assert!(backup.iter().all(|c| fat(after, 0, *c) != 0));
}

/// The entry of the backup points to the directory.
#[test]
fn the_clusters_of_a_directory_are_never_given_back() {
    let mut d = with_backup();
    let directory = chain(&d, 2);
    let (first, size) = entry_of(&d, BAK);
    let entries = d
        .blocks
        .iter_mut()
        .filter(|(block, _)| **block >= DATA)
        .flat_map(|(_, data)| data.as_chunks_mut::<32>().0);
    for e in entries {
        if e[26..28] == (first as u16).to_le_bytes() && e[28..] == size.to_le_bytes() {
            e[26..28].copy_from_slice(&2u16.to_le_bytes());
            e[28..].copy_from_slice(&((directory.len() * CLUSTER) as u32).to_le_bytes());
        }
    }
    let mut v = volume(d.clone());
    v.save(NAME, &content(100), true).unwrap();
    assert_eq!(chain(&v.disk().disk, 2), directory);
    let mut v = volume(d);
    v.remove(BAK).unwrap();
    assert_eq!(chain(&v.disk().disk, 2), directory);
}

/// The backup's chain leads into the file's after its first cluster.
#[test]
fn clusters_that_the_backup_shares_are_kept() {
    let mut d = with_backup();
    let main = chain(&d, entry_of(&d, NAME).0);
    let (backup, _) = entry_of(&d, BAK);
    d.link(backup, main[1]);
    let old = files(&d)[NAME].clone();
    let mut v = volume(d);
    v.save(NAME, &content(100), true).unwrap();
    let d = &v.disk().disk;
    assert_eq!(files(d)[BAK], old);
    assert_eq!(chain(d, main[0]), main);
}

/// The directory has to grow for the entry of the backup, and the cluster of the damaged
/// file is marked as free.
#[test]
fn a_directory_does_not_grow_into_the_old_file() {
    let mut entries = long(NAME, b"TERMIN~1TOM");
    entries.push(short(b"TERMIN~1TOM", 0x20, 3, 10));
    for i in entries.len()..64 {
        let name = format!("FILL{i:02}  BIN");
        entries.push(short(name.as_bytes().try_into().unwrap(), 0x20, 0, 0));
    }
    let mut d = with_info(&entries);
    d.fill(3, b"old bytes!");
    let mut v = volume(d);
    v.save(NAME, &content(100), true).unwrap();
    let d = &v.disk().disk;
    let all = files(d);
    assert_eq!(all[NAME], content(100));
    assert!(!all.contains_key(BAK));
}
