//! The settings in `terminal.toml`, a flat subset of TOML 1.0: `[sections]`
//! and `key = value` lines, where a value is a string without escapes, a
//! decimal number, `true` or `false`, or a list of strings on one line.
//!
//! The file is on a card that anyone can write, or get wrong. Nothing in it is fatal:
//! a line that makes no sense is reported ([`Problem`]) and its setting keeps
//! the default. The settings borrow from the file's text, so there is no
//! heap in here. An example with every key is `boot/terminal.example.toml`.
// The data come from outside: no index or number without a check, or a reason.
#![cfg_attr(
    not(test),
    warn(clippy::cast_possible_truncation, clippy::indexing_slicing)
)]

use core::fmt::{self, Write};
use core::net::{IpAddr, Ipv4Addr};
use core::ops::Range;

use crate::keyboard::{Layout, MAX_LAYOUTS, SwitchKey};
use crate::render::Rotation;
use crate::screen::Theme;
use crate::strings::{Locale, Strings};
use crate::{CursorShape, CursorStyle, Rgb};

/// The file's name, in the root directory of the card.
pub const FILE: &str = "terminal.toml";
/// Larger files are not read.
pub const MAX_BYTES: usize = 16 * 1024;
/// Problems that are kept; more are only counted.
pub const MAX_PROBLEMS: usize = 8;
/// DNS servers that can be given.
pub const MAX_DNS: usize = 3;

/// The port of SSH, if the file names none.
pub const SSH_PORT: u16 = 22;
/// Minutes until the screen goes off; the longest time is a day.
pub const SCREEN_OFF: u16 = 10;
const MAX_SCREEN_OFF: u32 = 24 * 60;
/// Without a setting: an ordinary monitor.
pub const ROTATION: Rotation = Rotation::R0;

/// The longest name in DNS, and more than any user name.
const MAX_NAME: usize = 253;
/// More than any list needs.
const MAX_LIST: usize = 8;
/// More than there are settings.
const MAX_KEYS: usize = 40;

/// All that `terminal.toml` says, with the defaults for what it does not say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings<'a> {
    /// Where to connect to.
    pub host: Host<'a>,
    /// The language and the locale for the host.
    pub locale: Locale,
    /// How large the text is.
    pub font: FontSize,
    /// How the display is mounted.
    pub rotation: Rotation,
    /// Until the host asks for another one.
    pub cursor: CursorStyle,
    /// Whether the host may change the cursor's shape and blinking.
    pub cursor_from_host: bool,
    /// The screen goes off after so many minutes without a key or output; 0: never.
    pub screen_off: u16,
    /// The keyboard layouts.
    pub layouts: Layouts,
    /// The key that switches between them.
    pub switch: SwitchKey,
    /// Ctrl+Shift+F3 opens the setup menu, as Print Screen always does.
    pub setup_f3: bool,
    /// The colours.
    pub theme: Theme,
    /// How to get onto the network.
    pub network: Network,
}

/// Where to connect to, and as whom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Host<'a> {
    /// A name or an address. Without it, or without a user, there is no host to
    /// connect to.
    pub name: Option<&'a str>,
    /// The SSH port.
    pub port: u16,
    /// The name to log in with.
    pub user: Option<&'a str>,
}

/// Which of the built-in fonts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontSize {
    /// By the size of the screen.
    #[default]
    Auto,
    /// 8x16 pixels.
    Small,
    /// 16x32 pixels.
    Large,
}

/// Keyboard layouts to switch between, at least one; the first is active at
/// the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layouts {
    list: [Layout; MAX_LAYOUTS],
    len: usize,
}

impl Default for Layouts {
    /// All of them.
    fn default() -> Self {
        Layouts {
            list: Layout::ALL,
            len: Layout::ALL.len(),
        }
    }
}

impl Layouts {
    /// `None` if there are none or too many, or a code is unknown or there twice.
    pub fn from_codes<'c>(codes: impl IntoIterator<Item = &'c str>) -> Option<Self> {
        let mut layouts = Layouts {
            list: Layout::ALL,
            len: 0,
        };
        for code in codes {
            let layout = Layout::from_code(code)?;
            if layouts.as_slice().contains(&layout) {
                return None;
            }
            // There are no more different ones than fit.
            *layouts.list.get_mut(layouts.len)? = layout;
            layouts.len += 1;
        }
        (layouts.len > 0).then_some(layouts)
    }

    /// The layouts, in their order.
    pub fn as_slice(&self) -> &[Layout] {
        // `len` is never larger.
        self.list.get(..self.len).unwrap_or(&self.list)
    }
}

/// How to get onto the network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Network {
    /// Our own IPv4 address and the length of its prefix. `None`: DHCP.
    pub address: Option<(Ipv4Addr, u8)>,
    /// Used only with a fixed address.
    pub router: Option<Ipv4Addr>,
    /// Asked before those that the network offers.
    pub dns: [Option<IpAddr>; MAX_DNS],
    /// Use IPv6 as well.
    pub ipv6: bool,
}

