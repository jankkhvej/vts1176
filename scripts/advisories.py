#!/usr/bin/env python3
"""Check our Rust dependencies against today's RustSec advisories.

Looks up every crates.io package in Cargo.lock, and the releases that our forks
in crates/ were made from (FORKS), in the RustSec database, a fresh copy of
which goes to target/advisory-db. For the crates we compile and the forks it
also asks the crates.io index whether the version was withdrawn ("yanked") or
its checksum has changed.

Fails for a finding in a crate we compile or have forked. Packages that are only
stubs in vendor/ are never compiled, so findings there are only printed.
Vulnerabilities, unsound and unmaintained crates all count, as in deny.toml.
A finding that does not concern us goes into IGNORE, with the reason.

Not covered: the C code in third_party/, the toolchain and its standard library.

    scripts/advisories.py             # needs git and network access
    scripts/advisories.py --offline   # with the last copy, without the index

Runs daily on GitHub (.github/workflows/advisories.yml). Needs Python 3.11 or
newer (tomllib) and nothing outside the standard library.
"""

import json
import pathlib
import re
import shutil
import subprocess
import sys
import urllib.request

if sys.version_info < (3, 11):
    sys.exit("advisories.py needs Python 3.11 or newer (tomllib)")

import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
DATABASE = ROOT / "target" / "advisory-db"
DATABASE_URL = "https://github.com/RustSec/advisory-db"
INDEX_URL = "https://index.crates.io"

# Upstream crate and the release that the fork is based on (DEPENDENCIES.md).
FORKS = {
    ("alacritty_terminal", "0.26.0"): "crates/vts-alacritty",
    ("sunset", "0.6.0"): "crates/vts-sunset",
    ("vte", "0.15.0"): "crates/vts-vte",
    ("xarxa", "0.15.0"): "crates/vts-xarxa",
    ("xarxa-driver", "0.2.0"): "crates/vts-xarxa/src/driver",
}

# Advisories that do not concern us or are fixed in our fork: id -> reason.
IGNORE: dict[str, str] = {}

# The database has far more; fewer means that its format or place has changed.
MIN_ADVISORIES = 1000

VERSION = re.compile(r"(\d+)(?:\.(\d+))?(?:\.(\d+))?(?:-([0-9A-Za-z.-]+))?(?:\+\S+)?")
REQUIREMENT = re.compile(r"(>=|<=|>|<|=|\^|)\s*(\d\S*)")


def parse(version: str) -> tuple:
    """A key that sorts versions as semver does."""
    match = VERSION.fullmatch(version)
    if not match:
        raise ValueError(f"cannot read version {version!r}")
    numbers = tuple(int(n or 0) for n in match.group(1, 2, 3))
    if match[4] is None:
        return numbers, (1,)  # a release comes after its pre-releases
    parts = (
        (0, int(p), "") if p.isdigit() else (1, 0, p) for p in match[4].split(".")
    )
    return numbers, (0, *parts)


def matches(version: str, requirement: str) -> bool:
    """Whether a version meets a requirement such as ">= 1.2.3, < 1.3.0"."""
    ours = parse(version)
    for part in requirement.split(","):
        match = REQUIREMENT.fullmatch(part.strip())
        if not match:
            raise ValueError(f"cannot read requirement {requirement!r}")
        operator, text = match[1], match[2]
        bound = parse(text)
        if operator in ("", "^"):
            # Up to the next change of the leftmost number that is not zero.
            given = re.split(r"[-+]", text)[0].count(".") + 1
            numbers = bound[0]
            place = next((i for i in range(given) if numbers[i]), given - 1)
            end = numbers[:place] + (numbers[place] + 1,) + (0,) * (2 - place)
            good = bound <= ours and ours[0] < end
        elif operator == "=":
            if text.count(".") < 2:
                raise ValueError(f"cannot read requirement {requirement!r}")
            good = ours == bound
        else:
            good = {
                ">=": ours >= bound, "<=": ours <= bound,
                ">": ours > bound, "<": ours < bound,
            }[operator]
        if not good:
            return False
    return True


