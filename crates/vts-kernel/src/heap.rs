//! The global allocator: rlsf's TLSF (two-level segregated fit) over the
//! ARM's RAM from 16 MB on.
//!
//! Layout of the ARM's RAM: the boot data and the kernel image with its
//! stacks at the bottom, the two copies of the reset note in the otherwise free
//! space up to 16 MB, and the heap from there to the end of the ARM's RAM, minus
//! a device tree the firmware may have put there.
//!
//! TLSF finds a block and frees one in constant time and merges a freed
//! block with free neighbours, so memory freed by one size of block (grid
//! rows before a resize) is usable for any other. The region is the hard
//! limit; [`Stats`] counts what is in use.
//!
//! Only the main code allocates. Interrupt handlers never do (brief, rule
//! 3); if one did while the main code was inside the allocator, the nested
//! call is refused (a null pointer, so Rust's out-of-memory panic names the
//! request) instead of corrupting the heap.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::{NonNull, read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use rlsf::Tlsf;
use vts_board::heaprange::{around, heap_region};
use vts_board::mmu::PAGE;
use vts_board::ramsample::{self, Bad};

use crate::cpu;
use crate::once::TakeOnce;

/// First level: 24 classes of powers of two from 16 bytes, so one free
/// block (and one pool) can be up to 256 MB, more than the Pi's RAM.
/// Second level: 16 lists per power of two.
type Pool = Tlsf<'static, u32, u16, 24, 16>;

/// What the heap has done so far, in bytes as requested (TLSF adds a
/// header of 8 bytes and rounds each block up to 16).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stats {
    /// Size of the region.
    pub size: usize,
    /// Bytes requested by the blocks now in use.
    pub in_use: usize,
    /// The most bytes in use at any one time.
    pub peak: usize,
    /// Requests served, and requests refused.
    pub allocations: u32,
    pub failures: u32,
}

struct Heap {
    pool: Pool,
    stats: Stats,
}

impl Heap {
    fn served(&mut self, layout: Layout) {
        self.stats.allocations = self.stats.allocations.wrapping_add(1);
        self.stats.in_use += layout.size();
        self.stats.peak = self.stats.peak.max(self.stats.in_use);
    }

    fn refused(&mut self) {
        self.stats.failures = self.stats.failures.wrapping_add(1);
    }
}

struct KernelHeap {
    heap: UnsafeCell<Heap>,
    busy: AtomicBool,
}

// SAFETY: single core; `busy` keeps a nested call (from an interrupt
// handler) away from the heap while the main code uses it.
unsafe impl Sync for KernelHeap {}

#[global_allocator]
static HEAP: KernelHeap = KernelHeap {
    heap: UnsafeCell::new(Heap {
        pool: Tlsf::new(),
        stats: Stats {
            size: 0,
            in_use: 0,
            peak: 0,
            allocations: 0,
            failures: 0,
        },
    }),
    busy: AtomicBool::new(false),
};

/// Nested calls refused (should stay 0).
pub(crate) static NESTED: AtomicU32 = AtomicU32::new(0);

impl KernelHeap {
    /// Run `f` on the heap, or return `None` if it is already in use.
    fn with<R>(&self, f: impl FnOnce(&mut Heap) -> R) -> Option<R> {
        if self.busy.swap(true, Ordering::Acquire) {
            NESTED.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        // SAFETY: `busy` was false and is now true, so this is the only
        // reference to the heap until it is cleared below.
        let r = f(unsafe { &mut *self.heap.get() });
        self.busy.store(false, Ordering::Release);
        Some(r)
    }
}

// SAFETY: every block comes from the TLSF pool, which hands out distinct
// blocks of at least the requested size and alignment inside a region of
// RAM that nothing else uses (see `Free`). Blocks are given back with the
// alignment they were allocated with, as rlsf requires.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.with(|h| match h.pool.allocate(layout) {
            Some(p) => {
                h.served(layout);
                p.as_ptr()
            }
            None => {
                h.refused();
                core::ptr::null_mut()
            }
        })
        .unwrap_or_default()
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let Some(ptr) = NonNull::new(ptr) else { return };
        // A block that cannot be freed now (nested call) is leaked, which
        // is safe.
        let _ = self.with(|h| {
            // SAFETY: GlobalAlloc's contract: `ptr` came from this
            // allocator with this layout.
            unsafe { h.pool.deallocate(ptr, layout.align()) };
            h.stats.in_use -= layout.size();
        });
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let Some(ptr) = NonNull::new(ptr) else {
            return core::ptr::null_mut();
        };
        // SAFETY: GlobalAlloc's contract: `new_size` with the old alignment
        // is a valid layout.
        let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        self.with(|h| {
            // SAFETY: `ptr` came from this allocator with `layout`, whose
            // alignment `new_layout` keeps. Shrinking never fails.
            match unsafe { h.pool.reallocate(ptr, new_layout) } {
                Some(p) => {
                    h.stats.in_use -= layout.size();
                    h.served(new_layout);
                    p.as_ptr()
                }
                None => {
                    h.refused();
                    core::ptr::null_mut()
                }
            }
        })
        .unwrap_or_default()
    }
}

