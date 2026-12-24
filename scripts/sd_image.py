#!/usr/bin/env python3
"""Build the kernel and make the files of a release.

    scripts/sd_image.py FIRMWARE [OUT]

FIRMWARE is a directory with bootcode.bin, start.elf, fixup.dat and
LICENCE.broadcom of the Raspberry Pi firmware release named below, from `boot/` of
https://github.com/raspberrypi/firmware. They are not in this repository; their
SHA-256 sums are checked. OUT (default: target/release-files) gets

    vts1176-VERSION.img.xz   an SD card: partition table and FAT32 with the firmware,
                             kernel.img, config.txt, the example of terminal.toml and
                             the licence texts
    kernel.img               the kernel alone, to update a card
    LICENSES.txt             the licences of everything in both
    SHA256SUMS               of these files and of the unpacked image

The same input gives the same image: times, serial numbers and the order of the
files are fixed. The .xz file also depends on the version of liblzma, so the sum of
the unpacked image is the one to compare.

Python 3, standard library only.
"""

import hashlib
import lzma
import pathlib
import re
import struct
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent

FIRMWARE_RELEASE = "1.20260915"
FIRMWARE = {
    "bootcode.bin": "4245ec23b58158dc3e55f3e065eb4ecc0c0705d76c8db506e9f824941feee32e",
    "start.elf": "32f990801e7765bae6fe5cb940ba5eeff02dd0dac8dc5474db5b3fd345281790",
    "fixup.dat": "7853f2b51e4489f8b3ce6f9c52fd0afdda38c7383961524e0883d34afcb4827b",
    "LICENCE.broadcom": "c7283ff51f863d93a275c66e3b4cb08021a5dd4d8c1e7acc47d872fbe52d3d6b",
}

SECTOR = 512
# QEMU takes only cards whose size is a power of two.
CARD = (256 << 20) // SECTOR
# The partition starts at 1 MB, as partitioning tools do it.
START = 2048
# 2 KB. FAT32 needs at least 65,525 clusters, or other systems take it for FAT16.
PER_CLUSTER = 4
RESERVED = 32
SERIAL = 0x11760001
LABEL = b"VTS1176    "
# 1 January 1980, as in the files that the terminal saves.
DATE = 0x0021
END_OF_CHAIN = 0x0fffffff


def short_name(name: str, taken: set[bytes]) -> bytes:
    """The 11 bytes of the 8.3 name. The real name is always in a long entry."""
    base, _, ext = name.upper().rpartition(".") if "." in name else (name.upper(), "", "")
    fits = re.fullmatch(r"[A-Z0-9_-]{1,8}", base) and re.fullmatch(r"[A-Z0-9_-]{0,3}", ext)
    if not fits:
        base = re.sub(r"[^A-Z0-9_-]", "", base)[:6] + "~1"
    short = base.encode().ljust(8) + ext[:3].encode().ljust(3)
    if short in taken:
        raise ValueError(f"{name}: a second file with the short name {short}")
    taken.add(short)
    return short


def directory_entries(name: str, short: bytes, cluster: int, size: int) -> bytes:
    """The long name, last part first, and the entry itself."""
    checksum = 0
    for b in short:
        checksum = ((checksum >> 1 | checksum << 7) + b) & 0xff
    units = name.encode("utf-16-le")
    if len(units) % 26:
        units += b"\0\0"
        units += b"\xff" * (-len(units) % 26)
    parts = [units[i:i + 26] for i in range(0, len(units), 26)]
    out = b""
    for number, part in reversed(list(enumerate(parts, 1))):
        last = 0x40 if number == len(parts) else 0
        out += struct.pack("<B10sBBB12sH4s", number | last, part[:10], 0x0f, 0, checksum,
                           part[10:22], 0, part[22:])
    return out + struct.pack("<11sBBBHHHHHHHI", short, 0x20, 0, 0, 0, DATE, DATE, cluster >> 16,
                             0, DATE, cluster & 0xffff, size)


