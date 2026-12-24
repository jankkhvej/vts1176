//! An SSH host for a test of the real board, on the computer at the other end of its cable.
//!
//! The first session examines the terminal (`probe.rs`). Once that is done, connections go on
//! to this computer's own SSH server, if it runs: that is for logging in with a password, and
//! shows the other host key. The terminal must refuse that until it is switched off and on
//! again.

use std::env;
use std::fs;
use std::io;
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

use crate::command::text;
use crate::sshd::{self, Setup, Sshd};
use crate::{Result, at, probe};

/// What to test the board with.
pub struct Options {
    /// Where to listen; nowhere else.
    pub address: SocketAddr,
    /// A key file for the test, made if it is not there. Throw it away afterwards.
    pub key: PathBuf,
    /// The results of the probe, as JSON. The log of `sshd` goes next to it.
    pub out: PathBuf,
    /// For how long.
    pub time: Duration,
    /// More arguments for the probe.
    pub probe: Vec<String>,
}

/// Whether the probe ran to its end in the given time.
pub fn host(options: &Options) -> Result<bool> {
    let out = std::path::absolute(&options.out)?;
    if out.exists() {
        at(&out, fs::remove_file(&out))?;
    }
    if !options.key.exists() {
        sshd::make_key(&options.key)?;
    }
    let tool = env::current_exe()?.display().to_string();
    let probe = [
        &[tool, "probe".into(), out.display().to_string()],
        &options.probe[..],
    ]
    .concat();
    let probe: Vec<String> = probe.iter().map(|word| quoted(word)).collect();
    let connected = {
        let out = out.clone();
        move |connection, dir: &Path| connected(connection, dir, &out)
    };
    let host = Sshd::with(Setup {
        script: &format!("#!/bin/sh\nexec {}\n", probe.join(" ")),
        address: options.address,
        key: Some(&options.key),
        config: "RekeyLimit 1M\nLogLevel DEBUG1\n",
        connected: Box::new(connected),
    })?;
    println!("for cmdline.txt: {}", sshd::test_key(&host.seed));
    say(&format!(
        "listening on {}, host key {}",
        options.address, host.fingerprint
    ));
    let (start, mut shown) = (Instant::now(), String::new());
    while start.elapsed() < options.time {
        thread::sleep(Duration::from_secs(1));
        let results = fs::read_to_string(&out).unwrap_or_default();
        if results != shown {
            say(results.trim_end());
            shown = results;
        }
    }
    let log = fs::read(host.file("log")).unwrap_or_default();
    let place = out.with_extension("sshd.log");
    at(&place, fs::write(&place, log))?;
    Ok(probe::is_done(&out))
}

fn connected(connection: TcpStream, dir: &Path, out: &Path) -> Result<Option<Child>> {
    let from = connection.peer_addr()?.ip();
    if !probe::is_done(out) {
        say(&format!("connection from {from}: probe"));
        return sshd::start(connection, dir).map(Some);
    }
    say(&format!("connection from {from}: this computer's sshd"));
    let own = SocketAddr::from((Ipv4Addr::LOCALHOST, 22));
    let own = TcpStream::connect_timeout(&own, Duration::from_secs(5));
    let own = own.map_err(|e| format!("no SSH server here: {e}"))?;
    join(connection, own)?;
    Ok(None)
}

/// Pass on what comes from either side.
fn join(one: TcpStream, other: TcpStream) -> Result<()> {
    one.set_nonblocking(false)?;
    for (source, sink) in [(one.try_clone()?, other.try_clone()?), (other, one)] {
        thread::spawn(move || copy(source, sink));
    }
    Ok(())
}

/// An end or an error in one direction ends both.
fn copy(mut source: TcpStream, mut sink: TcpStream) {
    let _ = io::copy(&mut source, &mut sink);
    let _ = source.shutdown(Shutdown::Both);
    let _ = sink.shutdown(Shutdown::Both);
}

/// With the time, to compare with other logs.
fn say(what: &str) {
    let time = text("date", &["+%H:%M:%S"]).unwrap_or_default();
    println!("{time} {what}");
}

/// A word for the shell.
fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Both ends of a connection.
    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let one = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (one, listener.accept().unwrap().0)
    }

    #[test]
    fn both_directions_until_one_ends() {
        let ((mut client, one), (other, mut server)) = (pair(), pair());
        join(one, other).unwrap();
        let mut got = [0; 4];
        // Without the end that is wanted here it would wait forever.
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.write_all(b"ping").unwrap();
        server.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ping");
        server.write_all(b"pong").unwrap();
        client.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"pong");
        drop(server);
        assert_eq!(client.read(&mut got).unwrap(), 0);
    }

    #[test]
    fn words_for_the_shell() {
        let word = "it's a $HOME `x` \"y\" \\";
        let command = format!("printf %s {}", quoted(word));
        assert_eq!(text("sh", &["-c", &command]).unwrap(), word);
    }
}
