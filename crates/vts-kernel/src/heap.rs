//! The global allocator: `vts_board::heap` over the ARM's RAM above the
//! reset note's high copy.
//!
//! Layout of the ARM's RAM: the boot data and the kernel image with its
//! stacks at the bottom, the free space up to 16 MB (for the fixed packet
//! and USB pools later), the high copy of the reset note at 16 MB, and the
//! heap from the next page up to the end of the ARM's RAM.
//!
//! Only the main code allocates. Interrupt handlers never do (brief, rule
//! 3); if one did while the main code was inside the allocator, the nested
//! call is refused (a null pointer, so Rust's out-of-memory panic names the
//! request) instead of corrupting the free lists.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use vts_board::heap::{Heap, Stats};
use vts_board::mmu::PAGE;

use crate::note;

struct KernelHeap {
    heap: UnsafeCell<Heap>,
    busy: AtomicBool,
}

// SAFETY: single core; `busy` keeps a nested call (from an interrupt
// handler) away from the heap while the main code uses it.
unsafe impl Sync for KernelHeap {}

#[global_allocator]
static HEAP: KernelHeap = KernelHeap {
    heap: UnsafeCell::new(Heap::empty()),
    busy: AtomicBool::new(false),
};

/// Nested calls refused (should stay 0).
pub static NESTED: AtomicU32 = AtomicU32::new(0);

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

// SAFETY: every block comes from `Heap`, which hands out distinct blocks
// of at least the requested size and alignment inside a region of RAM
// that nothing else uses (see `init`).
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.with(|h| h.alloc(layout)).unwrap_or_default()
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // A block that cannot be freed now (nested call) is leaked, which
        // is safe.
        let _ = self.with(|h| unsafe { h.dealloc(ptr, layout) });
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        self.with(|h| unsafe { h.realloc(ptr, layout, new_size) })
            .unwrap_or_default()
    }
}

/// Where the heap starts: the first page above the note's high copy.
const START: usize =
    (note::HIGH_NOTE + size_of::<vts_board::resetnote::Note>()).next_multiple_of(PAGE as usize);

/// Give the heap its memory: from [`START`] to `arm_ram_end` (from the
/// firmware, mapped as RAM by mmu.rs). Without it the heap stays empty and
/// every allocation fails. Returns the region, if any. Call once at boot.
pub fn init(arm_ram_end: Option<u32>) -> Option<(usize, usize)> {
    let end = (arm_ram_end? as usize) & !(PAGE as usize - 1);
    if end <= START {
        return None;
    }
    HEAP.with(|h| {
        // SAFETY: START..end is mapped RAM (mmu.rs maps the kernel's end to
        // the end of the ARM's RAM), above the kernel, its stacks and the
        // note's high copy, and nothing else uses it.
        unsafe { h.init(START, end) };
        h.region()
    })
}

/// The heap's counters, unless the heap is in use right now (a fault or
/// panic inside the allocator).
pub fn stats() -> Option<Stats> {
    HEAP.with(|h| h.stats())
}
