//! Minimal flattened device tree reader: only `/chosen/bootargs`, which
//! holds the kernel command line when the firmware passes a device tree
//! instead of ATAGS. Format per the Devicetree Specification, chapter 5
//! (big-endian header and structure block of tokens).
// The data come from outside: no index or number without a check, or a reason.
#![cfg_attr(
    not(test),
    warn(clippy::cast_possible_truncation, clippy::indexing_slicing)
)]

const MAGIC: u32 = 0xd00d_feed;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;

/// Size of the header of a device tree.
pub const HEADER: usize = 40;
const MAX_SIZE: usize = 1 << 20;

/// The size of the device tree with this header, if it is one.
pub fn size(header: &[u8; HEADER]) -> Option<usize> {
    let total = word(header, 4)? as usize;
    (word(header, 0)? == MAGIC && total <= MAX_SIZE).then_some(total)
}

/// `/chosen/bootargs` of a whole device tree.
pub fn bootargs(tree: &[u8]) -> Option<&str> {
    let strings = tree.get(word(tree, 12)? as usize..)?;
    let mut at = word(tree, 8)? as usize;
    let mut depth = 0u32;
    let mut in_chosen = false;
    // Each step goes on by a word at least.
    while let Some(token) = word(tree, at) {
        at += 4;
        match token {
            FDT_BEGIN_NODE => {
                let name = text(tree.get(at..)?)?;
                at = (at + name.len() + 1).next_multiple_of(4);
                depth += 1;
                in_chosen = depth == 2 && (name == b"chosen" || name.starts_with(b"chosen@"));
            }
            FDT_END_NODE => {
                depth = depth.checked_sub(1)?;
                in_chosen = false;
            }
            FDT_PROP => {
                let len = word(tree, at)? as usize;
                let name = word(tree, at + 4)? as usize;
                let value = tree.get(at + 8..)?.get(..len)?;
                if in_chosen && text(strings.get(name..)?)? == b"bootargs" {
                    return core::str::from_utf8(value.split(|&b| b == 0).next()?).ok();
                }
                at = (at + 8 + len).next_multiple_of(4);
            }
            FDT_NOP => {}
            // The end, or nothing that can be there.
            _ => return None,
        }
    }
    None
}

fn word(tree: &[u8], at: usize) -> Option<u32> {
    let bytes = tree.get(at..)?.first_chunk()?;
    Some(u32::from_be_bytes(*bytes))
}

/// What comes before the NUL.
fn text(bytes: &[u8]) -> Option<&[u8]> {
    bytes.get(..bytes.iter().position(|&b| b == 0)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const LINE: &[u8] = b"vts.run=demo\0";

    /// A tree with a node before `chosen`, and where in it the length of `bootargs` is.
    fn tree() -> (Vec<u8>, usize) {
        let mut body: Vec<u8> = Vec::new();
        let put = |body: &mut Vec<u8>, words: &[u32], bytes: &[u8]| {
            words.iter().for_each(|w| body.extend(w.to_be_bytes()));
            body.extend(bytes);
            body.resize(body.len().next_multiple_of(4), 0);
        };
        put(&mut body, &[FDT_BEGIN_NODE], b"\0");
        put(&mut body, &[FDT_PROP, 3, 9], b"abc");
        put(&mut body, &[FDT_NOP, FDT_BEGIN_NODE], b"memory\0");
        put(&mut body, &[FDT_PROP, 2, 0], b"x\0");
        put(&mut body, &[FDT_END_NODE, FDT_BEGIN_NODE], b"chosen\0");
        let len_at = HEADER + body.len() + 4;
        put(&mut body, &[FDT_PROP, LINE.len() as u32, 0], LINE);
        put(&mut body, &[FDT_END_NODE, FDT_END_NODE, 9], &[]);
        let strings = b"bootargs\0other\0";
        let total = HEADER + body.len() + strings.len();
        let mut tree = Vec::new();
        let off = (HEADER + body.len()) as u32;
        put(
            &mut tree,
            &[MAGIC, total as u32, HEADER as u32, off],
            &[0; 24],
        );
        tree.extend(body);
        tree.extend(strings);
        assert_eq!(tree.len(), total);
        (tree, len_at)
    }

    #[test]
    fn finds_the_command_line() {
        let (tree, _) = tree();
        assert_eq!(size(tree.first_chunk().unwrap()), Some(tree.len()));
        assert_eq!(bootargs(&tree), Some("vts.run=demo"));
    }

    #[test]
    fn not_a_tree() {
        assert_eq!(size(&[0; HEADER]), None);
        let (mut tree, _) = tree();
        tree[4..8].copy_from_slice(&(MAX_SIZE as u32 + 1).to_be_bytes());
        assert_eq!(size(tree.first_chunk().unwrap()), None);
        assert_eq!(bootargs(&[]), None);
    }

    /// Every word replaced by numbers that are too large, and every length cut.
    #[test]
    fn broken_trees() {
        let (good, len_at) = tree();
        for at in (0..good.len() - 3).step_by(4) {
            for wrong in [0, 1, 3, 0x7fff_ffff, 0xffff_fff0, 0xffff_fffc, u32::MAX] {
                let mut tree = good.clone();
                tree[at..at + 4].copy_from_slice(&wrong.to_be_bytes());
                let line = bootargs(&tree);
                if at == len_at {
                    assert_eq!(line.is_some(), wrong <= 3);
                }
            }
        }
        for len in 0..good.len() {
            let _ = bootargs(&good[..len]);
        }
    }
}
