//! The terminal screen as the rest of the core sees it: host output goes in,
//! character cells come out.
//!
//! [`Screen`] is implemented by `vts-term` (our `alacritty_terminal` fork).
//! The renderer, the main loop and the tests use only this trait, so the
//! engine underneath can change without touching them.

use crate::keyboard::KeyModes;
use crate::mousereport::MouseModes;
use crate::{Attrs, Cell, CursorStyle, Rgb};

/// Terminal state fed by host output.
///
/// Positions are visible-screen coordinates: column and row from the top
/// left, starting at 0. Scrollback can be counted and trimmed here (see
/// [`crate::memory`]); an engine may show it in place of the screen.
pub trait Screen {
    /// Process bytes the host sent: text and control sequences. Input may be
    /// split anywhere, including inside a UTF-8 character or an escape
    /// sequence.
    fn feed(&mut self, bytes: &[u8]);

    /// Like [`Screen::feed`], but stops where a synchronized update ends (mode 2026), so that
    /// the whole update can be drawn before the next one begins. It may also stop after a
    /// sequence that is much work (one that clears the screen, for example), so that the
    /// caller can look at the clock. Returns how many bytes it took, at least one if there
    /// are any, and whether an update ended after them.
    fn feed_to_update_end(&mut self, bytes: &[u8]) -> (usize, bool) {
        self.feed(bytes);
        (bytes.len(), false)
    }

    /// The host is in the middle of a synchronized update: what is on the screen now is not
    /// meant to be seen (see [`crate::hold`]).
    fn is_updating(&self) -> bool {
        false
    }

    /// The program on the host wants to know what is pasted and what is typed (mode 2004).
    fn bracketed_paste(&self) -> bool {
        false
    }

    /// What the host wants to know of the mouse.
    fn mouse_modes(&self) -> MouseModes {
        MouseModes::default()
    }

    /// Do not wait for the end of the update any longer.
    fn end_update(&mut self) {}

    /// Grid size in cells: (columns, rows).
    fn size(&self) -> (u16, u16);

    /// Change the grid size. Both values are at least 1.
    fn resize(&mut self, cols: u16, rows: u16);

    /// The cell at a visible position, with its colours resolved for
    /// drawing (default colours, palette, bold and inverse applied). Out of
    /// range positions give a blank cell.
    fn cell(&self, col: u16, row: u16) -> Cell;

    /// The cells of `row` from column `col` on, as many as `out` holds:
    /// the same as [`Screen::cell`] for each, but an engine can do it with
    /// far less work per cell.
    fn cells(&self, col: u16, row: u16, out: &mut [Cell]) {
        for (i, cell) in out.iter_mut().enumerate() {
            *cell = self.cell(col.saturating_add(i as u16), row);
        }
    }

    /// Report what changed since the last call, then forget it. Calls
    /// `mark` once per changed span, or once with [`Damage::All`]. The
    /// cursor's old and new cells count as changed.
    fn take_damage(&mut self, mark: &mut dyn FnMut(Damage));

    /// How many lines most of the screen moved up (negative: down) since
    /// the last call. Only a hint that lets the renderer reuse rows it has
    /// drawn: [`Screen::take_damage`] still reports every changed cell.
    fn take_scrolled(&mut self) -> i32 {
        0
    }

    /// The default background as drawn now (DECSCNM applied), for the
    /// margins around the grid.
    fn background(&self) -> Rgb;

    /// Cursor position, or `None` while the host has hidden it.
    fn cursor(&self) -> Option<(u16, u16)>;

    /// Cursor shape and blinking, as the host last set them (DECSCUSR,
    /// xterm mode 12). A blinking block by default.
    fn cursor_style(&self) -> CursorStyle {
        CursorStyle::default()
    }

    /// Modes the host set that change what keys send (DECCKM).
    fn key_modes(&self) -> KeyModes;

    /// Move pending answers to host queries (device attributes, cursor
    /// position reports...) into `buf`, only whole ones. Returns how many bytes
    /// were copied; the rest stays queued for the next call.
    fn take_reply(&mut self, buf: &mut [u8]) -> usize;

    /// Lines of scrollback kept above the screen. None by default.
    fn scrollback_lines(&self) -> usize {
        0
    }

    /// Free a little of the memory of lines that are gone, however they
    /// went: no more work than a slice of host output. False: there is
    /// nothing left to free.
    fn free_dropped(&mut self) -> bool {
        false
    }

    /// Drop the oldest `lines` lines of scrollback now; the scrollback's
    /// line limit stays. [`Screen::free_dropped`] frees their memory.
    /// Returns how many were dropped.
    fn drop_scrollback(&mut self, lines: usize) -> usize {
        let _ = lines;
        0
    }
}

/// Cells that changed, as [`Screen::take_damage`] reports them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damage {
    /// Anything may have changed.
    All,
    /// Part of one row may have changed.
    Span {
        /// The row, from 0 at the top.
        row: u16,
        /// The first column.
        left: u16,
        /// The last column.
        right: u16,
    },
}

