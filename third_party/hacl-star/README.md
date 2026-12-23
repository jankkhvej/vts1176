# HACL*

Cryptography in C, generated from a proof in F* that it computes what the
standards say, stays inside its memory and does not branch on secrets or use
them as addresses. Linked into `kernel.img` through `crates/vts-crypto`.

- Upstream: <https://github.com/hacl-star/hacl-star>
- Commit: `f557259007db9933442dde10aa995c1b00bd3446` (2026-10-29)
- Licence: MIT (the generated C; `LICENSE`, and at the top of each file). The
  files in `karamel/` are Apache-2.0 or MIT, as their headers say; used here
  under MIT.

| Here | Upstream |
| --- | --- |
| `src/` | `dist/portable-gcc-compatible/` |
| `karamel/` | `dist/karamel/` |

Unmodified: only the files that X25519, Ed25519, ChaCha20, Poly1305 and SHA-2
need. `SHA256SUMS` lists them; `scripts/vendor.py --check` compares. Our
settings and the few C library headers they ask for are in
`crates/vts-crypto/c/include/`.

`Hacl_Curve25519_51.c` uses 128-bit numbers, which a 32-bit ARM does not have.
They come from `FStar_UInt128_Verified.h`, which is generated and proven too.
Not proven are the small hand-written headers in `karamel/include/` (loading
and storing bytes) and `lib_intrinsics.h`.
