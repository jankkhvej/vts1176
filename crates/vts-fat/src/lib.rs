//! A small FAT32: reads files, and saves small ones.
//!
//! [`Volume::mount`] finds the first FAT32 partition of a disk (or a disk
//! that is one volume without a partition table), [`Volume::find`] a file by its
//! path, [`Volume::next`] goes through a directory and [`Volume::read`]
//! reads a file from start to end. The disk is behind [`Blocks`].
//! [`Volume::save`] and [`Volume::remove`] need [`BlocksMut`]; how they keep the
//! files safe when the power goes is described there.
//!
//! The disk is not trusted: whatever is on it, no call panics or runs
//! without end. Numbers are checked against the size of the volume, a
//! directory has at most [`MAX_ENTRIES`] entries, and a file is no larger than
//! the volume, so a cluster chain that runs in a circle ends as well.
//!
//! Everything that needs the disk is `async`, so that whoever waits for the
//! disk can do something else meanwhile. There is no runtime behind it: the
//! caller polls the future, and wakers are not used. Between two polls there is
//! at most the work on one block, or a few hundred looks at the same one.
//!
//! Copies of a file's blocks are wiped after use, because the file may be a key.
//! That leaves the caller's own buffers, and the card itself, where the old contents
//! of a file stay in clusters that are free now.
//!
//! Nothing is allocated, and an error while reading changes nothing: the
//! same call can be made again.
//!
//! Written from Microsoft's "FAT32 File System Specification", version 1.03.

#![no_std]
// The data come from outside: no index or number without a check, or a reason.
#![cfg_attr(
    not(test),
    warn(clippy::cast_possible_truncation, clippy::indexing_slicing)
)]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(missing_docs)]
#![forbid(unsafe_code)]

mod name;
mod write;

use core::future::poll_fn;
use core::ops::Range;
use core::task::Poll;

pub use name::Name;
pub use write::BlocksMut;

use vts_crypto::Secret;

/// Bytes in a block of the disk, and in a sector of the volumes we read.
pub const BLOCK: usize = BLOCK_BYTES as usize;
const BLOCK_BYTES: u32 = 512;
/// How often the block in memory is used before the caller gets a turn. On a
/// damaged volume a chain can run in a circle within one block for long.
const HITS: u32 = 256;
/// The most entries that a directory can have (2 MB of them).
pub const MAX_ENTRIES: u32 = 65_536;

/// A disk.
pub trait Blocks {
    /// What can go wrong with it.
    type Error;
    /// Its size.
    fn count(&self) -> u32;
    /// Fill `buf`, whole blocks, from block `first` on. All of them are on the disk.
    fn read(
        &mut self,
        first: u32,
        buf: &mut [u8],
    ) -> impl Future<Output = core::result::Result<(), Self::Error>>;
}

/// Why something did not work.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error<E> {
    /// The disk could not be read.
    Disk(E),
    /// There is no FAT32 volume.
    NoVolume,
    /// There is one of a kind that we cannot read.
    Unsupported,
    /// The volume contradicts itself.
    Damaged,
    /// There is no file or directory of this name.
    NotFound,
    /// A file where a directory should be, or the other way round.
    WrongKind,
    /// The volume or the directory has no room.
    Full,
    /// Not a name that we give to files.
    BadName,
    /// The file is marked as read only.
    Protected,
    /// What was written is not what the disk has now.
    NotWritten,
}

impl<E> From<E> for Error<E> {
    fn from(e: E) -> Self {
        Error::Disk(e)
    }
}

type Result<T, E> = core::result::Result<T, Error<E>>;

/// Where everything is, in blocks of the disk and clusters of the volume.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Layout {
    /// The FAT that is in use.
    fat: u32,
    /// FATs to write, this one and those after it, and their size.
    copies: u32,
    fat_blocks: u32,
    /// The block with the count of free clusters.
    info: Option<u32>,
    /// Cluster 2.
    data: u32,
    blocks_per_cluster: u32,
    /// Clusters are numbered from 2 to this one.
    last_cluster: u32,
    root: u32,
}

/// A FAT32 volume on a disk.
pub struct Volume<B> {
    disk: B,
    layout: Layout,
    /// One block of the FAT, of a directory, or an end of a file.
    block: Secret<BLOCK>,
    /// Which one it is.
    cached: Option<u32>,
    /// How often it was used since the caller last had a turn.
    hits: u32,
}

/// A place in a directory.
#[derive(Clone, Copy, Debug)]
pub struct Dir {
    cluster: u32,
    /// The next entry, counted within the cluster.
    entry: u32,
    /// Entries seen so far.
    seen: u32,
    done: bool,
}

/// One entry of 32 bytes and where it is.
struct Slot {
    block: u32,
    /// Counted within the block.
    index: usize,
    raw: [u8; 32],
}

