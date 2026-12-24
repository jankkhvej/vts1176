//! Kernel command line from the ATAGS list the firmware leaves in memory
//! (by default at 0x100, address passed in r2). The firmware builds it from
//! `cmdline.txt` on the SD card when no device tree is loaded.
//!
//! ATAG list format: a sequence of tags, each starting with two u32 words
//! (size in words including the header, tag id). ATAG_CORE starts the list,
//! ATAG_NONE (size 0) ends it, ATAG_CMDLINE holds a NUL-terminated string.
// The data come from outside: no index or number without a check, or a reason.
#![cfg_attr(
    not(test),
    warn(clippy::cast_possible_truncation, clippy::indexing_slicing)
)]

const ATAG_NONE: u32 = 0;
const ATAG_CORE: u32 = 0x5441_0001;
const ATAG_CMDLINE: u32 = 0x5441_0009;

const MAX_TAGS: usize = 64;

/// The command line, if `memory` starts with a valid ATAG list with one.
pub fn cmdline(memory: &[u8]) -> Option<&str> {
    let mut rest = memory;
    for i in 0..MAX_TAGS {
        let (header, _) = rest.split_first_chunk::<8>()?;
        let [a, b, c, d, tag @ ..] = *header;
        let size = u32::from_le_bytes([a, b, c, d]) as usize;
        let tag = u32::from_le_bytes(tag);
        if i == 0 && tag != ATAG_CORE {
            return None;
        }
        if tag == ATAG_NONE {
            return None;
        }
        let (whole, next) = rest.split_at_checked(size.checked_mul(4)?)?;
        // A size below 2 does not even cover the header.
        let body = whole.get(8..)?;
        if tag == ATAG_CMDLINE {
            let line = body.split(|&b| b == 0).next()?;
            return core::str::from_utf8(line).ok();
        }
        rest = next;
    }
    None
}

/// Value of `key=value` in a command line.
pub fn arg<'a>(cmdline: &'a str, key: &str) -> Option<&'a str> {
    cmdline
        .split_ascii_whitespace()
        .find_map(|word| word.strip_prefix(key)?.strip_prefix('='))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn tag(size: u32, tag: u32, body: &[u8]) -> Vec<u8> {
        let mut t = Vec::from(size.to_le_bytes());
        t.extend(tag.to_le_bytes());
        t.extend(body);
        t
    }

    fn list(size: u32) -> Vec<u8> {
        let mut l = tag(5, ATAG_CORE, &[0; 12]);
        l.extend(tag(size, ATAG_CMDLINE, b"vts.run=demo\0\0\0\0"));
        l.extend(tag(0, ATAG_NONE, &[]));
        l
    }

    #[test]
    fn finds_the_command_line() {
        assert_eq!(cmdline(&list(6)), Some("vts.run=demo"));
        // Without a NUL inside the tag.
        assert_eq!(cmdline(&list(5)), Some("vts.run=demo"));
        assert_eq!(arg("a vts.run=demo vts.runs=x", "vts.run"), Some("demo"));
        assert_eq!(arg("vts.runs=x", "vts.run"), None);
    }

    #[test]
    fn sizes_that_cannot_be() {
        // With 32-bit addresses, four times the last three wrapped around.
        for size in [0, 1, 100, 0x3fff_ffff, 0x4000_0001, 0x4000_0006, u32::MAX] {
            assert_eq!(cmdline(&list(size)), None, "{size:#x}");
        }
    }

    #[test]
    fn a_list_that_is_cut_or_is_none() {
        let good = list(6);
        for len in 0..5 * 4 + 6 * 4 {
            assert_eq!(cmdline(&good[..len]), None, "{len}");
        }
        assert_eq!(cmdline(&good[20..]), None);
        assert_eq!(cmdline(&[0; 64]), None);
        let mut none = tag(5, ATAG_CORE, &[0; 12]);
        none.extend(tag(0, ATAG_NONE, &[]));
        assert_eq!(cmdline(&none), None);
        assert_eq!(cmdline(&tag(2, ATAG_CORE, &[]).repeat(100)), None);
    }
}
