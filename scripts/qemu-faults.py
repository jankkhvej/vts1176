#!/usr/bin/env python3
"""Boot kernel.img in QEMU once per deliberate fault and check the report.

Each run passes `vts.fault=NAME` on the kernel command line (see
crates/vts-kernel/src/faulttest.rs) and expects the fault report on the
serial console to name the right exception, access and fault status. A
first run without a fault checks that the boot gets past the MMU and that
a timed sleep wakes up through the timer interrupt, that the terminal
engine check (engine.rs) fills the scrollback, trims it and frees it all,
and that the main loop (mainloop.rs) draws on two pages and logs its
timings; `vts.pages=1` must keep it to one. More
runs check that `vts.run=display-test` still starts the display test, that
`vts.run=fb-bench` (fbbench.rs) runs to the end, that
`vts.run=crypto-bench` (cryptobench.rs) finds the cryptography giving the
right results and leaving nothing on the stack, and that `vts.run=all`
goes from the bench through one pass of the pan test (pan.rs) to the main
loop. `vts.run=ram-test` (ramtest.rs) must find the RAM after its restarts as it left it, and
`vts.run=ram-watch` while the main loop runs. Two runs type on a USB keyboard (input.rs, usb.rs) through QEMU's
monitor, one of them behind a hub and with a keyboard unplugged and plugged
in again. One run has a USB network adapter (net.rs) next to a keyboard and
gets an address, a name and pings from a network of ours (qemu_lan.py), one looks at the
screen while the bell rings, and some log in to an sshd on this computer (ssh.rs, qemu_ssh.py). Four have an
SD card (sd.rs), one of them with a FAT32 volume made by macOS. Two more save files on
such a card from the main loop (files.rs) while keys are typed; one is stopped
while it does and the other loses its card. Two read their settings from one: a
good file, with which the terminal logs in to sshd, and one with mistakes. One keeps
the host key of an sshd there from one boot to the next, and one the seed file, which
must not be left in the memory. One has the card of a release (sd_image.py). The others
have none. QEMU
has no LAN9512, so that chip's driver is not part of this.

The hang test arms the watchdog and stops; QEMU resets at once (it does
not model the timeout), and the next boot must say that the last run was
restarted while running a fault test (the reset note survived the reset),
that a value which the test left in the heap's RAM and on the stack is gone,
hold the boot log on the screen, skip the test (one per power-on) and go
on to the main loop.

    scripts/build-kernel.sh && scripts/qemu-faults.py [path/to/kernel.img]

The tests run a few at a time and print as they finish.

Needs macOS (for fat_image.py), qemu-system-arm and Python 3 (standard library
only); booting is in
qemu_boot.py.
"""

import base64
import hashlib
import ipaddress
import pathlib
import random
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor, as_completed

from fat_image import make as make_card
from fat_image import read as read_card
from qemu_boot import DEFAULT_IMAGE, boot
from qemu_lan import NAME, PREFIX, Lan
from qemu_ssh import Sshd
import sd_image

# QEMUs at a time: few enough that none of them runs late.
PARALLEL = 4

