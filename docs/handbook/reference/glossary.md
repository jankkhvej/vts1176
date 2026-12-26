# Glossary

The terms of the handbook, each with the chapters that explain it. Words that have several meanings say in brackets which one is meant.

## A

| Term | Meaning | Chapter |
| --- | --- | --- |
| abort | A way to end after a panic in which nothing is cleaned up: no `drop` runs. The board's target always uses it. | [5](../05-rust-without-a-system.md) |
| acceleration | More pixels for each step of the mouse when the hand is fast. | [17b](../17b-mouse.md) |
| acknowledge | Tell a device that its signal has been seen, so that it stops signalling. | [8](../08-interrupts-and-time.md) |
| acknowledgement (ACK) | "I have everything up to here." | [20b](../20b-tcp.md) |
| ACK (USB) | "Received." | [15](../15-usb.md) |
| `Acquire`, `Release` | Two orderings of atomic operations. A load with `Acquire` that sees a value stored with `Release` also sees everything that was written before that store. | [15b](../15b-usb-controller.md) |
| address | The number of a byte in memory, or of a register of a device. | [3](../03-the-machine.md) |
| address line | One wire of the memory address. If it is broken, two addresses lead to the same cell. | [10](../10-heap.md) |
| address space | The set of all addresses that a processor can use. | [3](../03-the-machine.md) |
| advisory | A public report about a hole or another problem in a crate. | [26](../26-build-and-release.md) |
| alignment | The rule that a value begins at an address that is a multiple of a certain number, such as 4. | [3](../03-the-machine.md) |
| `alloc` | The part of the standard library with `Vec`, `String` and `Box`. It needs something that hands out memory. | [5](../05-rust-without-a-system.md) |
| allocator | The code that hands out pieces of the heap and takes them back. | [3](../03-the-machine.md), [10](../10-heap.md) |
| alternate screen | A second grid without history, which full-screen programs use and leave again. | [13](../13-escape-sequences-and-grid.md) |
| `Arc` | A pointer that counts its owners. The value is dropped with the last one. | [22b](../22b-ssh-login-and-shell.md) |
| arm | One case of a `match`: a pattern, `=>`, and what to do. | [4](../04-rust-to-read.md) |
| ARP | Address Resolution Protocol: asks everybody on the cable who has a certain IPv4 address. | [20](../20-ethernet-to-tcp.md) |
| associated type | A type that each implementation of a trait fills in, such as `Display::Pixel`. | [12](../12-framebuffer.md) |
| ATAGS | A list of start-up data that the firmware can leave in memory, with the command line among it. | [6](../06-power-on.md) |
| atomic (an action) | Happens completely or not at all, as seen by any observer. | [18b](../18b-saving-safely.md) |
| atomic (a type) | A number that can be changed through a shared reference and whose operations are never seen half done. | [5](../05-rust-without-a-system.md) |
| attribute | A note in `#[...]` that tells the compiler something about the next item. | [4b](../04b-rust-for-many-types.md) |
| audit | A record of which version of a crate was read, when, and how much of it. | [26](../26-build-and-release.md) |
| autorepeat | The repetition of a held key, made by the terminal. | [17](../17-keyboard.md) |
| `.await` | Poll another future at this place; as long as it is pending, so is the function. | [19](../19-async-without-a-runtime.md) |

## B

| Term | Meaning | Chapter |
| --- | --- | --- |
| back-off | Growing pauses between attempts after failures. | [16](../16-usb-host-driver.md) |
| back-pressure | A slow receiver slows the sender, so that nothing in between has to grow. | [11](../11-main-loop.md), [16b](../16b-ethernet-over-usb.md) |
| banked register | A register whose one name means a different place in each processor mode, such as `sp`. | [6](../06-power-on.md) |
| banner | A text that a host sends before the login. | [23](../23-session.md) |
| barrier | An instruction that keeps memory accesses in order (`dmb`) or waits until they are complete (`dsb`). | [7](../07-memory-and-caches.md) |
| base64 | A way to write any bytes with 64 harmless characters: three bytes become four characters. | [14b](../14b-selecting-and-looking-back.md) |
| bcrypt | A calculation that is slow on purpose, to make guessing a passphrase expensive. | [24](../24-settings-and-menu.md) |
| BDF | Glyph Bitmap Distribution Format, a text format for bitmap fonts. | [12b](../12b-fonts.md) |
| bit | The smallest piece of information: 0 or 1. | [3](../03-the-machine.md) |
| bitmap font | A font in which each glyph is a grid of bits, drawn for one size. | [12b](../12b-fonts.md) |
| boot protocol | A report format with a fixed layout that keyboards and mice of the boot kind can send: 8 bytes for a keyboard, 3 or more for a mouse. | [17](../17-keyboard.md), [17b](../17b-mouse.md) |
| borrow | A temporary loan of a value: shared for reading, or exclusive for writing. | [4](../04-rust-to-read.md) |
| borrow checker | The part of the compiler that checks that no loan outlives its owner and that a writer is alone. | [4](../04-rust-to-read.md) |
| bound | A condition on a type parameter, such as `T: Copy`. | [4b](../04b-rust-for-many-types.md) |
| bracketed paste | A mode (2004) that a program on the host switches on. Pasted text then comes between two marks, so that the program can tell it from typing. | [14b](../14b-selecting-and-looking-back.md) |
| `.bss` | The statics that begin as zero. They have addresses but take no room in the image; the start code writes the zeros. | [6](../06-power-on.md) |
| budget | The time after which a phase has to stop by itself. | [11](../11-main-loop.md) |
| build script | `build.rs`, a program that Cargo runs on the building computer before it compiles the crate. | [12b](../12b-fonts.md) |
| bulk transfer | A transfer of much data in the time that is left. | [15](../15-usb.md) |
| burst (memory) | Several words moved to or from memory as one transfer. | [12](../12-framebuffer.md) |
| burst (network chip) | One bulk transfer in which the Ethernet chip sends several frames. | [16b](../16b-ethernet-over-usb.md) |
| bus address | An address as seen by the devices of the chip. For RAM the kernel adds `0x40000000`. | [3](../03-the-machine.md), [7](../07-memory-and-caches.md) |
| byte | Eight bits; a number from 0 to 255. | [3](../03-the-machine.md) |

