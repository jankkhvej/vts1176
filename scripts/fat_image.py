#!/usr/bin/env python3
"""Make the image of an SD card with macOS's own tools: a partition table and a
FAT32 volume with the contents of a directory.

    scripts/fat_image.py card.img DIRECTORY [MEGABYTES]

The image is attached as a disk while it is made (no root needed), so this checks our FAT32 (crates/vts-fat) against
another implementation. Used by its test `macos` and by qemu-faults.py. macOS and
Python 3, standard library only.
"""

import pathlib
import plistlib
import shutil
import subprocess
import sys
import time


def run(*args: str) -> bytes:
    done = subprocess.run(args, capture_output=True, check=False)
    if done.returncode:
        raise RuntimeError(f"{' '.join(args)}: {done.stderr.decode()}{done.stdout.decode()}")
    return done.stdout


def make(image: pathlib.Path, files: pathlib.Path, megabytes: int = 512) -> None:
    with image.open("wb") as f:
        f.truncate(megabytes << 20)
    attached = plistlib.loads(run(
        "hdiutil", "attach", "-nomount", "-plist", "-imagekey", "diskimage-class=CRawDiskImage",
        str(image),
    ))
    disk = attached["system-entities"][0]["dev-entry"]
    try:
        # Only ever a disk that is our file.
        info = plistlib.loads(run("diskutil", "info", "-plist", disk))
        if info["VirtualOrPhysical"] != "Virtual" or info["Size"] != megabytes << 20:
            raise RuntimeError(f"{disk} is not the image")
        run("diskutil", "partitionDisk", disk, "MBR", "MS-DOS FAT32", "VTSTEST", "R")
        # partitionDisk mounts it for the Finder; mount it again out of sight.
        volume = f"{disk}s1"
        run("diskutil", "unmount", volume)
        run("diskutil", "mount", "nobrowse", volume)
        try:
            mount = plistlib.loads(run("diskutil", "info", "-plist", volume))["MountPoint"]
            if not mount:
                raise RuntimeError(f"{volume} is not mounted")
            shutil.copytree(files, mount, dirs_exist_ok=True, copy_function=shutil.copyfile)
        finally:
            run("diskutil", "unmount", volume)
    finally:
        for attempt in range(5):
            try:
                run("hdiutil", "detach", disk)
                break
            except RuntimeError:
                if attempt == 4:
                    raise
                time.sleep(1)


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    make(pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), *map(int, sys.argv[3:]))
