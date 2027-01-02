//! The lines of the menu: which setting each one is, what it shows and what it can be.

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use vts_core::keyboard::SwitchKey;
use vts_core::render::Rotation;
use vts_core::settings::{FontSize, Settings};
use vts_core::strings::{Locale, Setup};
use vts_core::{CursorShape, Rgb};

use crate::display::Mode;
use crate::edit::{list, quoted};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Save,
    Back,
    Name,
    Port,
    User,
    /// Makes an SSH key or shows it.
    OwnKey,
    /// Forgets the host's key.
    ForgetHost,
    Language,
    Font,
    Rotation,
    Cursor,
    CursorBlink,
    CursorFromHost,
    ScreenOff,
    /// Opens the page with the colours.
    Colors,
    /// Opens the page with the display modes.
    Display,
    /// Not in the settings, but in `config.txt`.
    Mode(Mode),
    Layouts,
    Switch,
    SetupF3,
    Address,
    Router,
    Dns,
    Ipv6,
    Foreground,
    Background,
    Color(usize),
}

pub(crate) enum Row {
    Gap,
    Heading(&'static str),
    Item(Item),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Main,
    Colors,
    Display,
}

impl Page {
    pub(crate) fn rows(self, s: &Setup) -> Vec<Row> {
        use Item::*;
        let part = |heading, items: &[Item]| {
            let items = items.iter().map(|i| Row::Item(*i));
            [Row::Gap, Row::Heading(heading)]
                .into_iter()
                .chain(items)
                .collect::<Vec<_>>()
        };
        let mut rows = Vec::new();
        match self {
            Page::Main => {
                rows.push(Row::Item(Save));
                rows.extend(part(s.host, &[Name, Port, User, OwnKey, ForgetHost]));
                let terminal = [
                    Language,
                    Font,
                    Rotation,
                    Cursor,
                    CursorBlink,
                    CursorFromHost,
                    ScreenOff,
                    Colors,
                    Display,
                ];
                rows.extend(part(s.terminal, &terminal));
                rows.extend(part(s.keyboard, &[Layouts, Switch, SetupF3]));
                rows.extend(part(s.network, &[Address, Router, Dns, Ipv6]));
            }
            Page::Colors => {
                rows.extend([Row::Item(Back), Row::Gap]);
                rows.extend([Foreground, Background].map(Row::Item));
                rows.extend((0..16).map(|i| Row::Item(Color(i))));
            }
            Page::Display => {
                rows.extend([Row::Item(Back), Row::Gap]);
                rows.extend(crate::display::Mode::ALL.map(|m| Row::Item(Mode(m))));
            }
        }
        rows
    }
}

const COLORS: [&str; 16] = [
    "color0", "color1", "color2", "color3", "color4", "color5", "color6", "color7", "color8",
    "color9", "color10", "color11", "color12", "color13", "color14", "color15",
];

const ROTATIONS: [Rotation; 4] = [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270];
const FONTS: [(FontSize, &str); 3] = [
    (FontSize::Auto, "auto"),
    (FontSize::Small, "8x16"),
    (FontSize::Large, "16x32"),
];
const CURSORS: [(CursorShape, &str); 3] = [
    (CursorShape::Block, "block"),
    (CursorShape::Underline, "underline"),
    (CursorShape::Bar, "bar"),
];

/// Minutes, 0 is never. The file can have others.
const SCREEN_OFF: [u16; 5] = [5, 10, 30, 60, 0];

/// The one after `now`, or before it.
fn next<T: Copy + PartialEq, const N: usize>(all: [T; N], now: T, back: bool) -> T {
    let at = all.iter().position(|t| *t == now).unwrap_or(0);
    all[(at + if back { N - 1 } else { 1 }) % N]
}

/// The name in the file of the one after `now`, or before it.
fn next_name<T: Copy + PartialEq, const N: usize>(
    all: [(T, &'static str); N],
    now: T,
    back: bool,
) -> String {
    let next = next(all.map(|(t, _)| t), now, back);
    let name = all.iter().find(|(t, _)| *t == next).map_or("", |(_, n)| n);
    format!("\"{name}\"")
}

fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

impl Item {
    /// Section and key in the file. `None` for what is not a setting.
    pub(crate) fn place(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Item::Save
            | Item::Back
            | Item::Colors
            | Item::OwnKey
            | Item::ForgetHost
            | Item::Display
            | Item::Mode(_) => return None,
            Item::Name => ("host", "name"),
            Item::Port => ("host", "port"),
            Item::User => ("host", "user"),
            Item::Language => ("terminal", "language"),
            Item::Font => ("terminal", "font"),
            Item::Rotation => ("terminal", "rotation"),
            Item::Cursor => ("terminal", "cursor"),
            Item::CursorBlink => ("terminal", "cursor_blink"),
            Item::CursorFromHost => ("terminal", "cursor_from_host"),
            Item::ScreenOff => ("terminal", "screen_off"),
            Item::Layouts => ("keyboard", "layouts"),
            Item::Switch => ("keyboard", "switch"),
            Item::SetupF3 => ("keyboard", "setup_f3"),
            Item::Address => ("network", "address"),
            Item::Router => ("network", "router"),
            Item::Dns => ("network", "dns"),
            Item::Ipv6 => ("network", "ipv6"),
            Item::Foreground => ("colors", "foreground"),
            Item::Background => ("colors", "background"),
            Item::Color(i) => ("colors", COLORS[i]),
        })
    }

    pub(crate) fn label(self, s: &Setup) -> String {
        match self {
            Item::Save => s.save,
            Item::Back => s.back,
            Item::Name => s.name,
            Item::Port => s.port,
            Item::User => s.user,
            Item::OwnKey => s.own_key,
            Item::ForgetHost => s.forget_host,
            Item::Language => s.language,
            Item::Font => s.font,
            Item::Rotation => s.rotation,
            Item::Cursor => s.cursor,
            Item::CursorBlink => s.cursor_blink,
            Item::CursorFromHost => s.cursor_from_host,
            Item::ScreenOff => s.screen_off,
            Item::Colors => s.colors,
            Item::Display => s.display,
            Item::Mode(Mode::Auto) => s.automatic,
            Item::Mode(Mode::Native) => "1536x2048, 30 Hz",
            Item::Mode(Mode::Half) => "768x1024, 60 Hz",
            Item::Layouts => s.layouts,
            Item::Switch => s.switch,
            Item::SetupF3 => s.setup_f3,
            Item::Address => s.address,
            Item::Router => s.router,
            Item::Dns => s.dns,
            Item::Ipv6 => s.ipv6,
            Item::Foreground => s.foreground,
            Item::Background => s.background,
            Item::Color(i) => return format!("{} {i}", s.color),
        }
        .to_owned()
    }

    pub(crate) fn hint(self, s: &Setup) -> &'static str {
        match self {
            Item::Name | Item::User => s.hint_host,
            Item::Port => s.hint_port,
            Item::OwnKey => s.hint_own_key,
            Item::ForgetHost => s.hint_forget_host,
            Item::Language => s.hint_language,
            Item::Font => s.hint_font,
            Item::Cursor | Item::CursorBlink => s.hint_cursor,
            Item::CursorFromHost => s.hint_cursor_from_host,
            Item::ScreenOff => s.hint_screen_off,
            Item::Display => s.hint_display,
            Item::Mode(_) => s.hint_mode,
            Item::Layouts => s.hint_layouts,
            Item::SetupF3 => s.hint_setup_f3,
            Item::Address => s.hint_address,
            Item::Router => s.hint_router,
            Item::Dns => s.hint_dns,
            Item::Foreground | Item::Background | Item::Color(_) => s.hint_color,
            _ => "",
        }
    }

