#!/usr/bin/env python3
"""Boot kernel.img in QEMU raspi1ap with a kernel command line.

QEMU's raspi1ap machine starts at address 0 with `-bios` and has no
firmware to write the command line, so this loads a branch to 0x8000 at
address 0 and an ATAG list with the command line at 0x100 (where the
kernel looks when r2 is 0, as on the real board).

The command line always includes `vts.watchdog=off`: QEMU (11.1) resets the
machine as soon as the watchdog is armed instead of after its timeout.

Interactive (serial on the terminal, quit with Ctrl-A X):

    scripts/qemu_boot.py [--cmdline "vts.mode=..."] [--image path/to/kernel.img] [QEMU options]

Every argument other than --cmdline and --image goes to QEMU unchanged,
for example `-d int,guest_errors`.

Also imported by qemu-faults.py. Python 3, standard library only.
"""

import argparse
import pathlib
import selectors
import socket
import struct
import subprocess
import sys
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
DEFAULT_IMAGE = ROOT / "target" / "kernel.img"
ALWAYS = "vts.watchdog=off"


def atags(cmdline: str) -> bytes:
    """ATAG_CORE, ATAG_CMDLINE, ATAG_NONE."""
    cmd = cmdline.encode() + b"\0"
    cmd += b"\0" * (-len(cmd) % 4)
    data = struct.pack("<5I", 5, 0x54410001, 0, 0, 0)
    data += struct.pack("<2I", 2 + len(cmd) // 4, 0x54410009) + cmd
    return data + struct.pack("<2I", 0, 0)


def qemu_args(image: pathlib.Path, tags: pathlib.Path) -> list[str]:
    return [
        "qemu-system-arm", "-M", "raspi1ap", "-bios", str(image),
        # b 0x8000
        "-device", "loader,data=0xea001ffe,data-len=4,addr=0x0",
        "-device", f"loader,file={tags},addr=0x100,force-raw=on",
    ]


def boot(image: pathlib.Path, cmdline: str, until: str, timeout_s: float = 15,
         options: tuple[str, ...] = (), then: tuple[tuple[str, str], ...] = ()) -> str:
    """Run QEMU headless until `until` appears on the console or the time
    is up; return the console text.

    `options` go to QEMU as they are. `then` is a script of (text, command)
    pairs: once the text appears on the console after the point where the
    last pair matched, the command goes to QEMU's monitor (for example
    `sendkey a`)."""
    with tempfile.TemporaryDirectory() as tmp:
        tags = pathlib.Path(tmp) / "atags.bin"
        tags.write_bytes(atags(f"{cmdline} {ALWAYS}"))
        # The monitor connects to us, so there is no socket to wait for.
        server = socket.create_server(("127.0.0.1", 0))
        server.settimeout(timeout_s)
        port = server.getsockname()[1]
        proc = subprocess.Popen(
            [*qemu_args(image, tags), *options,
             "-display", "none", "-serial", "stdio", "-monitor", f"tcp:127.0.0.1:{port}"],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
        )
        out = b""
        seen = 0
        script = list(then)
        monitor = None
        deadline = time.monotonic() + timeout_s
        try:
            monitor, _ = server.accept()
            sel = selectors.DefaultSelector()
            sel.register(proc.stdout, selectors.EVENT_READ)
            while time.monotonic() < deadline and until.encode() not in out:
                if sel.select(timeout=0.2):
                    chunk = proc.stdout.read1(4096)
                    if not chunk:
                        break
                    out += chunk
                while script and (at := out.find(script[0][0].encode(), seen)) >= 0:
                    seen = at + len(script[0][0])
                    monitor.sendall(script.pop(0)[1].encode() + b"\n")
        finally:
            proc.kill()
            proc.wait()
            server.close()
            if monitor:
                monitor.close()
        return out.decode(errors="replace").replace("\r\n", "\n")


def main() -> int:
    # No positional arguments and no -h of our own: anything not ours,
    # options and their values alike, is passed to QEMU in order.
    parser = argparse.ArgumentParser(add_help=False, allow_abbrev=False)
    parser.add_argument("--cmdline", default="")
    parser.add_argument("--image", default=str(DEFAULT_IMAGE))
    args, extra = parser.parse_known_args()
    with tempfile.TemporaryDirectory() as tmp:
        tags = pathlib.Path(tmp) / "atags.bin"
        tags.write_bytes(atags(f"{args.cmdline} {ALWAYS}"))
        return subprocess.call(qemu_args(pathlib.Path(args.image), tags) + ["-nographic"] + extra)


if __name__ == "__main__":
    sys.exit(main())
