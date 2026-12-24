//! The image of an SD card, written here so that the same files always give the same bytes: a
//! partition table and one FAT32 volume with fixed times and serial numbers.

use crate::{Failed, Result};

const SECTOR: usize = 512;
/// 256 MB. QEMU takes only cards whose size is a power of two.
const CARD: usize = (256 << 20) / SECTOR;
/// The partition starts at 1 MB, as partitioning tools do it.
const START: usize = 2048;
/// 2 KB. FAT32 needs at least 65,525 clusters, or other systems take it for FAT16.
const PER_CLUSTER: usize = 4;
const CLUSTER: usize = PER_CLUSTER * SECTOR;
const RESERVED: usize = 32;
const SERIAL: u32 = 0x1176_0001;
const LABEL: &[u8; 11] = b"VTS1176    ";
/// 1 January 1980, as in the files that the terminal saves.
const DATE: u16 = 0x0021;
const END_OF_CHAIN: u32 = 0x0fff_ffff;
/// At the end of the partition table and of the boot sectors.
const SIGNATURE: [u8; 2] = [0x55, 0xaa];

/// A file's name and contents.
pub type Entry = (String, Vec<u8>);

/// A card with these files in the root directory.
pub fn card(files: &[Entry]) -> Result<Vec<u8>> {
    let size = CARD - START;
    // As large as needed if the FATs took no room, so a little too large.
    let fat_sectors = ((size / PER_CLUSTER + 2) * 4).div_ceil(SECTOR);
    let data_start = RESERVED + 2 * fat_sectors;
    let clusters = (size - data_start) / PER_CLUSTER;
    if clusters < 65525 {
        return Err(format!("{clusters} clusters are too few for FAT32").into());
    }

    let mut taken = vec![];
    for (name, _) in files {
        let short = short_name(name);
        if taken.contains(&short) {
            let short = String::from_utf8_lossy(&short);
            return Err(format!("{name}: a second file with the short name {short}").into());
        }
        taken.push(short);
    }
    // The first two entries of the FAT belong to no cluster.
    let mut fat = vec![0x0fff_fff8, END_OF_CHAIN];
    let named = || files.iter().zip(&taken);
    let room: usize = named()
        .map(|((name, _), short)| entries(name, short, 0, 0).len())
        .sum();
    let root = chain(&mut fat, 32 + room);
    let mut listing = label();
    let mut placed = vec![];
    for ((name, data), short) in named() {
        let first = chain(&mut fat, data.len());
        listing.extend(entries(name, short, first, small(data.len())?));
        placed.push((first, data.as_slice()));
    }
    if fat.len() > clusters + 2 {
        return Err("the files do not fit".into());
    }

    let mut image = vec![0; CARD * SECTOR];
    let mut put = |sector: usize, data: &[u8]| {
        let at = sector * SECTOR;
        image[at..at + data.len()].copy_from_slice(data);
    };
    put(0, &partition_table(small(size)?));
    let boot = boot_sector(small(size)?, small(fat_sectors)?, root);
    let info = info_sector(small(clusters + 2 - fat.len())?, small(fat.len())?);
    for copy in [START, START + 6] {
        put(copy, &boot);
        put(copy + 1, &info);
        put(copy + 2, &sector(&[]));
    }
    let table: Vec<u8> = fat.iter().flat_map(|entry| entry.to_le_bytes()).collect();
    put(START + RESERVED, &table);
    put(START + RESERVED + fat_sectors, &table);
    placed.push((root, &listing));
    for (first, data) in placed {
        if !data.is_empty() {
            put(
                START + data_start + (first as usize - 2) * PER_CLUSTER,
                data,
            );
        }
    }
    Ok(image)
}

