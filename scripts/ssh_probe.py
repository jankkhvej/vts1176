#!/usr/bin/env python3
"""Runs on the host inside an SSH session from the terminal and examines it.

The terminal answers questions about its cursor (`CSI 6 n`), so most of this
needs nobody at the keyboard: a question behind some output is answered only when
all of it has been drawn into the grid. At the end someone can type two lines.

    ssh_probe.py OUT.json [--idle SECONDS] [--typing SECONDS]

Started by board-ssh.py. Python 3, standard library only.
"""

import argparse
import json
import os
import pathlib
import re
import select
import statistics
import sys
import termios
import time
import tty

LINES = ("Zażółć gęślą jaźń 123", "Щастя, їжак, ґанок")


class Silent(Exception):
    pass


class Terminal:
    def __init__(self) -> None:
        self.waiting = b""

    def write(self, data: bytes) -> None:
        while data:
            data = data[os.write(1, data):]

    def answer(self, pattern: bytes, seconds: float = 60) -> re.Match:
        end = time.monotonic() + seconds
        while not (m := re.search(pattern, self.waiting)):
            left = end - time.monotonic()
            if left <= 0 or not select.select([0], [], [], left)[0]:
                raise Silent(f"no answer; got {self.waiting[-60:]!r}")
            data = os.read(0, 4096)
            if not data:
                raise Silent("the session was closed")
            self.waiting += data
        self.waiting = self.waiting[m.end():]
        return m

    def cursor(self) -> tuple[int, int]:
        self.write(b"\x1b[6n")
        m = self.answer(rb"\x1b\[(\d+);(\d+)R")
        return int(m[1]), int(m[2])


def ms(seconds: float) -> float:
    return round(seconds * 1000, 1)


class Probe:
    def __init__(self, out: pathlib.Path) -> None:
        self.t = Terminal()
        self.out = out
        self.results: dict = {}
        self.failed: list[str] = []

    def save(self, done: bool = False) -> None:
        """After each step, so that a lost connection leaves what there was."""
        new = self.out.with_suffix(".new")
        data = {"done": done, "failed": self.failed, **self.results}
        new.write_text(json.dumps(data, indent=1, ensure_ascii=False))
        new.rename(self.out)

    def expect(self, what: str, got: object, want: object) -> None:
        self.results[what] = got
        if got != want:
            self.failed.append(f"{what}: {got!r} instead of {want!r}")

    def run(self, idle: float, typing: float) -> None:
        t, size = self.t, os.get_terminal_size(1)
        self.results["size"] = [size.columns, size.lines]
        self.expect("TERM", os.environ.get("TERM"), "xterm-256color")
        self.results["LANG"] = os.environ.get("LANG")
        steps = [
            ("cursor", self.positions), ("latency", self.latency), ("output", self.output),
            ("colours", self.colours), ("idle", lambda: self.idle(idle)),
            ("typing", lambda: self.typing(typing)),
        ]
        for name, step in steps:
            try:
                step()
            except Silent as e:
                self.failed.append(f"{name}: {e}")
            self.save()
        t.write(b"\x1b[0m\x1b[2J\x1b[H")
        for key, value in self.results.items():
            t.write(f"{key}: {value}\r\n".encode())
        text = "\r\n".join(self.failed) or "all checks passed"
        t.write(f"\r\n{text}\r\n".encode())
        t.cursor()
        self.save(done=True)

    def positions(self) -> None:
        t, size = self.t, os.get_terminal_size(1)
        t.write(b"\x1b[2J\x1b[999;999H")
        self.expect("last cell", list(t.cursor()), [size.lines, size.columns])
        t.write(b"\x1b[10;20H")
        self.expect("cursor moved", list(t.cursor()), [10, 20])
        t.write("\r\x1b[1mąЖλ─".encode())
        self.expect("cursor after UTF-8", list(t.cursor()), [10, 5])
        t.write(b"\x1b[0m\x1b[c")
        self.results["device attributes"] = t.answer(rb"\x1b\[\?([\d;]+)c")[1].decode()

    def latency(self) -> None:
        """There and back, through SSH, the terminal's parser and SSH again."""
        times = []
        self.t.write(b"\x1b[H")
        for _ in range(100):
            start = time.monotonic()
            self.t.cursor()
            times.append(time.monotonic() - start)
            time.sleep(0.013)
        self.results["answer ms median, max"] = [ms(statistics.median(times)), ms(max(times))]

    def timed(self, what: str, pieces: list[bytes]) -> None:
        start = time.monotonic()
        for piece in pieces:
            self.t.write(piece)
        self.t.cursor()
        kb = sum(map(len, pieces)) / 1024
        self.results[f"{what} KB/s"] = round(kb / (time.monotonic() - start))

    def output(self) -> None:
        line = "".join(chr(33 + i % 94) for i in range(78)) + "\r\n"
        # More than the server's limit for one key, so keys change under load.
        self.timed("large writes", [(line * 50).encode()] * 768)
        self.timed("small writes", [line[-72:].encode()] * 3000)

    def colours(self) -> None:
        size = os.get_terminal_size(1)
        pages = []
        for n in range(30):
            rows = (
                f"\x1b[{y + 1};1H" + "".join(
                    f"\x1b[48;5;{(x // 4 + y + n) % 256}m{chr(65 + (x + n) % 26)}   "
                    for x in range(0, size.columns - 3, 4)
                ) for y in range(size.lines)
            )
            pages.append("".join(rows).encode())
        start = time.monotonic()
        for page in pages:
            self.t.write(page)
            self.t.cursor()
        self.results["full pages/s"] = round(len(pages) / (time.monotonic() - start), 1)
        self.t.write(b"\x1b[0m")

    def idle(self, seconds: float) -> None:
        self.t.write(f"\x1b[2J\x1b[HNothing happens for {seconds:.0f} s ...\r\n".encode())
        time.sleep(seconds)
        start = time.monotonic()
        self.t.cursor()
        self.results["answer after a pause ms"] = ms(time.monotonic() - start)

    def typing(self, seconds: float) -> None:
        if not seconds:
            return
        for want in LINES:
            self.t.write(f"\r\nType this and press Enter ({seconds:.0f} s):\r\n{want}\r\n".encode())
            typed, end = b"", time.monotonic() + seconds
            while not typed.endswith(b"\r"):
                left = end - time.monotonic()
                if left <= 0 or not select.select([0], [], [], left)[0]:
                    break
                data = os.read(0, 256)
                if not data:
                    raise Silent("the session was closed")
                for b in data:
                    if b == 0x7F:
                        typed = typed.decode(errors="ignore")[:-1].encode()
                    else:
                        typed += bytes([b])
                self.t.write(b"\r\x1b[K" + typed.rstrip(b"\r"))
            text = typed.rstrip(b"\r").decode(errors="replace")
            if text:
                self.expect(f"typed {want!r}", text, want)
            else:
                self.results[f"typed {want!r}"] = "nothing"


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("out", type=pathlib.Path)
    parser.add_argument("--idle", type=float, default=25)
    parser.add_argument("--typing", type=float, default=90)
    args = parser.parse_args()
    before = termios.tcgetattr(0)
    tty.setraw(0)
    try:
        Probe(args.out).run(args.idle, args.typing)
    finally:
        termios.tcsetattr(0, termios.TCSANOW, before)


if __name__ == "__main__":
    sys.exit(main())
