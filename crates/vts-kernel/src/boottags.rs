//! What the firmware passes to the kernel, an ATAG list or a device tree:
//! where it is in memory. `vts_board` reads it.

use core::slice::from_raw_parts;

use vts_board::{atags, fdt};

/// Where the firmware writes the ATAG list by default.
const ATAGS_DEFAULT: usize = 0x100;
/// Accept a list only in low memory below our image (0x8000).
const ATAGS_LIMIT: usize = 0x8000;

/// Only RAM below this is accepted (256 MB board). The heap ends here at
/// the latest, so a device tree is always where [`tree`] can see it.
pub(crate) const RAM_END: usize = 0x1000_0000;

/// What kind of thing there is at `addr` (r2), and the command line in it.
pub(crate) fn cmdline(addr: usize) -> (&'static str, Option<&'static str>) {
    if let Some(tree) = tree(addr) {
        return ("device tree", fdt::bootargs(tree));
    }
    // The firmware has been seen to pass r2 = 0; the ATAG list may still be
    // at its standard place.
    for (kind, addr) in [("ATAGS", addr), ("ATAGS found at 0x100", ATAGS_DEFAULT)] {
        if let Some(line) = list(addr).and_then(atags::cmdline) {
            return (kind, Some(line));
        }
    }
    ("no ATAGS or device tree", None)
}

/// The memory a device tree at `addr` occupies (start, end), if there is
/// one there, so the heap can stay clear of it.
pub(crate) fn reserved(addr: usize) -> Option<(usize, usize)> {
    tree(addr).map(|tree| (addr, addr + tree.len()))
}

/// Low memory from `addr` to our image.
fn list(addr: usize) -> Option<&'static [u8]> {
    if addr == 0 || !addr.is_multiple_of(4) {
        return None;
    }
    let len = ATAGS_LIMIT.checked_sub(addr)?;
    // SAFETY: not null, mapped RAM below our image (link.ld), which nothing
    // writes after the firmware has handed over.
    Some(unsafe { from_raw_parts(addr as *const u8, len) })
}

fn tree(addr: usize) -> Option<&'static [u8]> {
    if addr == 0 || !addr.is_multiple_of(4) {
        return None;
    }
    let room = RAM_END.checked_sub(addr)?;
    if room < fdt::HEADER {
        return None;
    }
    // SAFETY: not null, and the bytes are below the end of the RAM. The
    // firmware wrote the tree there, and nothing overwrites it.
    let header = unsafe { &*(addr as *const [u8; fdt::HEADER]) };
    let len = fdt::size(header).filter(|&len| len <= room)?;
    // SAFETY: as above.
    Some(unsafe { from_raw_parts(addr as *const u8, len) })
}
