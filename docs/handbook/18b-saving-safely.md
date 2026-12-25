# 18b. Saving when the plug may be pulled

A terminal has no "shut down". People switch it off at the wall. If that happens while the settings are being saved, they must still be there the next time. They may be the old ones or the new ones, but never something in between. This chapter follows one save, write by write, and asks at each step: what if the power goes *now*?

**You need:** [chapter 18](18-sd-and-fat.md) (clusters, the FAT, directory records). **Code:** [`vts-fat/src/write.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/write.rs), [`vts-fat/tests/write.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/tests/write.rs).

## The question

A file is replaced by many separate writes, and each of them may be the last. In which order must they come, so that there is a whole file at every moment?

## The idea

### A signpost

A village shop moves into a new building. The careless way is to tear the old one down and build the new one in its place. For months there is no shop. The careful way is to build the new one next door while the old one is open. On the last evening somebody turns the signpost at the crossroads. Before that all customers find the old shop, and afterwards the new one. Turning a sign takes one moment, and there is no half-turned state in which people arrive nowhere.

In FAT32 the signpost is the record in the directory. It has the number of the first cluster and the size. The name is looked up there and nowhere else. So:

1. Write the new contents into *free* clusters. Nothing points to them, so nobody can see them.
2. Change the record so that it points to them. This is a write of **one block**.
3. Clear up what is no longer needed.

A change that happens completely or not at all is called *atomic*, after the Greek word for indivisible.

### Two ways that do not work

**Overwrite the old contents.** After a power cut in the middle, the beginning of the file is new and the end is old.

**Write a second file, delete the first, rename the second.** Many programs do this on other file systems, where renaming *over* an existing file is one indivisible step. On FAT it is several writes. Between them there is no file with the right name.

