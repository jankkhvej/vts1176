//! Runs on the host inside an SSH session from the terminal and examines it.
//!
//! The terminal answers questions about its cursor (`CSI 6 n`), so most of this needs nobody at
//! the keyboard: a question behind some output is answered only when all of it has been drawn
//! into the grid. At the end someone can type two lines.

#![expect(clippy::float_arithmetic, reason = "never in the kernel")]

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use crate::pattern::Pattern;
use crate::value::Value;
use crate::{Failed, Result, at};

const LINES: [&str; 2] = ["Zażółć gęślą jaźń 123", "Щастя, їжак, ґанок"];
/// How long the terminal may take for an answer.
const PATIENCE: Duration = Duration::from_secs(60);

/// What to do and how long to wait.
pub struct Options {
    /// The results, as JSON.
    pub out: PathBuf,
    /// How long nothing happens in one of the steps.
    pub idle: Duration,
    /// How long to wait for each line that someone types; 0 leaves that out.
    pub typing: Duration,
}

/// Examine the terminal at standard input and output.
pub fn run(options: &Options) -> Result<()> {
    let before = stty(&["-g"])?;
    stty(&["raw", "-echo"])?;
    let result = Probe::new(options).and_then(|mut probe| probe.run(options));
    let restored = stty(&[before.trim()]);
    result.and(restored.map(drop))
}

/// Whether the results are there to the end.
pub fn is_done(out: &Path) -> bool {
    let results = fs::read_to_string(out).ok();
    let results = results.and_then(|text| crate::value::json(&text).ok());
    results.is_some_and(|results| results.get("done") == &Value::Bool(true))
}

/// The program for settings of the terminal at our standard input.
fn stty(args: &[&str]) -> Result<String> {
    let done = Command::new("stty")
        .args(args)
        .stdin(Stdio::inherit())
        .output()?;
    if !done.status.success() {
        let why = String::from_utf8_lossy(&done.stderr).into_owned();
        return Err(format!("stty {args:?}: {why}").into());
    }
    Ok(String::from_utf8_lossy(&done.stdout).into_owned())
}

struct Terminal {
    input: Receiver<Vec<u8>>,
    waiting: String,
}

impl Terminal {
    fn new() -> Terminal {
        let (sender, input) = channel();
        // Reading cannot be given a time limit, waiting for this thread can.
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(length @ 1..) = io::stdin().read(&mut buffer) {
                if sender.send(buffer[..length].to_vec()).is_err() {
                    return;
                }
            }
        });
        Terminal {
            input,
            waiting: String::new(),
        }
    }

    fn write(&self, data: &[u8]) -> Result<()> {
        let mut out = io::stdout().lock();
        out.write_all(data)?;
        Ok(out.flush()?)
    }

    /// What comes until then; `None` if nothing does.
    fn read(&self, end: Instant) -> Result<Option<Vec<u8>>> {
        match self
            .input
            .recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            Ok(data) => Ok(Some(data)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err("the session was closed".into()),
        }
    }

    /// The groups of a pattern in what the terminal sends.
    fn answer(&mut self, pattern: &str) -> Result<[String; 2]> {
        let end = Instant::now() + PATIENCE;
        let pattern = Pattern::new(pattern)?;
        loop {
            if let Some(found) = pattern.find(&self.waiting, 0) {
                let groups = [1, 2].map(|n| found.group(n).to_string());
                let end = found.place.end;
                self.waiting.drain(..end);
                return Ok(groups);
            }
            let Some(data) = self.read(end)? else {
                return Err(format!("no answer; got {:?}", self.waiting).into());
            };
            self.waiting += &String::from_utf8_lossy(&data);
        }
    }

    /// Row and column, counted from 1.
    fn cursor(&mut self) -> Result<[u32; 2]> {
        self.write(b"\x1b[6n")?;
        let [row, column] = self.answer("\x1b\\[(\\d+);(\\d+)R")?;
        let number = |text: String| text.parse().map_err(|_| Failed("a huge number".into()));
        Ok([number(row)?, number(column)?])
    }
}

struct Probe {
    terminal: Terminal,
    columns: u32,
    rows: u32,
    out: PathBuf,
    results: Vec<(String, Value)>,
    failed: Vec<String>,
}

fn numbers(list: &[u32]) -> Value {
    Value::List(list.iter().map(|n| Value::Number(n.to_string())).collect())
}

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

/// With one digit after the point.
fn tenths(number: f64) -> Value {
    Value::Number(format!("{number:.1}"))
}

