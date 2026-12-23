#!/usr/bin/env python3
"""An SSH host for a test of the real board, on the computer at the other end
of its cable.

    scripts/board-ssh.py --address 192.168.2.1 --seed FILE --out RESULT.json

FILE holds 64 hexadecimal digits, the same as `vts.testkey=` in the board's
`cmdline.txt`. Make them for the test and throw them away after it.

The first session runs ssh_probe.py, which examines the terminal. Once that is
done, connections go on to this computer's own SSH server, if it runs: that
is for logging in with a password, and shows the other host key. The terminal
must refuse that until it is switched off and on again.

Listens only on the address given, and ends after --minutes. Python 3,
standard library only.
"""

import argparse
import json
import pathlib
import shlex
import socket
import sys
import threading
import time

from qemu_ssh import Sshd

PROBE = pathlib.Path(__file__).resolve().parent / "ssh_probe.py"


def say(text: str) -> None:
    print(time.strftime("%H:%M:%S"), text, flush=True)


def copy(source: socket.socket, sink: socket.socket) -> None:
    try:
        while data := source.recv(65536):
            sink.sendall(data)
    except OSError:
        pass
    for s in (source, sink):
        try:
            s.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


class Host(Sshd):
    out: pathlib.Path

    def probed(self) -> bool:
        try:
            return json.loads(self.out.read_text())["done"]
        except (OSError, ValueError):
            return False

    def connected(self, connection: socket.socket) -> None:
        if not self.probed():
            say(f"connection from {connection.getpeername()[0]}: probe")
            super().connected(connection)
            return
        say(f"connection from {connection.getpeername()[0]}: this computer's sshd")
        try:
            sshd = socket.create_connection(("127.0.0.1", 22), timeout=5)
        except OSError as e:
            say(f"no SSH server here: {e}")
            connection.close()
            return
        sshd.settimeout(None)
        for pair in ((connection, sshd), (sshd, connection)):
            threading.Thread(target=copy, args=pair, daemon=True).start()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--address", required=True)
    parser.add_argument("--port", type=int, default=2276)
    parser.add_argument("--seed", type=pathlib.Path, required=True)
    parser.add_argument("--out", type=pathlib.Path, required=True)
    parser.add_argument("--minutes", type=float, default=60)
    parser.add_argument("--probe", default="", help="options for ssh_probe.py")
    args = parser.parse_args()
    out = args.out.resolve()
    out.unlink(missing_ok=True)
    command = shlex.join([sys.executable, "-I", str(PROBE), str(out), *args.probe.split()])
    host = Host(
        script=f"#!/bin/sh\nexec {command}\n", seed=bytes.fromhex(args.seed.read_text()),
        address=(args.address, args.port), config="RekeyLimit 1M\nLogLevel DEBUG1",
    )
    host.out = out
    with host:
        say(f"listening on {args.address}:{host.port}, host key {host.fingerprint}")
        end, shown = time.monotonic() + args.minutes * 60, None
        while time.monotonic() < end:
            time.sleep(1)
            if out.exists() and (text := out.read_text()) != shown:
                shown = text
                say(text)
        log = host.dir / "log"
        out.with_suffix(".sshd.log").write_text(log.read_text() if log.exists() else "")
    return 0 if host.probed() else 1


if __name__ == "__main__":
    sys.exit(main())
