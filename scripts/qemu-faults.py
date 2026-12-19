#!/usr/bin/env python3
"""Boot kernel.img in QEMU once per deliberate fault and check the report.

Each run passes `vts.fault=NAME` on the kernel command line (see
crates/vts-kernel/src/faulttest.rs) and expects the fault report on the
serial console to name the right exception, access and fault status. A
first run without a fault checks that the boot gets past the MMU and that
a timed sleep wakes up through the timer interrupt.

QEMU's raspi1ap machine starts at address 0 with `-bios` and has no
firmware to write the command line, so this script loads a branch to
0x8000 at address 0 and an ATAG list with the command line at 0x100 (where
the kernel looks when r2 is 0, as on the real board).

    scripts/build-kernel.sh && scripts/qemu-faults.py [path/to/kernel.img]

Needs qemu-system-arm and Python 3 (standard library only).
"""

import pathlib
import re
import struct
import subprocess
import sys
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
TIMEOUT_S = 15

# Test name -> patterns the report must contain, in order.
TESTS = {
    "text-write": [r"\*\*\* data abort", r"write to 0x", r"permission fault"],
    "rodata-write": [r"\*\*\* data abort", r"write to 0x", r"permission fault"],
    "null-write": [r"\*\*\* data abort", r"write to 0x00000000: permission fault \(page\)"],
    "exec-data": [r"\*\*\* prefetch abort", r"instruction fetch from 0x", r"permission fault \(page\)"],
    "stack-overflow": [r"\*\*\* data abort", r"translation fault \(page\)"],
    "unmapped-read": [r"\*\*\* data abort", r"read of 0x30000000: translation fault \(section\)"],
    "undefined": [r"\*\*\* undefined instruction", r"instruction 0xe7f000f0"],
    "svc": [r"\*\*\* supervisor call"],
}


def atags(cmdline: str) -> bytes:
    """ATAG_CORE, ATAG_CMDLINE, ATAG_NONE."""
    cmd = cmdline.encode() + b"\0"
    cmd += b"\0" * (-len(cmd) % 4)
    data = struct.pack("<5I", 5, 0x54410001, 0, 0, 0)
    data += struct.pack("<2I", 2 + len(cmd) // 4, 0x54410009) + cmd
    return data + struct.pack("<2I", 0, 0)


def boot(image: pathlib.Path, cmdline: str, until: str) -> str:
    """Run QEMU until `until` appears on the console or the time is up."""
    with tempfile.TemporaryDirectory() as tmp:
        tags = pathlib.Path(tmp) / "atags.bin"
        tags.write_bytes(atags(cmdline))
        proc = subprocess.Popen(
            [
                "qemu-system-arm", "-M", "raspi1ap", "-bios", str(image),
                # b 0x8000
                "-device", "loader,data=0xea001ffe,data-len=4,addr=0x0",
                "-device", f"loader,file={tags},addr=0x100,force-raw=on",
                "-display", "none", "-serial", "stdio", "-monitor", "none",
            ],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
        )
        out = b""
        deadline = time.monotonic() + TIMEOUT_S
        try:
            import selectors
            sel = selectors.DefaultSelector()
            sel.register(proc.stdout, selectors.EVENT_READ)
            while time.monotonic() < deadline and until.encode() not in out:
                if sel.select(timeout=0.2):
                    chunk = proc.stdout.read1(4096)
                    if not chunk:
                        break
                    out += chunk
        finally:
            proc.kill()
            proc.wait()
        return out.decode(errors="replace").replace("\r\n", "\n")


def check(text: str, patterns: list[str]) -> str | None:
    """The first pattern missing (searched in order), or None."""
    pos = 0
    for p in patterns:
        m = re.compile(p).search(text, pos)
        if not m:
            return p
        pos = m.end()
    return None


def expected_address(text: str) -> int | None:
    """The target address a test announced ("... at 0x0000b360")."""
    m = re.search(r"expect [^\n]* at (0x[0-9a-f]+)", text)
    return int(m.group(1), 16) if m else None


def reported_address(text: str) -> int | None:
    """The data abort address in the report ("write to 0x...")."""
    m = re.search(r"(?:read of|write to) (0x[0-9a-f]+):", text)
    return int(m.group(1), 16) if m else None


def guard_range(text: str) -> tuple[int, int] | None:
    m = re.search(r"guard page (0x[0-9a-f]+)\.\.(0x[0-9a-f]+)", text)
    return (int(m.group(1), 16), int(m.group(2), 16)) if m else None


def main() -> int:
    image = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "target" / "kernel.img"
    failed = 0

    text = boot(image, "vts.mode=hello", "step 1:")
    # A 10 ms sleep through the timer interrupt: 10-19 ms, at least one
    # wake-up interrupt.
    sleep = r"timer: 10 ms sleep took 1\d{4} us, [1-9]\d* wake-up interrupt"
    ok = check(text, [r"mmu: on", sleep, r"step 1:"]) is None
    print(f"{'ok  ' if ok else 'FAIL'} boot without fault")
    if not ok:
        failed += 1
        print(text)

    for name, patterns in TESTS.items():
        text = boot(image, f"vts.fault={name} vts.mode=hello", "stopped.")
        missing = check(text, patterns + [r"stopped\."])
        if missing is None and name == "stack-overflow":
            guard = guard_range(text)
            addr = reported_address(text)
            if not guard or addr is None or not guard[0] <= addr < guard[1]:
                missing = f"fault address {addr} inside guard page {guard}"
        if missing is None and name in ("text-write", "rodata-write"):
            want, got = expected_address(text), reported_address(text)
            if want is None or want != got:
                missing = f"fault at the announced address {want}, got {got}"
        if "NO FAULT" in text:
            missing = "a fault (the access succeeded)"
        print(f"{'ok  ' if missing is None else 'FAIL'} {name}")
        if missing is not None:
            failed += 1
            print(f"  missing: {missing}")
            print("  " + text.replace("\n", "\n  "))
    print(f"{len(TESTS) + 1 - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
