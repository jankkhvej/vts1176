#!/usr/bin/env python3
"""Fail if a function of the kernel takes more stack at once than the guard
below the main stack is large.

A function moves the stack pointer by its whole frame, and nothing touches the
memory in between: this target has no stack probes. A larger frame could step
over the guard (link.ld) onto the next stack without a fault.

    check-frames.py KERNEL.elf LLVM-OBJDUMP
"""

import re
import subprocess
import sys

FUNCTION = re.compile(r"^([0-9a-f]+) <(.+)>:$")
SUB = re.compile(r"\tsub\w*\tsp, sp, #(0x[0-9a-f]+|\d+)")
PUSH = re.compile(r"\t(v?)push\w*\t\{([^}]*)\}")
# Back to a place that r11 knows is the end of a frame. Anything else that sets
# the stack pointer has a size that cannot be read here.
OTHER = re.compile(r"\t(?:sub|mov|bic|and)\w*\tsp, (?!sp, #|r11)")


def main() -> int:
    elf, objdump = sys.argv[1:]
    symbols = subprocess.run([objdump, "-t", elf], capture_output=True, text=True, check=True).stdout
    where = {name: int(at, 16) for at, name in re.findall(r"^([0-9a-f]+) .* (__svc_\w+)$", symbols, re.M)}
    guard = where["__svc_stack_bottom"] - where["__svc_guard"]

    code = subprocess.run([objdump, "-d", "--no-show-raw-insn", elf], capture_output=True, text=True, check=True)
    frames: dict[str, int] = {}
    name = ""
    unknown = []
    for line in code.stdout.splitlines():
        if m := FUNCTION.match(line):
            name = m[2]
            frames[name] = 0
        elif m := SUB.search(line):
            frames[name] += int(m[1], 0)
        elif m := PUSH.search(line):
            frames[name] += len(m[2].split(",")) * (8 if m[1] else 4)
        elif OTHER.search(line):
            unknown.append(name)
    largest = max(frames, key=lambda f: frames[f])
    print(f"stack: the largest frame is {frames[largest]} bytes, the guard {guard}")
    if len(frames) < 100 or frames[largest] < 1024:
        print("stack: the disassembly was not understood", file=sys.stderr)
        return 1
    bad = [f"{frames[f]} bytes: {f}" for f in frames if frames[f] >= guard]
    bad += [f"unknown size: {f}" for f in unknown]
    for line in bad:
        print(f"stack: {line}", file=sys.stderr)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
