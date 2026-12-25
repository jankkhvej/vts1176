# vts-xarxa

A cut-down copy of [xarxa](https://github.com/embassy-rs/xarxa) 0.15.0, a
TCP/IP stack for embedded systems, and of its driver interface `xarxa-driver`
0.2.0. Both are under the 0BSD licence (`LICENSE-0BSD.txt`). xarxa grew out of
[smoltcp](https://github.com/smoltcp-rs/smoltcp).

What it does here: Ethernet and bare IP interfaces, ARP and neighbor discovery,
IPv4 and IPv6, SLAAC, IGMP and MLD, a DHCPv4 client, UDP, TCP clients with
CUBIC and selective acknowledgements, a DNS client, answers to pings, and ICMP
errors passed on to the sockets.

## Changes from upstream

- Code behind features that VTS1176 does not use is removed, and what is left no
  longer depends on features: 6LoWPAN and IEEE 802.15.4, raw sockets, TCP
  listeners, TCP timestamps, Reno, the DHCP server, raw DHCP options, host
  names, multicast DNS, IP fragmentation and reassembly, loopback, sockets bound
  to an interface, packet metadata, `async`, `defmt`, `serde`, the packet log
  and the drivers for PC systems.
- `xarxa-driver` is the module `driver`.
- `alloc` is always on. `StaticPool` needs a processor with atomic operations.
- No `heapless`: bounded lists are `alloc` collections with a limit.
- No `byteorder`: `src/byteorder.rs` has the eight functions that were used.
- No `document-features`, which only made documentation.
- Duplicate address detection (RFC 4862, 5.4) with `Iface::set_dad`, in
  `src/iface/dad.rs`. Probes of other hosts for our addresses are answered.
- DNS servers from router advertisements (RFC 8106):
  `Iface::slaac_dns_servers`.
- One router advertisement can not cut the lifetime of an address below two hours
  (RFC 4862, 5.5.3).
- Path MTU discovery for TCP (RFC 1191, RFC 8201): `src/tcp/path_mtu.rs`,
  `tests/path_mtu.rs`. Upstream only reported that a packet was too big.
- At most 10 answers per second of each kind to packets that anybody can send:
  echo replies, ICMP errors, ARP replies with neighbor advertisements, and TCP
  resets (`src/limit.rs`, `tests/limits.rs`).
- All random numbers can come from a source of the user's (`Stack::with_random`).
  Upstream has only a simple generator: two DHCP messages, which are broadcast,
  are enough to compute all later ports, ids and sequence numbers.
- The DNS client takes a new port for each lookup, a new id for each server, and
  answers only from the server that was asked last.
- CUBIC calculates with whole numbers. The ARM1176's floating point unit needs
  support code for some values, which the kernel does not have.
- Local ports come from 1024 and up (RFC 6056, 3.2), upstream's from 49152.
- No build script: the limits in `src/config.rs` are constants.
- The tests of the parts that stay are kept, except seven tests of the whole
  stack that need raw sockets. They use the stack's own generator instead of
  `rand`.

Bugs fixed in the code that stays:

- A connection in LAST-ACK with data still to send ignored window updates, so it
  hung when the peer had shut its window.
- With `alloc`, router advertisements could fill the memory: the tables of
  prefixes, routers, addresses and routes had no limit. They have one now. Full
  tables give up expired and deprecated entries first.
- Any TCP reset inside the window closed the connection. One that is not exact
  now gets a challenge ACK, and so does a SYN (RFC 5961, 3.2 and 4.2).
- DHCP acknowledgements and refusals were taken at any time and from any server.
  Now only while a request is out, and until T2 only from the server of the lease.
- A neighbor solicitation for somebody else's address filled the neighbor cache.
- "No such name" was taken from a DNS answer without looking at its question.
- The DNS client took answers from any host that sends from port 5353.
- A DNS answer with a malformed alias spoiled the query that is sent again.
- A DNS query failed for good if there was no address to send it from at the moment.

`tests/spoofing.rs` has the tests for packets with a false sender, and
`tests/broken_packets.rs` sends broken and hostile packets to the whole stack.

Changes to lines that stay are marked "Modified for VTS1176".
