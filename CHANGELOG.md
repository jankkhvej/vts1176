# Changelog

All notable changes to VTS1176 are listed here, for the people who use it.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and version numbers follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html). What
counts for them is what users and hosts rely on: the files on the card, the keys, the menu, and
what the terminal understands and sends. Before 1.0.0 all of it can still change.

## [Unreleased]

### Added

- A setting "Programs change cursor" (`cursor_from_host`), on by default. Switched off, the cursor
  keeps the shape and the blinking that you have chosen; programs can still hide it.

### Fixed

- Changing the cursor in the setup menu works again after a program such as tmux has only switched
  its blinking on or off. What a program leaves alone follows your setting.
- A key that is held in copy mode or while you look back no longer repeats at the host when a
  program there switches to or from the full screen, which closes that view.
- A mouse button that you press for a program on the host no longer selects or pastes when the
  press cannot be sent on a slow connection, or when the program switches the mouse off while the
  button is down.
- If the USB controller cannot stop one of its channels, the keyboard, mouse or network adapter
  on it is now reset instead of staying silent until the next restart.

## [0.2.1] - 2027-01-02

### Changed

- The [handbook](docs/handbook/README.md) describes version 0.2.0. New chapters explain the mouse,
  and how to select, copy and look back.

### Fixed

- A key that ends copy mode, the look back or the question before a paste, for example Enter, no
  longer repeats at the host when it is held a little longer.
- A long text for the clipboard, a reset with much text to look back at, and long runs of empty
  lines no longer keep the terminal busy for longer than their share of a frame.
- The view is no longer scrolled back after the setup menu when the wheel was turned just before
  it opened.
- If the display refuses to move to its second page, the whole screen is still drawn again after
  the setup menu.
- The processor sleeps again after the network was turned off because the random number generator
  had failed.
- A network adapter that refuses every frame that is sent to it is set up again after a second.

### Security

- A connection that was lost while it still had something to send is now removed from memory, with
  its keys, without waiting for the next login.
- As a further safeguard, a host's key can only be accepted by naming it, so an answer about one
  key cannot count for another. No way to make that happen was known.

## [0.2.0] - 2026-12-26

### Added

- USB mouse with a pointer. Programs on the host can use it (xterm's mouse reports); with Shift
  held it belongs to the terminal. In programs that fill the screen without using the mouse, the
  wheel sends cursor keys.
- Select text with the mouse: drag, a double click for a word, a triple click for a line. It is
  copied when the button is let go.
- Copy mode for the keyboard, with Ctrl+Shift+Space.
- Paste with Shift+Insert or the middle button. If a text has line ends and the program on the host
  has not switched on bracketed paste, the terminal asks first.
- Programs on the host can fill the clipboard with OSC 52, up to 64 KB. They cannot read it.
- Look back at text that has scrolled away, with Shift+Page Up, Shift+Page Down and the wheel.
- `COLORTERM=truecolor` tells the host that direct colours can be used. Some hosts need
  `AcceptEnv COLORTERM` to take it.
- 98 symbols that the font lacked, such as check boxes, arrows and prompt signs.
- The window title that a program on the host sets is shown in the setup menu.
- A [handbook](docs/handbook/README.md) that explains the terminal from the ground up. It describes
  version 0.1.2.

### Changed

- Repeats of a held key are skipped while typed bytes wait for the host, so they no longer keep
  Ctrl+C waiting in the terminal.
- A screen update that takes long (mode 2026) is shown on the way after about 48 ms, not held back
  for up to 150 ms. Fast output in tmux stutters less, but still does.
- Braille patterns have larger dots at even distances, so charts look right.

### Fixed

- Two frames could start almost 32 ms apart instead of 16 ms, so a key or an answer could wait
  longer than it should.
- `ESC c` and the soft reset (DECSTR) bring back the 256 colours of the palette.
- The command that the setup menu types to add the SSH key to a host leaves no empty line in
  `authorized_keys`.
- Accesses to different devices of the chip are kept in order where that was missing. No error from
  it was seen.

## [0.1.2] - 2026-12-25

### Changed

- Text from the host is processed faster.
- The self-test at the start checks the cryptography, too. If it gives wrong results, the terminal
  says so and stays off the network.
- More hardware errors (bus errors of delayed writes) end in a report instead of going unnoticed.

### Removed

- Test code is no longer part of the kernel of a release. The tests of `vts.run` and `vts.fault` in
  `cmdline.txt` need a kernel built from the source; the demo is still there.

### Fixed

- The soft reset (DECSTR) works, and `tput init` no longer clears the screen.
- The older ways to the alternate screen (modes 47, 1047 and 1048) work, and Return sends CR LF when
  a program has asked for that.
- No old characters stay on the screen when half of a wide character is written over, or when a line
  wraps on the last row below a scroll region.
- Programs that ask for the colours get the ones that they have set, not those from the settings.
- After a USB hub was pulled out, it could happen that nothing could be plugged in or out until the
  next start.
- A USB device that does not answer holds up a keyboard on the same hub for one second at most, not
  two.
- Two rare errors of the USB controller and of devices no longer block a channel or shift data.

### Security

- The terminal asks for a password three times at most, then it ends the connection.
- Local ports come from a larger range, so they are harder to guess.
- A report after a crash leaves out its message while secrets are in use.

## [0.1.1] - 2026-12-24

### Changed

- Arithmetic overflows stop the terminal with a report instead of going unnoticed. Drawing a full
  screen takes 18.5 ms instead of 17.5 ms because of this.
- A larger guard below the stack, and a time limit for calls to the firmware.

### Fixed

- Output that takes much work, such as many repeated or clearing sequences, no longer keeps the
  keyboard and the display waiting.
- Key releases are not lost when many keys come at once.
- Saving a damaged file keeps the good backup.

### Security

- Other computers on the local network can no longer end a connection as easily with forged packets,
  and forged DHCP and DNS answers are harder to get accepted.
- The random numbers of the network stack come from the terminal's own secure generator.
- Texts from the host are marked with `| ` on each row, so that they cannot pass for messages of the
  terminal.
- Keys are wiped from memory sooner, and nothing of the random generator's key is left on the stack.
- Too much data in one SSH packet ends the connection.
- A faulty or hostile USB device can hold up the others only for a limited time.

## [0.1.0] - 2026-12-24

### Added

- The first release: a terminal for the Raspberry Pi 1 Model B without an operating system, as an
  image for an SD card.
- A session with one host over SSH, with a password or an Ed25519 key, and with the host's key kept
  in `known_hosts`.
- VT100/xterm terminal with 256 colours on HDMI, with the Terminus font in two sizes and rotation of
  the picture.
- USB keyboards, with US, UK English, Ukrainian and Polish layouts.
- Wired network with IPv4 and IPv6, by DHCP or with a fixed address.
- A setup menu in English, Ukrainian and Polish, which also makes an SSH key.

[unreleased]: https://github.com/jankkhvej/vts1176/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/jankkhvej/vts1176/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/jankkhvej/vts1176/compare/v0.1.2...v0.2.0
[0.1.2]: https://github.com/jankkhvej/vts1176/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/jankkhvej/vts1176/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/jankkhvej/vts1176/releases/tag/v0.1.0
