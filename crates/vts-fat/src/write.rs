//! Saving small files so that a power cut does no harm.
//!
//! Everything rests on the order of the writes, and on the disk writing a
//! block of 512 bytes as a whole or not at all:
//!
//! 1. The new contents go into free clusters. Nothing points to them yet, so
//!    until now the volume has the same files as before.
//! 2. One block is written that makes the file's entry in the directory point to
//!    the new clusters. Before it the old file is there, after it the new
//!    one, never none and never half of one.
//! 3. The entry of the `.bak` file is made to point to the old contents, also
//!    with one block, and what it had before is given back.
//!
//! The usual way, a temporary file that is renamed, takes several writes for
//! the rename on FAT, and in between there is no file with the name.
//!
//! A cut can leave clusters that are marked as used and belong to no file. They only
//! take up room, and any program that repairs volumes gives them back.

use vts_crypto::Secret;

use crate::{
    BLOCK, Blocks, Dir, Entry, Error, File, Kind, MAX_ENTRIES, PER_BLOCK, Result, Slot, Volume,
    long, name, short,
};

/// A disk that can be written.
pub trait BlocksMut: Blocks {
    /// Write one block. When this returns, the block is on the disk: the order of
    /// the writes matters.
    fn write(
        &mut self,
        block: u32,
        data: &[u8; BLOCK],
    ) -> impl Future<Output = core::result::Result<(), Self::Error>>;
}

/// The end of a chain in the FAT.
const END: u32 = 0x0fff_ffff;
const FREE: u32 = 0;
/// First byte of an entry that is not used any more.
const DELETED: u8 = 0xe5;
const READ_ONLY: u8 = 0x01;
/// "Archive": changed since the last backup.
const CHANGED: u8 = 0x20;
/// There is no clock, so files are from the first day that FAT knows, 1 January 1980:
/// time, then date.
const NO_TIME: [u8; 4] = [0, 0, 0x21, 0];
/// Tried for a short name that no other file in the directory has.
const MAX_ALIAS: u32 = 999;
const BACKUP: &str = ".bak";

/// What an entry says about a file's contents.
#[derive(Clone, Copy)]
struct Content {
    cluster: u32,
    size: u32,
    time: [u8; 4],
}

impl Content {
    const EMPTY: Content = Content {
        cluster: 0,
        size: 0,
        time: NO_TIME,
    };

    fn of(raw: &[u8; 32]) -> Self {
        Content {
            cluster: u32::from(short(raw, 20)) << 16 | u32::from(short(raw, 26)),
            size: long(raw, 28),
            time: [raw[22], raw[23], raw[24], raw[25]],
        }
    }

    fn put(&self, raw: &mut [u8; 32]) {
        let [a, b, c, d] = self.cluster.to_le_bytes();
        raw[11] |= CHANGED;
        raw[20..22].copy_from_slice(&[c, d]);
        raw[22..26].copy_from_slice(&self.time);
        raw[26..28].copy_from_slice(&[a, b]);
        raw[28..].copy_from_slice(&self.size.to_le_bytes());
    }
}

/// Contents whose chain of clusters is as long as the size says, and marked as used.
#[derive(Clone, Copy)]
struct Whole {
    content: Content,
    /// The last cluster of the chain, 0 without one. Chains that have any cluster in
    /// common also end in the same one, so this tells whether they do.
    last: u32,
}