fn milliseconds(time: Duration) -> Value {
    tenths(time.as_secs_f64() * 1000.0)
}

impl Probe {
    fn new(options: &Options) -> Result<Probe> {
        let size = stty(&["size"])?;
        let size = size.trim().split_once(' ');
        let size =
            size.and_then(|(rows, columns)| Some((rows.parse().ok()?, columns.parse().ok()?)));
        let (rows, columns) = size.ok_or("no size of the terminal")?;
        Ok(Probe {
            terminal: Terminal::new(),
            columns,
            rows,
            out: options.out.clone(),
            results: vec![],
            failed: vec![],
        })
    }

    fn run(&mut self, options: &Options) -> Result<()> {
        self.note("size", numbers(&[self.columns, self.rows]));
        let variable = |name| env::var(name).map_or(Value::Null, Value::Text);
        self.expect("TERM", variable("TERM"), text("xterm-256color"));
        self.note("LANG", variable("LANG"));
        // The server may not let it in.
        self.note("COLORTERM", variable("COLORTERM"));
        type Step = fn(&mut Probe, &Options) -> Result<()>;
        let steps: [(&str, Step); 6] = [
            ("cursor", Probe::positions),
            ("latency", Probe::latency),
            ("output", Probe::output),
            ("colours", Probe::colours),
            ("idle", Probe::idle),
            ("typing", Probe::typing),
        ];
        for (name, step) in steps {
            if let Err(Failed(why)) = step(self, options) {
                self.failed.push(format!("{name}: {why}"));
            }
            self.save(false)?;
        }
        let mut shown = String::from("\x1b[0m\x1b[2J\x1b[H");
        for (name, value) in &self.results {
            let _ = write!(shown, "{name}: {}\r\n", value.to_json());
        }
        let result = match &self.failed[..] {
            [] => "all checks passed".into(),
            failed => failed.join("\r\n"),
        };
        let _ = write!(shown, "\r\n{result}\r\n");
        self.terminal.write(shown.as_bytes())?;
        self.terminal.cursor()?;
        self.save(true)
    }

    /// After each step, so that a lost connection leaves what there was.
    fn save(&self, done: bool) -> Result<()> {
        let failed = self.failed.iter().map(|why| text(why)).collect();
        let first = [
            ("done".to_string(), Value::Bool(done)),
            ("failed".to_string(), Value::List(failed)),
        ];
        let line = |(name, value): &(String, Value)| {
            format!(" {}: {}", text(name).to_json(), value.to_json())
        };
        let lines: Vec<_> = first.iter().chain(&self.results).map(line).collect();
        let new = self.out.with_extension("new");
        at(
            &new,
            fs::write(&new, format!("{{\n{}\n}}\n", lines.join(",\n"))),
        )?;
        at(&self.out, fs::rename(&new, &self.out))
    }

    fn note(&mut self, what: &str, value: Value) {
        self.results.push((what.into(), value));
    }

    fn expect(&mut self, what: &str, got: Value, want: Value) {
        if got != want {
            let (got, want) = (got.to_json(), want.to_json());
            self.failed.push(format!("{what}: {got} instead of {want}"));
        }
        self.note(what, got);
    }

    fn positions(&mut self, _: &Options) -> Result<()> {
        self.terminal.write(b"\x1b[2J\x1b[999;999H")?;
        let last = self.terminal.cursor()?;
        self.expect(
            "last cell",
            numbers(&last),
            numbers(&[self.rows, self.columns]),
        );
        self.terminal.write(b"\x1b[10;20H")?;
        let moved = self.terminal.cursor()?;
        self.expect("cursor moved", numbers(&moved), numbers(&[10, 20]));
        self.terminal.write("\r\x1b[1mąЖλ─".as_bytes())?;
        let after = self.terminal.cursor()?;
        self.expect("cursor after UTF-8", numbers(&after), numbers(&[10, 5]));
        self.terminal.write(b"\x1b[0m\x1b[c")?;
        let [attributes, _] = self.terminal.answer("\x1b\\[\\?([\\d;]+)c")?;
        self.note("device attributes", Value::Text(attributes));
        Ok(())
    }