/// Where the heap starts. The kernel and the reset note's copies are below (link.ld,
/// note.rs).
pub(crate) const START: usize = 16 << 20;

/// The RAM that the heap will get, and that nothing uses yet.
pub(crate) struct Free {
    /// Where the ARM's RAM ends, if the firmware has said.
    end: Option<usize>,
    /// A device tree that the firmware left in RAM (see `vts_board::heaprange`).
    reserved: Option<(usize, usize)>,
}

/// [`Free`] RAM that holds nothing of an earlier run any more.
pub(crate) struct Cleared(Free);

/// [`Cleared`] RAM that has been tried: what the heap gets.
pub(crate) struct Sampled(Free);

static FREE: TakeOnce<()> = TakeOnce::new(());

/// The RAM for the heap; `None` after the first call. `arm_ram_end` comes from the firmware and
/// is mapped as RAM by mmu.rs. Without it the heap stays empty and every allocation fails.
pub(crate) fn free(arm_ram_end: Option<u32>, reserved: Option<(usize, usize)>) -> Option<Free> {
    FREE.take()?;
    // Not above the RAM the device-tree check covers (only QEMU's 512 MB
    // machine has more than the Pi 1's 256 MB).
    let end = arm_ram_end.map(|end| (end as usize).min(crate::boottags::RAM_END));
    Some(Free { end, reserved })
}

impl Free {
    /// Overwrite all RAM that the heap of an earlier run can have used: RAM
    /// survives a reset, and the heap may have held keys. Returns the number of bytes, too.
    pub(crate) fn clear(self) -> (Cleared, usize) {
        let Some(end) = self.end else {
            return (Cleared(self), 0);
        };
        let mut cleared = 0;
        for (from, to) in around(START, end, PAGE as usize, self.reserved) {
            // SAFETY: whole pages of mapped RAM (see `free`), of which nothing is
            // in use yet: they are above the kernel, its stacks and the note,
            // and clear of the device tree, and the heap does not have them before
            // `Sampled::start`, which needs what this function returns.
            unsafe { cpu::clear_bursts(from as *mut u8, to - from) };
            cleared += to - from;
        }
        // Out of the cache, so that it is gone from the RAM too.
        cpu::clean_whole_dcache();
        (Cleared(self), cleared)
    }

    fn region(&self) -> Option<(usize, usize)> {
        heap_region(START, self.end?, PAGE as usize, self.reserved)
    }
}

impl Cleared {
    /// Is the RAM in order? A quick look (`vts_board::ramsample`). Returns how many samples were
    /// taken, too.
    pub(crate) fn sample(self) -> Result<(Sampled, usize), Bad> {
        let Some((start, end)) = self.0.region() else {
            return Ok((Sampled(self.0), 0));
        };
        let samples = ramsample::test(
            start,
            end,
            |at, word| {
                // SAFETY: RAM that nothing uses yet (see `clear`), word aligned.
                unsafe { write_volatile(at as *mut u32, word) };
                cpu::clean_dcache(at, 4);
            },
            // SAFETY: as above.
            |at| unsafe { read_volatile(at as *const u32) },
        )?;
        Ok((Sampled(self.0), samples))
    }
}

impl Sampled {
    /// Give it to the heap. Returns the region, if there is any.
    pub(crate) fn start(self) -> Option<(usize, usize)> {
        let (start, end) = self.0.region()?;
        let block = core::ptr::slice_from_raw_parts_mut(start as *mut u8, end - start);
        let block = NonNull::new(block)?;
        HEAP.with(|h| {
            // SAFETY: start..end is mapped RAM (mmu.rs maps the kernel's end to
            // the end of the ARM's RAM), above the kernel, its stacks and the
            // note, clear of the device tree, and nothing else uses it: there is one `Free`,
            // and it ends here.
            let len = unsafe { h.pool.insert_free_block_ptr(block) };
            h.stats.size = len.map_or(0, |l| l.get());
            (start, end)
        })
    }

    /// A device tree is kept out of it.
    pub(crate) fn has_tree(&self) -> bool {
        self.0.reserved.is_some()
    }
}

/// The heap's counters, unless the heap is in use right now (a fault or
/// panic inside the allocator).
pub(crate) fn stats() -> Option<Stats> {
    HEAP.with(|h| h.stats)
}
