# 22b. SSH: logging in, and a shell that cannot flood us

The connection is encrypted, and the host has proven that it owns its key. Now the terminal proves who *you* are and asks for a shell. After that, two streams run through one connection: your keys to the host and its text to the screen. If the text were not limited, one `cat` of a large file could fill the memory of the terminal.

**You need:** [chapter 22](22-ssh.md), [chapter 20b](20b-tcp.md#the-window-how-a-slow-reader-slows-a-fast-writer) (windows). **Code:** [`cliauth.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/cliauth.rs), [`channel.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/channel.rs) and [`traffic.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/traffic.rs) in `crates/vts-sunset/src`, [`crates/vts-kernel/src/ssh.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/ssh.rs).

## The question

How do you prove that you have a secret key without showing it, and in such a way that a dishonest host cannot use the proof elsewhere? And how does a small computer with a slow screen remain in control when a fast host sends without end?

## The idea

### A signature that fits only here

You want to enter a building. The guard says a word that has never been used before, and you sign a sheet with that word on it. The guard compares your signature with a sample. If the guard is a cheat, they now have a sheet with your signature. But it bears the word of *this* visit. At another building there is another word, and the sheet is worthless.

The word is the session id of [chapter 22](22-ssh.md#from-one-secret-to-four-keys), the hash of the first key exchange. Both sides have influenced it with random numbers, so it differs in each connection.

### A credit

A shop gives you credit of 64 coins. You buy for 16, and 48 remain. When you have paid something, the credit rises again. If you never pay, it ends at 64, and the shop cannot lose more.

The *window* of SSH works like that. When a channel is opened, each side says how many bytes the other may send. Each byte of data lowers the credit. A message WINDOW_ADJUST raises it again.

| Event | Credit of the host |
| --- | --- |
| channel opened | 65,536 |
| the host sends 16,384 bytes | 49,152 |
| it sends 16,384 more | 32,768 |
| it sends 100 more | 32,668 |
| the terminal has read all, and says "plus 32,868" | 65,536 |

## Logging in

### Three questions

The first request for a login is always one *without* anything, the method `none`. It is not meant to succeed. The refusal contains the list of methods that the host accepts, and that is the useful part ([section 5.2 of RFC 4252](https://www.rfc-editor.org/rfc/rfc4252#section-5.2)). Then comes the key, if there is one, and then the password.

```mermaid
stateDiagram-v2
  [*] --> AskUsername
  AskUsername --> Query: request without anything sent
  Query --> AskKey: refused, keys are accepted
  Query --> AskPassword: refused, only passwords
  AskKey --> KeyOffered: public key sent
  KeyOffered --> Sign: message 60, the host would take it
  Sign --> KeySent: slow, signature sent
  KeyOffered --> AskKey: refused
  KeySent --> AskKey: refused
  AskKey --> AskPassword: no other key
  AskPassword --> PasswordSent
  PasswordSent --> AskPassword: wrong
  Query --> Done: success
  KeySent --> Done: success
  PasswordSent --> Done: success
```

Offering a key takes two rounds. First the public key is sent without a signature: "would you take this one?" Only after a yes does the slow calculation of the signature happen.

This function decides which question comes next:

[`crates/vts-sunset/src/cliauth.rs`, lines 135 to 146](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/cliauth.rs#L135-L146)

```rust
/// What to ask for next.
fn next(&mut self, key_allowed: bool) -> Result<AuthEvent> {
    if self.try_key && key_allowed {
        self.state = State::AskKey;
        Ok(AuthEvent::Key)
    } else if self.try_password && self.password_allowed {
        self.state = State::AskPassword;
        Ok(AuthEvent::Password)
    } else {
        Err(Error::NoAuthMethods)
    }
}
```

`self` remembers what has been tried, and the last refusal says what the host allows. If nothing is left, it is an error, and an error ends the connection.

### What is signed

[`crates/vts-sunset/src/cliauth.rs`, lines 184 to 200](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/cliauth.rs#L184-L200)

```rust
/// The slow part, in a call of its own. Returns whether there was one.
pub fn sign(&mut self, sess_id: &[u8; 32], s: &mut TrafSend) -> Result<bool> {
    let State::Sign(key) = &self.state else {
        return Ok(false);
    };
    // RFC 4252, section 7.
    let mut message = Vec::new();
    BinString(sess_id).enc(&mut message)?;
    50u8.enc(&mut message)?;
    BinString(self.username.as_bytes()).enc(&mut message)?;
    SSH_SERVICE_CONNECTION.enc(&mut message)?;
    AuthMethod::enc_key(key.public(), true, &mut message)?;
    let signature = key.sign(&message);
    s.send(self.request(AuthMethod::PubKey(*key.public(), Some(signature))))?;
    self.state = State::KeySent;
    Ok(true)
}
```

Line by line:

- `let State::Sign(key) = &self.state else { return Ok(false); }` takes the key out of the state, or leaves the function. The call is made in each step and does nothing in every other state.
- The message begins with the session id. That is the "word of this visit".
- Then follow the number 50, the user name, the service and the public key, as [section 7 of RFC 4252](https://www.rfc-editor.org/rfc/rfc4252#section-7) prescribes. So the signature cannot be used for another user either.
- `.enc(&mut message)` writes a value in SSH's format. The trait `SSHEncode` has this one function, and the target can be a `Vec`, a buffer or a hash. The same code that writes a message can therefore feed the exchange hash.

The key is an `Arc<SigningKey>`. *Arc* is a pointer that counts its owners. The session, and the state of the login, both own the key, and only when the last owner is gone is it wiped. With `clone` on an `Arc` only the counter is raised. The secret bytes are not copied.

### A message with several meanings

Message 60 means "yes, I would take this key" after a key, and "your password has expired" after a password. Its number alone does not say which. So the state decides:

[`crates/vts-sunset/src/cliauth.rs`, lines 168 to 182](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/cliauth.rs#L168-L182)

```rust
pub fn auth60(&mut self, details: &[u8]) -> Result<()> {
    match &self.state {
        State::KeyOffered(key) => {
            let p: UserauthPkOk = decode(details)?;
            if p.key != Blob(PubKey::Ed25519(*key.public())) {
                return Err(Error::SSHProto("answer for another key"));
            }
            self.state = State::Sign(key.clone());
            Ok(())
        }
        // PASSWD_CHANGEREQ.
        State::PasswordSent => Err(Error::PasswordExpired),
        _ => Err(Error::SSHProto("unexpected USERAUTH packet")),
    }
}
```

The host has to repeat the key. If it names a different one, the connection ends. After a password, a terminal without a form for a new password can only say that it has expired.

### The password

It is sent in plain text, but inside the encrypted connection. The host thus sees it. That is one more reason why the host key is checked first, and why a key is better than a password.

Two details in [`send_secret`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/traffic.rs#L282-L292) protect it. The packet is filled up to a multiple of 64 bytes, so that its size says less about the length of the password. And while new keys are being made, when other messages have to wait in a queue, a password is not put into it. The caller gets `NoRoom` and tries again.

## A channel with a shell

SSH can carry several *channels* in one connection. This client opens one. Then it sends four requests in a row:

| Request | Contents |
| --- | --- |
| `pty-req` | "give me a terminal" of type `xterm-256color`, with so many columns and rows |
| `env` | the variable `LANG`, for the language |
| `env` | the variable `COLORTERM` with the value `truecolor`, as `TERM` alone promises only 256 colours; a host may ignore it |
| `shell` | start the login shell |

A *pty*, pseudo terminal, is an invention of Unix: a pair of ends that behaves towards a program like a real terminal with a cable. Programs such as `vim` ask it for the size of the screen. When the size of the font is changed, the terminal sends a `window-change`.

One mode is set in `pty-req`: `IUTF8`. It tells the host that a character can have several bytes. Without it, the backspace key would delete half a Cyrillic letter in programs that leave the editing of a line to the host's system.

If the host tries to open a channel to *us*, it is [refused](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/conn.rs#L339-L348). This client offers nothing that could be reached in this way.

## Who may send how much

### The host to us

The credit is 64 KiB, and a packet may have at most 16 KiB of data. The second number has to do with time: a packet has to be decrypted in one piece. According to the comment in the code, 32 KB take 4.6 ms on the board. The network phase of a frame should last 3 ms at most ([chapter 11](11-main-loop.md)).

The credit is raised here:

[`crates/vts-sunset/src/channel.rs`, lines 179 to 193](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/channel.rs#L179-L193)

```rust
pub fn adjust_window(&mut self, s: &mut TrafSend) -> Result<()> {
    if self.consumed > WINDOW / 2 && self.can_send() {
        let adjust = ChannelWindowAdjust {
            num: self.remote,
            adjust: self.consumed,
        };
        match s.send(adjust) {
            Err(Error::NoRoom) => return Ok(()),
            result => result?,
        }
        self.recv_window += self.consumed;
        self.consumed = 0;
    }
    Ok(())
}
```

`consumed` counts what has been *read*, not what has arrived. This is the crucial point. As long as nobody has fetched the data, the host gets no new credit. The message is sent only after more than half has been used, for it would be wasteful to answer each small packet.

`Err(Error::NoRoom) => return Ok(())`: if there is no room for the message at the moment, nothing is lost. `consumed` keeps its value, and the next call tries again.

What if the host sends more than it may?

[`crates/vts-sunset/src/channel.rs`, lines 221 to 228](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/channel.rs#L221-L228)

```rust
self.recv_window = u32::try_from(len)
    .ok()
    .and_then(|len| self.recv_window.checked_sub(len))
    .ok_or(Error::SSHProto("more data than allowed"))?;
Ok(match len {
    0 => ChanEvent::None,
    _ => ChanEvent::Data(len),
})
```

The credit is subtracted with `checked_sub`. If it is not enough, the result is `None`, `None` becomes an error, and the connection ends. A rule that is not enforced would protect only against polite hosts.

### The whole chain

Now all brakes of the last chapters can be seen together. Somebody types `yes`, which prints without end:

```mermaid
flowchart TB
  p["yes on the host"] --> hw["host:<br/>SSH credit,<br/>64 KiB"]
  hw --> t["TCP buffer,<br/>16 KiB"]
  t --> r["one SSH packet,<br/>at most 16 KiB<br/>of data"]
  r --> x["text for<br/>the screen,<br/>32 KiB"]
  x --> g["parser and grid,<br/>as much as fits into a frame"]
  g -.->|"too slow"| x
  x -.->|"full"| r
  r -.->|"not empty"| t
  t -.->|"window 0"| hw
```

The parser gets only a limited time in each frame. If text arrives faster than that, the buffer for the screen fills up to 32 KiB. Then the packet in SSH's buffer is no longer emptied, and `input` takes no more bytes. TCP's buffer fills up, and its window closes. The host's machine can send no more, and there the operating system stops the program `yes`.

No part of this chain knows about the others. Each only refuses to take more than it can hold. That is the back-pressure of [chapter 11](11-main-loop.md#the-brake-the-parser-waits-for-the-renderer). And in the meantime Ctrl+C gets through, because the way to the host is a different one. It stays open as long as the host takes data.

### We to the host

The same holds in the other direction, only in a small way. `send_data` sends no more than the credit, the size of a packet and the free room allow, and returns the number. The rest stays in the buffer of the session ([chapter 23](23-session.md#the-shell-is-open)).

## New keys on the way

The more has been encrypted with one key, the more material an attacker has. [Section 9 of RFC 4253](https://www.rfc-editor.org/rfc/rfc4253#section-9) recommends new keys after 1 GB or after one hour, whichever comes first. This code goes by the amount only. It counts the bytes in each direction, and the two limits are slightly different:

[`crates/vts-sunset/src/encrypt.rs`, lines 21 to 25](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/encrypt.rs#L21-L25)

```rust
/// New keys after this many bytes in one direction: 1 GB, as RFC 4253
/// (section 9) recommends. OpenSSH does the same for this cipher.
const REKEY_OUT: u64 = 1 << 30;
/// A little more, so that not both sides start at the same time.
const REKEY_IN: u64 = REKEY_OUT + (REKEY_OUT >> 6);
```

`1 << 30` is 2<sup>30</sup>, or 1 GiB. For what we receive, the limit is higher by one 64th. Suppose the host follows the same rule for what *it* sends. It will reach its limit first, and we need not begin at the same moment.

The exchange then runs as at the beginning, through the encrypted connection, with four differences:

- The user is not asked. The host key must be the one from before.
- The session id stays the same.
- Our data waits until the new keys are in use. At most 4 KiB of messages are kept in a queue. A host that causes more only wants to fill our memory.
- The rest of the program notices nothing, apart from some slower frames.

## The states around it

SSH begins when TCP is connected. What was before that, and what comes after? The kernel has its own small state machine for it:

```mermaid
stateDiagram-v2
  [*] --> Waiting
  Waiting --> Asking: network there, the host is a name
  Waiting --> Connecting: the host is an address
  Asking --> Asking: no IPv4 address, ask for IPv6
  Asking --> Connecting: address found
  Connecting --> Starting: TCP is up
  Starting --> Open: fresh random numbers
  Open --> Closing: session over
  Closing --> Ended: last message sent
  Asking --> Ended: no such name
  Connecting --> Ended: no answer
  Ended --> Waiting: the user presses Enter
```

`Starting` waits for the block from the random number generator that was requested in `Waiting` ([chapter 21b](21b-secrets-and-randomness.md)). While TCP connects, it has time to arrive.

### Rust note: an Option in an Option

In the same file there is a field that looks like a typing error:

[`crates/vts-kernel/src/ssh.rs`, lines 132 to 137](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/ssh.rs#L132-L137)

```rust
pub(crate) struct Ssh {
    /// `None`: no host is set.
    config: Option<Config>,
    /// For the next connection.
    next: Option<Option<Config>>,
    /// Why the last connection did not come about, if other settings can help.
```

**Looks like** a doubled word.

**Really is** three different cases in one type:

| Value | Meaning |
| --- | --- |
| `None` | nobody has changed the settings |
| `Some(None)` | they were changed, and now there is *no* host |
| `Some(Some(config))` | they were changed, and this is the new host |

The code in `step` takes it apart in the same way: `if let Some(config) = self.next.take()` asks whether there is something new, and the inner `config` is again an `Option`.

**Without it** one would need a second field `changed: bool`, and could forget to set one of the two. In languages in which a missing value is `null`, there is no difference between the first two cases.

**Also used in** the reading of `Result<Option<Packet>>` in [chapter 22](22-ssh.md#rust-note-a-table-that-writes-code): an error, a packet of an unknown kind, or a packet.

## How it is tested

The sans-IO style pays off in the tests in [`crates/vts-sunset/tests`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/tests).

- **`session.rs`** runs whole connections against a small server in the same program. The server has hooks at which a test can falsify something: another host key at the second exchange, more data than allowed, an extra packet at the start.
- **`broken_packets.rs`** makes hostile servers by chance. Each scenario has a number, and everything random in it follows from that number. So a failure can be repeated exactly. 1,500 run each time, and more on request. At the end the test checks its own statistics: did enough scenarios get as far as the login, the session, the new keys? A random test that always fails at the first packet would always be green and examine nothing.
- **`openssh.rs`** connects to a real `sshd`, with new keys in the middle of the data. It runs only on request, because it starts a server.

The brief also reports a test of the tests: 23 checks in the code were broken on purpose, one at a time, and each time a test failed ([line 220](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L220)).

## Why it is done this way

**Why only one channel?** The terminal shows one session. More channels would mean forwarding ports or several windows, and each function that does not exist cannot be attacked.

**Why no request to the host to show that it still lives?** The library has a function for it, but the session does not use it. TCP does the job: after 10 s of silence it asks, and when nothing at all has come from the host for 20 s it [gives up](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/ssh.rs#L44-L47).

**Why is an error always the end?** Repairing a damaged encrypted connection is not possible in SSH, and guessing would be dangerous. A new connection takes a moment.

## Common misreadings

**"The key is sent to the host for the login."** Only the public key and a signature are sent.

**"The window of SSH and the window of TCP are the same thing twice."** TCP's window protects the buffer of the connection, SSH's that of a single channel. With several channels in one connection, one must not block the others.

**"`none` as a login method is a hole."** It is a question. If a host really says yes, the terminal [tells the user](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L661-L667). [Chapter 23](23-session.md) explains why.

## In larger systems

OpenSSH's client can log in with several keys, with certificates, or through an *agent*, a program that keeps the key and only gives out signatures. It can share one connection between many sessions. Back-pressure exists in every system with streams, from Unix pipes to message queues, and it is often forgotten until a queue fills the memory.

## The rest of the crate

| Module | What it does |
| --- | --- |
| [`ident.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/ident.rs) | The version lines, with limits for what comes before. |
| [`sshwire.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/sshwire.rs) | SSH's data types: numbers, strings with their length, big numbers. Each read is checked against the bytes that are there. |
| [`namelist.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/namelist.rs) | Lists of names with commas, and the first common name. |
| [`sshnames.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/sshnames.rs) | The names and numbers of the protocol. |
| [`traffic.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/traffic.rs) | The buffers: one packet in, encrypted bytes out, and the queue for what must wait. |
| [`error.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/src/error.rs) | All errors. Each is final, apart from "no room" and wrong use. |

## Summary

- The login asks first what is accepted, offers the key, and then asks for the password.
- The signature contains the session id, so it is worthless in any other connection.
- Credit is given for what was read, not for what has arrived.
- Each part refuses more than it can hold. Together this stops a program on the host.
- After 1 GiB there are new keys, but not a new question and not another host key.

## Try it

- Repeat one scenario of a hostile server by its number: [lab 15](labs/15-network-and-ssh.md), step 7.
- Print without end in QEMU and press Ctrl+C: [lab 15](labs/15-network-and-ssh.md), step 5.

**1.** A dishonest host H1 gets your signature. At the same moment it opens a connection to host H2 and wants to log in there as you. Why does that fail?

<details>
<summary>Answer</summary>

Your signature covers the session id of the connection between you and H1. H2 has its own exchange with H1, thus a different session id, and checks the signature against that. H1 cannot choose the id, because it is a hash into which both sides put random values.

</details>

**2.** Somebody changes `adjust_window` so that credit is given as soon as data arrives. Everything seems to run faster. What have they broken?

<details>
<summary>Answer</summary>

The credit no longer depends on whether the terminal keeps up. In this code the buffers still have fixed sizes, so TCP would slow the host down in the end. But SSH's own limit would have lost its meaning, and with several channels one full channel would block all of them.

</details>

**3.** Why does the login state own the key through an `Arc` instead of borrowing it with `&SigningKey`?

<details>
<summary>Answer</summary>

A borrow would need a lifetime, and the runner would then be tied to the session that owns the key, while the session also owns the runner. A value cannot borrow from its own neighbour in the same struct. With `Arc` both are owners, and nobody has to prove who lives longer.

</details>

Next: somebody has to ask the questions and show the answers. [Chapter 23](23-session.md) is about the session as the user sees it.