/// Where a directory has the entries of one file.
#[derive(Clone, Copy)]
struct Place {
    /// The first one, which may be a part of the long name.
    start: Dir,
    count: usize,
}

/// Entries in a block.
const PER_BLOCK: usize = ENTRIES as usize;
const ENTRIES: u32 = BLOCK_BYTES / 32;

/// An open file and the place in it. After the file was saved or removed
/// this is of no use any more.
#[derive(Clone, Copy, Debug)]
pub struct File {
    size: u32,
    pos: u32,
    /// The cluster of the last byte read (of the first one at the start).
    cluster: u32,
}

impl File {
    /// Its length in bytes.
    pub fn size(&self) -> u32 {
        self.size
    }
}

/// A file or a directory, ready to be read.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// A file.
    File(File),
    /// A directory.
    Dir(Dir),
}

/// What a directory says about a file or a directory in it.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    /// The name, as the directory has it.
    pub name: Name,
    /// What it is.
    pub kind: Kind,
}

impl<B: Blocks> Volume<B> {
    /// Find the volume: in the first partition with a type of FAT32 that holds
    /// one, else on the disk as a whole.
    pub async fn mount(mut disk: B) -> Result<Self, B::Error> {
        let mut block = [0; BLOCK];
        let count = disk.count();
        if count == 0 {
            return Err(Error::NoVolume);
        }
        disk.read(0, &mut block).await?;
        if !has_signature(&block) {
            return Err(Error::NoVolume);
        }
        let whole = layout(&block, 0..count);
        // Four entries of 16 bytes: the type at 4, first block at 8, size at 12.
        let mut problem = None;
        for entry in block[446..510].as_chunks::<16>().0 {
            let (first, size) = (long(entry, 8), long(entry, 12));
            if !matches!(entry[4], 0x0b | 0x0c) {
                continue;
            }
            let found = match first.checked_add(size) {
                Some(end) if (1..count).contains(&first) && end <= count => {
                    let mut boot = [0; BLOCK];
                    disk.read(first, &mut boot).await?;
                    layout(&boot, first..end)
                }
                _ => Err(Problem::Damaged),
            };
            match found {
                Ok(layout) => return Ok(Self::with(disk, layout)),
                Err(p) => problem = problem.or(Some(p)),
            }
        }
        match (whole, problem) {
            (Ok(layout), _) => Ok(Self::with(disk, layout)),
            (_, Some(Problem::Unsupported)) => Err(Error::Unsupported),
            (_, Some(Problem::Damaged)) => Err(Error::Damaged),
            _ => Err(Error::NoVolume),
        }
    }

    fn with(disk: B, layout: Layout) -> Self {
        Volume {
            disk,
            layout,
            block: Secret::zero(),
            cached: None,
            hits: 0,
        }
    }

    /// The disk, also to use it for something else in between.
    pub fn disk(&mut self) -> &mut B {
        &mut self.disk
    }

    /// Size of the space for files, in blocks.
    pub fn size(&self) -> u32 {
        (self.layout.last_cluster - 1) * self.layout.blocks_per_cluster
    }

    /// Size of a cluster in bytes.
    pub fn cluster_bytes(&self) -> u32 {
        self.layout.blocks_per_cluster * BLOCK_BYTES
    }

    /// The root directory.
    pub fn root(&self) -> Dir {
        Dir::at(self.layout.root)
    }

