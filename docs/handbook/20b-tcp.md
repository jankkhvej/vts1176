# 20b. TCP: a reliable stream over an unreliable network

SSH needs every byte, once, and in the right order. If a single one were missing, the decryption would fail and the session would end. The network promises none of this. TCP closes the gap, and it also slows the host down when the terminal cannot keep up. This chapter shows how that works, and how the terminal defends itself against strangers who send packets that nobody asked for.

**You need:** [chapter 20](20-ethernet-to-tcp.md). **Code:** [`crates/vts-xarxa/src/tcp`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/tcp/mod.rs), [`crates/vts-xarxa/src/limit.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/limit.rs), [`crates/vts-kernel/src/ssh.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/ssh.rs).

## The question

Packets are lost, doubled and swapped, and anybody can write any sender on them. How does a stream of bytes come out of this that cannot easily be disturbed from outside?

## The idea

### Pages with numbers

You send a book to a friend, page by page, in single letters. Every page has a number. The friend writes back: "I have everything up to page 36. There is room on my desk for 20 more." If you hear nothing, you send the page again. If a page arrives twice, your friend throws the second away. If page 38 arrives before 37, it is put aside.

*TCP*, the Transmission Control Protocol, does this with bytes ([RFC 9293](https://www.rfc-editor.org/rfc/rfc9293.txt)). Each byte has a *sequence number*. The answer "I have everything up to here" is an *acknowledgement*, ACK for short. The room on the desk is the *window*.

Follow the key press from chapter 20, with small numbers. SSH has made 36 bytes of it.

| Direction | Contents | Meaning |
| --- | --- | --- |
| terminal to host | bytes 1001 to 1036 | here they are |
| host to terminal | bytes 5001 to 5036, ACK 1037 | here is the echo, and I expect 1037 next |
| terminal to host | ACK 5037, window 16,384 | thank you, and I have room for 16 KiB |

If the first packet is lost, the host says nothing. After a moment the terminal sends the same bytes with the same numbers again. If only the answer is lost, the host gets the bytes a second time, sees from the numbers that it has them, and repeats its ACK.

### Three messages to begin

Both sides choose a number at which their counting starts, and tell each other. This is the *three-way handshake* ([RFC 9293, section 3.5](https://www.rfc-editor.org/rfc/rfc9293.txt)). SYN stands for "synchronise".

```mermaid
sequenceDiagram
  participant T as Terminal
  participant H as Host
  T->>H: SYN, my numbers start at 1000
  H->>T: SYN and ACK 1001, mine start at 5000
  T->>H: ACK 5001
  Note over T,H: open in both directions
  T->>H: 36 bytes from 1001
  Note over T: no answer within the time limit
  T->>H: the same 36 bytes from 1001
  H->>T: ACK 1037
```

Why not start at 0? Because then everybody would know the numbers. A real start is a random number of 32 bits. We will need this below.

## Opening the connection

The kernel's SSH code asks for a connection like this:

[`crates/vts-kernel/src/ssh.rs`, lines 349 to 365](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/ssh.rs#L349-L365)

```rust
fn connect(&mut self, address: IpAddr, net: &mut Net<'_>) -> bool {
    let Ok(handle) = net.stack.add_tcp_socket(RECEIVE, SEND) else {
        return self.trouble(Trouble::NoAnswer);
    };
    let mut socket = net.stack.tcp_socket(handle);
    socket.set_timeout(Some(TIMEOUT));
    socket.set_keep_alive(Some(KEEP_ALIVE));
    // Keys should not wait for each other.
    socket.set_nagle_enabled(false);
    let port = self.config.as_ref().map_or(SSH_PORT, |c| c.port);
    if socket.connect((address, port), 0).is_err() {
        net.stack.remove_tcp_socket(handle);
        return self.trouble(Trouble::NoAnswer);
    }
    self.state = State::Connecting(handle);
    true
}
```

- `add_tcp_socket(RECEIVE, SEND)` creates the state of a connection with two buffers of 16 KiB each. What comes back is a *handle*, a small number. The state itself belongs to the stack. `net.stack.tcp_socket(handle)` borrows it for a moment.
- `connect` returns at once. It has only noted what is wanted. The next `poll` of the stack sends the SYN. In the state `Connecting` the kernel looks in from time to time.
- *Nagle's algorithm* collects small pieces before it sends them. That saves packets for a file and annoys somebody who types, so it is switched off.
- The port `0` means: choose one. It is random, from 1024 to 65535.

A TCP connection has eleven states in the standard. The fork has only ten. [`State`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/tcp/mod.rs#L157) has no `Listen`, the state of a server that waits for callers. So nobody can connect *to* the terminal. This is not a setting: the code for it does not exist.

## The window: how a slow reader slows a fast writer

Type `cat` with a huge file on the host. The host can send 100 megabits in a second. The terminal can process less. What happens to the rest?

[`crates/vts-xarxa/src/tcp/mod.rs`, lines 663 to 675](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/tcp/mod.rs#L663-L675)

```rust
fn recv_window(&self) -> usize {
    let shift = self.recv_window_shift;
    let free = (self.rx_buffer.window() >> shift).min(u16::MAX as usize) << shift;
    let left = self.recv_window_left();
    if free >= left + (self.rx_buffer.capacity() / 2).min(self.send_mss) {
        free
    } else {
        // Keep the edge. With a scale the field can only carry it rounded
        // down, which shows the remote a window shrunk by less than the scale.
        // `recv_adv` still accepts up to the edge (RFC 7323 2.4).
        left >> shift << shift
    }
}
```

`rx_buffer.window()` is the free room in the receive buffer. While SSH takes no bytes out, the room shrinks, and so does the window that the host sees. At 0 the host stops. When there is room again, the window opens. No byte is thrown away, and no buffer grows.

The condition in the middle looks odd. It says: announce more room only if it is a worthwhile amount, namely a full segment or half of the buffer. Otherwise a reader that takes 10 bytes at a time would invite the host to send packets of 10 bytes. The name for this is *silly window avoidance*.

The brake reaches from the screen to the host:

```mermaid
flowchart TB
  h["Host"] -->|"16 KiB TCP window"| t["TCP buffer"]
  t -->|"one SSH packet at a time"| s["SSH"]
  s -->|"32 KiB of text"| p["Parser"]
  p -->|"8 ms per frame"| r["Screen"]
```

If the renderer has not finished, the parser waits. Then the text buffer fills up, SSH takes no more packets, the TCP buffer fills up, the window closes, and the program on the host pauses in the middle of its output.

### A window that was too large

A large window is good for speed, as the host can send more before it has to wait for an answer. The project had 64 KiB. Then `btop`, a program that redraws a whole screen twice a second, sometimes showed updates that were cut, about three in a minute.

The project's brief tells what a recording of the network showed (["SSH session"](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md#L221), measured on the board on 24 December 2026). The Ethernet chip has 20 KB of memory for frames that wait for USB. `btop` sends 21 KB in one burst. In 10 of 349 bursts the last two packets did not fit and were lost. The host noticed only after about 240 ms and sent them again. For a quarter of a second half an update stood on the screen.

With 16 KiB the host cannot have more than that on its way, so a burst always fits. In more than three minutes all 432 bursts arrived whole, and fast output still ran at 1,008 KB/s. The *smaller* window was the better one.

Two numbers now depend on each other: the window in one crate and the size of the chip's memory in another. Somebody might change one of them in two years. So there is this line:

[`crates/vts-kernel/src/ssh.rs`, line 42](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/ssh.rs#L42)

```rust
const _: () = assert!(RECEIVE + RECEIVE / 1000 * 90 <= RX_FIFO);
```

It is checked while the kernel is compiled ([chapter 5b](05b-rust-at-compile-time.md#checks-while-compiling)). `RECEIVE / 1000 * 90` adds the headers, 90 bytes for each 1,000 bytes of data. With `RECEIVE` = 16,384 the sum is 17,824, and `RX_FIFO` is 20,480. With 32 KiB there would be no kernel.

## Lost, or only late?

When should a segment be sent again? Too early means useless traffic, too late means a long pause. TCP measures how long an answer usually takes, and how much that varies, and derives a time limit from both. In this stack it starts with 1 s and stays between 200 ms and 60 s. Each failure doubles it.

There is a quicker sign. If later segments arrive and one in the middle is missing, the other side repeats its last ACK. Three such repeats mean "something is missing here". The stack then sends the missing part without waiting for the limit.

How much may be on its way at once also depends on the network in between, about which nobody tells us anything. The *congestion control* finds out: it sends more and more until something is lost, and then goes back. The method used here is called CUBIC. The library calculated it with floating-point numbers. The floating-point unit of this processor needs help from software for some very small numbers, and the kernel has no such software. So the fork [calculates with whole numbers](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/tcp/congestion/cubic.rs).

For a dead line there are two settings, which you saw as constants in `connect`. After 10 s of silence the stack asks whether the host is still there. When nothing has come from the host for 20 s in all, it gives the connection up. That is how a pulled cable becomes a message on the screen.

## Strangers at the door

### A forged reset

A packet with the mark RST, *reset*, ends a connection at once. A host sends it if it knows nothing of a connection, for example after a restart. The sender of a packet can be forged. Can a stranger end your session?

They must know both addresses and both ports, and the port of the terminal is random. The old rule of TCP then asked for a sequence number *somewhere inside the window*. With a window of 16,384 and 4.3 billion numbers, 262,144 attempts for each port are enough to hit it once. The fork applies the newer rule: the number must be exactly the next one ([RFC 5961, section 3.2](https://www.rfc-editor.org/rfc/rfc5961.txt)).

[`crates/vts-xarxa/src/tcp/mod.rs`, lines 1379 to 1385](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/tcp/mod.rs#L1379-L1385)

```rust
// Modified for VTS1176: upstream lets any RST inside the window close
// the connection. The real remote answers a challenge ACK with an
// exact one (RFC 5961 3.2).
if segment_in_window && repr.control == TcpControl::Rst && segment_start != window_start {
    self.challenge_ack(now);
    return ProcessResult::None;
}
```

What if a real host has restarted and guesses its number slightly wrong? Then the terminal answers with a *challenge ACK*: "I am here, and I expect number 5037". The real host replies to this with an exact reset. A stranger with a forged address never sees the challenge. And the challenge itself is sent once a second at most, so nobody can use it to make the terminal send masses of packets.

### Other forged messages

| Message | What it could do | What is required |
| --- | --- | --- |
| SYN in an open connection | restart it | never obeyed; a challenge ACK |
| ICMP "host not reachable" | end the connection | it must quote a sequence number that is under way, and it only ends a connection that is not open yet |
| ICMP "packet too big" | make us send tiny packets | the same, and there is a lower limit for the size |

*ICMP* is the protocol for messages about the network itself. The last row belongs to *path MTU discovery*. A router somewhere on the way may take only smaller packets, and says so. The stack [then uses the smaller size](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/tcp/path_mtu.rs#L28-L67) for this connection, and tries the larger one again after 10 minutes. Some routers drop large packets and say nothing. The project does not search for that case.

### Floods

A stranger can send thousands of pings in a second. If the terminal answers all of them, it has no time for anything else, and it can be used to flood a third computer whose address was forged as the sender. So answers are rationed:

[`crates/vts-xarxa/src/limit.rs`, lines 10 to 22](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/limit.rs#L10-L22)

```rust
/// The kinds of answers. Each has its own limit, so that a flood of one kind does not
/// use up the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Echo replies.
    Echo,
    /// ICMP errors about packets from the network.
    Error,
    /// ARP replies and neighbor advertisements.
    Neighbor,
    /// TCP resets for segments that no connection takes.
    Reset,
}
```

[`crates/vts-xarxa/src/limit.rs`, lines 68 to 77](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/limit.rs#L68-L77)

```rust
/// Whether one more answer of this kind may go out. If so, it counts.
pub(crate) fn take(&mut self, answer: Answer) -> bool {
    let b = &mut self.buckets[answer as usize];
    if b.left == 0 {
        trace!("too many answers, dropping {:?}", answer);
        return false;
    }
    b.left -= 1;
    true
}
```

This is a *token bucket*. Ten tokens are in it at first. Each answer costs one. Every 100 ms a new one is added, up to ten. So a burst of 10 is possible, and then 10 answers in a second.

`answer as usize` turns the variant into its number, 0 to 3, and this selects one of four buckets. Why four? A flood of pings may use up the bucket for pings. If ARP had to take its tokens from the same bucket, the router could not find the terminal any more, and the ping flood would have cut it off. A [test](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/tests/limits.rs) sends 200 questions of each kind in a second and counts the answers.

The unanswered packets still cost time, namely one copy and one look at the headers. For this there is the budget of the network phase. Beyond it, the frames stay in the chip, and are lost there.

### Rust note: a time that comes from outside

**Looks like** a method with a parameter that everybody could find out by themselves: `limits.advance(now)`.

**Really is** the reason why these rules can be tested. No part of the stack reads a clock. The test for 10 seconds of flood calls `poll` with invented times and is finished in an instant. It is also exact, because no real time passes between two lines.

**Without it** a test would have to wait for real seconds, and would sometimes fail on a busy computer.

**Also used in** the timer queue ([chapter 4b](04b-rust-for-many-types.md#one-timer-from-request-to-expiry)), USB, the renderer, and the check of the random numbers ([chapter 21b](21b-secrets-and-randomness.md)).

The time is a `u32` in milliseconds and starts again at 0 after 49 days. All comparisons in the stack work on the circle, as in [chapter 4b](04b-rust-for-many-types.md#arithmetic-that-may-not-wrap). In `advance` there is a special case for it: a bucket whose time seems to lie in the future is filled.

## What TCP does not promise

TCP repairs accidents. Against intent it has only its random numbers, and whoever can read the traffic sees them. Such a person can insert bytes, change them, or end the connection. TCP has a checksum, but anybody can calculate a new one.

This is not a gap that somebody forgot. It is the border of the layer. The next chapters build what is missing: secrecy, and the proof that nothing was changed and that the right host is speaking.

One danger remains with every design. Someone on the way can always *stop* the traffic. No cryptography brings a packet back.

## How it is tested

- The unit tests of the original library were kept, with new ones for the changes. There are 689 inside the crate, and all of them passed on a Mac on 25 December 2026.
- [`tests/spoofing.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/tests/spoofing.rs) sends packets with a false sender: resets, SYNs, DHCP and DNS answers.
- [`tests/broken_packets.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/tests/broken_packets.rs) sends damaged and hostile packets to the whole stack.
- In QEMU, the test `usb-network` starts the whole kernel with a simulated adapter and a small network of the project's own ([chapter 25](25-testing.md)).

## Why it is done this way

**Why not write a stack from nothing?** TCP has decades of small corrections behind it. The library has them, with their tests. A new one would have to learn them again.

**Why are some tables limited and others not?** What a stranger can fill has a limit: addresses, routes, neighbours, groups, gaps in the stream. The table of connections has none in this fork, because only the terminal itself adds to it, and it needs one connection at a time.

**Why does the kernel look at the connection again and again, in place of a callback?** A callback would come in the middle of the stack's work, when its data are borrowed. Rust would not allow the callback to use the stack. To look afterwards is less elegant and has no such trap.

## Common misreadings

**"ACK means that the program on the host has read the data."** It means that the host's TCP has them. `ls` may not have seen them yet.

**"One send is one packet, and one receive is one message."** TCP has no messages. 36 bytes can arrive as 30 and 6. SSH has to find the borders itself, and [chapter 22](22-ssh.md) shows how.

**"A larger window is always faster."** Only as long as every buffer on the way can hold it.

## In larger systems

A server can have many thousands of connections and windows of several megabytes. It adapts the size of its buffers by itself, and its network adapter often cuts segments and calculates checksums. It also has to defend itself against floods of SYN packets, which take up memory for connections that never come about. A program that never listens does not have this problem.

## The rest of the crate

| Module | What it does |
| --- | --- |
| [`wire`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/wire/mod.rs) | One file for each format: Ethernet, ARP, IP, ICMP, TCP, UDP, DHCP, DNS. The types are views of the bytes: they check the length once and then read and write single fields. |
| [`route.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/route.rs) | Decides whether a destination is on this network or behind a router. |
| [`multicast.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/multicast.rs) | Tells the network which groups the terminal belongs to. IPv6 needs groups for neighbour discovery. |
| [`udp.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/udp.rs) | Single packets with a port, used by DNS. |
| [`iface`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/iface/mod.rs) | An adapter with its addresses and routes, and the parts for DHCP, IPv6 addresses and duplicate detection. |
| [`tcp/ring_buffer.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/tcp/ring_buffer.rs) | A buffer whose end is joined to its start, so that nothing has to be moved when bytes are taken out. |
| [`storage/assembler.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/storage/assembler.rs) | Remembers which parts of the stream have arrived out of order, at most 4 gaps. |
| [`storage/slab.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/storage/slab.rs) | A table for connections, adapters and lookups. The handle is the number of the place, and free places are used again. It grows when it is full. The number in its type is ignored in this fork. |
| [`config.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/config.rs) | All limits as constants: 16 addresses, 8 neighbours, 10 answers in a second, and so on. A comment says for each whether it is a real limit. |
| [`time.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-xarxa/src/time.rs) | Times on a circle, and the `Clock` that collects the next deadline during a poll. |

In the kernel, [the rest of `net.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/net.rs#L398-L599) applies the settings for the network and writes addresses and counters to the log.

## Summary

- TCP numbers the bytes. It repeats what is not acknowledged and puts the rest in order.
- The window carries the speed of the slowest part back to the host, without a buffer that grows.
- The window is 16 KiB because the Ethernet chip has 20, and the compiler watches over this.
- A message that could do harm must show knowledge that only the real partner has.
- Answers to strangers are rationed, each kind by itself.
- Against someone who reads the traffic, TCP has nothing. That is the task of SSH.

## Try it

- Change the size of the window and see the build stop: [lab 3](labs/03-the-compiler-says-no.md), step 6.
- A flood of pings in a test, with and without separate buckets: [lab 15](labs/15-network-and-ssh.md), step 8.

**1.** The parser stops for a second because the screen is being redrawn. The host goes on writing. How many bytes from the host are at most in the terminal's buffers?

<details>
<summary>Answer</summary>

About 32 KiB of text that wait for the parser, one SSH packet of up to 16 KiB, and 16 KiB in the TCP buffer. That is 64 KiB. After that the window is closed.

</details>

**2.** Why does the terminal not send a reset itself when it receives a reset with the wrong number?

<details>
<summary>Answer</summary>

Then the stranger would have reached their goal: the terminal would have ended the connection. The challenge ACK leaves it open and gives the real host a chance to answer exactly.

</details>

**3.** A bucket holds 10 tokens and gets one every 100 ms. A flood of 200 pings per second lasts for 10 s. How many answers are sent?

<details>
<summary>Answer</summary>

10 at once and then about 100 more: 110 in all. The test in the project first lets the burst pass, and then counts 99 to 100 in 10 seconds.

</details>

Next: the tools for secrecy and proof. [Chapter 21](21-cryptography.md) explains them without mathematics, and shows how Rust calls C.
