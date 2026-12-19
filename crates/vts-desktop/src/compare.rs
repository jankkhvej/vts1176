//! Spike tool: run the same host output through both engines and show
//! where their screens differ. No window.
//!
//!     vts-desktop compare [--cols N] [--rows N] [--record FILE] [--step KEYS]... -- CMD [ARGS]
//!     vts-desktop replay [--cols N] [--rows N] FILE
//!
//! `compare` starts CMD on a PTY with TERM=xterm-256color. Before each
//! `--step` and at the end it waits until the program has been quiet for
//! a moment, prints both screens and their differences, then types the
//! step's keys. KEYS understands `\r`, `\n`, `\t`, `\e`, `\\` and `\xHH`.
//! Answers to host queries come from the alacritty engine (avt's are
//! checked by unit tests). `--record` saves everything the program wrote,
//! for `replay`, which shows both screens after the whole file and times
//! each engine on it.

use std::ffi::OsString;
use std::fs;
use std::time::{Duration, Instant};

use vts_core::screen::Screen;
use vts_core::{Transport, TransportError};
use vts_spike::{Alacritty, Avt};

use crate::pty::{Pty, Size};

/// Output counts as finished after this long without new bytes.
const QUIET: Duration = Duration::from_millis(400);
/// Longest wait for a program to go quiet.
const MAX_WAIT: Duration = Duration::from_secs(10);
/// Most differing cells listed per screen.
const MAX_DIFFS: usize = 40;

struct Pair {
    alacritty: Alacritty,
    avt: Avt,
}

impl Pair {
    fn new(cols: u16, rows: u16) -> Self {
        Pair {
            alacritty: Alacritty::new(cols, rows, (16, 32)),
            avt: Avt::new(cols, rows),
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.alacritty.feed(bytes);
        self.avt.feed(bytes);
    }

    /// Print both screens and their differences. Returns the number of
    /// differing cells.
    fn report(&self, title: &str) -> usize {
        println!("==== {title}");
        let (cols, rows) = self.alacritty.size();
        let mut diffs = Vec::new();
        for row in 0..rows {
            let mut a_line = String::new();
            let mut b_line = String::new();
            for col in 0..cols {
                let a = self.alacritty.cell(col, row);
                let b = self.avt.cell(col, row);
                a_line.push(a.ch);
                b_line.push(b.ch);
                if a != b {
                    diffs.push((col, row, a, b));
                }
            }
            let (a_line, b_line) = (a_line.trim_end(), b_line.trim_end());
            println!("{row:3} |{a_line}");
            if a_line != b_line {
                println!("avt |{b_line}");
            }
        }
        let (ca, cb) = (self.alacritty.cursor(), self.avt.cursor());
        println!("cursor: alacritty {ca:?}, avt {cb:?}");
        let (ka, kb) = (self.alacritty.key_modes(), self.avt.key_modes());
        if ka != kb {
            println!(
                "DECCKM differs: alacritty {}, avt {}",
                ka.app_cursor, kb.app_cursor
            );
        }
        println!("differing cells: {}", diffs.len());
        for (col, row, a, b) in diffs.iter().take(MAX_DIFFS) {
            println!(
                "  ({col},{row}) alacritty {:?} {:?}/{:?}  avt {:?} {:?}/{:?}",
                a.ch, a.fg, a.bg, b.ch, b.fg, b.bg
            );
        }
        diffs.len() + usize::from(ca != cb)
    }
}

fn usage() -> String {
    "usage: vts-desktop compare [--cols N] [--rows N] [--record FILE] [--step KEYS]... -- CMD [ARGS]\n       vts-desktop replay [--cols N] [--rows N] FILE".into()
}

/// Turn `\r`, `\n`, `\t`, `\e`, `\\` and `\xHH` into bytes.
fn unescape(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        match bytes.next() {
            Some(b'r') => out.push(b'\r'),
            Some(b'n') => out.push(b'\n'),
            Some(b't') => out.push(b'\t'),
            Some(b'e') => out.push(0x1b),
            Some(b'\\') => out.push(b'\\'),
            Some(b'x') => {
                let hex: String = bytes.by_ref().take(2).map(char::from).collect();
                out.push(u8::from_str_radix(&hex, 16).map_err(|_| format!("bad \\x{hex} in {s}"))?);
            }
            _ => return Err(format!("bad escape in {s}")),
        }
    }
    Ok(out)
}

