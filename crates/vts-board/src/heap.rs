//! The kernel heap: one fixed region of RAM, handed out in size classes.
//!
//! The heap holds only the terminal's scrollback and, later, glyphs (brief,
//! Memory); packet and USB buffers come from fixed pools. That load is many
//! blocks of a few repeating sizes (grid rows, the row list, small cell
//! extras), so a simple design fits:
//!
//! - Every block has one of the class sizes 8, 12, 16, 24, 32, 48, ...
//!   (powers of two and 1.5 times powers of two), so at most a third of a
//!   block is unused.
//! - A freed block goes onto its class's free list and is reused only for
//!   the same class. Blocks are never split or merged, which keeps the
//!   code short and every operation fast and bounded.
//! - New blocks are cut from the top of the region, aligned to their size
//!   (at most to a 4 KB page). A gap left by the alignment is cut into
//!   smaller free blocks, so it is not lost.
//!
//! The region's size is the hard limit: when it is used up, allocation
//! fails (a null pointer; Rust then panics). Callers that take input from
//! outside keep themselves below it with a budget of their own (the
//! scrollback's byte budget). [`Stats`] says how much is in use.
//!
//! Not thread safe and not for interrupt handlers: the kernel wraps it in a
//! guard that refuses a nested call (`vts-kernel` heap.rs).

use core::alloc::Layout;
use core::ptr;

/// The smallest block; also the smallest alignment of a block whose size
/// is a power of two.
pub const MIN_BLOCK: usize = 8;
/// The largest alignment a block gets. Larger requests fail.
pub const MAX_ALIGN: usize = 4096;
/// Number of size classes: two per power of two from 8 up to half the
/// address space.
pub const CLASSES: usize = 2 * (usize::BITS as usize - 4);

/// Size of class `i`: 8, 12, 16, 24, 32, 48, 64, ...
pub const fn class_size(i: usize) -> usize {
    let base = if i % 2 == 0 { 8 } else { 12 };
    base << (i / 2)
}

/// Alignment of the blocks of class `i`: the largest power of two that
/// divides the size, at most [`MAX_ALIGN`].
pub const fn class_align(i: usize) -> usize {
    let a = 1 << class_size(i).trailing_zeros();
    if a < MAX_ALIGN { a } else { MAX_ALIGN }
}

/// The smallest class that holds `layout`, or `None` if it needs a larger
/// alignment than [`MAX_ALIGN`] or is larger than every class.
pub fn class_of(layout: Layout) -> Option<usize> {
    if layout.align() > MAX_ALIGN {
        return None;
    }
    let size = layout.size().max(1);
    let mut i = if size <= MIN_BLOCK {
        0
    } else {
        // The power of two at or above `size` is class 2(k - 3); the class
        // below it, 3 * 2^(k - 2), is enough when the size fits in it.
        let p = size.checked_next_power_of_two()?;
        let k = p.trailing_zeros() as usize;
        if size <= p / 4 * 3 {
            2 * k - 7
        } else {
            2 * k - 6
        }
    };
    while i < CLASSES && class_align(i) < layout.align() {
        i += 1;
    }
    (i < CLASSES).then_some(i)
}

/// What the heap has done so far. Sizes are in bytes and count whole
/// blocks (the class size, not the size asked for).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Size of the region.
    pub size: usize,
    /// Bytes in blocks that are in use.
    pub in_use: usize,
    /// The most bytes in use at any one time.
    pub peak: usize,
    /// Bytes cut from the region so far (in use, free or lost to
    /// alignment). The rest has never been touched.
    pub cut: usize,
    /// Allocations served, and requests refused.
    pub allocations: u32,
    pub failures: u32,
}

/// The heap over one region. Start with [`Heap::empty`], then [`Heap::init`].
pub struct Heap {
    start: usize,
    end: usize,
    /// Where the next new block is cut.
    top: usize,
    /// Head of each class's free list (0: empty). A free block holds the
    /// address of the next one in its first word.
    free: [usize; CLASSES],
    stats: Stats,
}

impl Default for Heap {
    fn default() -> Self {
        Self::empty()
    }
}