/// What neither macOS nor our kernel looks at: the copies of the boot sectors and of the FAT,
/// and that long names are filled up with 0xffff.
pub fn check(card: &[u8]) -> Result<()> {
    let part = |sector: usize, count: usize| {
        let at = (START + sector) * SECTOR;
        card.get(at..at + count * SECTOR).ok_or("a whole card")
    };
    let boot = part(0, 1)?;
    let fat_sectors = boot[36..40]
        .iter()
        .rev()
        .fold(0, |n, b| n << 8 | usize::from(*b));
    if part(0, 3)? != part(6, 3)? {
        return Err("a copy of the boot sectors".into());
    }
    if part(RESERVED, fat_sectors)? != part(RESERVED + fat_sectors, fat_sectors)? {
        return Err("two equal FATs".into());
    }
    let filled = b"l\0\0\0\xff\xff\xff\xff";
    if !card.windows(filled.len()).any(|w| w == filled) {
        return Err("long names filled up".into());
    }
    Ok(())
}

fn small(number: usize) -> Result<u32> {
    u32::try_from(number).map_err(|_| Failed(format!("{number} is too large for FAT32")))
}

/// Reserve clusters for so many bytes; the first one, or 0 for none.
fn chain(fat: &mut Vec<u32>, length: usize) -> u32 {
    let first = fat.len();
    let count = length.div_ceil(CLUSTER);
    if count == 0 {
        return 0;
    }
    fat.extend((first + 1..first + count).map(|next| next as u32));
    fat.push(END_OF_CHAIN);
    first as u32
}

