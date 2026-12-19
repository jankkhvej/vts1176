# Dependencies

Every third-party dependency of VTS1176: Rust crates (including transitive
ones), C code in `third_party/` and code ported from other projects. A row is
added in the same change that adds the dependency, after maintainer sign-off.

Licence policy and review rules: [CLAUDE.md](CLAUDE.md) and
[docs/brief.md](docs/brief.md#licensing-and-dependency-policy).

| Name | Version / commit | Licence | Kind | Used by | Upstream | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| Terminus Font (BDF: `ter-u16n`, `ter-u32n`) | 4.49.1 (tarball sha256 `d961c1b7…ef79`) | OFL-1.1 (Reserved Font Name "Terminus Font") | font | `vts-kernel` (packed at build time, embedded) | <https://terminus-font.sourceforge.net/> | Unmodified BDF + `OFL.TXT` in `assets/fonts/terminus/`; the converted form is not called "Terminus Font" |

Kind: `crate` (Rust, vendored), `c` (C code in `third_party/`), `port`
(code ported into our source, original header kept), `font`, `toolchain`.

The Rust toolchain itself is pinned in `rust-toolchain.toml`.
