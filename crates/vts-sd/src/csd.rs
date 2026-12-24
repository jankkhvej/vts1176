//! What a card says about itself.

/// A 136-bit response as the 128 bits that the card sent. The controller
/// leaves out the checksum in the lowest byte, so everything sits 8 bits
/// too low in RESP0 to RESP3.
pub(crate) fn long_response(words: [u32; 4]) -> u128 {
    let raw = words
        .iter()
        .rev()
        .fold(0u128, |all, &w| all << 32 | u128::from(w));
    raw << 8
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the bits above are not wanted"
)]
fn bits(reg: u128, at: u32, len: u32) -> u32 {
    (reg >> at) as u32 & ((1 << len) - 1)
}

/// The card's size in blocks of 512 bytes, from its CSD register. `None` if the
/// register makes no sense or has a layout we do not know.
pub(crate) fn blocks(csd: u128) -> Option<u32> {
    match bits(csd, 126, 2) {
        // Standard capacity: (size + 1) * 2^(mult + 2) blocks of 2^len bytes.
        0 => {
            let size = bits(csd, 62, 12) + 1;
            let mult = bits(csd, 47, 3) + 2;
            let len = bits(csd, 80, 4);
            (9..=11).contains(&len).then(|| size << mult << (len - 9))
        }
        // High and extended capacity: units of 512 KB. The largest value is
        // 2 TB, one block more than a u32 counts.
        1 => {
            let units = u64::from(bits(csd, 48, 22)) + 1;
            Some(u32::try_from(units * 1024).unwrap_or(u32::MAX))
        }
        _ => None,
    }
}

/// The product name in the CID register, five characters. Anything but
/// printable ASCII becomes `?`.
pub(crate) fn name(cid: u128) -> [u8; 5] {
    let [_, _, _, name @ .., _, _, _, _, _, _, _, _] = cid.to_be_bytes();
    name.map(|c| if matches!(c, 0x20..0x7f) { c } else { b'?' })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_byte_is_put_back() {
        assert_eq!(
            long_response([0x4433_2211, 0x8877_6655, 0xccbb_aa99, 0x00ff_eedd]),
            0xffee_ddcc_bbaa_9988_7766_5544_3322_1100
        );
    }

    #[test]
    fn sizes() {
        // 2 GB: 4096 * 512 blocks of 1024 bytes.
        let sdsc = 10 << 80 | 4095 << 62 | 7 << 47;
        assert_eq!(blocks(sdsc), Some(4096 * 512 * 2));
        assert_eq!(blocks(1 << 126 | 15159 << 48), Some(15160 * 1024));
        assert_eq!(blocks(1 << 126 | 0x3f_ffff << 48), Some(u32::MAX));
        // Block lengths and layouts that do not exist.
        assert_eq!(blocks(8 << 80), None);
        assert_eq!(blocks(12 << 80), None);
        assert_eq!(blocks(2 << 126), None);
    }

    #[test]
    fn names() {
        let cid = u128::from_be_bytes(*b"\x03SDSC\x1b6G\x80\0\0\0\0\0\0\0");
        assert_eq!(&name(cid), b"SC?6G");
    }
}