impl Default for Settings<'_> {
    fn default() -> Self {
        Settings {
            host: Host {
                name: None,
                port: SSH_PORT,
                user: None,
            },
            locale: Locale::default(),
            font: FontSize::default(),
            rotation: ROTATION,
            cursor: CursorStyle::default(),
            cursor_from_host: true,
            screen_off: SCREEN_OFF,
            layouts: Layouts::default(),
            switch: SwitchKey::default(),
            setup_f3: true,
            theme: Theme::DEFAULT,
            network: Network {
                address: None,
                router: None,
                dns: [None; MAX_DNS],
                ipv6: true,
            },
        }
    }
}

/// Something in the file that is not used, or is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Problem<'a> {
    /// From 1; 0 if it is not about a line.
    pub line: u32,
    /// What is wrong.
    pub kind: Kind,
    /// Empty where they are not known. Only letters, digits, `-` and `_`.
    pub section: &'a str,
    /// The setting, as `section` for its name.
    pub key: &'a str,
}

/// What is wrong with a line or with the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The whole file: an error of the card, too large, or not UTF-8.
    Unreadable,
    /// Not a line that TOML or this program knows.
    NotUnderstood,
    /// There is no such section.
    UnknownSection,
    /// There is no such setting in this section.
    UnknownKey,
    /// The setting cannot have this value; it keeps its default.
    WrongValue,
    /// Set before; the first one counts.
    Twice,
    /// A host without a user, or the other way round.
    Missing,
}

impl Problem<'_> {
    /// For a file that could not be read at all.
    pub const UNREADABLE: Problem<'static> = Problem {
        line: 0,
        kind: Kind::Unreadable,
        section: "",
        key: "",
    };

    /// One line for the user, without a line end.
    pub fn describe(&self, strings: &Strings, out: &mut impl Write) -> fmt::Result {
        write!(out, "{FILE}")?;
        if self.line > 0 {
            write!(out, ", {} {}", strings.settings_line, self.line)?;
        }
        let what = match self.kind {
            Kind::Unreadable => strings.settings_unreadable,
            Kind::NotUnderstood => strings.settings_not_understood,
            Kind::UnknownSection => strings.settings_unknown_section,
            Kind::UnknownKey => strings.settings_unknown_key,
            Kind::WrongValue => strings.settings_wrong_value,
            Kind::Twice => strings.settings_twice,
            Kind::Missing => strings.settings_missing,
        };
        write!(out, ": {what}")?;
        match (self.section, self.key) {
            ("", "") => Ok(()),
            (section, "") => write!(out, " [{section}]"),
            ("", key) => write!(out, " {key}"),
            (section, key) => write!(out, " {section}.{key}"),
        }
    }
}

/// The first few problems, in the order of the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Problems<'a> {
    list: [Option<Problem<'a>>; MAX_PROBLEMS],
    /// All of them.
    pub count: usize,
}

impl<'a> Problems<'a> {
    /// Add one. If the list is full it is only counted.
    pub fn add(&mut self, problem: Problem<'a>) {
        if let Some(free) = self.list.get_mut(self.count) {
            *free = Some(problem);
        }
        self.count += 1;
    }

    /// Those in the list.
    pub fn iter(&self) -> impl Iterator<Item = &Problem<'a>> {
        self.list.iter().flatten()
    }

    /// How many are not in the list.
    pub fn more(&self) -> usize {
        self.count.saturating_sub(MAX_PROBLEMS)
    }
}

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
    // Some editors put a byte order mark in front.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);

    // `None` after a section that is reported: its keys are skipped.
    let mut section = Some("");
    let mut seen = [("", ""); MAX_KEYS];
    let mut seen_len = 0;
    for (number, line) in (1..).zip(text.split('\n')) {
        let line = trim(line.strip_suffix('\r').unwrap_or(line));
        let mut report = |kind, section, key| {
            problems.add(Problem {
                line: number,
                kind,
                section,
                key,
            });
        };
        if is_end(line) {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            section = section_name(rest);
            match section {
                None => report(Kind::NotUnderstood, "", ""),
                Some(name) if !SECTIONS.contains(&name) => {
                    report(Kind::UnknownSection, name, "");
                    section = None;
                }
                Some(_) => {}
            }
            continue;
        }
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

    // Not if the line is there and was reported already.
    let absent = |key| !seen.iter().take(seen_len).any(|s| *s == ("host", key));
    let host = &settings.host;
    let missing = match (host.name, host.user) {
        (Some(_), None) => "user",
        (None, Some(_)) => "name",
        _ => "",
    };
    if !missing.is_empty() && absent(missing) {
        problems.add(Problem {
            line: 0,
            kind: Kind::Missing,
            section: "host",
            key: missing,
        });
    }
    (settings, problems)
}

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