## C

| Term | Meaning | Chapter |
| --- | --- | --- |
| cache | A small, fast memory in the processor with copies of what was used recently. | [3](../03-the-machine.md), [7](../07-memory-and-caches.md) |
| cache line | The unit in which a cache works, here 32 bytes. | [7](../07-memory-and-caches.md) |
| CDC-ECM | A standard class of USB network adapters. QEMU has one. | [16b](../16b-ethernet-over-usb.md) |
| cell | One place of the grid: a character with its colours and style. | [13](../13-escape-sequences-and-grid.md) |
| challenge ACK | The answer to a doubtful message: it leaves the connection open and lets the real partner prove itself. | [20b](../20b-tcp.md) |
| channel (SSH) | One of possibly several streams in an SSH connection. Here there is one, for the shell. | [22b](../22b-ssh-login-and-shell.md) |
| channel (USB) | A part of the host controller that carries out one transfer by itself. | [15](../15-usb.md) |
| clean | Write the changed cache lines to memory. Needed before a device reads. | [7](../07-memory-and-caches.md) |
| clipboard | The one text that the terminal keeps for pasting. The mouse, copy mode and the host can fill it, and the host cannot read it. | [14b](../14b-selecting-and-looking-back.md) |
| clock | The signal that sets the pace of a processor or device. | [3](../03-the-machine.md) |
| closure | A function without a name that can use the variables around it. | [4b](../04b-rust-for-many-types.md) |
| cluster | A group of neighbouring blocks, the unit in which FAT32 gives out space. | [18](../18-sd-and-fat.md) |
| coalescing | Several missed or waiting events become one. | [11](../11-main-loop.md) |
| coherent frame | A picture that shows one single state of the terminal, because the parser waits until it is drawn. | [14](../14-renderer.md) |
| collection (in a report descriptor) | A group of items that belong together. | [17b](../17b-mouse.md) |
| command (SD card) | A number and an argument sent to the card, written CMD17 for number 17. ACMD means a command after CMD55. | [18](../18-sd-and-fat.md) |
| compare register | A register of a timer. When the counter equals its value, the timer signals. | [8](../08-interrupts-and-time.md) |
| compositor | The program on a desktop that puts the windows of all programs together into one picture. | [12](../12-framebuffer.md) |
| configuration, interface | A way in which a device can be used, and one function within it. | [16](../16-usb-host-driver.md) |
| congestion control | The search for the amount of data that the network carries without losses. | [20b](../20b-tcp.md) |
| constant-time code | Code whose duration does not depend on secrets. | [21](../21-cryptography.md) |
| `const fn` | A function that the compiler can also run while compiling. | [5b](../05b-rust-at-compile-time.md) |
| control transfer | A transfer for questions and orders, with the stages SETUP, DATA and STATUS. | [15](../15-usb.md) |
| cooperative scheduling | Each part returns by itself so that the others get their turn. | [11](../11-main-loop.md) |
| coprocessor | A part of the processor addressed with special instructions, such as the floating-point unit or the system control registers (number 15). | [6](../06-power-on.md) |
| copy mode | A state in which the keys move a cursor of the terminal's own and select text. None of them goes to the host. | [14b](../14b-selecting-and-looking-back.md) |
| copy on write (files) | New contents go to a new place, and then a pointer is changed. | [18b](../18b-saving-safely.md) |
| copy on write (memory) | Sharing data until somebody wants to change it, and copying it only then. | [13](../13-escape-sequences-and-grid.md) |
| `core` | The part of the standard library that needs neither an operating system nor a heap. | [5](../05-rust-without-a-system.md) |
| coroutine | A function that can be left in the middle and continued later. | [19](../19-async-without-a-runtime.md) |
| counted clock (`-icount`) | An option of QEMU: time passes with the number of instructions, and not with the clock of the Mac. | [25](../25-testing.md) |
| coverage | Which lines were run by the tests. It says nothing about whether they are right. | [25](../25-testing.md) |
| crate | What the compiler builds at once: a library or a program. | [4](../04-rust-to-read.md) |
| CSI | Control sequence introducer: `ESC [`, the start of most commands to a terminal. | [13](../13-escape-sequences-and-grid.md) |
| cycle | One step of the clock; 1.4 ns for this processor. | [3](../03-the-machine.md) |

## D

| Term | Meaning | Chapter |
| --- | --- | --- |
| damage | The parts of the screen that may have changed since the last question. | [13](../13-escape-sequences-and-grid.md) |
| data abort, prefetch abort | A fault while reading or writing data, and one while fetching an instruction. | [9](../09-faults-and-watchdog.md) |
| data race | Two uncoordinated accesses to the same memory, at least one of them a write and not atomic. In Rust it is undefined behaviour. | [5](../05-rust-without-a-system.md) |
| datasheet | The maker's description of a chip, with addresses and registers. | [3](../03-the-machine.md) |
| data toggle | The change between DATA0 and DATA1, by which a repeated packet is recognised. | [15](../15-usb.md) |
| dead key | A key that prints nothing by itself and changes the next letter. | [17](../17-keyboard.md) |
| deadline | The time at which something must have happened. After it, waiting ends with an error. | [11](../11-main-loop.md), [18](../18-sd-and-fat.md) |
| deadlock | A state in which everybody waits for something that only another one who is waiting can provide. | [20](../20-ethernet-to-tcp.md) |
| descriptor | A block of bytes in which a device describes itself. It begins with its length and kind. | [16](../16-usb-host-driver.md) |
| device register | An address behind which there is a control or a display of a device, and no memory. | [3](../03-the-machine.md) |
| device tree | A binary description of a board's hardware that firmware can pass to a kernel. | [6](../06-power-on.md) |
| DHCP | Dynamic Host Configuration Protocol: a server on the network lends addresses for a time. | [20](../20-ethernet-to-tcp.md) |
| direct memory access (DMA) | A device reads or writes the RAM by itself, while the processor does other work. | [3](../03-the-machine.md), [15b](../15b-usb-controller.md) |
| directory record | 32 bytes in a directory with a file's name, size and first cluster, or with a part of a long name. | [18](../18-sd-and-fat.md) |
| dirty line | A cache line that was changed and not yet written to memory. | [7](../07-memory-and-caches.md) |
| DMA | Direct memory access: a device reads or writes memory without the processor. | [15b](../15b-usb-controller.md) |
| DNS | Domain Name System: turns names into addresses. | [20](../20-ethernet-to-tcp.md) |
| draft | The menu's copy of the settings text with the changes that are not saved yet. | [24](../24-settings-and-menu.md) |
| `Drop` | The trait whose function runs when a value ends. | [4](../04-rust-to-read.md) |
| duplicate address detection | Asking whether somebody else has an address before using it. | [20](../20-ethernet-to-tcp.md) |
| `dyn` | Marks a reference that carries a table of functions, so that one version of the code serves many types. | [4b](../04b-rust-for-many-types.md) |

