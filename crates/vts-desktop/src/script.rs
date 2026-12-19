//! Headless mode: run a program on a PTY, type into it from a script and
//! save snapshots of the screen, as text and as PNG, without a window.
//!
//! Script lines (`#` starts a comment):
//!
//! - `run PROGRAM [ARGS...]` starts the program (first command, once).
//! - `send TEXT` types TEXT; escapes: `\r`, `\n`, `\e`, `\t`, `\\`, `\xHH`.
//! - `wait [MS]` reads output until there has been none for MS
//!   milliseconds (default 300), at most 10 seconds.
//! - `snap NAME` writes `NAME.txt` (characters and cursor) and `NAME.png`.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use vts_core::font::PackedFont;
use vts_core::screen::Screen;
use vts_core::{Transport, TransportError};
use vts_term::Alacritty;

use crate::canvas::Canvas;
use crate::png;
use crate::pty::{Pty, Size};
use crate::render::Renderer;

const DEFAULT_WAIT_MS: u64 = 300;
const MAX_WAIT: Duration = Duration::from_secs(10);

struct Session {
    pty: Pty,
    screen: Alacritty,
}

pub fn run(
    script: &Path,
    out: &Path,
    font: PackedFont<'static>,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let text = fs::read_to_string(script).map_err(|e| format!("{}: {e}", script.display()))?;
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut canvas = Canvas::new(font, cols, rows);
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
                width: canvas.width.min(u16::MAX as usize) as u16,
                height: canvas.height.min(u16::MAX as usize) as u16,
            };
            let pty = Pty::spawn(
                OsStr::new(program),
                &args,
                &[("TERM", "xterm-256color")],
                size,
            )
            .map_err(|e| at(format!("run {program}: {e}")))?;
            let cell_px = (
                (canvas.width / cols as usize) as u16,
                (canvas.height / rows as usize) as u16,
            );
            let screen = Alacritty::new(cols, rows, cell_px);
            session = Some(Session { pty, screen });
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
            "wait" => {
                let ms = if arg.is_empty() {
                    DEFAULT_WAIT_MS
                } else {
                    arg.parse()
                        .map_err(|_| at(format!("wait: bad number {arg}")))?
                };
                pump(s, Duration::from_millis(ms)).map_err(at)?;
            }
            "snap" => {
                if arg.is_empty() || arg.contains('/') {
                    return Err(at("snap: give a plain file name".into()));
                }
                snap(&s.screen, &mut canvas, out, arg).map_err(at)?;
            }
            _ => return Err(at(format!("unknown command {cmd}"))),
        }
    }
    Ok(())
}

/// Feed program output to the screen (sending its answers back) until it
/// has been quiet for `idle`, the program closed the PTY, or `MAX_WAIT`.
fn pump(s: &mut Session, idle: Duration) -> Result<(), String> {
    let start = Instant::now();
    let mut last = Instant::now();
    let mut buf = [0u8; 4096];
    while last.elapsed() < idle && start.elapsed() < MAX_WAIT {
        match s.pty.read(&mut buf) {
            Ok(0) => std::thread::sleep(Duration::from_millis(5)),
            Ok(n) => {
                s.screen.feed(&buf[..n]);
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

fn snap(screen: &Alacritty, canvas: &mut Canvas, out: &Path, name: &str) -> Result<(), String> {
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

    // A fresh renderer draws every cell.
    Renderer::new(cols, rows).render(screen, canvas);
    let png = out.join(format!("{name}.png"));
    let data = png::encode(&canvas.pixels, canvas.width, canvas.height);
    fs::write(&png, data).map_err(|e| format!("{}: {e}", png.display()))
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
    fn unescape_handles_escapes() {
        assert_eq!(
            unescape(r"1\r\e[A\x7f\\ł").unwrap(),
            b"1\r\x1b[A\x7f\\\xc5\x82"
        );
        assert!(unescape(r"\q").is_err());
        assert!(unescape(r"\xZZ").is_err());
    }
}