def card(files: dict[str, bytes]) -> bytes:
    """The image of a card with these files in the root directory."""
    size = CARD - START
    # As large as needed if the FATs took no room, so a little too large.
    fat_sectors = -(-(size // PER_CLUSTER + 2) * 4 // SECTOR)
    data_start = RESERVED + 2 * fat_sectors
    clusters = (size - data_start) // PER_CLUSTER
    if clusters < 65525:
        raise ValueError(f"{clusters} clusters are too few for FAT32")

    bytes_per_cluster = PER_CLUSTER * SECTOR
    fat = [0x0ffffff8, END_OF_CHAIN]

    def chain(length: int) -> int:
        """Reserve clusters for so many bytes; the first one."""
        first, count = len(fat), -(-length // bytes_per_cluster)
        if not count:
            return 0
        fat.extend(range(first + 1, first + count))
        fat.append(END_OF_CHAIN)
        return first

    taken: set[bytes] = set()
    entries = [(name, short_name(name, taken), data) for name, data in files.items()]
    listing = struct.pack("<11sB14xHI", LABEL, 0x08, 0, 0)[:22] + struct.pack("<HHHI", 0, DATE, 0, 0)
    room = len(listing) + sum(len(directory_entries(n, s, 0, 0)) for n, s, _ in entries)
    root = chain(room)
    placed = [(chain(len(data)), data) for _, _, data in entries]
    for (name, short, data), (first, _) in zip(entries, placed):
        listing += directory_entries(name, short, first, len(data))
    if len(fat) > clusters + 2:
        raise ValueError("the files do not fit")

    boot = struct.pack(
        "<3s8sHBHBHHBHHHIIIHHIHH12xBBBI11s8s", b"\xeb\x58\x90", b"VTS1176 ", SECTOR, PER_CLUSTER,
        RESERVED, 2, 0, 0, 0xf8, 0, 63, 255, START, size, fat_sectors, 0, 0, root, 1, 6,
        0x80, 0, 0x29, SERIAL, LABEL, b"FAT32   ",
    ).ljust(510, b"\0") + b"\x55\xaa"
    used = len(fat) - 2
    info = (b"RRaA" + bytes(480) + b"rrAa" + struct.pack("<II", clusters - used, len(fat))
            + bytes(12) + b"\0\0\x55\xaa")

    image = bytearray(CARD * SECTOR)

    def put(sector: int, data: bytes) -> None:
        image[sector * SECTOR:sector * SECTOR + len(data)] = data

    # The partition table: FAT32 with LBA. The CHS fields say "too large for CHS".
    entry = struct.pack("<B3sB3sII", 0, b"\xfe\xff\xff", 0x0c, b"\xfe\xff\xff", START, size)
    put(0, (bytes(440) + struct.pack("<IH", SERIAL, 0) + entry).ljust(510, b"\0") + b"\x55\xaa")
    for at in (0, 6):
        put(START + at, boot)
        put(START + at + 1, info)
        put(START + at + 2, bytes(510) + b"\x55\xaa")
    table = struct.pack(f"<{len(fat)}I", *fat)
    for n in range(2):
        put(START + RESERVED + n * fat_sectors, table)
    for first, data in [(root, listing), *placed]:
        if data:
            put(START + data_start + (first - 2) * PER_CLUSTER, data)
    return bytes(image)


def header(path: str) -> str:
    """The copyright notice at the top of a file of ours that was ported."""
    text = (ROOT / path).read_text()
    if text.startswith("/*"):
        return text[:text.index("*/") + 2]
    lines = [line.removeprefix("//!").removeprefix(" ") for line in text.splitlines() if line.startswith("//!")]
    notice = "\n".join(lines)
    return notice[notice.index("Copyright (c)"):]


def licences() -> str:
    """The licences of all code and data in kernel.img, and of the firmware."""
    toolchain = pathlib.Path(subprocess.run(
        ["rustc", "--print", "sysroot"], cwd=ROOT, capture_output=True, text=True, check=True,
    ).stdout.strip())
    library = toolchain / "lib" / "rustlib" / "src" / "rust" / "library"
    doc = toolchain / "share" / "doc"
    parts = [
        ("VTS1176", "MIT OR Apache-2.0", [ROOT / "LICENSE-MIT"]),
        ("alacritty_terminal 0.26.0 (modified copy, crates/vts-alacritty)", "Apache-2.0",
         [ROOT / "crates/vts-alacritty/LICENSE-APACHE"]),
        ("vte 0.15.0 (modified copy, crates/vts-vte)", "Apache-2.0 OR MIT", [ROOT / "crates/vts-vte/LICENSE-MIT"]),
        ("xarxa 0.15.0 and xarxa-driver 0.2.0 (modified copy, crates/vts-xarxa)", "0BSD",
         [ROOT / "crates/vts-xarxa/LICENSE-0BSD.txt"]),
        ("sunset (modified copy, crates/vts-sunset)", "0BSD", [ROOT / "crates/vts-sunset/LICENSE-0BSD.txt"]),
        ("HACL*", "MIT", [ROOT / "third_party/hacl-star/LICENSE"]),
        ("bcrypt_pbkdf of OpenBSD (ported, crates/vts-crypto/src/bcrypt.rs)", "ISC",
         [header("crates/vts-crypto/src/bcrypt.rs")]),
        ("FreeBSD bcm2835_wdog.c (ported, crates/vts-board/src/wdog.rs)", "BSD-2-Clause",
         [header("crates/vts-board/src/wdog.rs")]),
        ("FreeBSD bcm2835_rng.c (ported, crates/vts-board/src/rng.rs)", "BSD-2-Clause",
         [header("crates/vts-board/src/rng.rs")]),
        ("FreeBSD dwc_otgreg.h (ported, crates/vts-usb/src/dwc2.rs)", "BSD-2-Clause",
         [header("crates/vts-usb/src/dwc2.rs")]),
        ("Terminus Font 4.49.1 (converted; the result is not called by that name)", "OFL-1.1",
         [ROOT / "assets/fonts/terminus/OFL.TXT"]),
        ("Rust core and alloc libraries", "MIT OR Apache-2.0, tables Unicode-3.0",
         [doc / "clippy/LICENSE-MIT", doc / "rust/licenses/Unicode-3.0.txt"]),
        ("Rust compiler-builtins", "MIT AND Apache-2.0 WITH LLVM-exception",
         [library / "compiler-builtins/LICENSE.txt"]),
    ]
    # The crates in cargo-tree.txt, so that none is forgotten. All of ours but the desktop
    # harness go into the kernel or need nothing else.
    tree = (ROOT / "cargo-tree.txt").read_text().split("--target armv6-none-eabihf", 1)[1].split("\n# ", 1)[0]
    tree = "\n\n".join(t for t in tree.split("\n\n") if not t.startswith("vts-desktop "))
    crates = sorted(set(re.findall(r"── (\S+) v(\S+)(?: \(proc-macro\))?(?: \(\*\))?$", tree, re.M)))
    for name, version in crates:
        directory = ROOT / "vendor" / f"{name}-{version}"
        text = next((p for p in (directory / "LICENSE-MIT", directory / "LICENSE",
                                 ROOT / "licenses" / name / "LICENSE-MIT") if p.exists()), None)
        if text is None:
            raise ValueError(f"no licence text for {name} {version}")
        manifest = tomllib.loads((directory / "Cargo.toml").read_text())
        parts.append((f"{name} {version}", manifest["package"]["license"], [text]))
    out = ["VTS1176: licences\n\n"
           "kernel.img is made of the parts listed here; where there is a choice of licences,\n"
           "the text of the one that is used follows. The source is at\n"
           "https://github.com/jankkhvej/vts1176, DEPENDENCIES.md there has the details.\n\n"
           "The other files on the SD card image, bootcode.bin, start.elf and fixup.dat, are the\n"
           f"firmware of the Raspberry Pi, release {FIRMWARE_RELEASE}, unmodified. Its licence is in\n"
           "LICENCE.broadcom: it may only be used with a Raspberry Pi.\n"]
    for title, licence, texts in parts:
        out.append(f"\n{'=' * 78}\n{title}\nLicence: {licence}\n{'=' * 78}\n")
        for text in texts:
            text = text.read_text() if isinstance(text, pathlib.Path) else text
            out.append(f"\n{text.strip()}\n")
    return "".join(out)


def contents(kernel: bytes, firmware: dict[str, bytes], texts: str) -> dict[str, bytes]:
    """What is on the card, the firmware's files first."""
    return {
        **firmware,
        "kernel.img": kernel,
        "config.txt": (ROOT / "boot" / "config.txt").read_bytes(),
        "terminal.example.toml": (ROOT / "boot" / "terminal.example.toml").read_bytes(),
        "LICENSES.txt": texts.encode(),
    }


def main() -> int:
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    firmware = {name: (pathlib.Path(sys.argv[1]) / name).read_bytes() for name in FIRMWARE}
    for name, data in firmware.items():
        if hashlib.sha256(data).hexdigest() != FIRMWARE[name]:
            sys.exit(f"{name} is not the one of firmware release {FIRMWARE_RELEASE}")
    out = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "target" / "release-files"
    subprocess.run([ROOT / "scripts" / "build-kernel.sh"], check=True)
    kernel = (ROOT / "target" / "kernel.img").read_bytes()
    # A path of this computer would be in the release for good, and make it differ elsewhere.
    for path in (b"/Users/", b"/home/", str(ROOT).encode()):
        if path in kernel:
            sys.exit(f"kernel.img has the path {path.decode()} in it")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    texts = licences()
    image = card(contents(kernel, firmware, texts))

    out.mkdir(parents=True, exist_ok=True)
    name = f"vts1176-{version}.img"
    files = {f"{name}.xz": lzma.compress(image), "kernel.img": kernel, "LICENSES.txt": texts.encode()}
    for file, data in files.items():
        (out / file).write_bytes(data)
    sums = {**files, name: image}
    (out / "SHA256SUMS").write_text("".join(f"{hashlib.sha256(d).hexdigest()}  {f}\n" for f, d in sums.items()))
    print((out / "SHA256SUMS").read_text(), end="")
    changed = subprocess.run(["git", "status", "--porcelain"], cwd=ROOT, capture_output=True, text=True, check=True)
    if changed.stdout:
        print("Not for a release: there are changes that are not committed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