/// Look for a setting as [`parse`] does: the first line that makes sense counts. If there
/// is none, a line with its name that makes no sense is taken.
pub fn find(text: &str, section: &str, key: &str) -> Place {
    // All parts are slices of the text.
    let offset = |part: &str| part.as_ptr() as usize - text.as_ptr() as usize;
    let mut inside = false;
    let mut end_of_section = None;
    let mut broken = None;
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    for whole in body.split_inclusive('\n') {
        let start = offset(whole);
        let end = start + whole.len();
        let line = whole.strip_suffix('\n').unwrap_or(whole);
        let line = trim(line.strip_suffix('\r').unwrap_or(line));
        if let Some(rest) = line.strip_prefix('[') {
            inside = section_name(rest) == Some(section);
        }
        if !inside || line.is_empty() {
            continue;
        }
        end_of_section = Some(end);
        let Some((name, rest)) = line.split_once('=') else {
            continue;
        };
        if trim(name) != key {
            continue;
        }
        let rest = trim(rest);
        let good = value(rest).filter(|(_, after)| is_end(after));
        let len = good
            .as_ref()
            .map_or(rest.len(), |(_, after)| rest.len() - after.len());
        let from = if rest.is_empty() {
            offset(line) + line.len()
        } else {
            offset(rest)
        };
        let here = Place::Here {
            line: start..end,
            value: from..from + len,
        };
        match good {
            Some(_) => return here,
            None => broken = broken.or(Some(here)),
        }
    }
    broken.unwrap_or(match end_of_section {
        Some(end) => Place::Section(end),
        None => Place::Nowhere,
    })
}

const SECTIONS: [&str; 5] = ["host", "terminal", "keyboard", "colors", "network"];

enum Set {
    Done,
    WrongValue,
    UnknownKey,
}

impl<'a> Settings<'a> {
    /// A wrong value changes nothing.
    fn set(&mut self, section: &str, key: &str, value: &Value<'a>) -> Set {
        let done = match (section, key) {
            ("host", "name") => put_some(&mut self.host.name, value.name()),
            ("host", "port") => put(&mut self.host.port, value.port()),
            ("host", "user") => put_some(&mut self.host.user, value.user()),
            ("terminal", "language") => {
                put(&mut self.locale, value.text().and_then(Locale::from_code))
            }
            ("terminal", "font") => put(&mut self.font, value.font()),
            ("terminal", "rotation") => {
                let degrees = value.number().and_then(Rotation::from_degrees);
                put(&mut self.rotation, degrees)
            }
            ("terminal", "cursor") => put(&mut self.cursor.shape, value.cursor()),
            ("terminal", "cursor_blink") => put(&mut self.cursor.blinking, value.boolean()),
            ("terminal", "cursor_from_host") => put(&mut self.cursor_from_host, value.boolean()),
            ("terminal", "screen_off") => {
                let minutes = value.number().filter(|n| *n <= MAX_SCREEN_OFF);
                put(
                    &mut self.screen_off,
                    minutes.and_then(|n| n.try_into().ok()),
                )
            }
            ("keyboard", "switch") => put(
                &mut self.switch,
                value.text().and_then(SwitchKey::from_code),
            ),
            ("keyboard", "setup_f3") => put(&mut self.setup_f3, value.boolean()),
            ("keyboard", "layouts") => {
                let codes = value.list().map(|l| l.iter().copied());
                put(&mut self.layouts, codes.and_then(Layouts::from_codes))
            }
            ("colors", "foreground") => put(&mut self.theme.foreground, value.color()),
            ("colors", "background") => put(&mut self.theme.background, value.color()),
            ("colors", key) => match ansi_index(key).and_then(|i| self.theme.ansi.get_mut(i)) {
                Some(color) => put(color, value.color()),
                None => return Set::UnknownKey,
            },
            ("network", "address") => put_some(&mut self.network.address, value.cidr()),
            ("network", "router") => put_some(&mut self.network.router, value.ipv4()),
            ("network", "dns") => put(&mut self.network.dns, value.dns()),
            ("network", "ipv6") => put(&mut self.network.ipv6, value.boolean()),
            _ => return Set::UnknownKey,
        };
        if done { Set::Done } else { Set::WrongValue }
    }
}

/// False if there is no value.
fn put<T>(place: &mut T, value: Option<T>) -> bool {
    let found = value.is_some();
    if let Some(value) = value {
        *place = value;
    }
    found
}

fn put_some<T>(place: &mut Option<T>, value: Option<T>) -> bool {
    let found = value.is_some();
    if found {
        *place = value;
    }
    found
}

/// `color0` to `color15`, as kitty calls them.
fn ansi_index(key: &str) -> Option<usize> {
    let digits = key.strip_prefix("color")?;
    number(digits).map(|n| n as usize)
}