## E

| Term | Meaning | Chapter |
| --- | --- | --- |
| EDID | Blocks of 128 bytes in which a display describes itself and its modes. | [12](../12-framebuffer.md) |
| ELF | A file format for programs with a table of contents and debug information. | [6](../06-power-on.md), [26](../26-build-and-release.md) |
| endpoint | A numbered mailbox in a USB device, with one direction and one kind of transfer. Number 0 takes orders. | [15](../15-usb.md) |
| enum | A type whose value is exactly one of several variants; a variant can carry data. | [4](../04-rust-to-read.md) |
| enumeration | Finding a new device, giving it an address and learning what it is. | [16](../16-usb-host-driver.md) |
| escape sequence | A command within the text a host sends. It begins with the byte `1B` (ESC). | [13](../13-escape-sequences-and-grid.md) |
| exchange hash | The hash of everything that was said in the key exchange. The host signs it. | [22](../22-ssh.md) |
| exclusive monitor | The mark that the instruction `ldrex` leaves and that `strex` needs in order to store. | [5](../05-rust-without-a-system.md), [8](../08-interrupts-and-time.md) |
| exclusive or (XOR) | Combines two bits to 1 if they differ. Applied twice with the same value, it cancels out. | [21](../21-cryptography.md) |
| exclusive reference | `&mut T`: the only way to the value while it exists; allows changes. | [4](../04-rust-to-read.md) |
| execute never (XN) | A label that forbids the processor to run code from a place. | [7](../07-memory-and-caches.md) |
| exhaustive | Said of a `match` that covers every possible value. | [4](../04-rust-to-read.md) |

## F

| Term | Meaning | Chapter |
| --- | --- | --- |
| fast key erasure | Each use of a random number generator also makes a new key and overwrites the old one. | [21b](../21b-secrets-and-randomness.md) |
| FAT32 | The file system of the card, which other computers and the firmware can read as well. | [18](../18-sd-and-fat.md) |
| fault | An instruction that the processor cannot or must not carry out, for example a write to read-only memory. | [9](../09-faults-and-watchdog.md) |
| fault status register | A register that says why a memory access was refused. | [9](../09-faults-and-watchdog.md) |
| feature | A named switch in `Cargo.toml` that includes or leaves out parts of a crate. | [5b](../05b-rust-at-compile-time.md) |
| field | A group of neighbouring bits in a register that belong together. | [3](../03-the-machine.md) |
| file allocation table (FAT) | A table with one entry for each cluster: free, the next cluster of the same file, or the end. | [18](../18-sd-and-fat.md) |
| final byte | The last byte of a control sequence. It says which command it is. | [13](../13-escape-sequences-and-grid.md) |
| fingerprint | A hash of a public key, short enough for a person to compare. | [23](../23-session.md) |
| firmware | The program of the graphics processor. It starts the machine and answers questions from the kernel. | [3](../03-the-machine.md), [6](../06-power-on.md) |
| flat image | A program file without a header or list of contents. It is copied to a fixed address, and its first byte is the first instruction. | [6](../06-power-on.md) |
| foreign function interface (FFI) | The border at which one language calls functions of another. | [21](../21-cryptography.md) |
| fragmentation | Free memory in many small gaps, none of them large enough. | [10](../10-heap.md) |
| framebuffer | Memory that holds the picture, one number for each pixel. The GPU reads it all the time to make the HDMI signal. | [12](../12-framebuffer.md) |
| frame (Ethernet) | The unit on the network cable: a header of 14 bytes and up to 1,500 bytes of content. | [20](../20-ethernet-to-tcp.md) |
| frame (of the main loop) | One round of the main loop. The next one is due 16 ms after this one began. Not to be confused with a stack frame or a network frame. | [11](../11-main-loop.md) |
| frame (USB), microframe | Sections of time on the bus: 1 ms, and 125 µs at high speed. | [15b](../15b-usb-controller.md) |
| future | A value that will have a result at some time. In Rust it advances only while somebody polls it. | [19](../19-async-without-a-runtime.md) |
| fuzzer | A tool that feeds a program with pseudo-random input to find failures. | [25](../25-testing.md) |

## G

| Term | Meaning | Chapter |
| --- | --- | --- |
| generic | Code with a type or number as a parameter. | [4b](../04b-rust-for-many-types.md) |
| global item | An item of a report descriptor whose value holds until another item changes it, for example the size of a field. | [17b](../17b-mouse.md) |
| glyph | The picture of one character in a font. | [12b](../12b-fonts.md) |
| glyph cache | A small table of masks of the letters drawn last. | [14](../14-renderer.md) |
| GPIO | General-purpose input/output: 54 wires of the chip that a program can switch or read. Their numbers, 0 to 53, are not the pin numbers of the connector on the board. | [3](../03-the-machine.md) |
| grid | The table of cells that says what is on the screen. | [13](../13-escape-sequences-and-grid.md) |
| guard | Address space below a stack that is not mapped, so that an overflow is a fault. | [9](../09-faults-and-watchdog.md) |
| guard (in a match) | A condition behind `if` in an arm: `Some(n) if n > 0`. The arm is taken only if the pattern fits and the condition is true. | [4](../04-rust-to-read.md), [14b](../14b-selecting-and-looking-back.md) |
| guard (value) | A value whose existence means that something holds, and whose `drop` ends it. | [5](../05-rust-without-a-system.md) |
| GUI key | The key with the Windows or Command symbol. | [17](../17-keyboard.md) |