> [!IMPORTANT]
> Step 2 is only as indivisible as the card makes it. The method assumes that the card stores a block of 512 bytes as a whole or not at all when the power goes, and leaves its other blocks alone. The comment at the top of `write.rs` and [the brief](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md?plain=1#L342) say so openly. We have no document that promises it for SD cards, and no program can make up for a card that behaves differently.

## One save, write by write

Here is the log of a real save. The card was made by the project's own tool, and it had been saved to once before. The file `terminal.toml` has 3,100 bytes in clusters 5 and 6. Its backup `terminal.toml.bak` has 3,000 bytes in clusters 3 and 4. Now 3,200 new bytes are saved. The numbers were recorded with the code of v0.1.2 and a disk in memory that writes down each access.

| Write | What | Name leads to | Backup leads to |
| --- | --- | --- | --- |
| 1 to 4 | cluster 7: the first 2,048 bytes | old | older |
| 5, 6 | FAT 1 and FAT 2: entry 7 = end | old | older |
| 7 to 9 | cluster 8: the other 1,152 bytes | old | older |
| 10, 11 | FAT 1 and FAT 2: entry 8 = end | old | older |
| 12, 13 | FAT 1 and FAT 2: entry 7 = 8 | old | older |
| **14** | **directory: `terminal.toml` = cluster 7, 3,200 bytes** | **new** | older |
| 15 | directory: `terminal.toml.bak` = cluster 5, 3,100 bytes | new | old |
| 16, 17 | FAT 1 and FAT 2: entry 3 = free | new | old |
| 18, 19 | FAT 1 and FAT 2: entry 4 = free | new | old |

Read the third column from top to bottom. It changes once. The fourth column changes once, later. In no row is one of them broken.

You may wonder why there are two FATs. The format keeps a second copy of the table for the case that one is damaged. Each change goes into both.

## The path through the code

### First, everything that can go wrong without a write

`save` begins with questions. Is the name good? Are the directories whole? Does the file have these contents already? In that case it returns, and nothing is written. This saves the card, and it saves the backup: if you save the same settings twice, the backup is still the version *before*, and not a copy of the present one.

Then the chains of the old file and of the old backup are followed to their ends. [`whole`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/write.rs#L321-L349) returns `None` for a chain that does not fit the size. Last comes the space:

[`crates/vts-fat/src/write.rs`, lines 144 to 149](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/write.rs#L144-L149)

```rust
        // Two more, should the directory have to grow.
        let clusters = bytes.len().div_ceil(self.cluster_bytes() as usize);
        let mut from = 2;
        for _ in 0..clusters + 2 {
            from = self.free_cluster(from).await? + 1;
        }
```

It looks for as many free clusters as the file needs, and two more in case a directory has to grow. If the card is full, the `?` leaves the function here with `Error::Full`, and not after half the work.

### Then the writes

[`crates/vts-fat/src/write.rs`, lines 151 to 163](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/write.rs#L151-L163)

```rust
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
```

What to notice:

- `forget_free_count` changes a note on the volume that says how many clusters are free. To keep that number right, it would have to be changed at exactly the right moment, and there is none. The format has a value for "not known", and this is written once. (In the log above it had already been done by an earlier save.)
- If there is no backup file yet, an empty one is made *before* the contents are written. If the directory has no room for it, that shows while the old file is still untouched.
- `let Some((slot, old)) = old else { ... }` treats the case that there was no file. Then nothing has to be switched. `create` adds a record, and with it the file appears.
- `store` writes the contents and returns where they are. `point` turns the sign.

The sign itself:

[`crates/vts-fat/src/write.rs`, lines 313 to 319](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/write.rs#L313-L319)

```rust
    /// Make an entry point to other contents, with one write.
    #[expect(clippy::indexing_slicing, reason = "a slot is inside its block")]
    async fn point(&mut self, slot: &Slot, content: Content) -> Result<(), B::Error> {
        let mut data = *self.load(slot.block).await?;
        content.put(&mut data.as_chunks_mut::<32>().0[slot.index]);
        self.put(slot.block, &data).await
    }
```

It reads the block of the directory, changes 32 of its bytes, and writes the block. In the same block are the records of up to 15 other files. They are written with the values that they already had.

### No chain into nowhere

This is the core of `store`:

[`crates/vts-fat/src/write.rs`, lines 294 to 309](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/write.rs#L294-L309)

```rust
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
```

A cluster first gets its contents, then the mark "end", and only then does the one before point to it. Suppose it were the other way round, first 7 = 8 and then 8 = end. After a power cut in between, entry 8 would say "free", and yet cluster 7 would lead to it. The next save would take cluster 8 for another file. Cluster 7 belongs to no file yet, so our own code would not notice. But a repair program that collects lost clusters would follow 7 into the middle of that file.

For a directory that has to grow, the danger is direct, because its chain is already in use. The same rule holds there: the new cluster gets its contents and its end first, and is linked last.

### Believe nothing, not even your own writes

[`crates/vts-fat/src/write.rs`, lines 522 to 535](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/write.rs#L522-L535)

```rust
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
```

Each block is read back and compared. Cards at the end of their life may accept a write, report success, and keep the old contents. With this check, the sign is turned only after the new contents have been *seen* on the card.

One more detail: the block in memory is forgotten (`self.cached = None`) before the write, and not after it. If the write fails, nobody knows what is on the card, and the copy in memory must not claim to.

## What a power cut leaves behind

This table is for the general case, with a file and a backup of it. "Lost" clusters are marked as used, but belong to no file.

| Power is cut | The file | The backup | Untidy, but harmless |
| --- | --- | --- | --- |
| during the checks | old | as before | nothing |
| after "free count not known" | old | as before | the count is gone; it is a hint |
| after an empty backup was made (only if there was none) | old | empty | nothing |
| while the new contents are written | old | as before | up to all new clusters lost |
| between the two copies of a FAT entry | old, or new later on | as before, or old | the two tables differ in one entry |
| **after the record was switched** | **new** | as before (empty if just made) | the clusters of the old contents lost |
| after the backup's record was switched | new | old | the clusters of the older backup lost |
| while the older backup is freed | new | old | the rest of its clusters lost |
| after the last write | new | old | nothing |

Lost clusters only take up room. `fsck_msdos` on a Mac, or the repair function of Windows, finds them. The next save does not need them, and works as long as there is enough other room. In the worst case of this table you have the new settings with an older backup.

It is worth asking what is *not* in this table: a file of which nobody knows whether it is good. That is the difference between "seldom goes wrong" and "cannot go wrong, if the assumption holds".

## The unpleasant cases

**A new file.** There is no old record to switch. The long name needs several records of its own, and they must not appear one by one. So [`create`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/write.rs#L369-L436) looks for a place where all of them fit into a single block. That limits a new name to 169 characters. If the present block has too little room, the records go into the next block, *behind* the mark that ends the directory, where nobody looks. The mark is removed with a second write, and then the file is there.

**The old file is damaged.** Its chain is too short or too long for its size, or leads to clusters that count as free. It would be tempting to tidy up and mark them all as free. But if the chain is wrong, they may belong to another file. So a damaged chain is left alone, does not become a backup, and the old backup stays, because it may be the only good copy.

**No backup is wanted.** The seed for the random numbers and the public key are saved with `keep_old` set to false. After the switch, the clusters of the old contents are freed at once.

**Removing a file.** The records are marked as deleted, block by block, with the last one first. It has the short name, and without that there is no file. After a power cut the rest is an orphaned part of a long name, which readers skip.

## How do you test a power cut?

You do not pull a plug a thousand times. You write down every write, and then build the card as it would have been after the first, after the second, and so on:

[`crates/vts-fat/tests/write.rs`, lines 309 to 321](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/tests/write.rs#L309-L321)

```rust
    let mut now = d.clone();
    for i in 0..=log.len() {
        if i != 0 {
            now.blocks.insert(log[i - 1].0, log[i - 1].1);
        }
        let _ = check(&now);
        look(&files(&now), i);
        // Doing it again ends well.
        let mut again = volume(now.clone());
        match act(&mut again) {
            Ok(()) | Err(Error::NotFound) => {}
            Err(e) => panic!("{e:?}"),
        }
```

`log` is the list of all writes of one save. `now` is a disk to which they are applied one at a time. After each, three questions are asked: is the volume consistent (`check`), which files are there (`look`), and does the *same save* succeed if it is repeated on this disk?

`look` has the actual promise in one line:

[`crates/vts-fat/tests/write.rs`, lines 357 to 359](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/tests/write.rs#L357-L359)

```rust
                    let (old, bak) = (before.get(NAME), before.get(BAK));
                    let file = now.get(NAME);
                    assert!(file == old || file == Some(&new), "after write {i}");
```

Other tests let each write *fail* in turn, damage the volume at random before the save, or use a disk that accepts writes and drops them. In QEMU the emulator is stopped in the middle of a save. On the board, says [the brief](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md?plain=1#L355), files were saved about 15 times a second, while the power was cut six times and the card pulled out once. The file and its backup were whole every time.

Each kind of test sees something else. The first shows that the *order* of the writes is right, at every moment of the saves that it tries, under the assumption about whole blocks. Only the last one says anything about a real card, and only about that one.

## Why it is done this way

**Why not a journal?** Many modern file systems write a change into a log first. FAT32 has none, and the format must stay readable for the firmware and for every computer.

**Why is the order in the code, and not in the disk?** The trait for writable disks says: "When this returns, the block is on the disk: the order of the writes matters." An implementation that collected writes and sorted them, to be faster, would fulfil the types and break the promise. Such a rule cannot be checked by the compiler. It is in the comment, and a test compares the writes of the main loop's version with the plain one.

**Why at most 64 KiB, and slow?** Everything is written block by block and read back. For a settings file that is unimportant.

## Common misreadings

**"Atomic means fast."** It means indivisible for an observer. The preparation may take as long as it likes.

**"The backup makes it safe."** The order makes it safe. The backup helps against another kind of accident: settings that are whole and wrong.

**"The old contents are gone after a save."** Their clusters are free or belong to the backup, and the bytes are still on the card. This matters for private keys, and the crate's documentation says so.

## In larger systems

Databases and file systems have the same problem, and there are two widespread answers. One is the log that was mentioned above. The other is ours: write the new version next to the old one, then change one pointer. File systems that work in this way call it *copy on write*.

## Summary

- New contents go to free clusters, where nobody sees them.
- One write of one block switches the name from the old contents to the new.
- A cluster gets its end mark before anything points to it.
- Each write is read back, and doubtful chains are never freed.
- A test looks at the disk after every single write.
- All of it rests on one assumption about the card, which is written down and not proven.

## Try it

- Record the writes of a save, and look at the disk after each of them: [lab 14](labs/14-card-and-files.md), steps 7 and 8.
- Exchange two writes in a copy of the code, and see which test notices: [lab 17](labs/17-break-the-machine.md), step 5.

1. Somebody moves the line `self.point(&slot, new)` in front of `self.store(bytes)`, and passes the clusters that will be used. What does a power cut leave?
2. Why does write 15 come after write 14? What would happen if they were exchanged?
3. After a power cut at write 9, is a repair necessary before the next save?

<details>
<summary>Answers</summary>

1. The name would lead to clusters with the contents of something else, or to a chain that is "free" according to the FAT. The old contents would no longer be reachable by the name.
2. If they were exchanged, the backup would point to the old contents while the file still points to them, too. For one moment, two names would share the same clusters. If the power went, a later save by our code would see that both end in the same cluster, and would leave them alone. Other programs could free them through one name and damage the other. In the order used here, no cluster ever has two owners.
3. No. The name still leads to the old contents. Cluster 7 is marked as used and is lost until a repair. Cluster 8 has new bytes, but still counts as free. The next save takes 8 and 9.

</details>

Next: all these functions are `async`, although there is no runtime. [Chapter 19](19-async-without-a-runtime.md) explains how that works.
