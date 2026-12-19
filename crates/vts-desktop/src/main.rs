//! VTS1176 desktop harness (macOS): the terminal core in a window, talking
//! to a local shell over a PTY instead of SSH. Same traits and the same loop
//! order as on the Pi, so most code is tested here first.
//!
//! Usage: vts-desktop [--core alacritty|avt] [--font 8x16|16x32] [--cols N] [--rows N]
//!                    [--scale fit|1|2]
//!        vts-desktop compare ... / replay ...   (spike tools, see compare.rs)

mod compare;
mod pty;
mod render;
mod window;

use std::ffi::OsString;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use minifb::Scale;
use vts_core::font::{PackedFont, pack_bdf};
use vts_core::keyboard::{Autorepeat, KeyEncoder, KeyModes, Layout};
use vts_core::screen::Screen;
use vts_core::{Display, Keyboard, Transport, TransportError};
use vts_spike::{Alacritty, Avt};

use pty::{Pty, Size};
use render::Renderer;
use window::Desktop;

const FONT_8X16: &str = include_str!("../../../assets/fonts/terminus/ter-u16n.bdf");
const FONT_16X32: &str = include_str!("../../../assets/fonts/terminus/ter-u32n.bdf");

/// Phase 3 budget per frame (terminal parser), as in the brief.
const PARSER_BUDGET: Duration = Duration::from_millis(4);
/// Bytes waiting to be written to the shell. When full, new key bytes are
/// dropped and counted.
const SEND_BUFFER: usize = 4096;

/// Terminal engine under test in the spike.
#[derive(Clone, Copy)]
enum Core {
    Alacritty,
    Avt,
}

struct Options {
    core: Core,
    font: &'static str,
    cols: u16,
    rows: u16,
    scale: Scale,
}

fn parse_args() -> Result<Options, String> {
    let mut o = Options {
        core: Core::Alacritty,
        font: FONT_16X32,
        cols: 128,
        rows: 48,
        scale: Scale::FitScreen,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--core" => {
                o.core = match value()?.as_str() {
                    "alacritty" => Core::Alacritty,
                    "avt" => Core::Avt,
                    v => return Err(format!("unknown core {v}; use alacritty or avt")),
                }
            }
            "--font" => {
                o.font = match value()?.as_str() {
                    "8x16" => FONT_8X16,
                    "16x32" => FONT_16X32,
                    v => return Err(format!("unknown font {v}; use 8x16 or 16x32")),
                }
            }
            "--cols" => o.cols = number(&value()?)?,
            "--rows" => o.rows = number(&value()?)?,
            "--scale" => {
                o.scale = match value()?.as_str() {
                    "fit" => Scale::FitScreen,
                    "1" => Scale::X1,
                    "2" => Scale::X2,
                    v => return Err(format!("unknown scale {v}; use fit, 1 or 2")),
                }
            }
            "-h" | "--help" => {
                return Err("usage: vts-desktop [--core alacritty|avt] [--font 8x16|16x32] [--cols N] [--rows N] [--scale fit|1|2]".into());
            }
            _ => return Err(format!("unknown argument {arg}; see --help")),
        }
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
    let mut args = std::env::args().skip(1);
    let sub = args.next();
    if let Some(sub @ ("compare" | "replay")) = sub.as_deref() {
        return match compare::run(sub == "replay", args.collect()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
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

fn run(opts: Options) -> Result<(), String> {
    let packed = pack_bdf(opts.font).map_err(|e| format!("font: {e:?}"))?;
    let font =
        PackedFont::new(Box::leak(packed.into_boxed_slice())).ok_or("font: bad packed data")?;

    let mut desktop = Desktop::new(vts_core::NAME, font, opts.cols, opts.rows, opts.scale)
        .map_err(|e| format!("window: {e}"))?;
    let (cols, rows) = desktop.size();
    let (width, height) = desktop.pixel_size();

    let shell = std::env::var_os("SHELL").unwrap_or_else(|| OsString::from("/bin/zsh"));
    let size = Size {
        cols,
        rows,
        width: width.min(u16::MAX as usize) as u16,
        height: height.min(u16::MAX as usize) as u16,
    };
    let mut pty = Pty::spawn(&shell, &["-l"], &[("TERM", "xterm-256color")], size)
        .map_err(|e| format!("pty: {e}"))?;

    let cell_px = (font.width() as u16, font.height() as u16);
    let mut screen: Box<dyn Screen> = match opts.core {
        Core::Alacritty => Box::new(Alacritty::new(cols, rows, cell_px)),
        Core::Avt => Box::new(Avt::new(cols, rows)),
    };
    let mut renderer = Renderer::new(cols, rows);
    let mut encoder = KeyEncoder::new(Layout::Us);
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
        // Repeats collapse while the shell is not reading.
        if let Some(ev) = repeat.poll(now_us)
            && send.is_empty()
        {
            queue(
                &mut send,
                encoder.encode(&ev, modes).as_bytes(),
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
        if renderer.render(&*screen, &mut desktop) {
            desktop.present();
        }

        // 3. Parser: host output into the screen, within its budget.
        let parse_start = Instant::now();
        loop {
            match pty.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    screen.feed(&buf[..n]);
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
