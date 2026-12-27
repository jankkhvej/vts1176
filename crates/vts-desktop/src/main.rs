//! VTS1176 desktop harness (macOS): the terminal core in a window, talking
//! to a local shell over a PTY instead of SSH. Same traits and the same loop
//! order as on the Pi, so most code is tested here first.
//!
//! Usage: vts-desktop [--font 8x16|16x32] [--cols N] [--rows N] [--rotate 0|90|180|270]
//!                    [--scale fit|1|2] [--layouts us,uk,ua,pl]
//!                    [--switch gui-space|ctrl-shift|alt-shift|caps-lock]
//!                    [--option-is-cmd] [--script FILE --out DIR]
//!
//! With `--rotate`, the window shows the framebuffer as the Pi would send
//! it to a display mounted that way round (the picture is turned).
//!
//! `--scale fit` (default) makes the window as large as fits the screen,
//! with a whole number of screen pixels per framebuffer pixel where
//! possible (one each on a Retina screen for a 2048x1536 framebuffer).
//! `--scale 1` and `--scale 2` give one or two points per pixel.
//!
//! `--layouts` lists the keyboard layouts the switch key cycles through
//! (the first is active at start); the window title shows the active one.
//! macOS keeps Cmd+Space for Spotlight: with `--option-is-cmd` the left
//! Option key counts as Cmd, so Option+Space switches.
//!
//! With `--script`, no window opens: the script (see `script.rs`) runs a
//! program, types into it and saves screen snapshots into the `--out`
//! directory.

mod canvas;
mod png;
mod pty;
mod script;
mod window;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use vts_core::bell::Bell;
use vts_core::font::{PackedFont, pack_bdf_with};
use vts_core::keyboard::{Autorepeat, KeyEncoder, KeyModes, Layout, SwitchKey};
use vts_core::layer::Layer;
use vts_core::layoutbar::LayoutBar;
use vts_core::render::{Fonts, GLYPH_SLOTS, Glyph, Renderer, Rotation};
use vts_core::screen::Screen;
use vts_core::{Cell, Display, Keyboard, Transport, TransportError};
use vts_term::Alacritty;

use pty::{Pty, Size};
use window::{Desktop, WindowScale};

/// Terminus BDF sources: (normal, bold).
const FONT_8X16: (&str, &str) = (
    include_str!("../../../assets/fonts/terminus/ter-u16n.bdf"),
    include_str!("../../../assets/fonts/terminus/ter-u16b.bdf"),
);
const FONT_16X32: (&str, &str) = (
    include_str!("../../../assets/fonts/terminus/ter-u32n.bdf"),
    include_str!("../../../assets/fonts/terminus/ter-u32b.bdf"),
);
/// Characters added to them, as in the kernel's build.rs.
const EXTRA: [&str; 2] = [
    include_str!("../../../assets/fonts/symbols/symbols.hex"),
    include_str!("../../../assets/fonts/unifont/unifont-18.0.02-subset.hex"),
];

/// Phase 3 budget per frame (terminal parser), as in the brief.
const PARSER_BUDGET: Duration = Duration::from_millis(4);
/// Bytes waiting to be written to the shell. When full, new key bytes are
/// dropped and counted.
const SEND_BUFFER: usize = 4096;

struct Options {
    font: (&'static str, &'static str),
    cols: u16,
    rows: u16,
    rotation: Rotation,
    layouts: Vec<Layout>,
    switch: SwitchKey,
    option_is_cmd: bool,
    scale: WindowScale,
    script: Option<PathBuf>,
    out: Option<PathBuf>,
}

