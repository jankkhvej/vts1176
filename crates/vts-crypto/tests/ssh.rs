//! chacha20-poly1305@openssh.com: against a second, step-by-step reading of
//! OpenSSH's description, and with damaged packets.

use vts_crypto::ssh::{BadTag, LENGTH, PacketCipher};
use vts_crypto::{Secret, chacha20, equal, poly1305};

fn keys() -> [u8; 64] {
    core::array::from_fn(|i| (i * 7 + 3) as u8)
}

fn cipher() -> PacketCipher {
    PacketCipher::new(&Secret::take(&mut keys()))
}

fn packet(payload: usize) -> Vec<u8> {
    let mut p = (payload as u32).to_be_bytes().to_vec();
    p.extend((0..payload).map(|i| i as u8));
    p
}

#[test]
fn seal_follows_the_description() {
    for (sequence, payload) in [(0, 0), (1, 1), (7, 63), (8, 64), (u32::MAX, 1500)] {
        let plain = packet(payload);
        let mut sealed = plain.clone();
        let tag = cipher().seal(sequence, &mut sealed);

        // K_2 is the first half of the key, K_1 the second.
        let all = keys();
        let k2 = all[..32].try_into().unwrap();
        let k1 = all[32..].try_into().unwrap();
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&u64::from(sequence).to_be_bytes());
        let mut expected = plain.clone();
        chacha20(k1, &nonce, 0, &mut expected[..4]);
        // The main stream in one go: 64 bytes for the tag key, then payload.
        let mut stream = vec![0; 64];
        stream.extend(&plain[4..]);
        chacha20(k2, &nonce, 0, &mut stream);
        expected[4..].copy_from_slice(&stream[64..]);
        assert_eq!(sealed, expected);
        assert_eq!(tag, poly1305(stream[..32].try_into().unwrap(), &expected));

        let length = sealed[..LENGTH].try_into().unwrap();
        assert_eq!(cipher().read_length(sequence, length), payload as u32);
        assert_eq!(cipher().open(sequence, &mut sealed, &tag), Ok(()));
        assert_eq!(sealed, plain);
    }
}

#[test]
fn any_changed_bit_is_refused_and_nothing_decrypted() {
    let mut sealed = packet(40);
    let tag = cipher().seal(5, &mut sealed);
    for bit in 0..sealed.len() * 8 {
        let mut bad = sealed.clone();
        bad[bit / 8] ^= 1 << (bit % 8);
        let before = bad.clone();
        assert_eq!(cipher().open(5, &mut bad, &tag), Err(BadTag));
        assert_eq!(bad, before);
    }
    for bit in 0..tag.len() * 8 {
        let mut bad = tag;
        bad[bit / 8] ^= 1 << (bit % 8);
        assert_eq!(cipher().open(5, &mut sealed.clone(), &bad), Err(BadTag));
    }
    // Wrong place in the sequence, cut short, too short to be a packet.
    assert_eq!(cipher().open(6, &mut sealed.clone(), &tag), Err(BadTag));
    assert_eq!(
        cipher().open(5, &mut sealed.clone()[..43], &tag),
        Err(BadTag)
    );
    assert_eq!(cipher().open(5, &mut [], &tag), Err(BadTag));
}

#[test]
fn equal_compares_everything() {
    assert!(equal(b"", b""));
    assert!(equal(b"abc", b"abc"));
    assert!(!equal(b"abc", b"abcd"));
    for i in 0..32 {
        for bit in 0..8 {
            let mut other = [0x5a; 32];
            other[i] ^= 1 << bit;
            assert!(!equal(&[0x5a; 32], &other));
        }
    }
}
