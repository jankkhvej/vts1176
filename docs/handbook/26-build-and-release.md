# 26. Build, supply chain, release

At the end of all this there is one file, `kernel.img`, and people put it on a card and type their passwords into it. This chapter follows the way from the sources to that file, and asks at each station: how do we know that what comes out is what went in? It is about compilers and checksums, and in the end about trust.

**You need:** [chapter 2](02-code-map.md) (the crates), [chapter 5](05-rust-without-a-system.md) (`no_std`, target, features), [chapter 6](06-power-on.md) (how the firmware loads the kernel). **Code:** [`Makefile`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/Makefile), [`Cargo.toml`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/Cargo.toml), [`.cargo/config.toml`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/.cargo/config.toml), [`deny.toml`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/deny.toml), [`scripts/build-kernel.sh`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/scripts/build-kernel.sh), [`vts-tools/src/vendor.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/vendor.rs), [`vts-tools/src/release.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/release.rs).

## The question

A program consists of its own code, of the code of others, and of the tools that turned both into numbers. Which of these could be exchanged without anybody noticing?

## The idea

Think of a kitchen that cooks for people with allergies. Three rules apply there. Everything that goes into the pot is on a *list*. Every delivery is *opened and checked* before it reaches the shelf, and nobody runs to the shop during cooking. And the recipe is so exact that a second kitchen gets *the same dish*, so that a guest can have it checked.

The list is `DEPENDENCIES.md` and `cargo-tree.txt`. The shelf is the folder `vendor/`. The second kitchen is anybody who builds the release and compares the checksum.

The diagram shows the way of the code.

```mermaid
flowchart TB
  up["Code of others"] --> read["Read and recorded:<br/>audits.toml"] --> shelf["vendor/ and<br/>third_party/"]
  own["Our crates"] --> cargo["Compiler,<br/>pinned version"]
  shelf --> cargo
  cargo --> elf["ELF file"]
  elf --> frames["Check of the<br/>stack frames"]
  frames --> img["kernel.img"]
  img --> card["Card image,<br/>SHA256SUMS"]
  fw["Firmware, sums<br/>compared"] --> card
```

## The build

### A compiler for a machine without a system

`cargo` is Rust's tool for building. A plain `cargo build` makes a program for the computer you are sitting at. For the board there is an alias:

