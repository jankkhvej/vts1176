//! Boot `kernel.img` in QEMU's Raspberry Pi 1 (`raspi1ap`) with a kernel command line.
//!
//! That machine starts at address 0 with `-bios` and has no firmware to write the command
//! line. So this loads a branch to 0x8000 at address 0, and an ATAG list with the command
//! line at 0x100, where the kernel looks when r2 is 0, as on the real board.
//!
//! The command line always has `vts.watchdog=off`: QEMU (11.1) resets the machine as soon as
//! the watchdog is armed instead of after its time.

use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::temp::TempDir;
use crate::{Failed, Result, at, root};

const ALWAYS: &str = "vts.watchdog=off";
const PROGRAM: &str = "qemu-system-arm";

/// Where `scripts/build-kernel.sh` puts the kernel.
pub fn default_image() -> PathBuf {
    root().join("target/kernel.img")
}

/// The kernel of a release: `scripts/build-kernel.sh release`.
pub fn release_image() -> PathBuf {
    root().join("target/kernel-release.img")
}

/// ATAG_CORE, ATAG_CMDLINE, ATAG_NONE.
fn atags(cmdline: &str) -> Vec<u8> {
    let mut text = cmdline.as_bytes().to_vec();
    text.push(0);
    text.resize(text.len().next_multiple_of(4), 0);
    let words = |words: &[u32]| {
        words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let length = 2 + text.len() as u32 / 4;
    [
        words(&[5, 0x5441_0001, 0, 0, 0, length, 0x5441_0009]),
        text,
        words(&[0, 0]),
    ]
    .concat()
}

/// QEMU with the kernel and its command line, for which `dir` gets a file.
fn qemu(image: &Path, cmdline: &str, dir: &TempDir) -> Result<Command> {
    let tags = dir.join("atags.bin");
    at(
        &tags,
        fs::write(&tags, atags(&format!("{cmdline} {ALWAYS}"))),
    )?;
    let mut command = Command::new(PROGRAM);
    command.args(["-M", "raspi1ap", "-bios"]).arg(image);
    // b 0x8000
    command.args(["-device", "loader,data=0xea001ffe,data-len=4,addr=0x0"]);
    command.args([
        "-device",
        &format!("loader,file={},addr=0x100,force-raw=on", tags.display()),
    ]);
    Ok(command)
}

/// With the serial console on this terminal; Ctrl-A X quits.
pub fn interactive(image: &Path, cmdline: &str, options: &[String]) -> Result<ExitStatus> {
    let dir = TempDir::new()?;
    let status = qemu(image, cmdline, &dir)?
        .arg("-nographic")
        .args(options)
        .status();
    status.map_err(|e| Failed(format!("{PROGRAM}: {e}")))
}

/// A boot without a window that ends by itself.
pub struct Boot {
    cmdline: String,
    until: String,
    time: Duration,
    options: Vec<String>,
    steps: Vec<(String, String)>,
}

impl Boot {
    /// It ends when `until` appears on the console, or after 15 seconds.
    pub fn new(cmdline: impl Into<String>, until: &str) -> Boot {
        Boot {
            cmdline: cmdline.into(),
            until: until.into(),
            time: Duration::from_secs(15),
            options: vec![],
            steps: vec![],
        }
    }

    /// How long to wait, in place of 15 seconds.
    pub fn seconds(mut self, seconds: u64) -> Boot {
        self.time = Duration::from_secs(seconds);
        self
    }

    /// More options for QEMU.
    pub fn with(mut self, options: &[&str]) -> Boot {
        self.options.extend(options.iter().map(ToString::to_string));
        self
    }

    /// Once the text appears on the console, after the place where the last step's text was,
    /// the command goes to QEMU's monitor, for example `sendkey a`.
    pub fn on(mut self, text: &str, command: impl Into<String>) -> Boot {
        self.steps.push((text.into(), command.into()));
        self
    }

    /// A step that only waits for its text.
    pub fn wait(self, text: &str) -> Boot {
        self.on(text, "")
    }

    /// The text of the console. That the time was up is not an error: what is missing in the
    /// text shows it.
    pub fn run(&self, image: &Path) -> Result<String> {
        let dir = TempDir::new()?;
        let deadline = Instant::now() + self.time;
        // The monitor connects to us, so there is no socket to wait for.
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let monitor = format!("tcp:{}", server.local_addr()?);
        let (reader, writer) = io::pipe()?;
        let mut command = qemu(image, &self.cmdline, &dir)?;
        command.args(&self.options);
        command.args(["-display", "none", "-serial", "stdio", "-monitor", &monitor]);
        command
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        let child = command
            .spawn()
            .map_err(|e| Failed(format!("{PROGRAM}: {e}")))?;
        // It holds the writing end of the pipe.
        drop(command);
        let mut running = Running(child);
        let console = listen(reader);
        let monitor = running.monitor(&server, deadline)?;
        let out = match monitor {
            Some(monitor) => self.watch(&console, monitor, deadline)?,
            // It ended at once, and has said why.
            None => console.iter().flatten().collect(),
        };
        drop(running);
        Ok(String::from_utf8_lossy(&out).replace("\r\n", "\n"))
    }

    fn watch(
        &self,
        console: &Receiver<Vec<u8>>,
        mut monitor: TcpStream,
        deadline: Instant,
    ) -> Result<Vec<u8>> {
        let mut out = vec![];
        let mut steps = self.steps.iter();
        let mut next = steps.next();
        let mut seen = 0;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match console.recv_timeout(left) {
                Ok(piece) => {
                    let new = out.len();
                    out.extend(piece);
                    while let Some((text, command)) = next
                        && let Some(end) = end_of(&out, text, seen)
                    {
                        seen = end;
                        next = steps.next();
                        // It may just have ended, by an earlier command.
                        if !command.is_empty() && writeln!(monitor, "{command}").is_err() {
                            break;
                        }
                    }
                    // The text may have begun in the piece before.
                    if end_of(&out, &self.until, new.saturating_sub(self.until.len())).is_some() {
                        return Ok(out);
                    }
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return Ok(out),
            }
        }
    }
}

/// Where a text ends, looked for from a place on.
fn end_of(out: &[u8], text: &str, from: usize) -> Option<usize> {
    let mut places = out[from..].windows(text.len().max(1));
    places
        .position(|w| w == text.as_bytes())
        .map(|at| from + at + text.len())
}

/// The output in pieces, until QEMU ends.
fn listen(mut reader: io::PipeReader) -> Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(length @ 1..) = reader.read(&mut buffer) {
            if sender.send(buffer[..length].to_vec()).is_err() {
                break;
            }
        }
    });
    receiver
}