impl Heap {
    /// A heap with no memory: every allocation fails until [`Heap::init`].
    pub const fn empty() -> Self {
        Heap {
            start: 0,
            end: 0,
            top: 0,
            free: [0; CLASSES],
            stats: Stats {
                size: 0,
                in_use: 0,
                peak: 0,
                cut: 0,
                allocations: 0,
                failures: 0,
            },
        }
    }

    /// Give the heap the memory from `start` to `end`. Forgets whatever it
    /// had before.
    ///
    /// # Safety
    ///
    /// The range must be RAM that nothing else uses for as long as the heap
    /// and its blocks are in use, and `start` must not be 0.
    pub unsafe fn init(&mut self, start: usize, end: usize) {
        *self = Self::empty();
        // Keep the top a multiple of 4, which every class size is.
        let start = start.next_multiple_of(4);
        let end = end.max(start);
        self.start = start;
        self.end = end;
        self.top = start;
        self.stats.size = end - start;
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The region (start, end).
    pub fn region(&self) -> (usize, usize) {
        (self.start, self.end)
    }

    /// A block for `layout`, or null if there is no room.
    pub fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let Some(i) = class_of(layout) else {
            self.stats.failures = self.stats.failures.wrapping_add(1);
            return ptr::null_mut();
        };
        let block = match self.pop(i) {
            Some(b) => b,
            None => match self.cut(i) {
                Some(b) => b,
                None => {
                    self.stats.failures = self.stats.failures.wrapping_add(1);
                    return ptr::null_mut();
                }
            },
        };
        self.stats.allocations = self.stats.allocations.wrapping_add(1);
        self.stats.in_use += class_size(i);
        self.stats.peak = self.stats.peak.max(self.stats.in_use);
        block as *mut u8
    }

    /// Give a block back.
    ///
    /// # Safety
    ///
    /// `block` came from [`Heap::alloc`] (or [`Heap::realloc`]) of this heap
    /// with this `layout`, and is not used again.
    pub unsafe fn dealloc(&mut self, block: *mut u8, layout: Layout) {
        // alloc succeeded with this layout, so it has a class.
        let Some(i) = class_of(layout) else { return };
        // SAFETY: the block is ours and at least MIN_BLOCK bytes long.
        unsafe { self.push(i, block as usize) };
        self.stats.in_use -= class_size(i);
    }

    /// Resize a block: the same block if the new size is in the same
    /// class, else a new one with the contents copied. Null (and the old
    /// block untouched) if there is no room.
    ///
    /// # Safety
    ///
    /// As for [`Heap::dealloc`]; `new_size` is not zero and, rounded up to
    /// `layout.align()`, does not overflow `isize`.
    pub unsafe fn realloc(&mut self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller guarantees a valid size and alignment.
        let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        if class_of(layout).is_some() && class_of(layout) == class_of(new_layout) {
            return block;
        }
        let new = self.alloc(new_layout);
        if !new.is_null() {
            // SAFETY: both blocks are ours, distinct, and hold at least
            // the smaller of the two sizes.
            unsafe {
                ptr::copy_nonoverlapping(block, new, layout.size().min(new_size));
                self.dealloc(block, layout);
            }
        }
        new
    }

    /// Take a block from class `i`'s free list.
    fn pop(&mut self, i: usize) -> Option<usize> {
        let block = self.free[i];
        if block == 0 {
            return None;
        }
        // SAFETY: blocks on a free list are ours and hold the next
        // address in their first word (possibly unaligned for usize).
        self.free[i] = unsafe { ptr::read_unaligned(block as *const usize) };
        Some(block)
    }

    /// Put a block on class `i`'s free list.
    ///
    /// # Safety
    ///
    /// `block` is a block of class `i` in this heap that nobody uses.
    unsafe fn push(&mut self, i: usize, block: usize) {
        // SAFETY: the block is ours and at least MIN_BLOCK bytes long.
        unsafe { ptr::write_unaligned(block as *mut usize, self.free[i]) };
        self.free[i] = block;
    }

    /// Cut a new block of class `i` from the top of the region.
    fn cut(&mut self, i: usize) -> Option<usize> {
        let at = self.top.checked_next_multiple_of(class_align(i))?;
        let end = at.checked_add(class_size(i))?;
        if end > self.end {
            return None;
        }
        self.recycle(self.top, at);
        self.top = end;
        self.stats.cut = self.top - self.start;
        Some(at)
    }

