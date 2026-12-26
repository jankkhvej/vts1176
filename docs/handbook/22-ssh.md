# 22. SSH: agreeing on a key with a stranger

Between the terminal and the host lie machines that belong to other people. TCP brings the bytes there and back, but everyone on the way can read and change them. SSH turns such a connection into one that is secret and cannot be falsified, and it proves who is at the other end. Without it, everybody in the same network could read your password, or press keys in your shell.

**You need:** [chapter 20b](20b-tcp.md), [chapter 21](21-cryptography.md) (the five tools), [chapter 4](04-rust-to-read.md) (enums, `?`, ownership). **Code:** [`conn.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/conn.rs), [`kex.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/kex.rs), [`encrypt.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/encrypt.rs) and [`packets.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/packets.rs) in `crates/vts-sunset/src`, [`crates/vts-crypto/src/ssh.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-crypto/src/ssh.rs), [`crates/vts-kernel/src/ssh.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/ssh.rs).

## The question

How do two programs that have never met agree on a secret, while a stranger reads every byte? How do they notice that the stranger is not only reading but sits in the middle? And how does all of this fit into a program that may never wait and has a new round of its main loop every 16 milliseconds?

## The idea

### Three layers

SSH consists of three protocols, one on top of the other. Each has its own RFC:

| Layer | Task | Described in |
| --- | --- | --- |
| transport | agree on keys, encrypt, prove the host's identity | [RFC 4253](https://www.rfc-editor.org/rfc/rfc4253) |
| authentication | prove the user's identity | [RFC 4252](https://www.rfc-editor.org/rfc/rfc4252) |
| connection | channels with a terminal and a shell | [RFC 4254](https://www.rfc-editor.org/rfc/rfc4254) |

This chapter is about the first, [chapter 22b](22b-ssh-login-and-shell.md) about the other two. On all layers the two sides exchange *messages*. Each begins with one byte that says its kind.

### A whole connection

This is a complete login with a key. The numbers are those kinds:

```mermaid
sequenceDiagram
  participant T as Terminal
  participant H as Host
  T->>H: version line, 20 KEXINIT
  H->>T: version line, 20 KEXINIT
  T->>H: 30 KEXDH_INIT, public value
  H->>T: 31 KEXDH_REPLY, public value, host key, signature
  H->>T: 21 NEWKEYS
  Note over T: check the signature, then ask about the key
  T->>H: 21 NEWKEYS
  Note over T,H: from here on everything is encrypted
  T->>H: 5 SERVICE_REQUEST, 50 login without anything
  H->>T: 6 SERVICE_ACCEPT, 51 no, but a key would do
  T->>H: 50 would you take this key?
  H->>T: 60 yes
  T->>H: 50 the key with a signature
  H->>T: 52 SUCCESS
  T->>H: 90 CHANNEL_OPEN
  H->>T: 91 confirmed
  T->>H: 98 terminal, 98 LANG, 98 COLORTERM, 98 shell
  H->>T: 99 success
  Note over T,H: 94 DATA in both directions
```

NEWKEYS means "my next packet uses the new keys". The host can say so right after its reply. The terminal says it only when it has checked the host.

The first part, up to 21, is called the *key exchange*. Its order is no accident. First the keys, so that the login is already hidden. The proof of the host comes before the login, so that nobody tells their password to a stranger.

### Why the exchange alone is not enough

With X25519 both sides get the same secret, and a listener does not ([chapter 21](21-cryptography.md#key-agreement-a-secret-in-public)). But suppose somebody sits in the middle, and can stop and replace messages. They make one exchange with you and a second one with the host. You talk secretly with them, they talk secretly with the host. They read everything, and neither of you notices. This is called a *person in the middle*.

The answer is a signature. At the end of the exchange both sides calculate a hash of everything that was said: the version lines, both KEXINIT messages, the host key, both public values and the shared secret. It is called the *exchange hash* H. The host signs H with its host key.

```mermaid
flowchart LR
  v["both version lines"] --> h["exchange hash H<br/>(SHA-256)"]
  k["both KEXINITs"] --> h
  hk["the host key"] --> h
  p["both public values"] --> h
  s["the shared secret"] --> h
  h --> sig["signature of the host"]
```

The person in the middle has a different exchange with each side, thus two different H. The host's signature fits only the one with the host. And they cannot make one that fits yours without the secret key of the host.

They can offer their *own* host key and sign with that. This signature is right. That is why one question remains that no mathematics can answer: is this the key of the machine I mean? [Chapter 23](23-session.md#who-are-you) deals with it.

## An SSH client that knows no network

Most network programs contain a line that waits for data. This one cannot wait. So the SSH client is built as a machine that does nothing by itself. This style is called *sans-IO*, "without input and output". These are its three most important functions, shown here without their bodies:

```rust
pub fn input(&mut self, bytes: &[u8]) -> Result<usize>    // bytes from the network
pub fn output(&self) -> &[u8]                             // bytes for the network
pub fn progress(&mut self) -> Result<Event<'_>>           // do one step
```

The type is [`Runner`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/conn.rs#L85-L102). It does not know where the bytes come from. `progress` returns an `Event`, which is news or a question to the caller:

[`crates/vts-sunset/src/conn.rs`, lines 28 to 50](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/conn.rs#L28-L50)

```rust
pub enum Event<'a> {
    /// Nothing to do before there is new input, or room for output.
    None,
    /// Call [`Runner::progress`] again.
    Again,
    /// A slow calculation has been done (up to 12 ms on the Pi). Call
    /// [`Runner::progress`] again, but let others have their turn first.
    Calculated,
    /// The server has proven that it owns this key. Is it the right server?
    /// Answer with [`Runner::accept_host_key`], or drop the connection.
    /// Also comes after a slow calculation.
    HostKey(&'a [u8; 32]),
    /// Answer with [`Runner::username`].
    Username,
    /// Answer with [`Runner::key`]. Comes again if the server refuses the key.
    Key,
    /// Answer with [`Runner::password`]. Comes again if it was wrong.
    Password,
    /// A text to show before the login.
    Banner(&'a [u8]),
    /// Logged in: [`Runner::open_session`] can follow.
    Authenticated,
    /// Now ask for the terminal, variables and the shell.
```

`Event<'a>` borrows from the runner: the bytes of a `Banner` still lie in the input buffer. The lifetime makes sure that nobody asks for the next step while still holding the text of the last one.

What does one gain?

- **Tests without a network.** Client and server stand in the same test as two values, and a loop carries the bytes from one to the other. 150,000 connections with hostile servers were tried in this way, according to the [brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L220).
- **Time is in the hands of the caller.** `progress` does at most one slow calculation per call.
- **The same code** runs in the kernel and in tests on a Mac.

### Who turns the crank

In the kernel this function connects TCP with SSH. `session` is the layer of the next chapter, which owns the runner:

[`crates/vts-kernel/src/ssh.rs`, lines 368 to 382](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/ssh.rs#L368-L382)

```rust
fn carry(&mut self, handle: TcpHandle, net: &mut Net<'_>) -> bool {
    let mut socket = net.stack.tcp_socket(handle);
    let session = &mut self.session;
    let taken = socket.recv(|bytes| {
        let n = session.input(bytes);
        (n, n)
    });
    let step = if self.rest {
        Step::Idle
    } else {
        session.step()
    };
    let sent = socket.send_slice(session.output()).unwrap_or_default();
    session.consume_output(sent);
    self.rest |= step == Step::Slow;
```

Bytes in, one step, bytes out. `recv` gets a closure that looks at the received bytes and says how many it has taken. What is not taken stays with TCP and slows down the sender ([chapter 20b](20b-tcp.md)). `carry` is repeated until nothing moves any more or the time is up.

One line deserves attention: `self.rest |= step == Step::Slow`. The calculations of the key exchange are slow for this processor. According to the [brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L172), these times were measured on the board: 11.2 ms for one X25519, 8.6 ms to check a signature, 3.9 ms to make one. A frame lasts about 16 ms. After such a step the field `rest` is set, and until the next frame there is no further one:

```mermaid
flowchart TB
  f1["frame 1<br/>our X25519 key"] --> f2["frame 2<br/>shared secret"]
  f2 --> f3["frame 3<br/>check signature"]
  f3 --> f4["frame 4<br/>login key"]
  f4 --> f5["frame 5<br/>sign"]
```

In between keys are read and pictures are drawn. The brief gives about 38 ms in total, spread over these five frames. (There may be more frames between them, since the answers of the host need their time.) That is the whole scheduler for heavy work: one `bool`.

## The key exchange

### First words

Each side begins with a line of text. Ours is [`SSH-2.0-VTS1176_0.6.0`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/ident.rs#L5). A server may send other lines first. The code limits them to 16 KB in all, or a server could keep the terminal reading for ever.

Then both send KEXINIT with lists of the methods they know. Usually this is where a complicated negotiation starts. Here the lists are short:

[`crates/vts-sunset/src/kex.rs`, lines 20 to 29](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/kex.rs#L20-L29)

```rust
// What we offer; the first is preferred.
const KEXS: &str = "curve25519-sha256,curve25519-sha256@libssh.org";
const KEXS_AND_STRICT: &str =
    "curve25519-sha256,curve25519-sha256@libssh.org,kex-strict-c-v00@openssh.com";
const HOSTSIGS: &str = SSH_NAME_ED25519;
const CIPHERS: &str = SSH_NAME_CHAPOLY;
/// Never used, because the cipher has its own. OpenSSH does not look at it
/// either then, but the list should not be empty.
const MACS: &str = "hmac-sha2-256";
const COMPS: &str = SSH_NAME_NONE;
```

One method for each purpose. (The two names at `KEXS` mean the same method, the second is an older name.) If the server lacks one of them, there is no connection. The advantage is that nobody can persuade the client to use something weaker, since it does not know anything weaker.

### States that carry their data

The exchange has several steps, and between them packets have to arrive. In what state is it? This is the type:

[`crates/vts-sunset/src/kex.rs`, lines 50 to 95](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/kex.rs#L50-L95)

```rust
enum State {
    Idle,
    // ...
    /// Calculate our key and send it. The hash covers both versions and both
    /// KEXINITs so far.
    MakeKey {
        hash: Sha256,
    },
    KexDH {
        ours: OurKey,
        hash: Sha256,
    },
    /// The reply has come: calculate the shared secret.
    Shared {
        ours: OurKey,
        hash: Sha256,
        reply: Reply,
    },
    // ...
    /// While a step is being done, and for good after one has failed.
    Taken,
}
```

In the diagram, the marked steps contain a slow calculation:

```mermaid
stateDiagram-v2
  [*] --> Start
  Start --> KexInit: our KEXINIT sent
  Start --> MakeKey: theirs was here first, ours sent
  KexInit --> MakeKey: theirs has come
  MakeKey --> KexDH: slow, our public value sent
  KexDH --> Shared: reply has come
  Shared --> Verify: slow, secret and H
  Verify --> AskHostKey: slow, signature is right
  Verify --> Finish: host key known in this connection
  AskHostKey --> Finish: accepted
  Finish --> NewKeys: our NEWKEYS sent
  NewKeys --> Idle: theirs has come
  Idle --> Start: new keys are due
```

Each state contains exactly the data that exists at this point. `ours`, with the secret key, exists only in `KexDH` and `Shared`. In `Idle` there is no secret of the exchange, and there is no *field* for one either. In a class with fields that may be null one would have to remember to clear them. Here the value ends when its state ends, and `Drop` of `Secret` wipes it.

### Rust note: take, and leave something behind

`progress` has to move the data out of the old state into the new one. But it has only a `&mut self`, a borrowed value. Rust does not allow a hole in it. Hence this function:

[`crates/vts-sunset/src/kex.rs`, lines 149 to 151](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/kex.rs#L149-L151)

```rust
fn take(&mut self) -> State {
    core::mem::replace(&mut self.state, State::Taken)
}
```

**Looks like** a complicated getter.

**Really is** an exchange. `core::mem::replace` puts a new value into the place and returns the old one, now owned by the caller. The place is never empty.

**Without it** one would have to copy the state, including the secrets. The compiler would not even permit that, since `Secret` has no `Clone`.

**Also used in** `core::mem::take`, which leaves the default value of the type behind, and `Option::take`, which leaves `None`.

What is left behind here is `State::Taken`, and that is a clever choice. Look at a step in the middle:

[`crates/vts-sunset/src/kex.rs`, lines 187 to 201](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/kex.rs#L187-L201)

```rust
State::Shared { ours, hash, reply } => {
    let output = scrubbed(|| shared(&ours, hash, &reply))?;
    self.state = State::Verify { output, reply };
    Ok(Step::Calculated)
}
State::Verify { output, reply } => {
    if !ed25519_verify(&reply.host_key, &output.h, &reply.signature) {
        return Err(Error::BadSig);
    }
    let host_key = reply.host_key;
    self.state = match self.host_key {
        None => State::AskHostKey { output, host_key },
        Some(first) if first == host_key => State::Finish { output },
        Some(_) => return Err(Error::HostKeyChanged),
    };
```

If something goes wrong, `?` or `return Err` leaves the function at once. Nobody sets a new state, so `Taken` remains, and in `Taken` no packet and no step is accepted. A failed exchange cannot be continued, and nobody has to write a line for it. (The runner also remembers the error for good.)

See also the order. The signature is checked in `Verify`. Only then comes `AskHostKey`. So the user is never asked about a key whose owner has not proven that they have it.

`Some(first) if first == host_key` is a pattern with a condition, a *match guard*. When keys are renewed later, the host key must be the same as at the start.

### From one secret to four keys

The shared secret K is not used as a key directly. For each direction two keys of 32 bytes are derived from it with SHA-256:

```text
key 1 = SHA-256( K, H, letter, session id )      letter: C to the host, D to us
key 2 = SHA-256( K, H, key 1 )
```

The rule is in [section 7.2 of RFC 4253](https://www.rfc-editor.org/rfc/rfc4253#section-7.2), the code in [`derive`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/kex.rs#L370-L390). Different directions need different keys. Otherwise packet 5 of both sides would use the same noise, and that must never happen. The *session id* is the H of the first exchange. It stays the same for the whole connection.

## The packet

After NEWKEYS, each message is packed like this:

| Part | Size | Encrypted with |
| --- | --- | --- |
| length of the packet | 4 bytes | key 2 |
| length of the padding | 1 byte | key 1 |
| the message | any | key 1 |
| padding, random bytes | 4 or more | key 1 |
| tag | 16 bytes | – |

The *padding* fills the packet up to a multiple of 8. The 4 bytes of the length are not counted in this. The message for one key press has 10 bytes: its kind, the number of the channel (4), the length of the data (4) and the letter. With the byte for the length of the padding that makes 11, and 5 bytes of padding fill it up to 16. The length (4) and the tag (16) are added, so one letter becomes a packet of 36 bytes.

The tag comes from Poly1305 and covers everything in front of it. The nonce is the *sequence number* of the packet: both sides count from 0 and never send the number. This format is called `chacha20-poly1305@openssh.com`. OpenSSH has [described it](https://github.com/openssh/openssh-portable/blob/V_10_0_P2/PROTOCOL.chacha20poly1305), and there is an [internet draft](https://datatracker.ietf.org/doc/draft-ietf-sshm-chacha20-poly1305/).

This is how a packet is opened:

[`crates/vts-crypto/src/ssh.rs`, lines 73 to 79](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-crypto/src/ssh.rs#L73-L79)

```rust
pub fn open(&self, sequence: u32, packet: &mut [u8], tag: &[u8; TAG]) -> Result<(), BadTag> {
    if packet.len() < LENGTH || !equal(&self.tag(sequence, packet), tag) {
        return Err(BadTag);
    }
    self.crypt(sequence, packet);
    Ok(())
}
```

First the tag, then the decryption. The `||` stops at the first condition that is true, so a packet that is too short never reaches the calculation. If the tag is wrong, nothing was decrypted, and the connection ends. So what somebody on the way has changed never reaches the later code. (The host itself can still send whatever it likes, and the later code has to be ready for that.)

### The one number that must be believed too early

There is a problem. To check the tag one needs the whole packet. To know where the packet ends one needs its length. So the length has to be used *before* anything has been checked. That is why it has a key of its own: whatever an attacker learns by playing with the length says nothing about the content.

Somebody on the way can change these 4 bytes. They cannot read the number, but they can falsify it: a bit that is flipped in the encrypted length is flipped in the decrypted one, too. The result may be 3,870,112,724, for example. Look at what happens with it:

[`crates/vts-sunset/src/encrypt.rs`, lines 80 to 94](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/encrypt.rs#L80-L94)

```rust
pub fn packet_length(&self, start: &[u8; LENGTH]) -> Result<usize> {
    let (length, tag) = match &self.dec {
        Some(cipher) => (cipher.read_length(self.seq_decrypt, start), TAG),
        None => (u32::from_be_bytes(*start), 0),
    };
    // At least the padding's length, one byte of payload and the padding,
    // which makes one block.
    let length = length as usize;
    if length < BLOCK {
        return Err(Error::BadDecrypt);
    }
    length
        .checked_add(LENGTH + tag)
        .ok_or(Error::BigPacket(length))
}
```

`checked_add` gives `None` instead of an overflow. A `usize` has 32 bits on this processor. The number 4,294,967,290 plus 20 would become 14, and a gigantic packet would look tiny. The caller then compares the result with the size of its buffer, [35,000 bytes](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/traffic.rs#L70-L73). Something larger ends the connection.

### Rust note: a table that writes code

There are 29 kinds of message. Each needs a number, a type, a function to write it and one to read it, and a category that says when it may come. In many programs these are five places, and one is forgotten. Here it is one table:

[`crates/vts-sunset/src/packets.rs`, lines 424 to 440](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/packets.rs#L424-L440)

```rust
messagetypes! {
    1 Disconnect<'a> All,
    2 Ignore<'a> All,
    3 Unimplemented All,
    4 DebugPacket<'a> All,
    5 ServiceRequest<'a> Auth,
    6 ServiceAccept<'a> Auth,
    20 KexInit<'a> Kex,
    21 NewKeys Kex,
    30 KexDHInit<'a> Kex,
    31 KexDHReply<'a> Kex,
    50 UserauthRequest<'a> Auth,
    51 UserauthFailure<'a> Auth,
    52 UserauthSuccess Auth,
    53 UserauthBanner<'a> Auth,
    60 Userauth60<'a> Auth,
    80 GlobalRequest<'a> Sess,
```

**Looks like** a table in a language of its own.

**Really is** a call of the macro `messagetypes!`. It gets the lines as text and builds Rust code from them before the compiler proper starts. This is its beginning:

[`crates/vts-sunset/src/packets.rs`, lines 363 to 378](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/packets.rs#L363-L378)

```rust
macro_rules! messagetypes {
    ($($number:literal $name:ident $(<$life:lifetime>)? $category:ident,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Packet<'a> {
            $($name($name $(<$life>)?),)*
        }

        impl Packet<'_> {
            pub fn message_num(&self) -> u8 {
                match self { $(Packet::$name(_) => $number,)* }
            }

            pub fn category(&self) -> Category {
                match self { $(Packet::$name(_) => Category::$category,)* }
            }
        }
```

Read `$( ... )*` as "repeat for each line of the table". `$name`, `$number` and `$category` stand for the parts of the line. `$(<$life>)?` means "if there is a lifetime". The first block makes this out of it:

```rust
pub enum Packet<'a> {
    Disconnect(Disconnect<'a>),
    Ignore(Ignore<'a>),
    Unimplemented(Unimplemented),
    // ... one for each line
}
```

And `message_num` becomes a `match` with the arm `Packet::Disconnect(_) => 1`, and so on.

**Without it** a new message could be in the encoder and missing in the decoder. With the table that cannot happen.

**Also used in** [the hash types](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-crypto/src/sha2.rs) of chapter 21, and as `sender!` in [`conn.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/conn.rs#L104-L113). The latter has a different purpose. A *method* that returned the sending part would borrow the whole runner. The macro puts the three borrowed fields directly into the calling code, and the compiler sees that the other fields are still free.

`from_bytes`, also made by the macro, returns `Result<Option<Packet>>`. These are three cases: damaged, unknown to us, or a packet.

## Counting, and an attack from 2023

Sequence numbers are counted but not sent. In 2023 researchers showed what can go wrong. The attack is called [Terrapin](https://terrapin-attack.com/). It needs a person in the middle, and this is its core:

```mermaid
sequenceDiagram
  participant T as Terminal
  participant M as in the middle
  participant H as Host
  Note over T,H: not encrypted yet
  M->>T: a harmless extra packet
  Note over T: has counted one packet more than the host has sent
  H->>T: 21 NEWKEYS
  Note over T,H: encrypted from here on
  H-xM: first encrypted packet, thrown away
  H->>T: second encrypted packet
  Note over T: the number fits again, nobody notices
```

The extra packet, an IGNORE for example, does nothing and is not in the exchange hash. But it moves the counter. Later the attacker can remove exactly one encrypted packet from the beginning, and all tags are right. In practice this could remove a message about extensions of the protocol, and so switch off some protections. The cipher used here is among those affected.

OpenSSH introduced a countermeasure called *strict key exchange*, which is written down in an [internet draft](https://datatracker.ietf.org/doc/draft-miller-sshm-strict-kex/). It has two rules, and each of them alone would stop the attack in the picture:

1. During the first exchange nothing is allowed but messages of the exchange. An extra packet ends the connection.
2. With new keys the counters start again at 0. What was counted before no longer matters.

The first rule is here. `number == 1` is the message DISCONNECT, for a server may give up at any time:

[`crates/vts-sunset/src/conn.rs`, lines 262 to 281](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/conn.rs#L262-L281)

```rust
fn check_packet(&self, category: Category, number: u8) -> Result<()> {
    // Strict key exchange: until the server's first NEWKEYS nothing else
    // may come. It may give up, though.
    let allowed = if self.keys.is_recv_cleartext() {
        category == Category::Kex || number == 1
    } else if self.kex.is_receiving() {
        matches!(category, Category::Kex | Category::All)
    } else {
        match category {
            Category::All | Category::Kex => true,
            Category::Auth => !self.auth.is_done(),
            Category::Sess => self.auth.is_done(),
        }
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::SSHProto("packet at the wrong time"))
    }
}
```

The second is in [`rekey_send` and `rekey_recv`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/encrypt.rs#L61-L72): `self.seq_encrypt = 0`.

Both sides announce the rules by a name in the list of key exchange methods, `kex-strict-c-v00@openssh.com` for the client. OpenSSH uses them if both sides know them. VTS1176 goes further and requires it:

[`crates/vts-sunset/src/kex.rs`, lines 252 to 260](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/kex.rs#L252-L260)

```rust
if self.sess_id.is_none() {
    if !p.kex.has(SSH_NAME_STRICT_KEX_S) {
        return Err(Error::NoStrictKex);
    }
    // This was number 0.
    if s.keys.recv_seq() != 1 {
        return Err(Error::SSHProto("packets before the key exchange"));
    }
}
```

The price: an older server without this extension is refused with the message that it is not compatible.

The last `if` asks for `recv_seq() != 1`. The KEXINIT that is being handled was number 0, so the counter stands at 1. If it is higher, somebody has sent something before.

## Why it is done this way

**Why a cut-down copy of a library?** `vts-sunset` comes from the project [sunset](https://github.com/mkj/sunset). The original can do much more: servers, other methods, several channels, `async`. All of that would be code in a kernel that nobody uses. Removed were the server and all other algorithms, and the cryptography was replaced by that of chapter 21. The [README](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/README.md) lists the changes, and five bugs of the copied version that are repaired here.

**Why no post-quantum method?** Recorded connections could be decrypted one day, if there are large quantum computers. OpenSSH uses a combined method by default for this reason. This terminal does not have one ([chapter 21](21-cryptography.md)).

**Why not split the slow calculations?** 11 ms in one piece means that a frame may be late by a few milliseconds. This happens only while connecting and when keys are renewed. The brief judges that splitting is not worth it.

## Common misreadings

**"SSH encrypts from the first byte."** The version lines and the key exchange can be read by all. They are only protected against *changes*, through the exchange hash.

**"The host key encrypts the connection."** It only signs. The encryption keys come from the exchange and are new each time. So whoever steals the host key later cannot read old recordings.

**"If the signature is right, it is the right host."** It is right for *this key*. Whether the key belongs to the right host is a different question.

**"`progress` sends the packet."** It puts bytes into a buffer. Somebody else fetches them with `output`.

## In larger systems

`ssh` on a computer is a process of its own. It may wait for the network, and the operating system gives the processor to others meanwhile. It supports many methods for old and new servers, and shares its connection between several channels. Libraries in the sans-IO style exist for other protocols and languages as well, mainly because of the tests.

## Summary

- SSH has three layers: transport, login, channels.
- X25519 gives a shared secret, and the host's signature of the exchange hash excludes a person in the middle.
- The client knows no network. It takes bytes, gives bytes, and does one step at a time.
- The states of the exchange own their secrets. After an error `Taken` remains, and nothing goes on.
- The length is used before it is checked, so it has its own key, a limit and `checked_add`.
- Strict key exchange is required. It closes the gap of the Terrapin attack.

## Try it

- Watch a login in QEMU and match the log to the sequence diagram: [lab 15](labs/15-network-and-ssh.md), step 3.
- Change one byte of the key exchange in a test and predict the error: [lab 15](labs/15-network-and-ssh.md), step 6.

**1.** A person in the middle changes one name in the server's KEXINIT on its way to you. The lists are not encrypted. When does it come to light?

<details>
<summary>Answer</summary>

If the changed name was needed, at once: `negotiate` finds no common method. Otherwise in `Verify`. Your exchange hash contains the changed message, and the host has signed the hash with the original. The signature does not fit.

</details>

**2.** Why does `progress` do nothing with the next packet while `kex.is_busy()` is true?

<details>
<summary>Answer</summary>

The next packet can already be the server's NEWKEYS, while we still calculate or the user is still thinking about the host key. In that state it would be refused as unexpected. So it stays in the input buffer until the exchange has caught up.

</details>

**3.** What would happen if the length were compared with 35,000 only after `length + 20` had been calculated with an ordinary `+`?

<details>
<summary>Answer</summary>

Numbers just below 2<sup>32</sup> do not leave room for 20 more. The project's builds check for overflow, so the program would panic. An attacker could restart the terminal with 4 bytes. Without that check the sum would wrap around, and the code would believe in a packet of a few bytes.

</details>

Next: the connection is secret, and the host is proven. [Chapter 22b](22b-ssh-login-and-shell.md) logs in and opens a shell.
