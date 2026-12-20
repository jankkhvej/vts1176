# Licence texts not shipped in a crate package

Some crates publish their licence files only at the root of their git
repository, not in the package on crates.io. `vendor/` must stay byte for
byte what crates.io serves (cargo checks it), so their licence texts are
kept here instead, copied unchanged from the upstream repository at the
commit the vendored package was built from (its `.cargo_vcs_info.json`).

| Crate | Version | Upstream commit | Files |
| --- | --- | --- | --- |
| `rlsf` | 0.2.3 | `yvt/rlsf` `1eda84da633972157e65cb7956bd3f3e43a32528` | `rlsf/LICENSE-MIT`, `rlsf/LICENSE-APACHE` |
