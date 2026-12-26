# 20. From a frame to a packet

The terminal talks to the world through a network cable. What arrives there are separate lumps of bytes, sent by anybody on the network, in any order, some of them damaged or hostile. This chapter follows such a lump from the Ethernet chip through the program, and shows how the terminal gets an address and finds its host. If this part fails, there is no login. If it is careless, a stranger on the same network can stop the terminal.

**You need:** [chapter 4](04-rust-to-read.md) (ownership, `Drop`), [chapter 5](05-rust-without-a-system.md) (unsafe, statics), [chapter 11](11-main-loop.md) (budgets) and [chapter 16b](16b-ethernet-over-usb.md) (how a frame comes out of the chip). **Code:** [`crates/vts-kernel/src/net.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/net.rs), [`crates/vts-xarxa`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/README.md).

## The question

A frame of 1,000 bytes has arrived. Who owns it now, who may keep it, and how is it guaranteed that there is always room for the next one, even when somebody sends thousands of useless frames?

## The idea

### Envelopes in envelopes

You want to send a letter to a person in a large company abroad. You put it into an envelope with the person's room number. That goes into an envelope with the company's postal address. The van that drives it to the sorting office only looks at a label for this one trip. Each layer reads its own envelope and does not care what is inside.

A network does the same with *headers*, a few bytes in front of the content:

| Layer | Its address | Means | Reaches |
| --- | --- | --- | --- |
| Ethernet | *hardware address*, 6 bytes | one network adapter | the same cable or switch |
| IP | *IP address*, 4 or 16 bytes | one computer | the whole Internet |
| TCP or UDP | *port*, 2 bytes | one program or connection in that computer | inside the computer |

The unit on the cable is a *frame*. The unit of IP is a *packet*. The unit of TCP is a *segment*.

Here is a worked example with this terminal's numbers. You press `a`, and the session is open. One byte becomes:

| Added by | What | Bytes so far |
| --- | --- | --- |
| the key | `a` | 1 |
| SSH | header of the message, padding, check value ([chapter 22](22-ssh.md)) | 36 |
| TCP | header of 20 bytes | 56 |
| IPv4 | header of 20 bytes | 76 |
| Ethernet | header of 14 bytes | 90 |

So 90 bytes travel for one letter. For a screen full of text the relation is much better, because a frame can carry 1,500 bytes behind its Ethernet header.

### Three jobs before the first letter

A frame can only be sent if several questions have been answered. The diagram shows them in order.

```mermaid
flowchart TD
  a["Who am I?<br/>(DHCP or IPv6<br/>autoconfiguration)"] --> b["Where is the<br/>name server?<br/>(comes with<br/>the address)"]
  b --> c["Which IP<br/>address has<br/>the host?<br/>(DNS)"]
  c --> d["Which adapter<br/>is next on<br/>the way?<br/>(ARP or<br/>neighbour<br/>discovery)"]
  d --> e["TCP connection<br/>(chapter 20b)"]
```

The *network stack* is the code that does all this. On a laptop it is a part of the operating system. Here it is the crate `vts-xarxa`, a cut-down copy of the library [xarxa](https://github.com/embassy-rs/xarxa).

## A frame arrives

The USB driver has a frame in its buffer. The function `Network::run` in the kernel picks it up:

[`crates/vts-kernel/src/net.rs`, lines 314 to 331](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/net.rs#L314-L331)

```rust
let mut left = FRAMES;
loop {
    let mut taken = 0;
    {
        let mut q = self.queues.borrow_mut();
        while taken < left && !q.empty.is_empty() && timer::now() < end {
            let Some(frame) = host.receive(usb) else {
                break;
            };
            taken += 1;
            if let Some(mut buf) = q.empty.pop() {
                buf.set_len(frame.len());
                buf.copy_from_slice(frame);
                q.received.push_back(buf);
            }
        }
    }
    left -= taken;
```

What to notice:

- `host.receive(usb)` *lends* the frame. It is still in the buffer of the USB controller, and the loan ends with this turn of the loop. The driver can start the next transfer only after that ([chapter 15b](15b-usb-controller.md#rust-note-a-borrow-that-guards-hardware)).
- `q.empty.pop()` takes an empty packet buffer. `copy_from_slice` copies the frame into it. It is the only copy on the way to TCP. From now on the frame belongs to the program.
- The loop has three limits: 32 frames for each call (`left`), the number of empty buffers, and the time. If one of them is reached, the remaining frames wait in the USB buffer and in the Ethernet chip. When the chip's memory is full too, the chip throws frames away, and the processor spends no time on them.

Then the stack is asked to work, SSH gets its turn, and one frame goes out:

[`crates/vts-kernel/src/net.rs`, lines 332 to 352](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/net.rs#L332-L352)

```rust
let now = timer::now();
if taken > 0 || due || now >= self.next_poll {
    self.next_poll = net.poll(now, self.lookup, log);
    due = false;
    if let Some(ssh) = &mut self.ssh
        && net.ssh(ssh, random, link, end, log)
    {
        // Sent at once, and the session goes on.
        self.next_poll = net.poll(now, self.lookup, log).min(now);
    }
}
host.set_groups(self.queues.borrow().groups);
// The adapter takes one frame at a time. Room in the queue lets
// the stack go on.
let mut q = self.queues.borrow_mut();
if let Some(frame) = q.to_send.front()
    && host.send(now, frame, usb)
{
    due = q.to_send.len() == QUEUE;
    q.to_send.pop_front();
}
```

- If the SSH session has done something, the stack is called a second time at once. So a key press can leave in this round of the loop, and need not wait for the next.
- The adapter takes one frame at a time. `front()` only looks at the first frame in the queue. It is removed after `host.send` has answered `true`. A busy adapter therefore costs nothing but a later try.

### Rust note: two owners and a pair of braces

**Looks like** a pair of braces too many, around the loop that takes frames in.

**Really is** the end of a loan. The queues have two owners: the kernel, and the stack, which reaches them through its driver. They share them as `Rc<RefCell<Queues>>`. [Chapter 13](13-escape-sequences-and-grid.md#rust-note-two-owners-and-a-late-check) introduced this pair: `Rc` counts the owners, and `RefCell` checks the rule "one writer or many readers" while the program runs. `q` is the writer's loan. It must be over before `net.poll`, because the stack will borrow the same queues. A `RefCell` loan ends when `q` is dropped, and that is at the closing brace.

**Without it** the program would compile. The first call of `net.poll` would then find the queues lent out, and that is a panic: a restart of the board. A small model of this function, built with the project's compiler, does exactly that: with the braces it runs, and without them it stops with `RefCell already borrowed`. This is the price of moving the check from the compiler to the running program.

**Also used in** the terminal engine, for the same reason. In the network code there is this one `RefCell`, and each of its loans is a few lines long.

## The border to the stack

The stack knows no USB. It asks for frames through a trait, [`Driver`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/driver/mod.rs#L199-L316), and the kernel's type `Port` answers:

[`crates/vts-kernel/src/net.rs`, lines 86 to 100](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/net.rs#L86-L100)

```rust
fn rx_wanted(&mut self) -> RxWanted {
    let q = self.0.borrow();
    RxWanted {
        count: QUEUE - (q.empty.len() + q.received.len()).min(QUEUE),
        starved: q.empty.is_empty(),
    }
}

fn rx_give(&mut self, buf: DriverBuf) {
    self.0.borrow_mut().empty.push(buf);
}

fn receive(&mut self) -> Option<DriverBuf> {
    self.0.borrow_mut().received.pop_front()
}
```

`rx_wanted` says how many empty buffers the adapter's side would like to have, 8 in all. `starved` means: I have none left, so I cannot receive anything. `rx_give` hands a buffer over, and `receive` hands it back with a frame in it.

The other direction:

[`crates/vts-kernel/src/net.rs`, lines 107 to 119](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/net.rs#L107-L119)

```rust
fn transmit(&mut self, mut buf: DriverBuf) -> Result<(), DriverBuf> {
    if !self.can_transmit() {
        return Err(buf);
    }
    let len = buf.len();
    if len < SHORTEST {
        // Buffers are used again: the filling must not show old data.
        buf.set_len(SHORTEST);
        buf[len..].fill(0);
    }
    self.0.borrow_mut().to_send.push_back(buf);
    Ok(())
}
```

Look at the types. `transmit` takes a `DriverBuf` by value, so the stack gives the packet away. If the queue is full, it gets it back in the `Err`. Nobody can forget to say who owns the packet now, and nobody can use it twice.

The lines about `SHORTEST` are a small matter of security. An Ethernet frame has at least 60 bytes, so short ones are filled up. The buffer has been used before, and an old packet may still stand in it. Without `fill(0)` up to 18 bytes of an older packet would go out on the cable.

## The life of a packet buffer

There are 64 buffers of 1,514 bytes. They are a static, reserved when the program is linked, so they cannot run out through somebody else's use of the heap. `TakeOnce` hands them to the stack ([chapter 5](05-rust-without-a-system.md#a-value-that-is-handed-out-once)). The diagram shows what can happen to one of them.

```mermaid
stateDiagram-v2
  state "free in the pool" as free
  state "empty, waits for a frame" as empty
  state "received" as received
  state "in the stack" as stack
  state "parked, waits for an address" as parked
  state "in the queue to send" as send
  [*] --> free
  free --> empty: rx_give
  empty --> received: frame copied in
  received --> stack: receive
  stack --> free: dropped
  stack --> send: turned into the answer
  free --> stack: allocated for a new packet
  stack --> parked: next adapter unknown
  parked --> send: address found
  send --> free: sent, dropped
```

A buffer is represented by a `DriverBuf`. It is one pointer, and whoever has it owns the packet. There is no counter of users and no lock. When the owner goes away, this runs:

[`crates/vts-xarxa/src/driver/buf.rs`, lines 236 to 244](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/driver/buf.rs#L236-L244)

```rust
impl Drop for DriverBuf {
    #[inline(never)] // helps code size
    fn drop(&mut self) {
        let free = self.raw().free;
        // SAFETY: `from_raw` was given this `RawDriverBuf`, and the buffer is never used
        // again.
        unsafe { free(self.raw) }
    }
}
```

`free` is a field that contains the address of a function. The pool wrote it there when it handed the buffer out. So a buffer knows its own way home, and the code that drops it need not know which pool it came from. The function clears one flag, and the buffer can be used again.

Think of what this replaces. The stack has dozens of places where a packet turns out to be damaged, unwanted or finished. Each is a plain `return`. In a language with manual memory each would need a call of `free`, and one forgotten call would lose a buffer for ever. After 64 such packets the network would be dead.

| The unsafe code of `DriverBuf` | |
| --- | --- |
| The promise | the pointer is valid, and nobody else uses this buffer |
| Who keeps it | the pool: it gives each buffer to one owner and marks it as used |
| The safe boundary | the methods of `DriverBuf`, which check every length |

### Headers without moving the content

A buffer has free space in front of its content, the *headroom*:

```text
| headroom | content | free space behind |
```

When a packet comes in, each layer reads its header and moves the start of the content behind it. When a packet goes out, it works the other way round:

[`crates/vts-xarxa/src/driver/buf.rs`, lines 173 to 193](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/driver/buf.rs#L173-L193)

```rust
/// Grow the payload at the front by `n` bytes, taking them from the headroom.
///
/// # Panics
/// Panics if `n > headroom`.
pub fn push_front(&mut self, n: usize) {
    assert!(n <= self.headroom());
    let raw = self.raw_mut();
    raw.headroom -= n;
    raw.len += n;
}

/// Shrink the payload at the front by `n` bytes, returning them to the headroom.
///
/// # Panics
/// Panics if `n > len`.
pub fn pull_front(&mut self, n: usize) {
    assert!(n <= self.len());
    let raw = self.raw_mut();
    raw.headroom += n;
    raw.len -= n;
}
```

`push_front(20)` makes the content 20 bytes longer at its front, and the IP header is written there. The payload stays where it is. The two `assert!` lines are the reason why the pointer arithmetic inside is safe: `headroom` and `len` can never point outside the buffer.

Follow a ping, the packet that asks "are you there?". The answer is the same packet with another type and with sender and receiver exchanged. So the stack changes it in place:

[`crates/vts-xarxa/src/stack.rs`, lines 1408 to 1436](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/stack.rs#L1408-L1436)

```rust
    // The reply is the request with the message type changed: ident, seq
    // and payload stay put. Reuse the incoming buffer instead of
    // allocating one and copying the payload over.
    if !buf.ensure_headroom(route.ip_headroom + IPV4_HEADER_LEN) {
        trace!("icmpv4: not enough headroom for echo reply");
        return;
    }
    if !self.inner.limits.take(Answer::Echo) {
        return;
    }
    buf.set_meta(crate::driver::PacketMeta::default());
    {
        let mut reply_icmp = Icmpv4Packet::new_unchecked(&mut buf);
        reply_icmp.set_msg_type(Icmpv4Message::EchoReply);
        if !checksum_caps.icmpv4.tx {
            reply_icmp.fill_checksum();
        // ...
    }
    self.transmit_reply(
        &route,
        buf,
        IpAddr::V4(reply_src),
        IpAddr::V4(src_addr),
        IpProtocol::Icmp,
        64,
    );
}
```

No buffer is allocated, and nothing is copied. An answer to a stranger costs no memory beyond the buffer in which the question came. The line with `limits` decides whether there is an answer; [chapter 20b](20b-tcp.md#floods) returns to it.

### Rust note: a `dyn` made by hand

**Looks like** pointers without a type, and functions stored in fields:

[`crates/vts-xarxa/src/buffers.rs`, lines 101 to 107](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/buffers.rs#L101-L107)

```rust
/// A type-erased reference to a [`Pool`], without a vtable.
#[derive(Clone, Copy)]
struct PoolRef {
    pool: NonNull<()>,
    alloc: unsafe fn(NonNull<()>) -> Option<DriverBuf>,
    has_free: unsafe fn(NonNull<()>, usize) -> bool,
}
```

**Really is** what the compiler does for `&dyn Pool`, written out. The stack should work with a pool of any size, and the size is a part of the pool's type: `StaticPool<1514, 64>`. If the stack had a type parameter for it, so would every function that touches the stack. Instead the type is *erased*. `NonNull<()>` is an address that is never 0, and `()` says that nothing is known about what is there. The type is remembered in another place:

[`crates/vts-xarxa/src/buffers.rs`, lines 114 to 134](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/buffers.rs#L114-L134)

```rust
impl PoolRef {
    fn new<P: Pool + 'static>(pool: &'static P) -> Self {
        /// SAFETY: `pool` must point to a `P` that lives for `'static`.
        unsafe fn alloc<P: Pool + 'static>(pool: NonNull<()>) -> Option<DriverBuf> {
            // SAFETY: it does, says the caller.
            let pool: &'static P = unsafe { pool.cast::<P>().as_ref() };
            pool.alloc()
        }
        // ...

        Self {
            pool: NonNull::from(pool).cast(),
            alloc: alloc::<P>,
            has_free: has_free::<P>,
        }
    }
```

`alloc::<P>` is a generic function, and the compiler writes a version for the real `P`. That version casts the address back to a `P`. Its own address goes into the field. So the knowledge about the type sits in the machine code to which the field points.

The promise is that address and functions belong to the same type. `new` keeps it, since it makes all three from one `&'static P`. The fields are private, so nobody else can mix them.

**Without it** a `&'static dyn Pool` would do the same job with the compiler's own table. The source does not say why the authors chose the longer way.

**Also used in** `RawDriverBuf`, whose field `free` is the same idea with one function.

### Room for the next frame

Some packets have to wait. A packet for a new neighbour is parked until the neighbour's address is known. Others wait in the queue of a UDP socket. Now imagine that such packets had taken all 64 buffers. The answers for which they wait arrive, and there is no buffer to receive them. Everybody waits for everybody: a *deadlock*.

The stack has a rule against it. A packet may wait only if some buffers remain free: one for each adapter that has none to receive into, and one more to send a question. The rule is in one function:

[`crates/vts-xarxa/src/buffers.rs`, lines 232 to 238](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/buffers.rs#L232-L238)

```rust
pub(crate) fn keep(&self, buf: DriverBuf) -> Result<Buf, DriverBuf> {
    debug_assert!(self.owns(&buf), "packet buffer from another stack's pool");
    if !self.pool.has_free(self.reserve()) {
        return Err(buf);
    }
    Ok(Buf(buf))
}
```

The result is a `Buf`, and it differs from a `DriverBuf` only in its name. The queues in the stack store only `Buf`. And only the module `buffers` can make one. So a programmer cannot put a packet into a queue without this check: the types do not fit. This is the newtype pattern of [chapter 4](04-rust-to-read.md#a-name-around-one-value), used as a stamp: "this one has been checked".

## One poll

The stack has no thread and no clock. It works when it is called:

```rust
let next = stack.poll(now);   // in short form, not in the project
```

It looks at all frames, runs all timers whose time has come, sends what has to be sent, and returns the moment at which it would like to be called again. The kernel stores that moment. This is the pattern of the whole program: nothing waits, and everybody says when they are next needed.

For each frame the first decision is here:

[`crates/vts-xarxa/src/stack.rs`, lines 1101 to 1126](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/stack.rs#L1101-L1126)

```rust
fn process_ethernet(&mut self, iface: IfaceHandle, mut buf: DriverBuf, now: Instant) {
    let eth_frame = check!(EthernetFrame::new_checked(&mut buf));

    let Some(link_dst) = accept_ethernet(self.ifaces.get(iface.index()), eth_frame.dst_addr()) else {
        return;
    };

    let src_addr = eth_frame.src_addr();
    let ethertype = eth_frame.ethertype();

    // ...

    buf.pull_front(ETHERNET_HEADER_LEN);

    match ethertype {
        EthernetProtocol::Arp => self.inner.process_arp(self.ifaces.get_mut(iface.index()), buf, now),
        EthernetProtocol::Ipv4 => self.process_ipv4(iface, Some(src_addr), link_dst, buf, now),
        EthernetProtocol::Ipv6 => {
            self.process_ipv6(iface, Some(HardwareAddress::Ethernet(src_addr)), link_dst, buf, now)
        }
        // Drop all other traffic.
        _ => {}
    }
}
```

- `check!` is a macro: if the frame is too short for its header, leave the function. `buf` goes out of scope and is free again.
- `accept_ethernet` drops frames that are addressed to somebody else.
- `match` sends the packet to one of three functions. Each of them takes `buf` by value, so the packet moves on. In the last arm nothing takes it, and it ends there.

The functions for IP go on in the same way. This is thrown away without an answer:

| What | Why |
| --- | --- |
| IPv4 with a wrong checksum | damaged on the way |
| IPv4 packets in pieces | the fork has no code to put them together |
| packets from impossible senders, for example a broadcast address | an answer would go to everybody |
| neighbour messages of IPv6 with a *hop limit* other than 255 | see below |

The last row is a neat trick of the IPv6 standard. Each router on the way lowers the hop limit by 1, and 255 is the highest value. So a packet that arrives with 255 cannot have passed any router. It comes from this very network. The test costs one comparison: [`hop_limit == 0xff`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/stack.rs#L1700).

## Who is next on the way

Suppose the terminal has the address 192.0.2.10 and wants to reach 192.0.2.1. For the frame it needs a hardware address. IPv4 asks everybody on the cable with *ARP*, the Address Resolution Protocol: "Who has 192.0.2.1? Tell 192.0.2.10." The owner answers with its hardware address ([RFC 826](https://www.rfc-editor.org/rfc/rfc826.txt)). IPv6 has the same in another form, *neighbour discovery*.

The answer is kept in a table with 8 places, [`State`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/neighbor.rs#L27-L56) for each:

```mermaid
stateDiagram-v2
  [*] --> Started: a packet needs this neighbour, first question
  Started --> Incomplete: timer set
  Incomplete --> Incomplete: asked again after 1 s
  Incomplete --> [*]: no answer to 3 questions
  Incomplete --> Reachable: answer
  Reachable --> Stale: after 60 s
  Stale --> Reachable: a sign of life
  Stale --> Started: needed again
```

While an entry is `Incomplete`, one packet can be parked in it. A second one for the same neighbour is refused, and TCP sends it again later.

Neither ARP nor neighbour discovery can prove anything. A hostile computer on the same network can claim to be the router. The stack makes it a little harder. It adds a neighbour from an ARP packet only if the packet was meant for the terminal, and it ignores IPv6 answers about neighbours that are not in its table. But it cannot prevent it: a false ARP answer that is sent to the terminal is believed. Keep this in mind, since the same will be said of DHCP and DNS. The protection comes later, from SSH.

## Getting an address

### DHCP

With IPv4, a server on the network lends addresses. The protocol is *DHCP*, and the conversation has four messages ([RFC 2131, section 3.1](https://www.rfc-editor.org/rfc/rfc2131.txt)):

```mermaid
sequenceDiagram
  participant T as Terminal
  participant S as DHCP server
  T->>S: DISCOVER to everybody: is there a server?
  S->>T: OFFER: you could have 192.0.2.10
  T->>S: REQUEST: I would like that one
  S->>T: ACK: yours for one hour, router and DNS server are these
  Note over T: after half of the time
  T->>S: REQUEST directly to the server
  S->>T: ACK: another hour
```

The client is [an enum with four states](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/iface/dhcpv4.rs#L145-L155): `Init`, `Discovering`, `Requesting`, `Renewing`. Only the last one contains a lease, that is, an address with an end. If the server does not answer a renewal, the client asks all servers after 7/8 of the time. When the time is over, the address is given up.

The original library accepted an ACK at any time and from any server. A stranger could have sent one, and the terminal would have taken a new address and a new router in the middle of a session. The fork accepts it [only while it has asked](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/iface/dhcpv4.rs#L510-L522), and only from the server that it has asked. (After 7/8 of the time it asks all servers, and then any of them may answer.) The first DISCOVER is still a question to everybody. A false server that answers faster than the real one wins. Nothing in DHCP can prevent this.

### IPv6: an address of one's own making

With IPv6 no lender is needed. The router announces from time to time: "this network is 2001:db8::/64". These are the first 64 bits. The terminal adds 64 bits made from its hardware address. This is *stateless address autoconfiguration* ([RFC 4862](https://www.rfc-editor.org/rfc/rfc4862.txt)). It is practical, and it means that the second half of the address is the same in every network. Whoever sees it in two places knows that it is the same device.

Before the terminal uses such an address, it asks whether somebody else has it. This is *duplicate address detection*. Each address is in one of these states:

```mermaid
stateDiagram-v2
  [*] --> New
  New --> Waiting: random delay, up to 1 s
  Waiting --> Due
  Due --> Probed: question sent
  Probed --> Assigned: 1 s of silence
  Probed --> Duplicate: somebody has it
```

A sign that somebody else has the address leads to `Duplicate` from the earlier states, too.

Two details in [`dad.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/iface/dad.rs#L50-L74) show how such code is written with care. Silence only counts while the cable is plugged in, for a dead cable is always silent. And the question contains a random number. If a faulty switch sends our own question back to us, we recognise it, and do not take ourselves for the other owner.

One more rule is about attacks. A router can also say "this prefix is valid for 0 seconds". If that were believed, one forged packet would take the address away and end the session. The standard has a [two-hour rule](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/iface/slaac.rs#L118-L128): an announcement cannot shorten the remaining time below two hours ([RFC 4862, section 5.5.3](https://www.rfc-editor.org/rfc/rfc4862.txt)).

## From a name to an address

`terminal.toml` contains a name such as `server.example`. *DNS*, the Domain Name System, turns it into an address. The terminal sends one packet to the name server, and one comes back. The kernel asks for an IPv4 address first, and for an IPv6 address if there is none.

The answer is not signed. Suppose somebody can send packets to the terminal but cannot see its questions. They send a stream of false answers: "server.example is at my address". To be believed, a false answer must arrive first and must fit the question. So the defence is to have many things that must fit:

| Must match | Possibilities |
| --- | --- |
| the *id*, a random number in the question | 65,536 |
| our port, new and random for each lookup | about 64,500 |
| the address of the server that was asked | often known to the attacker |
| the question itself, repeated in the answer | often known to the attacker |

With the id alone, 65,536 packets cover every possibility. With both numbers there are about 4 billion combinations ([RFC 5452, section 9.2](https://www.rfc-editor.org/rfc/rfc5452.txt) demands both). The original library kept one port for ever. The fork changes it:

[`crates/vts-xarxa/src/dns.rs`, lines 255 to 263](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/dns.rs#L255-L263)

```rust
let txid = stack.inner.rand.rand_u16();
// Modified for VTS1176: upstream keeps one port for ever, and whoever finds
// it has only the id left to guess (RFC 5452 §9.2).
if !self.is_pending() {
    let mut socket = stack.udp_socket(self.socket);
    socket.close();
    // Can only fail if the whole ephemeral range is taken.
    unwrap!(socket.bind(0, ListenSocketAddr::UNSPECIFIED));
}
```

An answer with a wrong id or from another server is [passed over](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/dns.rs#L385-L404), and the client goes on waiting for the right one.

Whoever can *read* the question need not guess. Against them only SSH helps. The next chapters show how: the host has to prove who it is, whatever address it was found at.

### Where the random numbers come from

Ports and ids protect only if nobody can predict them. The library had a small generator of its own. The project found that [two DHCP messages were enough](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/README.md) to compute all later numbers, and DHCP messages go to everybody. So the kernel gives the stack another source:

[`crates/vts-kernel/src/net.rs`, lines 245 to 264](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/net.rs#L245-L264)

```rust
fn start(&mut self, random: &mut Random) {
    let Ok(mut generator) = random.generator() else {
        return;
    };
    let numbers = move || {
        let mut number = [0; 4];
        generator.fill(&mut number);
        u32::from_le_bytes(number)
    };
    // ...
    let mut stack = Stack::with_random(pool, Box::new(numbers));
    let port = Box::new(Port(Rc::clone(&self.queues)));
    let Ok(iface) = stack.add_iface(port) else {
        let _ = write!(console::Log, "network: off, the stack refused it\r\n");
        self.off = Some(Trouble::NoAnswer);
        return;
    };
```

`random.generator()` makes a cryptographic generator ([chapter 21b](21b-secrets-and-randomness.md)). `move` puts it into the closure `numbers`. From then on the closure owns it, and nobody else can use it. The stack receives a box with "something that returns a number", and knows nothing about cryptography.

The first lines have another effect. As long as there are no random numbers, `start` returns without doing anything. The terminal would rather have no network than a predictable one.

## Why it is done this way

**Why a fork?** The library does more than is needed, for example fragments, listening for connections, and asynchronous use. It also did less in some places: no duplicate address detection, no limit for answers. The [README](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/README.md) lists each change and each repaired mistake.

**Why a queue of 8 and not of 64?** A longer queue takes buffers away from the rest of the stack, and the Ethernet chip has a memory of its own for bursts.

**Why copy the frame at all?** The buffer of the USB controller must be free for the next transfer. One copy of 1,500 bytes is cheaper than a rule about who may hold the controller's memory for how long.

**What is absent:** the terminal cannot be used as a router, has no firewall, and has no setting that opens a port to callers.

## Common misreadings

**"The network is a stream of bytes."** That is what TCP makes of it, in the next chapter. Down here there are single packets that can be lost, doubled or swapped.

**"An IP address identifies the host."** It says where to send a packet. Who answers is another question, and nothing in this chapter can decide it.

**"A packet that is thrown away is an error."** Some frames go to everybody on the network and concern only one, and a hostile computer can send as many useless ones as it likes. To drop them quickly is a feature.

## In larger systems

A desktop system lets the adapter write frames directly into the memory of the system, and an interrupt tells when. Packets are shared between layers with counters, and many processors work at once. The ideas are the same: headroom for headers, pools of buffers, limits against floods. What we leave out is the ability to serve thousands of connections.

## Summary

- Each layer has a header with its own kind of address, and buffers have room in front for them.
- A packet has one owner. Handing it on is a move, and dropping it returns it to the pool.
- Packets may wait only if enough buffers stay free. A type proves that this was checked.
- The stack is called, works, and says when it wants to be called again.
- DHCP, ARP and DNS cannot prove who answers. The code makes it hard to deceive them from far away, and leaves the proof to SSH.

## Try it

- Watch the terminal get an address in QEMU, and capture the frames: [lab 15](labs/15-network-and-ssh.md), steps 1 and 2.
- Send a false DNS answer in a test: [lab 15](labs/15-network-and-ssh.md), step 9.

**1.** `transmit` returns `Result<(), DriverBuf>`. What would be lost with `Result<(), Full>`?

<details>
<summary>Answer</summary>

The packet. It was moved into the function, and with an error that does not contain it, it would be dropped there. The caller could not try again.

</details>

**2.** Somebody writes a new queue in the stack with the type `Vec<DriverBuf>`. It works in all tests. What is the danger?

<details>
<summary>Answer</summary>

Packets in this queue have not passed `keep`. Under load they could take the last free buffers, and then nothing can be received any more. A `Vec<Buf>` would have forced the author to ask.

</details>

**3.** A false DNS server sends the address of its own computer. The user is about to type a password. What stops the attack?

<details>
<summary>Answer</summary>

Not DNS. The terminal connects to the wrong computer. But that computer cannot sign with the key of the real host. The terminal knows the real key from an earlier login and refuses ([chapter 22](22-ssh.md), [chapter 23](23-session.md)). At the very first login, everything depends on the user comparing the fingerprint.

</details>

Next: packets get lost and arrive in the wrong order. [Chapter 20b](20b-tcp.md) makes a reliable stream of them.
