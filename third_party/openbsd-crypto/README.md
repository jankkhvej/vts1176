# OpenBSD and LibreSSL cryptography, for tests only

A second implementation to compare the results of `crates/vts-crypto` with
(`crates/vts-crypto-check`, on the Mac). **Never part of `kernel.img`**: the
build script refuses to compile it for the Pi.

- Upstream: <https://github.com/openbsd/src>
- Commit: `03349ccb03a73e3d069ef32a73e32c90814a4907` (2026-12-23)

| File | What | Licence |
| --- | --- | --- |
| `sys/crypto/curve25519.*` | X25519 (field code from fiat-crypto) | ISC; the fiat-crypto authors also publish theirs under MIT |
| `sys/crypto/chacha_private.h` | ChaCha20 | public domain |
| `sys/crypto/poly1305.*` | Poly1305 | public domain |
| `lib/libc/hash/*`, `include/sha2.h` | SHA-256, SHA-512 | ISC, BSD-3-Clause |
| `lib/libutil/bcrypt_pbkdf.c` | bcrypt_pbkdf, for the passphrase of an SSH key | ISC |
| `lib/libc/crypt/blowfish.c`, `include/blf.h` | Blowfish, used by it | BSD-3-Clause |
| `lib/libcrypto/curve25519/*` | Ed25519 and a second X25519 (LibreSSL) | ISC |

Unmodified, at their upstream paths, each with its licence at the top.
`SHA256SUMS` lists them; `scripts/vendor.py --check` compares.
