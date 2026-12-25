//! An SSH server for tests of the kernel: OpenSSH's `sshd`, started by hand for each
//! connection, with keys made for the run and removed after it.
//!
//! It lets in one key, whose seed goes to the kernel on its command line. Whoever logs in
//! gets a small script, not a shell.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::command::{run, text};
use crate::temp::TempDir;
use crate::{Failed, Result, at};

/// Writes down the terminal's size, `LANG`, `TERM` and `COLORTERM`, sends more than a window of
/// text, waits for a typed line and ends with status 7. `{out}` is the file for `Sshd::result`.
pub const SCRIPT: &str = r#"#!/bin/sh
printf '%s %s %s ' "$LANG" "$TERM" "$COLORTERM" > "{out}.new"
stty size | tr '\n' ' ' >> "{out}.new"
i=0
while [ $i -lt 1500 ]; do
    echo "$i: more than the 64 KB that may be sent before they are read ........"
    i=$((i + 1))
done
read line
printf '%s' "$line" >> "{out}.new"
mv "{out}.new" "{out}"
exit 7
"#;

/// A running server.
pub struct Sshd {
    /// Who can log in.
    pub user: String,
    /// The secret part of the key that may log in.
    pub seed: [u8; 32],
    /// Of the host's key, as `ssh-keygen -l` shows it.
    pub fingerprint: String,
    /// Where it listens.
    pub port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Dropped last, when nobody uses it any more.
    dir: TempDir,
}

/// Takes a connection; the directory has the server's files.
type Connected = Box<dyn Fn(TcpStream, &Path) -> Result<Option<Child>> + Send>;

/// What the server is to be like.
pub struct Setup<'a> {
    /// A shell script for whoever logs in; `{out}` in it is the file for `Sshd::result`.
    pub script: &'a str,
    /// Where it listens; port 0 is a free one.
    pub address: SocketAddr,
    /// The key file that may log in; a new key if there is none.
    pub key: Option<&'a Path>,
    /// More lines for `sshd_config`.
    pub config: &'a str,
    /// What to do with each connection.
    pub connected: Connected,
}

impl Sshd {
    /// On a free port of the loopback interface.
    pub fn new(script: &str) -> Result<Sshd> {
        Sshd::on(script, 0)
    }

    /// On this port of the loopback interface.
    pub fn on(script: &str, port: u16) -> Result<Sshd> {
        Sshd::with(Setup {
            script,
            address: (Ipv4Addr::LOCALHOST, port).into(),
            key: None,
            config: "",
            connected: Box::new(|connection, dir| start(connection, dir).map(Some)),
        })
    }

    /// With all that can be chosen.
    pub fn with(setup: Setup<'_>) -> Result<Sshd> {
        let dir = TempDir::new()?;
        let host_key = dir.join("host_key");
        make_key(&host_key)?;
        let shown = text("ssh-keygen", &[Path::new("-lf"), &host_key])?;
        let fingerprint = shown
            .split(' ')
            .nth(1)
            .ok_or("ssh-keygen shows no fingerprint")?;

        let new = dir.join("key");
        let key = setup.key.unwrap_or(&new);
        if setup.key.is_none() {
            make_key(&new)?;
        }
        let (seed, _) = secret_of(key)?;
        fs::write(dir.join("keys"), public_of(key)? + "\n")?;

        let session = dir.join("session.sh");
        let script = setup
            .script
            .replace("{out}", &dir.join("out").display().to_string());
        private(&session, 0o700, script.as_bytes())?;
        let config = format!(
            r#"
HostKey "{}"
AuthorizedKeysFile "{}"
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
PidFile none
AcceptEnv LANG COLORTERM
AllowTcpForwarding no
ForceCommand "{}"
{}"#,
            host_key.display(),
            dir.join("keys").display(),
            session.display(),
            setup.config,
        );
        fs::write(dir.join("config"), config)?;

        let listener = TcpListener::bind(setup.address)?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (stop, dir) = (Arc::clone(&stop), dir.path().to_path_buf());
            thread::spawn(move || serve(&listener, &dir, &stop, &setup.connected))
        };
        Ok(Sshd {
            user: text("id", &["-un"])?,
            seed,
            fingerprint: fingerprint.into(),
            port,
            stop,
            thread: Some(thread),
            dir,
        })
    }

    /// A file next to the server's own, such as `out` for the script's `{out}`.
    pub fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Let in this key instead: a line as in `id_ed25519.pub`.
    pub fn let_in(&self, public: &[u8]) -> Result<()> {
        Ok(fs::write(self.file("keys"), public)?)
    }

    /// What the session wrote down; empty if it did not get that far.
    pub fn result(&self) -> String {
        fs::read_to_string(self.file("out")).unwrap_or_default()
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // It has no result, and a panic there was printed.
            let _ = thread.join();
        }
    }
}

