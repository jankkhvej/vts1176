//! Headless mode: run a program on a PTY, type into it from a script and
//! save snapshots of the screen, as text and as PNG, without a window.
//!
//! Script lines (`#` starts a comment):
//!
//! - `run PROGRAM [ARGS...]` starts the program (first command, once).
//! - `send TEXT` types TEXT; escapes: `\r`, `\n`, `\e`, `\t`, `\\`, `\xHH`.
//! - `layout CODE` picks the keyboard layout for `type` (`us` at start).
//! - `type KEYS` presses the keys that give KEYS on a US keyboard, through
//!   the key encoder and the current layout (`type ghbdsn` on `ua` types
//!   "привіт"). `altgr KEYS` does the same with Right Alt held.
//! - `layouts CODES` picks the layouts GUI+Space switches between.
//! - `down KEY`, `up KEY` press and release `gui`, `shift`, `space` or
//!   `esc`.
//! - `wait [MS]` reads output until there has been none for MS
//!   milliseconds (default 300), at most 10 seconds.
//! - `snap NAME` writes `NAME.txt` (characters and cursor) and `NAME.png`,
//!   both with what a layout switch shows.
//!
//! While the script runs, the screen is also drawn the way the main loop
//! draws it: after every read, only what changed. At each `snap` that
//! picture must equal a full redraw, which checks the engine's change
//! reports and the renderer's shadow copy. Blinking text is drawn in its
//! visible phase.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use vts_core::keyboard::{KeyEncoder, KeyModes, Layout, SwitchKey, usage};
use vts_core::layer::Layer;
use vts_core::layoutbar::LayoutBar;
use vts_core::render::{Fonts, GLYPH_SLOTS, Glyph, Renderer, Rotation};
use vts_core::screen::Screen;
use vts_core::{Cell, KeyEvent, Modifiers, Transport, TransportError};
use vts_term::Alacritty;

use crate::canvas::Canvas;
use crate::png;
use crate::pty::{Pty, Size};

const DEFAULT_WAIT_MS: u64 = 300;
const MAX_WAIT: Duration = Duration::from_secs(10);

struct Session {
    pty: Pty,
    screen: Alacritty,
    encoder: KeyEncoder,
    bar: LayoutBar,
    /// Modifiers that `down` holds.
    held: Modifiers,
    start: Instant,
}

impl Session {
    fn update_bar(&mut self) {
        let now_us = self.start.elapsed().as_micros() as u64;
        self.bar.update(now_us, &self.encoder);
    }
}