    /// The value as the user sees it.
    pub(crate) fn shown(self, v: &Settings<'_>, s: &Setup) -> String {
        let yes_no = |b| if b { s.yes } else { s.no }.to_owned();
        let or = |text: String, other: &str| {
            if text.is_empty() {
                other.to_owned()
            } else {
                text
            }
        };
        match self {
            Item::Language => match v.locale {
                Locale::EnUs => "English (US)",
                Locale::EnGb => "English (UK)",
                Locale::UkUa => "Українська",
                Locale::PlPl => "Polski",
            }
            .to_owned(),
            Item::Font => match v.font {
                FontSize::Auto => s.automatic,
                FontSize::Small => "8x16",
                FontSize::Large => "16x32",
            }
            .to_owned(),
            Item::Rotation => format!("{}°", v.rotation.degrees()),
            Item::Cursor => match v.cursor.shape {
                CursorShape::Block => s.block,
                CursorShape::Underline => s.underline,
                CursorShape::Bar => s.bar,
            }
            .to_owned(),
            Item::CursorBlink => yes_no(v.cursor.blinking),
            Item::CursorFromHost => yes_no(v.cursor_from_host),
            Item::ScreenOff => match v.screen_off {
                0 => s.never.to_owned(),
                n => format!("{n} {}", s.minutes),
            },
            Item::Switch => match v.switch {
                SwitchKey::GuiSpace => "GUI+Space",
                SwitchKey::CtrlShift => "Ctrl+Shift",
                SwitchKey::AltShift => "Alt+Shift",
                SwitchKey::CapsLock => "Caps Lock",
            }
            .to_owned(),
            Item::SetupF3 => yes_no(v.setup_f3),
            Item::Ipv6 => yes_no(v.network.ipv6),
            Item::Address => or(self.typed(v), s.from_network),
            Item::Name | Item::User | Item::Router | Item::Dns => or(self.typed(v), s.not_set),
            _ => self.typed(v),
        }
    }

