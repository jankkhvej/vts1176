//! An allocator that looks at memory when it is given back: is there still
//! something secret in it?

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};

struct Watch;

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static LEFT: Cell<usize> = const { Cell::new(0) };
    /// What to look for.
    pub static SECRETS: RefCell<[[u8; 8]; 3]> = const { RefCell::new([[0xa5; 8]; 3]) };
}

// SAFETY: all of it is the system's allocator, which is only asked and looked at.
unsafe impl GlobalAlloc for Watch {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Zeros, so that nothing old is found later.
        // SAFETY: the caller's contract is the same.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        if WATCHING.get() {
            // SAFETY: the block is still ours, and was all zeros at first.
            let block = unsafe { std::slice::from_raw_parts(at, layout.size()) };
            SECRETS.with_borrow(|secrets| {
                if block.windows(8).any(|w| secrets.iter().any(|s| w == s)) {
                    LEFT.set(LEFT.get() + 1);
                }
            });
        }
        // SAFETY: the caller's contract; the block came from there.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static WATCH: Watch = Watch;

/// How many blocks with secrets were given back.
pub(crate) fn left_by<T>(f: impl FnOnce() -> T) -> (T, usize) {
    LEFT.set(0);
    WATCHING.set(true);
    let result = f();
    WATCHING.set(false);
    (result, LEFT.get())
}