impl<B: BlocksMut> Volume<B> {
    /// Write a file with these contents, new or in place of the old ones. The directory
    /// has to be there. With `keep_old` the old contents stay as a file with
    /// `.bak` after the name. If the file has these contents already, nothing is
    /// written, and the backup stays what it was. A backup also stays if the
    /// old contents are damaged, because it may be the only good copy.
    ///
    /// If the power goes, or the disk fails, the file has either the old or
    /// the new contents, whole. After an error the same call can be made
    /// again, unless the disk itself is the problem.
    ///
    /// If the future is dropped before it is ready, that is like a power cut at that
    /// moment.
    ///
    /// Names are ASCII. Files are written block by block, each one read back, so this
    /// is for small ones.
    pub async fn save(&mut self, path: &str, bytes: &[u8], keep_old: bool) -> Result<(), B::Error> {
        let (dir, name) = self.parent(path).await?;
        let mut buf = [0; name::MAX_NEW];
        let backup = with_suffix(name, BACKUP, &mut buf).ok_or(Error::BadName)?;
        if !name::is_good(name) {
            return Err(Error::BadName);
        }
        let directories = [
            self.check_directory(self.layout.root).await?,
            self.check_directory(dir.cluster).await?,
        ];
        let old = self.file(dir, name).await?;
        if let Some((_, old)) = &old
            && self.has(old, bytes).await?
        {
            return Ok(());
        }
        // Looked at before anything is written: on a damaged volume their clusters may
        // count as free, and then something new can end up in them.
        let old = match old {
            Some((slot, old)) => Some((slot, self.whole(old).await?)),
            None => None,
        };
        let backup_wanted = keep_old && matches!(old, Some((_, Some(_))));
        let mut old_backup = if keep_old && old.is_some() {
            self.file(dir, backup).await?
        } else {
            None
        };
        let older = match &old_backup {
            Some((_, older)) => self.whole(*older).await?,
            None => None,
        };
        // Two more, should the directory have to grow.
        let clusters = bytes.len().div_ceil(self.cluster_bytes() as usize);
        let mut from = 2;
        for _ in 0..clusters + 2 {
            from = self.free_cluster(from).await? + 1;
        }

        self.forget_free_count().await?;
        if backup_wanted && old_backup.is_none() {
            // Empty for now. What could go wrong with it does so before the
            // file itself is touched.
            self.create(dir, backup, Content::EMPTY).await?;
            old_backup = self.file(dir, backup).await?;
        }
        let Some((slot, old)) = old else {
            let new = self.store(bytes).await?;
            return self.create(dir, name, new).await;
        };
        let new = self.store(bytes).await?;
        self.point(&slot, new).await?;
        // Nothing is known about a damaged chain. It is left alone.
        let Some(old) = old else {
            return match old_backup {
                // The new contents may be in the clusters of this one.
                Some((slot, _)) if older.is_none() => self.point(&slot, Content::EMPTY).await,
                _ => Ok(()),
            };
        };
        let [root, dir] = directories;
        match old_backup {
            Some((slot, _)) => {
                self.point(&slot, old.content).await?;
                self.give_back(older, &[root, dir, old.last]).await
            }
            None => self.give_back(Some(old), &[root, dir]).await,
        }
    }

    /// Remove a file. A backup of it stays.
    #[expect(clippy::indexing_slicing, reason = "`get_mut` has checked `used`")]
    pub async fn remove(&mut self, path: &str) -> Result<(), B::Error> {
        let (dir, name) = self.parent(path).await?;
        let directories = [
            self.check_directory(self.layout.root).await?,
            self.check_directory(dir.cluster).await?,
        ];
        let (_, content) = self.file(dir, name).await?.ok_or(Error::NotFound)?;
        let content = self.whole(content).await?;
        let (_, place) = self.look_up(dir, name).await?.ok_or(Error::NotFound)?;
        self.forget_free_count().await?;
        // Its entries, by block: a name has 21 at most, so three blocks.
        let mut blocks = [(0, 0u16); 3];
        let mut used = 0;
        let mut at = place.start;
        for _ in 0..place.count {
            let slot = self.raw_entry(&mut at).await?.ok_or(Error::Damaged)?;
            if used == 0 || blocks[used - 1].0 != slot.block {
                *blocks.get_mut(used).ok_or(Error::Damaged)? = (slot.block, 0);
                used += 1;
            }
            blocks[used - 1].1 |= 1 << slot.index;
        }
        // The last one first: it has the short name, without which there is no file.
        for (block, entries) in blocks[..used].iter().rev() {
            let mut data = *self.load(*block).await?;
            for (i, raw) in data.as_chunks_mut::<32>().0.iter_mut().enumerate() {
                if entries & 1 << i != 0 {
                    raw[0] = DELETED;
                }
            }
            self.put(*block, &data).await?;
        }
        self.give_back(content, &directories).await
    }