/// Take connections until the end.
fn serve(listener: &TcpListener, dir: &Path, stop: &AtomicBool, connected: &Connected) {
    let mut children = vec![];
    while !stop.load(Ordering::Relaxed) {
        match listener
            .accept()
            .map(|(connection, _)| connected(connection, dir))
        {
            Ok(Ok(child)) => children.extend(child),
            Ok(Err(Failed(why))) => eprintln!("sshd: {why}"),
            // Nobody there.
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    }
    for mut child in children {
        // An error means that it has ended by itself.
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Start `sshd` for a connection.
pub fn start(connection: TcpStream, dir: &Path) -> Result<Child> {
    connection.set_nonblocking(false)?;
    let connection = OwnedFd::from(connection);
    let mut command = Command::new("/usr/sbin/sshd");
    command
        .arg("-i")
        .arg("-f")
        .arg(dir.join("config"))
        .arg("-E")
        .arg(dir.join("log"));
    command
        .stdin(connection.try_clone()?)
        .stdout(connection)
        .stderr(Stdio::null());
    Ok(command.spawn()?)
}

/// A new Ed25519 key without a passphrase, and its public half in `.pub`.
pub fn make_key(path: &Path) -> Result<()> {
    let options = ["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"].map(Path::new);
    run("ssh-keygen", &[&options[..], &[path]].concat()).map(drop)
}

/// The public half of a key file without a passphrase, as in `id_ed25519.pub`.
fn public_of(key: &Path) -> Result<String> {
    let options = ["-y", "-P", "", "-f"].map(Path::new);
    text("ssh-keygen", &[&options[..], &[key]].concat())
}

/// For the kernel's command line: the key that logs in.
pub fn test_key(seed: &[u8; 32]) -> String {
    format!("vts.testkey={}", hex(seed))
}

/// Two digits for each byte.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The 32 secret bytes in a key file without a passphrase, and the longest piece of the file's
/// text that is made of nothing but them.
pub fn secret_of(key: &Path) -> Result<([u8; 32], Vec<u8>)> {
    let file = at(key, fs::read_to_string(key))?;
    let lines: Vec<&str> = file
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    let plain = base64(&lines.concat()).ok_or("a key file that is not base64")?;
    let public = public_of(key)?;
    let public = public
        .split(' ')
        .nth(1)
        .and_then(base64)
        .ok_or("no public key")?;
    // The secret half comes before the last copy of the public one.
    let public = public
        .last_chunk::<32>()
        .ok_or("a public key that is too short")?;
    let place = plain
        .windows(32)
        .rposition(|w| w == public)
        .and_then(|end| end.checked_sub(32));
    let place = place.ok_or("a key file without its public key")?;
    let seed = plain[place..]
        .first_chunk()
        .ok_or("a key file that is too short")?;
    // Four characters are three bytes.
    let (first, last) = (place.div_ceil(3) * 4, (place + 32) / 3 * 4);
    let mut start = 0;
    let mut longest = "";
    for line in lines {
        let place = |at: usize| at.saturating_sub(start).min(line.len());
        let piece = &line[place(first)..place(last)];
        if piece.len() > longest.len() {
            longest = piece;
        }
        start += line.len();
    }
    Ok((*seed, longest.into()))
}

/// Write a file with these permissions from the start.
pub fn private(path: &Path, mode: u32, contents: &[u8]) -> Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path);
    at(path, file.and_then(|mut file| file.write_all(contents)))
}

/// The bytes of a text in base64.
fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = vec![];
    let (mut bits, mut count) = (0_u32, 0);
    for c in text.trim_end_matches('=').bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        // Up to six bits wait from before.
        bits = (bits << 6 | u32::from(value)) & 0xfff;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_as_in_rfc_4648() {
        for (text, bytes) in [
            ("", ""),
            ("Zg==", "f"),
            ("Zm8=", "fo"),
            ("Zm9v", "foo"),
            ("Zm9vYmFy", "foobar"),
        ] {
            assert_eq!(base64(text).unwrap(), bytes.as_bytes());
        }
        assert_eq!(base64("+/+/").unwrap(), [0xfb, 0xff, 0xbf]);
        assert_eq!(base64("a b"), None);
    }

    #[test]
    fn the_secret_of_a_key() {
        let dir = TempDir::new().unwrap();
        let key = dir.join("key");
        make_key(&key).unwrap();
        let (seed, piece) = secret_of(&key).unwrap();
        // The piece is in the file, and what it stands for is in the seed.
        let file = fs::read_to_string(&key).unwrap();
        let piece = String::from_utf8(piece).unwrap();
        assert!(piece.len() >= 20 && file.contains(&piece), "{piece}");
        let bytes = base64(&piece).unwrap();
        assert!(
            seed.windows(bytes.len()).any(|w| w == bytes),
            "{seed:?} {bytes:?}"
        );
        // It is not the public half. That it is the right one shows when the kernel logs in.
        assert!(
            !fs::read(dir.join("key.pub"))
                .unwrap()
                .windows(8)
                .any(|w| seed.starts_with(w))
        );
    }
}
