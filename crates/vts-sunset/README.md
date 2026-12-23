# vts-sunset

A cut-down copy of [sunset](https://github.com/mkj/sunset), an SSH library by
Matt Johnston and contributors, from its main branch at commit `5f433a7a`
(after 0.6.0). It is under the 0BSD licence (`LICENSE-0BSD.txt`).

What it does here: an SSH client with one session per connection, without input
and output of its own.

| | |
| --- | --- |
| Key exchange | `curve25519-sha256`, strict (`kex-strict-c-v00@openssh.com`) |
| Host key, login key | `ssh-ed25519` |
| Encryption | `chacha20-poly1305@openssh.com` |
| Login | key, then password |
| Session | terminal, `env`, shell, window size, exit status |

## Changes from upstream

The structure and most names are upstream's, but much of the code is new.
Changes from upstream have to be ported by hand.

- Removed: the server, all other algorithms, compression, several channels,
  forwarding, `exec` and subsystems, agent keys, `ext-info`, `async`.
- No dependencies but `vts-crypto`, which replaces all the cryptography, the
  random numbers and the constant-time comparison. The wire format is written
  with `macro_rules!` instead of derive macros.
- A server without strict key exchange is refused. Until the first keys are in
  use, everything that does not belong to the key exchange ends the connection.
- The slow calculations (X25519, Ed25519) are separate steps, at most one for
  each call of `progress`.
- The user is asked about the host key after the server has proven that it owns
  it. If the key changes when new keys are made, the connection ends.
- An all-zero X25519 result ends the connection (RFC 8731).
- The buffers belong to the `Runner` and are wiped with it.
- Other packets wait while new keys are made. A password is never kept that way.
- The server may send 64 KB before it is read, in packets of up to 16 KB, and
  that is enforced.
- New in the session: `env`, terminal modes (UTF-8 line editing, RFC 8160) and
  `keepalive`.
- A limit for the lines that a server sends before its version.
- Messages of the login are refused after the login.

Bugs of the upstream commit that are not in this copy:

- After reading, the server was allowed to send 4 GB instead of what had been
  read (`max` where `min` was meant; not in 0.6.0).
- What had been read was counted with the packet's header.
- `Runner::output` panicked if the caller's buffer was longer than the output.
- A password was asked for although the server did not accept passwords.
- An EOF after CLOSE opened the channel again, and data after EOF blocked the
  connection.

## Tests

- `tests/session.rs`: whole connections with a small server (`tests/common`),
  good and bad ones.
- `tests/broken_packets.rs`: random damage and hostile servers.
- `tests/openssh.rs`: a session with OpenSSH's `sshd` on this computer, with new
  keys in the middle of the data. Only on request, because it starts `sshd`:
  `cargo test -p vts-sunset --test openssh -- --ignored`
