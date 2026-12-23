#!/usr/bin/env python3
"""Make the image of an SD card with macOS's own tools: a partition table and a
FAT32 volume with the contents of a directory.

    scripts/fat_image.py card.img DIRECTORY [MEGABYTES]

The image is attached as a disk while it is made (no root needed), so this checks our FAT32 (crates/vts-fat) against
another implementation. Used by its test `macos` and by qemu-faults.py. macOS and
Python 3, standard library only.
"""

import contextlib
import pathlib
import plistlib
import shutil
import subprocess
import sys
import time
from collections.abc import Iterator


def run(*args: str) -> bytes:
    done = subprocess.run(args, capture_output=True, check=False)
    if done.returncode:
        raise RuntimeError(f"{' '.join(args)}: {done.stderr.decode()}{done.stdout.decode()}")
    return done.stdout


@contextlib.contextmanager
def attached(image: pathlib.Path) -> Iterator[str]:
    """The image as a disk, not mounted."""
    done = plistlib.loads(run(
        "hdiutil", "attach", "-nomount", "-plist", "-imagekey", "diskimage-class=CRawDiskImage",
        str(image),
    ))
    # The disk and, if there is one already, its partition, in any order.
    disk = min((e["dev-entry"] for e in done["system-entities"]), key=len)
    try:
        # Only ever a disk that is our file.
        info = plistlib.loads(run("diskutil", "info", "-plist", disk))
        if info["VirtualOrPhysical"] != "Virtual" or info["Size"] != image.stat().st_size:
            raise RuntimeError(f"{disk} is not the image")
        yield disk
    finally:
        for attempt in range(5):
            try:
                run("hdiutil", "detach", disk)
                break
            except RuntimeError:
                if attempt == 4:
                    raise
                time.sleep(1)


@contextlib.contextmanager
def mounted(volume: str, *options: str) -> Iterator[pathlib.Path]:
    """A volume of an attached image, out of the Finder's sight."""
    run("diskutil", "mount", *options, "nobrowse", volume)
    try:
        mount = plistlib.loads(run("diskutil", "info", "-plist", volume))["MountPoint"]
        if not mount:
            raise RuntimeError(f"{volume} is not mounted")
        yield pathlib.Path(mount)
    finally:
        run("diskutil", "unmount", volume)


def make(image: pathlib.Path, files: pathlib.Path, megabytes: int = 512) -> None:
    with image.open("wb") as f:
        f.truncate(megabytes << 20)
    with attached(image) as disk:
        run("diskutil", "partitionDisk", disk, "MBR", "MS-DOS FAT32", "VTSTEST", "R")
        # partitionDisk mounts it for the Finder; mount it again.
        run("diskutil", "unmount", f"{disk}s1")
        with mounted(f"{disk}s1") as mount:
            shutil.copytree(files, mount, dirs_exist_ok=True, copy_function=shutil.copyfile)


def read(image: pathlib.Path, *names: str) -> list[bytes | None]:
    """These files from the root of such an image; `None` for one that is not there."""
    with attached(image) as disk, mounted(f"{disk}s1", "readOnly") as mount:
        return [(mount / n).read_bytes() if (mount / n).exists() else None for n in names]


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    make(pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), *map(int, sys.argv[3:]))