# Test name -> patterns the report must contain, in order.
TESTS = {
    "text-write": [r"\*\*\* data abort", r"write to 0x", r"permission fault"],
    "rodata-write": [r"\*\*\* data abort", r"write to 0x", r"permission fault"],
    "null-write": [r"\*\*\* data abort", r"write to 0x00000000: permission fault \(page\)"],
    "exec-data": [r"\*\*\* prefetch abort", r"instruction fetch from 0x", r"permission fault \(page\)"],
    "stack-overflow": [r"\*\*\* data abort", r"translation fault \(page\)"],
    "stack-leap": [r"\*\*\* data abort", r"translation fault \(page\)"],
    "unmapped-read": [r"\*\*\* data abort", r"read of 0x30000000: translation fault \(section\)"],
    "undefined": [r"\*\*\* undefined instruction", r"instruction 0xe7f000f0"],
    "crypto-abort": [
        r"\*\*\* data abort", r"read of 0x30000000: translation fault \(section\)",
        r"r0-r12 not shown, they may hold secrets",
    ],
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
    m = re.search(r"the guard (0x[0-9a-f]+)\.\.(0x[0-9a-f]+)", text)
    return (int(m.group(1), 16), int(m.group(2), 16)) if m else None


def fault_test(image: pathlib.Path, name: str) -> tuple[str | None, str]:
    text = boot(image, f"vts.fault={name} vts.mode=hello", "stopped.", timeout_s=30)
    missing = check(text, TESTS[name] + [r"stopped\."])
    if missing is None and name in ("stack-overflow", "stack-leap"):
        guard = guard_range(text)
        addr = reported_address(text)
        if not guard or addr is None or not guard[0] <= addr < guard[1]:
            missing = f"fault address {addr} inside the guard {guard}"
    if missing is None and name in ("text-write", "rodata-write"):
        want, got = expected_address(text), reported_address(text)
        if want is None or want != got:
            missing = f"fault at the announced address {want}, got {got}"
    if "NO FAULT" in text:
        missing = "a fault (the access succeeded)"
    # Registers are shown except in the cryptography.
    if missing is None and name != "out-of-memory" and ("r12 0x" in text) == (name == "crypto-abort"):
        missing = "registers (none in crypto-abort)"
    return missing, text


# QEMU's clock goes on while this computer does something else, so a few overruns say
# nothing. The board tests check the budgets.
FEW = r"\d overruns"
MAIN_LOOP = rf"main loop: render avg \d+ max \d+ us \(\d+ runs, {FEW}\)"
# With this option the clock counts instructions instead (1,000 are 1 us), so there must be
# none. Not for tests with work on the SD card: the loop then asks the controller all the
# time instead of sleeping, which takes minutes. Nor for the hang test, which gets no reset.
COUNTED = ("-icount", "shift=0")
IN_TIME = MAIN_LOOP.replace(FEW, "0 overruns")


def normal_boot(image: pathlib.Path) -> tuple[str | None, str]:
    text = boot(image, "vts.run=demo vts.mode=hello", "timer overflows", timeout_s=30, options=COUNTED)
    # A 10 ms sleep through the timer interrupt: 10-19 ms, at least one
    # wake-up interrupt.
    sleep = r"timer: 10 ms sleep took 1\d{4} us, [1-9]\d* wake-up interrupt"
    return check(text, [
        r"VTS1176 \d+\.\d+\.\d+\n", r"mmu: on", r"memory: \d+ MB cleared in \d+ ms", r"heap: \d+ MB at 0x1000000\.\.0x[0-9a-f]+, self-test ok",
        r"Last reset: power-on", sleep, r"watchdog: off",
        # The terminal engine check: scrollback full, nothing dropped
        # below the heap limit, a trim halves it, and all memory comes back.
        r"engine: 128x48, .*, 1000 lines of scrollback",
        r"engine: parsed \d+ KB", r"heap limit \d+ MB, 0 lines dropped",
        r"engine: trim dropped 500 lines, \d+ -> \d+ KB in use; all freed", r"sd: no card",
        r"settings: no terminal.toml, using the defaults",
        r"main loop: \d+x\d+ framebuffer, rotation 0, \d+x\d+ cells",
        r"main loop: two pages in a \d+x\d+ buffer", IN_TIME,
    ]), text


def self_test(image: pathlib.Path) -> tuple[str | None, str]:
    """With nothing connected the self-test names what is missing, each cause once, and only
    then the menu opens."""
    text = boot(image, "vts.mode=hello", "setup: open by itself", timeout_s=30)
    missing = check(text, [
        r"memory: 7\d{3} samples fine", r"self-test: Card Keyboard Adapter\n", r"setup: open by itself",
    ])
    return missing, text


def one_page(image: pathlib.Path) -> tuple[str | None, str]:
    text = boot(image, "vts.pages=1 vts.run=demo vts.mode=hello", "timer overflows", timeout_s=30, options=COUNTED)
    return check(text, [r"main loop: one page, drawn in sight", IN_TIME]), text


def usb_keyboard(image: pathlib.Path) -> tuple[str | None, str]:
    """A keyboard behind a hub: typing (with Shift and autorepeat), Caps Lock
    and its light, pulled out, and plugged into another port, where the light
    comes on again. QEMU's hub is a full-speed one, so
    split transactions are not part of this."""
    text = boot(
        image, "vts.keylog=on vts.run=demo vts.mode=hello", "key: 0x06 up", timeout_s=30,
        options=("-device", "usb-hub,port=1", "-device", "usb-kbd,id=first,port=1.2"),
        then=(
            ("speed: keyboard", "sendkey shift-a"),
            ("key: 0xe1 up", "sendkey caps_lock"),
            ("lights 0x02", "device_del first"),
            ("is gone", "device_add usb-kbd,id=second,port=1.5"),
            ("lights 0x02", "sendkey c"),
        ),
    )
    return check(text, [
        r"usb: DWC2 0x4f54[0-9a-f]{4}, \d+ channels",
        r"usb: root port device 1, .* full speed: hub with \d ports",
        r"usb: hub 1 port 2 device 2, .*: keyboard",
        r"key: 0xe1 down, modifiers 0x02", r"key: 0x04 down, modifiers 0x02",
        r"key: 0x04 up", r"key: 0xe1 up, modifiers 0x00",
        r"usb: hub 1 port 2 device 2: lights 0x02\r?\n",
        r"usb: hub 1 port 2 device 2 is gone",
        r"usb: hub 1 port 5 device 2, .*: keyboard",
        r"usb: hub 1 port 5 device 2: lights 0x02\r?\n",
        r"key: 0x06 down, modifiers 0x00", r"key: 0x06 up",
    ]) or ("no USB failure" if " failed: " in text else None), text


def usb_keyboard_on_root(image: pathlib.Path) -> tuple[str | None, str]:
    """A high-speed keyboard without a hub, and a layout switch; the main
    loop keeps its times.
    They are counted in instructions (-icount): otherwise the first key
    press runs over its budget while QEMU translates the code for it."""
    text = boot(
        image, "vts.keylog=on vts.layouts=pl,ua vts.run=demo vts.mode=hello", "0 log drops", timeout_s=30,
        options=("-device", "usb-kbd,usb_version=2,port=1", *COUNTED),
        then=(("speed: keyboard", "sendkey a"), ("key: 0x04 up", "sendkey meta_l-spc")),
    )
    return check(text, [
        r"usb: root port device 1, .* high speed: keyboard", r"key: 0x04 down", r"key: 0x04 up",
        r"keyboard: layout ua",
        IN_TIME + r".*usb and keys .*\(0 overruns\), 1 keyboard\(s\)",
    ]), text


def visual_bell(image: pathlib.Path) -> tuple[str | None, str]:
    """Ctrl+G rings the bell when there is no host. Three in a row are one flash. After it the
    page on the screen is dark again, and the other one still has the bright picture. (QEMU's
    own pictures of the screen come too late to show the flash.)"""
    with tempfile.TemporaryDirectory() as tmp:
        dump = pathlib.Path(tmp, "pages")
        text = boot(
            image, "vts.keylog=on vts.run=demo vts.mode=hello", "nothing", timeout_s=30,
            options=("-device", "usb-kbd,usb_version=2,port=1"),
            then=(
                ("speed: keyboard", "sendkey ctrl-g 1\n" * 3),
                *[("key: 0x0a down", "")] * 3,
                (" flashes", f'pmemsave 0x1c100000 {640 * 2560 * 2} "{dump}"\nquit'),
            ),
        )
        missing = check(text, [
            r"got 640x2560 at 0x1c100000, window 640x480", r"key: 0x0a down", r"main loop: .* 1 flashes",
        ])
        if missing:
            return missing, text
        pixels = dump.read_bytes()
    # The pages lie one below the other.
    half = len(pixels) // 2
    pages = [pixels[:half], pixels[half:]]
    bright = [page.count(b"\xff") / len(page) for page in pages]
    if not (min(bright) < 0.1 and max(bright) > 0.3):
        return f"a dark and a bright page, got {bright}", text
    return None, text


def usb_network(image: pathlib.Path) -> tuple[str | None, str]:
    """A network adapter (CDC-ECM) behind a hub, with a keyboard next to it,
    on a network of our own (qemu_lan.py): addresses from DHCP and an IPv6
    router, names from DNS, answers to pings of all sizes, and typing meanwhile. The adapter
    is not pulled out here: QEMU 11.2 stops with an assertion when the kernel
    asks a device that is gone (the unit tests of vts-usb cover that)."""
    with Lan() as lan:
        text = boot(
            image, f"vts.dns={NAME} vts.keylog=on vts.run=demo vts.mode=hello", "key: 0x05 up", timeout_s=40,
            options=(
                *lan.options, "-device", "usb-hub,port=1",
                "-device", "usb-net,netdev=lan,port=1.1", "-device", "usb-kbd,port=1.2",
            ),
            then=(
                (f"{NAME} is at 192", ""),
                (f"{NAME} is at 2001", ""),
                # The keyboard is there too by the time of the counters.
                ("; address 192.0.2.15/24", "sendkey a"),
                ("key: 0x04 up", ""),
                ("; address 192.0.2.15/24", "sendkey b"),
            ),
        )
    missing = check(text, [
        r"usb: hub 1 port 1 device 2, .*: network adapter",
        r"key: 0x04 down", r"key: 0x04 up",
        r"network: link .* 0 bad; .* 0 usb errors; address 192\.0\.2\.15/24",
        r"key: 0x05 down", r"key: 0x05 up",
    ])
    # DHCP and IPv6 run side by side and next to USB, in no fixed order.
    missing = missing or check(text, [
        r"network: address 192\.0\.2\.15/24 from DHCP, router 192\.0\.2\.1\n",
        rf"network: {re.escape(NAME)} is at 192\.0\.2\.77\n",
    ])
    for prefix in (bytes.fromhex("fe80") + bytes(6), PREFIX):
        address = ipaddress.IPv6Address(lan.address6(prefix))
        missing = missing or check(text, [rf"network: address {address}/64\n"])
    missing = missing or check(text, [r"network: DNS 192\.0\.2\.1 2001:db8::1\n"])
    missing = missing or check(text, [rf"network: {re.escape(NAME)} is at 2001:db8::77\n"])
    missing = missing or check(text, [r"random: hardware checked at \d+ ms\n"])
    return missing or lan.problem(), text


def ssh_boot(image: pathlib.Path, sshd: Sshd, seed: bytes | None, until: str,
             then: tuple[tuple[str, str], ...], card: pathlib.Path | None = None,
             timeout_s: float = 40) -> str:
    """With a `card` the host is in the settings there, and without a `seed` the key as well."""
    key = f"vts.testkey={seed.hex()} " if seed else ""
    host = "" if card else f"vts.ssh={sshd.user}@10.0.2.2:{sshd.port} vts.lang=pl_PL "
    return boot(
        image, f"{host}{key}vts.keylog=on", until, timeout_s=timeout_s,
        # QEMU's own network: 10.0.2.2 is this computer.
        options=(
            "-netdev", "user,id=lan", "-device", "usb-hub,port=1",
            "-device", "usb-net,netdev=lan,port=1.1", "-device", "usb-kbd,port=1.2",
            *(("-drive", f"if=sd,format=raw,file={card}") if card else ()),
        ),
        then=then,
    )


def ssh_session(image: pathlib.Path, card: pathlib.Path | None = None, sshd: Sshd | None = None,
                shown: str = "rotation 0", lang: str = "pl_PL") -> tuple[str | None, str]:
    """Log in to OpenSSH's sshd with a key made for this run. Its shell is a
    script that writes down the terminal's size, `LANG` and `TERM`, sends more than a
    window of text, waits for a typed line and ends with status 7."""
    with sshd or Sshd() as sshd:
        text = ssh_boot(
            image, sshd, sshd.seed, "ssh: session closed\r\n", card=card,
            # The question about the host key comes before or after the
            # keyboard is found; both are there by the first report.
            then=(
                ("ssh: host key ", ""), ("timer overflows", "sendkey y"),
                ("ssh: session open", ""),
                # By the time of the next report all the output is there.
                ("timer overflows", "sendkey o\nsendkey k\nsendkey ret"),
            ),
        )
        missing = check(text, [
            rf"ssh: host key {re.escape(sshd.fingerprint)}\n", r"ssh: logged in\n",
            r"ssh: session open\n", r"ssh: shell ended, status 7\n", r"ssh: session closed\n",
        ])
        if missing is None and sshd.seed.hex() in text:
            missing = "a log without the key"
        if missing is None and "key: 0x" in text:
            missing = "a log without what is typed"
        size = re.search(rf"{shown}, (\d+)x(\d+) cells", text)
        want = f"{lang}.UTF-8 xterm-256color {size[2]} {size[1]} ok" if size else "a size"
        if missing is None and sshd.result() != want:
            missing = f"{want!r} from the shell, got {sshd.result()!r}"
        return missing, text


def card_with(tmp: str, settings: str, more: dict[str, bytes] | None = None) -> pathlib.Path:
    """A card made by macOS with this `terminal.toml` and more files."""
    files, card = pathlib.Path(tmp) / "files", pathlib.Path(tmp) / "card.img"
    files.mkdir()
    shutil.copyfile(DEFAULT_IMAGE.parents[1] / "boot" / "config.txt", files / "config.txt")
    (files / "terminal.toml").write_text(settings)
    for name, contents in (more or {}).items():
        (files / name).write_bytes(contents)
    make_card(card, files, 128)
    return card


def settings_file(image: pathlib.Path) -> tuple[str | None, str]:
    """Everything the session needs comes from `terminal.toml`: the host, a fixed
    address (DHCP would give another one), language, font and rotation."""
    sshd = Sshd()
    with tempfile.TemporaryDirectory() as tmp:
        card = card_with(tmp, f"""
[host]
name = "10.0.2.2"
port = {sshd.port}
user = '{sshd.user}'
[terminal]
language = "uk_UA"
font = "8x16"
rotation = 270
[keyboard]
layouts = ["us", "pl"]
switch = "caps-lock"
[network]
address = "10.0.2.77/24"
router = "10.0.2.2"
dns = ["10.0.2.3"]
ipv6 = false
""")
        missing, text = ssh_session(image, card, sshd, "rotation 270", "uk_UA")
    missing = missing or check(text, [
        r"settings: terminal.toml, \d+ bytes, 0 problem\(s\)\n", r"keyboard: layouts us pl, caps-lock switches\n",
        r"rotation 270, \d+x\d+ cells of 8x16", r"self-test: OK\n", MAIN_LOOP,
        r"network: link .*; address 10\.0\.2\.77/24",
    ]) or check(text, [
        r"network: IPv6 is off\n", r"network: fixed address 10\.0\.2\.77/24, router 10\.0\.2\.2\n",
        r"network: DNS 10\.0\.2\.3\n",
    ])
    if missing is None and ("from DHCP" in text or re.search(r"network: address .*:", text)):
        missing = "no other address"
    return missing, text


def settings_wrong(image: pathlib.Path) -> tuple[str | None, str]:
    """What is wrong in `terminal.toml` is reported, the rest of it counts, and
    the command line goes first."""
    with tempfile.TemporaryDirectory() as tmp:
        card = card_with(tmp, """[host]
nmae = "host.example"
user = "user"
[terminal]
rotation = 90
font = "8x15"
[keyboard]
layouts = ["us"]
""")
        text = boot(
            image, "vts.layouts=pl,ua vts.mode=hello", "timer overflows", timeout_s=40,
            options=("-drive", f"if=sd,format=raw,file={card}"),
        )
    return check(text, [
        r"settings: terminal.toml, \d+ bytes, 3 problem\(s\)\n",
        r"terminal.toml, line 2: unknown setting: host.nmae\n",
        r"terminal.toml, line 6: .*: terminal.font\n",
        r"terminal.toml: a setting is missing: host.name\n",
        r"keyboard: layouts pl ua, gui-space switches\n", r"rotation 90, ", r"ssh: NoHost\n",
        r"self-test: Settings Keyboard Adapter\n", MAIN_LOOP,
    ]) or ("no menu over the mistakes" if "setup: open" in text else None), text


def known_hosts(image: pathlib.Path) -> tuple[str | None, str]:
    """The key of the host is asked about once and kept on the card, where
    ssh-keygen finds it. At the next boot nobody asks, and a host with another key is
    refused, until the user makes the menu forget the old one."""
    texts = []
    with tempfile.TemporaryDirectory() as tmp:
        first = Sshd()
        card = card_with(tmp, f"""
[host]
name = "10.0.2.2"
port = {first.port}
user = "{first.user}"
""")
        ask = (("ssh: host key SHA256", ""), ("timer overflows", "sendkey y"))
        with first:
            for until, then, want in (
                ("ssh: session open", ask, [r"ssh: host key saved\n", r"ssh: logged in\n"]),
                ("ssh: session open", (), [r"ssh: host key known\n", r"ssh: logged in\n"]),
            ):
                texts.append(ssh_boot(image, first, first.seed, until, then, card))
                want = [rf"ssh: host key {re.escape(first.fingerprint)}\n", *want]
                if missing := check(texts[-1], want):
                    return missing, "\n".join(texts)
        with Sshd(address=("127.0.0.1", first.port)) as second:
            texts.append(ssh_boot(image, second, second.seed, "ssh: session open", (
                ("ssh: the host key is not the right one\r\n", ""), ("timer overflows", keys("print")),
                ("setup: open", keys(*["tab"] * 5, "ret", "y")), ("host's key is forgotten", ""),
                ("timer overflows", keys("esc")), ("setup: closed", keys("ret")),
                ("ssh: host key SHA256", ""), ("timer overflows", keys("y")),
            ), card))
            if missing := check(texts[-1], [
                    r"ssh: host key SHA256", r"the host key is not the right one\n",
                    r"setup: the host's key is forgotten\n", r"setup: closed\n",
                    r"ssh: host key saved\n", r"ssh: logged in\n"]):
                return missing, "\n".join(texts)
        host = f"[10.0.2.2]:{first.port}"
        lines = (read_card(card, "known_hosts")[0] or b"").splitlines()
        found = pathlib.Path(tmp) / "known_hosts"
        found.write_bytes(b"\n".join(lines) + b"\n")
        said = subprocess.run(["ssh-keygen", "-l", "-F", host, "-f", found], capture_output=True, text=True)
    if len(lines) != 1 or second.fingerprint not in said.stdout:
        return f"one line for the host, got {lines} and {said}", "\n".join(texts)
    return None, "\n".join(texts)


def left_in_memory(dump: pathlib.Path, there: bytes, secrets: dict[str, bytes]) -> str | None:
    """What of the secrets is in a copy of the machine's memory. `there` has to be in it,
    to see that the copy is good."""
    memory = dump.read_bytes()
    if there not in memory:
        return f"{there!r} in a copy of the memory"
    for name, secret in secrets.items():
        for at in range(0, len(secret) - 7, 8):
            if (found := memory.find(secret[at:at + 8])) >= 0:
                return f"no {name} in memory (byte {at} is at {found:#x})"
    return None


def seed_file(image: pathlib.Path) -> tuple[str | None, str]:
    """The seed file is written after the first host key was saved, used at the next boot
    and not changed there. Both times nothing of it is left in the memory."""
    texts = []
    seeds = []
    with tempfile.TemporaryDirectory() as tmp, Sshd() as sshd:
        card = card_with(tmp, f"""
[host]
name = "10.0.2.2"
port = {sshd.port}
user = "{sshd.user}"
""")
        for then, want in (
            ((("ssh: host key SHA256", ""), ("timer overflows", "sendkey y"), ("random: seed file saved", "")),
             [r"ssh: host key saved\n", r"random: seed file saved\n"]),
            ((("ssh: session open", ""),), [r"random: seed file in use\n", r"ssh: host key known\n"]),
        ):
            dump = pathlib.Path(tmp) / f"memory{len(texts)}"
            then = (*then[:-1], (then[-1][0], f'pmemsave 0 0x20000000 "{dump}"\nquit'))
            texts.append(ssh_boot(image, sshd, sshd.seed, "nothing", then, card))
            seeds.append(read_card(card, "random.seed")[0] or b"")
            missing = check(texts[-1], want)
            if missing is None and len(set(seeds[-1])) < 16:
                missing = f"32 random bytes on the card, got {len(seeds[-1])}"
            missing = missing or left_in_memory(dump, b'name = "10.0.2.2"', {"seed": seeds[-1]})
            if missing:
                return missing, "\n".join(texts)
    if seeds[0] != seeds[1]:
        return "the same seed file after the second boot", "\n".join(texts)
    return None, "\n".join(texts)


def secret_of(key: pathlib.Path) -> tuple[bytes, bytes]:
    """The 32 secret bytes in a key file without a passphrase, and the longest piece of
    the file's text that is made of nothing but them."""
    lines = key.read_bytes().splitlines()[1:-1]
    plain = base64.b64decode(b"".join(lines))
    said = subprocess.run(["ssh-keygen", "-y", "-P", "", "-f", key], check=True, capture_output=True, text=True)
    at = plain.rindex(base64.b64decode(said.stdout.split()[1])[-32:]) - 32
    # Four characters are three bytes.
    first, last = -(-at // 3) * 4, (at + 32) // 3 * 4
    pieces = [line[max(first - n * 70, 0):max(last - n * 70, 0)] for n, line in enumerate(lines)]
    return plain[at:at + 32], max(pieces, key=len)


def keys(*names: str) -> str:
    """For QEMU's monitor. In long rows use Tab and Space in the setup menu: an arrow key takes two
    places in the queue of QEMU's keyboard, which then overflows."""
    return "\n".join(f"sendkey {n}" for n in names)


def type_keys(text: str) -> str:
    return keys(*text, "ret")


def key_login(image: pathlib.Path) -> tuple[str | None, str]:
    """Log in with a key that ssh-keygen made, from the card: once without a passphrase
    and once with one, which is typed. Afterwards neither the secret key as it is in the
    file nor the passphrase is left in the memory."""
    texts = []
    phrase = "kwz7hdqv"
    with tempfile.TemporaryDirectory() as tmp, Sshd() as sshd:
        key = pathlib.Path(tmp) / "key"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", key], check=True)
        shutil.copyfile(f"{key}.pub", sshd.dir / "keys")
        opened = key.read_bytes()
        seed, line = secret_of(key)
        subprocess.run(["ssh-keygen", "-q", "-p", "-P", "", "-N", phrase, "-f", key,
                        "-Z", "chacha20-poly1305@openssh.com"], check=True)
        host = f"""
[host]
name = "10.0.2.2"
port = {sshd.port}
user = "{sshd.user}"
"""
        yes = (("ssh: host key SHA256", ""), ("timer overflows", "sendkey y"))
        # The question for the passphrase comes when the host key was saved.
        for name, file, then, want in (
            ("open", opened, yes, [r"ssh: key read\n", r"ssh: logged in\n"]),
            ("locked", key.read_bytes(), (*yes, ("random: seed file saved", ""), ("timer overflows", type_keys(phrase))),
             [r"ssh: unlocking the key\n", r"ssh: key unlocked\n", r"ssh: logged in\n"]),
        ):
            folder = pathlib.Path(tmp) / name
            folder.mkdir()
            card = card_with(folder, host, {"id_ed25519": file})
            dump = folder / "memory"
            then = (*then, ("ssh: session open", f'pmemsave 0 0x20000000 "{dump}"\nquit'))
            texts.append(ssh_boot(image, sshd, None, "nothing", then, card))
            missing = check(texts[-1], want) or left_in_memory(
                dump, b'name = "10.0.2.2"', {"key": seed, "key's file": line, "passphrase": phrase.encode()})
            if missing:
                return f"{name}: {missing}", "\n".join(texts)
    return None, "\n".join(texts)


def new_key(image: pathlib.Path) -> tuple[str | None, str]:
    """Make a key in the setup menu, with a passphrase. The next connection offers it without
    asking, ssh-keygen can open it, the next boot logs in with it, and neither the secret key nor the passphrase is left in the memory."""
    texts = []
    phrase = "kwz7hdqv"
    with tempfile.TemporaryDirectory() as tmp, Sshd() as sshd:
        card = card_with(tmp, f"""
[host]
name = "10.0.2.2"
port = {sshd.port}
user = "{sshd.user}"
""")
        dump = pathlib.Path(tmp) / "memory"
        # The host takes no passwords and knows no key of ours yet, so the login ends.
        texts.append(ssh_boot(image, sshd, None, "nothing", (
            ("ssh: host key SHA256", ""), ("timer overflows", "sendkey y"), ("ssh: error", ""),
            ("timer overflows", keys("print")),
            ("setup: open", keys(*["tab"] * 4, "ret")),
            ("timer overflows", type_keys(phrase) + "\n" + type_keys(phrase)),
            ("setup: ssh key saved", keys("esc", "esc")), ("setup: closed", keys("ret")),
            ("ssh: host key known", ""), ("ssh: error", ""), ("timer overflows", f'pmemsave 0 0x20000000 "{dump}"\nquit'),
        ), card))
        if missing := check(texts[-1], [
                r"ssh: host key saved\n", r"setup: ssh key saved\n", r"ssh: host key known\n", r"ssh: error"]):
            return missing, "\n".join(texts)
        locked, public = read_card(card, "id_ed25519", "id_ed25519.pub")
        key = pathlib.Path(tmp) / "key"
        key.write_bytes(locked or b"")
        key.chmod(0o600)
        said = subprocess.run(["ssh-keygen", "-q", "-p", "-P", phrase, "-N", "", "-f", key],
                              capture_output=True, text=True)
        if said.returncode:
            return f"a key that ssh-keygen can open: {said.stderr}", "\n".join(texts)
        shown = subprocess.run(["ssh-keygen", "-y", "-f", key], capture_output=True, text=True).stdout
        if (public or b"").decode() != shown:
            return f"the public key {shown!r} on the card, got {public!r}", "\n".join(texts)
        seed, line = secret_of(key)
        missing = left_in_memory(
            dump, b'name = "10.0.2.2"', {"key": seed, "open key file": line, "passphrase": phrase.encode()})
        if missing:
            return missing, "\n".join(texts)
        (sshd.dir / "keys").write_text(shown)
        texts.append(ssh_boot(image, sshd, None, "ssh: session open", (
            ("ssh: host key known", ""), ("timer overflows", type_keys(phrase)),
        ), card))
        return check(texts[-1], [r"ssh: key unlocked\n", r"ssh: logged in\n"]), "\n".join(texts)


def type_key(image: pathlib.Path) -> tuple[str | None, str]:
    """The menu types the public key into the session: the line, marked as pasted because the
    host asks for it, and a command that adds it. The host runs that one, with another home."""
    script = """#!/bin/sh
stty -echo
printf '\\033[?2004h'
read -r pasted
printf '\\033[?2004l'
read -r command
HOME="{out}.home" sh -c "$command"
printf '%s' "$pasted" > "{out}.new"
mv "{out}.new" "{out}"
"""
    with tempfile.TemporaryDirectory() as tmp, Sshd(script) as sshd:
        home = sshd.dir / "out.home"
        home.mkdir()
        card = card_with(tmp, f"""
[host]
name = "10.0.2.2"
port = {sshd.port}
user = "{sshd.user}"
""")
        to_key = keys(*["tab"] * 4, "ret")
        text = ssh_boot(image, sshd, sshd.seed, "ssh: session closed\r\n", (
            ("ssh: host key SHA256", ""), ("timer overflows", keys("y")), ("ssh: session open", ""),
            ("timer overflows", keys("print")), ("setup: open", to_key),
            ("timer overflows", keys("ret", "y")), ("setup: ssh key saved", keys("1")),
            ("setup: closed", keys("ret", "print")), ("setup: open", to_key),
            ("timer overflows", keys("2")), ("setup: closed", keys("ret")),
        ), card)
        missing = check(text, [
            r"setup: ssh key saved\n", *[r"setup: the public key is typed\nsetup: closed\n"] * 2,
            r"ssh: shell ended, status 0\n",
        ])
        line = (read_card(card, "id_ed25519.pub")[0] or b"").decode().strip()
        file = home / ".ssh" / "authorized_keys"
        got = sshd.result(), file.read_text() if file.exists() else None
    want = f"\x1b[200~{line}\x1b[201~", f"\n{line}\n"
    if missing is None and got != want:
        missing = f"{want} on the host, got {got}"
    return missing, text


def setup_menu(image: pathlib.Path) -> tuple[str | None, str]:
    """Without a host the menu opens by itself, the host is typed there and saved, and
    the terminal connects at once. Opened again during the session, the menu keeps its keys
    to itself, and the session goes on in it."""
    old = "# Mine.\n[terminal]\nrotation = 270 # as it stands\n"
    with tempfile.TemporaryDirectory() as tmp, Sshd() as sshd:
        card = card_with(tmp, old)
        host = ["dot" if c == "." else c for c in "10.0.2.2"]
        text = ssh_boot(image, sshd, sshd.seed, "ssh: session closed\r\n", (
            ("setup: open by itself", ""),
            ("timer overflows", keys("tab", "ret", *host, "ret", "tab", "ret", "ctrl-u", *str(sshd.port), "ret",
                                 "tab", "ret", *sshd.user, "ret", "home", "ret")),
            ("ssh: host key SHA256", ""), ("timer overflows", keys("y")), ("ssh: session open", ""),
            ("timer overflows", keys("ctrl-shift-f3")),
            ("setup: open", keys("x", *["tab"] * 6, "left", "esc", "y")),
            ("setup: closed", keys("o", "k", "ret")),
        ), card)
        missing = check(text, [
            r"setup: open by itself\n",
            r"setup: other settings in use\nsetup: closed\n", r"ssh: host key saved\n",
            r"ssh: logged in\n", r"ssh: session open\n", r"setup: open\n",
            r"setup: other settings in use\nsetup: closed\n", r"ssh: shell ended, status 7\n",
        ])
        if missing is None and not sshd.result().endswith(" ok"):
            missing = f"only what was typed for the host, got {sshd.result()!r}"
        first = old + f"""
[host]
name = "10.0.2.2"
port = {sshd.port}
user = "{sshd.user}"
"""
        want = [first.replace("it stands\n", "it stands\nlanguage = \"pl_PL\"\n"), first]
        got = [(f or b"").decode() for f in read_card(card, "terminal.toml", "terminal.toml.bak")]
        if missing is None and got != want:
            missing = f"the settings on the card {want}, got {got}"
        return missing, text


def setup_by_itself(image: pathlib.Path) -> tuple[str | None, str]:
    """The menu opens when there is no network for 10 s, and closes when there is one, but
    not if the user has begun to work in it. It opens again when the host does not answer,
    and with the right port in it the terminal connects at once."""
    texts = []
    with tempfile.TemporaryDirectory() as tmp, Sshd() as sshd, socket.create_server(("127.0.0.1", 0)) as other:
        # Nobody answers there once it is closed.
        port = other.getsockname()[1]
        other.close()
        card = card_with(tmp, f"""
[host]
name = "10.0.2.2"
port = {port}
user = "{sshd.user}"
""")
        plug_in = "device_add usb-net,netdev=lan,port=1.1"
        for touch, want in (
            ((), [r"self-test: Adapter\n", r"setup: open by itself\n", r"ssh: NoAnswer\n",
                  r"setup: closed\nsetup: open by itself\n", r"setup: other settings in use\n", r"ssh: logged in\n"]),
            (("tab",), [r"setup: open by itself\n", r"ssh: NoAnswer\n"]),
        ):
            begin = (("setup: open by itself", keys(*touch)), ("timer overflows", plug_in), ("ssh: NoAnswer", ""))
            change = (
                ("setup: open by itself", ""),
                ("timer overflows", keys("tab", "tab", "ret", "ctrl-u", *str(sshd.port), "ret", "home", "ret")),
                ("ssh: host key SHA256", ""), ("timer overflows", keys("y")),
            )
            until = "ssh: session open" if not touch else "nothing"
            then = (*begin, *(change if not touch else (("timer overflows", ""), ("timer overflows", "quit"))))
            texts.append(boot(
                image, f"vts.testkey={sshd.seed.hex()}", until, timeout_s=60, then=then,
                options=("-netdev", "user,id=lan", "-device", "usb-hub,port=1", "-device", "usb-kbd,port=1.2",
                         "-drive", f"if=sd,format=raw,file={card}"),
            ))
            missing = check(texts[-1], want)
            if missing is None and touch and "setup: closed" in texts[-1]:
                missing = "a menu that stays open"
            if missing:
                return missing, "\n".join(texts)
            # As before for the second start.
            shutil.rmtree(pathlib.Path(tmp) / "files")
            card.unlink()
            card = card_with(tmp, f'[host]\nname = "10.0.2.2"\nport = {port}\nuser = "{sshd.user}"\n')
    return None, "\n".join(texts)


def setup_live(image: pathlib.Path) -> tuple[str | None, str]:
    """Rotation, font and network change in the menu without a restart: the shell learns the
    new size, and after the loss of the old address the next login comes from the new one."""
    script = """#!/bin/sh
stty -echo
read line
size=$(stty size)
# The corner of the screen, as the terminal sees it.
stty raw
printf '\\033[999;999H\\033[6n'
corner=$(dd bs=1 count=8 2>/dev/null | tr -d '\\033')
stty -raw
echo "$size $line $corner" >> "{out}"
read line
"""
    with tempfile.TemporaryDirectory() as tmp, Sshd(script) as sshd:
        card = card_with(tmp, f"""
[host]
name = "10.0.2.2"
port = {sshd.port}
user = "{sshd.user}"
""")
        address = ["dot" if c == "." else "slash" if c == "/" else c for c in "10.0.2.77/24"]
        text = ssh_boot(image, sshd, sshd.seed, "nothing", (
            ("ssh: host key SHA256", ""), ("timer overflows", keys("y")), ("ssh: session open", ""),
            ("timer overflows", keys("print")),
            # 8x16 comes after "automatic", and rotation 90 after 0.
            ("setup: open", keys(*["tab"] * 7, "spc", "tab", "spc", "esc", "y")),
            ("setup: closed", keys("a", "ret")),
            ("timer overflows", keys("print")),
            ("setup: open", keys("end", "up", "up", "up", "ret", *address, "ret", "esc", "y")),
            ("setup: closed", ""), ("ssh: Lost", keys("ret")), ("ssh: session open", "quit"),
        ), card, timeout_s=70)
        missing = check(text, [
            r"rotation 0, \d+x\d+ cells", r"ssh: session open\n", r"rotation 90, \d+x\d+ cells of 8x16",
            r"another picture after \d+ ms\n", MAIN_LOOP, r"network: fixed address 10\.0\.2\.77/24\n",
            r"ssh: Lost\n", r"ssh: logged in\n", r"ssh: session open\n",
        ])
        size = re.search(r"rotation 90, (\d+)x(\d+) cells", text)
        if missing is None and sshd.result().strip() != f"{size[2]} {size[1]} a [{size[2]};{size[1]}R":
            missing = f"the new size {size[0]!r} in the shell, got {sshd.result()!r}"
        return missing, text


def setup_display(image: pathlib.Path) -> tuple[str | None, str]:
    """Another display mode goes to `config.txt`, and the terminal restarts by itself,
    without holding the boot log."""
    with tempfile.TemporaryDirectory() as tmp:
        card = card_with(tmp, "[terminal]\nfont = \"8x16\"\n")
        text = boot(
            image, "", "nothing", timeout_s=60, then=(
                ("setup: open by itself", ""), ("timer overflows", keys(*["tab"] * 13, "ret")),
                ("timer overflows", keys("tab", "tab", "tab", "ret", "y")),
                ("setup: display mode saved, restart", ""), ("setup: open by itself", "quit"),
            ),
            options=("-device", "usb-kbd,port=1", "-drive", f"if=sd,format=raw,file={card}"),
        )
        got = read_card(card, "config.txt", "config.txt.bak")
    missing = check(text, [
        r"setup: display mode saved, restart\n", r"random: seed file saved\n", r"Last reset: wanted, for a new display mode", r"setup: open by itself\n",
    ])
    if missing is None and "holding this screen" in text:
        missing = "a start without a wait"
    old = (DEFAULT_IMAGE.parents[1] / "boot" / "config.txt").read_bytes()
    new = old + b"hdmi_cvt=768 1024 60 1 0 0 1\nhdmi_group=2\nhdmi_mode=87\n"
    if missing is None and list(got) != [new, old]:
        missing = f"config.txt with the new mode and the old one as its backup, got {got}"
    return missing, text


def screen_off(image: pathlib.Path) -> tuple[str | None, str]:
    """After a minute without a key the screen goes off. The key that turns it on does nothing
    else, also when it is held; the next one closes the menu. QEMU only answers the call."""
    with tempfile.TemporaryDirectory() as tmp:
        card = card_with(tmp, "[terminal]\nscreen_off = 1\n")
        text = boot(
            image, "", "setup: closed\r\n", timeout_s=100,
            then=(("screen: off", "sendkey esc 1500"), ("timer overflows", ""), ("timer overflows", keys("esc"))),
            options=("-device", "usb-kbd,port=1", "-drive", f"if=sd,format=raw,file={card}"),
        )
    missing = check(text, [
        r"setup: open by itself\n", r"screen: off after \d+ us\n", r"screen: on after \d+ us\n",
        r"timer overflows", r"timer overflows", r"setup: closed\n",
    ])
    if missing is None and text.count("screen: ") != 2:
        missing = "the screen off and on once"
    return missing, text


def screen_off_host(image: pathlib.Path) -> tuple[str | None, str]:
    """Output from the host turns the screen on, and a key is sent as always then."""
    script = """#!/bin/sh
stty -echo
sleep 65
echo here
read line
echo "$line" >> "{out}"
"""
    with tempfile.TemporaryDirectory() as tmp, Sshd(script) as sshd:
        card = card_with(tmp, f"""
[host]
name = "10.0.2.2"
port = {sshd.port}
user = "{sshd.user}"
[terminal]
screen_off = 1
""")
        text = ssh_boot(image, sshd, sshd.seed, "ssh: session closed\r\n", (
            ("ssh: host key SHA256", ""), ("timer overflows", keys("y")),
            ("screen: on", keys("a", "ret")),
        ), card, timeout_s=120)
        missing = check(text, [
            r"ssh: session open\n", r"screen: off after \d+ us\n", r"screen: on after \d+ us\n",
            r"ssh: session closed\n",
        ])
        if missing is None and sshd.result().strip() != "a":
            missing = f"'a' in the shell, got {sshd.result()!r}"
        return missing, text


def synchronized_updates(image: pathlib.Path) -> tuple[str | None, str]:
    """The picture waits for the end of an update (mode 2026), also when the updates come
    without a pause. Only one that never ends is shown unfinished."""
    script = r"""#!/bin/sh
stty -echo
i=0
while [ $i -lt 100 ]; do
    printf '\033[?2026h\033[2J'
    sleep 0.04
    printf '\033[Hmenu\033[?2026l'
    i=$((i + 1))
done
page=$(printf '\033[?2026h\033[2J\033[H'; seq 1000 1400; printf '\033[?2026l')
i=0
while [ $i -lt 1500 ]; do
    echo "$page"
    i=$((i + 1))
done
printf '\033[?2026hno end'
read line
echo "$line" >> "{out}"
"""
    with Sshd(script) as sshd:
        text = ssh_boot(image, sshd, sshd.seed, "ssh: session closed\r\n", (
            ("ssh: host key SHA256", ""), ("timer overflows", keys("y")),
            # By the third report all the output has been there for a while.
            ("ssh: session open", ""), ("timer overflows", ""), ("timer overflows", ""),
            ("timer overflows", keys("a", "ret")),
        ))
        missing = check(text, [r"ssh: session open\n", r"ssh: session closed\n"])
        counts = re.findall(r"held in (\d+) frames, (\d+) cut", text)
        held, cut = map(int, counts[-1]) if counts else (0, 0)
        if missing is None and (held < 100 or cut != 1):
            missing = f"held in 100 frames or more and 1 cut, got {held} and {cut}"
        return missing, text


def much_work(image: pathlib.Path) -> tuple[str | None, str]:
    """A few KB from the host that are as much work as megabytes of text. The main loop goes
    on between them, or the watchdog would restart the board (QEMU has none that waits)."""
    script = r"""#!/bin/sh
stty -echo
while :; do
    printf 'x\033[65535b\033#8\033[2J\033[99S\033[3J\033c'
done &
read line
kill $!
echo "$line" >> "{out}"
"""
    with Sshd(script) as sshd:
        text = ssh_boot(image, sshd, sshd.seed, "ssh: session closed\r\n", (
            ("ssh: host key SHA256", ""), ("timer overflows", keys("y")),
            ("ssh: session open", ""), ("timer overflows", ""),
            # The report is about the second before it.
            ("timer overflows", keys("a", "ret")),
        ))
        missing = check(text, [r"ssh: session open\n", r"ssh: session closed\n"])
        longest = max(map(int, re.findall(r"parser avg \d+ max (\d+) us", text)), default=0)
        if missing is None and not 0 < longest < 200_000:
            missing = f"a parser phase of 200 ms at most, got {longest} us"
        return missing, text


def ssh_refused(image: pathlib.Path) -> tuple[str | None, str]:
    """A key that the host does not know, and no password asked for: the session
    ends with a message, and Enter tries again without asking about the host."""
    with Sshd() as sshd:
        text = ssh_boot(
            image, sshd, bytes(32), "nothing", then=(
                ("ssh: host key ", ""), ("timer overflows", "sendkey y"),
                ("ssh: error: no way left", "sendkey ret"),
                ("ssh: error: no way left", "quit"),
            ),
        )
        return check(text, [r"ssh: host key SHA256:", "ssh: error: no way left"] * 2), text


def sd_card(image: pathlib.Path, megabytes: int, kind: str, pull: bool = False) -> tuple[str | None, str]:
    """A card of random bytes, read in pieces of three sizes (sd.rs): the kernel's
    checksum must be the one of the file. With `pull` the card is taken out
    while it is read, and the boot goes on without it."""
    with tempfile.TemporaryDirectory() as tmp:
        card = pathlib.Path(tmp) / "card.img"
        data = random.Random(megabytes).randbytes((4 << 20) - 512)
        with card.open("wb") as f:
            f.write(bytes(510) + b"\x55\xaa" + data)
            f.truncate(megabytes << 20)
        text = boot(
            image, "vts.run=sd-bench vts.mode=hello", "timer overflows", timeout_s=40,
            options=("-drive", f"if=sd,id=card,format=raw,file={card}"),
            then=(("sd-bench: 512 bytes", "drive_del card"),) if pull else (),
        )
    ready = rf"sd: {kind} QEMU!, {megabytes} MB, 25000 kHz, ready in \d+ ms, boot signature found"
    if pull:
        return check(text, [ready, r"sd-bench: failed at \d+: ", MAIN_LOOP]), text
    checksum = 0
    for (word,) in struct.iter_unpack("<I", bytes(510) + b"\x55\xaa" + data):
        checksum = (checksum << 1 & 0xffffffff | checksum >> 31) ^ word
    return check(text, [
        ready, r"sd-bench: 512 bytes at a time", r"sd-bench: 65536 bytes at a time",
        rf"sd-bench: same data every time, 0 reads repeated, checksum {checksum:08x}", MAIN_LOOP,
    ]), text


def sd_files(image: pathlib.Path) -> tuple[str | None, str]:
    """A card made by macOS, with files as on a boot card: the kernel lists
    them and reads its own file, whose checksum must be right."""
    config = DEFAULT_IMAGE.parents[1] / "boot" / "config.txt"
    long_name = "a file with a long name, żółw 🔑.toml"
    with tempfile.TemporaryDirectory() as tmp:
        files, card = pathlib.Path(tmp) / "files", pathlib.Path(tmp) / "card.img"
        (files / "keys").mkdir(parents=True)
        shutil.copyfile(config, files / "config.txt")
        shutil.copyfile(image, files / "kernel.img")
        (files / long_name).write_text("x")
        make_card(card, files, 512)
        text = boot(
            image, "vts.run=sd-bench vts.mode=hello", "timer overflows", timeout_s=40,
            options=("-drive", f"if=sd,format=raw,file={card}"),
        )
    first = config.read_text().splitlines()[0][:60]
    digest = hashlib.sha256(image.read_bytes()).hexdigest()
    listed = (f"config.txt, {config.stat().st_size} bytes",
              f"kernel.img, {image.stat().st_size} bytes", "keys/", f"{long_name}, 1 bytes")
    missing = check(text, [
        r"fat: FAT32, \d+ MB in clusters of \d+ bytes",
        rf"fat: config.txt, {config.stat().st_size} bytes, read in \d+ ms: \"{re.escape(first)}\"",
        rf"sd-bench: kernel.img, \d+ KB/s, SHA-256 {digest}", r"sd-bench: done", MAIN_LOOP,
    ])
    # The directory's order is up to macOS.
    absent = [name for name in listed if f"sd-bench: {name}\n" not in text.replace("\r", "")]
    return missing or (f"{absent} in the list" if absent else None), text


def fsck(card: pathlib.Path) -> list[str]:
    """What macOS says about the volume on a card: only what is wrong."""
    with card.open("rb") as f, tempfile.TemporaryDirectory() as tmp:
        first, size = struct.unpack_from("<2I", f.read(512), 454)
        volume = pathlib.Path(tmp) / "volume.img"
        f.seek(first * 512)
        volume.write_bytes(f.read(size * 512))
        said = subprocess.run(["/sbin/fsck_msdos", "-n", volume], capture_output=True, text=True).stdout
    # The count of free clusters is left open on purpose.
    fine = r"\*\* |Warning: Free space in FSInfo block is unset|\w+\?|: no$|.* KiB free|$"
    return [line for line in said.splitlines() if not re.match(fine, line)]


def release_card(image: pathlib.Path) -> tuple[str | None, str]:
    """The card of a release (sd_image.py, without the firmware): macOS finds nothing wrong
    with it, the kernel reads it, the menu opens by itself and saves a host on it."""
    files = sd_image.contents(image.read_bytes(), {}, sd_image.licences())
    made = sd_image.card(files)
    if sd_image.card(files) != made:
        return "the same image twice", ""
    # What neither macOS nor our kernel looks at: the copies of the boot sectors and of the
    # FAT, and that long names are filled up with 0xffff.
    volume = made[sd_image.START * 512:]
    fat = struct.unpack_from("<I", volume, 36)[0] * 512
    if volume[:3 * 512] != volume[6 * 512:9 * 512]:
        return "a copy of the boot sectors", ""
    if volume[32 * 512:32 * 512 + fat] != volume[32 * 512 + fat:32 * 512 + 2 * fat]:
        return "two equal FATs", ""
    if b"l\0\0\0" + b"\xff" * 4 not in volume:
        return "long names filled up", ""
    with tempfile.TemporaryDirectory() as tmp:
        card = pathlib.Path(tmp) / "card.img"
        card.write_bytes(made)
        said = fsck(card)
        drive = ("-drive", f"if=sd,format=raw,file={card}")
        first = boot(image, "vts.run=sd-bench vts.mode=hello", "sd-bench: done", timeout_s=40, options=drive)
        second = boot(
            image, "vts.mode=hello", "setup: closed\r\n", timeout_s=40, options=(*drive, *KEYBOARD),
            then=(("setup: open by itself", ""), ("timer overflows", keys("tab", "ret", "b", "o", "x", "ret", "home", "ret"))),
        )
        said += fsck(card)
        got = read_card(card, *files, "terminal.toml")
    text = first + second
    listed = [rf"sd-bench: {re.escape(name)}, {len(data)} bytes\n" for name, data in files.items()]
    missing = check(text, [
        r"fat: FAT32, 253 MB in clusters of 2048 bytes", *listed,
        rf"sd-bench: kernel.img, \d+ KB/s, SHA-256 {hashlib.sha256(files['kernel.img']).hexdigest()}",
        r"settings: no terminal.toml, using the defaults", r"setup: open by itself\n", r"setup: closed\n",
    ])
    if missing is None and said:
        missing = f"a good volume, but macOS says {said}"
    if missing is None and got != [*files.values(), b'[host]\nname = "box"\n']:
        missing = f"all files and the new settings, got {[(f or b'')[:40] for f in got]}"
    return missing, text


def boot_card(tmp: str) -> pathlib.Path:
    """A card made by macOS with a `config.txt`."""
    files, card = pathlib.Path(tmp) / "files", pathlib.Path(tmp) / "card.img"
    files.mkdir()
    shutil.copyfile(DEFAULT_IMAGE.parents[1] / "boot" / "config.txt", files / "config.txt")
    make_card(card, files, 128)
    return card


SAVED = (r"sd-write-test: at save \d+, [1-9]\d* saves, \d+ ms each, longest \d+ ms, "
         r"longest step \d+ us, 0 repeated, file and backup right\n")
KEYBOARD = ("-device", "usb-kbd,usb_version=2,port=1")


def sd_write(image: pathlib.Path) -> tuple[str | None, str]:
    """Files are saved over and over while the main loop runs. QEMU is stopped in
    the middle, twice: the next boot must find a whole file, and macOS nothing worse
    than clusters that no file uses. The last time keys are typed meanwhile."""
    with tempfile.TemporaryDirectory() as tmp:
        card = boot_card(tmp)
        texts = []
        found = r"sd-write-test: found the file of save {}, the backup of save {}, both whole"
        some = r"Some\(\d+\)"
        at = "sd-write-test: at save"
        for want, until, then in (
            ([found.format("None", "None")], at, ()),
            ([found.format(some, some)], at, ()),
            ([found.format(some, some), SAVED, r"key: 0x04 down", r"key: 0x04 up", SAVED,
              r"key: 0x05 down", r"key: 0x05 up", SAVED, MAIN_LOOP,
              r"main loop: sd card avg \d+ max \d+ us per frame \([1-9]\d* frames, " + FEW + r"\)\n"],
             "sd-write-test: end",
             ((at, "sendkey a"), (at, "sendkey b"), (at, ""), ("main loop: sd card", ""),
              ("overruns)", "quit"))),
        ):
            text = boot(
                image, "vts.run=sd-write-test vts.keylog=on vts.mode=hello", until, timeout_s=50,
                options=("-drive", f"if=sd,format=raw,file={card}", *KEYBOARD), then=then,
            )
            texts.append(text)
            said = fsck(card)
            bad = [s for s in said if "orphan" not in s and "after end of directory" not in s]
            missing = check(text, want) or (f"a good volume, but macOS says {bad}" if bad else None)
            if missing:
                return missing, "\n".join(texts)
    return None, "\n".join(texts)


def sd_write_pulled(image: pathlib.Path) -> tuple[str | None, str]:
    """The card is taken out while files are saved: that ends with an error, again and
    again, and the terminal goes on."""
    with tempfile.TemporaryDirectory() as tmp:
        text = boot(
            image, "vts.run=sd-write-test vts.keylog=on vts.mode=hello", "key: 0x04 up", timeout_s=50,
            options=("-drive", f"if=sd,id=card,format=raw,file={boot_card(tmp)}", *KEYBOARD),
            then=(
                ("sd-write-test: at save", "drive_del card"), ("sd-write-test: error", ""),
                ("sd-write-test: error", ""), ("timer overflows", "sendkey a"),
            ),
        )
    return check(text, [
        SAVED, r"sd-write-test: error after \d+ ms: .*\n",
        r"sd-write-test: error after \d+ ms: there is no SD card\. ", MAIN_LOOP, r"key: 0x04 up",
    ]), text


def display_test(image: pathlib.Path) -> tuple[str | None, str]:
    text = boot(image, "vts.run=display-test vts.mode=hello", "step 1:", timeout_s=30)
    return check(text, [r"Last reset: power-on", r"step 1:"]), text


def ram_test(image: pathlib.Path) -> tuple[str | None, str]:
    """All the RAM is filled, and after the restart it is found as it was. In QEMU nothing
    else uses it; what the firmware does with it only the board can show."""
    with tempfile.TemporaryDirectory() as tmp:
        text = boot(
            image, "vts.run=ram-test vts.mode=hello", "no end of its own", timeout_s=60,
            options=("-drive", f"if=sd,format=raw,file={boot_card(tmp)}"),
            then=(("after the restart", ""), ("after the restart", ""), ("display mode 1536x2048", "quit")),
        )
    runs = re.findall(r"fill with run ([0-9a-f]{8}), (\w+), wait (2 s|20 ms), (?:no )?check, display mode (\S+)", text)
    found = re.findall(r"run ([0-9a-f]{8}), last writes of each spot:((?: 20000)+) of 20000, (?:not )?read before\r?\n"
                       r"ram-test: after the restart: (\d+) of (\d+) KB kept, 0 more ranges", text)
    if [r[0] for r in runs[:len(found)]] != [f[0] for f in found]:
        return f"the runs that were written, got {runs} and {found}", text
    if any(f[2] != f[3] for f in found) or len(found) < 2:
        return f"all of the RAM kept, twice or more, got {found}", text
    if re.search(r"wrong at|from 20 MB on:.* [1-9]\d*", text):
        return "no wrong words", text
    return check(text, [r"nothing from an earlier run", r"Last reset: wanted"]), text


def ram_watch(image: pathlib.Path) -> tuple[str | None, str]:
    """The main loop looks after 128 MB of the RAM; the first pass finds it in order."""
    text = boot(image, "vts.run=ram-watch vts.mode=hello", " so far", timeout_s=90)
    return check(text, [r"ram-watch: 0x\w+\.\.0x\w+ filled", MAIN_LOOP, r"pass 1 over, 0 words wrong"]), text


def fb_bench(image: pathlib.Path) -> tuple[str | None, str]:
    """The memory and drawing bench runs to the end (QEMU's times say
    nothing about the board; only that every part runs)."""
    text = boot(image, "vts.run=fb-bench vts.mode=hello", "fb-bench: done", timeout_s=60)
    return check(text, [
        r"cpu: control 0x[0-9a-f]+, aux control 0x[0-9a-f]+, cache type 0x[0-9a-f]+",
        r"fb-bench: framebuffer \d+x\d+",
        r"framebuffer: u16 stores [\d.]+ .* 64 B spans bursts [\d.]+ MB/s",
        r"cached RAM, lines not in cache: u16 stores",
        r"cached RAM, 4 KB in cache: u16 stores",
        r"redraw \d+x\d+ cells, avg/max us: read cells only \d+; draw to nothing \d+/\d+",
        r"fb-bench: done",
    ]), text


def crypto_bench(image: pathlib.Path) -> tuple[str | None, str]:
    """The ARM code of the cryptography gives the value that the tests on the
    Mac computed with two implementations, and wipes its stack."""
    text = boot(image, "vts.run=crypto-bench", "crypto-bench: done", timeout_s=60)
    missing = check(text, [
        r"crypto-bench: self-test ok, \d+ rounds",
        r"X25519 shared secret: \d+ us",
        r"Ed25519 sign: \d+ us",
        r"packet of 32 KB: \d+ us",
        r"random: new block and a key: \d+ us",
        r"crypto-bench: bcrypt_pbkdf ok, 4 rounds",
        r"a careless function: [1-9]\d* pieces",
        r"random block: 0 pieces",
        r"random output: 0 pieces",
        r"shared secret: 0 pieces",
        r"signing key: 0 pieces",
        r"crypto-bench: done",
    ])
    left = re.search(r"crypto-bench: (?!Ed25519 verify).*, [1-9]\d* words left", text)
    return missing or (left and f"a clean stack: {left[0]}"), text


def key_test(image: pathlib.Path) -> tuple[str | None, str]:
    """The test for the eye runs through its first two turns. With a line every 50 ms no
    picture comes 100 ms or more after the last one. How smooth it is only the board can show."""
    text = boot(image, "vts.run=key-test", "slow text, WITH key work", timeout_s=90, options=COUNTED)
    return check(text, [
        r"key-test: slow text, without key work: [1-9]\d* pictures, avg \d+ max \d{5} us apart; .* key work max 0 us",
        r"key-test: slow text, WITH key work",
    ]), text


def whole_board_test(image: pathlib.Path) -> tuple[str | None, str]:
    """One boot for a whole board test: the bench, one pass of the pan test
    (three speeds of 15 s), then the main loop."""
    text = boot(image, "vts.run=all vts.hold=1 vts.mode=hello", "timer overflows", timeout_s=120)
    return check(text, [
        r"fb-bench: done", r"pan: test virtual size", r"pan: 64 px/frame for 15 s",
        r"main loop: \d+x\d+ framebuffer, rotation 0, .*copy bursts",
        r"main loop: two pages in a \d+x\d+ buffer", MAIN_LOOP,
    ]), text


def hang(image: pathlib.Path) -> tuple[str | None, str]:
    """QEMU resets as soon as the watchdog is armed. After the reset the
    boot log is held for 8 s, the test is skipped and the main loop runs."""
    text = boot(image, "vts.fault=hang vts.run=demo vts.mode=hello", "timer overflows", timeout_s=40)
    first = text.find("expect the watchdog")
    if first < 0:
        return "expect the watchdog", text
    return check(text[first:], [
        r"VTS1176", r"Last reset: restarted while running a fault test.*\[note at 8 MB: yes, at 12 MB: yes\]",
        r"holding this screen for 8 s",
        r"fault test hang: skipped, one already ran since power-on",
        r"what the last run left in RAM is gone", MAIN_LOOP,
    ]), text


def main() -> int:
    image = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_IMAGE
    # Longest first; each test boots a QEMU of its own.
    tests = [
        ("whole board test (vts.run=all)", lambda: whole_board_test(image)),
        ("hang (watchdog reset, reset note)", lambda: hang(image)),
        ("boot without fault (engine check, main loop)", lambda: normal_boot(image)),
        ("self-test with nothing connected", lambda: self_test(image)),
        ("one page (vts.pages=1)", lambda: one_page(image)),
        ("RAM after a restart (vts.run=ram-test)", lambda: ram_test(image)),
        ("RAM while the terminal runs (vts.run=ram-watch)", lambda: ram_watch(image)),
        ("fb bench (vts.run=fb-bench)", lambda: fb_bench(image)),
        ("cryptography (vts.run=crypto-bench)", lambda: crypto_bench(image)),
        ("scrolling while a key is worked on (vts.run=key-test)", lambda: key_test(image)),
        ("USB keyboard behind a hub", lambda: usb_keyboard(image)),
        ("visual bell", lambda: visual_bell(image)),
        ("USB network adapter and keyboard", lambda: usb_network(image)),
        ("SSH session with sshd", lambda: ssh_session(image)),
        ("settings from terminal.toml, with sshd", lambda: settings_file(image)),
        ("mistakes in terminal.toml", lambda: settings_wrong(image)),
        ("host key kept on the SD card, with sshd", lambda: known_hosts(image)),
        ("seed file on the SD card, and none of it in memory", lambda: seed_file(image)),
        ("key on the SD card, with and without a passphrase", lambda: key_login(image)),
        ("key made in the setup menu", lambda: new_key(image)),
        ("public key typed into the session", lambda: type_key(image)),
        ("setup menu, with sshd", lambda: setup_menu(image)),
        ("setup menu, font, rotation and network", lambda: setup_live(image)),
        ("setup menu that opens by itself", lambda: setup_by_itself(image)),
        ("setup menu, display mode and restart", lambda: setup_display(image)),
        ("screen off without keys", lambda: screen_off(image)),
        ("screen off, and on by output of the host", lambda: screen_off_host(image)),
        ("synchronized updates", lambda: synchronized_updates(image)),
        ("output that is much work", lambda: much_work(image)),
        ("SSH login refused", lambda: ssh_refused(image)),
        ("USB keyboard on the root port", lambda: usb_keyboard_on_root(image)),
        ("SD card, files saved (vts.run=sd-write-test)", lambda: sd_write(image)),
        ("SD card pulled out while files are saved", lambda: sd_write_pulled(image)),
        ("SD card, SDHC", lambda: sd_card(image, 4096, "SDHC/SDXC")),
        ("SD card, SDSC", lambda: sd_card(image, 1024, "SDSC")),
        ("SD card with FAT32", lambda: sd_files(image)),
        ("SD card of a release", lambda: release_card(image)),
        ("SD card pulled out", lambda: sd_card(image, 4096, "SDHC/SDXC", pull=True)),
        ("display test (vts.run=display-test)", lambda: display_test(image)),
    ] + [(name, lambda name=name: fault_test(image, name)) for name in TESTS]
    failed = 0
    with ThreadPoolExecutor(max_workers=PARALLEL) as pool:
        running = {pool.submit(run): name for name, run in tests}
        for done in as_completed(running):
            missing, text = done.result()
            print(f"{'ok  ' if missing is None else 'FAIL'} {running[done]}", flush=True)
            if missing is not None:
                failed += 1
                print(f"  missing: {missing}")
                print("  " + text.replace("\n", "\n  "))
    print(f"{len(tests) - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
