# 24. Settings, languages and the setup menu

A terminal that connects to the wrong host, or shows its text turned by 90 degrees, has to be put right by somebody who may have nothing but this terminal. So there is a file that can be edited on any computer, and a menu that edits the same file on the terminal. This chapter shows how both live together: mistakes in the file never stop the terminal, and the menu never destroys what a person wrote into the file.

**You need:** [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) (lifetimes, enums, traits), [chapter 18b](18b-saving-safely.md) and [chapter 19](19-async-without-a-runtime.md) (saving as a job). **Code:** [`vts-core/src/settings.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/settings.rs), [`vts-core/src/strings.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/strings.rs), [`vts-setup/src/menu.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/menu.rs), [`vts-setup/src/item.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/item.rs), [`vts-kernel/src/setup.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/setup.rs).

## The question

The file `terminal.toml` has two authors: a person with a text editor, and a menu. Either can be wrong, and either can change the file behind the other's back. How do we keep that from ending in a dead terminal or a ruined file?

## The idea

Two decisions carry this chapter.

**A mistake costs one line.** Think of a form in which one field is illegible. A good clerk does not throw the form away. They fill in the usual value, make a note, and go on. The settings are read in the same way. There is *always* a result. Each setting has a default, and each line that cannot be used becomes a remark.

**The text is the truth.** The obvious way is to read a settings file into variables, let a dialog change the variables, and write a new file from them. After that, all comments are gone. Here the menu keeps the *text* and changes a few letters in it. To show a value, it reads the text again with the same parser that the terminal uses.

### A worked example

This file has several mistakes. Can you find them?

```toml
[host]
name = "host.example"
port = 70000   # high

[terminal]
langauge = "pl_PL"
screen_off = 5
screen_off = 30
```

This is what the parser says about it:

```text
terminal.toml, line 3: this value is not possible, the default is used: host.port
terminal.toml, line 6: unknown setting: terminal.langauge
terminal.toml, line 8: set before, the first value counts: terminal.screen_off
terminal.toml: a setting is missing: host.user
```

And this is what it gives back: the host `host.example`, port 22, no user, English, and the screen goes off after 5 minutes. Four mistakes, and all the rest works. The remarks appear on the screen after the start, each with its line number if there is one. A setting that is missing has none.

## Reading: the path of one line

`parse` takes the bytes of the file and returns two things, never an error:

[`crates/vts-core/src/settings.rs`, lines 278 to 288](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/settings.rs#L278-L288)

```rust
/// Read the contents of the file.
pub fn parse(file: &[u8]) -> (Settings<'_>, Problems<'_>) {
    let mut settings = Settings::default();
    let mut problems = Problems::default();
    let text = match core::str::from_utf8(file) {
        Ok(text) if file.len() <= MAX_BYTES => text,
        _ => {
            problems.add(Problem::UNREADABLE);
            return (settings, problems);
        }
    };
```

The caller cannot forget the problems by accident, as they are part of the result. Only if the whole file is unusable (not UTF-8 or larger than 16 KiB) is there a single remark and nothing but defaults.

Then the text is read line by line. The interesting part is what happens with a key and a value:

[`crates/vts-core/src/settings.rs`, lines 321 to 342](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/settings.rs#L321-L342)

```rust
        let Some(section) = section else { continue };
        let Some((key, value)) = key_and_value(line) else {
            report(Kind::NotUnderstood, "", "");
            continue;
        };
        if seen.iter().take(seen_len).any(|s| *s == (section, key)) {
            report(Kind::Twice, section, key);
            continue;
        }
        match settings.set(section, key, &value) {
            Set::Done => {}
            Set::WrongValue => report(Kind::WrongValue, section, key),
            Set::UnknownKey => {
                report(Kind::UnknownKey, section, key);
                continue;
            }
        }
        if let Some(free) = seen.get_mut(seen_len) {
            *free = (section, key);
            seen_len += 1;
        }
    }
```

What to notice:

- `section` is `None` after a section that nobody knows. Then `let Some(section) = section else { continue }` skips the lines below it in silence. One misspelt heading gives one remark and not ten.
- `seen` is a list of the settings so far. A second line for the same setting is reported, and the first one counts.
- A line with a *wrong value* is put on the list, too. That is why, for a host name that is present and wrong, there is no additional remark that it is missing. One mistake, one remark.
- Nothing is allocated. `seen` is an array with room for more settings than exist, and the remarks go into one of eight places. Any further ones are only counted.

What a value means is decided in one large `match`, [`Settings::set`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/settings.rs#L441-L488), with one arm for each setting. The arms use this small function, or its sister `put_some` for settings that may be absent:

[`crates/vts-core/src/settings.rs`, lines 490 to 497](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/settings.rs#L490-L497)

```rust
/// False if there is no value.
fn put<T>(place: &mut T, value: Option<T>) -> bool {
    let found = value.is_some();
    if let Some(value) = value {
        *place = value;
    }
    found
}
```

The value comes as an `Option`: `None` if it makes no sense for this setting. Then nothing is changed, and the default stays. This is the promise "a wrong value costs one line", in one place.

### Rust note: settings that borrow the file

**Looks like** decoration: `Settings<'a>`, `Host<'a>`, `Option<&'a str>`.

**Really is** a decision not to copy. The host name in the settings is a view of a few letters in the middle of the text of the file. The lifetime `'a` says "no longer than that text". If somebody freed the text and used the settings afterwards, the program would not compile. In a garbage-collected language you do not see this question, and the text stays in memory because something refers to it. Here you see it, and decide.

**Without it** each string would be copied to the heap, or the parser would hand out pointers and hope.

**Also used in** `Problem<'a>`, which names section and key in the same way. The rule in its comment is part of the thought: only letters, digits, `-` and `_` can get into it, so a file cannot smuggle an escape sequence onto the screen through an error message. And the *value* is never repeated in a remark.

### What the file may say

The format is a small part of [TOML](https://toml.io/en/v1.0.0): sections, and one `key = value` in a line. Strings have no escapes. The list of settings is short enough for a table. [The example file](https://github.com/jankkhvej/vts1176/blob/v0.2.0/boot/terminal.example.toml) in the repository has all of them with explanations, and a test makes sure that it stays right.

| Section | Settings |
| --- | --- |
| `[host]` | `name`, `port` (22), `user` |
| `[terminal]` | `language`, `font`, `rotation`, `cursor`, `cursor_blink`, `screen_off` |
| `[keyboard]` | `layouts`, `switch`, `setup_f3` |
| `[colors]` | `foreground`, `background`, `color0` to `color15` |
| `[network]` | `address`, `router`, `dns`, `ipv6` |

A second source can overrule some of them: words such as `vts.rotate=90` in the file `cmdline.txt`, which the firmware hands to the kernel. They are for tests, and win over the file, also after a change in the menu ([`crates/vts-kernel/src/setup.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/setup.rs#L21-L41)).

## Texts in three languages

The terminal speaks English, Ukrainian and Polish. In many programs, texts are looked up by a name: `text("no_host")`. If the Polish file has no such entry, a user in Poland will be the first to notice. Here the texts are the fields of a struct:

[`crates/vts-core/src/strings.rs`, lines 59 to 65](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/strings.rs#L59-L65)

```rust
/// All texts in one language.
#[expect(missing_docs, reason = "the English text shows what each is for")]
pub struct Strings {
    pub waiting_for_network: &'static str,
    /// These two are a reason to open the setup menu.
    pub no_network: &'static str,
    pub no_host: &'static str,
```

The struct also holds what the terminal writes over the session, such as the keys of copy mode and the question before a paste. There is one constant of this type for each language, `EN`, `UK` and `PL`. The example shows the beginning of the Ukrainian one:

[`crates/vts-core/src/strings.rs`, lines 447 to 451](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/strings.rs#L447-L451)

```rust
const UK: Strings = Strings {
    waiting_for_network: "Очікування мережі...",
    no_network: "Немає мережі. Перевірте кабель або задайте тут фіксовану адресу.",
    no_host: "Хост не задано.",
    connecting: "З'єднання з",
```

### Rust note: a translation that cannot be forgotten

**Looks like** a very long list of variables.

**Really is** a check by the compiler. When a struct is written down, *all* fields have to be given. For this chapter, one line was removed from the Ukrainian texts in a copy:

```text
error[E0063]: missing field `waiting_for_network` in initializer of `Strings`
```

So the translation is complete, or there is no program. The names are checked, too. A typing error such as `strings.no_hots` is an error of compilation, and not an empty line on the screen.

**Without it** a test would have to compare the lists, and somebody would have to remember to write it.

**Also used in** `match` over enums, which must name all cases ([chapter 4](04-rust-to-read.md)).

There are four *locales* for three languages: `en_US` and `en_GB` share one table of texts. They differ in the value of `LANG` that the host is told, so that programs there use the right form of dates. The log on the serial line is meant for developers and is always English.

## Finding and changing a value

Back to the second decision, "the text is the truth". Suppose the port in our example is corrected in the menu. The menu needs to know *where* in the text the value is. `find` answers with one of three places:

[`crates/vts-core/src/settings.rs`, lines 363 to 379](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/settings.rs#L363-L379)

```rust
/// Where a setting is in the text of a file, to change it there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// It is there. `value` is what stands behind the `=`, without a comment behind
    /// that; `line` is the whole line with its end.
    Here {
        /// The whole line, as a range of bytes.
        line: Range<usize>,
        /// The value alone.
        value: Range<usize>,
    },
    /// It is not there, but its section is: a line for it can go in here, where a line
    /// begins or the text ends.
    Section(usize),
    /// Neither is there.
    Nowhere,
}
```

For the port of the example, it returns the bytes 36 to 41. That is the text `70000`. The menu replaces these bytes by `22`:

```toml
port = 22   # high
```

The comment is still there. So is every empty line, every setting that this version does not know, and every mistake that nobody asked to be corrected. For a setting that is not in the file, a new line goes at the end of its section. If there is no such section, that is added as well. [`crates/vts-setup/src/edit.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/edit.rs#L9-L41) has both.

`find` has to agree with `parse` about which line counts, for example if a setting is there twice. The comment says "as `parse` does", and tests cover the cases with a setting that is there several times.

## The menu: keys in, text out

The crate `vts-setup` has no screen, no card and no network. This diagram shows what goes in and what comes out.

```mermaid
flowchart LR
  keys["Bytes of a key"] --> menu["Menu"]
  outcome["Outcome<br/>of a job"] --> menu
  menu --> text["Text with<br/>escape<br/>sequences"]
  menu --> job["A job for<br/>the card"]
  menu --> settings["Settings<br/>to be used"]
  menu --> other["A new SSH key,<br/>a host key<br/>to forget,<br/>text to type<br/>into the session,<br/>a restart"]
```

The text goes to a second terminal screen, which lies over that of the session. So the menu is drawn by the parser and the renderer of the preceding chapters, like a program on the host. The session behind it goes on, and its picture is back when the menu closes.

The first row names the terminal and the page. If a session is open and its host has set a window title, the title follows, after the words "Title from the host:". It is the only text of a host in the menu, so it must neither control the screen nor pass for a text of the terminal. [`set_host_title`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/menu.rs#L210-L216) takes out all control characters and keeps at most 240 characters, and the row is cut at the edge of the screen. The title is the one the host had set when the menu was opened.

The keys come in as the bytes that a host would get. So the menu can run in *any* terminal. `cargo run -p vts-setup --example menu -- DIRECTORY` starts it on a Mac, with a directory in place of the card.

The outputs are not callbacks. The main loop asks once in a frame: is there text, is there a job, are there settings? Each is handed out once:

[`crates/vts-setup/src/menu.rs`, lines 240 to 244](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/menu.rs#L240-L244)

```rust
    /// The text of the settings, if the terminal is to work with other ones from now on.
    /// Said once.
    pub fn take_settings(&mut self) -> Option<&str> {
        core::mem::take(&mut self.applied).then_some(&self.draft.in_use)
    }
```

`mem::take` returns the old value and leaves `false`. The next question gets the answer "nothing new". This pattern is used all over the project. The menu never calls the kernel, and the kernel decides when the time is right.

### Two states, not one

The menu does two things at the same time. It talks to a person, and it waits for a card. So it has two state fields. The first is about the person:

[`crates/vts-setup/src/menu.rs`, lines 147 to 159](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/menu.rs#L147-L159)

```rust
enum Mode {
    Choose,
    Type(Field),
    /// There are changes: save them?
    Ask,
    /// Forget the key of this host? As it is named in the file.
    AskForget(String),
    /// Restart with this display mode?
    AskDisplay(display::Mode),
    /// An SSH key is made or shown, in place of the list.
    Key(NewKey),
    Closed,
}
```

The second is about the card:

[`crates/vts-setup/src/menu.rs`, lines 126 to 145](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/menu.rs#L126-L145)

```rust
/// What the menu does with the card.
enum Card {
    Idle,
    /// The file is read, to show it.
    Look,
    /// The user wants to save: the file is read once more.
    Fetch,
    /// This text is being saved.
    Save(String),
    /// The keys of known hosts are read, or saved without this one's.
    Forget(String),
    /// It has a job of the [`NewKey`].
    Key,
    /// The display mode is read, to show it or to change it to this one.
    Display(Option<display::Mode>),
    /// The file with the new display mode is being saved.
    SaveDisplay,
    /// It is saved. Nothing more until the terminal restarts.
    Restart,
}
```

Why not one enum? The person can move through the list while the file is still being read (`Choose` and `Look`). In a single enum, every combination would need a name.

Here is the way through both when somebody changes the port and saves. First `Mode`, which follows the person:

```mermaid
stateDiagram-v2
  [*] --> Choose
  Choose --> Type: Enter on the port
  Type --> Choose: Enter, value is possible
  Type --> Choose: Escape
  Choose --> Ask: Escape, with changes
  Ask --> Choose: Y, save
  Ask --> Choose: Escape
  Ask --> Closed: N
  Choose --> Closed: saved, or Escape without changes
```

And `Card`, which follows the SD card at the same time:

```mermaid
stateDiagram-v2
  [*] --> Look
  Look --> Fetch: save
  Look --> Idle: file read
  Idle --> Fetch: save
  Fetch --> Idle: nothing changed
  Fetch --> Save: read again, changes put in
  Save --> Idle: saved, or an error
```

While something is being saved, keys are ignored: "What is being saved must not change", says the comment in [`typed`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/menu.rs#L293-L298).

### The file is read twice

Look at the state `Fetch`. The menu read the file when it opened. Before saving it reads it *again*. In between, somebody may have taken out the card, edited the file on a computer, and put it back. The changes from the menu are therefore not a new file. They are a list of changes, and they are applied to whatever is there now:

[`crates/vts-setup/src/menu.rs`, lines 535 to 554](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/menu.rs#L535-L554)

```rust
        match card {
            Card::Fetch => {
                let text = self.draft.text();
                if text.len() > MAX_BYTES {
                    self.message = self.texts().file_too_large.into();
                } else if there && text == self.draft.file {
                    self.draft.changes.clear();
                    self.draft.kept.clear();
                    self.apply(text);
                    self.mode = Mode::Closed;
                } else {
                    self.message = self.strings().saving.into();
                    self.job = Some(Job::Save {
                        path: settings::FILE.into(),
                        bytes: text.clone().into_bytes().into(),
                        keep_old: true,
                    });
                    self.card = Card::Save(text);
                }
            }
```

There is a short way out: if the text is as it was, nothing is saved. Otherwise a job is made, with `keep_old`, so the last version stays as `terminal.toml.bak`.

And if saving fails, because there is no card? The person has set the right host and wants to work. So the changes come into use all the same, and are remembered as `kept`, and a message says that they are not saved. At the next save they are tried again.

### Who decides whether a value is possible

A dialog often has its own checks: the port is a number up to 65,535, the address has four parts. Then there are two sets of rules, and one day they differ. The menu asks the one that counts:

[`crates/vts-setup/src/menu.rs`, lines 807 to 816](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/menu.rs#L807-L816)

```rust
/// Whether the parser takes this value.
fn possible(item: Item, value: &str) -> bool {
    let Some((section, key)) = item.place() else {
        return false;
    };
    let file = format!("[{section}]\n{key} = {value}\n");
    let (_, problems) = parse(file.as_bytes());
    // A host alone lacks its user.
    problems.iter().all(|p| p.kind == Kind::Missing)
}
```

It writes a tiny settings file with a single line, gives it to the real parser, and looks for problems. `Missing` is allowed, as a tiny file with a host has no user.

That is all. If the parser learns something new, the menu knows it as well.

### Small things for people

- `Y` also works as `н`, and `N` as `т`. These are the letters on the same keys of a Ukrainian layout. Somebody who is asked "save?" should not have to switch the layout first.
- If the menu has opened by itself because there was no network, and the network appears, it closes again. But only if nobody has touched a key in it ([`close_untouched`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/setup.rs#L125-L130)).
- The setup key is Print Screen, or Ctrl+Shift+F3. The first has no code in xterm, so no program on a host can expect it.

## Making an SSH key without stopping

The menu can make an SSH key. The passphrase that protects it is run through *bcrypt*, a calculation that is slow on purpose, so that guessing is expensive. For us this is a problem: it needs about 4 seconds, and the loop has 16 milliseconds.

[The states of `NewKey`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/new_key.rs#L23-L44) show the solution. In the state `Working` there is a bcrypt that is not finished. In each frame it does [32 of its 8,320 steps](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L58-L60), and after 260 frames it is done. Meanwhile the session behind the menu goes on.

The other states read like a report: look whether there is a key, ask for the passphrase, ask again, calculate, save the secret file, save the public one, over. If there is a key already, it is shown and never replaced. Passphrases and keys are in types that wipe themselves ([chapter 21b](21b-secrets-and-randomness.md)). The states carry them, so when a state ends, its secret is gone, too.

## A saved setting takes effect

When the menu says "there are settings", the main loop parses the text and distributes it: colours to the terminal engine, minutes to the screen saver, layouts to the keyboard, the host to the session. Another host counts from the next connection on. Another font or rotation needs a new picture ([chapter 11](11-main-loop.md)). A restart is not necessary.

There is one exception. The *display mode* is set by the firmware, before our program exists. The menu can write it into the firmware's file `config.txt`. It changes the lines of four settings there, only where they count for all boards, and leaves the rest of the file alone. Then it asks for a restart. The restart waits until nothing is being saved any more.

## Why it is done this way

**Why not a library for TOML?** The brief gives the reason: the TOML crates that work without a system bring a much larger tree of dependencies. This parser has a few hundred lines, and does two things that a general one does not: it goes on after a mistake, and it tells where a value is. (The project's rule for libraries is in [chapter 26](26-build-and-release.md).)

**Why a text file, and not a binary one?** The card goes into any computer, and any editor can change it. That is the way out if the menu cannot be used, for example because the rotation is wrong.

**Why no safety net after a change?** There is no countdown after which the terminal goes back to the old settings. You confirm with one key, and the previous file is on the card as `.bak`.

**What is absent:** no settings that hide elsewhere. What is not in the text is a default.

## Common misreadings

**"The parser returns an error for a bad file."** It returns settings and remarks. A bad file is an ordinary input.

**"The menu writes the settings file."** It changes a text and asks for a job. The writing is done by `vts-fat`, in the order that survives a power cut.

**"Lifetimes make the program slower or more complicated at run time."** They exist only in the compiler. In the finished program there is an address and a length.

## In larger systems

Large programs often have layers of settings: for the system, for the user, for this start. Here there are the file and the command line.

## The rest of the area

| Module | What it does |
| --- | --- |
| [`vts-setup/src/item.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/item.rs) | The lines of the menu. It says for each whether it is typed or chosen, which setting belongs to it, and what comes next when you press the arrow key. |
| [`vts-setup/src/field.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/field.rs) | One line of text that is being typed, with cursor and at most 300 characters. |
| [`vts-setup/src/display.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-setup/src/display.rs) | Finds and changes the display mode in `config.txt`. |
| [`vts-kernel/src/setup.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/setup.rs) | Connects the menu with the main loop: its screen, its jobs, and the words of the command line. |

## Summary

- Reading settings always succeeds. Each mistake costs one setting and gives one remark.
- Texts are fields of a struct, so a missing translation does not compile.
- The menu changes the text of the file and leaves comments alone.
- It asks the real parser what is possible, and reads the file again before it saves.
- Slow work is a state with a part done in each frame.

## Try it

- The setup menu on the Mac with a directory as the card, and the comments that survive: [lab 13](labs/13-menu-and-settings.md), steps 1 to 4.
- A settings file full of mistakes, in QEMU: [lab 13](labs/13-menu-and-settings.md), steps 5 to 7.
- Take one Polish text away and read the compiler's message: [lab 13](labs/13-menu-and-settings.md), step 8.

1. The file has `[terminl]` in place of `[terminal]`, with six settings below it. How many remarks appear?
2. Why does `take_settings` return the text and not the finished settings?
3. You change the port in the menu. Meanwhile a colleague changes the colour in the same file on a computer. You save. What does the file have?
4. What would go wrong if `Card::Save` did not carry its text?

<details>
<summary>Answers</summary>

1. One, for the section. The lines below it are skipped. If `[host]` is complete, there is nothing else.
2. The settings borrow from the text. Somebody has to own it for as long as they are used. Besides, the caller puts the words of the command line on top.
3. Both changes. The file is read again, and only the port is replaced in it.
4. When the card reports "saved", the menu would have to know what was saved. It could build the text again, but it is safer to keep exactly the one that was handed out.

</details>

Next: how all this is tested without a board, a card or a keyboard. [Chapter 25](25-testing.md).
