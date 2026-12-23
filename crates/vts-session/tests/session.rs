//! What the user sees and types, with the small SSH server of vts-sunset's
//! tests on the other side.

#[path = "../../vts-sunset/tests/common/mod.rs"]
mod common;

use std::sync::Arc;

use common::Server;
use sunset::Runner;
use sunset::packets::*;
use sunset::sshwire::BinString;
use vts_core::strings::Locale;
use vts_crypto::SigningKey;
use vts_session::{Session, Step, Trouble, fingerprint};

struct User {
    session: Session,
    server: Server,
    screen: String,
    log: String,
    slow: usize,
}

impl User {
    fn new(locale: Locale, key: Option<SigningKey>) -> Self {
        let mut session = Session::new(locale, "user", "host", (128, 48), key.map(Arc::new));
        session.connecting();
        let mut user = User {
            session,
            server: Server::new(),
            screen: String::new(),
            log: String::new(),
            slow: 0,
        };
        user.connect();
        user
    }

    fn connect(&mut self) {
        self.server.start();
        self.session.connected(Runner::from_seed(&[4; 32]));
    }

    /// Until both sides are at rest.
    fn run(&mut self) {
        loop {
            let step = self.session.step();
            self.slow += usize::from(step == Step::Slow);
            let mut moved = step != Step::Idle;
            let output = self.session.output().to_vec();
            self.session.consume_output(output.len());
            self.server.input(&output);
            let n = self.session.input(&self.server.out);
            self.server.out.drain(..n);
            let text = self.session.text().to_vec();
            self.session.consume_text(text.len());
            self.screen += std::str::from_utf8(&text).unwrap();
            self.log += &self.session.take_log();
            moved |= !output.is_empty() || n > 0 || !text.is_empty();
            if !moved {
                return;
            }
        }
    }

    /// Type key by key and see what the screen says to it.
    fn types(&mut self, keys: &str) -> String {
        self.screen.clear();
        for key in keys.chars() {
            self.session.typed(key.to_string().as_bytes());
            self.run();
        }
        self.screen.clone()
    }

    #[track_caller]
    fn sees(&self, text: &str) {
        assert!(self.screen.contains(text), "{text:?} in {:?}", self.screen);
    }
}

fn at_the_shell() -> User {
    let mut user = User::new(Locale::EnUs, None);
    user.run();
    user.types("y");
    user.types("right\r");
    user.sees("$ ");
    user
}

#[test]
fn the_first_login() {
    let mut user = User::new(Locale::EnUs, None);
    user.run();
    user.sees("Connecting to host...\r\n");
    let print = fingerprint(user.server.host.public());
    user.sees(&format!("ssh-ed25519 {print}\r\nIs it the right one?"));
    // Other keys do nothing.
    assert_eq!(user.types("x \r"), "");
    assert!(user.server.got.is_empty());
    assert_eq!(user.types("y"), "Y\r\nPassword for user@host: ");
    // Nothing that is typed is shown or logged, nor how long it is.
    assert_eq!(user.types("wrong"), "");
    let text = user.types("\r");
    assert_eq!(
        text,
        "\r\nThe host did not accept that.\r\nPassword for user@host: "
    );
    assert_eq!(user.types("x\u{15}rightą\u{7f}\r"), "\r\n$ ");
    assert_eq!(user.types("ls\r"), "ls\r");
    assert_eq!(user.server.typed, b"ls\r");
    assert!(!user.log.contains("right") && !user.log.contains("wrong"));
    assert!(user.log.contains(&print) && user.log.contains("session open"));
    // One slow step per frame: three for the keys.
    assert_eq!(user.slow, 3);
}

#[test]
fn the_fingerprint_is_the_one_of_openssh() {
    // `ssh-keygen -l` for a key of 32 bytes of 7.
    assert_eq!(
        fingerprint(&[7; 32]),
        "SHA256:gNSIRW+2Iyiuvsdp/bgjy38bvWHw6wQm3tuoXrl3WjQ"
    );
}

#[test]
fn login_with_a_key() {
    let key = SigningKey::from_seed(&[5; 32]);
    let public = *key.public();
    let mut user = User::new(Locale::PlPl, Some(key));
    user.server.login_key = Some(public);
    user.run();
    user.types("Y");
    user.sees("$ ");
    // The locale goes with it, and the size.
    let has = |what: &[u8]| {
        user.server
            .got
            .iter()
            .any(|p| p.windows(what.len()).any(|w| w == what))
    };
    assert!(has(b"\0\0\0\x04LANG\0\0\0\x0bpl_PL.UTF-8"));
    assert!(has(b"xterm-256color\0\0\0\x80\0\0\0\x30"));
}

#[test]
fn every_language_and_the_ukrainian_layout() {
    for (locale, text) in [
        (Locale::EnGb, "Password for"),
        (Locale::UkUa, "Пароль для"),
        (Locale::PlPl, "Hasło dla"),
    ] {
        let mut user = User::new(locale, None);
        user.run();
        user.types("н");
        user.sees(text);
    }
}

#[test]
fn saying_no() {
    for key in ["n", "N", "т", "\u{3}", "\u{1b}"] {
        let mut user = User::new(Locale::EnUs, None);
        user.run();
        user.types(key);
        user.sees("Cancelled.\r\nEnter: connect again\r\n");
        assert_eq!(user.server.kexes, 0);
        assert!(user.session.is_ended());
    }
    // At the password as well.
    let mut user = User::new(Locale::EnUs, None);
    user.run();
    user.types("y");
    user.types("abc\u{3}");
    user.sees("Cancelled.");
    // The host was told.
    assert_eq!(user.server.got.last().unwrap()[0], 1);
}

