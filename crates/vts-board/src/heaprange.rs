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

#[cfg(test)]
mod tests {
    use super::*;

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