/// A colour as terminal state stores it, before it is resolved for drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// The default foreground or background.
    Default,
    /// An entry of the 256-colour palette.
    Indexed(u8),
    /// A direct colour (SGR 38;2 / 48;2).
    Rgb(Rgb),
}

/// Attributes as terminal state stores them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    /// Bold font, if there is one.
    pub bold: bool,
    /// Faint (SGR 2): the foreground at two thirds of its intensity.
    pub dim: bool,
    /// Foreground and background swapped.
    pub inverse: bool,
    /// Not shown, but there.
    pub hidden: bool,
    /// One line under the text.
    pub underline: bool,
    /// Two lines under the text.
    pub double_underline: bool,
    /// A line through the text.
    pub strike: bool,
    /// The text goes on and off.
    pub blink: bool,
    /// The whole screen is in reverse video (DECSCNM): the default
    /// foreground and background swap, as in xterm. Explicit colours stay.
    pub reverse_screen: bool,
}

/// Default foreground: light grey, as on the boot screen.
pub const DEFAULT_FG: Rgb = rgb(0xc0, 0xc0, 0xc0);
/// Default background: black.
pub const DEFAULT_BG: Rgb = rgb(0, 0, 0);

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

/// xterm's default 16 colours (`XTerm-col.ad`: black, red3, green3, yellow3,
/// blue2, magenta3, cyan3, gray90, gray50, red, green, yellow, #5c5cff,
/// magenta, cyan, white).
const ANSI: [Rgb; 16] = [
    rgb(0x00, 0x00, 0x00),
    rgb(0xcd, 0x00, 0x00),
    rgb(0x00, 0xcd, 0x00),
    rgb(0xcd, 0xcd, 0x00),
    rgb(0x00, 0x00, 0xee),
    rgb(0xcd, 0x00, 0xcd),
    rgb(0x00, 0xcd, 0xcd),
    rgb(0xe5, 0xe5, 0xe5),
    rgb(0x7f, 0x7f, 0x7f),
    rgb(0xff, 0x00, 0x00),
    rgb(0x00, 0xff, 0x00),
    rgb(0xff, 0xff, 0x00),
    rgb(0x5c, 0x5c, 0xff),
    rgb(0xff, 0x00, 0xff),
    rgb(0x00, 0xff, 0xff),
    rgb(0xff, 0xff, 0xff),
];

/// The colours that can be set: the default ones and the first 16 of the
/// palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    /// Text without a colour of its own.
    pub foreground: Rgb,
    /// What is behind it.
    pub background: Rgb,
    /// The first 16 entries of the palette.
    pub ansi: [Rgb; 16],
}

impl Theme {
    /// The colours without any setting.
    pub const DEFAULT: Theme = Theme {
        foreground: DEFAULT_FG,
        background: DEFAULT_BG,
        ansi: ANSI,
    };

