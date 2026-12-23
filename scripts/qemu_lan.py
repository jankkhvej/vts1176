"""A small network for a kernel in QEMU: a DHCP and DNS server that also pings.

QEMU sends each Ethernet frame as one UDP datagram on the loopback interface
(`-netdev dgram`), so nothing leaves this computer. Every frame from the
kernel is checked: lengths, IPv4, ICMP and UDP checksums.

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
# Bytes in a ping. With 22 the reply is a multiple of 64 bytes, a full USB
# packet; 1472 fill the largest frame.
PING_SIZES = (0, 1, 22, 56, 470, 1000, 1471, 1472)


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
        return f"answers to pings of {silent} bytes" if silent else None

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
                next_ping = time.monotonic() + 0.1
                self.ping(PING_SIZES[count % len(PING_SIZES)], count)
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
        # The kernel also reports its IPv6 groups (0x86dd); nobody answers.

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
        assert query[2:] == struct.pack(">5H", 0x0100, 1, 0, 0, 0) + name + b"\0\1\0\1", "DNS query"
        answer = query[:2] + struct.pack(">5H", 0x8180, 1, 1, 0, 0) + query[12:]
        answer += b"\xc0\x0c" + struct.pack(">HHIH", 1, 1, 60, 4) + NAMED
        self.send(mac, 0x0800, udp(SERVER, src, 53, port, answer))
