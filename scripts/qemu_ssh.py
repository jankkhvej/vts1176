"""An SSH server for tests of the kernel: OpenSSH's sshd, started by hand for each
connection, with keys made for the run and removed after it.

It listens on the loopback interface, or on the address it is given, and lets
in one key, whose seed goes to the kernel on its command line. Whoever logs in
gets a small script, not a shell.

Imported by qemu-faults.py and board-ssh.py. Python 3, standard library only.
"""

import base64
import getpass
import hashlib
import pathlib
import secrets
import socket
import struct
import subprocess
import tempfile
import threading

# Ed25519 as in RFC 8032, 5.1: only what makes a public key of a seed. Slow and
# not in constant time, which does not matter for a key that lives a minute.
P = 2**255 - 19
D = -121665 * pow(121666, P - 2, P) % P


def add(a: tuple[int, int], b: tuple[int, int]) -> tuple[int, int]:
    (x1, y1), (x2, y2) = a, b
    k = D * x1 * x2 * y1 * y2 % P
    return ((x1 * y2 + x2 * y1) * pow(1 + k, P - 2, P) % P,
            (y1 * y2 + x1 * x2) * pow(1 - k, P - 2, P) % P)


def public_key(seed: bytes) -> bytes:
    number = int.from_bytes(hashlib.sha512(seed).digest()[:32], "little")
    number = number & ~7 & (2**254 - 1) | 2**254
    # The base point: y = 4/5, x even.
    y = 4 * pow(5, P - 2, P) % P
    square = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(square, (P + 3) // 8, P)
    if x * x % P != square:
        x = x * pow(2, (P - 1) // 4, P) % P
    if x % 2:
        x = P - x
    point, power = (0, 1), (x, y)
    while number:
        if number & 1:
            point = add(point, power)
        power = add(power, power)
        number >>= 1
    return (point[1] | (point[0] & 1) << 255).to_bytes(32, "little")


def string(data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + data


SCRIPT = """#!/bin/sh
printf '%s %s ' "$LANG" "$TERM" > "{out}.new"
stty size | tr '\\n' ' ' >> "{out}.new"
i=0
while [ $i -lt 1500 ]; do
    echo "$i: more than the 64 KB that may be sent before they are read ........"
    i=$((i + 1))
done
read line
printf '%s' "$line" >> "{out}.new"
mv "{out}.new" "{out}"
exit 7
"""


class Sshd:
    def __init__(self, script: str = SCRIPT, seed: bytes | None = None,
                 address: tuple[str, int] = ("127.0.0.1", 0), config: str = "") -> None:
        """`script` is a shell script; `{out}` in it is the file for `result`."""
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = pathlib.Path(self.tmp.name)
        self.user = getpass.getuser()
        self.seed = seed or secrets.token_bytes(32)
        host_key = self.dir / "host_key"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", host_key],
                       check=True)
        shown = subprocess.run(["ssh-keygen", "-lf", host_key], check=True, capture_output=True, text=True)
        self.fingerprint = shown.stdout.split()[1]
        blob = string(b"ssh-ed25519") + string(public_key(self.seed))
        (self.dir / "keys").write_text(f"ssh-ed25519 {base64.b64encode(blob).decode()} test\n")
        command = self.dir / "session.sh"
        command.write_text(script.format(out=self.dir / "out"))
        command.chmod(0o700)
        (self.dir / "config").write_text(f"""
HostKey "{host_key}"
AuthorizedKeysFile "{self.dir / 'keys'}"
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
PidFile none
AcceptEnv LANG
AllowTcpForwarding no
ForceCommand "{command}"
{config}
""")
        self.listener = socket.create_server(address)
        self.listener.settimeout(0.1)
        self.port = self.listener.getsockname()[1]
        self.children: list[subprocess.Popen] = []
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self.run)

    def __enter__(self) -> "Sshd":
        self.thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self.stop.set()
        self.thread.join()
        self.listener.close()
        for child in self.children:
            child.kill()
            child.wait()
        self.tmp.cleanup()

    def run(self) -> None:
        while not self.stop.is_set():
            try:
                connection, _ = self.listener.accept()
            except OSError:
                continue
            connection.setblocking(True)
            self.connected(connection)

    def connected(self, connection: socket.socket) -> None:
        with connection:
            self.children.append(subprocess.Popen(
                ["/usr/sbin/sshd", "-i", "-f", self.dir / "config", "-E", self.dir / "log"],
                stdin=connection, stdout=connection, stderr=subprocess.DEVNULL,
            ))

    def result(self) -> str | None:
        """What the session wrote down, once it has read its line."""
        out = self.dir / "out"
        return out.read_text() if out.exists() else None
