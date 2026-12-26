# 23b. Passwords, key files, and four seconds of work

A password travels from your fingers into the terminal and from there into the encrypted connection. A key lies on the SD card, which anybody can take out. Both must be usable for you and useless for others. If this chapter's code fails, a person who finds the card can log in on your servers.

**You need:** [chapter 23](23-session.md), [chapter 21b](21b-secrets-and-randomness.md) (wiping). **Code:** [`password.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/password.rs) and [`key_file.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/key_file.rs) in `crates/vts-session/src`, [`crates/vts-crypto/src/bcrypt.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-crypto/src/bcrypt.rs).

## The question

How do you protect a key with a passphrase that a person can remember? How do you do four seconds of work in a program whose main loop has a new round every 16 milliseconds? And how do you read a file that may have been prepared by an enemy?

## The idea

### Three secrets that are often confused

| | Password | Passphrase | Key |
| --- | --- | --- | --- |
| What is it for? | logs in on the host | opens the key file | logs in on the host |
| Who gets to know it? | the host | nobody but the terminal | nobody but the terminal |
| Where is it stored? | nowhere | nowhere | in `id_ed25519` on the card, encrypted if it was given a passphrase |

### Slow on purpose

Somebody has found your card and copied the file. Now they try passphrases, all words of a dictionary, on fast computers. The file cannot count their attempts or refuse them. The only defence is to make each attempt expensive.

So a passphrase is not used as a key directly. It first runs through a function that is slow by design, a *key derivation function*. The one here is called `bcrypt_pbkdf`. On the terminal it takes about 4.3 seconds, according to the [brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md#L202). You wait for it once, but whoever guesses pays for each guess. (A modern computer is much faster than this board, but it, too, needs the same number of steps for each attempt.)

An example with invented numbers. Say an attacker can make one guess in 10 ms. For a list of a million words they need 10,000 seconds, not quite three hours. For five random words out of a list of 7,776 there are about 2.8 × 10<sup>19</sup> possibilities, which would take some nine billion years. The slow function helps, but a good passphrase helps far more.

The *salt* belongs to it, too. These are random bytes that stand openly in the file and are mixed in. Without salt, one could calculate the keys of a million words once and use the list for every stolen file. With salt the work begins anew for each file.

## Typing a password

The screen shows nothing, not even stars, for they would betray the length. The whole type fits on one page:

[`crates/vts-session/src/password.rs`, lines 29 to 61](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/password.rs#L29-L61)

```rust
    /// A key press other than Enter.
    pub fn edit(&mut self, bytes: &[u8]) {
        match bytes {
            b"\x7f" | b"\x08" => self.backspace(),
            // Ctrl+U.
            b"\x15" => *self = Password::new(),
            // Not arrows and function keys.
            [0x1b, ..] => {}
            // Whole or not at all, so that no part of a character is left at the end.
            _ if self.0.len() + bytes.len() <= MAX_PASSWORD => {
                self.0.extend(bytes.iter().filter(|b| **b >= 0x20));
            }
            _ => {}
        }
    }

    // ...

impl Drop for Password {
    fn drop(&mut self) {
        // All that was ever written, also what was taken back.
        self.0.resize(MAX_PASSWORD, 0);
        wipe(&mut self.0);
    }
}
```

- `Vec::with_capacity(256)` was called at the beginning. A `Vec` that never exceeds its capacity never moves, so there is only one place to wipe.
- Slice patterns decide what a key means. `[0x1b, ..]` is "begins with the escape character, whatever follows": arrow and function keys.
- `if self.0.len() + bytes.len() <= MAX_PASSWORD`: a character that does not fit completely is not accepted at all.
- `drop` is the clever part. Suppose you have typed `secret1` and deleted the `1`. The `Vec` now has the length 6, but the 7th byte still lies behind it in memory. `resize` extends the length to all 256 bytes, and then `wipe` erases the whole place.

Backspace removes a whole character. In UTF-8 the following bytes of a character begin with the bits `10`, so [`backspace`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/password.rs#L45-L52) takes away bytes until it has removed one that does not.

After three wrong passwords the terminal ends the connection. OpenSSH's client does the same.

There is a last place where a password could show up: the log of the pressed keys, which exists for finding errors. When the session starts, it is [switched off](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs#L176-L177).

## The key file

### What is in it

The file `id_ed25519` has the format of OpenSSH. So you can also use it with `ssh` on a computer, and nobody has to trust a format that was invented here. OpenSSH [describes it](https://github.com/openssh/openssh-portable/blob/master/PROTOCOL.key). Between two lines of dashes there is base64 text, and in it:

```mermaid
flowchart TB
  subgraph open["Readable by everyone"]
    direction LR
    a["name of<br/>the format"] --> b["cipher, method,<br/>salt, rounds"]
    b --> c["public key"]
  end
  subgraph locked["Encrypted"]
    direction LR
    d["the same<br/>random number,<br/>twice"] --> e["public key,<br/>secret key"]
    e --> f["comment, then<br/>1, 2, 3..."]
  end
  open --> locked --> g["tag"]
```

If the passphrase is wrong, a wrong key comes out, and the tag does not fit. That is how the terminal knows it. The random number that stands there twice serves the same purpose for ciphers without a tag.

One restriction: `ssh-keygen` encrypts with AES unless told otherwise, and the terminal has no AES. The setup menu makes files with the right cipher ([chapter 24](24-settings-and-menu.md#making-an-ssh-key-without-stopping)). For other files the terminal shows the command that converts them.

### Reading what an enemy may have written

A file on a card can come from anybody. The type that takes it apart is small, and it is a pattern worth copying:

[`crates/vts-session/src/key_file.rs`, lines 90 to 118](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/key_file.rs#L90-L118)

```rust
/// Takes a file apart from its start.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], Problem> {
        let (bytes, rest) = self.0.split_at_checked(len).ok_or(Problem::NotAKey)?;
        self.0 = rest;
        Ok(bytes)
    }

    // ...
    fn string(&mut self) -> Result<&'a [u8], Problem> {
        let len = self.number()?;
        self.take(len as usize)
    }

    fn array<const N: usize>(&mut self) -> Result<&'a [u8; N], Problem> {
        self.string()?.try_into().map_err(|_| Problem::NotAKey)
    }

    fn end(&self) -> Result<(), Problem> {
        self.0.is_empty().then_some(()).ok_or(Problem::NotAKey)
    }
}
```

`Reader` holds the part of the file that has not been read. Each function takes something from the front and moves on. `split_at_checked` returns `None` if there is not enough. `?` turns that into the error `NotAKey`. So no function can read beyond the end, and no other code in this file has to think about lengths. If somebody writes a length of 4 billion into the file, the answer is "this is not a key".

`fn string(&mut self) -> Result<&'a [u8], Problem>`: the result borrows from the *file* (`'a`), not from the reader. So one can keep the public key and continue reading. Nothing is copied.

The function `read` makes use of it:

[`crates/vts-session/src/key_file.rs`, lines 178 to 188](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/key_file.rs#L178-L188)

```rust
if cipher != CIPHER || kdf != KDF {
    return Err(Problem::OtherCipher);
}
let tag = r.take(TAG)?.try_into().map_err(|_| Problem::NotAKey)?;
r.end()?;
let mut options = Reader(options);
let (from, rounds) = (options.string()?, options.number()?);
options.end()?;
if from.is_empty() || !(1..=MAX_ROUNDS).contains(&rounds) {
    return Err(Problem::OtherCipher);
}
```

The rounds are limited to 1,024. Rounds are the measure of the slow function, and new files have 32. A file with 4 billion rounds would keep the terminal busy for years, and one does not have to break in to do harm.

At the end comes a check whose purpose does not show at first sight:

[`crates/vts-session/src/key_file.rs`, lines 243 to 258](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/key_file.rs#L243-L258)

```rust
    let (public_again, secret) = (r.array::<32>()?, r.array::<64>()?);
    let _comment = r.string()?;
    if r.0.len() >= BLOCK || r.0.iter().zip(1..).any(|(b, n)| *b != n) {
        return Err(Problem::NotAKey);
    }
    #[expect(clippy::expect_used, reason = "the size is fixed")]
    let (seed, public_in_secret) = secret.split_first_chunk().expect("64 bytes");
    let key = Arc::new(SigningKey::from_seed(seed));
    // Two signatures of the same text, one with the right public key and one with another,
    // would give the secret away: both have the same secret number in them, so it can be
    // computed. So a wrong public key never signs.
    if public_again != public || !equal(public_in_secret, public) || !equal(key.public(), public) {
        return Err(Problem::NotAKey);
    }
    Ok(key)
}
```

The public key is in the file three times. All three must be equal, and equal to the one calculated from the secret key. Why so strict? An Ed25519 signature is calculated from both keys, and it contains a secret number that depends on the secret key and the text. Suppose a program takes the public key from the file and signs the same text twice, once with the right public key and once with a *false* one. From these two signatures anybody can calculate the secret key. And the first of the three copies is a weak point: it stands in the readable part of the file, which the tag does not cover. Whoever has the card can change it without knowing the passphrase. This terminal always calculates the public key from the secret one, so it would not sign with a false one in any case. The check is a second barrier, and it finds damaged files.

A test flips each single bit of a key file, one after the other, and [expects a refusal](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/tests/key_file.rs). The salt and the lowest bits of the rounds are exceptions in this test, since it uses a key that was made beforehand. In real use a change there leads to a different key, and the tag does not fit. [Another test](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/tests/key_file_memory.rs) gives the program its own memory allocator. It looks into every piece of memory that is given back, and searches it for parts of the key.

## Four seconds in small pieces

`bcrypt_pbkdf` repeats the same kind of work many times. Its structure is this:

```mermaid
flowchart TB
  p["passphrase"] --> r["one round:<br/>130 steps"]
  s["salt"] --> r
  r -->|"32 times"| r
  r --> b["32 bytes"]
  b -->|"2 blocks"| k["64 bytes of key"]