/// Read program output until it has been quiet for [`QUIET`], feeding both
/// engines and sending alacritty's answers back. Returns false when the
/// program has gone.
fn settle(pty: &mut Pty, pair: &mut Pair, record: &mut Vec<u8>) -> bool {
    let start = Instant::now();
    let mut last = Instant::now();
    let mut buf = [0u8; 4096];
    loop {
        match pty.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                pair.feed(&buf[..n]);
                record.extend_from_slice(&buf[..n]);
                last = Instant::now();
                let mut reply = [0u8; 256];
                // Answers are drained for avt too, or its queue fills up.
                let _ = pair.avt.take_reply(&mut reply);
                let n = pair.alacritty.take_reply(&mut reply);
                if n > 0 && pty.write(&reply[..n]).is_err() {
                    return false;
                }
                continue;
            }
            Err(TransportError::Closed) => return false,
        }
        if last.elapsed() >= QUIET || start.elapsed() >= MAX_WAIT {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn number(s: &str) -> Result<u16, String> {
    match s.parse() {
        Ok(n) if (1..=500).contains(&n) => Ok(n),
        _ => Err(format!("{s}: expected a number from 1 to 500")),
    }
}

/// `compare` and `replay`. `args` excludes the subcommand name.
pub fn run(replay: bool, args: Vec<String>) -> Result<(), String> {
    let (mut cols, mut rows) = (80, 24);
    let mut steps = Vec::new();
    let mut record_path = None;
    let mut rest = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--cols" => cols = number(&value()?)?,
            "--rows" => rows = number(&value()?)?,
            "--step" if !replay => steps.push(unescape(&value()?)?),
            "--record" if !replay => record_path = Some(value()?),
            "--" => {
                rest.extend(args.by_ref());
                break;
            }
            "-h" | "--help" => return Err(usage()),
            _ if replay && rest.is_empty() => rest.push(arg),
            _ => return Err(format!("unknown argument {arg}\n{}", usage())),
        }
    }
    let mut pair = Pair::new(cols, rows);

    if replay {
        let [file] = rest.as_slice() else {
            return Err(usage());
        };
        let data = fs::read(file).map_err(|e| format!("{file}: {e}"))?;
        pair.feed(&data);
        pair.report(file);
        // Time each engine alone, fed in 4 KB reads as in the main loop.
        let mb = data.len() as f64 / 1e6;
        let mut a = Alacritty::new(cols, rows, (16, 32));
        let mut b = Avt::new(cols, rows);
        for (name, s) in [("alacritty", &mut a as &mut dyn Screen), ("avt", &mut b)] {
            let start = Instant::now();
            for chunk in data.chunks(4096) {
                s.feed(chunk);
            }
            let secs = start.elapsed().as_secs_f64();
            println!("{name}: {mb:.1} MB in {secs:.3} s = {:.1} MB/s", mb / secs);
        }
        return Ok(());
    }

    let Some((cmd, cmd_args)) = rest.split_first() else {
        return Err(usage());
    };
    let size = Size {
        cols,
        rows,
        width: cols * 16,
        height: rows * 32,
    };
    let cmd_args: Vec<&str> = cmd_args.iter().map(String::as_str).collect();
    let mut pty = Pty::spawn(
        &OsString::from(cmd),
        &cmd_args,
        &[("TERM", "xterm-256color")],
        size,
    )
    .map_err(|e| format!("pty: {e}"))?;

    let mut record = Vec::new();
    let mut total = 0;
    for (i, keys) in steps.iter().enumerate() {
        if !settle(&mut pty, &mut pair, &mut record) {
            println!("program ended before step {}", i + 1);
            break;
        }
        total += pair.report(&format!(
            "before step {}: {:?}",
            i + 1,
            String::from_utf8_lossy(keys)
        ));
        pty.write(keys).map_err(|_| "pty closed")?;
    }
    settle(&mut pty, &mut pair, &mut record);
    total += pair.report("end");
    println!("==== total differing cells over all screens: {total}");
    if let Some(path) = record_path {
        fs::write(&path, &record).map_err(|e| format!("{path}: {e}"))?;
        println!("recorded {} bytes to {path}", record.len());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_keys() {
        assert_eq!(unescape(r"1\r\e[A\x7f\\").unwrap(), b"1\r\x1b[A\x7f\\");
        assert!(unescape(r"\q").is_err());
    }
}
