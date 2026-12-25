# 21. Cryptography, and calling C from Rust

Between the terminal and the host there are cables, switches and computers of other people. Whatever you type passes through them, your password included. Cryptography makes sure that these computers can carry the bytes but neither read nor change them. This chapter explains the five tools that SSH needs, without mathematics. Then it shows where the tools come from: C code that was proven correct, and a careful border between it and Rust.

**You need:** [chapter 4](04-rust-to-read.md), [chapter 5](05-rust-without-a-system.md) (unsafe, `extern "C"`, `repr`). **Code:** [`crates/vts-crypto`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs), [`crates/vts-crypto/cbuild.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/cbuild.rs), [`third_party/hacl-star`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/third_party/hacl-star).

## The question

How do two computers that have never met agree on a secret while everybody listens? And how can a safe language use code of an unsafe one without losing its safety at the border?

## The idea

There are five tools. Each solves one problem, and each leaves one open for the next.

### Hash: a fingerprint of data

A *hash function* takes data of any length and calculates a short number of fixed length from it. The same data always give the same number. Nobody knows a way to find two different inputs with the same result, or to find an input for a given result. SHA-256 gives 32 bytes. These are real values:

| Input | SHA-256, the first 8 of 32 bytes |
| --- | --- |
| `abc` | `ba7816bf 8f01cfea` |
| `abd` | `a52d159f 262b2c6d` |

One letter was replaced by its neighbour, and nothing in the result is similar. (You can check it: `printf abc | shasum -a 256`.) So a hash can stand for a long text. If the hashes are equal, one can rely on it that the texts are equal.

A hash alone proves nothing about the sender, because everybody can calculate it.

### Stream cipher: a secret noise

Take a secret *key* and make a long row of numbers from it that looks like noise. Combine each byte of the text with a byte of the noise by *exclusive or* (XOR). The receiver has the same key, makes the same noise and applies it again. Two times the same XOR cancel out. A toy example with invented noise:

| | | | |
| --- | --- | --- | --- |
| text `ls` | `0x6c` | `0x73` | |
| noise | `0x9a` | `0x41` | from the key |
| on the wire | `0xf6` | `0x32` | text XOR noise |
| noise again | `0x9a` | `0x41` | the same |
| text | `0x6c` | `0x73` | `ls` |

The *stream cipher* used here is ChaCha20 ([RFC 8439, section 2.4](https://www.rfc-editor.org/rfc/rfc8439.txt)). Besides the key it takes a *nonce*, a 'number used once'. Each packet has another nonce, and so gets other noise.

The word 'once' is meant strictly. If two texts are encrypted with the same noise, a listener can XOR both results. The noise cancels out, and what remains is one text XOR the other. From this both can often be found.

A cipher hides the text, but it does not protect it. Whoever flips a bit on the wire flips the same bit in the text. If they know that the text is `ls`, they can turn it into something else without knowing the key.

### MAC: a seal

A *message authentication code* is a short number calculated from the message *and* a secret key. The sender attaches it, and the receiver calculates it again. If somebody has changed a bit, the two do not agree. Without the key nobody can calculate a fitting one. The function used here is Poly1305, and its result, the *tag*, has 16 bytes. A Poly1305 key may be used for one message only. So a new one is made from the noise for each packet.

Cipher and seal need a key that both sides know. How do they get it?

### Key agreement: a secret in public

This is the tool that surprises most people. Two parties talk in public, and at the end both know a number that no listener knows. A toy version with small numbers:

1. Both know a public rule: 'multiply 5 by itself so many times, and keep the remainder after division by 23'.
2. The terminal chooses a secret: 6. It calculates 5⁶ = 15,625, remainder **8**, and sends the 8.
3. The host chooses a secret: 15. It calculates 5¹⁵, remainder **19**, and sends the 19.
4. The terminal calculates 19⁶, remainder **2**. The host calculates 8¹⁵, remainder **2**.

Both have the 2. The listener has seen 8 and 19 and would have to find out how often the 5 was multiplied. With 23 that is a matter of trying. With numbers of 32 bytes, nobody knows a way for the computers of today.

The real function is *X25519*. It works with points on a curve in place of remainders, but steps 2 to 4 are the same: a *secret key*, a *public key* made from it, and a *shared secret*. The toy also shows a trap. If the host sent a 0 for its public number, the result would be 0, whatever our secret is. X25519 has such values, too. The code has to refuse them.

One problem remains. The terminal has agreed on a secret with *somebody*.

### Signature: a proof of identity

A *signature* also uses a pair of keys. With the secret key one can sign a message. With the public key everybody can check the signature, and nobody can make one. The host has such a pair, its *host key*. If it signs the conversation, the terminal knows who is at the other end, provided it knows the public key. The user may have a pair too, and can log in without a password.

The method is Ed25519 ([RFC 8032](https://www.rfc-editor.org/rfc/rfc8032.txt)).

### All five together

```mermaid
flowchart TD
  rnd["Random numbers"] --> ka["Key agreement X25519:<br/>a shared secret"]
  ka --> h["Hash SHA-256:<br/>a fingerprint of the exchange,<br/>and keys from the secret"]
  h --> sig["Signature Ed25519 of the fingerprint:<br/>it is the right host"]
  h --> c["Cipher ChaCha20:<br/>nobody can read"]
  h --> m["MAC Poly1305:<br/>nobody can change"]
```

[Chapter 22](22-ssh.md) puts them into order. Where random numbers come from, and how secrets disappear again, is the subject of [chapter 21b](21b-secrets-and-randomness.md).

## Where the functions come from

The calculations consist of a few hundred lines each, and it is said that one should never write them oneself. The dangers are special. A mistake may show only for one input in 2^150, so no test will ever find it. And a function can give the right result and still betray the secret: if it takes a little longer for a 1 than for a 0, somebody can measure that. Good code therefore has no branch and no table look-up that depends on a secret.

The project uses [HACL\*](https://github.com/hacl-star/hacl-star). Its authors wrote the functions in a language in which one can also write proofs. A program checked the proofs and then generated C code. This is what the claims rest on, as the project's brief states them (["SSH and crypto"](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md#L162)):

| | |
| --- | --- |
| Proven by the authors of HACL\* | the C code calculates what the standards say, stays inside its memory, and has no branches or addresses that depend on secrets |
| Trusted without a proof | the tools for the proofs, five statements about Ed25519, a few header files written by hand, and the C compiler |
| Checked by the project | the whole C code in use was read, tables and constants were calculated again, and the results were compared with standards and with other people's code |
| Not covered by any test | carries that occur in about 1 of 2^150 cases; there the proof is all there is |

One function is missing from HACL\*. The slow calculation for passphrases, `bcrypt_pbkdf`, is the project's own Rust code. It is not proven ([chapter 23b](23b-passwords-and-key-files.md#the-key-file)).

The C files lie unchanged in `third_party/`, with a list of their checksums. `make vendor-check` compares them.

## Calling C

C is a language close to the machine. The C function that checks a signature gets three addresses and a length. It does not know how much memory lies behind an address. If the caller is wrong, the function reads or writes somewhere else, and nothing reports it.

For Rust such a function is declared:

[`crates/vts-crypto/src/ffi.rs`, lines 17 to 47](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/ffi.rs#L17-L47)

```rust
unsafe extern "C" {
    pub(crate) fn Hacl_Curve25519_51_secret_to_public(public: *mut u8, secret: *const u8);
    pub(crate) fn Hacl_Curve25519_51_ecdh(
        out: *mut u8,
        secret: *const u8,
        public: *const u8,
    ) -> bool;

    // ...
    pub(crate) fn Hacl_Ed25519_verify(
        public: *const u8,
        len: u32,
        message: *const u8,
        signature: *const u8,
    ) -> bool;

    pub(crate) fn Hacl_Chacha20_chacha20_encrypt(
        len: u32,
        out: *mut u8,
        input: *const u8,
        key: *const u8,
        nonce: *const u8,
        counter: u32,
    );
    pub(crate) fn Hacl_MAC_Poly1305_mac(out: *mut u8, input: *const u8, len: u32, key: *const u8);
```

- `unsafe extern "C"` says: these functions exist elsewhere, with C's way of passing arguments. The word `unsafe` stands here because *the declaration itself* can be wrong.
- `*const u8` is an address for reading, `*mut u8` one for writing. This is all that C says about its parameters.
- A border of this kind is called a *foreign function interface*, FFI.

Every call is packed into a safe function. This one checks a signature:

[`crates/vts-crypto/src/lib.rs`, lines 280 to 293](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L280-L293)

```rust
/// Whether `signature` is `public`'s Ed25519 signature of `message`. All of
/// it is public data.
pub fn ed25519_verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    // SAFETY: 32, `len` and 64 bytes, only read.
    !small_order(public)
        && unsafe {
            ffi::Hacl_Ed25519_verify(
                public.as_ptr(),
                len32(message),
                message.as_ptr(),
                signature.as_ptr(),
            )
        }
}
```

| The contract of this call | |
| --- | --- |
| The promise | there are 32, `len` and 64 readable bytes behind the three addresses |
| Who keeps it | the types: `&[u8; 32]` and `&[u8; 64]` cannot have another length, and a slice knows its own |
| The safe boundary | the crate `vts-crypto`; the module `ffi` is private, so nobody else can call C |

With the C function a caller could exchange `public` and `signature`, and it would run. With the Rust function that is a type error, since the two have different sizes.

### What the wrapper adds

HACL\* leaves some duties to its caller. The wrapper fulfils them in a way that nobody can forget:

[`crates/vts-crypto/src/lib.rs`, lines 191 to 200](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L191-L200)

```rust
pub fn x25519(secret: &[u8; 32], public: &[u8; 32]) -> Option<Secret<32>> {
    let _quiet = quiet();
    let mut shared = Secret::zero();
    // SAFETY: all three point to 32 bytes and do not overlap.
    let ok = unsafe {
        ffi::Hacl_Curve25519_51_ecdh(shared.0.as_mut_ptr(), secret.as_ptr(), public.as_ptr())
    };
    wipe_stack::<DEEP>();
    ok.then_some(shared)
}
```

This is the trap with the 0 from above. The C function returns `false` if the result is all zeros. A C programmer can overlook that. Here the secret is inside an `Option`. To get at it, the caller has to deal with `None`, and [RFC 8731, section 3](https://www.rfc-editor.org/rfc/rfc8731.txt) says what to do then: end the connection.

`small_order(public)` in the function before is a similar case. There are a few public keys for which one can make signatures that fit many messages. The crate has [a list of them](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L246-L269), and such keys are refused.

And `SigningKey` keeps the secret and the public key [in one value](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L202-L208). There is no function that takes them one by one. Why? If a program signs with a public key that does not belong to the secret one, the signature can give the secret away. A comment could warn of it. A type makes it impossible.

## The compiler believes every word

Look at the declarations again. Suppose that somebody mixes up two parameters, and writes the length of the message after the message. Everything still compiles. Rust believes its declaration, C believes its own, and the linker compares only names. At run time, the C function takes the length for an address.

A usual answer is a tool that generates the declarations from the C headers. The project has another one: it lets the C compiler compare the two. This happens in the *build script*, `build.rs`. Cargo compiles and runs this small program on the developer's computer before it builds the crate.

```mermaid
flowchart TB
  ffi["ffi.rs:<br/>declarations in Rust"] --> script["build script"]
  script --> decl["declarations.c:<br/>one claim for each function"]
  hdr["headers of HACL*"] --> clang["clang"]
  decl --> clang
  clang -->|"all claims true"| ok["the C code is compiled"]
  clang -->|"one claim false"| no["the build stops"]
```

The script reads `ffi.rs` as text. It cuts out the `extern` block and takes each function apart. Here is the end of that loop:

[`crates/vts-crypto/cbuild.rs`, lines 165 to 180](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/cbuild.rs#L165-L180)

```rust
    let parameters: Vec<String> = parameters
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .map(|p| self.c_type(p.split_once(": ").expect("a type").1.trim()))
        .collect();
    let result = match result.strip_prefix("-> ") {
        Some(result) => self.c_type(result),
        None if result.is_empty() => "void".into(),
        None => panic!("not understood: `{function}`"),
    };
    let parameters = parameters.join(", ");
    c += &format!(
        "_Static_assert(__builtin_types_compatible_p(__typeof__({name}), \
         {result}({parameters})), \"{name} is declared differently in Rust\");\n"
    );
}
```

`c_type` translates the names, for example `*mut u8` to `uint8_t *`. For the function `Hacl_Ed25519_verify` the result is this line of C (broken here for the page):

```text
_Static_assert(__builtin_types_compatible_p(__typeof__(Hacl_Ed25519_verify),
  bool(uint8_t *, uint32_t, uint8_t *, uint8_t *)),
  "Hacl_Ed25519_verify is declared differently in Rust");
