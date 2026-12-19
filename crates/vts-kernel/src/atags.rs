//! Kernel command line from the ATAGS list the firmware leaves in memory
//! (by default at 0x100, address passed in r2). The firmware builds it from
//! `cmdline.txt` on the SD card when no device tree is loaded.
//!
//! ATAG list format: a sequence of tags, each starting with two u32 words
//! (size in words including the header, tag id). ATAG_CORE starts the list,
//! ATAG_NONE (size 0) ends it, ATAG_CMDLINE holds a NUL-terminated string.

/// Where the firmware writes the ATAG list by default.
pub const DEFAULT_ADDR: usize = 0x100;

const ATAG_NONE: u32 = 0;
const ATAG_CORE: u32 = 0x5441_0001;
const ATAG_CMDLINE: u32 = 0x5441_0009;

/// Accept a list only in low memory below our image (0x8000).
const LIMIT: usize = 0x8000;
const MAX_TAGS: usize = 64;

/// The command line, if `addr` holds a valid ATAG list with one.
pub fn cmdline(addr: usize) -> Option<&'static str> {
    if addr == 0 || addr % 4 != 0 || addr >= LIMIT {
        return None;
    }
    let mut at = addr;
    for i in 0..MAX_TAGS {
        if at + 8 > LIMIT {
            return None;
        }
        let size = word(at) as usize;
        let tag = word(at + 4);
        if i == 0 && tag != ATAG_CORE {
            return None;
        }
        if tag == ATAG_NONE || size < 2 {
            return None;
        }
        let end = at.checked_add(size * 4)?;
        if end > LIMIT {
            return None;
        }
        if tag == ATAG_CMDLINE {
            let start = at + 8;
            // SAFETY: [start, end) lies in low RAM below our image, which
            // nothing else writes after the firmware hands over; checked
            // above to be inside the tag's declared size.
            let bytes = unsafe { core::slice::from_raw_parts(start as *const u8, end - start) };
            let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            return core::str::from_utf8(&bytes[..len]).ok();
        }
        at = end;
    }
    None
}

/// Value of `key=value` in a command line.
pub fn arg<'a>(cmdline: &'a str, key: &str) -> Option<&'a str> {
    cmdline
        .split_ascii_whitespace()
        .find_map(|word| word.strip_prefix(key)?.strip_prefix('='))
}

fn word(addr: usize) -> u32 {
    // SAFETY: callers keep addr 4-byte aligned and below LIMIT, in RAM.
    unsafe { core::ptr::read_volatile(addr as *const u32) }
}