    /// Entry `i` of the 256-colour palette.
    pub fn palette(&self, i: u8) -> Rgb {
        match self.ansi.get(usize::from(i)) {
            Some(c) => *c,
            None => palette(i),
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Theme::DEFAULT
    }
}

/// Palette entry `i` of xterm's 256-colour palette: 16 ANSI colours, a
/// 6x6x6 colour cube (levels 0, 95, 135, 175, 215, 255) and a 24-step grey
/// ramp from 8 to 238, as generated by xterm's `256colres.pl`.
pub fn palette(i: u8) -> Rgb {
    match i {
        0..=15 => ANSI[i as usize],
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { v * 40 + 55 };
            rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        232..=255 => {
            let v = (i - 232) * 10 + 8;
            rgb(v, v, v)
        }
    }
}

/// Resolve stored colours and attributes into what to draw.
///
/// Bold text in one of the first eight palette colours is drawn in its
/// bright variant, as xterm does by default (`boldColors`), and with the
/// bold font. Hidden text keeps only its background.
pub fn resolve(ch: char, fg: Color, bg: Color, style: Style, theme: &Theme) -> Cell {
    let (default_fg, default_bg) = if style.reverse_screen {
        (theme.background, theme.foreground)
    } else {
        (theme.foreground, theme.background)
    };
    let fg = match fg {
        Color::Default => default_fg,
        Color::Indexed(i) if style.bold && i < 8 => theme.palette(i + 8),
        Color::Indexed(i) => theme.palette(i),
        Color::Rgb(c) => c,
    };
    let bg = match bg {
        Color::Default => default_bg,
        Color::Indexed(i) => theme.palette(i),
        Color::Rgb(c) => c,
    };
    let fg = if style.dim { dim(fg) } else { fg };
    let (fg, bg) = if style.inverse { (bg, fg) } else { (fg, bg) };
    if style.hidden {
        return Cell {
            ch: ' ',
            fg: bg,
            bg,
            attrs: Attrs::default(),
        };
    }
    let flags = [
        (style.bold, Attrs::BOLD),
        (style.underline, Attrs::UNDERLINE),
        (style.double_underline, Attrs::DOUBLE_UNDERLINE),
        (style.strike, Attrs::STRIKE),
        (style.blink, Attrs::BLINK),
    ];
    let attrs = flags
        .iter()
        .filter(|(on, _)| *on)
        .fold(0, |acc, (_, bit)| acc | bit);
    Cell {
        ch,
        fg,
        bg,
        attrs: Attrs(attrs),
    }
}

fn dim(c: Rgb) -> Rgb {
    let f = |v: u8| (u16::from(v) * 2 / 3) as u8;
    rgb(f(c.r), f(c.g), f(c.b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(ch: char, fg: Color, bg: Color, style: Style) -> Cell {
        super::resolve(ch, fg, bg, style, &Theme::DEFAULT)
    }

    #[test]
    fn a_theme_changes_its_colours_only() {
        let mut theme = Theme::DEFAULT;
        theme.foreground = rgb(1, 1, 1);
        theme.background = rgb(2, 2, 2);
        theme.ansi[1] = rgb(3, 3, 3);
        theme.ansi[9] = rgb(4, 4, 4);
        let show = |fg, style| {
            let c = super::resolve('x', fg, Color::Default, style, &theme);
            (c.fg.r, c.bg.r)
        };
        let plain = Style::default();
        assert_eq!(show(Color::Default, plain), (1, 2));
        assert_eq!(show(Color::Indexed(1), plain), (3, 2));
        let bold = Style {
            bold: true,
            ..plain
        };
        assert_eq!(show(Color::Indexed(1), bold), (4, 2));
        let reverse = Style {
            reverse_screen: true,
            ..plain
        };
        assert_eq!(show(Color::Default, reverse), (2, 1));
        for i in (0..=255).filter(|i| ![1, 9].contains(i)) {
            assert_eq!(theme.palette(i), palette(i));
        }
    }

    #[test]
    fn palette_matches_xterm() {
        assert_eq!(palette(1), rgb(0xcd, 0, 0));
        assert_eq!(palette(12), rgb(0x5c, 0x5c, 0xff));
        assert_eq!(palette(16), rgb(0, 0, 0));
        assert_eq!(palette(17), rgb(0, 0, 95));
        assert_eq!(palette(196), rgb(255, 0, 0));
        assert_eq!(palette(231), rgb(255, 255, 255));
        assert_eq!(palette(232), rgb(8, 8, 8));
        assert_eq!(palette(255), rgb(238, 238, 238));
    }

    #[test]
    fn resolve_applies_bold_inverse_and_hidden() {
        let plain = Style::default();
        let bold = Style {
            bold: true,
            ..plain
        };
        let inverse = Style {
            inverse: true,
            ..plain
        };
        let c = resolve('x', Color::Indexed(1), Color::Default, bold);
        assert_eq!(c.fg, palette(9));
        let c = resolve('x', Color::Default, Color::Indexed(4), inverse);
        assert_eq!((c.fg, c.bg), (palette(4), DEFAULT_FG));
        let hidden = Style {
            hidden: true,
            ..plain
        };
        let c = resolve('x', Color::Indexed(2), Color::Indexed(4), hidden);
        assert_eq!(c.fg, c.bg);
    }

    #[test]
    fn resolve_sets_attrs_and_dims() {
        let style = Style {
            bold: true,
            underline: true,
            blink: true,
            ..Style::default()
        };
        let c = resolve('x', Color::Default, Color::Default, style);
        assert_eq!(
            c.attrs,
            Attrs(Attrs::BOLD | Attrs::UNDERLINE | Attrs::BLINK)
        );
        let dim = Style {
            dim: true,
            ..Style::default()
        };
        let c = resolve('x', Color::Indexed(15), Color::Default, dim);
        assert_eq!(c.fg, rgb(170, 170, 170));
        // Hidden text keeps no character and no lines.
        let hidden = Style {
            hidden: true,
            ..style
        };
        let c = resolve('x', Color::Default, Color::Indexed(4), hidden);
        assert_eq!((c.ch, c.attrs, c.fg), (' ', Attrs::default(), palette(4)));
    }

    #[test]
    fn reverse_screen_swaps_only_default_colours() {
        let reverse = Style {
            reverse_screen: true,
            ..Style::default()
        };
        let c = resolve('x', Color::Default, Color::Default, reverse);
        assert_eq!((c.fg, c.bg), (DEFAULT_BG, DEFAULT_FG));
        let c = resolve('x', Color::Indexed(1), Color::Default, reverse);
        assert_eq!((c.fg, c.bg), (palette(1), DEFAULT_FG));
        // Inverse text on a reversed screen looks like normal text.
        let both = Style {
            inverse: true,
            ..reverse
        };
        let c = resolve('x', Color::Default, Color::Default, both);
        assert_eq!((c.fg, c.bg), (DEFAULT_FG, DEFAULT_BG));
    }
}
