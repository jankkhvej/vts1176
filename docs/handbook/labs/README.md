# Labs

A chapter explains, and a lab lets you do it. Each lab has a goal, steps with the output that you should see, a list of what to notice, and help if something fails. The reasons are in the chapters, and each lab links to them.

You do not need a Raspberry Pi. The kernel runs in QEMU, a program that imitates the board, and most of the terminal also runs as ordinary tests on your computer.

## The labs

"Wait" is the time that the computer takes, in rough classes, because it was measured on a computer that was busy with other work. Your own time for reading and thinking comes on top.

| Lab | Subject | Wait | Chapters |
| --- | --- | --- | --- |
| [1. Tools and tests](01-tools-and-tests.md) | set up, run all tests | a few minutes | [2](../02-code-map.md), [25](../25-testing.md) |
| [2. Inside the kernel image](02-inside-the-kernel-image.md) | build, first bytes, sections, checksums | two minutes | [6](../06-power-on.md), [26](../26-build-and-release.md) |
| [3. The compiler says no](03-the-compiler-says-no.md) | ownership, `unsafe`, `match`, constants, `.await` | a minute | [4](../04-rust-to-read.md), [5](../05-rust-without-a-system.md), [5b](../05b-rust-at-compile-time.md), [19](../19-async-without-a-runtime.md), [20b](../20b-tcp.md) |
| [4. Volatile in machine code](04-volatile-in-machine-code.md) | what the compiler removes | seconds | [5](../05-rust-without-a-system.md), [21b](../21b-secrets-and-randomness.md) |
| [5. First boot](05-first-boot.md) | boot log, picture, device registers | a minute | [3](../03-the-machine.md), [6](../06-power-on.md), [8](../08-interrupts-and-time.md) |
| [6. Calculate, then test](06-calculate-then-test.md) | timers, addresses, broken RAM, a USB register | seconds | [4b](../04b-rust-for-many-types.md), [7](../07-memory-and-caches.md), [8](../08-interrupts-and-time.md), [10](../10-heap.md), [15b](../15b-usb-controller.md) |
| [7. Faults on purpose](07-faults-on-purpose.md) | fault reports, a full heap, a hang | a minute | [7](../07-memory-and-caches.md), [9](../09-faults-and-watchdog.md), [10](../10-heap.md), [25](../25-testing.md) |
| [8. Stop at an interrupt](08-stop-at-an-interrupt.md) | debugger | a minute | [6](../06-power-on.md), [8](../08-interrupts-and-time.md) |
| [9. The loop and its budgets](09-the-loop-and-its-budgets.md) | the report of the main loop | a few minutes | [11](../11-main-loop.md) |
| [10. Cells, pixels, letters](10-cells-pixels-letters.md) | the screen as numbers in memory | a minute | [3](../03-the-machine.md), [12](../12-framebuffer.md), [12b](../12b-fonts.md) |
| [11. Escape sequences and two pictures](11-escape-sequences.md) | parser, grid, renderer | a minute | [13](../13-escape-sequences-and-grid.md), [14](../14-renderer.md) |
| [12. Keyboard on the bus](12-keyboard-on-the-bus.md) | type, switch layouts, unplug, a device that lies | a minute | [15](../15-usb.md), [16](../16-usb-host-driver.md), [17](../17-keyboard.md) |
| [13. Menu and settings](13-menu-and-settings.md) | the menu without a board, a file full of mistakes | a minute | [24](../24-settings-and-menu.md) |
| [14. Card and files](14-card-and-files.md) | a card in hexadecimal, a save write by write, polls | a minute | [18](../18-sd-and-fat.md), [18b](../18b-saving-safely.md), [19](../19-async-without-a-runtime.md) |
| [15. Network and SSH](15-network-and-ssh.md) | packet capture, logins, a bad host | a few minutes | [16b](../16b-ethernet-over-usb.md), [20](../20-ethernet-to-tcp.md), [20b](../20b-tcp.md), [22](../22-ssh.md), [22b](../22b-ssh-login-and-shell.md), [23](../23-session.md) |
| [16. Secrets and keys](16-secrets-and-keys.md) | two implementations, a search of the stack, a key file | a minute | [21](../21-cryptography.md), [21b](../21b-secrets-and-randomness.md), [23b](../23b-passwords-and-key-files.md) |
| [17. Break the machine](17-break-the-machine.md) | six mistakes, and what finds them | a few minutes | [7](../07-memory-and-caches.md), [8](../08-interrupts-and-time.md), [18b](../18b-saving-safely.md), [21](../21-cryptography.md), [22](../22-ssh.md), [25](../25-testing.md), [26](../26-build-and-release.md) |
| [18. Your own kernel](18-your-own-kernel.md) | a command word, two faults, a line on the screen | a minute | [4](../04-rust-to-read.md), [6](../06-power-on.md), [9](../09-faults-and-watchdog.md) |