fn parse_args() -> Result<Options, String> {
    let mut o = Options {
        font: FONT_16X32,
        cols: 128,
        rows: 48,
        rotation: Rotation::R0,
        layouts: vec![Layout::Us],
        switch: SwitchKey::default(),
        option_is_cmd: false,
        scale: WindowScale::Fit,
        script: None,
        out: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--font" => {
                o.font = match value()?.as_str() {
                    "8x16" => FONT_8X16,
                    "16x32" => FONT_16X32,
                    v => return Err(format!("unknown font {v}; use 8x16 or 16x32")),
                }
            }
            "--cols" => o.cols = number(&value()?)?,
            "--rows" => o.rows = number(&value()?)?,
            "--layouts" => {
                o.layouts = value()?
                    .split(',')
                    .map(|c| {
                        Layout::from_code(c)
                            .ok_or(format!("unknown layout {c}; use us, uk, ua or pl"))
                    })
                    .collect::<Result<_, _>>()?;
            }
            "--switch" => {
                let v = value()?;
                o.switch = SwitchKey::from_code(&v).ok_or(format!(
                    "unknown switch key {v}; use gui-space, ctrl-shift, alt-shift or caps-lock"
                ))?;
            }
            "--option-is-cmd" => o.option_is_cmd = true,
            "--rotate" => {
                let v = value()?;
                o.rotation = v
                    .parse()
                    .ok()
                    .and_then(Rotation::from_degrees)
                    .ok_or(format!("unknown rotation {v}; use 0, 90, 180 or 270"))?;
            }
            "--scale" => {
                o.scale = match value()?.as_str() {
                    "fit" => WindowScale::Fit,
                    "1" => WindowScale::Points(1),
                    "2" => WindowScale::Points(2),
                    v => return Err(format!("unknown scale {v}; use fit, 1 or 2")),
                }
            }
            "--script" => o.script = Some(PathBuf::from(value()?)),
            "--out" => o.out = Some(PathBuf::from(value()?)),
            "-h" | "--help" => {
                return Err("usage: vts-desktop [--font 8x16|16x32] [--cols N] [--rows N] [--rotate 0|90|180|270] [--scale fit|1|2] [--layouts us,uk,ua,pl] [--switch gui-space|ctrl-shift|alt-shift|caps-lock] [--option-is-cmd] [--script FILE --out DIR]".into());
            }
            _ => return Err(format!("unknown argument {arg}; see --help")),
        }
    }
    if o.script.is_some() != o.out.is_some() {
        return Err("--script and --out go together".into());
    }
    Ok(o)
}

fn number(s: &str) -> Result<u16, String> {
    match s.parse() {
        Ok(n) if (1..=500).contains(&n) => Ok(n),
        _ => Err(format!("{s}: expected a number from 1 to 500")),
    }
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    match run(opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vts-desktop: {e}");
            ExitCode::FAILURE
        }
    }
}

fn pack(src: &str, bold: bool) -> Result<PackedFont<'static>, String> {
    let packed = pack_bdf_with(src, &EXTRA, bold).map_err(|e| format!("font: {e:?}"))?;
    PackedFont::new(Box::leak(packed.into_boxed_slice())).ok_or("font: bad packed data".into())
}

/// Physical framebuffer size for a grid of `cols` x `rows` cells, turned
/// by `rotation`.
pub fn framebuffer_size(
    font: &PackedFont<'_>,
    cols: u16,
    rows: u16,
    rotation: Rotation,
) -> (usize, usize) {
    let logical = (
        u32::from(cols) * font.width(),
        u32::from(rows) * font.height(),
    );
    let (w, h) = rotation.logical(logical);
    (w as usize, h as usize)
}