## H

| Term | Meaning | Chapter |
| --- | --- | --- |
| handle | A small number that stands for something owned by somebody else, such as a connection in the stack. | [20b](../20b-tcp.md) |
| handshake | The short answer that ends a transaction: ACK, NAK, STALL or NYET. | [15](../15-usb.md) |
| hard float | A calling convention in which the compiler may use floating-point registers in any function. | [6](../06-power-on.md) |
| hardware address (MAC address) | The 6-byte address of one network adapter. It is only of use on the same cable or switch. | [20](../20-ethernet-to-tcp.md) |
| hash function | Calculates a short number of fixed length from any data. Nobody knows how to find data for a given result. | [21](../21-cryptography.md) |
| header | A few bytes that a layer puts in front of the content, with addresses and lengths. | [20](../20-ethernet-to-tcp.md) |
| headroom | Free space in front of the content of a buffer, so that headers can be added without moving the content. | [20](../20-ethernet-to-tcp.md) |
| heap | The region from which a program gets pieces of memory of any size, for as long as it needs them. | [3](../03-the-machine.md), [10](../10-heap.md) |
| `.hex` format | GNU Unifont's text format for bitmap fonts: one line for each glyph. | [12b](../12b-fonts.md) |
| hexadecimal | A spelling of numbers with 16 digits, 0 to 9 and a to f. Each digit shows four bits. | [3](../03-the-machine.md) |
| HID | Human interface device: the class of USB devices to which keyboards and mice belong. | [16](../16-usb-host-driver.md), [17](../17-keyboard.md), [17b](../17b-mouse.md) |
| hop limit | A number in an IPv6 packet that each router lowers by 1. A value of 255 proves that no router was on the way. | [20](../20-ethernet-to-tcp.md) |
| host controller | The hardware that creates and receives USB packets for the processor. Here a DWC2. | [15](../15-usb.md) |
| host, device | The computer that starts every exchange on a USB bus, and everything that answers. | [15](../15-usb.md) |
| host key | The pair of keys with which a host proves its identity. | [21](../21-cryptography.md) |
| hub | A USB device with ports for more devices. | [16](../16-usb-host-driver.md) |

## I

| Term | Meaning | Chapter |
| --- | --- | --- |
| ICMP | The protocol for messages about the network itself, such as pings and errors. | [20b](../20b-tcp.md) |
| identity map | A page table in which each address leads to itself. | [7](../07-memory-and-caches.md) |
| imprecise abort | A fault of a write that is reported only when the program has gone on, so its address does not show the culprit. | [9](../09-faults-and-watchdog.md) |
| IN, OUT | Directions on USB, always seen from the host: IN is towards it. | [15](../15-usb.md) |
| interior mutability | The ability of a type to be changed through a shared reference. | [5](../05-rust-without-a-system.md) |
| interrupt | A signal of a device that makes the processor leave its work for a moment and run a short function. | [3](../03-the-machine.md), [8](../08-interrupts-and-time.md) |
| interrupt controller | The device that collects the signals of all others and raises one line to the processor. | [8](../08-interrupts-and-time.md) |
| interrupt handler | The short function that runs when a device interrupts the program. | [3](../03-the-machine.md), [8](../08-interrupts-and-time.md) |
| interrupt storm | An interrupt that nobody acknowledges and that therefore comes again without end. | [8](../08-interrupts-and-time.md) |
| interrupt transfer | Regular polling of an endpoint by the host. It has nothing to do with interrupts of the processor. | [15](../15-usb.md) |
| invalidate | Throw cache lines away, so that the next read comes from memory. Needed after a device has written. | [7](../07-memory-and-caches.md) |
| IP address | The address of a computer on the Internet: 4 bytes in IPv4, 16 in IPv6. | [20](../20-ethernet-to-tcp.md) |
| item | The smallest part of a report descriptor: a prefix byte with type, tag and length, then 0, 1, 2 or 4 bytes of data. | [17b](../17b-mouse.md) |
| iterator | A value that gives one element after the other on request. | [4b](../04b-rust-for-many-types.md) |

## K

| Term | Meaning | Chapter |
| --- | --- | --- |
| key | A secret number that controls a cipher, a seal or a signature. | [21](../21-cryptography.md) |
| key agreement | A way for two parties to reach a shared secret while everybody listens. | [21](../21-cryptography.md) |
| key derivation function | Makes a key from a passphrase, slowly on purpose. | [23b](../23b-passwords-and-key-files.md) |
| key exchange | The first part of an SSH connection, in which both sides agree on keys and the host proves its identity. | [22](../22-ssh.md) |
| kick | Wind the watchdog's countdown back to its start. | [9](../09-faults-and-watchdog.md) |
| known hosts | The file with the host keys that were accepted. | [23](../23-session.md) |

## L

