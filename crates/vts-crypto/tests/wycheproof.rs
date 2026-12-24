//! Project Wycheproof's test vectors (third_party/wycheproof): inputs chosen
//! to hit known mistakes in implementations.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

mod json;

use json::Value;
use vts_crypto::{chacha20, ed25519_verify, equal, poly1305, x25519};

/// Each test with its group.
fn for_each(file: &str, mut check: impl FnMut(&Value, &Value)) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../third_party/wycheproof/");
    let text = std::fs::read_to_string(format!("{dir}{file}")).unwrap();
    let root = json::parse(&text);
    let mut n = 0;
    for group in root.get("testGroups").list() {
        for test in group.get("tests").list() {
            check(group, test);
            n += 1;
        }
    }
    assert_eq!(n.to_string(), root.get("numberOfTests").text());
}

fn array<const N: usize>(v: &Value) -> [u8; N] {
    v.hex().try_into().expect("a value of the right size")
}

#[test]
fn x25519_vectors() {
    let (mut shared_ok, mut zero) = (0, 0);
    for_each("x25519_test.json", |_, t| {
        let expected: [u8; 32] = array(t.get("shared"));
        let got = x25519(&array(t.get("private")), &array(t.get("public")));
        let id = t.get("tcId").text();
        // "acceptable" are odd public keys that X25519 still defines; the
        // ones with an all-zero result must be refused.
        assert_ne!(t.get("result").text(), "invalid", "test {id}");
        match &got {
            Some(s) => {
                assert_eq!(*s.expose(), expected, "test {id}");
                assert_ne!(expected, [0; 32], "test {id}");
                shared_ok += 1;
            }
            None => {
                assert_eq!(expected, [0; 32], "test {id}");
                assert_eq!(t.get("result").text(), "acceptable", "test {id}");
                zero += 1;
            }
        }
    });
    println!("{shared_ok} results, {zero} refused");
    assert!(shared_ok > 400 && zero > 10);
}

#[test]
fn ed25519_vectors() {
    let (mut accepted, mut refused) = (0, 0);
    for_each("ed25519_test.json", |g, t| {
        let public = array(g.get("publicKey").get("pk"));
        let ok = match <[u8; 64]>::try_from(t.get("sig").hex()) {
            Ok(signature) => ed25519_verify(&public, &t.get("msg").hex(), &signature),
            // The wrong size cannot even be passed in.
            Err(_) => false,
        };
        let id = t.get("tcId").text();
        match t.get("result").text() {
            "valid" => assert!(ok, "test {id}"),
            "invalid" => assert!(!ok, "test {id}"),
            // Public keys with a small-order part, where the RFC allows both. We refuse a key
            // that is nothing else, because then anyone can sign for it. With the others, too,
            // only the owner can sign.
            other => {
                assert_eq!(other, "acceptable", "test {id}");
                let small = t.get("flags").list()[0].text() == "SmallOrderPublicKey";
                assert_eq!(ok, !small, "test {id}");
                refused += u32::from(small);
            }
        }
        accepted += u32::from(ok);
    });
    println!("{accepted} accepted");
    assert!(accepted > 50 && refused == 8);
}

/// RFC 8439's own combination, put together here from the two parts.
fn aead(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8], seal: bool) -> [u8; 16] {
    let mut one_time = [0; 32];
    chacha20(key, nonce, 0, &mut one_time);
    if seal {
        chacha20(key, nonce, 1, data);
    }
    let mut mac = Vec::new();
    for part in [aad, data] {
        mac.extend(part);
        mac.resize(mac.len().next_multiple_of(16), 0);
    }
    mac.extend((aad.len() as u64).to_le_bytes());
    mac.extend((data.len() as u64).to_le_bytes());
    if !seal {
        chacha20(key, nonce, 1, data);
    }
    poly1305(&one_time, &mac)
}

#[test]
fn chacha20_poly1305_vectors() {
    let (mut valid, mut invalid, mut other_nonce) = (0, 0, 0);
    for_each("chacha20_poly1305_test.json", |_, t| {
        let id = t.get("tcId").text();
        let result = t.get("result").text();
        let Ok(nonce) = <[u8; 12]>::try_from(t.get("iv").hex()) else {
            assert_eq!(result, "invalid", "test {id}");
            other_nonce += 1;
            return;
        };
        let key = array(t.get("key"));
        let aad = t.get("aad").hex();
        let (plain, sealed) = (t.get("msg").hex(), t.get("ct").hex());
        let mut data = sealed.clone();
        let tag = aead(&key, &nonce, &aad, &mut data, false);
        let ok = equal(&tag, &t.get("tag").hex());
        assert_eq!(ok, result == "valid", "test {id}");
        if ok {
            assert_eq!(data, plain, "test {id}");
            let mut data = plain;
            assert_eq!(aead(&key, &nonce, &aad, &mut data, true), tag, "test {id}");
            assert_eq!(data, sealed, "test {id}");
            valid += 1;
        } else {
            invalid += 1;
        }
    });
    println!("{valid} valid, {invalid} invalid, {other_nonce} with other nonce sizes");
    assert!(valid > 200 && invalid > 50);
}
