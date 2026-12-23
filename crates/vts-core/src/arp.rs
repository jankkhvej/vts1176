//! ARP requests and answers (RFC 826), just enough to see that frames get
//! out and back. Until there is a TCP/IP stack, `vts.arp=ADDRESS` uses it
//! to test an Ethernet driver.

use core::net::Ipv4Addr;

/// The shortest frame Ethernet allows, without its checksum. What follows
/// the question in a longer one is padding, which nobody reads.
pub const MIN_FRAME: usize = 60;

const BROADCAST: [u8; 6] = [0xff; 6];
/// EtherType ARP; hardware type Ethernet, protocol IPv4, 6- and 4-byte
/// addresses.
const HEAD: [u8; 8] = [0x08, 0x06, 0, 1, 0x08, 0x00, 6, 4];
const REQUEST: [u8; 2] = [0, 1];
const REPLY: [u8; 2] = [0, 2];

/// Ask everyone who has `address`. We have none ourselves yet, so the
/// sender's is 0.0.0.0, which also keeps the question out of other hosts'
/// ARP tables (an ARP probe, RFC 5227, 2.1.1).
///
/// `N` is the length of the frame, [`MIN_FRAME`] at least.
pub fn probe<const N: usize>(mac: [u8; 6], address: Ipv4Addr) -> [u8; N] {
    const { assert!(N >= MIN_FRAME) };
    let mut f = [0; N];
    let mut at = 0;
    for part in [
        &BROADCAST[..],
        &mac,
        &HEAD,
        &REQUEST,
        &mac,
        &[0; 4],
        &[0; 6],
        &address.octets(),
    ] {
        f[at..at + part.len()].copy_from_slice(part);
        at += part.len();
    }
    f
}

/// If the frame says who has `address`, that host's Ethernet address.
pub fn answer(frame: &[u8], address: Ipv4Addr) -> Option<[u8; 6]> {
    let arp = frame.get(12..42)?;
    if arp[..8] != HEAD || arp[8..10] != REPLY || arp[16..20] != address.octets() {
        return None;
    }
    arp[10..16].try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];
    const HOST: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 7);

    fn reply() -> [u8; MIN_FRAME] {
        let mut f = [0; MIN_FRAME];
        f[..6].copy_from_slice(&MAC);
        f[12..20].copy_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4]);
        f[21] = 2;
        f[22..28].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
        f[28..32].copy_from_slice(&[192, 0, 2, 7]);
        f
    }

    #[test]
    fn question() {
        let f: [u8; MIN_FRAME] = probe(MAC, HOST);
        assert_eq!(f[..6], [0xff; 6]);
        assert_eq!(f[6..12], MAC);
        assert_eq!(f[12..22], [8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
        assert_eq!(f[22..28], MAC);
        assert_eq!(f[28..38], [0; 10]);
        assert_eq!(f[38..42], [192, 0, 2, 7]);
        assert_eq!(f[42..], [0; 18]);
        assert_eq!(answer(&f, HOST), None, "a question is no answer");
        let long: [u8; 504] = probe(MAC, HOST);
        assert_eq!(long[..60], f);
        assert_eq!(long[60..], [0; 444]);
    }

    #[test]
    fn answers() {
        assert_eq!(answer(&reply(), HOST), Some([2, 0, 0, 0, 0, 9]));
        assert_eq!(answer(&reply()[..42], HOST), Some([2, 0, 0, 0, 0, 9]));
        assert_eq!(answer(&reply()[..41], HOST), None);
        assert_eq!(answer(&reply(), Ipv4Addr::new(192, 0, 2, 8)), None);
        let mut ip = reply();
        ip[13] = 0;
        assert_eq!(answer(&ip, HOST), None);
        assert_eq!(answer(&[], HOST), None);
    }
}