| Term | Meaning | Chapter |
| --- | --- | --- |
| layer | Something of the terminal's own that replaces cells of the screen while they are read. The grid is not changed. | [14b](../14b-selecting-and-looking-back.md) |
| leak | Memory that is never given back. In Rust this is safe, but it is lost. | [10](../10-heap.md) |
| let chain | A condition in Rust that combines tests and patterns with `&&`. | [8](../08-interrupts-and-time.md) |
| level, AltGr | One of the four characters of a key; the right Alt key that selects the third and fourth. | [17](../17-keyboard.md) |
| lifetime | A name for how long a reference may be used, such as `'a`. It exists only while compiling. | [4](../04-rust-to-read.md) |
| linker | The tool that joins separately compiled pieces and gives each its address. | [6](../06-power-on.md) |
| linker script | The plan that tells the linker which piece goes where. Here `link.ld`. | [6](../06-power-on.md) |
| linker symbol | A name for an address, defined by the linker script. It has no value of its own. | [6](../06-power-on.md), [7](../07-memory-and-caches.md) |
| link register | The processor register `lr` with the address to go back to after a call. | [3](../03-the-machine.md) |
| link-time optimisation (LTO) | The compiler optimises the program as a whole and not crate by crate. | [26](../26-build-and-release.md) |
| lint | A check of the compiler or of Clippy for suspicious code that is not an error in the language. | [4b](../04b-rust-for-many-types.md), [25](../25-testing.md) |
| little-endian | The byte order in which the smallest part of a number comes first in memory. | [3](../03-the-machine.md) |
| locale | Language and region, such as `en_GB`. | [24](../24-settings-and-menu.md) |
| local item | An item of a report descriptor that describes only the next main item, for example a usage. | [17b](../17b-mouse.md) |
| lost cluster | A cluster that is marked as used and belongs to no file. It only takes up room. | [18b](../18b-saving-safely.md) |

## M

| Term | Meaning | Chapter |
| --- | --- | --- |
| MAC (message authentication code) | A number calculated from a message and a secret key, which shows any change. | [21](../21-cryptography.md) |
| macro | Something written with `!` that is replaced by other code while compiling. | [4b](../04b-rust-for-many-types.md) |
| magic number | A fixed number that shows that data have the expected format. | [9](../09-faults-and-watchdog.md) |
| mailbox | The registers through which the ARM core and the graphics processor's firmware exchange messages. | [7](../07-memory-and-caches.md) |
| main item | An item of a report descriptor that does something with the values collected so far. *Input* appends fields to the report. | [17b](../17b-mouse.md) |
| mask | A number whose 1 bits mark the bits that matter. | [3](../03-the-machine.md), [14](../14-renderer.md) |
| masked interrupt | An interrupt that the processor holds back. It stays pending until the mask is lifted. | [8](../08-interrupts-and-time.md) |
| match guard | A condition after a pattern: `Some(x) if x == y`. | [22](../22-ssh.md) |
| `MaybeUninit` | A Rust type for memory that may not have a value yet. | [21b](../21b-secrets-and-randomness.md) |
| memory management unit (MMU) | The part of the processor that translates each address and checks what is allowed there. | [7](../07-memory-and-caches.md) |
| memory-mapped input and output | Controlling devices by reading and writing certain addresses. | [3](../03-the-machine.md), [5](../05-rust-without-a-system.md) |
| Miri | An interpreter of the Rust project that reports wrong use of memory in unsafe code. | [25](../25-testing.md) |
| module | A named part of a crate, usually a file, with its own private items. | [4b](../04b-rust-for-many-types.md) |
| monomorphisation | Making a separate version of generic code for each type that is used. | [4b](../04b-rust-for-many-types.md) |
| mouse report | A control sequence with which the terminal tells a program on the host of a click, of movement or of the wheel. | [17b](../17b-mouse.md) |
| move | Handing a value to a new owner. The old name can no longer be used. | [4](../04-rust-to-read.md) |

## N

| Term | Meaning | Chapter |
| --- | --- | --- |
| nagle's algorithm | Collects small pieces of data before sending them. Switched off here. | [20b](../20b-tcp.md) |
| NAK | "Not now, ask again later." Not an error. | [15](../15-usb.md) |
| neighbour discovery | The counterpart of ARP in IPv6. | [20](../20-ethernet-to-tcp.md) |
| network stack | The code that turns frames into connections and back. Here `vts-xarxa`. | [20](../20-ethernet-to-tcp.md) |
| never type (`!`) | `!`: the type of something that does not return. | [5](../05-rust-without-a-system.md), [6](../06-power-on.md) |
| newtype | A struct around one value, so that the compiler distinguishes it from others of the same form. | [4](../04-rust-to-read.md), [13](../13-escape-sequences-and-grid.md) |
| nightly | The version of the Rust compiler that is made each day and has unfinished options. The project uses that of one fixed day. | [26](../26-build-and-release.md) |
| `no_std` | An attribute: use `core` in place of the full standard library. | [5](../05-rust-without-a-system.md) |
| nonce | A number that may be used only once with the same key. | [21](../21-cryptography.md) |
| notch | The smallest step of a mouse wheel that you can feel. | [17b](../17b-mouse.md) |
| normal memory, device memory | Two labels in the page table. For normal memory accesses may be cached, merged and reordered; for device memory each access happens once and in order. | [7](../07-memory-and-caches.md) |
| NYET | "Not yet": the translator has no answer so far. | [16](../16-usb-host-driver.md) |

## O

| Term | Meaning | Chapter |
| --- | --- | --- |
| offset (of the view) | How many lines the shown text is above the end of the host's text. | [14b](../14b-selecting-and-looking-back.md) |
| OSC | Operating system command: `ESC ]`, a command that carries text, such as a title, a colour definition or text for the clipboard. | [13](../13-escape-sequences-and-grid.md), [14b](../14b-selecting-and-looking-back.md) |
| OSC 52 | The command with which a program on the host puts a text into the clipboard, written in base64. | [14b](../14b-selecting-and-looking-back.md) |
| overrun | A phase that ended more than 1 ms after its budget. The loop counts them. | [11](../11-main-loop.md) |
| owner | The variable, field or element that holds a value and at whose end the value ends. | [4](../04-rust-to-read.md) |

## P

