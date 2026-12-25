# Lab 16. Secrets and keys

**Goal:** compare the terminal's cryptography with an independent one, search the kernel's stack for secrets, and read a key file made by OpenSSH.

**You need:** [lab 2](02-inside-the-kernel-image.md). **Chapters:** [21](../21-cryptography.md), [21b](../21b-secrets-and-randomness.md), [23b](../23b-passwords-and-key-files.md). **Wait:** a minute.

## Steps

**1. Two implementations, one answer.** The terminal uses HACL\*. This test calculates the same things with the code of OpenBSD and LibreSSL, with random input:

```sh
cargo test --locked -p vts-crypto-check -- --nocapture
```

```text
...
VTS_SEED=15173325634911380647
VTS_SEED=8691501957033187815
...
test chacha20_same ... ok
test poly1305_same ... ok
...
test result: ok. 9 passed; 0 failed; ...
...
```

**2. Repeat a run.** Each test prints the number from which its random input follows. If one failed, this would bring exactly the same input back:

```sh
VTS_SEED=1 cargo test --locked -p vts-crypto-check chacha20_same -- --nocapture
```

```text
...
VTS_SEED=1
test chacha20_same ... ok
...
```

**3. Search the stack.** Each function of the cryptography is called in the kernel, and afterwards the kernel looks at what it has left on the stack.

```sh
scripts/run-qemu.sh --cmdline "vts.run=crypto-bench" | grep crypto-bench
```

```text
crypto-bench: self-test ok, 16 rounds in 112 ms
crypto-bench: X25519 public key: 1004 us, max 1043 us, stack 4144 bytes, 0 words left
...
crypto-bench: Ed25519 verify: 1578 us, max 1594 us, stack 7668 bytes, 1667 words left
...
crypto-bench: a careless function: 2 pieces of the secret on the stack
crypto-bench: random block: 0 pieces of the secret on the stack
crypto-bench: random output: 0 pieces of the secret on the stack
crypto-bench: shared secret: 0 pieces of the secret on the stack
crypto-bench: signing key: 0 pieces of the secret on the stack
crypto-bench: done
```

The times are those of your computer, and mean nothing. End it with Ctrl+A, then X.

**4. Make two key files** with OpenSSH, only for this lab. The passphrase is in the command, which you should never do with a real key.

```sh
ssh-keygen -q -t ed25519 -Z chacha20-poly1305@openssh.com -a 16 -C lab -N 'lab passphrase' -f ../work/id_lab
ssh-keygen -q -t ed25519 -C lab -N 'lab passphrase' -f ../work/id_lab_default
```

The first one names the only cipher that the terminal reads, and 16 rounds of the slow calculation. The second one takes what `ssh-keygen` chooses by itself.

**5. Read them with the terminal's code.** Append to `crates/vts-session/tests/key_file.rs`:

```rust
// not in the project
#[test]
fn my_key() {
    let work = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../work/");
    let read_key = |name: &str| std::fs::read(format!("{work}{name}")).unwrap();
    let file = read_key("id_lab");
    println!("{:?}", locked(&file).salt_and_rounds());
    println!("right: {}", unlock(&file, "lab passphrase").is_ok());
    println!("wrong: {:?}", unlock(&file, "lab passphrasf"));
    println!("default cipher: {:?}", problem(&read_key("id_lab_default")));
}
```

```sh
cargo test --locked -p vts-session --test key_file my_key -- --nocapture
```

```text
...
([24, 230, 115, 223, 21, 98, 214, 200, 171, 235, 19, 17, 146, 157, 201, 114], 16)
right: true
wrong: Err(WrongPassphrase)
default cipher: Some(OtherCipher)
...
```

The first line is the salt, which is different in every file, and the number of rounds.

## What to notice

- The careless function in step 3 is there so that the search has something to find. A search that always answers "0" would prove nothing.
- `Ed25519 verify` leaves 1,667 words on the stack. It checks a signature with a public key, so there is no secret among them, and wiping would only cost time.
- Step 5 needs no server and no terminal. The code that reads key files takes bytes, and gives back a key or the reason why not.
- The [file with the other cipher](../23b-passwords-and-key-files.md#the-key-file) is not "damaged". The terminal knows the difference, and can tell the user what to do.

## If it fails

- **`unknown cipher` or an unknown option from `ssh-keygen`:** another version comes first in your `PATH`. Use `/usr/bin/ssh-keygen`.
- **`No such file or directory` in step 5:** the directory `work` has to be next to the project, as in [the preparation](README.md#a-tree-of-your-own).

## Clean up

```sh
git restore .
rm ../work/id_lab*
```

Next: [lab 17](17-break-the-machine.md).