fn run(opts: Options) -> Result<(), String> {
    let fonts = Fonts {
        normal: pack(opts.font.0, false)?,
        bold: Some(pack(opts.font.1, true)?),
    };
    let (cols, rows) = (opts.cols, opts.rows);
    if let (Some(path), Some(out)) = (&opts.script, &opts.out) {
        return script::run(path, out, fonts, cols, rows, opts.rotation);
    }

    let font = fonts.normal;
    let (width, height) = framebuffer_size(&font, cols, rows, opts.rotation);
    let window = window::window_size(
        (width as u32, height as u32),
        window::main_screen(),
        opts.scale,
    );
    let mut desktop =
        Desktop::new(vts_core::NAME, width, height, window).map_err(|e| format!("window: {e}"))?;
    desktop.option_is_cmd = opts.option_is_cmd;
    let mut shadow = vec![Cell::default(); cols as usize * rows as usize];
    let mut glyphs = vec![Glyph::EMPTY; GLYPH_SLOTS];
    let mut renderer = Renderer::new(
        fonts,
        opts.rotation,
        desktop.size(),
        cols,
        rows,
        &mut shadow,
        &mut glyphs,
    )
    .ok_or("renderer: grid does not fit")?;

    let shell = std::env::var_os("SHELL").unwrap_or_else(|| OsString::from("/bin/zsh"));
    let size = Size {
        cols,
        rows,
        width: (u32::from(cols) * font.width()).min(u32::from(u16::MAX)) as u16,
        height: (u32::from(rows) * font.height()).min(u32::from(u16::MAX)) as u16,
    };
    let mut pty = Pty::spawn(
        &shell,
        &["-l"],
        &[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")],
        size,
    )
    .map_err(|e| format!("pty: {e}"))?;

    let cell_px = (font.width() as u16, font.height() as u16);
    let mut screen = Alacritty::new(cols, rows, cell_px);
    let mut encoder = KeyEncoder::new(&opts.layouts, opts.switch);
    let mut bar = LayoutBar::default();
    let mut bell = Bell::default();
    let mut shown_layout = None;
    let mut repeat = Autorepeat::default();
    let mut send: Vec<u8> = Vec::with_capacity(SEND_BUFFER);
    let mut dropped_send: u64 = 0;
    let mut buf = [0u8; 4096];
    let start = Instant::now();

    while desktop.is_open() {
        let now_us = start.elapsed().as_micros() as u64;
        let modes: KeyModes = screen.key_modes();

        // 1. Keyboard: drain key events, then at most one autorepeat.
        while let Some(ev) = desktop.poll() {
            repeat.on_event(&ev, now_us);
            queue(
                &mut send,
                encoder.encode(&ev, modes).as_bytes(),
                &mut dropped_send,
            );
        }
        bar.update(now_us, &encoder);
        if shown_layout != Some(encoder.layout()) {
            shown_layout = Some(encoder.layout());
            desktop.set_title(&format!("{} [{}]", vts_core::NAME, encoder.layout().code()));
        }
        // Repeats collapse while the shell is not reading.
        if let Some(ev) = repeat.poll(now_us)
            && send.is_empty()
        {
            queue(
                &mut send,
                encoder.encode_repeat(&ev, modes).as_bytes(),
                &mut dropped_send,
            );
        }
        if !send.is_empty() {
            match pty.write(&send) {
                Ok(n) => {
                    send.drain(..n);
                }
                Err(TransportError::Closed) => break,
            }
        }

        // 2. Render changed cells.
        renderer.set_flash(bell.is_on(now_us));
        if renderer.render(&mut bar.over(&mut screen), &mut desktop, now_us) {
            desktop.present();
        }
        bell.drawn(now_us);

        // 3. Parser: host output into the screen, within its budget.
        let parse_start = Instant::now();
        loop {
            match pty.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    screen.feed(&buf[..n]);
                    if screen.take_bell() {
                        bell.ring(now_us);
                    }
                    // Answers to host queries go out with the key bytes.
                    let n = screen.take_reply(&mut buf);
                    queue(&mut send, &buf[..n], &mut dropped_send);
                }
                Err(TransportError::Closed) => return finish(&desktop, dropped_send),
            }
            if parse_start.elapsed() >= PARSER_BUDGET {
                break;
            }
        }
        while parse_start.elapsed() < PARSER_BUDGET && screen.free_dropped() {}
        if pty.exited() {
            break;
        }

        // 6. Show the frame, handle window events, wait for the next frame.
        desktop.pump();
    }
    finish(&desktop, dropped_send)
}

fn queue(send: &mut Vec<u8>, bytes: &[u8], dropped: &mut u64) {
    if send.len() + bytes.len() > SEND_BUFFER {
        *dropped += 1;
        return;
    }
    send.extend_from_slice(bytes);
}

fn finish(desktop: &Desktop, dropped_send: u64) -> Result<(), String> {
    if desktop.dropped_keys > 0 || dropped_send > 0 {
        eprintln!(
            "dropped: {} key events (queue full), {} key presses (send buffer full)",
            desktop.dropped_keys, dropped_send
        );
    }
    Ok(())
}
