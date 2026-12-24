//! A small formatter of the tests' own, and the disk it writes on.

#![allow(dead_code, reason = "each test uses a part of it")]

pub(crate) mod volume;

use std::collections::HashMap;

use vts_fat::{BLOCK, Blocks};

pub(crate) use volume::Volume;

pub(crate) const START: u32 = 63;
pub(crate) const RESERVED: u32 = 32;
pub(crate) const CLUSTERS: u32 = 70_000;
pub(crate) const FAT_BLOCKS: u32 = (CLUSTERS + 2).div_ceil(128);
pub(crate) const PER_CLUSTER: u32 = 2;
pub(crate) const SIZE: u32 = RESERVED + 2 * FAT_BLOCKS + CLUSTERS * PER_CLUSTER;
pub(crate) const CLUSTER: usize = PER_CLUSTER as usize * BLOCK;
pub(crate) const END: u32 = 0x0fff_ffff;

#[derive(Clone)]
pub(crate) struct Disk {
    pub blocks: HashMap<u32, [u8; BLOCK]>,
    pub count: u32,
    /// Blocks read, and the number at which reading fails (once).
    pub reads: u32,
    pub fail_at: Option<u32>,
}

impl Blocks for Disk {
    type Error = &'static str;

    fn count(&self) -> u32 {
        self.count
    }

    async fn read(&mut self, first: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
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
    pub(crate) fn put(&mut self, block: u32, at: usize, bytes: &[u8]) {
        self.blocks.entry(block).or_insert([0; BLOCK])[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Change the boot sector.
    pub(crate) fn boot(mut self, at: usize, bytes: &[u8]) -> Self {
        self.put(START, at, bytes);
        self
    }

    /// Set an entry in both FATs, with something in the bits that mean nothing.
    pub(crate) fn link(&mut self, cluster: u32, next: u32) {
        for fat in 0..2 {
            let block = START + RESERVED + fat * FAT_BLOCKS + cluster / 128;
            self.put(
                block,
                cluster as usize % 128 * 4,
                &(next | 0xa000_0000).to_le_bytes(),
            );
        }
    }

    pub(crate) fn fill(&mut self, cluster: u32, bytes: &[u8]) {
        let first = START + RESERVED + 2 * FAT_BLOCKS + (cluster - 2) * PER_CLUSTER;
        for (i, part) in bytes.chunks(BLOCK).enumerate() {
            self.put(first + i as u32, 0, part);
        }
    }

    /// Put bytes into these clusters and link them.
    pub(crate) fn chain(&mut self, clusters: &[u32], bytes: &[u8]) {
        for (i, part) in bytes.chunks(CLUSTER).enumerate() {
            self.fill(clusters[i], part);
        }
        for pair in clusters.windows(2) {
            self.link(pair[0], pair[1]);
        }
        self.link(*clusters.last().unwrap(), END);
    }
}

pub(crate) fn short(name: &[u8; 11], attributes: u8, cluster: u32, size: u32) -> [u8; 32] {
    let mut e = [0; 32];
    e[..11].copy_from_slice(name);
    e[11] = attributes;
    e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    e[28..].copy_from_slice(&size.to_le_bytes());
    e
}

/// The entries of a long name, for this short one.
pub(crate) fn long(name: &str, alias: &[u8; 11]) -> Vec<[u8; 32]> {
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

pub(crate) fn content(len: usize) -> Vec<u8> {
    (0..len as u32)
        .map(|i| (i.wrapping_mul(0x9e37_79b9) >> 24) as u8)
        .collect()
}

pub(crate) const LONG: &str = "Ключ для сервера – 🔑 żółw.toml";
pub(crate) const BIG: usize = 5 * CLUSTER + 700;

/// The root directory: more than one cluster, its second one far away.
pub(crate) fn root() -> Vec<[u8; 32]> {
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

pub(crate) fn disk() -> Disk {
    disk_with(&root())
}

pub(crate) fn disk_with(root: &[[u8; 32]]) -> Disk {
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

/// Random numbers that are the same every time.
pub(crate) struct Rand(pub u64);

impl Rand {
    pub(crate) fn below(&mut self, n: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(0x5851_f42d_4c95_7f2d)
            .wrapping_add(0x1405_7b7e_f767_814f);
        ((self.0 >> 33) % u64::from(n)) as u32
    }
}