/// The 11 bytes of the 8.3 name. The real name is always in a long entry.
fn short_name(name: &str) -> [u8; 11] {
    let name = name.to_uppercase();
    let (base, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
    let good = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == '-';
    let fits = (1..=8).contains(&base.len())
        && base.chars().all(good)
        && ext.len() <= 3
        && ext.chars().all(good);
    let base = if fits {
        base.to_string()
    } else {
        base.chars()
            .filter(|c| good(*c))
            .take(6)
            .chain("~1".chars())
            .collect()
    };
    let mut short = [b' '; 11];
    for (to, from) in short[..8].iter_mut().zip(base.bytes()) {
        *to = from;
    }
    for (to, from) in short[8..].iter_mut().zip(ext.bytes()) {
        *to = from;
    }
    short
}

/// The entries of a file: the long name, last part first, and the entry itself.
fn entries(name: &str, short: &[u8; 11], cluster: u32, size: u32) -> Vec<u8> {
    let checksum = short
        .iter()
        .fold(0_u8, |sum, b| sum.rotate_right(1).wrapping_add(*b));
    let mut units: Vec<u16> = name.encode_utf16().collect();
    if !units.len().is_multiple_of(13) {
        units.push(0);
        units.resize(units.len().next_multiple_of(13), 0xffff);
    }
    let parts: Vec<Vec<u8>> = units
        .chunks(13)
        .map(|part| part.iter().flat_map(|unit| unit.to_le_bytes()).collect())
        .collect();
    let mut out = vec![];
    for (index, part) in parts.iter().enumerate().rev() {
        let number = index as u8 + 1;
        let last = if index + 1 == parts.len() { 0x40 } else { 0 };
        out.push(number | last);
        out.extend(&part[..10]);
        out.extend([0x0f, 0, checksum]);
        out.extend(&part[10..22]);
        out.extend([0, 0]);
        out.extend(&part[22..]);
    }
    let [low, high] = [cluster as u16, (cluster >> 16) as u16];
    out.extend(short);
    out.extend([0x20, 0, 0]);
    for field in [0, DATE, DATE, high, 0, DATE, low] {
        out.extend(field.to_le_bytes());
    }
    out.extend(size.to_le_bytes());
    out
}

/// The first entry of the root directory: the volume's name.
fn label() -> Vec<u8> {
    let mut entry = LABEL.to_vec();
    entry.push(0x08);
    entry.resize(24, 0);
    entry.extend(DATE.to_le_bytes());
    entry.resize(32, 0);
    entry
}

/// A sector with these fields and the signature.
fn sector(fields: &[u8]) -> Vec<u8> {
    let mut sector = fields.to_vec();
    sector.resize(SECTOR - 2, 0);
    sector.extend(SIGNATURE);
    sector
}

/// FAT32 with LBA. The CHS fields say "too large for CHS".
fn partition_table(size: u32) -> Vec<u8> {
    let mut table = vec![0; 440];
    table.extend(SERIAL.to_le_bytes());
    table.extend([0, 0]);
    table.extend([0, 0xfe, 0xff, 0xff, 0x0c, 0xfe, 0xff, 0xff]);
    table.extend((START as u32).to_le_bytes());
    table.extend(size.to_le_bytes());
    sector(&table)
}

fn boot_sector(size: u32, fat_sectors: u32, root: u32) -> Vec<u8> {
    let mut boot = b"\xeb\x58\x90VTS1176 ".to_vec();
    boot.extend((SECTOR as u16).to_le_bytes());
    boot.push(PER_CLUSTER as u8);
    boot.extend((RESERVED as u16).to_le_bytes());
    // Two FATs; two fields that only FAT12 and FAT16 use; a disk; another such field.
    boot.extend([2, 0, 0, 0, 0, 0xf8, 0, 0]);
    // Sectors per track and heads.
    boot.extend([63, 0, 255, 0]);
    boot.extend((START as u32).to_le_bytes());
    boot.extend(size.to_le_bytes());
    boot.extend(fat_sectors.to_le_bytes());
    // Both FATs in use, version 0.
    boot.extend([0, 0, 0, 0]);
    boot.extend(root.to_le_bytes());
    // Where the info sector and the copy of the boot sectors are.
    boot.extend([1, 0, 6, 0]);
    boot.extend([0; 12]);
    boot.extend([0x80, 0, 0x29]);
    boot.extend(SERIAL.to_le_bytes());
    boot.extend(LABEL);
    boot.extend(b"FAT32   ");
    sector(&boot)
}

fn info_sector(free: u32, next: u32) -> Vec<u8> {
    let mut info = b"RRaA".to_vec();
    info.resize(484, 0);
    info.extend(b"rrAa");
    info.extend(free.to_le_bytes());
    info.extend(next.to_le_bytes());
    sector(&info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::sha256;

    #[test]
    fn short_names() {
        for (name, short) in [
            ("kernel.img", "KERNEL  IMG"),
            ("LICENCE.broadcom", "LICENC~1BRO"),
            ("terminal.example.toml", "TERMIN~1TOM"),
            ("SHA256", "SHA256     "),
            ("a b.c", "AB~1    C  "),
            ("LICENSES.txt", "LICENSESTXT"),
        ] {
            assert_eq!(short_name(name), short.as_bytes(), "{name}");
        }
    }

    /// The same image as when this was checked with macOS and with the kernel in QEMU.
    #[test]
    fn same_bytes_as_always() {
        let files = [
            ("kernel.img".into(), vec![1; 5000]),
            ("empty".into(), vec![]),
            ("a name of three parts, żółw 🔑.toml".into(), vec![2; 2048]),
        ];
        let dir = crate::temp::TempDir::new().unwrap();
        let image = dir.join("image");
        std::fs::write(&image, card(&files).unwrap()).unwrap();
        let sum = sha256(&image).unwrap();
        assert_eq!(
            sum,
            "a93a4233a6310f543c3b561f31a3a089a32d8d87b8645f4ccc6260dbee937a9e"
        );
    }

    #[test]
    fn what_does_not_fit() {
        let file = |name: &str, size| (name.to_string(), vec![1; size]);
        assert!(
            card(&[file("LICENSE one", 1), file("LICENSE two", 1)])
                .unwrap_err()
                .0
                .contains("short name")
        );
        assert!(
            card(&[file("large", 254 << 20)])
                .unwrap_err()
                .0
                .contains("do not fit")
        );
    }

    #[test]
    fn mistakes_are_noticed() {
        let good = card(&[("terminal.example.toml".into(), vec![1; 5000])]).unwrap();
        assert_eq!(check(&good), Ok(()));
        for (at, what) in [
            (START + 7, "a copy of the boot sectors"),
            (START + RESERVED, "two equal FATs"),
        ] {
            let mut bad = good.clone();
            bad[at * SECTOR + 9] ^= 1;
            assert_eq!(check(&bad), Err(what.into()));
        }
        let good = card(&[("a".repeat(13), vec![])]).unwrap();
        assert_eq!(check(&good), Err("long names filled up".into()));
    }
}
