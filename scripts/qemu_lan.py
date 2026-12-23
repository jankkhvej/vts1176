"""A small network for a kernel in QEMU: a DHCP and DNS server and an IPv6 router
that also ping.

QEMU sends each Ethernet frame as one UDP datagram on the loopback interface
(`-netdev dgram`), so nothing leaves this computer. Every frame from the
kernel is checked: lengths, and the checksums of IPv4, ICMP, ICMPv6 and UDP.

Imported by qemu-faults.py. Python 3, standard library only.
"""

import socket
import struct
import threading
import time

SERVER_MAC = bytes.fromhex("020000000001")
BROADCAST = b"\xff" * 6
# Addresses for documentation (RFC 5737).
SERVER = bytes([192, 0, 2, 1])
KERNEL = bytes([192, 0, 2, 15])
NAME = "host.example"
NAMED = bytes([192, 0, 2, 77])
# The same for IPv6 (RFC 3849).
PREFIX = bytes.fromhex("20010db800000000")
ROUTER = bytes.fromhex("fe800000000000000000000000000001")
SERVER6 = PREFIX + bytes(7) + b"\1"
NAMED6 = PREFIX + bytes(7) + b"\x77"
NOBODY = bytes(16)
ALL_HOSTS = bytes.fromhex("ff020000000000000000000000000001")
# Bytes in a ping. With 22 the reply is a multiple of 64 bytes, a full USB
# packet; 1472 fill the largest frame.
PING_SIZES = (0, 1, 22, 56, 470, 1000, 1471, 1472)
PING6_SIZES = (0, 1, 2, 56, 450, 1000, 1451, 1452)


def checksum(data: bytes) -> int:
    data += b"\0" * (len(data) % 2)
    total = sum(struct.unpack(f">{len(data) // 2}H", data))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return ~total & 0xFFFF


def ipv4(src: bytes, dst: bytes, protocol: int, payload: bytes) -> bytes:
    head = struct.pack(">BBHHHBBH", 0x45, 0, 20 + len(payload), 0, 0, 64, protocol, 0) + src + dst
    return head[:10] + struct.pack(">H", checksum(head)) + head[12:] + payload


def udp(src: bytes, dst: bytes, sport: int, dport: int, data: bytes) -> bytes:
    packet = struct.pack(">HHHH", sport, dport, 8 + len(data), 0) + data
    pseudo = src + dst + struct.pack(">HH", 17, len(packet))
    packet = packet[:6] + struct.pack(">H", checksum(pseudo + packet) or 0xFFFF) + packet[8:]
    return ipv4(src, dst, 17, packet)


def solicited_node(address: bytes) -> bytes:
    return bytes.fromhex("ff0200000000000000000001ff") + address[13:]


def group_mac(group: bytes) -> bytes:
    return b"\x33\x33" + group[12:]


def icmp6_sum(src: bytes, dst: bytes, packet: bytes) -> int:
    return checksum(src + dst + struct.pack(">II", len(packet), 58) + packet)


def icmp6(src: bytes, dst: bytes, packet: bytes) -> bytes:
    packet = packet[:2] + struct.pack(">H", icmp6_sum(src, dst, packet)) + packet[4:]
    return struct.pack(">IHBB", 6 << 28, len(packet), 58, 255) + src + dst + packet