    /// The file or directory at a path like `keys/id_ed25519`, from the root
    /// on. Upper and lower case are the same.
    pub async fn find(&mut self, path: &str) -> Result<Entry, B::Error> {
        let mut dir = Some(self.root());
        let mut found = None;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let here = dir.ok_or(Error::WrongKind)?;
            let (entry, _) = self.look_up(here, part).await?.ok_or(Error::NotFound)?;
            dir = match entry.kind {
                Kind::Dir(d) => Some(d),
                Kind::File(_) => None,
            };
            found = Some(entry);
        }
        found.ok_or(Error::NotFound)
    }

    /// Look for a name in a directory, from this place on.
    async fn look_up(
        &mut self,
        mut dir: Dir,
        name: &str,
    ) -> Result<Option<(Entry, Place)>, B::Error> {
        while let Some(found) = self.next_placed(&mut dir).await? {
            if found.0.name.is(name) {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// Open the file at a path.
    pub async fn open(&mut self, path: &str) -> Result<File, B::Error> {
        match self.find(path).await?.kind {
            Kind::File(f) => Ok(f),
            Kind::Dir(_) => Err(Error::WrongKind),
        }
    }

    /// The next entry of a directory, `None` at its end. Volume labels, `.` and
    /// `..` are left out.
    pub async fn next(&mut self, dir: &mut Dir) -> Result<Option<Entry>, B::Error> {
        Ok(self.next_placed(dir).await?.map(|(entry, _)| entry))
    }

    async fn next_placed(&mut self, dir: &mut Dir) -> Result<Option<(Entry, Place)>, B::Error> {
        // Only a success moves the caller's place.
        let mut at = *dir;
        let mut long_name = name::Long::new();
        let mut long_start = at;
        let entry = loop {
            let before = at;
            let Some(Slot { raw, .. }) = self.raw_entry(&mut at).await? else {
                break None;
            };
            let attributes = raw[11];
            match raw[0] {
                // Free, this one and all after it.
                0 => {
                    at.done = true;
                    break None;
                }
                0xe5 => long_name.clear(),
                _ if attributes & 0x3f == 0x0f => {
                    if name::starts_long(&raw) {
                        long_start = before;
                    }
                    long_name.add(&raw);
                }
                // The label of the volume; `.` and `..`.
                _ if attributes & 0x08 != 0 => long_name.clear(),
                b'.' => long_name.clear(),
                _ => {
                    let (name, parts) = long_name.finish(&raw);
                    let place = Place {
                        start: if parts == 0 { before } else { long_start },
                        count: parts + 1,
                    };
                    let cluster = u32::from(short(&raw, 20)) << 16 | u32::from(short(&raw, 26));
                    let kind = if attributes & 0x10 != 0 {
                        Kind::Dir(Dir::at(cluster))
                    } else {
                        Kind::File(File {
                            size: long(&raw, 28),
                            pos: 0,
                            cluster,
                        })
                    };
                    break Some((Entry { name, kind }, place));
                }
            }
        };
        *dir = at;
        Ok(entry)
    }

    /// Read on in a file until `buf` is full or the file ends; returns how much it
    /// was, 0 at the end.
    #[expect(
        clippy::indexing_slicing,
        reason = "`total` and `skip` are limited where they are made"
    )]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a part is no longer than what is left of the file"
    )]
    pub async fn read(&mut self, file: &mut File, buf: &mut [u8]) -> Result<usize, B::Error> {
        // Larger than the volume: not a file that can be there.
        if u64::from(file.size) > u64::from(self.size()) * BLOCK as u64 {
            return Err(Error::Damaged);
        }
        let mut at = *file;
        let left = usize::try_from(at.size - at.pos).unwrap_or(usize::MAX);
        let total = buf.len().min(left);
        let mut rest = &mut buf[..total];
        while !rest.is_empty() {
            let in_cluster = at.pos % self.cluster_bytes();
            if in_cluster == 0 && at.pos != 0 {
                at.cluster = self.after(at.cluster).await?.ok_or(Error::Damaged)?;
            }
            let first = self.first_block(at.cluster)? + in_cluster / BLOCK_BYTES;
            let skip = in_cluster as usize % BLOCK;
            let part = if skip == 0 && rest.len() >= BLOCK {
                // Whole blocks go straight to the caller, up to a cluster.
                let to_end = (self.cluster_bytes() - in_cluster) as usize;
                let (part, more) = rest.split_at_mut(to_end.min(rest.len() / BLOCK * BLOCK));
                self.disk.read(first, part).await?;
                rest = more;
                part.len()
            } else {
                let (part, more) = rest.split_at_mut(rest.len().min(BLOCK - skip));
                let block = self.load(first).await?;
                part.copy_from_slice(&block[skip..skip + part.len()]);
                rest = more;
                part.len()
            };
            at.pos += part as u32;
        }
        *file = at;
        Ok(total)
    }

    /// The next entry of a directory, used or not. `None` at its end.
    #[expect(clippy::indexing_slicing, reason = "the index is a remainder")]
    async fn raw_entry(&mut self, at: &mut Dir) -> Result<Option<Slot>, B::Error> {
        if at.done {
            return Ok(None);
        }
        if at.entry == self.entries_per_cluster() {
            match self.after(at.cluster).await? {
                Some(next) => (at.cluster, at.entry) = (next, 0),
                None => {
                    at.done = true;
                    return Ok(None);
                }
            }
        }
        if at.seen == MAX_ENTRIES {
            return Err(Error::Damaged);
        }
        let block = self.first_block(at.cluster)? + at.entry / ENTRIES;
        let index = at.entry as usize % PER_BLOCK;
        let raw = self.load(block).await?.as_chunks::<32>().0[index];
        at.entry += 1;
        at.seen += 1;
        Ok(Some(Slot { block, index, raw }))
    }

    fn entries_per_cluster(&self) -> u32 {
        self.layout.blocks_per_cluster * ENTRIES
    }

    /// The cluster after this one in its chain, `None` after the last one.
    async fn after(&mut self, cluster: u32) -> Result<Option<u32>, B::Error> {
        self.first_block(cluster)?;
        let block = self.load(self.layout.fat + cluster / 128).await?;
        // The highest four bits mean nothing.
        match long(block, (cluster % 128) as usize * 4) & 0x0fff_ffff {
            0x0fff_fff8.. => Ok(None),
            next => {
                // Free (0), reserved (1), bad or beyond the volume.
                self.first_block(next)?;
                Ok(Some(next))
            }
        }
    }

    /// Where a cluster is on the disk, if there is such a cluster.
    fn first_block(&self, cluster: u32) -> Result<u32, B::Error> {
        let l = &self.layout;
        if !(2..=l.last_cluster).contains(&cluster) {
            return Err(Error::Damaged);
        }
        Ok(l.data + (cluster - 2) * l.blocks_per_cluster)
    }

    async fn load(&mut self, block: u32) -> Result<&[u8; BLOCK], B::Error> {
        self.hits += 1;
        if self.cached != Some(block) {
            self.hits = 0;
            // Whatever a failed read leaves behind does not count.
            self.cached = None;
            self.disk.read(block, self.block.expose_mut()).await?;
            self.cached = Some(block);
        } else if self.hits >= HITS {
            self.hits = 0;
            pause().await;
        }
        Ok(self.block.expose())
    }
}

