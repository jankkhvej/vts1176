//! ARMv6 translation tables for one fixed identity map.
//!
//! The kernel lists its memory regions once at boot; [`build`] turns them
//! into a first-level table and as few second-level (coarse) tables as
//! needed. A megabyte covered by a single region becomes a 1 MB section; a
//! megabyte shared by several regions, or partly unmapped (guard pages),
//! gets a coarse table of 4 KB small pages. Addresses not in any region
//! stay unmapped, so any access to them faults.
//!
//! Formats from the ARM1176JZF-S Technical Reference Manual (ARM DDI 0301H),
//! chapter 6, with subpages disabled (`SCTLR.XP = 1`): first-level
//! descriptors in Figure 6-7, second-level in Figure 6-8, memory types in
//! Table 6-2 and access permissions in Table 6-1. Everything uses domain 0
//! with the "client" setting, so the permission bits are checked.

/// Size of a first-level section.
pub const SECTION: u32 = 1 << 20;
/// Size of a small page.
pub const PAGE: u32 = 4096;
/// Entries in the first-level table: one per megabyte of the 4 GB space.
pub const L1_ENTRIES: usize = 4096;
/// Entries in a coarse second-level table: one per 4 KB page.
pub const L2_ENTRIES: usize = 256;

/// The first-level table. TTBR0 needs it 16 KB aligned.
#[repr(C, align(16384))]
pub struct L1Table(pub [u32; L1_ENTRIES]);

/// A coarse second-level table, 1 KB aligned as the descriptor requires.
#[repr(C, align(1024))]
#[derive(Clone, Copy)]
pub struct L2Table(pub [u32; L2_ENTRIES]);

impl L1Table {
    /// Nothing is mapped.
    pub const fn new() -> Self {
        L1Table([0; L1_ENTRIES])
    }
}

impl Default for L1Table {
    fn default() -> Self {
        Self::new()
    }
}

impl L2Table {
    /// Nothing is mapped.
    pub const fn new() -> Self {
        L2Table([0; L2_ENTRIES])
    }
}

impl Default for L2Table {
    fn default() -> Self {
        Self::new()
    }
}

/// What a region holds, which decides its memory type and permissions.
/// All of them are for privileged code only (no user mode access).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    /// Kernel code: cached, read-only, executable.
    Code,
    /// Constants, and the boot data the firmware left below the image:
    /// cached, read-only, execute-never.
    ReadOnly,
    /// RAM: cached (write-back), read-write, execute-never.
    Data,
    /// Memory shared with the GPU, such as the framebuffer: normal but not
    /// cached, so writes can be buffered but always reach RAM.
    /// Read-write, execute-never.
    Uncached,
    /// Peripheral registers: device memory, read-write, execute-never.
    Device,
}

/// The descriptor fields that a [`Memory`] kind sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Attributes {
    /// `TEX[2:0]`, C and B (Table 6-2).
    tex: u32,
    c: u32,
    b: u32,
    /// APX and `AP[1:0]` (Table 6-1).
    apx: u32,
    ap: u32,
    xn: u32,
}

/// `AP[1:0]` = 0b01: privileged access only. With APX = 0 that is
/// read-write, with APX = 1 read-only.
const AP_PRIVILEGED: u32 = 0b01;

impl Memory {
    const ALL: [Memory; 5] = [
        Memory::Code,
        Memory::ReadOnly,
        Memory::Data,
        Memory::Uncached,
        Memory::Device,
    ];

    const fn attributes(self) -> Attributes {
        // TEX 000, C 1, B 1: outer and inner write-back, no allocate on
        // write (the ARM1176 cache never allocates on write anyway).
        // TEX 001, C 0, B 0: outer and inner non-cacheable normal memory.
        // TEX 000, C 0, B 1: shared device.
        let (tex, c, b, apx, xn) = match self {
            Memory::Code => (0b000, 1, 1, 1, 0),
            Memory::ReadOnly => (0b000, 1, 1, 1, 1),
            Memory::Data => (0b000, 1, 1, 0, 1),
            Memory::Uncached => (0b001, 0, 0, 0, 1),
            Memory::Device => (0b000, 0, 1, 0, 1),
        };
        Attributes {
            tex,
            c,
            b,
            apx,
            ap: AP_PRIVILEGED,
            xn,
        }
    }

    fn from_attributes(a: Attributes) -> Option<Memory> {
        Memory::ALL.into_iter().find(|m| m.attributes() == a)
    }
}