class Lan:
    def __init__(self) -> None:
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.bind(("127.0.0.1", 0))
        self.socket.settimeout(0.05)
        # A free port for QEMU's side.
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.bind(("127.0.0.1", 0))
            self.qemu = s.getsockname()
        self.options = (
            "-netdev",
            "dgram,id=lan,local.type=inet,local.host=127.0.0.1,"
            f"local.port={self.qemu[1]},remote.type=inet,remote.host=127.0.0.1,"
            f"remote.port={self.socket.getsockname()[1]}",
        )
        self.errors: list[str] = []
        self.kernel_mac: bytes | None = None
        self.leased = False
        self.answered: dict[int, int] = dict.fromkeys(PING_SIZES, 0)
        self.answered6: dict[int, int] = dict.fromkeys(PING6_SIZES, 0)
        # IPv6: groups the kernel has reported, when it asked whether anyone has an
        # address, and the addresses it has answered for.
        self.groups: set[bytes] = set()
        self.probed: dict[bytes, float] = {}
        self.found: set[bytes] = set()
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self.run)

    def __enter__(self) -> "Lan":
        self.thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self.stop.set()
        self.thread.join()
        self.socket.close()

    def problem(self) -> str | None:
        """What went wrong on the network, if anything."""
        if self.errors:
            return f"good frames, got: {self.errors[0]}"
        silent = [size for size, count in self.answered.items() if count == 0]
        silent += [f"{size} (IPv6)" for size, count in self.answered6.items() if count == 0]
        return f"answers to pings of {silent} bytes" if silent else None

    def address6(self, prefix: bytes = PREFIX) -> bytes:
        """What the kernel makes of its hardware address."""
        mac = self.kernel_mac or bytes(6)
        return prefix + bytes([mac[0] ^ 2]) + mac[1:3] + b"\xff\xfe" + mac[3:]

    def send(self, dst: bytes, kind: int, payload: bytes) -> None:
        frame = dst + SERVER_MAC + struct.pack(">H", kind) + payload
        try:
            self.socket.sendto(frame.ljust(60, b"\0"), self.qemu)
        except OSError:
            pass  # QEMU is not up yet, or gone.

    def run(self) -> None:
        next_ping = 0.0
        count = 0
        while not self.stop.is_set():
            if self.leased and time.monotonic() >= next_ping:
                next_ping = time.monotonic() + 0.25  # The kernel answers 10 a second.
                self.ping(PING_SIZES[count % len(PING_SIZES)], count)
                self.ping6(PING6_SIZES[count % len(PING6_SIZES)], count)
                count += 1
            try:
                frame = self.socket.recv(2000)
            except OSError:
                continue
            try:
                self.receive(frame)
            except (AssertionError, IndexError, struct.error) as e:
                self.errors.append(f"{e or type(e).__name__} in {frame[:80].hex()}")

    def ping(self, size: int, number: int) -> None:
        data = bytes((i + size) % 251 for i in range(size))
        packet = struct.pack(">BBHHH", 8, 0, 0, size, number & 0xFFFF) + data
        packet = packet[:2] + struct.pack(">H", checksum(packet)) + packet[4:]
        self.send(self.kernel_mac or BROADCAST, 0x0800, ipv4(SERVER, KERNEL, 1, packet))

    def ping6(self, size: int, number: int) -> None:
        address = self.address6()
        if address not in self.found:
            # Who has it? This goes to its group, so it must be in the filter.
            to = solicited_node(address)
            ask = bytes([135]) + bytes(7) + address + b"\1\1" + SERVER_MAC
            self.send(group_mac(to), 0x86DD, icmp6(SERVER6, to, ask))
            return
        data = bytes((i + size) % 251 for i in range(size))
        packet = struct.pack(">BBHHH", 128, 0, 0, size, number & 0xFFFF) + data
        self.send(self.kernel_mac or BROADCAST, 0x86DD, icmp6(SERVER6, address, packet))

    def receive(self, frame: bytes) -> None:
        assert 60 <= len(frame) <= 1514, f"length {len(frame)}"
        kind = struct.unpack(">H", frame[12:14])[0]
        if kind == 0x0806:
            self.arp(frame[6:12], frame[14:42])
        elif kind == 0x0800:
            total = struct.unpack(">H", frame[16:18])[0]
            packet = frame[14:14 + total]
            assert frame[14] == 0x45 and len(packet) == total, "IPv4 length"
            assert checksum(packet[:20]) == 0, "IPv4 checksum"
            assert not any(frame[14 + total:]), "zeros after the packet"
            src, dst, payload = packet[12:16], packet[16:20], packet[20:]
            if packet[9] == 1:
                self.icmp(payload)
            elif packet[9] == 17:
                pseudo = src + dst + struct.pack(">HH", 17, len(payload))
                assert checksum(pseudo + payload) == 0, "UDP checksum"
                sport, dport = struct.unpack(">HH", payload[:4])
                if dport == 67:
                    self.dhcp(frame[6:12], payload[8:])
                elif dport == 53 and dst == SERVER:
                    self.dns(frame[6:12], src, sport, payload[8:])
        elif kind == 0x86DD:
            self.ipv6(frame)

    def ipv6(self, frame: bytes) -> None:
        length, following = struct.unpack(">HB", frame[18:21])
        src, dst, packet = frame[22:38], frame[38:54], frame[54:54 + length]
        assert frame[14] >> 4 == 6 and len(packet) == length, "IPv6 length"
        assert not any(frame[54 + length:]), "zeros after the packet"
        if dst[0] == 0xFF:
            assert frame[:6] == group_mac(dst), "hardware address of a group"
        if following == 0:
            # A router alert in front of a group report.
            assert packet[:8] == bytes.fromhex("3a00050200000100"), "router alert"
            packet = packet[8:]
        else:
            assert following == 58, f"IPv6 protocol {following}"
        assert icmp6_sum(src, dst, packet) == 0, "ICMPv6 checksum"
        if src != NOBODY:
            since = time.monotonic() - self.probed.get(src, float("inf"))
            assert since > 0.9, f"{src.hex()} used before it was checked"
        kind = packet[0]
        if kind == 143:
            for at in range(8, len(packet), 20):
                self.groups.add(packet[at + 4:at + 20])
        elif kind == 133:
            assert src[:2] == b"\xfe\x80" and packet[8:] == b"\1\1" + frame[6:12], "router solicitation"
            self.advertise()
        elif kind == 135:
            self.solicited(frame[6:12], src, dst, packet)
        elif kind == 136:
            assert packet[24:] == b"\2\1" + frame[6:12], "neighbour advertisement"
            self.found.add(packet[8:24])
        elif kind == 129:
            size = struct.unpack(">H", packet[4:6])[0]
            data = bytes((i + size) % 251 for i in range(size))
            assert packet[8:] == data, f"IPv6 ping of {size}"
            self.answered6[size] += 1

    def advertise(self) -> None:
        packet = bytes([134, 0, 0, 0, 64, 0]) + struct.pack(">HII", 1800, 0, 0)
        packet += b"\1\1" + SERVER_MAC
        packet += b"\3\4\x40\xc0" + struct.pack(">III", 7200, 3600, 0) + PREFIX + bytes(8)
        packet += b"\x19\3\0\0" + struct.pack(">I", 1800) + SERVER6
        self.send(group_mac(ALL_HOSTS), 0x86DD, icmp6(ROUTER, ALL_HOSTS, packet))

    def solicited(self, mac: bytes, src: bytes, dst: bytes, packet: bytes) -> None:
        target = packet[8:24]
        if src == NOBODY:
            # Is it free? The group must be known to a switch by now.
            assert dst == solicited_node(target) and dst in self.groups, "group of a probe"
            assert packet[24:26] == b"\x0e\1" and len(packet) == 32, "options of a probe"
            self.probed[target] = time.monotonic()
        elif target in (SERVER6, ROUTER):
            answer = bytes([136, 0, 0, 0, 0xE0, 0, 0, 0]) + target + b"\2\1" + SERVER_MAC
            self.send(mac, 0x86DD, icmp6(target, src, answer))

    def arp(self, mac: bytes, packet: bytes) -> None:
        assert packet[:6] == bytes.fromhex("000108000604"), "ARP header"
        if packet[7] == 1 and packet[24:28] == SERVER:
            answer = packet[:7] + b"\2" + SERVER_MAC + SERVER + packet[8:18]
            self.send(mac, 0x0806, answer)

    def icmp(self, packet: bytes) -> None:
        assert checksum(packet) == 0, "ICMP checksum"
        if packet[0] == 0:
            size = struct.unpack(">H", packet[4:6])[0]
            assert packet[8:] == bytes((i + size) % 251 for i in range(size)), f"ping of {size}"
            self.answered[size] += 1

    def dhcp(self, mac: bytes, request: bytes) -> None:
        assert request[:4] == bytes([1, 1, 6, 0]) and request[28:34] == mac, "DHCP header"
        assert request[236:240] == bytes([99, 130, 83, 99]), "DHCP cookie"
        options, at = {}, 240
        while request[at] != 255:
            length = request[at + 1]
            options[request[at]] = request[at + 2:at + 2 + length]
            at += 2 + length
        kind = options[53]
        assert kind in (b"\1", b"\3"), f"DHCP message {kind!r}"
        if kind == b"\3":
            assert options.get(50, request[12:16]) == KERNEL, "DHCP address asked for"
        answer = bytes([2, 1, 6, 0]) + request[4:8] + bytes(8) + KERNEL + bytes(8)
        answer += mac.ljust(16, b"\0") + bytes(192) + request[236:240]
        for code, value in (
            (53, b"\2" if kind == b"\1" else b"\5"), (54, SERVER), (51, struct.pack(">I", 3600)),
            (1, bytes([255, 255, 255, 0])), (3, SERVER), (6, SERVER),
        ):
            answer += bytes([code, len(value)]) + value
        self.send(mac, 0x0800, udp(SERVER, KERNEL, 67, 68, answer + b"\xff"))
        if kind == b"\3":
            self.kernel_mac = mac
            self.leased = True

    def dns(self, mac: bytes, src: bytes, port: int, query: bytes) -> None:
        name = b"".join(bytes([len(p)]) + p.encode() for p in NAME.split(".")) + b"\0"
        head = struct.pack(">5H", 0x0100, 1, 0, 0, 0) + name
        assert query[2:-4] == head and query[-4:] in (b"\0\1\0\1", b"\0\x1c\0\1"), "DNS query"
        kind, address = (1, NAMED) if query[-3] == 1 else (28, NAMED6)
        answer = query[:2] + struct.pack(">5H", 0x8180, 1, 1, 0, 0) + query[12:]
        answer += b"\xc0\x0c" + struct.pack(">HHIH", kind, 1, 60, len(address)) + address
        self.send(mac, 0x0800, udp(SERVER, src, 53, port, answer))
