# 23. The session: whom do you trust?

Between the SSH client and the person at the keyboard there is one more part. It asks the questions, understands the answers, reads files from the card, and says in plain language what went wrong. It also has a duty that is often overlooked: nobody but the terminal itself may ask a question in the terminal's name. A host that could draw a false "Password:" on the screen would get your password without breaking any cipher.

**You need:** [chapter 22](22-ssh.md), [chapter 22b](22b-ssh-login-and-shell.md), [chapter 19](19-async-without-a-runtime.md) (jobs). **Code:** [`crates/vts-session/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs), [`known_hosts.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/known_hosts.rs) next to it, [`crates/vts-kernel/src/input.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs).

## The question

SSH tells us that the host owns a certain key. How does the terminal find out whether this is the *right* host? And how does it show the user text from a machine it does not trust yet?

## The idea

### The first meeting

You are to meet a business partner whom you know only by telephone. Somebody comes and says: "It is me." Their passport is genuine, but you do not know what name should be in it. So you call a common friend, who describes the passport to you. It fits, and you write down its number. At each later meeting you compare the number. If one day it is another one, you do not shrug your shoulders. You leave.

This is how SSH works. The passport is the host key. The number is its *fingerprint*, a hash of the key. The notebook is the file `known_hosts`. The procedure is called *trust on first use*: the first time a person has to check, from then on the machine does.

A fingerprint looks like this. It is the SHA-256 of a public key, written with letters and digits (base64), and `ssh-keygen -l` shows the same:

```text
SHA256:gNSIRW+2Iyiuvsdp/bgjy38bvWHw6wQm3tuoXrl3WjQ
```

(It belongs to no host. The key of this example consists of 32 bytes with the value 7.)

Where is the weak point? At the first meeting. If you press Y without comparing, you trust whoever happens to be there. No program can take that away from you.

### Between three neighbours

```mermaid
flowchart TB
  k["keyboard"] -->|"bytes of keys"| s["Session"]
  s -->|"text"| d["screen"]
  n["network"] -->|"bytes, one step at a time"| s
  s -->|"bytes"| n
  s -->|"a job"| c["SD card"]
  c -->|"the outcome"| s
```

The session knows none of its neighbours. It has functions, and somebody else calls them. This is the sans-IO style of the last chapter, one level higher. Keys come in as bytes, the text for the screen goes out as bytes. If the session needs a file, it cannot open it. It lays a *job* on the table: "read `known_hosts`". The kernel fetches it, has the card do it, and brings the *outcome* a few frames later.

Therefore 54 tests of whole sessions run on a Mac within moments, with a host, a keyboard and a card that do not exist. And in the whole crate `unsafe` is [forbidden](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L21): `#![forbid(unsafe_code)]`.

## Where it is, in four small types

A common way to write such a program is a single list of states: "waits for host key", "reads file", "waits for password" and so on. Here several things can be under way at the same time. The user is asked for a password, and a text from the host arrives. So there are several small types:

| Type | Question | Values |
| --- | --- | --- |
| [`State`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L111-L119) | How far is the connection? | `Connecting`, `Login`, `Shell`, `Ended` |
| [`Ask`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L86-L92) | What is the user being asked? | `Nothing`, `HostKey`, `Password`, `Passphrase` |
| [`Check`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L102-L108) | How far is the file of known hosts? | `Read`, `Save` |
| [`Unlocking`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L95-L98) | Is a key being unlocked? | the locked key and the work so far |

`Ask` shows once more why Rust's enums are worth so much. `Ask::Password(Password)` *contains* what has been typed. If the question ends, the value ends, and the password is wiped. There is no field `password` in which something could be left over.

### One step

The kernel calls `step` again and again in each frame, until nothing moves any more, the time is up, or a slow piece of work was done ([chapter 22](22-ssh.md#who-turns-the-crank)). In shortened form, it does this:

1. Take text of the host out of the connection, as long as there is room for the screen.
2. If a key is being unlocked, do a part of that, and nothing else.
3. If a password is ready, hand it over.
4. If the shell is open, send the next part of a pasted text, or else the keys that were typed.
5. Call `progress` of the SSH client, and react to the event.

The fifth point contains a detail that everybody who learns Rust meets sooner or later:

[`crates/vts-session/src/lib.rs`, lines 596 to 605](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L596-L605)

```rust
    // Copied, because the event borrows the runner.
    let next = match runner.progress() {
        Ok(event) => Next::from(event),
        Err(e) => return self.fail(e),
    };
    match self.handle(next) {
        Step::Idle if taken => Step::Again,
        step => step,
    }
}
```

### Rust note: copied, because it is borrowed

**Looks like** an unnecessary conversion from `Event` to `Next`.

**Really is** the end of a borrow. `Event<'_>` may contain a text that still lies in the buffer of the runner. As long as the event lives, the runner is borrowed, and the runner is a field of the session. `self.handle(...)` needs `&mut self`, the *whole* session. The compiler refuses both at the same time.

`Next` is almost the same enum, but it owns its texts as `String`. `Next::from(event)` copies, and after that the borrow is over.

**Without it** one would have to rebuild the session so that `handle` does not need the runner. But it does need it, for the answers.

**Also used in** many Rust programs, with the advice: if two parts of a struct are in each other's way, end one borrow before the next begins. The copy has a second use here. On the way the text is cleaned, so a raw text of the host cannot get any further.

## Who are you?

The event `HostKey` arrives when the signature is right. Now the file `known_hosts` is read from the card. Its format is that of OpenSSH, one line for each host:

```text
host.example ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcH
```

The search returns one of four answers:

[`crates/vts-session/src/known_hosts.rs`, lines 62 to 81](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/known_hosts.rs#L62-L81)

```rust
/// Look for the host, by the `name` it has in the file, and its key.
pub fn look_up(file: &[u8], name: &str, key: &[u8; 32]) -> Found {
    let key = encoded(key);
    let mut found = Found::Nothing;
    for (number, line) in (1..).zip(file.split(|b| *b == b'\n')) {
        let Some(line) = Line::of(line, name) else {
            continue;
        };
        let same = line.key == key.as_bytes();
        match line.marker {
            // Whatever other lines say.
            Some(b"@revoked") if same => return Found::Revoked(number),
            Some(_) => {}
            None if same => found = Found::Known,
            None if found == Found::Nothing => found = Found::Other(number),
            None => {}
        }
    }
    found
}
```

A few things to read:

- `(1..).zip(...)` numbers the lines. `1..` is a range without an end, and `zip` pairs it with the lines until these run out.
- `let Some(line) = ... else { continue; }` passes over lines that are not about this host, comments and other types of key.
- In the `match`, the order matters. A revoked key ends the search at once. A line with the right key wins against one with another key, since a host may have several lines.

And this is what the session makes of it:

```mermaid
flowchart TB
  k["host key,<br/>signature<br/>is right"] --> f{"What does the<br/>file say?"}
  f -->|"this key"| ok["go on,<br/>no question"]
  f -->|"another key, or revoked"| no["blocked,<br/>with the<br/>line number"]
  f -->|"nothing about this host"| q["show the fingerprint, ask"]
  f -->|"card cannot be read"| m{"seen since the<br/>terminal was started?"}
  m -->|"the same key"| ok
  m -->|"other key"| no
  m -->|"no"| q
  q -->|"N"| e["end"]
  q -->|"Y"| r["read the file<br/>again, then<br/>save the key"]
  r --> ok
```

Three decisions are worth a closer look.

**No way round the block.** With another key, there is no question "Do you want to go on anyway?" People press Y at such questions. Whoever knows why the key has changed opens the setup menu and has the old one forgotten ([chapter 24](24-settings-and-menu.md)). That takes a moment longer, and this is intended.

**Read again before saving.** Between the question and the Y, minutes can pass. Perhaps there is another card in the slot by now, with a `known_hosts` of its own. If the terminal wrote its old copy, it would destroy the lines of that file. So `Check::Read { accepted: true }` reads once more and looks again.

**The file has the last word.** The session also remembers a key that it has found in the file or saved there. But this counts only if the card cannot be read. If you delete a line in the file with a computer, you will be asked again. There is one exception: a key that you accepted but that could not be saved. It counts until the terminal is switched off, and is saved at the next connection if the card works again.

What is not supported: lines in which the host's name is hidden as a hash (they begin with `|1|`). They need SHA-1, which this terminal does not have. They are passed over, and the user is asked.

### A pattern with stars

Names in the file may be patterns, such as `*.example.org`. The function for it is short, but it avoids a trap:

[`crates/vts-session/src/known_hosts.rs`, lines 131 to 156](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/known_hosts.rs#L131-L156)

```rust
fn matches(pattern: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n) = (0, 0);
    // Behind the last star, and where in the name it stopped.
    let mut star = None;
    while let Some(here) = name.get(n) {
        match pattern.get(p) {
            Some(b'*') => {
                p += 1;
                star = Some((p, n));
            }
            Some(c) if *c == b'?' || c.eq_ignore_ascii_case(here) => {
                p += 1;
                n += 1;
            }
            _ => {
                // One more character for the star.
                let Some((after, from)) = star else {
                    return false;
                };
                star = Some((after, from + 1));
                (p, n) = (after, from + 1);
            }
        }
    }
    pattern.iter().skip(p).all(|b| *b == b'*')
}
```

The usual way is recursion: at a star, try all possibilities. With `*a*a*a*a*b` and a long name that takes an enormous amount of time, and the file may come from a stranger. Here only the *last* star is remembered. If something does not fit, this star takes one more character, and the search goes on from there. Earlier stars never have to be tried again.

## Text from a stranger

A host may send text before the login, a *banner*, for example "Authorised persons only". It must be shown. But a terminal obeys control characters ([chapter 13](13-escape-sequences-and-grid.md)). A hostile host could clear the screen and write:

```text
Passphrase (empty: log in without the key) for id_ed25519:
```

while the terminal is in fact asking for the *password*, which goes to the host. You would type your passphrase, and the host would have it.

Two measures prevent that. First, all control characters are removed:

[`crates/vts-session/src/lib.rs`, lines 1119 to 1131](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L1119-L1131)

```rust
fn clean(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\r' => {}
            '\n' => out.push_str("\r\n"),
            '\t' => out.push(' '),
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
    }
    out
}
```

`is_control` also covers the escape character with which all commands begin. What remains is harmless text.

Second, every row gets a mark. Harmless text could still *look* like a question of the terminal. So it is shown like this:

```text
The host says:
| Authorised persons only.
| Passphrase (empty: log in without the key) for id_ed25519:
```

[`marked`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L1133-L1155) puts `| ` in front of each row of the *screen*, not of each line of the text. This is the subtle part. A very long line would be broken by the terminal, and its second half would stand at the beginning of a row without a mark. The host could calculate exactly where. So the function breaks the lines itself, before the terminal would do it. For a character outside ASCII it assumes a width of two columns, the most that is possible.

If a question was open, it is shown once more after the banner. So the last words before your answer are the terminal's own.

Some texts are not shown at all. If the connection ends before the host key was accepted, the reason given by the other side is [left out](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L702-L709). At that time it can come from anybody on the way.

### The host that asks for nothing

A host may let a user in without any proof. That sounds friendly. But then a shell is open, and in the shell the host can print what it likes, for example `Password for you@host:`. It would look as if the terminal had asked. The trick is known from the program PuTTY, where it got the number [CVE-2021-36367](https://www.cve.org/CVERecord?id=CVE-2021-36367). When the login succeeds although neither a key nor a password was sent, the terminal says so:

```text
The host let you in without a key or password. If it asks for one now, the question is not from this terminal.
```

### The honest limit

Once the shell is open, the whole screen belongs to the host. That is the purpose of a terminal, and no trick can change it. Only the setup menu is certain to come from the terminal, because the key Print Screen never goes to the host.

## The shell is open

From now on what is typed goes to the host, apart from the keys that the terminal keeps for itself, such as Print Screen and those for [looking back and copying](14b-selecting-and-looking-back.md). The buffer for it holds 1,024 bytes. That is enough for a person, but the terminal itself also "types": a program on the host can ask "where is the cursor?", and the answer goes the same way as the keys. A hostile program could ask a thousand times and never read. Then the buffer would be full of answers, and there would be no room for your Ctrl+C.

Therefore [`room_for_answers`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L432-L439) keeps 256 bytes that answers cannot take. This helps against answers, not against everything: if the host takes nothing for long enough, the keys themselves fill the buffer. A key that does not fit is dropped completely and counted. Half an arrow key would be worse than none.

Held keys follow a stricter rule. A repeat is taken only while no bytes wait in the buffer ([`takes_repeats`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L441-L445)). Otherwise repeats would fill the room for fresh keys, and they would run on the host before your Ctrl+C.

A pasted text does not go through this buffer: it is sent beside it in parts of 4 KiB, and Ctrl+C leaves out what has not been sent yet. Before it pastes a text with line ends, the terminal asks, unless the program on the host can tell pasted text from typed text. In the other direction a host can put text into the clipboard with OSC 52, but it can never read it. [Chapter 14b](14b-selecting-and-looking-back.md) explains both.

### Rust note: a trait that the kernel does not use

In `vts-core` there is a description of "something that carries bytes to and from a host":

[`crates/vts-core/src/lib.rs`, lines 245 to 255](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/lib.rs#L245-L255)

```rust
/// Byte stream to and from the host (SSH channel on the Pi, PTY on the
/// desktop).
pub trait Transport {
    /// Copy bytes the host has sent into `buf`. Returns how many were
    /// copied; `Ok(0)` means nothing is pending right now. Never waits.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError>;

    /// Queue bytes for the host. Returns how many were accepted, which may
    /// be fewer than `data.len()` when the send buffer is full. Never waits.
    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError>;
}
```

**Looks like** the central interface between terminal and SSH.

**Really is** used only by the desktop version. There [`Pty`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-desktop/src/pty.rs#L173-L200) implements it, with a local shell instead of SSH. The kernel calls the functions of `Session` directly. It needs more than reading and writing: jobs for the card, the reason of a failure, the end of a frame. An interface so wide would fit only one implementation.

**Without it**, the desktop version would work just as well with an ordinary type. The trait documents a contract: "Never waits", "how many were accepted".

**Also used in** the same way: `Keyboard` in the same file. When you read a Rust project, always ask who implements a trait, and who calls it. The answer can be: nobody here.

## The end, and a new beginning

A session ends for many reasons: `exit`, a dead network, a host with a changed key, a hostile packet. All paths lead to one function, [`end`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L1007-L1027):

1. The last output of the host is still shown.
2. If the shell was open, the modes of the terminal are reset. Perhaps the connection broke in the middle of an editor, with a hidden cursor, mouse reports and a second screen. The constant [`RESET`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L76-L83) switches all of it back. The text on the screen stays.
3. Question, key work, open jobs and the rest of a pasted text are dropped. A job that is already with the card cannot be called back. A note makes sure that its outcome is ignored.
4. A message in the user's language appears, and "Enter: connect again".

When the farewell message has been sent, `self.runner = None` drops the whole SSH client. Its keys are wiped by their `Drop`. According to the [brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L240), a pulled network cable led to the message after 16 seconds on the board.

Enter sets a flag, the kernel's state machine goes back to `Waiting` ([chapter 22b](22b-ssh-login-and-shell.md#the-states-around-it)), and everything starts again, with fresh random numbers.

## How safe is it?

The project describes its limits openly in [`SECURITY.md`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/SECURITY.md) and in the [security model of the brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#security-model). As a reader of these chapters you know enough to judge them:

| Limit | What it means |
| --- | --- |
| Whoever has the SD card has the settings and the key file. | Give the key a passphrase. They could also replace the program on the card, and no passphrase helps against that. |
| Whoever can plug in a USB device can type. | There is no check of keyboards. |
| The firmware of the Raspberry Pi is closed and is trusted. | It runs before the kernel and beside it. |
| All code runs with full rights. | An error in any part that is not caught endangers everything. That is why so much is checked and limited. |
| No key exchange against quantum computers. | Whoever records a connection today may perhaps be able to read it one day. |
| Updates are not automatic. | Only the newest release gets fixes, and you have to put it on the card yourself. |

## Why it is done this way

**Why does the terminal not offer to replace a changed key?** Because a changed key is exactly what an attack looks like, and the moment in which you want to work is the worst one for such a decision.

**Why are questions answered with Y also in Ukrainian?** The key counts, not the letter. On that layout the key at the place of Y gives `н`, and [`answer`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L515-L525) accepts both.

## Common misreadings

**"The fingerprint is secret."** It is public. It must be *right*, so get it by another way than this connection.

**"Without control characters, text is harmless."** It can still lie. Hence the marks.

**"`job_done` always belongs to the present connection."** The connection for which the file was wanted may have ended. That is what `job_taken: Option<bool>` is for.

## In larger systems

OpenSSH asks for the same reason, and with a changed key it refuses as well, unless its settings say otherwise. Large organisations avoid the first question with certificates: an authority signs all host keys, and the client knows only the authority. Browsers do the same with their certificates.

## Summary

- The session knows neither network, screen nor card. It has functions, and jobs that others carry out.
- The first fingerprint must be compared by a person. After that, `known_hosts` does it.
- Another key blocks the connection. There is no "go on anyway".
- Text of the host loses its control characters and gets a mark on every row.
- When the shell is open, the host controls the screen. Only the setup menu is certainly ours.

## Try it

- Connect in QEMU to a host, then change its key and connect again: [lab 15](labs/15-network-and-ssh.md), step 4.

**1.** The card is taken out, and you connect to a host that was found in the file ten minutes ago. What happens? And after switching off and on?

<details>
<summary>Answer</summary>

The file cannot be read, but the session still has the key in `checked_host`. If it is the same, the connection goes on. After a restart this memory is empty. The terminal says that the card cannot be read, shows the fingerprint and asks.

</details>

**2.** Why does `marked` count characters outside ASCII as two columns wide, although most take only one?

<details>
<summary>Answer</summary>

If it guessed too small, the terminal would break the row earlier than expected, and the rest would stand in a row without a mark. If it guesses too large, the row is only shorter than necessary. The error is on the safe side.

</details>

**3.** A colleague suggests showing the banner exactly as the host sends it, since many hosts have nice coloured banners. What do you answer?

<details>
<summary>Answer</summary>

Colours are control sequences, and with them come all others: moving the cursor, clearing the screen, hiding text. To allow only some of them would mean to write a second, careful parser. The gain is a coloured line, the risk a false question.

</details>

Next: the user's own secrets. [Chapter 23b](23b-passwords-and-key-files.md) shows how a password is typed and a key file is opened.
