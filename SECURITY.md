# Security

## Reporting a vulnerability

Please report it privately with
[this form](https://github.com/jankkhvej/vts1176/security/advisories/new) (on GitHub: Security,
"Report a vulnerability"), not in a public issue. Useful are the version or commit, what an attacker
needs, and the bytes, packets or steps that show the problem. Please leave out real passwords and
private keys.

This is a project of one person in their free time, so there is no promised time for an answer and no
bounty. The fix and an advisory are published together. You are named in it if you like.

## Versions

Only the newest release and `main` get fixes. There are no automatic updates: replace `kernel.img` on
the card with the one from the new release.

## What counts

The terminal should withstand a hostile

- computer on the local network,
- SSH server, or program on it that writes to the terminal,
- USB device that sends malformed data,
- file system or file on the SD card.

Crashes and restarts that one of these can cause are worth a report, too, and so are problems in the
build and in the vendored code as it is used here.

Known and accepted (see the security model in the [brief](docs/brief.md#security-model)):

- Whoever has the SD card has the settings and the SSH key, so give the key a passphrase. They can
  also replace the program on it.
- Whoever can plug in a USB device can type.
- The Raspberry Pi firmware is closed and is trusted.
