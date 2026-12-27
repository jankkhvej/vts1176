//! The menu as the user sees it.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;

use vts_core::settings::{self, Kind, MAX_BYTES, parse};
use vts_core::strings::{Setup, Strings};
use vts_crypto::SigningKey;
use vts_crypto::random::Random;
use vts_files::{Done, Error, Job, Outcome};
use vts_session::known_hosts;

use crate::display;
use crate::edit;
use crate::field::Field;
use crate::item::{Item, Page, Row};
use crate::new_key::NewKey;

/// A key press, from the bytes that a host would get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Key<'a> {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Escape,
    Backspace,
    Delete,
    /// Ctrl+U.
    Clear,
    Text(&'a str),
}

impl<'a> Key<'a> {
    fn from_bytes(bytes: &'a [u8]) -> Option<Self> {
        Some(match bytes {
            b"\x1b[A" | b"\x1b[Z" => Key::Up,
            b"\x1b[B" | b"\t" => Key::Down,
            b"\x1b[C" => Key::Right,
            b"\x1b[D" => Key::Left,
            b"\x1b[H" => Key::Home,
            b"\x1b[F" => Key::End,
            b"\x1b[5~" => Key::PageUp,
            b"\x1b[6~" => Key::PageDown,
            b"\x1b[3~" => Key::Delete,
            b"\r" => Key::Enter,
            // Ctrl+C as well.
            b"\x1b" | b"\x03" => Key::Escape,
            b"\x7f" | b"\x08" => Key::Backspace,
            b"\x15" => Key::Clear,
            [0..0x20, ..] => return None,
            _ => Key::Text(core::str::from_utf8(bytes).ok()?),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    item: Item,
    /// As it is written in the file. `None`: no line for it.
    value: Option<String>,
}

/// The settings in use, and changes that are not on the card. The caller keeps it while the
/// menu is closed.
#[derive(Clone, Debug, Default)]
pub struct Draft {
    /// The file's text, as last read from the card.
    file: String,
    /// The text that the terminal works with.
    in_use: String,
    changes: Vec<Change>,
    /// Those that are in use but could not be saved.
    kept: Vec<Change>,
}

impl Draft {
    /// From the file as it was read at the start; empty without one.
    pub fn new(file: &str) -> Self {
        Draft {
            file: file.into(),
            in_use: file.into(),
            ..Draft::default()
        }
    }

    /// The text of the settings in use, for [`parse`].
    pub fn in_use(&self) -> &str {
        &self.in_use
    }

    /// The file with the changes in it.
    fn text(&self) -> String {
        let mut text = self.file.clone();
        for Change { item, value } in &self.changes {
            let Some((section, key)) = item.place() else {
                continue;
            };
            match value {
                Some(value) => edit::set(&mut text, section, key, value),
                None => edit::unset(&mut text, section, key),
            }
        }
        text
    }

    fn change(&mut self, item: Item, value: Option<String>) {
        match self.changes.iter_mut().find(|c| c.item == item) {
            Some(change) => change.value = value,
            None => self.changes.push(Change { item, value }),
        }
    }
}

/// Characters of the host's title that are kept; more do not fit in a row.
const MAX_TITLE: usize = 240;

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

/// The menu: takes keys, draws itself, and says what the terminal has to do.
pub struct Menu {
    draft: Draft,
    size: (u16, u16),
    page: Page,
    at: Item,
    /// What `config.txt` asks for, if it is one of ours.
    display: Option<display::Mode>,
    mode: Mode,
    card: Card,
    job: Option<Job>,
    /// Something went wrong, or this is why the menu is open.
    message: String,
    /// The settings in use are other ones since the last look.
    applied: bool,
    /// The host's key is to be forgotten.
    forgotten: bool,
    new_key: Option<Arc<SigningKey>>,
    /// The window title that the host has set, or nothing.
    host_title: String,
    /// There is a session that text can be typed into.
    session: bool,
    typing: Option<String>,
    dirty: bool,
}

impl Menu {
    /// `size` is that of the screen, in columns and rows.
    pub fn open(draft: Draft, size: (u16, u16), message: &str) -> Self {
        Menu {
            draft,
            size,
            page: Page::Main,
            at: Item::Save,
            display: None,
            mode: Mode::Choose,
            card: Card::Look,
            job: Some(read(settings::FILE)),
            message: message.into(),
            applied: false,
            forgotten: false,
            new_key: None,
            host_title: String::new(),
            session: false,
            typing: None,
            dirty: true,
        }
    }

    /// The window title that the host has set, for the first row. It is the only text of a host in
    /// the menu, so it must neither control the terminal nor look like a text of ours.
    pub fn set_host_title(&mut self, title: &str) {
        let shown = title.chars().filter(|c| !c.is_control());
        self.host_title = shown.take(MAX_TITLE).collect();
        self.dirty = true;
    }

    /// The user has left the menu.
    pub fn is_closed(&self) -> bool {
        matches!(self.mode, Mode::Closed)
    }

    /// The new display mode is on the card: restart the terminal, once nothing else is being
    /// saved.
    pub fn wants_restart(&self) -> bool {
        matches!(self.card, Card::Restart)
    }

    /// For the next time.
    pub fn into_draft(self) -> Draft {
        self.draft
    }

    /// The screen has another size now, in columns and rows.
    pub fn resize(&mut self, size: (u16, u16)) {
        self.size = size;
        self.dirty = true;
    }

    /// The text of the settings, if the terminal is to work with other ones from now on.
    /// Said once.
    pub fn take_settings(&mut self) -> Option<&str> {
        core::mem::take(&mut self.applied).then_some(&self.draft.in_use)
    }

    /// True once if the host's key is to be forgotten. The file is the menu's part; this is
    /// for what the terminal has in its memory.
    pub fn take_forgotten(&mut self) -> bool {
        core::mem::take(&mut self.forgotten)
    }

    /// A key that was made and is on the card now, once.
    pub fn take_key(&mut self) -> Option<Arc<SigningKey>> {
        self.new_key.take()
    }

    /// Whether there is a session that text can be typed into. It may end while the menu is
    /// open.
    pub fn set_session(&mut self, session: bool) {
        self.dirty |= session != self.session;
        self.session = session;
    }

    /// Text to be typed into the session, once. The menu is closed then.
    pub fn take_typing(&mut self) -> Option<String> {
        self.typing.take()
    }

    /// Do a part of the work on a new key, if there is one. Call it once per frame: a part
    /// can take most of a frame ([`vts_session::BCRYPT_STEPS`]).
    pub fn work(&mut self, random: &mut Random) {
        if let Mode::Key(key) = &mut self.mode {
            self.dirty |= key.work(random);
        }
    }

    /// Something to do for the SD card. One at a time: the next one comes only after
    /// [`job_done`](Self::job_done).
    pub fn take_job(&mut self) -> Option<Job> {
        if let (Card::Idle, Mode::Key(key)) = (&self.card, &mut self.mode) {
            let job = key.take_job()?;
            self.card = Card::Key;
            return Some(job);
        }
        self.job.take()
    }

    /// Text for a screen of its own, if there is something new. It draws all of it.
    pub fn take_text(&mut self) -> Option<String> {
        core::mem::take(&mut self.dirty).then(|| self.draw())
    }

    /// A key press, as the bytes that a host would get.
    pub fn typed(&mut self, bytes: &[u8]) {
        // What is being saved must not change.
        if self.is_closed() || !matches!(self.card, Card::Idle | Card::Look) {
            return;
        }
        // Its secrets take no way round.
        if let Mode::Key(new) = &mut self.mode {
            self.message.clear();
            self.dirty = true;
            if let Some(text) = new.to_type(bytes).filter(|_| self.session) {
                // The menu closes, and the changes would be lost.
                if self.has_changes() {
                    self.message = self.strings().save_first.into();
                } else {
                    self.typing = Some(text);
                    self.close();
                }
            } else if new.typed(bytes) {
                self.mode = Mode::Choose;
            }
            return;
        }
        let Some(key) = Key::from_bytes(bytes) else {
            return;
        };
        self.message.clear();
        self.dirty = true;
        match &mut self.mode {
            Mode::Choose => self.choose(key),
            Mode::Type(field) => match key {
                Key::Enter => {
                    let text = field.text();
                    self.take_over(&text);
                }
                Key::Escape => self.mode = Mode::Choose,
                key => field.key(key),
            },
            Mode::Ask => match key {
                // The keys at their places on the Ukrainian layout, too.
                Key::Text("y" | "Y" | "н" | "Н") => self.save(),
                Key::Text("n" | "N" | "т" | "Т") => self.close(),
                Key::Escape => self.mode = Mode::Choose,
                _ => {}
            },
            Mode::AskForget(host) => match key {
                // The first look may still be under way.
                Key::Text("y" | "Y" | "н" | "Н") if matches!(self.card, Card::Idle) => {
                    let host = core::mem::take(host);
                    self.mode = Mode::Choose;
                    self.forgotten = true;
                    self.job = Some(read(known_hosts::FILE));
                    self.card = Card::Forget(host);
                }
                Key::Text("n" | "N" | "т" | "Т") | Key::Escape => self.mode = Mode::Choose,
                _ => {}
            },
            Mode::AskDisplay(mode) => match key {
                Key::Text("y" | "Y" | "н" | "Н") => {
                    self.card = Card::Display(Some(*mode));
                    self.job = Some(read(display::FILE));
                    self.message = self.strings().saving.into();
                    self.mode = Mode::Choose;
                }
                Key::Text("n" | "N" | "т" | "Т") | Key::Escape => self.mode = Mode::Choose,
                _ => {}
            },
            Mode::Key(_) | Mode::Closed => {}
        }
    }

    fn choose(&mut self, key: Key<'_>) {
        match key {
            Key::Up => self.move_by(-1),
            Key::Down => self.move_by(1),
            Key::PageUp => self.move_by(-8),
            Key::PageDown => self.move_by(8),
            Key::Home => self.move_by(-1000),
            Key::End => self.move_by(1000),
            Key::Left => self.next(true),
            Key::Right | Key::Text(" ") => self.next(false),
            Key::Escape if self.page != Page::Main => self.back(),
            Key::Escape => self.leave(),
            Key::Enter => match self.at {
                Item::Save => self.save(),
                Item::Back => self.back(),
                Item::OwnKey => self.mode = Mode::Key(NewKey::new(self.texts())),
                Item::ForgetHost => {
                    let text = self.draft.text();
                    let host = parse(text.as_bytes()).0.host;
                    if let Some(name) = host.name {
                        self.mode = Mode::AskForget(known_hosts::name(name, host.port));
                    }
                }
                Item::Colors => {
                    self.page = Page::Colors;
                    self.at = Item::Back;
                }
                // The first look may still be under way.
                Item::Display if !matches!(self.card, Card::Idle) => {}
                // A restart would lose them.
                Item::Display if self.draft.text() != self.draft.file => {
                    self.message = self.strings().save_first.into();
                }
                Item::Display => {
                    self.card = Card::Display(None);
                    self.job = Some(read(display::FILE));
                }
                Item::Mode(mode) if self.display == Some(mode) => self.back(),
                Item::Mode(mode) => self.mode = Mode::AskDisplay(mode),
                at if at.is_typed() => {
                    let text = at.typed(&parse(self.draft.text().as_bytes()).0);
                    self.mode = Mode::Type(Field::new(&text));
                }
                _ => self.next(false),
            },
            _ => {}
        }
    }

    fn move_by(&mut self, by: isize) {
        let rows = self.page.rows(self.strings());
        let items: Vec<Item> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Item(item) => Some(*item),
                _ => None,
            })
            .collect();
        let at = items.iter().position(|i| *i == self.at).unwrap_or(0);
        self.at = items[at.saturating_add_signed(by).min(items.len() - 1)];
    }

    fn back(&mut self) {
        self.at = match self.page {
            Page::Display => Item::Display,
            _ => Item::Colors,
        };
        self.page = Page::Main;
    }

    /// The next value of the chosen line.
    fn next(&mut self, back: bool) {
        let text = self.draft.text();
        if let Some(value) = self.at.next(&parse(text.as_bytes()).0, back) {
            self.draft.change(self.at, Some(value));
        }
    }

    /// The user has typed a value. An empty one means the default.
    fn take_over(&mut self, typed: &str) {
        let typed = typed.trim();
        let text = self.draft.text();
        if typed != self.at.typed(&parse(text.as_bytes()).0) {
            let value = match typed {
                "" => None,
                _ => match self.at.to_value(typed).filter(|v| possible(self.at, v)) {
                    Some(value) => Some(value),
                    None => {
                        self.message = self.strings().wrong_value.into();
                        return;
                    }
                },
            };
            self.draft.change(self.at, value);
        }
        self.mode = Mode::Choose;
    }

    fn leave(&mut self) {
        if self.has_changes() {
            self.mode = Mode::Ask;
        } else {
            self.close();
        }
    }

    /// Changes that are neither saved nor in use.
    fn has_changes(&self) -> bool {
        let Draft { changes, kept, .. } = &self.draft;
        changes != kept && !(kept.is_empty() && self.draft.text() == self.draft.file)
    }

    /// Without the changes that are new.
    fn close(&mut self) {
        self.draft.changes = self.draft.kept.clone();
        self.mode = Mode::Closed;
    }

    fn save(&mut self) {
        self.mode = Mode::Choose;
        self.message = self.strings().saving.into();
        // The first look may still be under way; it is as good.
        if matches!(self.card, Card::Idle) {
            self.job = Some(read(settings::FILE));
        }
        self.card = Card::Fetch;
    }

    /// What has come of the job.
    pub fn job_done(&mut self, outcome: Outcome) {
        self.dirty = true;
        let card = core::mem::replace(&mut self.card, Card::Idle);
        // Every card is named here, so that a new one cannot fall into another's arm.
        match (card, outcome) {
            (Card::Idle | Card::Restart, _) => {}
            (Card::Forget(host), outcome) => self.forget(host, outcome),
            (Card::Key, outcome) => {
                if let Mode::Key(key) = &mut self.mode {
                    self.new_key = key.job_done(outcome);
                }
            }
            (card @ (Card::Display(_) | Card::SaveDisplay), outcome) => {
                self.display(card, outcome);
            }
            (card @ (Card::Look | Card::Fetch), outcome) => self.settings_read(&card, outcome),
            (Card::Save(text), Ok(_)) => {
                self.draft.changes.clear();
                self.draft.kept.clear();
                self.saved(text);
            }
            (Card::Save(_), Err(e)) => self.not_saved(e),
        }
    }

    /// The settings file has been read, to show it or to save over it.
    fn settings_read(&mut self, card: &Card, outcome: Outcome) {
        // Whether the card has the file as it is in the draft now.
        let mut there = true;
        match outcome {
            Ok(Done::Read(bytes)) => match core::str::from_utf8(&bytes) {
                Ok(text) if text.len() <= MAX_BYTES => self.draft.file = text.into(),
                _ => {
                    // As without a file. This one stays as a backup.
                    there = self.draft.file.is_empty();
                    let why = self.texts().settings_unreadable;
                    self.message = format!("{}: {why}", settings::FILE);
                }
            },
            // The text in hand is still right: it can be from a card without the file.
            Err(Error::NO_FILE) => there = self.draft.file.is_empty(),
            Err(e) if matches!(card, Card::Look) => {
                if self.message.is_empty() {
                    self.message = format!("{}: {}", settings::FILE, e.text(self.texts()));
                }
            }
            Err(e) => return self.not_saved(e),
            Ok(Done::Saved) => {}
        }
        if !matches!(card, Card::Fetch) {
            return;
        }
        let text = self.draft.text();
        if text.len() > MAX_BYTES {
            self.message = self.texts().file_too_large.into();
        } else if there && text == self.draft.file {
            self.draft.changes.clear();
            self.draft.kept.clear();
            self.saved(text);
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

    /// The card has this text now: it is used, and the menu closes.
    fn saved(&mut self, text: String) {
        self.draft.file.clone_from(&text);
        self.apply(text);
        self.mode = Mode::Closed;
    }

    /// What the card says while the key of `host` is taken out of its file.
    fn forget(&mut self, host: String, outcome: Outcome) {
        self.message = match outcome {
            Ok(Done::Read(bytes)) => {
                let mut file = bytes.to_vec();
                if known_hosts::forget(&mut file, &host) {
                    self.job = Some(Job::Save {
                        path: known_hosts::FILE.into(),
                        bytes: file.into(),
                        keep_old: true,
                    });
                    self.card = Card::Forget(host);
                    return;
                }
                self.strings().host_forgotten.into()
            }
            Ok(Done::Saved) | Err(Error::NO_FILE) => self.strings().host_forgotten.into(),
            Err(e) => format!("{}: {}", known_hosts::FILE, e.text(self.texts())),
        };
    }

    /// What the card says about the display mode.
    fn display(&mut self, card: Card, outcome: Outcome) {
        match (card, outcome) {
            (Card::Display(None), Ok(Done::Read(file))) => {
                self.display = display::Mode::of(&file);
                self.page = Page::Display;
                self.at = Item::Back;
            }
            (Card::Display(Some(mode)), Ok(Done::Read(file))) => {
                self.job = Some(Job::Save {
                    path: display::FILE.into(),
                    bytes: mode.put(&file).into(),
                    keep_old: true,
                });
                self.card = Card::SaveDisplay;
            }
            (_, Ok(_)) => {
                self.message = self.strings().restarting.into();
                self.card = Card::Restart;
            }
            (_, Err(e)) => {
                self.message = format!("{}: {}", display::FILE, e.text(self.texts()));
            }
        }
    }

    /// The changes count all the same.
    fn not_saved(&mut self, why: Error) {
        self.draft.kept = self.draft.changes.clone();
        let text = self.draft.text();
        self.apply(text);
        let texts = self.texts();
        self.message = format!("{} {}", texts.setup.not_saved, why.text(texts));
    }

    fn apply(&mut self, text: String) {
        if text != self.draft.in_use {
            self.draft.in_use = text;
            self.applied = true;
        }
    }

    /// In the language that is chosen in the menu.
    fn texts(&self) -> &'static Strings {
        parse(self.draft.text().as_bytes()).0.locale.strings()
    }

    fn strings(&self) -> &'static Setup {
        &self.texts().setup
    }

    fn draw(&self) -> String {
        let (cols, rows) = (usize::from(self.size.0), usize::from(self.size.1));
        let text = self.draft.text();
        let values = parse(text.as_bytes()).0;
        let s = &values.locale.strings().setup;
        let mut page = Lines::new();

        let title = match (&self.mode, self.page) {
            (Mode::Key(_), _) => s.own_key,
            (_, Page::Main) => s.title,
            (_, Page::Colors) => s.colors,
            (_, Page::Display) => s.display,
        };
        page.at(0);
        let mut first = format!(" {}  {title}", vts_core::NAME);
        if !self.host_title.is_empty() {
            let _ = write!(first, "   {} {}", s.host_title, self.host_title);
        }
        let _ = write!(page.out, "\x1b[7m{:cols$}", cut(&first, cols));

        let mut cursor = None;
        let list = match &self.mode {
            Mode::Key(key) => {
                cursor = draw_key(&mut page, key, cols);
                Vec::new()
            }
            _ => self.page.rows(s),
        };
        let labels = list.iter().filter_map(|r| match r {
            Row::Item(item) => Some(item.label(s).chars().count()),
            _ => None,
        });
        let column = (labels.max().unwrap_or(0) + 6).min(cols / 2);
        // Two rows for the hint, two for the message, one for the keys.
        let height = rows.saturating_sub(8).max(1);
        let chosen = |r: &Row| matches!(r, Row::Item(item) if *item == self.at);
        let chosen = list.iter().position(chosen).unwrap_or(0);
        let top = chosen
            .saturating_sub(height / 2)
            .min(list.len().saturating_sub(height));
        // There is more, above or below.

        for (more, row, mark) in [
            (top > 0, 2, '↑'),
            (top + height < list.len(), 1 + height, '↓'),
        ] {
            if more {
                page.at(row);
                let _ = write!(page.out, "\x1b[{}G{mark}", cols.saturating_sub(1));
            }
        }
        for (i, row) in list.iter().skip(top).take(height).enumerate() {
            page.at(2 + i);
            let item = match row {
                Row::Gap => continue,
                Row::Heading(text) => {
                    let _ = write!(page.out, "  \x1b[1m{text}");
                    continue;
                }
                Row::Item(item) => *item,
            };
            let here = item == self.at;
            let mark = if here { "\x1b[7m" } else { "" };
            let label = cut(&item.label(s), column.saturating_sub(5));
            let _ = write!(
                page.out,
                "  {mark}  {label:0$}\x1b[0m ",
                column.saturating_sub(5)
            );
            let room = cols.saturating_sub(column + 2);
            if let (true, Mode::Type(field)) = (here, &self.mode) {
                let (part, at) = field.view(room);
                let _ = write!(page.out, "\x1b[4m{part:room$}");
                cursor = Some((3 + i, column + at + 1));
                continue;
            }
            if let Some(c) = item.color(&values) {
                let _ = write!(page.out, "\x1b[48;2;{};{};{}m    \x1b[0m ", c.r, c.g, c.b);
            }
            let shown = match item {
                Item::Mode(mode) if self.display == Some(mode) => s.in_use.into(),
                _ => item.shown(&values, s),
            };
            page.out.push_str(&cut(&shown, room));
        }

        let footer = rows.saturating_sub(5);
        let hint = match &self.mode {
            Mode::Key(key) if self.session && !key.line().is_empty() => s.type_key,
            Mode::Key(_) => "",
            _ => self.at.hint(s),
        };
        for (i, line) in wrap(hint, cols.saturating_sub(4)).take(2).enumerate() {
            page.at(footer + i);
            let _ = write!(page.out, "  {line}");
        }
        let question;
        let message = match &self.mode {
            Mode::Ask => s.ask_save,
            Mode::AskDisplay(_) => s.ask_display,
            Mode::AskForget(host) => {
                question = format!("{host}: {}", s.ask_forget_host);
                &question
            }
            _ => &self.message,
        };
        for (i, line) in wrap(message, cols.saturating_sub(4)).take(2).enumerate() {
            page.at(footer + 2 + i);
            let _ = write!(page.out, "  \x1b[1;33m{line}");
        }
        page.at(rows.saturating_sub(1));
        let keys = match self.mode {
            Mode::Type(_) => s.keys_edit,
            Mode::Key(_) => s.keys_key,
            Mode::Ask | Mode::AskForget(_) | Mode::AskDisplay(_) => "",
            _ => s.keys_list,
        };
        let _ = write!(page.out, "\x1b[7m{:cols$}", cut(&format!("  {keys}"), cols));
        if let Some((row, col)) = cursor {
            let _ = write!(page.out, "\x1b[0m\x1b[{row};{col}H\x1b[?25h");
        }
        page.out
    }
}

/// What there is to say about the key. Returns row and column of the cursor, from 1 on, if
/// something is typed.
fn draw_key(page: &mut Lines, key: &NewKey, cols: usize) -> Option<(usize, usize)> {
    let width = cols.saturating_sub(4).max(1);
    let mut row = 2;
    let mut end = 0;
    for line in key.text().lines().flat_map(|l| wrap(l, width)) {
        page.at(row);
        let _ = write!(page.out, "  {line}");
        row += 1;
        end = line.chars().count();
    }
    // It has no spaces to part it at. All of it is ASCII.
    for part in key.line().as_bytes().chunks(width) {
        page.at(row + 1);
        let part = core::str::from_utf8(part).unwrap_or_default();
        let _ = write!(page.out, "  \x1b[1m{part}");
        row += 1;
    }
    key.asks().then_some((row, end + 4))
}

/// The whole screen, row by row.
struct Lines {
    out: String,
}

impl Lines {
    fn new() -> Self {
        // No cursor, and what is too long does not go on in the next row. Erased from the
        // top on, not with `2J`, which would keep the old rows for scrolling back.
        Lines {
            out: "\x1b[?25l\x1b[?7l\x1b[0m\x1b[H\x1b[J".into(),
        }
    }

    /// The next text goes to this row, from 0 on.
    fn at(&mut self, row: usize) {
        let _ = write!(self.out, "\x1b[0m\x1b[{};1H", row + 1);
    }
}

fn read(path: &str) -> Job {
    Job::Read { path: path.into() }
}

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

fn cut(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.into();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The words of the text in lines of up to `width` characters.
fn wrap(text: &str, width: usize) -> impl Iterator<Item = String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.into()),
        }
    }
    lines.into_iter()
}
