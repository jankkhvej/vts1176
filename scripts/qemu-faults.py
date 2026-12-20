#!/usr/bin/env python3
"""Boot kernel.img in QEMU once per deliberate fault and check the report.

Each run passes `vts.fault=NAME` on the kernel command line (see
crates/vts-kernel/src/faulttest.rs) and expects the fault report on the
serial console to name the right exception, access and fault status. A
first run without a fault checks that the boot gets past the MMU and that
a timed sleep wakes up through the timer interrupt, that the terminal
engine check (engine.rs) fills the scrollback, trims it and frees it all,
and that the main loop (mainloop.rs) runs and logs its timings. More
runs check that `vts.run=display-test` still starts the display test, that
`vts.run=fb-bench` (fbbench.rs) runs to the end, and that `vts.run=all`
goes from the bench through one pass of the pan test (pan.rs) to the main
loop.

The hang test arms the watchdog and stops; QEMU resets at once (it does
not model the timeout), and the next boot must say that the last run was
restarted while running a fault test (the reset note survived the reset),
hold the boot log on the screen, skip the test (one per power-on) and go
on to the main loop.

    scripts/build-kernel.sh && scripts/qemu-faults.py [path/to/kernel.img]

Needs qemu-system-arm and Python 3 (standard library only); booting is in
qemu_boot.py.
"""

import pathlib
import re
import sys

from qemu_boot import DEFAULT_IMAGE, boot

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
    "out-of-memory": [
        r"\*\*\* panic", r"memory allocation of 1048576 bytes \(aligned to 1 byte\) failed",
        r"heap: \d+ of \d+ bytes in use, peak \d+, [1-9]\d* refused",
    ],
}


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
    image = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_IMAGE
    failed = 0

    main_loop = r"main loop: render avg \d+ max \d+ us \(\d+ runs, 0 overruns\)"
    text = boot(image, "vts.mode=hello", "timer overflows", timeout_s=30)
    # A 10 ms sleep through the timer interrupt: 10-19 ms, at least one
    # wake-up interrupt.
    sleep = r"timer: 10 ms sleep took 1\d{4} us, [1-9]\d* wake-up interrupt"
    ok = check(text, [
        r"mmu: on", r"heap: \d+ MB at 0x1001000\.\.0x[0-9a-f]+, self-test ok",
        r"Last reset: power-on", sleep, r"watchdog: off",
        # The terminal engine check: scrollback full, nothing dropped
        # below the heap limit, a trim halves it, and all memory comes back.
        r"engine: 128x48, .*, 1000 lines of scrollback",
        r"engine: parsed \d+ KB", r"heap limit \d+ MB, 0 lines dropped",
        r"engine: trim dropped 500 lines, \d+ -> \d+ KB in use; all freed",
        r"main loop: \d+x\d+ framebuffer, rotation 270, \d+x\d+ cells", main_loop,
    ]) is None
    print(f"{'ok  ' if ok else 'FAIL'} boot without fault (engine check, main loop)")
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
    text = boot(image, "vts.run=display-test vts.mode=hello", "step 1:")
    ok = check(text, [r"Last reset: power-on", r"step 1:"]) is None
    print(f"{'ok  ' if ok else 'FAIL'} display test (vts.run=display-test)")
    if not ok:
        failed += 1
        print("  " + text.replace("\n", "\n  "))

    # The memory and drawing bench runs to the end (QEMU's times say
    # nothing about the board; only that every part runs).
    text = boot(image, "vts.run=fb-bench vts.mode=hello", "fb-bench: done", timeout_s=60)
    ok = check(text, [
        r"cpu: control 0x[0-9a-f]+, aux control 0x[0-9a-f]+, cache type 0x[0-9a-f]+",
        r"fb-bench: framebuffer \d+x\d+",
        r"framebuffer: u16 stores [\d.]+ .* 64 B spans bursts [\d.]+ MB/s",
        r"cached RAM, lines not in cache: u16 stores",
        r"cached RAM, 8 KB in cache: u16 stores",
        r"redraw \d+x\d+ cells, avg/max us: read cells only \d+; draw to nothing \d+/\d+",
        r"fb-bench: done",
    ]) is None
    print(f"{'ok  ' if ok else 'FAIL'} fb bench (vts.run=fb-bench)")
    if not ok:
        failed += 1
        print("  " + text.replace("\n", "\n  "))

    # One boot for a whole board test: the bench, one pass of the pan test
    # (three speeds of 15 s), then the main loop.
    text = boot(image, "vts.run=all vts.hold=1 vts.mode=hello", "timer overflows", timeout_s=120)
    ok = check(text, [
        r"fb-bench: done", r"pan: test virtual size", r"pan: 64 px/frame for 15 s",
        r"main loop: \d+x\d+ framebuffer, rotation 270, .*copy bursts", main_loop,
    ]) is None
    print(f"{'ok  ' if ok else 'FAIL'} whole board test (vts.run=all)")
    if not ok:
        failed += 1
        print("  " + text.replace("\n", "\n  "))

    # The hang test: QEMU resets as soon as the watchdog is armed. After
    # the reset the boot log is held for 8 s, the test is skipped and the
    # main loop runs.
    text = boot(image, "vts.fault=hang vts.mode=hello", "timer overflows", timeout_s=40)
    first = text.find("expect the watchdog")
    ok = first >= 0 and check(text[first:], [
        r"VTS1176", r"Last reset: restarted while running a fault test",
        r"holding this screen for 8 s",
        r"fault test hang: skipped, one already ran since power-on", main_loop,
    ]) is None
    print(f"{'ok  ' if ok else 'FAIL'} hang (watchdog reset, reset note)")
    if not ok:
        failed += 1
        print("  " + text.replace("\n", "\n  "))

    print(f"{len(TESTS) + 5 - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