    /// The colour that belongs to the line.
    pub(crate) fn color(self, v: &Settings<'_>) -> Option<Rgb> {
        match self {
            Item::Foreground => Some(v.theme.foreground),
            Item::Background => Some(v.theme.background),
            Item::Color(i) => Some(v.theme.ansi[i]),
            _ => None,
        }
    }

    /// Whether the value is typed. The others are chosen, or are no settings.
    pub(crate) fn is_typed(self) -> bool {
        matches!(
            self,
            Item::Name
                | Item::Port
                | Item::User
                | Item::Layouts
                | Item::Address
                | Item::Router
                | Item::Dns
                | Item::Foreground
                | Item::Background
                | Item::Color(_)
        )
    }

    /// The value as the user types it.
    pub(crate) fn typed(self, v: &Settings<'_>) -> String {
        match self {
            Item::Name => v.host.name.unwrap_or_default().to_owned(),
            Item::User => v.host.user.unwrap_or_default().to_owned(),
            Item::Port => v.host.port.to_string(),
            Item::Layouts => {
                let codes: Vec<_> = v.layouts.as_slice().iter().map(|l| l.code()).collect();
                codes.join(" ")
            }
            Item::Address => match v.network.address {
                Some((address, prefix)) => format!("{address}/{prefix}"),
                None => String::new(),
            },
            Item::Router => v.network.router.map(|a| a.to_string()).unwrap_or_default(),
            Item::Dns => {
                let servers = v.network.dns.iter().flatten();
                servers.map(|a| a.to_string()).collect::<Vec<_>>().join(" ")
            }
            _ => self.color(v).map(hex).unwrap_or_default(),
        }
    }

    /// What was typed, as a value for the file. `None` if there is no way to write it.
    /// Whether it is possible the parser says.
    pub(crate) fn to_value(self, text: &str) -> Option<String> {
        match self {
            // Not a number with a comment behind it.
            Item::Port => text
                .bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| text.to_owned()),
            Item::Layouts | Item::Dns => {
                let items = text.split([' ', ',', ';']).filter(|t| !t.is_empty());
                list(items)
            }
            _ => quoted(text),
        }
    }

    /// The next possible value, or the one before, for the file. `None` where there is
    /// nothing to choose from.
    pub(crate) fn next(self, v: &Settings<'_>, back: bool) -> Option<String> {
        Some(match self {
            Item::Language => format!("\"{}\"", next(Locale::ALL, v.locale, back).code()),
            Item::Font => next_name(FONTS, v.font, back),
            Item::Rotation => next(ROTATIONS, v.rotation, back).degrees().to_string(),
            Item::Cursor => next_name(CURSORS, v.cursor.shape, back),
            Item::CursorBlink => (!v.cursor.blinking).to_string(),
            Item::CursorFromHost => (!v.cursor_from_host).to_string(),
            Item::ScreenOff => next(SCREEN_OFF, v.screen_off, back).to_string(),
            Item::Switch => format!("\"{}\"", next(SwitchKey::ALL, v.switch, back).code()),
            Item::SetupF3 => (!v.setup_f3).to_string(),
            Item::Ipv6 => (!v.network.ipv6).to_string(),
            _ => return None,
        })
    }
}
