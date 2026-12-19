#!/usr/bin/env python3
"""Vendor all Rust crates into vendor/, keeping only what our platforms use.

`cargo vendor` copies every package in Cargo.lock, including dependencies
that only exist for platforms we never build (Windows, wasm, SDL...). This
script runs it, then replaces each package that no build of ours can use
with a stub: its Cargo.toml (so Cargo can still resolve the lock file)
without bin/example/test/bench targets, build script or `links`, an empty
src/lib.rs, and file checksums rewritten to match. The package checksum
from Cargo.lock is kept. Stubs are never compiled.

The kernel is built with -Zbuild-std, so Cargo also resolves the standard
library's own lock file (library/Cargo.lock in the pinned toolchain's
rust-src). Its crates.io dependencies are vendored here too (`--sync`) and
stubbed like the rest: core and alloc compile none of them, Cargo only
needs their manifests.

It also writes cargo-tree.txt: the dependency tree per platform, checked in
so that every change to it shows up in review.

Run from anywhere inside the repository, with network access:

    scripts/vendor.py

Needs Python 3.11 or newer (tomllib) and nothing outside the standard
library.
"""

import hashlib
import json
import pathlib
import re
import shutil
import subprocess
import sys

if sys.version_info < (3, 11):
    sys.exit("vendor.py needs Python 3.11 or newer (tomllib)")

import tomllib

# The platforms we build for: the Pi kernel and the macOS desktop harness.
TARGETS = ["armv6-none-eabihf", "aarch64-apple-darwin"]

ROOT = pathlib.Path(__file__).resolve().parent.parent
VENDOR = ROOT / "vendor"
TREE = ROOT / "cargo-tree.txt"

# Manifest tables that name files a stub does not have; Cargo checks them.
DROP_TABLES = {"bin", "example", "test", "bench", "lib"}
# [package] keys that would make Cargo run or link something.
DROP_PACKAGE_KEYS = {"build", "links"}
STUB_LIB = "src/lib.rs"

HEADER = re.compile(r"^\[\[?\s*([^\]\s.]+)[^\]]*\]\]?\s*(#.*)?$")
KEY = re.compile(r"^\s*([A-Za-z0-9_-]+)\s*=")


def cargo(*args: str) -> str:
    """Run cargo in the repository root and return its stdout."""
    return subprocess.run(
        ["cargo", *args], cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True
    ).stdout


def cargo_sysroot() -> pathlib.Path:
    """Sysroot of the pinned toolchain (rust-toolchain.toml)."""
    out = subprocess.run(
        ["rustc", "--print", "sysroot"], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout
    return pathlib.Path(out.strip())


def used_packages() -> set[tuple[str, str]]:
    """(name, version) of every registry package some build of ours uses."""
    used = set()
    for target in TARGETS:
        meta = json.loads(
            cargo(
                "metadata", "--format-version", "1", "--locked",
                "--all-features", "--filter-platform", target,
            )
        )
        ids = {node["id"] for node in meta["resolve"]["nodes"]}
        for pkg in meta["packages"]:
            if pkg["id"] in ids and pkg["source"]:
                used.add((pkg["name"], pkg["version"]))
    return used


def stub_manifest(text: str) -> str:
    """Cargo.toml without the tables and keys a stub cannot satisfy."""
    out = []
    table = None
    for line in text.splitlines():
        m = HEADER.match(line)
        if m:
            table = m.group(1)
        if table in DROP_TABLES:
            continue
        if table == "package" and not m:
            k = KEY.match(line)
            if k and k.group(1) in DROP_PACKAGE_KEYS:
                continue
        out.append(line)
    out += ["", "[lib]", f'path = "{STUB_LIB}"', ""]
    result = "\n".join(out)

    # The line filter is simple; prove it did exactly what was meant.
    expected = tomllib.loads(text)
    for k in DROP_TABLES:
        expected.pop(k, None)
    for k in DROP_PACKAGE_KEYS:
        expected.get("package", {}).pop(k, None)
    expected["lib"] = {"path": STUB_LIB}
    if tomllib.loads(result) != expected:
        raise SystemExit("stub manifest differs from the intended edit")
    return result


def stub(path: pathlib.Path) -> None:
    """Replace a vendored package directory with a stub."""
    manifest = stub_manifest((path / "Cargo.toml").read_text())
    checksums = json.loads((path / ".cargo-checksum.json").read_text())
    shutil.rmtree(path)
    (path / "src").mkdir(parents=True)
    files = {"Cargo.toml": manifest.encode(), STUB_LIB: b""}
    for name, data in files.items():
        (path / name).write_bytes(data)
    checksums["files"] = {
        name: hashlib.sha256(data).hexdigest() for name, data in files.items()
    }
    (path / ".cargo-checksum.json").write_text(
        json.dumps(checksums, sort_keys=True, separators=(",", ":"))
    )


def main() -> None:
    if VENDOR.exists():
        shutil.rmtree(VENDOR)
    # cargo vendor ignores our [source] replacement by default, so this
    # downloads from crates.io (the only step that may use the network) and
    # checks each package against the lock files.
    sysroot = cargo_sysroot()
    library = sysroot / "lib/rustlib/src/rust/library/Cargo.toml"
    cargo(
        "vendor", "--config", "net.offline=false", "--locked", "--versioned-dirs",
        "--sync", str(library), str(VENDOR),
    )
    # Read after vendoring: with the source replacement in
    # .cargo/config.toml, Cargo reads the manifests from vendor/.
    used = used_packages()

    kept, stubbed = [], []
    for path in sorted(p for p in VENDOR.iterdir() if p.is_dir()):
        meta = tomllib.loads((path / "Cargo.toml").read_text())["package"]
        key = (meta["name"], meta["version"])
        if key in used:
            kept.append(path.name)
        else:
            stub(path)
            stubbed.append(path.name)

    trees = []
    for target in TARGETS:
        tree = cargo(
            "tree", "--workspace", "--locked", "--offline",
            "--target", target, "--edges", "normal,build",
        )
        # Local paths stay out of the repository.
        tree = tree.replace(f"({ROOT}/", "(./")
        trees.append(f"# cargo tree --workspace --target {target} --edges normal,build\n\n{tree}")
    TREE.write_text("\n".join(trees))

    print(f"vendor/: {len(kept)} packages kept, {len(stubbed)} stubbed")
    for name in stubbed:
        print(f"  stub: {name}")
    print(f"{TREE.name}: written")


if __name__ == "__main__":
    main()
