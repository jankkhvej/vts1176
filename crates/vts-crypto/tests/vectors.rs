//! Known answers from the standards.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

use vts_crypto::{
    Sha256, SigningKey, chacha20, ed25519_verify, poly1305, sha256, sha512, x25519, x25519_public,
};

fn hex<const N: usize>(s: &str) -> [u8; N] {
    let s: String = s.split_whitespace().collect();
    assert_eq!(s.len(), N * 2);
    let mut out = [0; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
    }
    out
}

fn dh(secret: &[u8; 32], public: &[u8; 32]) -> [u8; 32] {
    *x25519(secret, public).expect("not zero").expose()
}

/// RFC 7748, 5.2.
#[test]
fn x25519_rfc7748() {
    for (scalar, u, out) in [
        (
            "a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4",
            "e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c",
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552",
        ),
        (
            "4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d",
            "e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493",
            "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957",
        ),
    ] {
        assert_eq!(dh(&hex(scalar), &hex(u)), hex(out));
    }
    // Each result is the next secret, each secret the next public key.
    let mut k = [0; 32];
    k[0] = 9;
    let mut u = k;
    for i in 1..=1000 {
        (k, u) = (dh(&k, &u), k);
        if i == 1 {
            let once = "422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079";
            assert_eq!(k, hex(once));
        }
    }
    let thousand = "684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51";
    assert_eq!(k, hex(thousand));
}

/// RFC 7748, 6.1.
#[test]
fn x25519_exchange_rfc7748() {
    let a = hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let b = hex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
    let pa = hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    let pb = hex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    let shared = hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
    assert_eq!(x25519_public(&a), pa);
    assert_eq!(x25519_public(&b), pb);
    assert_eq!(dh(&a, &pb), shared);
    assert_eq!(dh(&b, &pa), shared);
}

/// RFC 8032, 7.1: tests 1, 2, 3 and SHA(abc).
#[test]
fn ed25519_rfc8032() {
    let abc = sha512(b"abc");
    for (seed, public, message, signature) in [
        (
            "9d61b19deffd5a60ba844af492ec2cc4 4449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a 0ee172f3daa62325af021a68f707511a",
            &[][..],
            "e5564300c360ac729086e2cc806e828a 84877f1eb8e5d974d873e06522490155
             5fb8821590a33bacc61e39701cf9b46b d25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f 5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc 9c982ccf2ec4968cc0cd55f12af4660c",
            &[0x72],
            "92a009a9f0d4cab8720e820b5f642540 a2b27b5416503f8fb3762223ebdb69da
             085ac1e43e15996e458f3613d0f11d8c 387b2eaeb4302aeeb00d291612bb0c00",
        ),
        (
            "c5aa8df43f9f837bedb7442f31dcb7b1 66d38535076f094b85ce3a2e0b4458f7",
            "fc51cd8e6218a1a38da47ed00230f058 0816ed13ba3303ac5deb911548908025",
            &[0xaf, 0x82],
            "6291d657deec24024827e69c3abe01a3 0ce548a284743a445e3680d7db5ac3ac
             18ff9b538d16f290ae67f760984dc659 4a7c15e9716ed28dc027beceea1ec40a",
        ),
        (
            "833fe62409237b9d62ec77587520911e 9a759cec1d19755b7da901b96dca3d42",
            "ec172b93ad5e563bf4932c70e1245034 c35467ef2efd4d64ebf819683467e2bf",
            &abc,
            "dc2a4459e7369633a52b1bf277839a00 201009a3efbf3ecb69bea2186c26b589
             09351fc9ac90b3ecfdfbc7c66431e030 3dca179c138ac17ad9bef1177331a704",
        ),
    ] {
        let key = SigningKey::from_seed(&hex(seed));
        assert_eq!(*key.public(), hex(public));
        assert_eq!(key.sign(message), hex::<64>(signature));
        assert!(ed25519_verify(&hex(public), message, &hex(signature)));
        assert!(!ed25519_verify(&hex(public), b"other", &hex(signature)));
    }
}

/// With a public key of small order, the signature "R = identity, S = 0"
/// fits every message for the identity and many for the others. HACL* alone
/// accepts them; the crate must not.
#[test]
fn ed25519_small_order_keys_are_refused() {
    let ys = [
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0100000000000000000000000000000000000000000000000000000000000000",
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    ];
    let mut signature = [0; 64];
    signature[0] = 1;
    for y in ys {
        for sign in [0, 0x80] {
            let mut public: [u8; 32] = hex(y);
            public[31] |= sign;
            for n in 0..32u8 {
                assert!(!ed25519_verify(&public, &[n], &signature));
            }
        }
    }
}

/// The y coordinate must be below p = 2^255 - 19 (RFC 8032, 5.1.3). p + 0 and
/// p + 1 would be small-order points in another spelling.
#[test]
fn ed25519_keys_not_reduced_are_refused() {
    let mut signature = [0; 64];
    signature[0] = 1;
    for low in 0xed..=0xff {
        for high in [0x7f, 0xff] {
            let mut public = [0xff; 32];
            (public[0], public[31]) = (low, high);
            for n in 0..32u8 {
                assert!(!ed25519_verify(&public, &[n], &signature));
            }
        }
    }
}

/// RFC 8439, 2.4.2.
#[test]
fn chacha20_rfc8439() {
    let key = core::array::from_fn(|i| i as u8);
    let nonce = hex("000000000000004a00000000");
    let text = b"Ladies and Gentlemen of the class of '99: If I could offer you \
                 only one tip for the future, sunscreen would be it.";
    let mut data = *text;
    chacha20(&key, &nonce, 1, &mut data);
    let expected: [u8; 114] = hex(
        "6e2e359a2568f98041ba0728dd0d6981 e97e7aec1d4360c20a27afccfd9fae0b
         f91b65c5524733ab8f593dabcd62b357 1639d624e65152ab8f530c359f0861d8
         07ca0dbf500d6a6156a38e088a22b65e 52bc514d16ccf806818ce91ab7793736
         5af90bbf74a35be6b40b8eedf2785e42 874d",
    );
    assert_eq!(data, expected);
    chacha20(&key, &nonce, 1, &mut data);
    assert_eq!(data, *text);
}

#[test]
#[should_panic(expected = "block counter")]
fn chacha20_counter_does_not_wrap() {
    chacha20(&[0; 32], &[0; 12], u32::MAX, &mut [0; 65]);
}

/// RFC 8439, 2.5.2.
#[test]
fn poly1305_rfc8439() {
    let key = hex("85d6be7857556d337f4452fe42d506a8 0103808afb0db2fd4abff6af4149f51b");
    assert_eq!(
        poly1305(&key, b"Cryptographic Forum Research Group"),
        hex("a8061dc1305136c6c22b8baf0c0127a9")
    );
}

/// FIPS 180-4 examples (NIST's example documents).
#[test]
fn sha2_nist() {
    let long = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    for (data, out) in [
        (
            &b""[..],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            b"abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            long,
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
    ] {
        assert_eq!(sha256(data), hex(out));
    }
    let mut million = Sha256::new();
    for _ in 0..1000 {
        million.update(&[b'a'; 1000]);
    }
    let out = "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0";
    assert_eq!(million.digest(), hex(out));

    let abc = "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a
               2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";
    assert_eq!(sha512(b"abc"), hex::<64>(abc));
}
