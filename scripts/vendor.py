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
so that every change to it shows up in review. Finally it checks
supply-chain/audits.toml: every compiled crate needs an audit entry matching
its version, checksum and files, and crates linked into kernel.img need a full one.
The C code and test data in third_party/ must match the SHA256SUMS file in
each directory, with no file missing or extra.

Run from anywhere inside the repository, with network access:

    scripts/vendor.py           # re-vendor, write cargo-tree.txt, check audits
    scripts/vendor.py --tree    # only write cargo-tree.txt (offline)
    scripts/vendor.py --check   # only check audits and third_party/ (offline)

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
AUDITS = ROOT / "supply-chain" / "audits.toml"
LOCK = ROOT / "Cargo.lock"
THIRD_PARTY = ROOT / "third_party"
# Ours; every other file in a third_party/ directory comes from upstream.
OWN_FILES = {"README.md", "SHA256SUMS"}
# The crate that becomes kernel.img; everything it links must be read in full.
KERNEL = "vts-kernel"

# Manifest tables that name files a stub does not have; Cargo checks them.
DROP_TABLES = {"bin", "example", "test", "bench", "lib"}
# [package] keys that would make Cargo run or link something.
DROP_PACKAGE_KEYS = {"build", "links"}
STUB_LIB = "src/lib.rs"

HEADER = re.compile(r"^\[\[?\s*([^\]\s.]+)[^\]]*\]\]?\s*(#.*)?$")
KEY = re.compile(r"^\s*([A-Za-z0-9_-]+)\s*=")


def cargo(*args: str) -> str:
    """Run cargo in the repository root and return its stdout. Its progress
    output is shown only if it fails."""
    run = subprocess.run(["cargo", *args], cwd=ROOT, capture_output=True, text=True)
    if run.returncode != 0:
        sys.stderr.write(run.stderr)
        raise SystemExit(f"cargo {args[0]} failed")
    return run.stdout