pub(crate) fn run(
    script: &Path,
    out: &Path,
    fonts: Fonts<'static>,
    cols: u16,
    rows: u16,
    rotation: Rotation,
) -> Result<(), String> {
    let text = fs::read_to_string(script).map_err(|e| format!("{}: {e}", script.display()))?;
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let font = fonts.normal;
    let (width, height) = crate::framebuffer_size(&font, cols, rows, rotation);
    let mut shadow = vec![Cell::default(); cols as usize * rows as usize];
    let mut glyphs = vec![Glyph::EMPTY; GLYPH_SLOTS];
    let size = (width as u32, height as u32);
    let renderer = Renderer::new(fonts, rotation, size, cols, rows, &mut shadow, &mut glyphs)
        .ok_or("grid does not fit")?;
    let mut live = Live {
        renderer,
        canvas: Canvas::new(width, height),
    };
    let mut session: Option<Session> = None;

    for (n, line) in text.lines().enumerate() {
        let at = |e: String| format!("{}:{}: {e}", script.display(), n + 1);
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
        let arg = arg.trim();
        if cmd == "run" {
            if session.is_some() {
                return Err(at("run: a program is already running".into()));
            }
            let mut words = arg.split_whitespace();
            let program = words.next().ok_or_else(|| at("run: no program".into()))?;
            let args: Vec<&str> = words.collect();
            let size = Size {
                cols,
                rows,
                width: (u32::from(cols) * font.width()).min(u32::from(u16::MAX)) as u16,
                height: (u32::from(rows) * font.height()).min(u32::from(u16::MAX)) as u16,
            };
            let pty = Pty::spawn(
                OsStr::new(program),
                &args,
                &[("TERM", "xterm-256color")],
                size,
            )
            .map_err(|e| at(format!("run {program}: {e}")))?;
            let cell_px = (font.width() as u16, font.height() as u16);
            let screen = Alacritty::new(cols, rows, cell_px);
            session = Some(Session {
                pty,
                screen,
                encoder: KeyEncoder::single(Layout::Us),
                bar: LayoutBar::default(),
                held: Modifiers::default(),
                start: Instant::now(),
            });
            continue;
        }
        let s = session
            .as_mut()
            .ok_or_else(|| at(format!("{cmd}: no program; use run first")))?;
        match cmd {
            "send" => {
                let bytes = unescape(arg).map_err(at)?;
                write_all(&mut s.pty, &bytes).map_err(at)?;
            }
            "layout" => {
                let layout =
                    Layout::from_code(arg).ok_or_else(|| at(format!("layout: unknown {arg}")))?;
                s.encoder = KeyEncoder::single(layout);
            }
            "layouts" => {
                let list: Vec<Layout> = Layout::list(arg).collect();
                s.encoder = KeyEncoder::new(&list, SwitchKey::GuiSpace);
                s.bar = LayoutBar::default();
                s.update_bar();
            }
            "down" | "up" => {
                let usage = match arg {
                    "gui" => usage::LEFT_GUI,
                    "shift" => usage::LEFT_SHIFT,
                    "space" => usage::SPACE,
                    "esc" => usage::ESCAPE,
                    _ => return Err(at(format!("{cmd}: unknown key {arg}"))),
                };
                let pressed = cmd == "down";
                let bit = Modifiers::bit_for(usage).unwrap_or(0);
                s.held.0 = if pressed {
                    s.held.0 | bit
                } else {
                    s.held.0 & !bit
                };
                let ev = KeyEvent {
                    usage,
                    pressed,
                    modifiers: s.held,
                };
                let bytes = s.encoder.encode(&ev, KeyModes::default());
                s.update_bar();
                write_all(&mut s.pty, bytes.as_bytes()).map_err(at)?;
            }
            "type" | "altgr" => {
                let extra = if cmd == "altgr" {
                    Modifiers::RIGHT_ALT
                } else {
                    0
                };
                let mut bytes = Vec::new();
                for ch in arg.chars() {
                    let (usage, shift) =
                        us_key(ch).ok_or_else(|| at(format!("{cmd}: no US key gives {ch:?}")))?;
                    let modifiers =
                        Modifiers(extra | if shift { Modifiers::LEFT_SHIFT } else { 0 });
                    let ev = KeyEvent {
                        usage,
                        pressed: true,
                        modifiers,
                    };
                    bytes.extend_from_slice(s.encoder.encode(&ev, KeyModes::default()).as_bytes());
                }
                write_all(&mut s.pty, &bytes).map_err(at)?;
            }
            "wait" => {
                let ms = if arg.is_empty() {
                    DEFAULT_WAIT_MS
                } else {
                    arg.parse()
                        .map_err(|_| at(format!("wait: bad number {arg}")))?
                };
                pump(s, &mut live, Duration::from_millis(ms)).map_err(at)?;
            }
            "snap" => {
                if arg.is_empty() || arg.contains('/') {
                    return Err(at("snap: give a plain file name".into()));
                }
                s.update_bar();
                snap(
                    &mut s.bar.over(&mut s.screen),
                    &mut live,
                    fonts,
                    rotation,
                    out,
                    arg,
                )
                .map_err(at)?;
            }
            _ => return Err(at(format!("unknown command {cmd}"))),
        }
    }
    Ok(())
}

/// The screen as the main loop would show it, drawn after every read.
struct Live<'a> {
    renderer: Renderer<'a>,
    canvas: Canvas,
}

/// Feed program output to the screen (sending its answers back) until it
/// has been quiet for `idle`, the program closed the PTY, or `MAX_WAIT`.
fn pump(s: &mut Session, live: &mut Live<'_>, idle: Duration) -> Result<(), String> {
    let start = Instant::now();
    let mut last = Instant::now();
    let mut buf = [0u8; 4096];
    while last.elapsed() < idle && start.elapsed() < MAX_WAIT {
        match s.pty.read(&mut buf) {
            Ok(0) => std::thread::sleep(Duration::from_millis(5)),
            Ok(n) => {
                s.screen.feed(&buf[..n]);
                s.update_bar();
                live.renderer
                    .render(&mut s.bar.over(&mut s.screen), &mut live.canvas, 0);
                let n = s.screen.take_reply(&mut buf);
                write_all(&mut s.pty, &buf[..n])?;
                last = Instant::now();
            }
            Err(TransportError::Closed) => break,
        }
    }
    Ok(())
}