enum Value<'a> {
    Text(&'a str),
    Number(u32),
    Boolean(bool),
    List([&'a str; MAX_LIST], usize),
}

impl<'a> Value<'a> {
    fn text(&self) -> Option<&'a str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    fn number(&self) -> Option<u32> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    fn boolean(&self) -> Option<bool> {
        match self {
            Value::Boolean(b) => Some(*b),
            _ => None,
        }
    }

    fn list(&self) -> Option<&[&'a str]> {
        match self {
            Value::List(items, len) => items.get(..*len),
            _ => None,
        }
    }

    fn user(&self) -> Option<&'a str> {
        self.text().filter(|s| !s.is_empty() && s.len() <= MAX_NAME)
    }

    fn name(&self) -> Option<&'a str> {
        // The user has a line of its own, and so has the port.
        let odd = |c: char| c.is_whitespace() || matches!(c, '@' | '/' | '[' | ']');
        self.user().filter(|s| !s.contains(odd))
    }

    fn port(&self) -> Option<u16> {
        self.number()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| *n > 0)
    }

    fn font(&self) -> Option<FontSize> {
        match self.text()? {
            "auto" => Some(FontSize::Auto),
            "8x16" => Some(FontSize::Small),
            "16x32" => Some(FontSize::Large),
            _ => None,
        }
    }

    fn cursor(&self) -> Option<CursorShape> {
        match self.text()? {
            "block" => Some(CursorShape::Block),
            "underline" => Some(CursorShape::Underline),
            "bar" => Some(CursorShape::Bar),
            _ => None,
        }
    }

    /// `#rrggbb`.
    fn color(&self) -> Option<Rgb> {
        let digits = self.text()?.strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
        Some(Rgb { r, g, b })
    }

    fn ipv4(&self) -> Option<Ipv4Addr> {
        self.text()?
            .parse()
            .ok()
            .filter(|a| usable(&IpAddr::V4(*a)))
    }

    /// `address/prefix length`.
    fn cidr(&self) -> Option<(Ipv4Addr, u8)> {
        let (address, prefix) = self.text()?.split_once('/')?;
        let prefix = number(prefix).filter(|n| (1..=32).contains(n))?;
        let address = Value::Text(address).ipv4()?;
        Some((address, prefix.try_into().ok()?))
    }

    fn dns(&self) -> Option<[Option<IpAddr>; MAX_DNS]> {
        let mut servers = [None; MAX_DNS];
        let list = self.list()?;
        if list.len() > MAX_DNS {
            return None;
        }
        for (server, item) in servers.iter_mut().zip(list) {
            *server = Some(item.parse().ok().filter(usable)?);
        }
        Some(servers)
    }
}

/// Whether a computer on the network can have this address.
fn usable(address: &IpAddr) -> bool {
    let broadcast = *address == IpAddr::V4(Ipv4Addr::BROADCAST);
    !(address.is_unspecified() || address.is_loopback() || address.is_multicast() || broadcast)
}

/// TOML's white space inside a line.
fn trim(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

/// Nothing but a comment is left.
fn is_end(rest: &str) -> bool {
    let rest = trim(rest);
    rest.is_empty() || rest.starts_with('#')
}

fn is_key(s: &str) -> bool {
    let bare = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    !s.is_empty() && s.bytes().all(bare)
}

/// What follows the `[` of a section.
fn section_name(rest: &str) -> Option<&str> {
    let (name, rest) = rest.split_once(']')?;
    let name = trim(name);
    (is_key(name) && is_end(rest)).then_some(name)
}

fn key_and_value(line: &str) -> Option<(&str, Value<'_>)> {
    let (key, rest) = line.split_once('=')?;
    let (value, rest) = value(trim(rest))?;
    let key = trim(key);
    (is_key(key) && is_end(rest)).then_some((key, value))
}

/// A value and what follows it.
fn value(s: &str) -> Option<(Value<'_>, &str)> {
    if s.starts_with(['"', '\'']) {
        let (text, rest) = string(s)?;
        return Some((Value::Text(text), rest));
    }
    if let Some(rest) = s.strip_prefix('[') {
        return list(rest);
    }
    let end = s.find([' ', '\t', '#']).unwrap_or(s.len());
    let (word, rest) = s.split_at(end);
    let value = match word {
        "true" => Value::Boolean(true),
        "false" => Value::Boolean(false),
        _ => Value::Number(number(word)?),
    };
    Some((value, rest))
}

/// A string in either kind of quotes. Escapes are not supported, so a
/// backslash between double quotes is an error rather than something else than meant.
fn string(s: &str) -> Option<(&str, &str)> {
    let mut inside = s.chars();
    let quote = inside.next().filter(|c| matches!(c, '"' | '\''))?;
    let (text, rest) = inside.as_str().split_once(quote)?;
    let odd = |c: char| c.is_control() || (c == '\\' && quote == '"');
    (!text.contains(odd)).then_some((text, rest))
}

/// What follows the `[` of a list of strings.
fn list(s: &str) -> Option<(Value<'_>, &str)> {
    let mut items = [""; MAX_LIST];
    let mut len = 0;
    let mut s = trim(s);
    loop {
        if let Some(rest) = s.strip_prefix(']') {
            return Some((Value::List(items, len), rest));
        }
        let (item, rest) = string(s)?;
        *items.get_mut(len)? = item;
        len += 1;
        let rest = trim(rest);
        s = match rest.strip_prefix(',') {
            Some(rest) => trim(rest),
            None if rest.starts_with(']') => rest,
            None => return None,
        };
    }
}

/// Decimal, without a sign, and like TOML without zeros in front.
fn number(s: &str) -> Option<u32> {
    let digits = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits && (s.len() == 1 || !s.starts_with('0')))
        .then(|| s.parse().ok())
        .flatten()
}