| Term | Meaning | Chapter |
| --- | --- | --- |
| packet | The unit of IP. Also, more loosely, any piece of data that travels as one. | [20](../20-ethernet-to-tcp.md) |
| padding (in memory) | Bytes without a meaning, put in so that the next value is aligned. | [3](../03-the-machine.md) |
| padding (of a packet) | Random bytes that fill a packet up to a multiple of a fixed size. | [22](../22-ssh.md) |
| page | The smallest piece that the map can label, here 4 KiB. | [7](../07-memory-and-caches.md) |
| page table | The table in memory that the MMU reads: where each piece of address space leads, and with which rights. | [7](../07-memory-and-caches.md) |
| page, window | A page is a part of the framebuffer with room for a whole screen. The window is the part that the display shows. | [14](../14-renderer.md) |
| panic | A stop of the program because something happened that must not happen. | [4](../04-rust-to-read.md), [5](../05-rust-without-a-system.md) |
| partition table | The list in block 0 that says where on a card the volumes are. | [18](../18-sd-and-fat.md) |
| passphrase | The secret that opens a key file. It never leaves the terminal. | [23b](../23b-passwords-and-key-files.md) |
| path MTU discovery | Finding the largest packet that fits through all parts of the way. | [20b](../20b-tcp.md) |
| pattern | The form of a value with names at places, used in `let` and `match`. | [4](../04-rust-to-read.md) |
| pending | Signalled, but not yet served. | [8](../08-interrupts-and-time.md) |
| pending wrap | The state after a character in the last column: only the next character moves the cursor to a new line. | [13](../13-escape-sequences-and-grid.md) |
| person in the middle | An attacker who makes one connection with each side and passes messages on. | [22](../22-ssh.md) |
| phase | One part of a frame with one task, such as drawing or parsing. | [11](../11-main-loop.md) |
| PHY | The part of a network chip that drives the cable. | [16b](../16b-ethernet-over-usb.md) |
| physical size, virtual size | The part of the framebuffer that the display shows, and the whole buffer. | [12](../12-framebuffer.md) |
| `Pin` | A wrapper around a pointer which promises that the value behind it will not be moved any more. | [19](../19-async-without-a-runtime.md) |
| pitch | The distance in bytes from the start of one row of pixels to the start of the next. It can be more than the width of a row. | [12](../12-framebuffer.md) |
| pointer (in memory) | A variable whose value is an address. | [3](../03-the-machine.md) |
| pointer (of the mouse) | The place at which the mouse points. The terminal keeps it in pixels and shows it as one cell in inverse video. | [17b](../17b-mouse.md) |
| poll | To ask something to go on as far as it can without waiting, and to say how far it got. | [18](../18-sd-and-fat.md), [19](../19-async-without-a-runtime.md) |
| polling | Asking a device again and again until something has happened. | [3](../03-the-machine.md) |
| `Poll::Pending`, `Poll::Ready` | The two answers of a future: not finished, or finished with this result. | [19](../19-async-without-a-runtime.md) |
| port | A 2-byte number that stands for one program or connection in a computer. | [20](../20-ethernet-to-tcp.md) |
| preemption | An operating system interrupts a program to let another one run. This kernel does not do that. | [11](../11-main-loop.md) |
| private mode | A setting of the terminal that a program on the host switches on with `ESC [ ? number h` and off with `l`. | [17b](../17b-mouse.md) |
| procedural macro | Code of a crate that runs on the developer's computer during the build. | [26](../26-build-and-release.md) |
| processor mode | A state of the ARM processor with its own rights and some registers of its own, such as supervisor, IRQ or abort mode. | [6](../06-power-on.md) |
| program counter | The processor register `pc` with the address of the instructions being carried out. | [3](../03-the-machine.md) |
| pseudo terminal (pty) | A pair of ends on Unix that behaves towards a program like a real terminal. | [22b](../22b-ssh-login-and-shell.md) |
| PTY | Pseudo-terminal: a pair of connected ends through which a program believes that it talks to a terminal. | [13](../13-escape-sequences-and-grid.md) |
| public key, secret key | A pair of numbers that belong together. The first may be known to all, the second to nobody else. | [21](../21-cryptography.md) |

## R

| Term | Meaning | Chapter |
| --- | --- | --- |
| raw pointer | `*const T` or `*mut T`: an address with a type and no promises. | [5](../05-rust-without-a-system.md) |
| `Rc` | A counted pointer: several owners share one value within one thread. | [19](../19-async-without-a-runtime.md) |
| read, modify, write | Changing one field of a register: read all, change the field, write all back. | [3](../03-the-machine.md) |
| `RefCell` | A cell that checks the borrowing rules while the program runs, and panics if they are broken. | [19](../19-async-without-a-runtime.md) |
| register (of the processor) | One of the few storage places inside the processor. It has a name and no address. | [3](../03-the-machine.md) |
| relative, absolute | A relative value says how far something has moved, an absolute one where it is. Mice send relative values, tablets as a rule absolute ones. | [17b](../17b-mouse.md) |
| report | The bytes in which a keyboard says which keys are down, or a mouse what has happened since the last time. | [17](../17-keyboard.md), [17b](../17b-mouse.md) |
| report descriptor | A device's own description of its HID reports: which bits are buttons, movement or a wheel. A list of items that is read from the beginning to the end. | [16](../16-usb-host-driver.md), [17b](../17b-mouse.md) |
| report number | The first byte of a HID report, if a device has more than one kind of report. The standard calls it "report ID". | [17b](../17b-mouse.md) |
| report protocol | The mode of a HID device in which it sends the reports of its report descriptor, and not those of the boot protocol. | [17b](../17b-mouse.md) |
| reproducible build | The same source always gives the same file, byte by byte. | [26](../26-build-and-release.md) |
| reset note | 28 bytes in RAM that say what the kernel was doing. They survive a restart and are read by the next boot. | [9](../09-faults-and-watchdog.md) |
| reset (RST) | A TCP packet that ends a connection at once. | [20b](../20b-tcp.md) |
| reset (USB) | A signal that puts a device into its first state, in which it answers at address 0. | [16](../16-usb-host-driver.md) |
| RGB565 | A pixel format of 16 bits: 5 for red, 6 for green, 5 for blue. | [12](../12-framebuffer.md) |
| ring | An array whose start can lie at any place and which continues at the beginning after its end. | [13](../13-escape-sequences-and-grid.md) |
| role (of a USB device) | What the driver does with a device: it is a hub, a keyboard, a mouse, both of these, a network adapter, or unused. | [16](../16-usb-host-driver.md) |
| root port | The port at the host controller itself. | [16](../16-usb-host-driver.md) |
| runtime, executor | The part of a program that polls futures. Here it is a few lines of our own. | [19](../19-async-without-a-runtime.md) |