    /// The directory of a path, and the name in it.
    async fn parent<'a>(&mut self, path: &'a str) -> Result<(Dir, &'a str), B::Error> {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        if dir.bytes().all(|b| b == b'/') {
            return Ok((self.root(), name));
        }
        match self.find(dir).await?.kind {
            Kind::Dir(dir) => Ok((dir, name)),
            Kind::File(_) => Err(Error::WrongKind),
        }
    }

    /// The file with this name, if there is one: its entry and what that says. An error
    /// if it is a directory or must not be changed.
    async fn file(&mut self, dir: Dir, name: &str) -> Result<Option<(Slot, Content)>, B::Error> {
        let Some((Entry { kind, .. }, place)) = self.look_up(dir, name).await? else {
            return Ok(None);
        };
        if matches!(kind, Kind::Dir(_)) {
            return Err(Error::WrongKind);
        }
        let mut at = place.start;
        for _ in 1..place.count {
            self.raw_entry(&mut at).await?;
        }
        let slot = self.raw_entry(&mut at).await?.ok_or(Error::Damaged)?;
        if slot.raw[11] & READ_ONLY != 0 {
            return Err(Error::Protected);
        }
        let content = Content::of(&slot.raw);
        Ok(Some((slot, content)))
    }

    /// Whether these are the contents of a file.
    async fn has(&mut self, content: &Content, bytes: &[u8]) -> Result<bool, B::Error> {
        if content.size as usize != bytes.len() {
            return Ok(false);
        }
        let mut file = File {
            size: content.size,
            pos: 0,
            cluster: content.cluster,
        };
        let mut buf = Secret::<BLOCK>::zero();
        for part in bytes.chunks(BLOCK) {
            match self.read(&mut file, buf.expose_mut()).await {
                Ok(len) if buf.expose().get(..len) == Some(part) => {}
                Ok(_) | Err(Error::Damaged) => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }

    /// A directory whose clusters are not all marked as used would be
    /// overwritten by the next file. So the chain has to be whole. Returns its last
    /// cluster.
    async fn check_directory(&mut self, mut cluster: u32) -> Result<u32, B::Error> {
        for _ in 0..=MAX_ENTRIES / self.entries_per_cluster() {
            match self.after(cluster).await? {
                Some(next) => cluster = next,
                None => return Ok(cluster),
            }
        }
        Err(Error::Damaged)
    }

    /// Write into free clusters.
    #[expect(clippy::indexing_slicing, reason = "a part is a block at most")]
    async fn store(&mut self, bytes: &[u8]) -> Result<Content, B::Error> {
        let mut content = Content {
            size: u32::try_from(bytes.len()).map_err(|_| Error::Full)?,
            ..Content::EMPTY
        };
        let mut last = None;
        for piece in bytes.chunks(self.cluster_bytes() as usize) {
            let cluster = self.free_cluster(last.map_or(2, |c| c + 1)).await?;
            let first = self.first_block(cluster)?;
            for (block, part) in (first..).zip(piece.chunks(BLOCK)) {
                let mut data = Secret::zero();
                data.expose_mut()[..part.len()].copy_from_slice(part);
                self.put(block, data.expose()).await?;
            }
            // The end first, so that no chain ever leads to a free cluster.
            self.link(cluster, END).await?;
            match last {
                Some(last) => self.link(last, cluster).await?,
                None => content.cluster = cluster,
            }
            last = Some(cluster);
        }
        Ok(content)
    }

    /// Make an entry point to other contents, with one write.
    #[expect(clippy::indexing_slicing, reason = "a slot is inside its block")]
    async fn point(&mut self, slot: &Slot, content: Content) -> Result<(), B::Error> {
        let mut data = *self.load(slot.block).await?;
        content.put(&mut data.as_chunks_mut::<32>().0[slot.index]);
        self.put(slot.block, &data).await
    }

    /// Contents that can be kept or given back. If the chain is not as long as the
    /// file, or has clusters that are not marked as used, something is wrong with it
    /// and it may belong to others as well. Then there is no answer, and it has to be
    /// left alone.
    async fn whole(&mut self, content: Content) -> Result<Option<Whole>, B::Error> {
        let clusters = content.size.div_ceil(self.cluster_bytes());
        if clusters == 0 {
            return Ok(Some(Whole {
                content: Content::EMPTY,
                last: 0,
            }));
        }
        if clusters > self.layout.last_cluster {
            return Ok(None);
        }
        let mut cluster = content.cluster;
        for left in (0..clusters).rev() {
            cluster = match self.after(cluster).await {
                Ok(Some(next)) if left != 0 => next,
                Ok(None) if left == 0 => break,
                Ok(_) | Err(Error::Damaged) => return Ok(None),
                Err(e) => return Err(e),
            };
        }
        Ok(Some(Whole {
            content,
            last: cluster,
        }))
    }

    /// Mark the clusters of a file as free that no entry points to any more. Not if
    /// something else ends in the same cluster: two entries for the same clusters are not
    /// our work, but possible.
    async fn give_back(&mut self, old: Option<Whole>, others: &[u32]) -> Result<(), B::Error> {
        let Some(Whole { content, last }) = old else {
            return Ok(());
        };
        if others.contains(&last) {
            return Ok(());
        }
        let mut cluster = (content.size != 0).then_some(content.cluster);
        while let Some(this) = cluster {
            cluster = self.after(this).await?;
            self.link(this, FREE).await?;
        }
        Ok(())
    }

    /// Make a new file. All of its entries are in one block, so that they
    /// appear with one write.
    #[expect(
        clippy::indexing_slicing,
        reason = "slots are inside a block, and `is_good` names need fewer entries than one has"
    )]
    async fn create(&mut self, dir: Dir, name: &str, content: Content) -> Result<(), B::Error> {
        let alias = self.new_alias(dir, name).await?;
        let parts = name::parts(name, &alias);
        let mut entries = [[0; 32]; PER_BLOCK];
        name::write_long(name, &alias, &mut entries[..parts]);
        entries[parts][..11].copy_from_slice(&alias);
        content.put(&mut entries[parts]);
        let entries = &entries[..=parts];

        let mut at = dir;
        let mut run = 0;
        let end = loop {
            let Some(slot) = self.raw_entry(&mut at).await? else {
                break None;
            };
            if slot.index == 0 {
                run = 0;
            }
            match slot.raw[0] {
                0 => break Some(slot),
                DELETED => run += 1,
                _ => run = 0,
            }
            if run == entries.len() {
                let mut data = *self.load(slot.block).await?;
                let first = slot.index + 1 - run;
                data.as_chunks_mut().0[first..=slot.index].copy_from_slice(entries);
                return self.put(slot.block, &data).await;
            }
        };
        // Behind the last entry. There has to be a free one after ours, which is the
        // end; what follows is not always zero as it should be.
        if let Some(end) = &end
            && end.index + entries.len() < PER_BLOCK
        {
            let mut data = *self.load(end.block).await?;
            let (ours, rest) = data.as_chunks_mut().0[end.index..].split_at_mut(entries.len());
            ours.copy_from_slice(entries);
            rest.fill([0; 32]);
            return self.put(end.block, &data).await;
        }
        // Into the next block, which does not count yet.
        let mut data = [0; BLOCK];
        data.as_chunks_mut().0[..entries.len()].copy_from_slice(entries);
        let after_cluster = self.first_block(at.cluster)? + self.layout.blocks_per_cluster;
        match end.as_ref().map(|end| end.block + 1) {
            Some(block) if block < after_cluster => self.put(block, &data).await?,
            _ => match self.after(at.cluster).await? {
                Some(next) => self.put(self.first_block(next)?, &data).await?,
                None => self.grow(&at, &data).await?,
            },
        }
        // Now it does: the free entries before it are no longer the end.
        if let Some(end) = end {
            let mut data = *self.load(end.block).await?;
            for raw in &mut data.as_chunks_mut::<32>().0[end.index..] {
                raw[0] = DELETED;
            }
            self.put(end.block, &data).await?;
        }
        Ok(())
    }

    /// One more cluster for a directory, with this as its first block. `at`
    /// is in the last one.
    async fn grow(&mut self, at: &Dir, data: &[u8; BLOCK]) -> Result<(), B::Error> {
        if at.seen + 2 * self.entries_per_cluster() > MAX_ENTRIES {
            return Err(Error::Full);
        }
        let cluster = self.free_cluster(2).await?;
        let first = self.first_block(cluster)?;
        for block in first + 1..first + self.layout.blocks_per_cluster {
            self.put(block, &[0; BLOCK]).await?;
        }
        self.put(first, data).await?;
        self.link(cluster, END).await?;
        self.link(at.cluster, cluster).await
    }

    /// A short name that is not in the directory yet.
    async fn new_alias(&mut self, dir: Dir, name: &str) -> Result<[u8; 11], B::Error> {
        for alias in (0..=MAX_ALIAS).filter_map(|n| name::alias(name, n)) {
            let mut at = dir;
            loop {
                match self.raw_entry(&mut at).await? {
                    Some(slot) if slot.raw[0] != 0 => {
                        let is_long = slot.raw[11] & 0x3f == 0x0f;
                        if !is_long && slot.raw[..11] == alias {
                            break;
                        }
                    }
                    _ => return Ok(alias),
                }
            }
        }
        Err(Error::Full)
    }

    /// The first free cluster from this one on.
    async fn free_cluster(&mut self, from: u32) -> Result<u32, B::Error> {
        for cluster in from..=self.layout.last_cluster {
            let block = self.load(self.layout.fat + cluster / 128).await?;
            if long(block, (cluster % 128) as usize * 4) & END == FREE {
                return Ok(cluster);
            }
        }
        Err(Error::Full)
    }

    /// Set what comes after a cluster, in all FATs.
    #[expect(
        clippy::indexing_slicing,
        reason = "an entry of the FAT is inside its block"
    )]
    async fn link(&mut self, cluster: u32, next: u32) -> Result<(), B::Error> {
        self.first_block(cluster)?;
        let block = self.layout.fat + cluster / 128;
        let at = (cluster % 128) as usize * 4;
        let mut data = *self.load(block).await?;
        // The highest four bits stay as they are.
        let value = long(&data, at) & !END | next;
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        for copy in 0..self.layout.copies {
            self.put(block + copy * self.layout.fat_blocks, &data)
                .await?;
        }
        Ok(())
    }

    /// Say that nobody knows how many clusters are free, instead of
    /// keeping the count right. It is only a hint, and this is one of its values.
    async fn forget_free_count(&mut self) -> Result<(), B::Error> {
        let Some(block) = self.layout.info else {
            return Ok(());
        };
        let mut data = *self.load(block).await?;
        let is_info = long(&data, 0) == 0x4161_5252
            && long(&data, 484) == 0x6141_7272
            && long(&data, 508) == 0xaa55_0000;
        // The count, and where to look for a free one.
        if is_info && data[488..496] != [0xff; 8] {
            data[488..496].fill(0xff);
            self.put(block, &data).await?;
        }
        Ok(())
    }

    /// Write a block and see that it is there: cards that have reached the end of
    /// their life may take writes and drop them.
    async fn put(&mut self, block: u32, data: &[u8; BLOCK]) -> Result<(), B::Error> {
        if self.cached == Some(block) {
            self.cached = None;
        }
        self.disk.write(block, data).await?;
        let mut now = Secret::zero();
        self.disk.read(block, now.expose_mut()).await?;
        if now.expose() != data {
            return Err(Error::NotWritten);
        }
        Ok(())
    }
}

fn with_suffix<'a>(name: &str, suffix: &str, buf: &'a mut [u8]) -> Option<&'a str> {
    let len = name.len() + suffix.len();
    let buf = buf.get_mut(..len)?;
    let (start, end) = buf.split_at_mut(name.len());
    start.copy_from_slice(name.as_bytes());
    end.copy_from_slice(suffix.as_bytes());
    core::str::from_utf8(buf).ok()
}