#[cfg(test)]
#[expect(clippy::string_slice, reason = "tests may panic")]
mod tests {
    use alloc::{format, string::String, vec::Vec};

    use super::*;

    /// The settings of a file without problems.
    fn good(text: &str) -> Settings<'_> {
        let (settings, problems) = parse(text.as_bytes());
        assert_eq!(problems, Problems::default(), "{text}");
        settings
    }

    /// The problems as (line, kind, section, key), and the settings.
    fn bad(text: &str) -> (Settings<'_>, Vec<(u32, Kind, &str, &str)>) {
        let (settings, problems) = parse(text.as_bytes());
        let list = problems.iter().map(|p| (p.line, p.kind, p.section, p.key));
        (settings, list.collect())
    }

    /// The one line in `[section]` is reported and changes nothing.
    fn refused(section: &str, line: &str, kind: Kind) {
        let text = format!("[{section}]\n{line}\n");
        let (settings, problems) = bad(&text);
        assert_eq!(settings, Settings::default(), "{line}");
        assert_eq!(problems.len(), 1, "{line}: {problems:?}");
        assert_eq!((problems[0].0, problems[0].1), (2, kind), "{line}");
    }

    #[test]
    fn reads_every_setting() {
        let s = good(
            "\u{feff}# a comment\r\n\
             \r\n\
             [host]  # another\r\n\
             name = \"host.example\"\r\n\
             port=2222\r\n\
             \tuser\t=\t'user # \"one\"'\t# not part of it\r\n\
             [ terminal ]\n\
             language = \"uk_UA\"\n\
             font = \"8x16\"\n\
             rotation = 0\n\
             cursor = \"underline\"\n\
             cursor_blink = false\n\
             cursor_from_host = false\n\
             screen_off = 1440\n\
             [keyboard]\n\
             switch = \"caps-lock\"\n\
             setup_f3 = false\n\
             layouts = [ \"ua\" , 'pl', ]\n\
             [colors]\n\
             foreground = \"#33FF66\"\n\
             background = \"#010203\"\n\
             color0 = \"#111111\"\n\
             color15 = \"#fefefe\"\n\
             [network]\n\
             address = \"192.0.2.10/24\"\n\
             router = \"192.0.2.1\"\n\
             dns = [\"192.0.2.53\", \"2001:db8::53\"]\n\
             ipv6 = false",
        );
        assert_eq!(s.host.name, Some("host.example"));
        assert_eq!(s.host.port, 2222);
        assert_eq!(s.host.user, Some("user # \"one\""));
        assert_eq!(s.locale, Locale::UkUa);
        assert_eq!(s.font, FontSize::Small);
        assert_eq!(s.rotation, Rotation::R0);
        assert_eq!(s.cursor.shape, CursorShape::Underline);
        assert!(!s.cursor.blinking);
        assert!(!s.cursor_from_host);
        assert_eq!(s.screen_off, 1440);
        assert_eq!(good("[terminal]\nscreen_off = 0").screen_off, 0);
        let bar = good("[terminal]\ncursor = \"bar\"");
        assert_eq!(bar.cursor.shape, CursorShape::Bar);
        assert_eq!(s.layouts.as_slice(), [Layout::Ukrainian, Layout::Polish]);
        assert_eq!(s.switch, SwitchKey::CapsLock);
        assert!(!s.setup_f3);
        let rgb = |r, g, b| Rgb { r, g, b };
        assert_eq!(s.theme.foreground, rgb(0x33, 0xff, 0x66));
        assert_eq!(s.theme.background, rgb(1, 2, 3));
        assert_eq!(s.theme.ansi[0], rgb(0x11, 0x11, 0x11));
        assert_eq!(s.theme.ansi[15], rgb(0xfe, 0xfe, 0xfe));
        assert_eq!(s.theme.ansi[1..15], Theme::DEFAULT.ansi[1..15]);
        let v4 = |d| Ipv4Addr::new(192, 0, 2, d);
        assert_eq!(s.network.address, Some((v4(10), 24)));
        assert_eq!(s.network.router, Some(v4(1)));
        let v6 = "2001:db8::53".parse().unwrap();
        assert_eq!(s.network.dns, [Some(v4(53).into()), Some(v6), None]);
        assert!(!s.network.ipv6);
    }

    /// Only double quotes would make it an escape.
    #[test]
    fn single_quotes_keep_a_backslash() {
        let s = good("[host]\nname = 'a'\nuser = 'DOMAIN\\user'");
        assert_eq!(s.host.user, Some("DOMAIN\\user"));
    }

    #[test]
    fn nothing_set_means_defaults() {
        for text in ["", "\n\r\n # only a comment", "[host]\n[network]"] {
            assert_eq!(good(text), Settings::default());
        }
        let s = Settings::default();
        assert_eq!(s.layouts.as_slice(), Layout::ALL);
        assert_eq!(s.host.port, 22);
        assert!(s.network.ipv6);
    }

    /// What is active in the example are placeholders and the defaults, and
    /// it names every setting.
    #[test]
    fn the_example_is_right() {
        let example = include_str!("../../../boot/terminal.example.toml");
        let mut s = good(example);
        assert_eq!(s.host.name.take(), Some("host.example"));
        assert_eq!(s.host.user.take(), Some("user"));
        assert_eq!(s, Settings::default());
        // Settings that are commented out: "#key = value".
        let all: String = example
            .lines()
            .map(|l| match l.strip_prefix('#') {
                Some(l) if !l.starts_with(' ') => format!("{l}\n"),
                _ => format!("{l}\n"),
            })
            .collect();
        let s = good(&all);
        assert!(s.network.address.is_some() && s.network.router.is_some());
        assert!(s.network.dns[0].is_some());
        // The colours it shows are the ones built in.
        assert_eq!(s.theme, Theme::DEFAULT);
        for key in ["foreground", "background", "color0", "color7", "color15"] {
            assert!(all.contains(&format!("\n{key} = ")), "{key}");
        }
    }

    #[test]
    fn lines_that_are_not_understood() {
        for line in [
            "name",
            "= \"x\"",
            "name =",
            "name = x",
            "name = \"x",
            "name = 'x\"",
            "name = \"x\" y",
            "name = \"x\"\"y\"",
            "name = \"\"\"x\"\"\"",
            "name = \"a\\tb\"",
            "name = \"a\tb\"",
            "name = \"\x1b[2J\"",
            "name = \"\u{9b}2J\"",
            "na me = \"x\"",
            "ho.name = \"x\"",
            "\"name\" = \"x\"",
            "port = -1",
            "port = +1",
            "port = 022",
            "port = 0x16",
            "port = 2_2",
            "port = 22.0",
            "port = 99999999999",
            "port = [22]",
            "port = [\"a\" \"b\"]",
            "port = [\"a\"",
            "port = [,]",
            "port = [\"1\",\"2\",\"3\",\"4\",\"5\",\"6\",\"7\",\"8\",\"9\"]",
            "port = {a = 1}",
            "żółw = 1",
        ] {
            refused("host", line, Kind::NotUnderstood);
        }
    }

    #[test]
    fn values_that_are_not_possible() {
        for (section, line) in [
            ("host", "name = 5"),
            ("host", "name = \"\""),
            ("host", "name = \"a b\""),
            ("host", "name = \"user@host\""),
            ("host", "name = \"[2001:db8::1]\""),
            ("host", "user = \"\""),
            ("host", "user = true"),
            ("host", "port = 0"),
            ("host", "port = 65536"),
            ("host", "port = \"22\""),
            ("terminal", "language = \"de_DE\""),
            ("terminal", "font = \"16x16\""),
            ("terminal", "rotation = 45"),
            ("terminal", "cursor = \"beam\""),
            ("terminal", "cursor = 1"),
            ("terminal", "cursor_blink = \"yes\""),
            ("terminal", "cursor_from_host = 0"),
            ("terminal", "screen_off = 1441"),
            ("terminal", "screen_off = 65536"),
            ("terminal", "screen_off = \"10\""),
            ("terminal", "screen_off = false"),
            ("keyboard", "switch = \"ctrl-space\""),
            ("keyboard", "setup_f3 = 1"),
            ("keyboard", "layouts = []"),
            ("keyboard", "layouts = \"pl\""),
            ("keyboard", "layouts = [\"pl\", \"de\"]"),
            ("keyboard", "layouts = [\"pl\", \"pl\"]"),
            ("colors", "foreground = \"33ff66\""),
            ("colors", "foreground = \"#3f6\""),
            ("colors", "foreground = \"#+3ff66\""),
            ("colors", "foreground = \"#33ff6ż\""),
            ("colors", "color3 = 7"),
            ("network", "address = \"192.0.2.10\""),
            ("network", "address = \"192.0.2.10/0\""),
            ("network", "address = \"192.0.2.10/33\""),
            ("network", "address = \"192.0.2.256/24\""),
            ("network", "address = \"0.0.0.0/24\""),
            ("network", "address = \"127.0.0.1/8\""),
            ("network", "address = \"224.0.0.1/24\""),
            ("network", "address = \"2001:db8::1/64\""),
            ("network", "router = \"255.255.255.255\""),
            ("network", "dns = \"192.0.2.1\""),
            ("network", "dns = [\"dns.example\"]"),
            ("network", "dns = [\"::\"]"),
            (
                "network",
                "dns = [\"192.0.2.1\", \"192.0.2.2\", \"192.0.2.3\", \"192.0.2.4\"]",
            ),
            ("network", "ipv6 = \"no\""),
            ("network", "ipv6 = 0"),
        ] {
            refused(section, line, Kind::WrongValue);
        }
        let long = "a".repeat(254);
        refused("host", &format!("user = \"{long}\""), Kind::WrongValue);
    }

    #[test]
    fn unknown_keys_and_sections() {
        refused("host", "nmae = \"x\"", Kind::UnknownKey);
        refused("terminal", "name = \"x\"", Kind::UnknownKey);
        for key in ["color16", "color", "color01", "color-1", "colour1"] {
            refused("colors", &format!("{key} = \"#000000\""), Kind::UnknownKey);
        }
        // Before any section there are no settings.
        let (_, problems) = bad("port = 5");
        assert_eq!(problems, [(1, Kind::UnknownKey, "", "port")]);
        // The keys of such a section are not reported one by one, nor taken
        // for those of the section before.
        let (s, problems) =
            bad("[host]\n[wifi]\nport = 5\nrubbish\n[a b]\nport = 6\n[host]\nport = 7");
        assert_eq!(s.host.port, 7);
        assert_eq!(
            problems,
            [
                (2, Kind::UnknownSection, "wifi", ""),
                (5, Kind::NotUnderstood, "", ""),
            ]
        );
        for header in [
            "[]",
            "[host",
            "[[host]]",
            "[host] x",
            "[ho.st]",
            "[\"host\"]",
        ] {
            let (s, problems) = bad(header);
            assert_eq!(s, Settings::default());
            assert_eq!(problems, [(1, Kind::NotUnderstood, "", "")], "{header}");
        }
    }

    #[test]
    fn the_first_of_two_counts() {
        let (s, problems) = bad("[host]\nport = 5\nport = 6\n[terminal]\n[host]\nport = 7");
        assert_eq!(s.host.port, 5);
        assert_eq!(
            problems,
            [
                (3, Kind::Twice, "host", "port"),
                (6, Kind::Twice, "host", "port")
            ]
        );
        // Also if it was wrong.
        let (s, problems) = bad("[host]\nport = 0\nport = 6");
        assert_eq!(s.host.port, 22);
        assert_eq!(problems[1], (3, Kind::Twice, "host", "port"));
    }

    #[test]
    fn a_host_needs_a_user() {
        let missing = |key| [(0, Kind::Missing, "host", key)];
        assert_eq!(bad("[host]\nname = \"a\"").1, missing("user"));
        assert_eq!(bad("[host]\nuser = \"a\"").1, missing("name"));
        // One report is enough.
        let (_, problems) = bad("[host]\nname = \"a\"\nuser = \"\"");
        assert_eq!(problems, [(3, Kind::WrongValue, "host", "user")]);
    }

    #[test]
    fn files_that_are_not_read() {
        let mut problems = Problems::default();
        problems.add(Problem::UNREADABLE);
        let wanted = (Settings::default(), problems);
        assert_eq!(parse(b"[host]\nport = 5\nname = \"\xff\""), wanted);
        let mut large = Vec::from(*b"[host]\nport = 5\n");
        large.resize(MAX_BYTES + 1, b'\n');
        assert_eq!(parse(&large), wanted);
        assert_eq!(parse(&large[..MAX_BYTES]).0.host.port, 5);
    }

    /// What is found: the value and the line, or the text in front of the place.
    fn found<'t>(text: &'t str, section: &str, key: &str) -> (&'t str, &'t str) {
        match find(text, section, key) {
            Place::Here { line, value } => (&text[value], &text[line]),
            Place::Section(at) => ("(section)", &text[..at]),
            Place::Nowhere => ("(nowhere)", ""),
        }
    }

    #[test]
    fn finding_a_setting() {
        let text = "\u{feff}[host] # a\r\n\tport\t= 22 # b\r\n#name = 1\r\nuser = 'a#b'# c\n\n\
                    [colors]\ncolor1=\"#000000\"  \n\n[network]\ndns = [ 'a', \"b\" ]";
        assert_eq!(found(text, "host", "port"), ("22", "\tport\t= 22 # b\r\n"));
        assert_eq!(found(text, "host", "user"), ("'a#b'", "user = 'a#b'# c\n"));
        assert_eq!(found(text, "colors", "color1").0, "\"#000000\"");
        assert_eq!(found(text, "network", "dns").0, "[ 'a', \"b\" ]");
        // Not in another section, nor from a comment.
        let (what, before) = found(text, "host", "name");
        assert_eq!((what, before.ends_with("# c\n")), ("(section)", true));
        assert_eq!(found(text, "colors", "port").0, "(section)");
        assert_eq!(found(text, "network", "port"), ("(section)", text));
        assert_eq!(found(text, "terminal", "font").0, "(nowhere)");
        assert_eq!(found("", "host", "port").0, "(nowhere)");
    }

    /// As `parse` sees it: the first good one counts. One that makes no sense is
    /// better than none.
    #[test]
    fn finding_one_of_several() {
        let text = "[host]\nport = x # y\nport =\n[wifi]\nport = 1\n[host]\nport = 2\nport = 3";
        assert_eq!(found(text, "host", "port").0, "2");
        let text = "[host]\nport = x # y\nport = z";
        assert_eq!(found(text, "host", "port").0, "x # y");
        assert_eq!(found("[host]\nport = # y\n", "host", "port").0, "# y");
        assert_eq!(found("[host]\nport =\t\n", "host", "port").0, "");
        assert_eq!(found("[host\nport = 1", "host", "port").0, "(nowhere)");
    }

    #[test]
    fn many_problems_are_counted() {
        let (_, problems) = parse(b"a\nb\nc\nd\ne\nf\ng\nh\ni\nj");
        assert_eq!(problems.count, 10);
        assert_eq!(problems.iter().count(), MAX_PROBLEMS);
        assert_eq!(problems.more(), 2);
        assert_eq!(Problems::default().more(), 0);
    }

    #[test]
    fn problems_in_words() {
        let (_, problems) = parse(b"[host]\nnmae = 'x'\n[wifi]\n[host]\nuser = 'a'\nport");
        let said = |locale: Locale| {
            let mut out = String::new();
            for p in problems.iter().chain([&Problem::UNREADABLE]) {
                p.describe(locale.strings(), &mut out).unwrap();
                out.push('\n');
            }
            out
        };
        assert_eq!(
            said(Locale::EnUs),
            "terminal.toml, line 2: unknown setting: host.nmae\n\
             terminal.toml, line 3: unknown section: [wifi]\n\
             terminal.toml, line 6: this line is not understood.\n\
             terminal.toml: a setting is missing: host.name\n\
             terminal.toml: the file cannot be read. The defaults are used.\n"
        );
        assert!(
            said(Locale::PlPl)
                .contains("terminal.toml, wiersz 2: nieznane ustawienie: host.nmae\n")
        );
        assert!(said(Locale::UkUa).contains("terminal.toml, рядок 3: невідомий розділ: [wifi]\n"));
        let (_, problems) = parse(b"[host]\nname = 'a'\nport = 0\nname = 'b'");
        let mut out = String::new();
        for p in problems.iter() {
            p.describe(Locale::EnUs.strings(), &mut out).unwrap();
            out.push('\n');
        }
        assert!(out.starts_with(
            "terminal.toml, line 3: this value is not possible, the default is used: host.port\n\
             terminal.toml, line 4: set before, the first value counts: host.name\n"
        ));
    }

    /// Any bytes give settings that the kernel can use, and names in the
    /// problems that are safe to show.
    #[test]
    fn broken_files() {
        let example = include_str!("../../../boot/terminal.example.toml").as_bytes();
        let good: Vec<u8> = example.iter().copied().filter(|b| *b != b'#').collect();
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut random = move |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 16) as usize % below
        };
        for _ in 0..20_000 {
            let mut file = good.clone();
            for _ in 0..1 + random(6) {
                if file.is_empty() {
                    break;
                }
                let at = random(file.len());
                match random(4) {
                    0 => file[at] = b"[]=\"'#\\\r\n,. 0\x1b"[random(14)],
                    1 => drop(file.remove(at)),
                    2 => file.truncate(at + 1),
                    _ => file[at] = random(256) as u8,
                }
            }
            if let Ok(text) = core::str::from_utf8(&file) {
                // Everything it says can be cut out of the text.
                for (section, key) in [("host", "port"), ("terminal", "font"), ("network", "dns")] {
                    found(text, section, key);
                }
            }
            let (s, problems) = parse(&file);
            assert!(!s.layouts.as_slice().is_empty());
            assert_ne!(s.host.port, 0);
            assert!(s.network.address.is_none_or(|(_, n)| (1..=32).contains(&n)));
            for text in [s.host.name, s.host.user].into_iter().flatten() {
                assert!(!text.is_empty() && !text.contains(char::is_control));
            }
            for p in problems.iter() {
                assert!([p.section, p.key].iter().all(|s| s.is_empty() || is_key(s)));
            }
        }
    }
}