def cargo_sysroot() -> pathlib.Path:
    """Sysroot of the pinned toolchain (rust-toolchain.toml)."""
    out = subprocess.run(
        ["rustc", "--print", "sysroot"], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout
    return pathlib.Path(out.strip())


def metadata(target: str) -> dict:
    return json.loads(
        cargo(
            "metadata", "--format-version", "1", "--locked",
            "--all-features", "--filter-platform", target,
        )
    )


def reachable(meta: dict, skip: str | None) -> set[str]:
    """Package ids reachable from the workspace members (all dependency
    kinds), leaving out the member named `skip`."""
    pkgs = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = [i for i in meta["workspace_members"] if pkgs[i]["name"] != skip]
    seen = set(todo)
    while todo:
        for dep in nodes[todo.pop()]["deps"]:
            if dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    return seen


def used_packages() -> set[tuple[str, str]]:
    """(name, version) of every registry package some build of ours uses.
    The kernel only builds for the Pi, so on the other platforms its own
    dependencies (and theirs, such as rlsf's libc for unix) do not count."""
    used = set()
    for target in TARGETS:
        meta = metadata(target)
        ids = reachable(meta, None if target == TARGETS[0] else KERNEL)
        for pkg in meta["packages"]:
            if pkg["id"] in ids and pkg["source"]:
                used.add((pkg["name"], pkg["version"]))
    return used


def kernel_packages() -> set[tuple[str, str]]:
    """Registry packages linked into kernel.img: reachable from the kernel
    crate through normal (not build or dev) dependencies on the Pi target."""
    meta = metadata(TARGETS[0])
    pkgs = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = [i for i, p in pkgs.items() if p["name"] == KERNEL and not p["source"]]
    seen = set()
    while todo:
        node = nodes[todo.pop()]
        for dep in node["deps"]:
            normal = any(k["kind"] is None for k in dep["dep_kinds"])
            if normal and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    return {(pkgs[i]["name"], pkgs[i]["version"]) for i in seen if pkgs[i]["source"]}


def digest(path: pathlib.Path) -> str:
    """One sum over names and contents of all files of a vendored package.
    Cargo compares them only with .cargo-checksum.json, which lies next to
    them, so a change to both would go unnoticed."""
    total = hashlib.sha256()
    for file in sorted(p for p in path.rglob("*") if not p.is_dir()):
        name = file.relative_to(path).as_posix()
        if name != ".cargo-checksum.json":
            total.update(f"{hashlib.sha256(file.read_bytes()).hexdigest()}  {name}\n".encode())
    return total.hexdigest()


def is_stub(path: pathlib.Path) -> bool:
    files = {p.relative_to(path).as_posix() for p in path.rglob("*") if not p.is_dir()}
    return files == {".cargo-checksum.json", "Cargo.toml", STUB_LIB} and not (path / STUB_LIB).read_bytes()


def check_audits(used: set[tuple[str, str]]) -> list[str]:
    """Problems with supply-chain/audits.toml; empty if it is complete."""
    lock = tomllib.loads(LOCK.read_text())
    checksums = {(p["name"], p["version"]): p.get("checksum") for p in lock["package"]}
    audits = tomllib.loads(AUDITS.read_text()).get("audit", [])
    problems = []
    by_key = {}
    for i, a in enumerate(audits, 1):
        if not isinstance(a.get("crate"), str) or not isinstance(a.get("version"), str):
            problems.append(f"audit entry {i}: needs crate and version")
            continue
        by_key[(a["crate"], a["version"])] = a
    kernel = kernel_packages()
    for key in sorted(used):
        name = f"{key[0]} {key[1]}"
        audit = by_key.get(key)
        if audit is None:
            problems.append(f"{name}: no audit entry")
            continue
        if audit.get("checksum") != checksums.get(key):
            problems.append(f"{name}: audit checksum does not match Cargo.lock")
        found = digest(VENDOR / f"{key[0]}-{key[1]}")
        if audit.get("files") != found:
            problems.append(f"{name}: vendor/ is not what was audited (files = \"{found}\")")
        if audit.get("review") not in ("full", "partial", "none"):
            problems.append(f"{name}: review must be full, partial or none")
        if key in kernel and audit.get("review") != "full":
            problems.append(f"{name}: linked into kernel.img, needs review = \"full\"")
    for key in sorted(set(by_key) - used):
        problems.append(f"{key[0]} {key[1]}: audit entry for a crate that is not used")
    compiled = {f"{name}-{version}" for name, version in used}
    for path in sorted(VENDOR.iterdir()):
        if path.name not in compiled and not is_stub(path):
            problems.append(f"vendor/{path.name}: not used, but not a stub")
    return problems


def report_audits(used: set[tuple[str, str]]) -> None:
    problems = check_audits(used)
    if problems:
        print(f"{AUDITS.relative_to(ROOT)}: {len(problems)} problem(s)")
        for p in problems:
            print(f"  {p}")
        raise SystemExit(1)
    print(f"{AUDITS.relative_to(ROOT)}: all {len(used)} compiled crates audited")


def check_third_party() -> None:
    """Every upstream file is listed in SHA256SUMS and unchanged."""
    problems = []
    count = 0
    for directory in sorted(p for p in THIRD_PARTY.iterdir() if p.is_dir()):
        listed = {}
        for line in (directory / "SHA256SUMS").read_text().splitlines():
            digest, name = line.split("  ", 1)
            listed[name] = digest
        found = {
            str(p.relative_to(directory)): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in directory.rglob("*") if p.is_file()
        }
        for name in OWN_FILES:
            found.pop(name, None)
        for name in sorted(listed.keys() | found.keys()):
            if name not in found:
                problems.append(f"{directory.name}/{name}: missing")
            elif name not in listed:
                problems.append(f"{directory.name}/{name}: not in SHA256SUMS")
            elif listed[name] != found[name]:
                problems.append(f"{directory.name}/{name}: changed")
        count += len(found)
    if problems:
        print(f"third_party/: {len(problems)} problem(s)")
        for p in problems:
            print(f"  {p}")
        raise SystemExit(1)
    print(f"third_party/: all {count} files as upstream")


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


def dependency_tree() -> str:
    """The text of cargo-tree.txt."""
    trees = []
    for target in TARGETS:
        skip = [] if target == TARGETS[0] else ["--exclude", KERNEL]
        tree = cargo(
            "tree", "--workspace", *skip, "--locked", "--offline",
            "--target", target, "--edges", "normal,build",
        )
        # Local paths stay out of the repository.
        tree = tree.replace(f"({ROOT}/", "(./")
        trees.append(
            f"# cargo tree --workspace {' '.join(skip)}{' ' if skip else ''}"
            f"--target {target} --edges normal,build\n\n{tree}"
        )
    return "\n".join(trees)


def main() -> None:
    if sys.argv[1:] == ["--tree"]:
        TREE.write_text(dependency_tree())
        return
    if sys.argv[1:] == ["--check"]:
        if TREE.read_text() != dependency_tree():
            raise SystemExit(f"{TREE.name} is out of date: run vendor.py --tree")
        check_third_party()
        report_audits(used_packages())
        return
    if sys.argv[1:]:
        raise SystemExit("usage: vendor.py [--check | --tree]")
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

    TREE.write_text(dependency_tree())

    print(f"vendor/: {len(kept)} packages kept, {len(stubbed)} stubbed")
    for name in stubbed:
        print(f"  stub: {name}")
    print(f"{TREE.name}: written")
    check_third_party()
    report_audits(used)


if __name__ == "__main__":
    main()