/// Give the caller a turn: not ready the first time it is polled.
async fn pause() {
    let mut polled = false;
    poll_fn(|_| {
        if core::mem::replace(&mut polled, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

impl Dir {
    fn at(cluster: u32) -> Self {
        Dir {
            cluster,
            entry: 0,
            seen: 0,
            done: false,
        }
    }
}

enum Problem {
    NotFat32,
    Unsupported,
    Damaged,
}

/// Read a boot sector. The volume may use the blocks in `place`.
fn layout(boot: &[u8; BLOCK], place: Range<u32>) -> core::result::Result<Layout, Problem> {
    let block_bytes = short(boot, 11);
    let blocks_per_cluster = u32::from(boot[13]);
    let reserved = u32::from(short(boot, 14));
    let fats = u32::from(boot[16]);
    // A jump instruction and sizes that make sense, or it is something else.
    let jump = boot[0] == 0xeb && boot[2] == 0x90 || boot[0] == 0xe9;
    if !has_signature(boot)
        || !jump
        || !matches!(block_bytes, 512 | 1024 | 2048 | 4096)
        || !blocks_per_cluster.is_power_of_two()
        || reserved == 0
        || fats == 0
    {
        return Err(Problem::NotFat32);
    }
    // The specification tells FAT32 by the number of clusters. Small volumes
    // that break that rule exist, and these two fields are zero on FAT32 only:
    // entries in a fixed root directory, and the old size of a FAT.
    if short(boot, 17) != 0 || short(boot, 22) != 0 {
        return Err(Problem::NotFat32);
    }
    // Version 0.0 is the only one there is.
    if block_bytes as usize != BLOCK || short(boot, 42) != 0 {
        return Err(Problem::Unsupported);
    }
    let total = long(boot, 32);
    let fat_blocks = long(boot, 36);
    let flags = short(boot, 40);
    let root = long(boot, 44);
    let info = u32::from(short(boot, 48));
    // Bit 7: only one FAT is kept up to date, the one in bits 3:0.
    let (active, copies) = match flags & 0x80 {
        0 => (0, fats),
        _ => (u32::from(flags & 0x0f), 1),
    };
    let before_data = fat_blocks
        .checked_mul(fats)
        .and_then(|n| n.checked_add(reserved))
        .filter(|n| *n < total)
        .ok_or(Problem::Damaged)?;
    let clusters = (total - before_data) / blocks_per_cluster;
    // Every cluster has an entry of four bytes in the FAT; two more come first.
    let entries = u64::from(fat_blocks) * (BLOCK as u64 / 4);
    let last_cluster = clusters + 1;
    if total > place.end - place.start
        || clusters == 0
        || last_cluster >= 0x0fff_fff7
        || u64::from(last_cluster) >= entries
        || active >= fats
        || !(2..=last_cluster).contains(&root)
    {
        return Err(Problem::Damaged);
    }
    Ok(Layout {
        fat: place.start + reserved + active * fat_blocks,
        copies,
        fat_blocks,
        info: (1..reserved).contains(&info).then(|| place.start + info),
        data: place.start + before_data,
        blocks_per_cluster,
        last_cluster,
        root,
    })
}

fn has_signature(block: &[u8; BLOCK]) -> bool {
    block[510..] == [0x55, 0xaa]
}

/// Numbers are little-endian. The callers' offsets are inside the block.
#[expect(
    clippy::indexing_slicing,
    reason = "constant offsets, or places in a FAT below 128"
)]
fn short(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

#[expect(clippy::indexing_slicing, reason = "as in `short`")]
fn long(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