[`.cargo/config.toml`, lines 4 to 13](https://github.com/jankkhvej/vts1176/blob/v0.2.0/.cargo/config.toml#L4-L13)

```toml
[alias]
kernel = [
    "build",
    "--package", "vts-kernel",
    "--target", "armv6-none-eabihf",
    "--release",
    "--locked",
    "-Zbuild-std=core,alloc",
    "-Zbuild-std-features=compiler-builtins-mem",
]
```

- `--target armv6-none-eabihf` is the machine: a processor of the ARMv6 family, no operating system, floating-point numbers in registers.
- `-Zbuild-std=core,alloc`: for common targets, Rust comes with a ready standard library. For this one it does not. So the two parts that work without a system are compiled as well, from source.
- `--locked`: if the versions in `Cargo.lock` do not fit any more, stop, and do not look for others.

Options with `-Z` exist only in the *nightly* compiler, which is made anew each day. A compiler that changes daily would be a poor foundation. So [`rust-toolchain.toml`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/rust-toolchain.toml) names the version of one particular day. `rustup`, the tool that manages compilers, reads this file and picks that version. A newer one is a change like any other, with a review.

### From ELF to a plain file

The compiler delivers an ELF file. It has a table of contents that says which part belongs at which address, and a lot of information for debugging. The firmware of the Raspberry Pi reads none of this. It copies the file to address `0x8000` and jumps there. So everything but the contents has to go:

[`scripts/build-kernel.sh`, lines 20 to 27](https://github.com/jankkhvej/vts1176/blob/v0.2.0/scripts/build-kernel.sh#L20-L27)

```sh
elf=target/armv6-none-eabihf/release/vts-kernel

host=$(rustc -vV | sed -n 's/^host: //p')
tools="$(rustc --print sysroot)/lib/rustlib/$host/bin"

scripts/check-frames.sh "$elf" "$tools/llvm-objdump"
"$tools/llvm-objcopy" -O binary "$elf" "$img"
echo "$img: $(wc -c < "$img" | tr -d ' ') bytes, sha256 $(shasum -a 256 "$img" | cut -d' ' -f1)"
```

`llvm-objcopy -O binary` writes the bytes as they shall lie in memory, beginning with the first one. This only works because the linker script has put the very first instruction at the front ([chapter 6](06-power-on.md)). The last line prints size and checksum, for example:

```text
stack: the largest frame is 25280 bytes, the guard 32768
target/kernel.img: 1400852 bytes, sha256 bb79db447ddb137af65d04e85cfde44a954a12f7429b9787adda4af5095e3535
```

This is the build with the tests inside. The file of a release, without them, has 1,286,160 bytes, about 1.3 MB.

Some bytes of the file come from text. The build script of the kernel, which runs on your computer, reads the font files in [`assets/fonts`](https://github.com/jankkhvej/vts1176/tree/v0.2.0/assets/fonts), packs them and hands the result to the compiler ([chapter 12b](12b-fonts.md)). It reads only files of the repository.

### Hardware note: a guard that can be jumped over

What is the first of these two lines about?

**Looks like** a statistic.

**Really is** the proof for a promise of [chapter 7](07-memory-and-caches.md). Below the stack is a gap in the memory map, the *guard*. A stack that grows too large hits the gap, and the processor reports a fault. But the stack does not grow byte by byte. A function moves the stack pointer once, by all that it needs. If that were 40,000 bytes, and the gap has 32,768, the function would land *behind* the gap, in somebody else's memory, and no fault would occur.

On large systems the compiler inserts code that touches the stack in small steps. For this target it does not. So [`scripts/check-frames.sh`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/scripts/check-frames.sh) reads the finished program, in the form of assembly text, and adds up for each function how far it moves the stack pointer. The largest step must be smaller than the guard.

**Without it** one large array in one function would silently defeat the protection.

**Also worth noticing** is this condition in the script:

[`scripts/check-frames.sh`, lines 79 to 80](https://github.com/jankkhvej/vts1176/blob/v0.2.0/scripts/check-frames.sh#L79-L80)

```sh
    if (count < 100 || largest < 1024)
        problem("the disassembly was not understood")
```

If the script finds suspiciously few functions, or no large frame, it assumes that it has not understood the text, and *fails*. Suppose a new version of the tool wrote the instructions a little differently. Without these lines, the check would find nothing to complain about, for ever. A check has to prove that it has looked.

### Optimised, and still careful

[`Cargo.toml`, lines 143 to 150](https://github.com/jankkhvej/vts1176/blob/v0.2.0/Cargo.toml#L143-L150)

```toml
[profile.release]
codegen-units = 1
lto = true
opt-level = 2
debug = true
# A sum that wraps around is a bug: stop with a report, do not go on with a
# wrong number (docs/brief.md, Security model).
overflow-checks = true
```

- `codegen-units = 1` and `lto = true` let the compiler see the whole program at once. It takes longer, and the program usually becomes smaller and faster.
- `overflow-checks = true` is unusual. Normally Rust checks sums only in the versions for developers. In a release, 255 + 1 in one byte would silently be 0. Here it ends in a panic with a report. The brief gives the price: the parser needed 136 instructions for a byte in place of 120, and 126 after a repair ([chapter 14](14-renderer.md) and [chapter 11](11-main-loop.md) have more about time).

### Checks before a merge

| Command | When | What |
| --- | --- | --- |
| `make quick` | while working | format, lints, links in comments, tests on the Mac |
| `make check` | before a merge | the same, and the kernel in QEMU |
| `make release-check` | before a release, after a change of a dependency | also the kernel of a release, Miri, slow tests, dependencies |

One line at the top of the Makefile turns warnings into errors. It applies only here. Somebody who tries something out with `cargo build` is not stopped by an unused variable.

## The code of others

### Why this is dangerous

When you add a library, its code runs in your program. Less known is that some of it runs *on your computer, during the build*. In Rust these are *build scripts* (`build.rs`) and *procedural macros*. They may do whatever you may do: read files, open connections. [The brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L428) tells of a case from August 2026, in which a hijacked account was used to publish poisoned versions of known crates ([RUSTSEC-2026-0260](https://rustsec.org/advisories/RUSTSEC-2026-0260)). The build script of a dependency that they had added downloaded the harmful program.

A checksum does not help against this by itself. It says that you got the file which was published. It does not say what is in it.

### Five answers

**1. Few.** The kernel's own crate names one external crate, for the heap. A few more small ones come with the forks. [`CLAUDE.md`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/CLAUDE.md#L39-L41) puts it as a rule: prefer one that you understand to several, and port small pieces into your own source. The list with version, licence and origin is in [`DEPENDENCIES.md`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/DEPENDENCIES.md). The tree of all crates is in the file `cargo-tree.txt`, so a new one shows as a changed line in the review.

**2. In the repository.** `make vendor` copies the source of all external crates into the folder `vendor/`. This part of the configuration makes sure that nothing else is used:

[`.cargo/config.toml`, lines 44 to 52](https://github.com/jankkhvej/vts1176/blob/v0.2.0/.cargo/config.toml#L44-L52)

```toml
# All crates come from vendor/ (`make vendor`), never from the network.
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"

[net]
offline = true
```

After that you can pull the network cable and build. If a crate vanished from the internet tomorrow, nothing would change here.

**3. Read.** For each crate that is compiled there is an entry in [`supply-chain/audits.toml`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/supply-chain/audits.toml). It has the version, the date, and how much was read: `full`, `partial` or `none`. The entries are honest. For the crate that opens a window on the Mac, the file says that the build script was read in full, and also "Rust sources not read". That is allowed, as it never gets onto the board. What is linked into `kernel.img` must be `full`, and a program checks this.

**4. No surprises during the build.** `deny.toml` is the configuration of `cargo-deny`, a tool that checks the tree of crates. Build scripts are forbidden unless they are listed:

[`deny.toml`, lines 87 to 95](https://github.com/jankkhvej/vts1176/blob/v0.2.0/deny.toml#L87-L95)

```toml
allow-build-scripts = [
    # Desktop harness only: compiles minifb's three Objective-C files with
    # cc and links Metal/MetalKit. Read for 0.29.1.
    { crate = "minifb@0.29.1" },
    # Via rlsf (kernel heap): runs `$RUSTC --version` and writes the
    # version to OUT_DIR for its proc-macro. Read in full for 1.0.23, as
    # was the proc-macro itself.
    { crate = "rustversion@1.0.23" },
]
```

The versions are part of the entry. A new version is a new script and has to be read again. The same file lists the licences that are allowed and forbids two versions of the same crate. It also names crates that are not selected, such as other cryptography ([chapter 21](21-cryptography.md)).

**5. Watched.** A library can be good today, and tomorrow somebody finds a hole in it. `make advisories` compares all crates with the public database of [RustSec](https://rustsec.org). This is also done each day on GitHub. The forks need special care here. To `cargo` they are our own crates, so no tool would connect them with a report about the original. This list does:

[`crates/vts-tools/src/advisories.rs`, lines 27 to 34](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/advisories.rs#L27-L34)

```rust
/// Upstream crate, the release that the fork is based on (`DEPENDENCIES.md`), and the fork.
const FORKS: [(&str, &str, &str); 5] = [
    ("alacritty_terminal", "0.26.0", "crates/vts-alacritty"),
    ("sunset", "0.6.0", "crates/vts-sunset"),
    ("vte", "0.15.0", "crates/vts-vte"),
    ("xarxa", "0.15.0", "crates/vts-xarxa"),
    ("xarxa-driver", "0.2.0", "crates/vts-xarxa/src/driver"),
];
```

And here again there is a guard against looking at nothing: if the database has fewer than 1,000 reports, the check fails, because then its format or its place has probably changed.

### Stubs: a shelf without strangers

`cargo vendor` copies the crates for *all* platforms, also those for Windows that nobody here will ever compile. That would be a lot of unread code in the repository. So the tool replaces each crate that no build for our two platforms uses with a *stub*: its name, its version, and an empty library.

If somebody needed such a crate by accident, the build would fail, as there is nothing in it. This is better than code that nobody has read.

To make a stub, the tool removes lines from the crate's manifest. It does so with a filter that is rather crude, and then proves that the result is right:

[`crates/vts-tools/src/vendor.rs`, lines 480 to 492](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/vendor.rs#L480-L492)

```rust
    // The filter of lines is simple; prove that it did exactly what was meant.
    let mut wanted = toml(text)?;
    wanted.retain(|name, _| !DROP_TABLES.contains(&name.as_str()));
    if let Some(Value::Table(package)) = wanted.get_mut("package") {
        package.retain(|key, _| !DROP_PACKAGE_KEYS.contains(&key.as_str()));
    }
    let lib = Table::from([("path".into(), Value::Text(STUB_LIB.into()))]);
    wanted.insert("lib".into(), Value::Table(lib));
    if toml(&out)? != wanted {
        return Err("a stub's manifest differs from the intended edit".into());
    }
    Ok(out)
}
```

It reads the original with a real parser, makes the change in the data, and compares that with the filtered text. If they differ, it stops. This is a useful pattern: do it in a crude way, check it in a strict way.

### A sum over the sums

`cargo` checks the files in `vendor/` against a list of checksums, and this list lies in the same folder. Somebody who changes a file could change the list as well. The tool therefore calculates a sum of its own over the names and contents of all files:

[`crates/vts-tools/src/vendor.rs`, lines 413 to 423](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/vendor.rs#L413-L423)

```rust
/// One sum over names and contents of all files of a vendored package. Cargo compares them only
/// with `.cargo-checksum.json`, which lies next to them, so a change to both would go unnoticed.
fn digest(package: &Path) -> Result<String> {
    let mut list = String::new();
    for (name, sum) in sums_of(package)? {
        if name != CHECKSUMS {
            list += &format!("{sum}  {name}\n");
        }
    }
    sum_of(list.as_bytes())
}
```

The result is compared with the entry in `audits.toml`. So the entry says "*these* bytes were read", and not only "this version".

### Who checks the checker?

The tool that does all this is `vts-tools`. It has no dependencies at all, not even for reading TOML. If it used a crate from `vendor/`, it would have to trust the shelf before it has checked it. [`scripts/without-cargo.sh`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/scripts/without-cargo.sh) can even build it without `cargo`, with two calls of the compiler. That is also how it runs on GitHub.

C code and firmware are not crates. The C code is in `third_party/` with the hash of its origin and a list of checksums. The firmware is not in the repository. The next section shows how it is checked.

## A release

`make release FIRMWARE=DIRECTORY` makes the files that a user downloads: an image of a whole SD card, `kernel.img` alone, the licences, and `SHA256SUMS`.

1. The kernel is built **without the feature `tests`**. A release has no deliberate faults and no speed tests.
2. The files of the **firmware** are compared with four checksums in the source code. A wrong or damaged version stops the release.
3. The kernel is searched for **paths of this computer**. The compiler likes to write source paths into a program, for its messages. They would say something about the developer, and the same code would give another file on another computer:

[`crates/vts-tools/src/release.rs`, lines 111 to 121](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/release.rs#L111-L121)

```rust
/// A path of this computer would be in the release for good, and make it differ elsewhere.
fn path_inside(kernel: &[u8]) -> Option<String> {
    let paths = [
        "/Users/".to_string(),
        "/home/".to_string(),
        root().display().to_string(),
    ];
    paths
        .into_iter()
        .find(|path| kernel.windows(path.len()).any(|w| w == path.as_bytes()))
}
```

4. The texts of the **licences** of all that is linked into the kernel, the two fonts from others included, are collected. If one has none, the tool stops.
5. The **image of the card** is written. This is done by code of our own, not by the tools of macOS, because those put the present time into it.
6. It is packed with `xz`, with **one thread**. With several, the packed file would look different.

One part of a release is written by hand. [`CHANGELOG.md`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/CHANGELOG.md) says for the people who use the terminal what differs from the version before, and its [rules](https://github.com/jankkhvej/vts1176/blob/v0.2.0/CLAUDE.md#L164-L188) are short:

- A change that a user can notice, or that matters for security, gets its entry under `[Unreleased]`, in the same pull request. Refactoring, tests and tools get none.
- The groups are `Added`, `Changed`, `Deprecated`, `Removed`, `Fixed` and `Security`. What stops working after an update is always listed.
- For a release, the entries move under the number and the date of the new version.

The text of the release on GitHub is made from that section and must not say anything different.

### Reproducible: the same bytes again

A build is called *reproducible* if the same source always gives the same file, byte by byte. That does not come by itself. You have met three ways in which a computer leaves its traces in a file: the time, the paths, and the number of threads.

What is it good for? You download `kernel.img`. You can read the source, but how do you know that this file was made from it? If the build is reproducible, you build it yourself and compare one number. The brief states that two clean builds give the same `kernel.img`. You need not trust the computer of whoever made the release, and they need not trust it themselves.

The comment at the top of `release.rs` also names the limit: the *packed* image depends on the version of `xz`. So the sum of the unpacked one is the one to compare. The C code needs one exact version of the C compiler as well.

## Why it is done this way

**Why keep the code of others in the repository?** It makes the repository larger. In exchange, each change of foreign code is a visible change here, in the same review as everything else.

**Why not a tool such as `cargo-vet`?** The brief names it as not selected. It would bring far more code onto the developer's computer than the product itself uses.

**Why does almost nothing run on GitHub?** The complete build needs macOS on ARM and an exact C compiler. Ready-made building blocks for such services are dependencies, too, with access to the repository. The one daily job uses none of them, and its token has no rights: `permissions: {}`.

## Common misreadings

**"Rust's safety protects against bad dependencies."** Safety is about memory. A crate that sends your key somewhere can be written in perfectly safe Rust.

**"`Cargo.lock` makes the build reproducible."** It fixes the versions of the crates. The compiler, its options, paths and times are still open.

**"The checksum proves that the code is good."** It proves that it is *the same*. Whether it is good, somebody has to have read.

**"Vendored means forked."** What is in `vendor/` is unchanged or empty. What we have changed is in `crates/`, under our own name for the folder.

## In larger systems

Companies often keep copies of foreign packages on servers of their own, and there are standard formats for listing what a product contains. The project [Reproducible Builds](https://reproducible-builds.org) collects practices and tools for comparing builds that were made independently. The ideas are the same as here: a list, a shelf of one's own, and a second kitchen.

## The rest of the area

| File | What it does |
| --- | --- |
| [`vts-tools/src/main.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/main.rs) | The commands: `boot`, `test`, `card`, `release`, `vendor`, `advisories`, `board`, `probe`. |
| [`vts-tools/src/fat32.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/fat32.rs) | Writes the image of a card with fixed times and numbers. |
| [`vts-tools/src/value.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/value.rs) | Reads JSON and TOML, as far as the tools need it. |
| `cargo-tree.txt` | The tree of crates, checked in. |
| [`clippy.toml`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/clippy.toml) | Lets tests do what the product must not, such as `unwrap`. |
| [`scripts/coverage.sh`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/scripts/coverage.sh), [`scripts/miri.sh`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/scripts/miri.sh), `scripts/run-qemu.sh` | See [chapter 25](25-testing.md). |
| `boot/config.txt`, `boot/terminal.example.toml` | The settings of the firmware ([chapter 6](06-power-on.md)) and an example of ours ([chapter 24](24-settings-and-menu.md)). |

## Summary

- The compiler is pinned to one day, and the standard library is built along with the kernel.
- An ELF file becomes a plain file, and a script proves that no function can jump over the guard.
- Foreign code is listed, read, kept in the repository and compared by checksum.
- Checks have to prove that they have looked.
- The same source gives the same bytes, so that nobody has to be believed.

## Try it

- Build the kernel twice and compare the sums: [lab 2](labs/02-inside-the-kernel-image.md), steps 1 and 8.
- Change one byte in `vendor/` in a copy, and see which check notices: [lab 2](labs/02-inside-the-kernel-image.md), step 9.
- Make the guard smaller than the largest frame: [lab 17](labs/17-break-the-machine.md), step 1.

1. Somebody changes a file in `vendor/` *and* the list of checksums next to it. Does `cargo build` notice? Does `make vendor-check`?
2. Why may a crate for the desktop program be only partly read, although it runs on the developer's computer?
3. Two people build the release and get different sums for the packed image, but the same for the unpacked one. What has happened, and is it bad?
4. Why does `check-frames.sh` fail if it finds fewer than 100 functions?

<details>
<summary>Answers</summary>

1. `cargo` does not, since list and file fit together. `make vendor-check` does: the sum over all files is no longer the one in `audits.toml`.
2. It is a compromise, and the file says so openly. The build script was read in full, as it runs during the build. The rest cannot get onto the board, and that is where the secrets are.
3. Their versions of `xz` pack differently. It is not bad: the contents are the same.
4. Then it has probably not understood its input. "Nothing found" would otherwise look the same as "all is well".

</details>

Next: you have seen all parts. [Chapter 27](27-key-press-again.md) follows the key press once more, this time in full detail.
