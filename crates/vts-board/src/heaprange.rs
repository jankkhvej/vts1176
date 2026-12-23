//! Where the kernel heap goes: the ARM's RAM above a fixed start, kept
//! clear of a block the firmware left there (a device tree).

/// The heap's region (start, end), page aligned: from `start` to
/// `ram_end`, but clear of `reserved` (start, end). If `reserved` lies
/// inside, the heap takes the larger side of it. `None` if nothing is left.
pub fn heap_region(
    start: usize,
    ram_end: usize,
    page: usize,
    reserved: Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let mut start = start.checked_next_multiple_of(page)?;
    let mut end = ram_end & !(page - 1);
    if let Some((r_start, r_end)) = reserved
        && r_start < end
        && r_end > start
    {
        let below = r_start.saturating_sub(start);
        let above = end.saturating_sub(r_end);
        if below >= above {
            end = r_start & !(page - 1);
        } else {
            start = r_end.checked_next_multiple_of(page)?;
        }
    }
    (start < end).then_some((start, end))
}

/// What of the RAM from `start` to `ram_end` lies outside of `reserved`, in
/// whole pages: every place where a heap from [`heap_region`] can have been,
/// wherever the reserved block was cut. An empty part has equal ends.
pub fn around(
    start: usize,
    ram_end: usize,
    page: usize,
    reserved: Option<(usize, usize)>,
) -> [(usize, usize); 2] {
    let start = start.next_multiple_of(page);
    let end = (ram_end & !(page - 1)).max(start);
    let (r_start, r_end) = reserved.unwrap_or((end, end));
    let below = (r_start & !(page - 1)).clamp(start, end);
    let above = r_end.next_multiple_of(page).clamp(start, end);
    [(start, below), (above.max(below), end)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn around_the_reserved_block() {
        let around = |reserved| around(0x1010, 0x9123, 0x1000, reserved);
        assert_eq!(around(None), [(0x2000, 0x9000), (0x9000, 0x9000)]);
        // Partial pages of the block stay out.
        assert_eq!(
            around(Some((0x4010, 0x5010))),
            [(0x2000, 0x4000), (0x6000, 0x9000)]
        );
        // Outside, or over one of the ends.
        assert_eq!(
            around(Some((0, 0x100))),
            [(0x2000, 0x2000), (0x2000, 0x9000)]
        );
        assert_eq!(
            around(Some((0, 0x3000))),
            [(0x2000, 0x2000), (0x3000, 0x9000)]
        );
        assert_eq!(
            around(Some((0x8000, 0xa000))),
            [(0x2000, 0x8000), (0x9000, 0x9000)]
        );
        assert_eq!(
            around(Some((0xa000, 0xb000))),
            [(0x2000, 0x9000), (0x9000, 0x9000)]
        );
        // The heap is always inside.
        for reserved in [None, Some((0x4010, 0x5010)), Some((0x7000, 0x7100))] {
            let (from, to) = heap_region(0x1010, 0x9123, 0x1000, reserved).unwrap();
            assert!(around(reserved).iter().any(|&(a, b)| a <= from && to <= b));
        }
    }

    const MB: usize = 1 << 20;
    const PAGE: usize = 4096;

    #[test]
    fn whole_range_without_reserved_block() {
        assert_eq!(
            heap_region(16 * MB + 4096, 192 * MB + 100, PAGE, None),
            Some((16 * MB + 4096, 192 * MB))
        );
        assert_eq!(
            heap_region(16 * MB + 1, 192 * MB, PAGE, None),
            Some((16 * MB + 4096, 192 * MB))
        );
    }

    #[test]
    fn device_tree_near_the_top_cuts_the_end() {
        let dt = (192 * MB - 40_000, 192 * MB - 10_000);
        assert_eq!(
            heap_region(16 * MB, 192 * MB, PAGE, Some(dt)),
            Some((16 * MB, (192 * MB - 40_000) & !(PAGE - 1)))
        );
    }

    #[test]
    fn device_tree_near_the_bottom_moves_the_start() {
        let dt = (16 * MB + 100, 16 * MB + 30_000);
        assert_eq!(
            heap_region(16 * MB, 192 * MB, PAGE, Some(dt)),
            Some(((16 * MB + 30_000).next_multiple_of(PAGE), 192 * MB))
        );
    }

    #[test]
    fn device_tree_outside_changes_nothing() {
        let below = Some((0x100, 0x8000));
        assert_eq!(
            heap_region(16 * MB, 192 * MB, PAGE, below),
            Some((16 * MB, 192 * MB))
        );
        let above = Some((200 * MB, 201 * MB));
        assert_eq!(
            heap_region(16 * MB, 192 * MB, PAGE, above),
            Some((16 * MB, 192 * MB))
        );
    }

    #[test]
    fn nothing_left() {
        assert_eq!(heap_region(16 * MB, 16 * MB, PAGE, None), None);
        assert_eq!(heap_region(16 * MB, 8 * MB, PAGE, None), None);
        assert_eq!(
            heap_region(16 * MB, 17 * MB, PAGE, Some((16 * MB, 17 * MB))),
            None
        );
    }
}