/// A first-level section descriptor (Figure 6-7): 1 MB at `base`.
pub const fn section(base: u32, memory: Memory) -> u32 {
    let a = memory.attributes();
    (base & 0xfff0_0000)
        | a.apx << 15
        | a.tex << 12
        | a.ap << 10
        | a.xn << 4
        | a.c << 3
        | a.b << 2
        | 0b10
}

/// A first-level descriptor pointing to a coarse table at `table`.
pub const fn coarse(table: u32) -> u32 {
    (table & 0xffff_fc00) | 0b01
}

/// An extended small page descriptor (Figure 6-8): 4 KB at `base`.
pub const fn small_page(base: u32, memory: Memory) -> u32 {
    let a = memory.attributes();
    (base & 0xffff_f000) | a.apx << 9 | a.tex << 6 | a.ap << 4 | a.c << 3 | a.b << 2 | 0b10 | a.xn
}

/// An address range with one kind of memory, `start` inclusive and `end`
/// exclusive, both 4 KB aligned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// The first address.
    pub start: u32,
    /// The first address behind it.
    pub end: u32,
    /// What kind of memory it is.
    pub memory: Memory,
}

impl Region {
    /// The range from `start` to `end`.
    pub const fn new(start: u32, end: u32, memory: Memory) -> Self {
        Region { start, end, memory }
    }

    fn overlaps(&self, start: u64, end: u64) -> bool {
        u64::from(self.start) < end && start < u64::from(self.end)
    }
}

/// Why the regions could not be mapped. Region numbers are indices into
/// the list given to [`build`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    /// Start or end not 4 KB aligned.
    Unaligned(usize),
    /// End not after start.
    Empty(usize),
    /// Two regions share an address.
    Overlap(usize, usize),
    /// More coarse tables needed than given.
    TooFewL2Tables {
        /// How many it takes.
        needed: usize,
    },
}

/// Fill `l1` (and the start of `l2`) with the identity map of `regions`.
/// `l2_base` is the physical address of `l2[0]`; the tables follow each
/// other 1 KB apart. Returns how many coarse tables were used.
pub fn build(
    l1: &mut L1Table,
    l2: &mut [L2Table],
    l2_base: u32,
    regions: &[Region],
) -> Result<usize, MapError> {
    check(regions)?;
    let needed = l2_tables_needed(regions);
    if needed > l2.len() {
        return Err(MapError::TooFewL2Tables { needed });
    }
    let mut used = 0;
    for (mb, entry) in l1.0.iter_mut().enumerate() {
        let lo = (mb as u32) << 20;
        *entry = match megabyte(regions, lo) {
            Megabyte::Unmapped => 0,
            Megabyte::Section(memory) => section(lo, memory),
            Megabyte::Pages => {
                let table = &mut l2[used];
                for (i, page) in table.0.iter_mut().enumerate() {
                    let addr = lo + i as u32 * PAGE;
                    *page = match regions.iter().find(|r| r.start <= addr && addr < r.end) {
                        Some(r) => small_page(addr, r.memory),
                        None => 0,
                    };
                }
                used += 1;
                coarse(l2_base + (used as u32 - 1) * 1024)
            }
        };
    }
    Ok(used)
}

