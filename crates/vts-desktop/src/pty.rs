//! A pseudo-terminal running a local shell: the desktop stand-in for the SSH
//! channel on the Pi.
//!
//! Uses the POSIX PTY calls directly, declared here instead of through a
//! crate. The constants are macOS values, taken from the SDK headers
//! (`sys/fcntl.h`, `sys/ttycom.h`, `sys/ioccom.h`, `sys/errno.h`).

use std::ffi::{CStr, OsStr, c_char, c_int, c_ulong};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

use vts_core::{Transport, TransportError};

#[cfg(not(target_os = "macos"))]
compile_error!("the PTY constants below are macOS values; add the target's own");

const O_RDWR: c_int = 0x0002;
const O_NOCTTY: c_int = 0x0002_0000;
const O_NONBLOCK: c_int = 0x0004;
const F_SETFD: c_int = 2;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const FD_CLOEXEC: c_int = 1;
/// `_IOW('t', 103, struct winsize)`
const TIOCSWINSZ: c_ulong = 0x8008_7467;
/// `_IO('t', 97)`
const TIOCSCTTY: c_ulong = 0x2000_7461;
const EIO: i32 = 5;

#[repr(C)]
struct Winsize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

unsafe extern "C" {
    fn posix_openpt(flags: c_int) -> c_int;
    fn grantpt(fd: c_int) -> c_int;
    fn unlockpt(fd: c_int) -> c_int;
    fn ptsname_r(fd: c_int, buf: *mut c_char, len: usize) -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn setsid() -> c_int;
}

/// Turn a C return value into an `io::Result`.
fn check(ret: c_int) -> io::Result<c_int> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

/// Grid and pixel size, as the shell sees them through `TIOCGWINSZ`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Size {
    pub cols: u16,
    pub rows: u16,
    pub width: u16,
    pub height: u16,
}

pub(crate) struct Pty {
    master: File,
    child: Child,
    closed: bool,
}

impl Pty {
    /// Start `shell` on a new PTY of the given size, with `env` added to
    /// the inherited environment.
    pub(crate) fn spawn(
        shell: &OsStr,
        args: &[&str],
        env: &[(&str, &str)],
        size: Size,
    ) -> io::Result<Pty> {
        // SAFETY: plain libc calls on a descriptor we own; the descriptor
        // is wrapped in a File right away, which closes it on any error.
        let master = unsafe {
            let fd = check(posix_openpt(O_RDWR | O_NOCTTY))?;
            let master = File::from_raw_fd(fd);
            check(fcntl(fd, F_SETFD, FD_CLOEXEC))?;
            check(grantpt(fd))?;
            check(unlockpt(fd))?;
            master
        };

        let mut name: [c_char; 128] = [0; 128];
        // SAFETY: `name` is valid for its full length, and ptsname_r
        // NUL-terminates on success.
        let slave_path = unsafe {
            let err = ptsname_r(master.as_raw_fd(), name.as_mut_ptr(), name.len());
            if err != 0 {
                return Err(io::Error::last_os_error());
            }
            CStr::from_ptr(name.as_ptr())
        };
        let slave = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NOCTTY)
            .open(OsStr::from_bytes(slave_path.to_bytes()))?;

        set_size(&master, size)?;

        let mut cmd = Command::new(shell);
        cmd.args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // SAFETY: runs in the child between fork and exec. setsid and
        // ioctl are async-signal-safe and allocate nothing.
        unsafe {
            cmd.pre_exec(|| {
                // New session, then make the PTY (already on stdin) its
                // controlling terminal, so job control and Ctrl+C work.
                check(setsid())?;
                let steal: c_int = 0;
                check(ioctl(0, TIOCSCTTY, steal))?;
                Ok(())
            });
        }
        let child = cmd.spawn()?;

        // SAFETY: fcntl on our own open descriptor.
        unsafe {
            let fd = master.as_raw_fd();
            let flags = check(fcntl(fd, F_GETFL))?;
            check(fcntl(fd, F_SETFL, flags | O_NONBLOCK))?;
        }

        Ok(Pty {
            master,
            child,
            closed: false,
        })
    }

    /// Tell the shell the terminal has a new size (it gets SIGWINCH).
    #[expect(dead_code, reason = "for a window that can change the grid size")]
    pub(crate) fn resize(&self, size: Size) -> io::Result<()> {
        set_size(&self.master, size)
    }

    /// Whether the shell has exited.
    pub(crate) fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }
}

fn set_size(master: &File, size: Size) -> io::Result<()> {
    let ws = Winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: size.width,
        ws_ypixel: size.height,
    };
    // SAFETY: `ws` matches `struct winsize` and lives across the call.
    check(unsafe { ioctl(master.as_raw_fd(), TIOCSWINSZ, &raw const ws) })?;
    Ok(())
}

impl Transport for Pty {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError> {
        if self.closed {
            return Err(TransportError::Closed);
        }
        match self.master.read(buf) {
            // EOF, or EIO once the last slave descriptor is closed: the
            // shell is gone.
            Ok(0) => self.close(),
            Ok(n) => Ok(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(0),
            Err(e) if e.raw_os_error() == Some(EIO) => self.close(),
            Err(_) => self.close(),
        }
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError> {
        if self.closed {
            return Err(TransportError::Closed);
        }
        match self.master.write(data) {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(0),
            Err(_) => self.close(),
        }
    }
}

impl Pty {
    fn close(&mut self) -> Result<usize, TransportError> {
        self.closed = true;
        Err(TransportError::Closed)
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // Closing the master hangs up the shell; reap it if it has gone.
        let _ = self.child.try_wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Read until the shell closes the PTY, or fail after a few seconds.
    fn read_all(pty: &mut Pty) -> String {
        let mut out = Vec::new();
        let mut buf = [0u8; 1024];
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match pty.read(&mut buf) {
                Ok(0) => std::thread::sleep(Duration::from_millis(5)),
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(TransportError::Closed) => return String::from_utf8_lossy(&out).into_owned(),
            }
        }
        panic!(
            "shell did not exit; output so far: {:?}",
            String::from_utf8_lossy(&out)
        );
    }

    #[test]
    fn runs_a_shell_with_size_and_input() {
        let size = Size {
            cols: 97,
            rows: 31,
            width: 0,
            height: 0,
        };
        let script = "read line; echo \"got:$line\"; stty size; tty -s && echo tty-ok";
        let mut pty = Pty::spawn(OsStr::new("/bin/sh"), &["-c", script], &[], size).expect("spawn");
        assert_eq!(pty.write(b"hello\r").expect("write"), 6);
        let out = read_all(&mut pty);
        assert!(out.contains("got:hello"), "{out:?}");
        assert!(out.contains("31 97"), "{out:?}");
        assert!(out.contains("tty-ok"), "{out:?}");
        assert_eq!(pty.read(&mut [0; 8]), Err(TransportError::Closed));
    }
}