```

130 × 32 × 2 are 8,320 steps. On an ordinary computer one would put three loops into each other, and that would be it. Here 4 seconds would pass without a picture, and the watchdog would restart the board after two.

So the loops were turned inside out. The counters are no longer variables of a running function, but fields of a value:

[`crates/vts-crypto/src/bcrypt.rs`, lines 161 to 168](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-crypto/src/bcrypt.rs#L161-L168)

```rust
/// Do a little of the work, about as much as encrypting 4 KB. Returns
/// the keys when they are ready.
pub fn step(&mut self) -> Option<&Secret<N>> {
    if self.block < Self::BLOCKS {
        scrubbed(|| self.work());
    }
    (self.block == Self::BLOCKS && self.rounds != 0).then_some(&self.keys)
}
```

[`crates/vts-crypto/src/bcrypt.rs`, lines 177 to 202](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-crypto/src/bcrypt.rs#L177-L202)

```rust
fn work(&mut self) {
    if self.step == 0 {
        let mut hash = Sha512::new();
        if self.round == 0 {
            hash.update(&self.salt[..self.salt_len]);
            hash.update(&(self.block as u32 + 1).to_be_bytes());
        } else {
            hash.update(self.last.expose());
        }
        *self.hashed_salt.expose_mut() = hash.digest();
        self.blowfish.0 = PI;
        self.blowfish
            .expand(Some(self.hashed_salt.expose()), self.passphrase.expose());
    } else if self.step <= 2 * COST {
        let key = if self.step % 2 == 1 {
            &self.hashed_salt
        } else {
            &self.passphrase
        };
        self.blowfish.expand(None, key.expose());
    } else {
        self.finish_round();
        return;
    }
    self.step += 1;
}
```

`self.step`, `self.round` and `self.block` say where the work is. Each call of `work` does one small piece and moves the counter. Between two calls the calculation lies in memory as a value and costs nothing. One can drop it at any time, and its `Drop` wipes everything.

The session takes 32 of these steps for each frame:

[`crates/vts-session/src/lib.rs`, lines 943 to 953](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L943-L953)

```rust
fn unlock(&mut self) -> Step {
    let Some(Unlocking { locked, work }) = &mut self.unlocking else {
        return Step::Idle;
    };
    for _ in 1..BCRYPT_STEPS {
        work.step();
    }
    // Once the work is done, further steps only return the keys.
    let Some(keys) = work.step() else {
        return Step::Slow;
    };
```

8,320 / 32 are 260 frames of 16 ms, a little more than 4 seconds. The brief gives 4.3 seconds, measured on the board, and 10.6 ms for 32 steps. In the meantime the cursor blinks, and Ctrl+C still [ends the attempt](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L509-L514).

This is the same idea as in the key exchange ([chapter 22](22-ssh.md#states-that-carry-their-data)) and in the futures of [chapter 19](19-async-without-a-runtime.md). There the compiler turns a function into a value with a bookmark. Here a person has done it, since the bookmark is only three numbers.

### Rust note: calculated for the size that is needed

[`crates/vts-crypto/src/bcrypt.rs`, lines 119 to 124](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-crypto/src/bcrypt.rs#L119-L124)

```rust
impl<const N: usize> Bcrypt<N> {
    /// Results of [`HASH`] bytes that are needed.
    const BLOCKS: usize = {
        assert!(N > 0 && N <= HASH * HASH);
        N.div_ceil(HASH)
    };
```

**Looks like** a constant with an unusually long value.

**Really is** a small program that runs in the compiler. `Bcrypt<N>` makes `N` bytes of key. How many blocks of 32 are needed for that is calculated for each `N`, and the `assert!` refuses sizes that make no sense. For `Bcrypt<0>` there would be no program, but an error while compiling.

**Without it** the number would be calculated in each call, and a wrong size would only show at run time.

**Also used in** [chapter 5b](05b-rust-at-compile-time.md), which shows several such checks.

### The only cipher code written here

HACL\* contains no `bcrypt`. So this function is the project's own Rust code, without a proof. Two things reduce the risk. It is compared with OpenBSD's code on random inputs. And an error would come to light at once: a file from the terminal could not be opened by OpenSSH, or the other way round.

The function reads tables at places that depend on the passphrase. A program running at the same time on the same processor could measure that through the cache. On this terminal no second program runs.

## After unlocking

The passphrase is wiped as soon as the calculation has started, and its hash when the calculation is over. The key becomes an `Arc<SigningKey>` and stays in the session until the terminal is switched off. So the passphrase is asked for once and not at each new connection.

That is a decision between comfort and protection. Whoever can read the memory of the running terminal can take the key. Whoever has only the card still needs the passphrase, if there is one.

An empty passphrase means: "without the key, please". Then the password is next. That is also the way if there is no key file.

## Why it is done this way

**Why not a faster and more modern function than bcrypt?** OpenSSH's file format knows only this one. A format of our own could not be read on a computer.

**Why is the key read only when the host asks for it?** Not every host accepts keys. If it does not, nobody has to type a passphrase for nothing.

**Why are passwords limited to 256 bytes?** So that the place has a fixed size from the start and never has to grow. That is far more than a person types.

## Common misreadings

**"The passphrase is sent to the host."** Never. It opens the file, and that is all.

**"The file is encrypted, so the card may be lost."** Then the quality of the passphrase decides. Remove the public key of the lost file from the hosts.

**"The work goes on in the background."** There is no background. Each frame does a piece, or nothing happens.

## In larger systems

On a computer, `ssh-agent` keeps unlocked keys, and special chips or security keys hold them so that they never leave the device. Password managers and disk encryption use the same principle of an expensive function. Newer ones also need much memory, so that graphics cards have less of an advantage.

## Summary

- The passphrase protects the file on the card, and the host never sees it.
- A slow function makes guessing expensive, and salt prevents work in advance.
- `Password` never grows, and wipes its whole place at the end.
- The key file is not trusted: each length is checked, the rounds are limited, and all copies of the public key must fit.
- 8,320 steps are spread over 260 frames. The loops became fields of a value.

## Try it

- Make a key with `ssh-keygen` in the terminal's format and read it with the test: [lab 16](labs/16-secrets-and-keys.md), steps 4 and 5.

**1.** Why does `Drop` for `Password` call `resize` and not only `wipe`?

<details>
<summary>Answer</summary>

`wipe` gets the bytes up to the present length. Deleted characters lie behind it, in the part of the capacity that no longer counts. `resize` brings the length to 256 bytes, so that `wipe` reaches everything that was ever written.

</details>

**2.** The limit of 1,024 rounds is 32 times the usual value. How long would such a file take on the board?

<details>
<summary>Answer</summary>

32 times 4.3 seconds, thus about 2 minutes and 18 seconds. That is annoying, but it ends. The user can also cancel it. Without a limit, a file could demand years.

</details>

**3.** With 64 steps per frame the user would wait only half as long. Why is that not done?

<details>
<summary>Answer</summary>

32 steps take 10.6 ms of the 16 ms of a frame. 64 would take 21 ms, more than a whole frame. Pictures would come late, and the keyboard would react more slowly. The number of steps is a compromise between waiting and smoothness.

</details>

Next: where do the host's name, the language and the font come from? [Chapter 24](24-settings-and-menu.md) is about the settings and the menu.