/// How many coarse tables [`build`] needs for `regions`.
pub fn l2_tables_needed(regions: &[Region]) -> usize {
    (0..L1_ENTRIES as u32)
        .filter(|mb| megabyte(regions, mb << 20) == Megabyte::Pages)
        .count()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Megabyte {
    Unmapped,
    Section(Memory),
    Pages,
}

fn megabyte(regions: &[Region], lo: u32) -> Megabyte {
    let (lo, hi) = (u64::from(lo), u64::from(lo) + u64::from(SECTION));
    let mut touching = regions.iter().filter(|r| r.overlaps(lo, hi));
    match touching.next() {
        None => Megabyte::Unmapped,
        // Regions do not overlap, so one covering the whole megabyte is
        // the only one touching it.
        Some(r) if u64::from(r.start) <= lo && hi <= u64::from(r.end) => {
            Megabyte::Section(r.memory)
        }
        Some(_) => Megabyte::Pages,
    }
}

fn check(regions: &[Region]) -> Result<(), MapError> {
    for (i, r) in regions.iter().enumerate() {
        if r.start % PAGE != 0 || r.end % PAGE != 0 {
            return Err(MapError::Unaligned(i));
        }
        if r.end <= r.start {
            return Err(MapError::Empty(i));
        }
        for (j, other) in regions.iter().enumerate().skip(i + 1) {
            if r.overlaps(u64::from(other.start), u64::from(other.end)) {
                return Err(MapError::Overlap(i, j));
            }
        }
    }
    Ok(())
}

/// Walk the tables like the MMU does: the physical address and memory kind
/// for `addr`, or `None` where an access would fault. `l2` and `l2_base`
/// as given to [`build`].
pub fn translate(l1: &L1Table, l2: &[L2Table], l2_base: u32, addr: u32) -> Option<(u32, Memory)> {
    let d = l1.0[(addr >> 20) as usize];
    let bit = |n: u32| (d >> n) & 1;
    match d & 0b11 {
        0b10 if bit(18) == 0 => {
            let a = Attributes {
                tex: (d >> 12) & 0b111,
                c: bit(3),
                b: bit(2),
                apx: bit(15),
                ap: (d >> 10) & 0b11,
                xn: bit(4),
            };
            let phys = (d & 0xfff0_0000) | (addr & 0x000f_ffff);
            Memory::from_attributes(a).map(|m| (phys, m))
        }
        0b01 => {
            let index = ((d & 0xffff_fc00).wrapping_sub(l2_base) / 1024) as usize;
            let p = l2.get(index)?.0[((addr >> 12) & 0xff) as usize];
            let bit = |n: u32| (p >> n) & 1;
            if p & 0b10 == 0 {
                return None; // fault or large page (never built)
            }
            let a = Attributes {
                tex: (p >> 6) & 0b111,
                c: bit(3),
                b: bit(2),
                apx: bit(9),
                ap: (p >> 4) & 0b11,
                xn: bit(0),
            };
            let phys = (p & 0xffff_f000) | (addr & 0xfff);
            Memory::from_attributes(a).map(|m| (phys, m))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::boxed::Box;
    use std::vec;

    const MB: u32 = SECTION;
    const L2_BASE: u32 = 0x0010_0000;

    struct Tables {
        l1: Box<L1Table>,
        l2: vec::Vec<L2Table>,
    }

    impl Tables {
        fn build(regions: &[Region], l2_count: usize) -> Result<(Tables, usize), MapError> {
            let mut t = Tables {
                l1: Box::new(L1Table::new()),
                l2: vec![L2Table::new(); l2_count],
            };
            let used = build(&mut t.l1, &mut t.l2, L2_BASE, regions)?;
            Ok((t, used))
        }

        fn at(&self, addr: u32) -> Option<Memory> {
            translate(&self.l1, &self.l2, L2_BASE, addr).map(|(phys, m)| {
                assert_eq!(phys, addr, "identity map");
                m
            })
        }
    }

    #[test]
    fn descriptor_bits_match_the_manual() {
        // Section, write-back cached, privileged read-write, execute-never:
        // AP = 01 at [11:10], C [3], B [2], XN [4], type 0b10.
        assert_eq!(
            section(0x0030_0000, Memory::Data),
            0x0030_0000 | 0x400 | 0x1c | 0b10
        );
        // Code: APX [15] set, XN clear.
        assert_eq!(section(0, Memory::Code), 0x8000 | 0x400 | 0xc | 0b10);
        // Device: B only. Uncached: TEX 001.
        assert_eq!(
            section(0x2000_0000, Memory::Device),
            0x2000_0000 | 0x400 | 0x14 | 0b10
        );
        assert_eq!(
            section(0x1000_0000, Memory::Uncached),
            0x1000_0000 | 0x1000 | 0x400 | 0x10 | 0b10
        );
        // Small page: XN is bit 0, AP at [5:4], APX [9], TEX [8:6].
        assert_eq!(
            small_page(0x8000, Memory::Code),
            0x8000 | 0x200 | 0x10 | 0xc | 0b10
        );
        assert_eq!(
            small_page(0x9000, Memory::Data),
            0x9000 | 0x10 | 0xc | 0b10 | 1
        );
        assert_eq!(
            small_page(0xa000, Memory::Uncached),
            0xa000 | 0x40 | 0x10 | 0b10 | 1
        );
        assert_eq!(coarse(0x0010_0400), 0x0010_0401);
    }

    #[test]
    fn whole_megabytes_become_sections() {
        let regions = [
            Region::new(0, 4 * MB, Memory::Data),
            Region::new(0x2000_0000, 0x2100_0000, Memory::Device),
        ];
        let (t, used) = Tables::build(&regions, 0).unwrap();
        assert_eq!(used, 0);
        assert_eq!(t.at(0), Some(Memory::Data));
        assert_eq!(t.at(4 * MB - 4), Some(Memory::Data));
        assert_eq!(t.at(4 * MB), None);
        assert_eq!(t.at(0x2000_b880), Some(Memory::Device));
        assert_eq!(t.at(0x20ff_fffc), Some(Memory::Device));
        assert_eq!(t.at(0x2100_0000), None);
        assert_eq!(t.at(0xffff_fffc), None);
    }

    #[test]
    fn mixed_megabyte_uses_pages_and_keeps_guard_pages_unmapped() {
        // Like the kernel: boot data below 0x8000, code, constants, data,
        // then a stack with an unmapped guard page below it, then RAM.
        let regions = [
            Region::new(0, 0x8000, Memory::ReadOnly),
            Region::new(0x8000, 0x2_0000, Memory::Code),
            Region::new(0x2_0000, 0x2_4000, Memory::ReadOnly),
            Region::new(0x2_4000, 0x3_0000, Memory::Data),
            // guard 0x3_0000..0x3_1000
            Region::new(0x3_1000, 0x4_1000, Memory::Data),
            Region::new(0x4_1000, 3 * MB, Memory::Data),
        ];
        let (t, used) = Tables::build(&regions, 4).unwrap();
        assert_eq!(used, 1, "only the first megabyte needs pages");
        assert_eq!(t.l1.0[0] & 0b11, 0b01);
        assert_eq!(t.l1.0[0] & !0x3ff, L2_BASE);
        assert_eq!(t.at(0x100), Some(Memory::ReadOnly));
        assert_eq!(t.at(0x8000), Some(Memory::Code));
        assert_eq!(t.at(0x1_fffc), Some(Memory::Code));
        assert_eq!(t.at(0x2_0000), Some(Memory::ReadOnly));
        assert_eq!(t.at(0x2_4000), Some(Memory::Data));
        assert_eq!(t.at(0x3_0000), None, "guard page");
        assert_eq!(t.at(0x3_0ffc), None, "guard page");
        assert_eq!(t.at(0x3_1000), Some(Memory::Data));
        assert_eq!(t.at(MB - 4), Some(Memory::Data));
        // Megabytes 1 and 2 are whole sections.
        assert_eq!(t.l1.0[1] & 0b11, 0b10);
        assert_eq!(t.at(MB), Some(Memory::Data));
        assert_eq!(t.at(3 * MB), None);
    }

    #[test]
    fn every_kind_round_trips_through_sections_and_pages() {
        for (i, memory) in Memory::ALL.into_iter().enumerate() {
            let base = (i as u32 + 1) * 16 * MB;
            let regions = [
                Region::new(base, base + MB, memory),
                Region::new(base + MB, base + MB + PAGE, memory),
            ];
            let (t, used) = Tables::build(&regions, 1).unwrap();
            assert_eq!(used, 1);
            assert_eq!(t.at(base + 0x1234), Some(memory), "section {memory:?}");
            assert_eq!(t.at(base + MB + 0x10), Some(memory), "page {memory:?}");
            assert_eq!(t.at(base + MB + PAGE), None);
        }
    }

    #[test]
    fn second_coarse_table_gets_the_next_address() {
        let regions = [
            Region::new(0, PAGE, Memory::Data),
            Region::new(5 * MB, 5 * MB + PAGE, Memory::Device),
        ];
        let (t, used) = Tables::build(&regions, 2).unwrap();
        assert_eq!(used, 2);
        assert_eq!(t.l1.0[5], coarse(L2_BASE + 1024));
        assert_eq!(t.at(5 * MB), Some(Memory::Device));
        assert_eq!(t.at(5 * MB + PAGE), None);
    }

    #[test]
    fn bad_region_lists_are_refused() {
        let bad = |regions: &[Region]| Tables::build(regions, 4).err();
        assert_eq!(
            bad(&[Region::new(0x10, PAGE, Memory::Data)]),
            Some(MapError::Unaligned(0))
        );
        assert_eq!(
            bad(&[Region::new(PAGE, PAGE, Memory::Data)]),
            Some(MapError::Empty(0))
        );
        assert_eq!(
            bad(&[
                Region::new(0, 2 * PAGE, Memory::Data),
                Region::new(MB, 2 * MB, Memory::Data),
                Region::new(PAGE, 3 * PAGE, Memory::Code),
            ]),
            Some(MapError::Overlap(0, 2))
        );
        let five: [Region; 5] = core::array::from_fn(|i| {
            let base = i as u32 * MB;
            Region::new(base, base + PAGE, Memory::Data)
        });
        assert_eq!(bad(&five), Some(MapError::TooFewL2Tables { needed: 5 }));
    }

    #[test]
    fn top_of_the_address_space() {
        let regions = [Region::new(0xfff0_0000, 0xffff_f000, Memory::Device)];
        let (t, used) = Tables::build(&regions, 1).unwrap();
        assert_eq!(used, 1);
        assert_eq!(t.at(0xffff_effc), Some(Memory::Device));
        assert_eq!(t.at(0xffff_f000), None);
    }
}