```

`_Static_assert` is C's version of `const { assert!(...) }`. The question is whether the function from the real header has the type that Rust believes in. The file is compiled once and never used for anything else. Whoever changes a declaration, or takes a new version of the library with other parameters, gets this message and no kernel.

A struct that both sides use, the state of a hash, [is compared as well](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/cbuild.rs#L187-L222): its size, and the place and type of each field.

What the check cannot see: whether a parameter with the right type has the right *meaning*. `Hacl_Ed25519_verify` has two parameters of the type `*const u8` in a row at its end. If the names were exchanged, the types would agree. That is what the tests are for.

The script understands only the plain form of Rust in this one file. When it meets anything else, it stops with 'not understood'. This is a good habit for small tools: refuse, and do not guess.

### One compiler, and no other

The same script compiles the C code, and first it asks the compiler for its version:

[`crates/vts-crypto/cbuild.rs`, lines 86 to 95](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/cbuild.rs#L86-L95)

```rust
let version = run(Command::new(&path).arg("--version"));
let first = version.lines().next().unwrap_or("");
let exact = first
    .split_once(CLANG_VERSION)
    .is_some_and(|(_, rest)| rest.is_empty() || rest.starts_with(' '));
assert!(
    exact,
    "{path} is \"{first}\", but the C code is checked with \"{CLANG_VERSION}\" only"
);
path
```

Why so strict? The proof is about the C code. The processor runs machine code. A compiler might turn a careful calculation into a branch, because that is faster and gives the same result. The project looked at the machine code of the functions with secrets, and what it found is true for this compiler only. For another version somebody would have to look again.

## Rust note: one text, two types

**Looks like** a function with dollar signs:

[`crates/vts-crypto/src/sha2.rs`, lines 5 to 27](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/sha2.rs#L5-L27)

```rust
macro_rules! hash {
    ($name:ident, $oneshot:ident, $doc:literal, $word:ty, $block:literal, $out:literal,
     $init:ident, $update:ident, $digest:ident) => {
        #[doc = $doc]
        /// Its state is wiped when dropped: it may have hashed secrets.
        pub struct $name {
            state: [$word; 8],
            buf: [u8; $block],
            total_len: u64,
        }

        impl $name {
            /// The hash of nothing so far.
            pub fn new() -> Self {
                let mut state = [0; 8];
                // SAFETY: writes eight words.
                unsafe { ffi::$init(state.as_mut_ptr()) };
                $name {
                    state,
                    buf: [0; $block],
                    total_len: 0,
                }
            }
```

**Really is** a *declarative macro*, a template for code. SHA-256 and SHA-512 work in the same way, but with words of 4 or 8 bytes, blocks of 64 or 128, and different C functions. `macro_rules! hash` describes the common text. In the pattern, `$name:ident` means 'here comes a name, call it `$name`', `$word:ty` a type and `$block:literal` a number. The file ends with two calls of `hash!`, and the compiler writes both types from them, before it checks anything.

**Without it** there would be two copies of 60 lines, and one day a correction would be made in only one of them. A generic type would be another way. It would need a trait that lists the C functions for each word size, which is more text and not less.

**Also used in** the SSH client, where a macro makes the table of all messages ([chapter 22](22-ssh.md#rust-note-a-table-that-writes-code)).

## Rust note: comparing without a hint

**Looks like** a clumsy way to write `a == b`:

[`crates/vts-crypto/src/lib.rs`, lines 118 to 130](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L118-L130)

```rust
pub fn equal(a: &[u8], b: &[u8]) -> bool {
    let _quiet = quiet();
    if a.len() != b.len() {
        return false;
    }
    let mut difference = 0;
    for (x, y) in a.iter().zip(b) {
        // black_box: keep the compiler from seeing that the rest does not
        // matter once a bit is set.
        difference = black_box(difference | (x ^ y));
    }
    difference == 0
}
```

**Really is** a comparison that looks at all bytes, always. `==` may stop at the first difference. Then its duration tells how many bytes were right. An attacker who can try often could find a tag byte by byte: 256 attempts for each byte in place of 2^128 for all. So the loop collects all differences with `|` and decides at the end.

The optimiser is allowed to notice that `difference` can never become 0 again, and to leave the loop. `black_box` asks it not to look. But the [comment](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/lib.rs#L125-L127) promises more than the function can: the [documentation of `black_box`](https://doc.rust-lang.org/core/hint/fn.black_box.html) says that it is a best effort and no guarantee, least of all for cryptography. Rust has no means to demand constant time. Only a look at the machine code shows what has become of it. In SSH the danger is small in any case: after one wrong tag the connection ends, and the next one has new keys.

**Without it** the check would work, and pass every test of its results.

**Also used in** the check of tags and in reading key files.

## How do we know that it works?

- **Examples from the standards.** The RFCs give inputs and results.
- **Wycheproof**, a public collection of malicious inputs: keys of small order, tags with one wrong bit, numbers at the edge of their range. The [test](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/tests/wycheproof.rs) also counts the cases and compares the number with the one in the file. Otherwise a mistake in reading the file could skip half of them, and all would look well.
- **A second opinion.** The crate [`vts-crypto-check`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto-check/src/lib.rs) contains code from OpenBSD and LibreSSL. A test gives both the same random inputs, new ones in each run. If they disagree, the seed is printed, and with it the case can be repeated. This crate never gets into the kernel.
- **On the board itself.** All this runs on a Mac, but the kernel has other machine code. So there is a chain of calculations in which each result goes into the next, and which uses every function. Its final value is a constant in the source. The kernel calculates one round of it at each start:

[`crates/vts-kernel/src/main.rs`, lines 454 to 462](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/main.rs#L454-L462)

```rust
/// One round of the cryptography's self-test, on this board's own processor and memory.
fn crypto_check() -> bool {
    let start = timer::now();
    let ok = vts_crypto::selftest::quick();
    let ms = (timer::now() - start) / 1000;
    let verdict = if ok { "ok" } else { "WRONG RESULT, no network" };
    let _ = write!(console::Log, "cryptography: {verdict}, {ms} ms\r\n");
    ok
}
```

If the value is wrong, the network stays off for as long as the board runs. The wrong result may come from damaged memory or from a processor at its limits. A signature made on such a machine could give a key away.

## What it costs

The processor has no instructions made for these ciphers and hashes, so everything is ordinary arithmetic. The project's brief has these times, measured on the board on 23 December 2026 ([line 171](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md#L171)):

| Work | Time |
| --- | --- |
| X25519, needed twice for each connection | 11.2 ms |
| check an Ed25519 signature | 8.6 ms |
| sign | 3.9 ms |
| make an Ed25519 key ready from its 32 bytes | 3.4 ms |
| a packet of 1 KB, encrypted or decrypted | 0.17 ms |

A round of the main loop has 16 ms. The key agreement cannot be interrupted, so [chapter 22](22-ssh.md) spreads the work over several rounds.

## Why it is done this way

**Why not Rust libraries?** There are good ones. Several of them would have been needed, each with more libraries behind it. HACL\* is one source with a proof. Its price is the border to C, and this chapter showed what is done to guard it.

**Why only one method for each job?** SSH allows many. With one choice there is nothing to negotiate, and no attacker can talk the two sides into the weakest. The host has to support these methods, and current versions of OpenSSH do.

**What is absent:** protection against a future *quantum computer*. Such a machine could undo X25519, also for traffic that is recorded today. OpenSSH has used a combined method by default since [version 9.0](https://www.openssh.com/txt/release-9.0), and since [version 10.1](https://www.openssh.com/txt/release-10.1) its client warns when a connection has none. HACL\* has no function for the present method, and so the terminal has none ([brief, line 251](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md#L251)).

## Common misreadings

**"Encrypted means protected."** Without a seal, somebody can change encrypted text in a targeted way. Both are needed, and the seal is checked first.

**"Proven means that nothing can go wrong."** The proof is about C code and its mathematics. It says nothing about who calls it with which key, nor about random numbers that can be guessed.

**"`unsafe` in this crate means that the C code is unsafe."** It marks the place where Rust cannot check something itself. The C code behind it is the only part of the program that comes with a proof.

## In larger systems

Large systems often have processor instructions for the usual ciphers, and choose at the start among several versions of a function. They can keep long-lived keys in a separate chip that signs and never gives the key away. Here everything is in one memory. The next chapter says what follows from that.

## Summary

- Hash, cipher, MAC, key agreement and signature each solve one problem. SSH needs all five.
- A nonce or a Poly1305 key must never be used twice.
- The functions come from HACL\*, C code with a proof. The project says exactly what is proven, checked or only trusted.
- Rust believes its declarations of C functions. A build script lets the C compiler check them.
- The wrappers put sizes and duties into the types: arrays of fixed length, `Option`, one value for a pair of keys.

## Try it

- Declare a C function wrongly and read the message of the compiler: [lab 17](labs/17-break-the-machine.md), step 4.
- Run the comparison with the second implementation, and repeat a run with its seed: [lab 16](labs/16-secrets-and-keys.md), steps 1 and 2.

**1.** In the toy example the terminal's secret is 6 and the host's is 15. The listener knows 5, 23, 8 and 19. How can they find the secret, and why does this not work with real numbers?

<details>
<summary>Answer</summary>

By trying: 5¹, 5², 5³ and so on, until the remainder is 8. After six attempts they have it. With X25519 there are about 2^251 possible secrets. Better ways than trying are known, but they also need far more steps than any computer of today can do.

</details>

**2.** Why does `x25519` return `Option<Secret<32>>` and not `Result<Secret<32>, ()>`? Would it make a difference?

<details>
<summary>Answer</summary>

Hardly any. Both force the caller to deal with the failure, and there is only one reason, so an error value would say nothing new. The important thing is what neither of them allows: to go on with a secret of zeros.

</details>

**3.** Somebody updates the C library. In the new version, `Hacl_Chacha20_chacha20_encrypt` takes the counter before the nonce. What happens?

<details>
<summary>Answer</summary>

The type of the function in the header has changed: a number and an address have exchanged places. The claim in `declarations.c` is false, clang stops with 'is declared differently in Rust', and no kernel is built.

</details>

Next: keys come from random numbers, and secrets have to vanish after use. Both are harder than they sound, as [chapter 21b](21b-secrets-and-randomness.md) shows.