/// QEMU, which ends with this value.
struct Running(Child);

impl Running {
    /// The connection from its monitor, or `None` if it has ended before.
    fn monitor(&mut self, server: &TcpListener, deadline: Instant) -> Result<Option<TcpStream>> {
        server.set_nonblocking(true)?;
        loop {
            match server.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false)?;
                    return Ok(Some(stream));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
            if self.0.try_wait()?.is_some() {
                return Ok(None);
            }
            if Instant::now() > deadline {
                return Err("QEMU's monitor did not connect".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // An error means that it has ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_of_tags() {
        let core = [
            5, 0, 0, 0, 1, 0, 0x41, 0x54, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let end = [0; 8];
        let long = [
            4, 0, 0, 0, 9, 0, 0x41, 0x54, b'a', b'b', b'c', b'd', 0, 0, 0, 0,
        ];
        assert_eq!(atags("abcd"), [&core[..], &long, &end].concat());
        let short = [3, 0, 0, 0, 9, 0, 0x41, 0x54, b'a', b'b', b'c', 0];
        assert_eq!(atags("abc"), [&core[..], &short, &end].concat());
    }

    #[test]
    fn place_of_a_text() {
        assert_eq!(end_of(b"one two one", "one", 0), Some(3));
        assert_eq!(end_of(b"one two one", "one", 1), Some(11));
        assert_eq!(end_of(b"one two one", "one", 9), None);
        assert_eq!(end_of(b"on", "one", 0), None);
        assert_eq!(end_of(b"", "one", 0), None);
    }
}