#[test]
fn connecting_again() {
    let mut user = at_the_shell();
    assert!(!user.session.take_reconnect());
    user.server.send(ChannelRequest {
        num: 0,
        want_reply: false,
        req: ChannelReqType::ExitStatus(ExitStatus { status: 0 }),
    });
    user.server.send_text(b"logout");
    user.server.send(ChannelClose { num: 0 });
    user.screen.clear();
    user.run();
    assert!(user.screen.starts_with("logout\x1b[?1049l"));
    user.sees("The session has ended.\r\nEnter: connect again\r\n");
    user.types("x");
    assert!(!user.session.take_reconnect());
    user.types("\r");
    assert!(user.session.take_reconnect());
    assert!(!user.session.take_reconnect());

    // The host is known now.
    user.server = Server::new();
    user.connect();
    user.screen.clear();
    user.run();
    assert_eq!(user.screen, "Password for user@host: ");

    // But not with another key.
    user.session.trouble(Trouble::Lost);
    user.types("\r");
    user.sees("The connection was lost.");
    assert!(user.session.take_reconnect());
    user.server = Server::new();
    user.server.host = SigningKey::from_seed(&[9; 32]);
    let print = fingerprint(user.server.host.public());
    user.connect();
    user.screen.clear();
    user.run();
    user.sees("WARNING");
    user.sees("switch the terminal off and on again");
    user.sees(&print);
    assert_eq!(user.server.kexes, 0);
}

#[test]
fn texts_from_the_host_cannot_control_the_terminal() {
    let mut user = User::new(Locale::EnUs, None);
    user.run();
    user.server.sent_before(51, |s| {
        s.send(UserauthBanner {
            message: BinString(b"Hello\nyou\x1b[2J\x07 \xff\x9b1m\n\n"),
            lang: BinString(b""),
        });
    });
    user.types("y");
    user.sees("Hello\r\nyou?[2J? \u{fffd}\u{fffd}1m\r\nPassword");
    user.screen.clear();
    user.server.send(Disconnect {
        reason: 2,
        desc: BinString(b"too\x1b bad"),
        lang: BinString(b""),
    });
    user.run();
    user.sees("The host says: too? bad\r\n");
}

#[test]
fn trouble_on_the_way() {
    for (trouble, text) in [
        (Trouble::NoSuchName, "Nie znaleziono adresu dla host.\r\n"),
        (Trouble::NoAnswer, "Host nie odpowiada.\r\n"),
        (Trouble::NoRandom, "Generator liczb losowych"),
    ] {
        let mut session = Session::new(Locale::PlPl, "user", "host", (80, 24), None);
        session.typed(b"\r");
        session.trouble(trouble);
        // Only the first reason counts.
        session.trouble(Trouble::Lost);
        let screen = String::from_utf8(session.text().to_vec()).unwrap();
        assert!(screen.contains(text) && !screen.contains("utracone"));
        assert!(!session.take_reconnect());
        session.typed(b"\r");
        assert!(session.take_reconnect());
    }
}

#[test]
fn a_host_that_is_not_ssh() {
    let mut user = User::new(Locale::EnUs, None);
    user.server.out = b"SSH-2.0-\x01\r\n".to_vec();
    user.run();
    user.sees("The host does not offer a connection that is secure enough.");
    let mut user = at_the_shell();
    user.server.send_raw(&[52]);
    user.run();
    user.sees("because of an error: protocol error");
    assert!(user.session.is_ended());
}

#[test]
fn typing_ahead_is_limited() {
    let mut user = at_the_shell();
    for _ in 0..600 {
        user.session.typed(b"abc");
    }
    assert_eq!(user.session.dropped(), 600 - 1024 / 3);
    user.run();
    assert_eq!(user.server.typed, b"abc".repeat(1024 / 3));
}

#[test]
fn a_new_size() {
    let mut user = at_the_shell();
    user.session.resize(80, 24);
    user.run();
    let last = Packet::from_bytes(user.server.got.last().unwrap());
    let Ok(Some(Packet::ChannelRequest(r))) = last else {
        panic!("{last:?}");
    };
    assert!(matches!(
        r.req,
        ChannelReqType::WinChange(WinChange {
            cols: 80,
            rows: 24,
            ..
        })
    ));
}

/// Hosts send small packets; many of them go through between two looks at the
/// text, but not without limit.
#[test]
fn text_waits_in_a_buffer() {
    let mut user = at_the_shell();
    let line = [b'x'; 100];
    for _ in 0..600 {
        user.server.send_text(&line);
    }
    while !user.server.out.is_empty() {
        let n = user.session.input(&user.server.out);
        user.server.out.drain(..n);
        if user.session.step() == Step::Idle && n == 0 {
            break;
        }
    }
    let ready = user.session.text().len();
    assert_eq!(ready, 32 * 1024);
    // In pieces, as the parser takes them, nothing is lost.
    let mut seen = 0;
    loop {
        let n = user.session.text().len().min(4096);
        assert!(user.session.text()[..n].iter().all(|b| *b == b'x'));
        user.session.consume_text(n);
        seen += n;
        let taken = user.session.input(&user.server.out);
        user.server.out.drain(..taken);
        if user.session.step() == Step::Idle && n == 0 {
            break;
        }
    }
    assert_eq!(seen, 60_000);
}