def self_test() -> None:
    for version, requirement, expected in [
        ("1.0.157", ">= 1.0.157", True),
        ("1.0.156", ">= 1.0.157", False),
        ("1.10.0", "> 1.9.9", True),
        ("1.38.5", ">= 1.38.2, < 1.39.0", True),
        ("1.39.0", ">= 1.38.2, < 1.39.0", False),
        ("0.3.10", "<= 0.3.9", False),
        ("0.3.10", "= 0.3.10", True),
        ("1.0.0-rc.2", ">= 1.0.0", False),
        ("1.0.0-rc.10", "> 1.0.0-rc.2", True),
        ("0.2.9", "^0.2.3", True),
        ("0.3.0", "^0.2.3", False),
        ("0.0.4", "^0.0.3", False),
        ("1.9.0", "1", True),
        ("2.0.0", "1", False),
        ("0.9.0", "0", True),
        ("2.0.1+wasi-0.2.12", "< 2.0.2", True),
    ]:
        if matches(version, requirement) != expected:
            raise SystemExit(f"self-test: {version} against {requirement!r} is wrong")


def fetch_database() -> None:
    if DATABASE.exists():
        shutil.rmtree(DATABASE)
    subprocess.run(
        ["git", "clone", "--quiet", "--depth", "1", DATABASE_URL, str(DATABASE)], check=True
    )


def advisories() -> list[dict]:
    """All advisories for crates that have not been withdrawn."""
    found, total = [], 0
    for path in sorted(DATABASE.glob("crates/*/RUSTSEC-*.md")):
        head = re.match(r"\s*```toml\n(.*?)\n```", path.read_text("utf-8"), re.DOTALL)
        if not head:
            raise SystemExit(f"cannot read {path}")
        total += 1
        entry = tomllib.loads(head[1])
        if "withdrawn" not in entry["advisory"]:
            found.append(entry)
    if total < MIN_ADVISORIES:
        raise SystemExit(f"only {total} advisories in {DATABASE}: has the format changed?")
    return found


def affected(version: str, entry: dict) -> bool:
    ranges = entry.get("versions", {})
    safe = ranges.get("patched", []) + ranges.get("unaffected", [])
    return not any(matches(version, requirement) for requirement in safe)


def index_problem(name: str, version: str, checksum: str | None) -> str | None:
    """What the crates.io index has against a version, if anything."""
    lower = name.lower()
    folder = {1: "1", 2: "2", 3: f"3/{lower[0]}"}.get(len(lower), f"{lower[:2]}/{lower[2:4]}")
    with urllib.request.urlopen(f"{INDEX_URL}/{folder}/{lower}", timeout=30) as reply:
        releases = [json.loads(line) for line in reply.read().splitlines()]
    release = next((r for r in releases if r["vers"] == version), None)
    if release is None:
        return "is no longer in the crates.io index"
    if checksum and release["cksum"] != checksum:
        return "has another checksum on crates.io than in Cargo.lock"
    if release["yanked"]:
        return "was yanked from crates.io"
    return None


def main() -> None:
    offline = sys.argv[1:] == ["--offline"]
    if sys.argv[1:] and not offline:
        raise SystemExit("usage: advisories.py [--offline]")
    self_test()

    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]
    locked = {(p["name"], p["version"]): p["checksum"] for p in lock if "source" in p}
    audits = tomllib.loads((ROOT / "supply-chain" / "audits.toml").read_text())["audit"]
    # vendor.py --check makes sure that these are the crates we compile.
    compiled = {(a["crate"], a["version"]) for a in audits}
    if not compiled <= locked.keys():
        raise SystemExit("audits.toml does not match Cargo.lock: run vendor.py --check")
    ours = compiled | FORKS.keys()

    if not offline:
        fetch_database()
    entries = advisories()

    problems = 0
    for name, version in sorted(locked.keys() | FORKS.keys()):
        for entry in entries:
            advisory = entry["advisory"]
            if advisory["package"] != name or not affected(version, entry):
                continue
            kind = advisory.get("informational", "vulnerability")
            text = f"{name} {version}: {advisory['id']} ({kind})"
            if advisory["id"] in IGNORE:
                print(f"ignored: {text}: {IGNORE[advisory['id']]}")
            elif (name, version) not in ours:
                print(f"stub, not compiled: {text}")
            else:
                problems += 1
                where = FORKS.get((name, version))
                print(f"PROBLEM: {text}{f', forked in {where}' if where else ''}")
                print(f"  https://rustsec.org/advisories/{advisory['id']}")
    if not offline:
        for name, version in sorted(ours):
            problem = index_problem(name, version, locked.get((name, version)))
            if problem:
                problems += 1
                print(f"PROBLEM: {name} {version} {problem}")

    print(
        f"{len(entries)} advisories, {len(compiled)} compiled crates, {len(FORKS)} forks, "
        f"{len(locked) - len(compiled)} stubs: {problems or 'no'} problem{'s' * (problems != 1)}"
    )
    if problems:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