    /// There and back, through SSH, the terminal's parser and SSH again.
    fn latency(&mut self, _: &Options) -> Result<()> {
        let mut times = vec![];
        self.terminal.write(b"\x1b[H")?;
        for _ in 0..100 {
            let start = Instant::now();
            self.terminal.cursor()?;
            times.push(start.elapsed());
            thread::sleep(Duration::from_millis(13));
        }
        times.sort_unstable();
        let median = (times[49] + times[50]) / 2;
        let both = [milliseconds(median), milliseconds(times[99])];
        self.note("answer ms median, max", Value::List(both.into()));
        Ok(())
    }

    fn output(&mut self, _: &Options) -> Result<()> {
        let line: String = (0..78)
            .map(|i| char::from(33 + i))
            .chain("\r\n".chars())
            .collect();
        // More than the server's limit for one key, so keys change under load.
        self.timed("large writes", line.repeat(50).as_bytes(), 768)?;
        self.timed("small writes", &line.as_bytes()[8..], 3000)
    }

    fn timed(&mut self, what: &str, piece: &[u8], count: usize) -> Result<()> {
        let start = Instant::now();
        for _ in 0..count {
            self.terminal.write(piece)?;
        }
        self.terminal.cursor()?;
        let speed = (piece.len() * count) as f64 / 1024.0 / start.elapsed().as_secs_f64();
        self.note(
            &format!("{what} KB/s"),
            Value::Number(format!("{speed:.0}")),
        );
        Ok(())
    }

    fn colours(&mut self, _: &Options) -> Result<()> {
        // How long a page takes depends on where in the terminal's frames it arrives, so a few
        // pages say little.
        const PAGES: u32 = 150;
        let page = |n: u32| {
            let mut page = String::new();
            for y in 0..self.rows {
                let _ = write!(page, "\x1b[{};1H", y + 1);
                for x in (0..self.columns.saturating_sub(3)).step_by(4) {
                    let letter = char::from(b'A' + ((x + n) % 26) as u8);
                    let _ = write!(page, "\x1b[48;5;{}m{letter}   ", (x / 4 + y + n) % 256);
                }
            }
            page
        };
        let pages: Vec<String> = (0..PAGES).map(page).collect();
        let start = Instant::now();
        for page in pages {
            self.terminal.write(page.as_bytes())?;
            self.terminal.cursor()?;
        }
        let speed = f64::from(PAGES) / start.elapsed().as_secs_f64();
        self.note("full pages/s", tenths(speed));
        self.terminal.write(b"\x1b[0m")
    }

    fn idle(&mut self, options: &Options) -> Result<()> {
        let seconds = options.idle.as_secs();
        let text = format!("\x1b[2J\x1b[HNothing happens for {seconds} s ...\r\n");
        self.terminal.write(text.as_bytes())?;
        thread::sleep(options.idle);
        let start = Instant::now();
        self.terminal.cursor()?;
        self.note("answer after a pause ms", milliseconds(start.elapsed()));
        Ok(())
    }

    fn typing(&mut self, options: &Options) -> Result<()> {
        if options.typing.is_zero() {
            return Ok(());
        }
        for want in LINES {
            let seconds = options.typing.as_secs();
            let ask = format!("\r\nType this and press Enter ({seconds} s):\r\n{want}\r\n");
            self.terminal.write(ask.as_bytes())?;
            let end = Instant::now() + options.typing;
            let mut typed = vec![];
            while !typed.ends_with(b"\r") {
                let Some(data) = self.terminal.read(end)? else {
                    break;
                };
                data.iter().for_each(|byte| type_byte(&mut typed, *byte));
                let shown = [b"\r\x1b[K", without_return(&typed)].concat();
                self.terminal.write(&shown)?;
            }
            let got = String::from_utf8_lossy(without_return(&typed));
            let what = format!("typed '{want}'");
            if got.is_empty() {
                self.note(&what, text("nothing"));
            } else {
                self.expect(&what, text(&got), text(want));
            }
        }
        Ok(())
    }
}

fn without_return(typed: &[u8]) -> &[u8] {
    typed.strip_suffix(b"\r").unwrap_or(typed)
}

/// Backspace takes away the last letter, also one of several bytes.
fn type_byte(typed: &mut Vec<u8>, byte: u8) {
    if byte != 0x7f {
        typed.push(byte);
        return;
    }
    let mut whole = String::from_utf8_lossy(typed).replace('\u{fffd}', "");
    whole.pop();
    *typed = whole.into();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backspace_and_letters() {
        let mut typed = vec![];
        for byte in "aж\u{7f}ї\u{7f}\u{7f}\u{7f}bż".bytes() {
            type_byte(&mut typed, byte);
        }
        assert_eq!(typed, "bż".as_bytes());
    }
}
