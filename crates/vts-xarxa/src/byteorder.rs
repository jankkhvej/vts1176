//! Modified for VTS1176: stands in for the `byteorder` crate, of which the
//! stack uses only these functions. Like there, they panic on a short slice.

pub(crate) struct NetworkEndian;

impl NetworkEndian {
    pub(crate) fn read_u16(buf: &[u8]) -> u16 {
        u16::from_be_bytes([buf[0], buf[1]])
    }

    pub(crate) fn read_u24(buf: &[u8]) -> u32 {
        u32::from_be_bytes([0, buf[0], buf[1], buf[2]])
    }

    pub(crate) fn read_u32(buf: &[u8]) -> u32 {
        u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]])
    }

    pub(crate) fn read_i32(buf: &[u8]) -> i32 {
        Self::read_u32(buf) as i32
    }

    pub(crate) fn write_u16(buf: &mut [u8], n: u16) {
        buf[..2].copy_from_slice(&n.to_be_bytes());
    }

    pub(crate) fn write_u24(buf: &mut [u8], n: u32) {
        assert!(n < 1 << 24);
        buf[..3].copy_from_slice(&n.to_be_bytes()[1..]);
    }

    pub(crate) fn write_u32(buf: &mut [u8], n: u32) {
        buf[..4].copy_from_slice(&n.to_be_bytes());
    }

    pub(crate) fn write_i32(buf: &mut [u8], n: i32) {
        Self::write_u32(buf, n as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::NetworkEndian as N;

    #[test]
    fn round_trips() {
        let mut b = [0xff; 5];
        N::write_u16(&mut b, 0x1234);
        assert_eq!((b, N::read_u16(&b)), ([0x12, 0x34, 0xff, 0xff, 0xff], 0x1234));
        N::write_u24(&mut b, 0x123456);
        assert_eq!((b, N::read_u24(&b)), ([0x12, 0x34, 0x56, 0xff, 0xff], 0x123456));
        N::write_u32(&mut b, 0x12345678);
        assert_eq!((b, N::read_u32(&b)), ([0x12, 0x34, 0x56, 0x78, 0xff], 0x12345678));
        N::write_i32(&mut b, -2);
        assert_eq!((b, N::read_i32(&b)), ([0xff, 0xff, 0xff, 0xfe, 0xff], -2));
    }
}
