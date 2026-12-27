//! A login to OpenSSH's server on this computer. It is started by the test
//! for one connection and gets it ready made, so it listens nowhere:
//!
//!     cargo test -p vts-sunset --test openssh -- --ignored
//!
//! The keys are made for each run and stay in cargo's `target` directory.

#![expect(
    clippy::disallowed_methods,
    reason = "a seed makes the test repeatable"
)]

mod common;

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sunset::{Error, Event, Runner};
use vts_crypto::SigningKey;

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let mut three = [0; 3];
        three[..chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes([0, three[0], three[1], three[2]]);
        for i in 0..4 {
            text.push(match i <= chunk.len() {
                true => DIGITS[(bits >> (18 - 6 * i)) as usize & 63] as char,
                false => '=',
            });
        }
    }
    text
}

struct Sshd {
    child: Child,
    socket: TcpStream,
    log: PathBuf,
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn sshd(name: &str, client_key: &[u8; 32], extra: &str) -> Sshd {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let host_key = dir.join("host_key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
        .arg(&host_key)
        .status();
    assert!(made.unwrap().success());
    let blob = sunset::sshwire::encode(&sunset::packets::PubKey::Ed25519(*client_key)).unwrap();
    let keys = dir.join("authorized_keys");
    std::fs::write(&keys, format!("ssh-ed25519 {} test\n", base64(&blob))).unwrap();
    let config = dir.join("sshd_config");
    let text = format!(
        "HostKey \"{}\"\nAuthorizedKeysFile \"{}\"\nStrictModes no\nUsePAM no\n\
         PasswordAuthentication no\nKbdInteractiveAuthentication no\nPidFile none\n\
         AcceptEnv LANG\nLogLevel DEBUG1\n{extra}\n",
        host_key.display(),
        keys.display()
    );
    std::fs::write(&config, text).unwrap();
    let log = dir.join("log");
    // Not a pipe: macOS wants to know the client's address for a session.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let socket = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (theirs, from) = listener.accept().unwrap();
    assert_eq!(from, socket.local_addr().unwrap());
    let theirs: std::os::fd::OwnedFd = theirs.into();
    let child = Command::new("/usr/sbin/sshd")
        .args(["-i", "-f"])
        .arg(&config)
        .arg("-E")
        .arg(&log)
        .stdin(Stdio::from(theirs.try_clone().unwrap()))
        .stdout(Stdio::from(theirs))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    socket.set_nonblocking(true).unwrap();
    Sshd { child, socket, log }
}

/// Runs until `done` says so.
fn talk(
    runner: &mut Runner,
    server: &mut Sshd,
    key: &Arc<SigningKey>,
    seen: &mut Vec<String>,
    screen: &mut Vec<u8>,
    mut done: impl FnMut(&mut Runner, &[String], &[u8]) -> bool,
) -> Result<(), Error> {
    let start = Instant::now();
    let user = std::env::var("USER").unwrap();
    let mut input: Vec<u8> = vec![];
    loop {
        let event = runner.progress()?;
        let idle = event == Event::None;
        if !matches!(event, Event::None | Event::Again) {
            seen.push(format!("{event:?}"));
        }
        match event {
            Event::HostKey(&key) => runner.accept_host_key(&key)?,
            Event::Username => runner.username(&user)?,
            Event::Key => runner.key(Some(key.clone()))?,
            Event::Authenticated => runner.open_session()?,
            Event::SessionOpened => {
                runner.pty("xterm-256color", 101, 37)?;
                runner.env("LANG", "pl_PL.UTF-8")?;
                runner.shell()?;
            }
            _ => {}
        }
        screen.extend(runner.data());
        runner.consume_data(usize::MAX);
        if done(runner, seen, screen) {
            return Ok(());
        }
        match server.socket.write(runner.output()) {
            Ok(n) => runner.consume_output(n),
            Err(e) => assert_eq!(e.kind(), ErrorKind::WouldBlock),
        }
        if input.is_empty() {
            let mut buf = [0; 8192];
            match server.socket.read(&mut buf) {
                Ok(n) => input.extend(&buf[..n]),
                Err(e) => assert_eq!(e.kind(), ErrorKind::WouldBlock),
            }
        }
        let n = runner.input(&input)?;
        input.drain(..n);
        if idle && input.is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "too slow: {seen:?} {} {}",
            screen.escape_ascii(),
            std::fs::read_to_string(&server.log).unwrap_or_default()
        );
    }
}

fn contains(text: &[u8], what: &str) -> bool {
    text.windows(what.len()).any(|w| w == what.as_bytes())
}

#[test]
#[ignore = "starts sshd"]
fn a_session() {
    let key = Arc::new(SigningKey::from_seed(&[0x55; 32]));
    // New keys after each megabyte, so that some come in the middle of data.
    let mut server = sshd("session", key.public(), "RekeyLimit 1M");
    let mut runner = Runner::from_seed(&[0x66; 32]);
    let (mut seen, mut screen) = (vec![], vec![]);
    let mut asked = 0;
    talk(
        &mut runner,
        &mut server,
        &key,
        &mut seen,
        &mut screen,
        |runner, seen, screen| {
            let commands: [&[u8]; 4] = [
                b"echo \"[$LANG $TERM]\"; stty size; stty -a | tr ' ' '\\n' | grep iutf8\r",
                b"stty size\r",
                b"head -c 6000000 /dev/zero | tr '\\0' x; echo; echo do''ne\r",
                b"exit 7\r",
            ];
            // Not all of it each time: it gets long.
            let screen = &screen[screen.len().saturating_sub(5000)..];
            let ready = match asked {
                0 => seen.iter().any(|e| e == "SessionOpened") && !screen.is_empty(),
                1 => contains(screen, "37 101") && contains(screen, "iutf8"),
                2 => contains(screen, "24 80"),
                3 => contains(screen, "\ndone"),
                _ => false,
            };
            if ready {
                if asked == 1 {
                    runner.window_change(80, 24).unwrap();
                }
                let n = runner.send_data(commands[asked]).unwrap();
                // While keys are exchanged nothing is taken; try again then.
                if n > 0 {
                    assert_eq!(n, commands[asked].len());
                    asked += 1;
                }
            }
            seen.iter().any(|e| e == "SessionClosed")
        },
    )
    .unwrap();
    assert!(contains(&screen, "[pl_PL.UTF-8 xterm-256color]"));
    assert!(!contains(&screen, "-iutf8"));
    let x = screen.iter().filter(|b| **b == b'x').count();
    assert!(x >= 6_000_000, "{x}");
    assert!(seen.contains(&"SessionExit(Status(7))".into()), "{seen:?}");
    // Three calculations for each exchange, and one signature.
    let slow = seen.iter().filter(|e| *e == "Calculated").count();
    println!("{slow} slow steps");
    assert!(slow > 12, "no new keys: {slow}");
}

#[test]
#[ignore = "starts sshd"]
fn a_key_that_is_not_known() {
    let key = Arc::new(SigningKey::from_seed(&[0x55; 32]));
    let mut server = sshd("stranger", &[7; 32], "");
    let mut runner = Runner::from_seed(&[0x66; 32]);
    let (mut seen, mut screen) = (vec![], vec![]);
    let result = talk(
        &mut runner,
        &mut server,
        &key,
        &mut seen,
        &mut screen,
        |_, seen, _| seen.iter().filter(|e| *e == "Key").count() == 2,
    );
    assert_eq!(result, Ok(()));
}