    /// Put the gap from `from` to `to` (left by aligning a new block) onto
    /// the free lists, in the largest blocks that fit and are aligned.
    /// What is left (under 8 bytes, or 8 bytes not aligned to 8) is lost.
    fn recycle(&mut self, mut from: usize, to: usize) {
        while to - from >= MIN_BLOCK {
            let fits = (0..CLASSES)
                .rev()
                .find(|&j| class_size(j) <= to - from && from.is_multiple_of(class_align(j)));
            let Some(j) = fits else { break };
            // SAFETY: the gap is inside the region, below the top, and in
            // no block.
            unsafe { self.push(j, from) };
            from += class_size(j);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    /// A heap over a fresh buffer of `size` bytes, page aligned. The
    /// buffer must live as long as the heap is used.
    fn heap(size: usize) -> (Heap, Vec<[u8; MAX_ALIGN]>) {
        let pages = size.div_ceil(MAX_ALIGN);
        let mut buf = vec![[0u8; MAX_ALIGN]; pages];
        let start = buf.as_mut_ptr() as usize;
        let mut h = Heap::empty();
        // SAFETY: the buffer is ours and outlives the heap in each test.
        unsafe { h.init(start, start + size) };
        (h, buf)
    }

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    #[test]
    fn class_sizes_and_alignment() {
        let sizes: Vec<usize> = (0..8).map(class_size).collect();
        assert_eq!(sizes, [8, 12, 16, 24, 32, 48, 64, 96]);
        let aligns: Vec<usize> = (0..8).map(class_align).collect();
        assert_eq!(aligns, [8, 4, 16, 8, 32, 16, 64, 32]);
        assert_eq!(class_align(CLASSES - 1), MAX_ALIGN);
        // The last class still fits in a usize.
        assert!(class_size(CLASSES - 1) > class_size(CLASSES - 2));
    }

    #[test]
    fn smallest_class_that_fits() {
        for size in 1..=5000 {
            for align in [1, 2, 4, 8, 16, 64, 4096] {
                let i = class_of(layout(size, align)).unwrap();
                assert!(class_size(i) >= size, "size {size}");
                assert!(class_align(i) >= align, "size {size} align {align}");
                // No smaller class would do.
                if i > 0 {
                    let j = i - 1;
                    assert!(
                        class_size(j) < size || class_align(j) < align,
                        "size {size} align {align}: class {j} also fits"
                    );
                }
            }
        }
        // Grid rows: 128 cells of 20 bytes go in 3,072-byte blocks.
        assert_eq!(class_size(class_of(layout(2560, 4)).unwrap()), 3072);
        assert_eq!(class_of(layout(8, 8192)), None);
        assert_eq!(class_of(layout(isize::MAX as usize, 1)), None);
    }

    #[test]
    fn blocks_are_aligned_and_distinct() {
        let (mut h, _buf) = heap(4 << 20);
        let mut blocks = Vec::new();
        for n in 0..500 {
            let l = layout(1 + n * 37 % 3000, 1 << (n % 6));
            let p = h.alloc(l);
            assert!(!p.is_null());
            assert_eq!(p as usize % l.align(), 0);
            // Fill it, to catch overlaps below.
            unsafe { ptr::write_bytes(p, n as u8, l.size()) };
            blocks.push((p, l, n as u8));
        }
        for &(p, l, v) in &blocks {
            let bytes = unsafe { core::slice::from_raw_parts(p, l.size()) };
            assert!(bytes.iter().all(|&b| b == v), "block overwritten");
            let (start, end) = h.region();
            assert!(p as usize >= start && p as usize + l.size() <= end);
        }
    }

    #[test]
    fn freed_blocks_are_reused_and_counted() {
        let (mut h, _buf) = heap(64 * 1024);
        let l = layout(2560, 4);
        let a = h.alloc(l);
        assert_eq!(h.stats().in_use, 3072);
        let cut = h.stats().cut;
        unsafe { h.dealloc(a, l) };
        assert_eq!(h.stats().in_use, 0);
        let b = h.alloc(l);
        assert_eq!(a, b, "the freed block comes back");
        assert_eq!(h.stats().cut, cut, "nothing new was cut");
        assert_eq!(h.stats().peak, 3072);
        assert_eq!(h.stats().allocations, 2);
    }

    #[test]
    fn alignment_gaps_become_free_blocks() {
        let (mut h, _buf) = heap(64 * 1024);
        // A 12-byte block, then a page: the gap of 4,084 bytes is cut into
        // free blocks.
        h.alloc(layout(12, 4));
        h.alloc(layout(4096, 4096));
        let cut = h.stats().cut;
        assert_eq!(cut, 8192);
        // The gap holds blocks of 12, 24, 48, ... 1,536 bytes and one of
        // 1,024; those sizes now come from it, not from the top.
        for size in [1536, 1024, 768, 384, 192, 96, 48, 24, 12] {
            let p = h.alloc(layout(size, 1)) as usize;
            assert!(p < h.region().0 + 4096, "size {size} from the gap");
        }
        assert_eq!(h.stats().cut, cut);
    }

    #[test]
    fn full_heap_fails_and_recovers() {
        let (mut h, _buf) = heap(16 * 1024);
        let l = layout(1000, 8); // class 1024
        let mut blocks = Vec::new();
        loop {
            let p = h.alloc(l);
            if p.is_null() {
                break;
            }
            blocks.push(p);
        }
        assert_eq!(blocks.len(), 16);
        assert_eq!(h.stats().failures, 1);
        // Larger than the region, and too strictly aligned.
        assert!(h.alloc(layout(1 << 20, 1)).is_null());
        assert!(h.alloc(layout(8, 8192)).is_null());
        assert_eq!(h.stats().failures, 3);
        unsafe { h.dealloc(blocks.pop().unwrap(), l) };
        assert!(!h.alloc(l).is_null());
    }

    #[test]
    fn empty_heap_refuses_everything() {
        let mut h = Heap::empty();
        assert!(h.alloc(layout(1, 1)).is_null());
        assert_eq!(h.stats().failures, 1);
    }

    #[test]
    fn realloc_keeps_contents() {
        let (mut h, _buf) = heap(64 * 1024);
        let l = layout(10, 4);
        let p = h.alloc(l);
        unsafe { ptr::copy_nonoverlapping(b"0123456789".as_ptr(), p, 10) };
        // 10 -> 12 bytes: same class, same block.
        let q = unsafe { h.realloc(p, l, 12) };
        assert_eq!(p, q);
        // 12 -> 100 bytes: a new block with the old contents.
        let r = unsafe { h.realloc(q, layout(12, 4), 100) };
        assert_ne!(q, r);
        let bytes = unsafe { core::slice::from_raw_parts(r, 10) };
        assert_eq!(bytes, b"0123456789");
        assert_eq!(h.stats().in_use, 128);
        // Shrinking keeps the first bytes.
        let s = unsafe { h.realloc(r, layout(100, 4), 4) };
        assert_eq!(unsafe { core::slice::from_raw_parts(s, 4) }, b"0123");
        assert_eq!(h.stats().in_use, 8);
    }

    #[test]
    fn failed_realloc_keeps_the_old_block() {
        let (mut h, _buf) = heap(4096);
        let l = layout(100, 4);
        let p = h.alloc(l);
        unsafe { *p = 42 };
        assert!(unsafe { h.realloc(p, l, 1 << 20) }.is_null());
        assert_eq!(unsafe { *p }, 42);
        assert_eq!(h.stats().in_use, 128);
    }

    /// Vec-like growth and churn, as the scrollback does it: the heap
    /// settles and stops cutting new blocks.
    #[test]
    fn churn_reaches_a_steady_state() {
        let (mut h, _buf) = heap(4 << 20);
        let row = layout(2560, 4);
        let mut rows = Vec::new();
        for _ in 0..200 {
            rows.push(h.alloc(row));
        }
        let cut = h.stats().cut;
        for round in 0..1000 {
            let i = round * 7 % rows.len();
            unsafe { h.dealloc(rows[i], row) };
            rows[i] = h.alloc(row);
            let small = h.alloc(layout(40, 4));
            unsafe { h.dealloc(small, layout(40, 4)) };
        }
        // One extra small block at most.
        assert!(h.stats().cut <= cut + 64);
        assert_eq!(h.stats().in_use, 200 * 3072);
        assert_eq!(h.stats().failures, 0);
    }
}