fn write_all(pty: &mut Pty, mut bytes: &[u8]) -> Result<(), String> {
    let start = Instant::now();
    while !bytes.is_empty() {
        match pty.write(bytes) {
            Ok(0) if start.elapsed() > MAX_WAIT => return Err("send: program not reading".into()),
            Ok(0) => std::thread::sleep(Duration::from_millis(5)),
            Ok(n) => bytes = &bytes[n..],
            Err(TransportError::Closed) => return Err("send: program has exited".into()),
        }
    }
    Ok(())
}

fn snap(
    screen: &mut dyn Screen,
    live: &mut Live<'_>,
    fonts: Fonts<'static>,
    rotation: Rotation,
    out: &Path,
    name: &str,
) -> Result<(), String> {
    let (cols, rows) = screen.size();
    let mut text = String::new();
    for row in 0..rows {
        let line: String = (0..cols).map(|col| screen.cell(col, row).ch).collect();
        text.push_str(line.trim_end());
        text.push('\n');
    }
    match screen.cursor() {
        Some((col, row)) => text.push_str(&format!("-- cursor {col},{row}\n")),
        None => text.push_str("-- cursor hidden\n"),
    }
    let txt = out.join(format!("{name}.txt"));
    fs::write(&txt, text).map_err(|e| format!("{}: {e}", txt.display()))?;

    live.renderer.render(screen, &mut live.canvas, 0);

    // A fresh renderer draws every cell.
    let mut canvas = Canvas::new(live.canvas.width, live.canvas.height);
    let mut shadow = vec![Cell::default(); cols as usize * rows as usize];
    let mut glyphs = vec![Glyph::EMPTY; GLYPH_SLOTS];
    let size = (canvas.width as u32, canvas.height as u32);
    let mut renderer = Renderer::new(fonts, rotation, size, cols, rows, &mut shadow, &mut glyphs)
        .ok_or("snap: grid does not fit")?;
    renderer.render(screen, &mut canvas, 0);
    write_png(out, name, &canvas)?;
    if live.canvas.pixels != canvas.pixels {
        let live_name = format!("{name}-live");
        write_png(out, &live_name, &live.canvas)?;
        return Err(format!(
            "snap: the incrementally drawn screen differs from a full redraw (see {live_name}.png)"
        ));
    }
    Ok(())
}

fn write_png(out: &Path, name: &str, canvas: &Canvas) -> Result<(), String> {
    let png = out.join(format!("{name}.png"));
    let data = png::encode(&canvas.pixels, canvas.width, canvas.height);
    fs::write(&png, data).map_err(|e| format!("{}: {e}", png.display()))
}

/// The key (HID usage) and Shift state that give `ch` on a US keyboard.
fn us_key(ch: char) -> Option<(u8, bool)> {
    (0..=u8::MAX).find_map(|usage| {
        let levels = Layout::Us.levels(usage);
        if levels[0] == Some(ch) {
            Some((usage, false))
        } else if levels[1] == Some(ch) {
            Some((usage, true))
        } else {
            None
        }
    })
}

fn unescape(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut b = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            continue;
        }
        match chars.next() {
            Some('r') => out.push(b'\r'),
            Some('n') => out.push(b'\n'),
            Some('e') => out.push(0x1b),
            Some('t') => out.push(b'\t'),
            Some('\\') => out.push(b'\\'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                let b = u8::from_str_radix(&hex, 16)
                    .map_err(|_| format!("send: bad escape \\x{hex}"))?;
                out.push(b);
            }
            other => return Err(format!("send: bad escape \\{}", other.unwrap_or(' '))),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn us_keys_for_characters() {
        use vts_core::keyboard::usage;
        assert_eq!(us_key('a'), Some((usage::A, false)));
        assert_eq!(us_key('A'), Some((usage::A, true)));
        assert_eq!(us_key('@'), Some((usage::KEY_2, true)));
        assert_eq!(us_key(' '), Some((usage::SPACE, false)));
        assert_eq!(us_key('é'), None);
    }

    #[test]
    fn unescape_handles_escapes() {
        assert_eq!(
            unescape(r"1\r\e[A\x7f\\ł").unwrap(),
            b"1\r\x1b[A\x7f\\\xc5\x82"
        );
        assert!(unescape(r"\q").is_err());
        assert!(unescape(r"\xZZ").is_err());
    }
}