## S

| Term | Meaning | Chapter |
| --- | --- | --- |
| safe wrapper | A safe function with unsafe code inside that no caller can misuse. | [5](../05-rust-without-a-system.md) |
| salt | Random bytes that are mixed in, so that work done in advance is of no use. | [23b](../23b-passwords-and-key-files.md) |
| sans-IO | A style in which protocol code takes and gives bytes but never touches the network itself. | [16b](../16b-ethernet-over-usb.md), [22](../22-ssh.md) |
| scope | The part of the program in which a name is valid, usually to the end of the block. | [4](../04-rust-to-read.md) |
| scrollback | The lines that have left the screen at the top and are kept, 1,000 at most. | [14b](../14b-selecting-and-looking-back.md) |
| SDSC, SDHC, SDXC | Classes of SD cards by capacity. SDSC cards are addressed by byte, the others by block. | [18](../18-sd-and-fat.md) |
| section (of a page table) | An entry that covers a whole MiB at once. | [7](../07-memory-and-caches.md) |
| section (of a program) | A group of similar content in a program: `.text` (code), `.rodata` (constants), `.data`, `.bss`. | [6](../06-power-on.md) |
| seed file | 32 secret bytes on the SD card, one of the sources of the random numbers. | [21b](../21b-secrets-and-randomness.md) |
| seed (of a test) | The number from which a generator of random input starts, so that a run can be repeated. | [25](../25-testing.md) |
| segment | The unit of TCP. | [20](../20-ethernet-to-tcp.md) |
| selection | A marked piece of text. The engine remembers its two ends as places in the grid. | [14b](../14b-selecting-and-looking-back.md) |
| `Send` | A label for types whose values may be handed to another thread. | [5](../05-rust-without-a-system.md) |
| sequence number (SSH) | The number of a packet. Both sides count it, and nobody sends it. | [22](../22-ssh.md) |
| sequence number (TCP) | The number of a byte in the stream. | [20b](../20b-tcp.md) |
| session id | The exchange hash of the first key exchange. It names the connection. | [22](../22-ssh.md) |
| SGR | Select graphic rendition: the command `ESC [ ... m`, which sets colours and styles for the text that follows. | [13](../13-escape-sequences-and-grid.md) |
| SGR encoding | The form of mouse reports with decimal numbers (mode 1006): `ESC [ < button ; column ; row`, then `M` or `m`. | [17b](../17b-mouse.md) |
| shadow | The renderer's copy of the cells as it last drew them. | [14](../14-renderer.md) |
| shadowing | Using a name again for a new variable, which hides the old one. | [4](../04-rust-to-read.md) |
| shared reference | `&T`: one of any number of loans for reading. | [4](../04-rust-to-read.md) |
| shared secret | The result of a key agreement. | [21](../21-cryptography.md) |
| shift | Moving all bits of a number to the left or right. | [3](../03-the-machine.md) |
| signature | A number that only the owner of a secret key can make and everybody with the public key can check. | [21](../21-cryptography.md) |
| silly window avoidance | Announcing more room only if it is a worthwhile amount. | [20b](../20b-tcp.md) |
| simulated device | Code in a test that behaves like a device, and can fail in planned ways. | [25](../25-testing.md) |
| slice (of host text) | The largest piece of text that is parsed before the loop looks at the clock, 1,024 bytes. Not the Rust type of the same name. | [11](../11-main-loop.md) |
| slice pattern | A pattern in `match` that compares the length and the elements of a slice. | [13](../13-escape-sequences-and-grid.md) |
| slice (Rust) | A view of a row of elements: an address and a length. | [4](../04-rust-to-read.md) |
| span | A horizontal run of ready pixels, written at once. | [12](../12-framebuffer.md) |
| spare rows | Rows of a page beyond the screen, so that a scroll can move the window and leave the drawn rows alone. | [14](../14-renderer.md) |
| split transaction, start-split, complete-split | A transaction through a translator: the question is handed in, the answer fetched later. | [16](../16-usb-host-driver.md) |
| stack | Memory for the local variables of the functions that are running. It grows with each call and shrinks with each return. | [3](../03-the-machine.md) |
| stack frame | The piece of stack that one call of a function reserves. | [9](../09-faults-and-watchdog.md) |
| stack pointer | The processor register `sp` with the address of the end of the stack in use. | [3](../03-the-machine.md) |
| STALL | "I refuse", or "this endpoint has stopped". | [15](../15-usb.md) |
| stateless address autoconfiguration | A device makes its own IPv6 address from the prefix that the router announces. | [20](../20-ethernet-to-tcp.md) |
| state machine | A program that is always in one of a few states, and in which state and input decide the next state. | [13](../13-escape-sequences-and-grid.md), [16](../16-usb-host-driver.md), [18](../18-sd-and-fat.md) |
| static | A variable at a fixed address that exists as long as the program. | [3](../03-the-machine.md), [5](../05-rust-without-a-system.md) |
| status register (CPSR) | The processor register that holds the mode and says whether interrupts may come. | [3](../03-the-machine.md), [8](../08-interrupts-and-time.md) |
| stream cipher | Encrypts by combining the text with noise that is made from a key. | [21](../21-cryptography.md) |
| strict key exchange | Two extra rules for SSH that close the gap used by the Terrapin attack. | [22](../22-ssh.md) |
| struct | A type made of named fields. | [4](../04-rust-to-read.md) |
| stub (crate) | A crate with name and version and no contents, in place of one that no build uses. | [26](../26-build-and-release.md) |
| superloop | One endless loop that calls all parts of a program one after another. | [11](../11-main-loop.md) |
| `Sync` | A label for types that several threads may use through shared references. | [5](../05-rust-without-a-system.md) |
| synchronised output | Mode 2026: the host marks the start and the end of a change that is to be shown as a whole. The picture waits 47 ms at a time, and at most 1 s for the end. | [14](../14-renderer.md) |

