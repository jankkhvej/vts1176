//! Minimal flattened device tree reader: only `/chosen/bootargs`, which
//! holds the kernel command line when the firmware passes a device tree
//! instead of ATAGS. Format per the Devicetree Specification, chapter 5
//! (big-endian header and structure block of tokens).

const MAGIC: u32 = 0xd00d_feed;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;

/// Only RAM below this is accepted (256 MB board). The heap ends here at
/// the latest, so a device tree is always where [`extent`] can see it.
pub const RAM_END: usize = 0x1000_0000;
const MAX_SIZE: usize = 1 << 20;

/// True if `addr` holds a device tree header.
pub fn is_fdt(addr: usize) -> bool {
    addr != 0 && addr % 4 == 0 && addr + 40 <= RAM_END && be32(addr) == MAGIC
}

/// The memory a device tree at `addr` occupies (start, end), if there is
/// one there, so the heap can stay clear of it.
pub fn extent(addr: usize) -> Option<(usize, usize)> {
    if !is_fdt(addr) {
        return None;
    }
    let total = be32(addr + 4) as usize;
    (total <= MAX_SIZE && addr + total <= RAM_END).then_some((addr, addr + total))
}

/// `/chosen/bootargs`, if `addr` holds a valid device tree with one.
pub fn bootargs(addr: usize) -> Option<&'static str> {
    if !is_fdt(addr) {
        return None;
    }
    let total = be32(addr + 4) as usize;
    let off_struct = be32(addr + 8) as usize;
    let off_strings = be32(addr + 12) as usize;
    if total > MAX_SIZE || addr + total > RAM_END || off_struct >= total || off_strings >= total {
        return None;
    }
    // SAFETY: [addr, addr + total) is inside RAM below RAM_END, checked
    // above; the firmware wrote the tree there and nothing overwrites it.
    let blob = unsafe { core::slice::from_raw_parts(addr as *const u8, total) };
    let word = |at: usize| -> Option<u32> {
        blob.get(at..at + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let cstr = |at: usize| -> Option<&'static [u8]> {
        let rest = blob.get(at..)?;
        Some(&rest[..rest.iter().position(|&b| b == 0)?])
    };

    let mut at = off_struct;
    let mut depth = 0u32;
    let mut in_chosen = false;
    for _ in 0..100_000 {
        let token = word(at)?;
        at += 4;
        match token {
            FDT_BEGIN_NODE => {
                let name = cstr(at)?;
                at = (at + name.len() + 1 + 3) & !3;
                depth += 1;
                in_chosen = depth == 2 && (name == b"chosen" || name.starts_with(b"chosen@"));
            }
            FDT_END_NODE => {
                depth = depth.checked_sub(1)?;
                in_chosen = false;
            }
            FDT_PROP => {
                let len = word(at)? as usize;
                let name_off = word(at + 4)? as usize;
                let value = at + 8;
                if in_chosen && cstr(off_strings + name_off)? == b"bootargs" {
                    let bytes = blob.get(value..value + len)?;
                    let end = bytes.iter().position(|&b| b == 0).unwrap_or(len);
                    return core::str::from_utf8(&bytes[..end]).ok();
                }
                at = (value + len + 3) & !3;
            }
            FDT_NOP => {}
            FDT_END => return None,
            _ => return None,
        }
    }
    None
}

fn be32(addr: usize) -> u32 {
    // SAFETY: callers check addr is 4-byte aligned and below RAM_END.
    u32::from_be(unsafe { core::ptr::read_volatile(addr as *const u32) })
}