#[cfg(test)]
mod script_tests {
    use super::*;

    /// The layouts script end to end: key positions through the encoder,
    /// the PTY and the terminal, compared with the expected screen text.
    #[test]
    fn layouts_script_types_the_expected_text() {
        let fonts = Fonts {
            normal: crate::pack(crate::FONT_8X16.0, false).unwrap(),
            bold: None,
        };
        let out = std::env::temp_dir().join(format!("vts-layouts-test-{}", std::process::id()));
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/layouts.vts");
        run(&script, &out, fonts, 40, 8, Rotation::R0).unwrap();
        let text = fs::read_to_string(out.join("layouts.txt")).unwrap();
        let _ = fs::remove_dir_all(&out);
        let expected = "привіт, Ґанок ї є\n\
                        привіт, Ґанок ї є\n\
                        zażółć gęślą jaźń\n\
                        zażółć gęślą jaźń\n\
                        UK: \" £ @ ¬ #\n\
                        UK: \" £ @ ¬ #\n";
        assert!(text.starts_with(expected), "{text}");
    }

    /// A layout switch: the name after a tap, the list while GUI is held,
    /// and the screen's own text once they are gone.
    #[test]
    fn switch_script_shows_and_hides_the_bar() {
        let fonts = Fonts {
            normal: crate::pack(crate::FONT_8X16.0, false).unwrap(),
            bold: None,
        };
        let out = std::env::temp_dir().join(format!("vts-switch-test-{}", std::process::id()));
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/switch.vts");
        run(&script, &out, fonts, 40, 6, Rotation::R270).unwrap();
        let last_row = |name: &str| {
            let text = fs::read_to_string(out.join(format!("{name}.txt"))).unwrap();
            text.lines().nth(5).unwrap().to_owned()
        };
        let rows = ["before", "tap", "list", "after"].map(last_row);
        let _ = fs::remove_dir_all(&out);
        let text = "a status line up to the right-hand edge.";
        assert_eq!(rows[0], text);
        assert_eq!(rows[1], format!("{} ua", &text[..36]));
        assert_eq!(rows[2], format!("{} ua  pl  us  uk", &text[..24]));
        assert_eq!(rows[3], text);
    }
}

#[cfg(test)]
mod pictures {
    use super::*;
    use vts_core::mouseselect::{Pending, Place, Unit};

    /// How many of 60 pictures are complete, while the mouse goes up and down a full screen with
    /// each frame, and a frame has time for 5 of 12 rows.
    fn complete(waits: bool) -> usize {
        const SIZE: (u16, u16) = (40, 12);
        let fonts = Fonts {
            normal: crate::pack(crate::FONT_8X16.0, false).unwrap(),
            bold: None,
        };
        let (w, h) = crate::framebuffer_size(&fonts.normal, SIZE.0, SIZE.1, Rotation::R0);
        let mut canvas = Canvas::new(w, h);
        let mut shadow = vec![Cell::default(); usize::from(SIZE.0) * usize::from(SIZE.1)];
        let mut glyphs = vec![Glyph::EMPTY; GLYPH_SLOTS];
        let mut renderer = Renderer::new(
            fonts,
            Rotation::R0,
            (w as u32, h as u32),
            SIZE.0,
            SIZE.1,
            &mut shadow,
            &mut glyphs,
        )
        .unwrap();
        let mut screen = Alacritty::new(SIZE.0, SIZE.1, (8, 16));
        screen.feed("text ".repeat(95).as_bytes());
        renderer.render(&mut screen, &mut canvas, 0);
        let place = |row| Place {
            at: (0, row),
            right: false,
        };
        screen.select(Unit::Cells, place(0));
        let (mut pending, mut done, mut count) = (Pending::default(), true, 0);
        for frame in 0..60 {
            let to = place(if frame % 2 == 0 { 11 } else { 0 });
            if let Some(to) = pending.to(to, waits && !done) {
                screen.select_to(to);
            }
            if done && let Some(to) = pending.take() {
                screen.select_to(to);
            }
            let mut rows = 0;
            done = renderer
                .render_until(&mut screen, &mut canvas, 0, &mut || {
                    rows += 1;
                    rows < 5
                })
                .done;
            count += usize::from(done);
        }
        count
    }

    #[test]
    fn a_selection_that_changes_all_the_time() {
        assert!(complete(true) >= 20, "{}", complete(true));
        assert_eq!(complete(false), 0, "why it has to wait");
    }
}