## T

| Term | Meaning | Chapter |
| --- | --- | --- |
| tag (of a MAC) | The result of a MAC, attached to a packet. | [21](../21-cryptography.md) |
| tag (of a mailbox message) | One request in a message to the firmware, with its number, its size and room for the answer. | [12](../12-framebuffer.md) |
| target | The kind of machine for which the compiler produces code. | [5](../05-rust-without-a-system.md) |
| TCP | Transmission Control Protocol: makes a reliable stream of bytes from unreliable packets. | [20b](../20b-tcp.md) |
| tearing | A picture whose upper part is new and whose lower part is old, because it changed while it was being read. | [14](../14-renderer.md) |
| three-way handshake | The three messages that open a TCP connection. | [20b](../20b-tcp.md) |
| TLSF | "Two-level segregated fit", an allocator with one list for each range of sizes, which finds a block in bounded time. | [10](../10-heap.md) |
| token bucket | A limit for how often something may happen: each time costs a token, and tokens come back at a fixed rate. | [20b](../20b-tcp.md) |
| TOML | A text format for settings with sections and lines `key = value`. The terminal reads a small part of it. | [24](../24-settings-and-menu.md) |
| trait | A set of functions that a type can provide. | [4b](../04b-rust-for-many-types.md) |
| transaction | The smallest exchange on USB: normally a token, data and a handshake. | [15](../15-usb.md) |
| transaction translator | The part of a high-speed hub that talks to slow devices for the host. | [16](../16-usb-host-driver.md) |
| transfer | One job for the bus, made of one or more transactions. | [15](../15-usb.md) |
| translation fault, permission fault | Nothing is mapped at the address; or it is mapped, but the access is forbidden. | [9](../09-faults-and-watchdog.md) |
| translation lookaside buffer (TLB) | The MMU's store of its most recent translations. | [7](../07-memory-and-caches.md) |
| transposition | Turning the rows of a table into columns. | [14](../14-renderer.md) |
| trust on first use | A person checks a key at the first contact, and the program compares it from then on. | [23](../23-session.md) |
| tuple | A group of values without names, such as `(u32, u32)`. `()` is the empty one. | [4](../04-rust-to-read.md) |
| type erasure | Keeping a value without its exact type, with the matching functions beside it. `dyn` does this. | [20](../20-ethernet-to-tcp.md) |
| typestate | A pattern in which the type of a value shows its state, so that wrong orders of calls do not compile. | [10](../10-heap.md) |

## U

| Term | Meaning | Chapter |
| --- | --- | --- |
| UART | The device that sends and receives text over a serial line, bit by bit. | [3](../03-the-machine.md) |
| undefined behaviour | A breach of a rule on which the compiler relies. Afterwards nothing about the program is certain. | [5](../05-rust-without-a-system.md) |
| uninhabited type | A type without any possible value, such as an enum without variants. | [11](../11-main-loop.md) |
| `unsafe` | Marks code whose correctness a person has to prove, since the compiler cannot. | [5](../05-rust-without-a-system.md) |
| `UnsafeCell` | The basic type for interior mutability. | [5](../05-rust-without-a-system.md) |
| usage | The number that says what a value in a HID report means; for a keyboard, the position of a key. From the HID Usage Tables. | [17](../17-keyboard.md), [17b](../17b-mouse.md) |
| usage page | The topic to which a usage belongs, for example 1 for the "generic desktop" and 9 for buttons. | [17b](../17b-mouse.md) |

## V

| Term | Meaning | Chapter |
| --- | --- | --- |
| vector table | A row of instructions at a fixed place; the processor jumps to one of them for each kind of interrupt or fault. | [8](../08-interrupts-and-time.md) |
| vendoring | Keeping the source of other people's crates in one's own repository. | [26](../26-build-and-release.md) |
| view | The part of the terminal that lets you look back and copy. Each key of a session passes it first. | [14b](../14b-selecting-and-looking-back.md) |
| virtual address, physical address | The address that a program uses, and the one that goes to the memory bus. In this kernel they are equal. | [7](../07-memory-and-caches.md) |
| volatile access | A read or write that the compiler must perform, in the written order among volatile accesses. | [5](../05-rust-without-a-system.md) |
| volume | An area of a card with one file system. | [18](../18-sd-and-fat.md) |

## W

| Term | Meaning | Chapter |
| --- | --- | --- |
| waker | The object with which a future says that it is worth polling again. Ours does nothing, as the loop asks anyway. | [19](../19-async-without-a-runtime.md) |
| watchdog | A countdown in hardware that restarts the chip unless the program winds it back in time. | [9](../09-faults-and-watchdog.md) |
| `wfi` (wait for interrupt) | Stops the processor until an interrupt is pending, even a masked one. | [8](../08-interrupts-and-time.md) |
| window | The amount that the other side may send before it has to wait. TCP has one for a connection, SSH one for a channel. | [20b](../20b-tcp.md), [22b](../22b-ssh-login-and-shell.md) |
| wiping | Overwriting a secret in memory in a way that the compiler must not leave out. | [21b](../21b-secrets-and-randomness.md) |
| word | Four bytes on this processor. | [3](../03-the-machine.md) |
| write 1 to clear | A register bit that becomes 0 when a 1 is written to it. | [15b](../15b-usb-controller.md) |
| write-back cache | A cache that keeps a change to itself and writes it to memory later. | [7](../07-memory-and-caches.md) |
| write buffer | A queue in which the processor puts writes so that it can go on at once. | [7](../07-memory-and-caches.md), [12](../12-framebuffer.md) |
| W^X | The rule that memory may be writable or executable, never both. | [7](../07-memory-and-caches.md) |

## Z

| Term | Meaning | Chapter |
| --- | --- | --- |
| zero-sized type | A type whose values take no memory. | [5](../05-rust-without-a-system.md) |