If you want the shortest way to a kernel that you have changed yourself, do labs 1, 2, 5, 7 and 18.

## What you need

- **A Mac with an Apple processor.** The cryptography is C code, and [its build script](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/cbuild.rs#L60-L72) knows two targets: the board, and macOS on Apple processors. On any other computer the build of that crate stops with `no C flags for target`.
- **Rust through [rustup](https://rustup.rs/).** The file `rust-toolchain.toml` names the exact compiler, and rustup installs it when you use it for the first time.
- **clang 23.1.8, exactly**, for the C code. The build refuses any other version.
- **QEMU** with `qemu-system-arm`. These labs were tried with 11.2.0.
- **Apple's Command Line Tools**, for `lldb` in lab 8 and for the build of the desktop program.

With [Homebrew](https://brew.sh/):

```sh
xcode-select --install
brew install llvm qemu
```

Then look at the versions:

```sh
/opt/homebrew/opt/llvm/bin/clang --version
qemu-system-arm --version
```

```text
Homebrew clang version 23.1.8
...
QEMU emulator version 11.2.0
...
```

If Homebrew has a newer clang by now, look for a versioned package (`brew search llvm`). Then set the variable `VTS_CLANG` to the full path of a clang 23.1.8.

## A tree of your own

The handbook describes version 0.1.2. Take exactly this version, and make a branch for your experiments:

```sh
git clone https://github.com/jankkhvej/vts1176
cd vts1176
git switch --detach v0.1.2
git switch -c my-labs
mkdir ../work
```

All commands in the labs start in this directory, `vts1176`. Files that you make go to `../work`, so they do not mix with the project.

After each experiment:

```sh
git diff        # what have I changed?
git restore .   # take back all changes to files of the project
```

> [!WARNING]
> `git restore .` throws your changes away for good. If you want to keep some, commit them on your branch first.

You can also copy the tree. If you use `rsync`, write the pattern with a slash: `rsync -a --exclude /target vts1176/ copy/`. Without the slash, `rsync` also leaves out a directory called `target` inside `vendor/`, and Cargo stops with `failed to calculate checksum of: ...`.

## How to read the output

- `...` stands for lines or parts of lines that were left out.
- **The same for you:** version numbers, sizes and names. For an unchanged tree with the same tools, also the checksum of the kernel and all addresses in it.
- **Different for you:** times, thread numbers in test reports, and the hashes in the paths of test programs. After you change the kernel, also its checksum and most addresses.
- Paths, user names and host names of the computer on which the labs were tried have been left out or replaced by neutral ones. Addresses such as `10.0.2.15` belong to QEMU's own small network and are the same everywhere.

> [!IMPORTANT]
> QEMU imitates what the board does, not how long it takes. Nothing in these labs tells you how fast the terminal is. The caches in QEMU's log are not those of the board either.

## The screen of the imitated board

The script `scripts/run-qemu.sh` shows the serial log and opens no window. To see the screen as well, add `-display cocoa` at the end of the command. The labs do so where there is something to look at.

## Ending QEMU

QEMU takes over your terminal window. Press **Ctrl+A**, let go, then press **X**. With **Ctrl+A**, then **C**, you get to the *monitor*, a command line that controls the imitated machine, and the same keys bring you back. In the monitor, `quit` ends QEMU.
