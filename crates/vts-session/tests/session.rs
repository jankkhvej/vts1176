//! What the user sees and types, with the small SSH server of vts-sunset's
//! tests on the other side.

#![expect(
    clippy::disallowed_methods,
    reason = "a seed makes the test repeatable"
)]
#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

#[path = "../../vts-sunset/tests/common/mod.rs"]
mod common;
mod watch;

use std::sync::Arc;

use common::Server;
use sunset::Runner;
use sunset::packets::*;
use sunset::sshwire::BinString;
use vts_core::screen::Screen;
use vts_core::strings::Locale;
use vts_crypto::SigningKey;
use vts_crypto::bcrypt::Bcrypt;
use vts_files::{Done, Error, Job, Outcome};
use vts_session::key_file::{self, Lock};
use vts_session::known_hosts::{FILE, Found, add, forget, look_up, name};
use vts_session::{Session, Step, Trouble, fingerprint};
use watch::left_by;

struct User {
    session: Session,
    server: Server,
    screen: String,
    log: String,
    slow: usize,
    /// The file of known hosts, if there is one.
    file: Option<Vec<u8>>,
    /// What reading and saving end with.
    no_read: Option<Error>,
    no_save: Option<Error>,
    jobs: Vec<&'static str>,
    /// The file of the user's key, what reading it ends with, and how often it was read.
    key_file: Option<Vec<u8>>,
    no_key: Option<Error>,
    key_reads: usize,
    /// The card takes its time.
    late: bool,
}

impl User {
    fn new(locale: Locale, key: Option<SigningKey>) -> Self {
        let mut session = Session::new(locale, "user", ("host", 22), (128, 48), key.map(Arc::new));
        session.connecting();
        let mut user = User {
            session,
            server: Server::new(),
            screen: String::new(),
            log: String::new(),
            slow: 0,
            file: None,
            no_read: None,
            no_save: None,
            jobs: vec![],
            key_file: None,
            no_key: None,
            key_reads: 0,
            late: false,
        };
        user.connect();
        user
    }

    fn connect(&mut self) {
        self.server.start();
        self.session.connected(Runner::from_seed(&[4; 32]));
    }

    /// What the SD card does with a job.
    fn card(&mut self, job: Job) -> Outcome {
        match job {
            Job::Read { path } if path == key_file::FILE => {
                self.key_reads += 1;
                match (self.no_key, &self.key_file) {
                    (Some(e), _) => Err(e),
                    (None, Some(file)) => Ok(Done::Read(file.clone().into())),
                    (None, None) => Err(Error::NO_FILE),
                }
            }
            Job::Read { path } => {
                assert_eq!(path, FILE);
                self.jobs.push("read");
                match self.no_read {
                    Some(e) => Err(e),
                    None => self
                        .file
                        .clone()
                        .map(|f| Done::Read(f.into()))
                        .ok_or(Error::NO_FILE),
                }
            }
            Job::Save {
                path,
                bytes,
                keep_old,
            } => {
                if let Some(e) = self.no_save {
                    return Err(e);
                }
                assert!(path == FILE && keep_old);
                self.jobs.push("save");
                self.file = Some(bytes.to_vec());
                Ok(Done::Saved)
            }
        }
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
            // A packet can end inside a character.
            self.screen += &String::from_utf8_lossy(&text);
            self.log += &self.session.take_log();
            moved |= !output.is_empty() || n > 0 || !text.is_empty();
            if !self.late
                && let Some(job) = self.session.take_job()
            {
                assert!(self.session.take_job().is_none());
                let outcome = self.card(job);
                self.session.job_done(outcome);
                moved = true;
            }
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

/// A host that asks for ever is one that collects passwords.
#[test]
fn three_passwords_at_most() {
    let s = Locale::EnUs.strings();
    let mut user = User::new(Locale::EnUs, None);
    user.run();
    user.types("y");
    for _ in 0..2 {
        assert!(user.types("wrong\r").ends_with("Password for user@host: "));
    }
    let text = user.types("wrong\r");
    assert!(text.contains(s.wrong_password) && text.contains(s.login_refused));
    assert!(!text.contains("Password for"));
    assert!(user.session.is_ended());
    // The host was told.
    assert_eq!(user.server.got.last().unwrap()[0], 1);

    // The next connection has three of its own.
    user.types("\r");
    assert!(user.session.take_reconnect());
    user.server = Server::new();
    user.connect();
    user.run();
    user.types("wrong\r");
    user.types("wrong\r");
    user.types("right\r");
    user.sees("$ ");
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
    assert!(has(b"\0\0\0\x09COLORTERM\0\0\0\x09truecolor"));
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
        user.sees("Cancelled.\r\nEnter: connect again\r\nPrint Screen: settings and SSH key\r\n");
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
    user.jobs.clear();
    user.run();
    assert_eq!(user.screen, "Password for user@host: ");
    assert_eq!(user.jobs, ["read"]);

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
    user.sees("known_hosts, line 1.");
    user.sees(&print);
    assert_eq!(user.server.kexes, 0);
}

/// The settings have changed while the session was there.
#[test]
fn another_host_and_language() {
    let mut user = with_card(None);
    user.no_save = Some(Error::NO_CARD);
    user.run();
    user.types("y");
    user.sees("Password for user@host: ");
    user.session.set_locale(Locale::PlPl);
    user.screen.clear();
    user.session.trouble(Trouble::Lost);
    user.types("\r");
    user.sees("Enter: ");
    user.sees(Locale::PlPl.strings().connection_lost);
    assert!(user.session.take_reconnect());
    // Only another user: the key of the host was accepted already.
    let mut again = |port| {
        user.session.set_host("me", ("host", port));
        user.screen.clear();
        user.session.connecting();
        user.server = Server::new();
        user.server.user = "me";
        user.connect();
        user.run();
        let screen = user.screen.clone();
        user.session.trouble(Trouble::Lost);
        user.types("\r");
        assert!(user.session.take_reconnect());
        screen
    };
    let screen = again(22);
    assert!(
        screen.contains("me@host") && !screen.contains("SHA256"),
        "{screen}"
    );
    // Another port is another host.
    assert!(again(2222).contains("SHA256"));
}

fn with_card(file: Option<&[u8]>) -> User {
    let mut user = User::new(Locale::EnUs, None);
    user.file = file.map(Vec::from);
    user
}

/// The line for a host key as `ssh` writes it.
fn line(name: &str, key: &[u8; 32]) -> String {
    let mut file = vec![];
    assert!(add(&mut file, name, key));
    String::from_utf8(file).unwrap()
}

#[test]
fn the_host_key_is_kept_on_the_card() {
    let mut user = with_card(None);
    user.run();
    assert!(!user.screen.contains("known_hosts"), "{}", user.screen);
    assert_eq!(user.types("y"), "Y\r\nPassword for user@host: ");
    assert_eq!(user.jobs, ["read", "read", "save"]);
    let host = *user.server.host.public();
    assert_eq!(user.file.clone().unwrap(), line("host", &host).as_bytes());
    // After the next start nobody asks.
    let file = user.file.take();
    let mut user = with_card(file.as_deref());
    user.run();
    user.sees("Connecting to host...\r\nPassword for user@host: ");
    assert!(user.log.contains("host key known"));
    assert_eq!(user.jobs, ["read"]);
}

#[test]
fn what_is_in_the_file_stays() {
    let other = line("other", &[1; 32]);
    let mut user = with_card(Some(other.trim_end().as_bytes()));
    user.run();
    user.types("y");
    let host = line("host", user.server.host.public());
    assert_eq!(user.file.unwrap(), (other + &host).as_bytes());
}

#[test]
fn a_changed_key_in_the_file() {
    let old = line("x", &[1; 32]) + &line("host", &[1; 32]);
    let mut user = with_card(Some(old.as_bytes()));
    user.run();
    user.sees("WARNING: the key of this host has changed!");
    user.sees(&fingerprint(user.server.host.public()));
    user.sees("\r\nknown_hosts, line 2.\r\nIf you know why it changed: press Print Screen");
    assert!(user.session.is_ended() && user.server.kexes == 0);
    // Yes is no answer here.
    user.types("y");
    assert!(user.session.is_ended() && user.jobs == ["read"]);
    // The line was deleted on a computer; no need to switch off.
    user.file = Some(line("x", &[1; 32]).into());
    user.types("\r");
    assert!(user.session.take_reconnect());
    user.server = Server::new();
    user.connect();
    user.run();
    user.sees("Is it the right one?");
}

#[test]
fn forgetting_a_host() {
    let key = [1; 32];
    // `add` takes no patterns.
    let of = |names: &str, key| line("NAMES", key).replace("NAMES", names);
    let stay = [
        "# host ssh-ed25519 AAAA\n".to_string(),
        line("other", &key),
        "host ssh-rsa AAAA\n".to_string(),
        of("@revoked host", &key),
        "\n nonsense\n".to_string(),
        line("[host]:2222", &key),
    ];
    let go = [
        line("host", &key),
        of("HOST,more", &[2; 32]),
        of("h*", &[3; 32]),
    ];
    let mut file = String::new();
    for (i, line) in stay.iter().enumerate() {
        file += line;
        file += go.get(i).map_or("", |l| l);
    }
    // The last line has no end.
    let mut bytes = (file + line("host", &key).trim_end()).into_bytes();
    assert!(forget(&mut bytes, "host"));
    assert_eq!(String::from_utf8(bytes.clone()).unwrap(), stay.concat());
    assert!(!forget(&mut bytes, "host"));
    assert_eq!(bytes, stay.concat().as_bytes());
    assert!(!forget(&mut vec![], "host"));
}

#[test]
fn a_revoked_key() {
    let mut user = with_card(None);
    let good = line("host", user.server.host.public());
    let revoked = good.replace("host", "@revoked *");
    user.file = Some((good + &revoked).into());
    user.run();
    user.sees("marked as revoked");
    user.sees("known_hosts, line 2.");
    assert_eq!(user.server.kexes, 0);
}

#[test]
fn without_a_card() {
    let mut user = with_card(None);
    user.no_read = Some(Error::NO_CARD);
    user.run();
    user.sees("known_hosts: there is no SD card.\r\nThis host is not known yet.");
    user.types("y");
    user.sees("was switched off: there is no SD card.\r\nPassword");
    // Not asked again, and not told again.
    let again = |user: &mut User| {
        user.session.trouble(Trouble::Lost);
        user.types("\r");
        assert!(user.session.take_reconnect());
        user.server = Server::new();
        user.connect();
        user.screen.clear();
        user.jobs.clear();
        user.run();
    };
    again(&mut user);
    assert_eq!(user.screen, "Password for user@host: ");
    // Another key is refused as well.
    user.session.trouble(Trouble::Lost);
    user.types("\r");
    assert!(user.session.take_reconnect());
    user.server = Server::new();
    user.server.host = SigningKey::from_seed(&[9; 32]);
    user.connect();
    user.run();
    user.sees("choose \"Forget the key of the host\", then connect again.");
    assert_eq!(user.server.kexes, 0);
    // The user makes the terminal forget the first one.
    user.session.forget_host_key();
    let mut other = user;
    other.types("\r");
    assert!(other.session.take_reconnect());
    other.server = Server::new();
    other.server.host = SigningKey::from_seed(&[9; 32]);
    other.connect();
    other.run();
    other.sees("Is it the right one?");
    other.types("n");
    let mut user = with_card(None);
    user.no_read = Some(Error::NO_CARD);
    user.run();
    user.types("y");
    // A card at last: the key gets there without a question.
    user.no_read = None;
    again(&mut user);
    assert_eq!(user.screen, "Password for user@host: ");
    assert_eq!(user.jobs, ["read", "save"]);
    let host = *user.server.host.public();
    let file = user.file.replace(vec![]).unwrap();
    assert_eq!(look_up(&file, "host", &host), Found::Known);
    // From now on only the card counts: the line was deleted.
    again(&mut user);
    user.sees("Is it the right one?");
}

#[test]
fn the_card_is_full() {
    let mut user = with_card(None);
    user.no_save = Some(Error::TooLarge);
    user.run();
    user.types("y");
    user.sees("was switched off: the file is too large.\r\nPassword");
}

#[test]
fn another_card_before_the_answer() {
    let mut user = with_card(None);
    user.run();
    let other = line("other", &[1; 32]);
    user.file = Some(other.clone().into());
    user.types("y");
    assert!(user.file.as_ref().unwrap().starts_with(other.as_bytes()));
    // This one knows the host by another key.
    let mut user = with_card(None);
    user.run();
    user.file = Some(line("host", &[1; 32]).into());
    user.types("y");
    user.sees("WARNING");
    assert!(user.session.is_ended() && user.server.kexes == 0);
}

#[test]
fn an_outcome_that_comes_too_late() {
    let mut user = with_card(None);
    user.late = true;
    user.run();
    // Keys do not count before there is a question.
    user.types("y");
    let job = user.session.take_job().unwrap();
    user.types("\u{3}");
    user.sees("Cancelled.");
    user.types("\r");
    assert!(user.session.take_reconnect());
    user.server = Server::new();
    user.server.host = SigningKey::from_seed(&[9; 32]);
    user.connect();
    user.run();
    // The new connection waits for its own job.
    assert!(user.session.take_job().is_none());
    user.screen.clear();
    let outcome = user.card(job);
    user.session.job_done(outcome);
    user.run();
    assert_eq!(user.screen, "");
    let job = user.session.take_job().unwrap();
    let outcome = user.card(job);
    user.session.job_done(outcome);
    user.run();
    user.sees(&fingerprint(user.server.host.public()));
    // One that nobody has taken is forgotten.
    let mut user = with_card(None);
    user.late = true;
    user.run();
    user.types("\u{3}");
    assert!(user.session.take_job().is_none());
}

#[test]
fn another_port() {
    let mut session = Session::new(Locale::EnUs, "user", ("host", 2222), (80, 24), None);
    let mut server = Server::new();
    server.start();
    session.connected(Runner::from_seed(&[4; 32]));
    let mut saved = None;
    for _ in 0..100 {
        let output = session.output().to_vec();
        session.consume_output(output.len());
        server.input(&output);
        let n = session.input(&server.out);
        server.out.drain(..n);
        session.step();
        session.typed(b"y");
        match session.take_job() {
            Some(Job::Read { .. }) => session.job_done(Err(Error::NO_FILE)),
            Some(Job::Save { bytes, .. }) => saved = Some(bytes.to_vec()),
            None => {}
        }
    }
    let want = line("[host]:2222", server.host.public());
    assert_eq!(saved.unwrap(), want.as_bytes());
}

#[test]
fn names_in_the_file() {
    assert_eq!(name("host", 22), "host");
    assert_eq!(name("fe80::1", 2222), "[fe80::1]:2222");
    let key = [7; 32];
    let text = line("host", &key);
    // From `ssh-keyscan`-like tools: the blob of 32 bytes of 7.
    assert_eq!(
        text,
        "host ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcH\n"
    );
    let rest = text.strip_prefix("host").unwrap().trim_end();
    for (names, host, found) in [
        ("host", "host", true),
        ("HOST", "host", true),
        ("host", "hosts", false),
        ("hosts", "host", false),
        ("a,host,b", "host", true),
        ("h*", "host", true),
        ("*st", "host", true),
        ("*s*t*", "host", true),
        ("h?st", "host", true),
        ("host?", "host", false),
        ("*a*", "host", false),
        ("*.example.org", "a.b.example.org", true),
        ("*ab", "aab", true),
        ("*", "host", true),
        ("*,!host", "host", false),
        ("!other", "host", false),
        ("[host]:2222", "[host]:2222", true),
        ("host", "[host]:2222", false),
        (
            "|1|JfKTdBh7rNbXkVAQCRp4OQoPfmI=|USECr3SWf1JUPsms5AqfD5QfxkM=",
            "host",
            false,
        ),
        ("#host", "#host", false),
        ("@cert-authority host", "host", false),
        ("", "host", false),
    ] {
        let want = if found { Found::Known } else { Found::Nothing };
        for file in [
            format!("{names}{rest}"),
            format!("\r\n  {names} \t{rest} a comment\r\n"),
        ] {
            assert_eq!(
                look_up(file.as_bytes(), host, &key),
                want,
                "{file:?} {host}"
            );
        }
    }
    for bad in ["*", "a b", "a,b", "!a", "|1|a", "#a", "@a", "a\nb", "a?"] {
        let mut file = vec![];
        assert!(!add(&mut file, bad, &key) && file.is_empty());
    }
}

#[test]
fn several_lines_for_a_host() {
    let key = [7; 32];
    let (old, new) = (line("host", &[1; 32]), line("host", &key));
    let rsa = "host ssh-rsa AAAAB3NzaC1yc2E\nhost\nhost ssh-ed25519\n\0\u{ff}\n";
    let look = |file: String| look_up(file.as_bytes(), "host", &key);
    assert_eq!(look(String::new()), Found::Nothing);
    assert_eq!(look(rsa.into()), Found::Nothing);
    assert_eq!(look(format!("{rsa}{old}{old}")), Found::Other(5));
    // Any of them will do.
    assert_eq!(look(format!("{old}{new}{old}")), Found::Known);
    assert_eq!(look(format!("{new}@revoked {new}{new}")), Found::Revoked(2));
    assert_eq!(look(format!("@revoked {old}")), Found::Nothing);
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
    user.sees("The host says:\r\n| Hello\r\n| you?[2J? \u{fffd}\u{fffd}1m\r\nPassword");
    user.screen.clear();
    user.server.send(Disconnect {
        reason: 2,
        desc: BinString(b"too\x1b bad"),
        lang: BinString(b""),
    });
    user.run();
    user.sees("The host says:\r\n| too? bad\r\n");
}

#[test]
fn trouble_on_the_way() {
    for (trouble, text) in [
        (Trouble::NoSuchName, "Nie znaleziono adresu dla host.\r\n"),
        (Trouble::NoAnswer, "Host nie odpowiada.\r\n"),
        (Trouble::NoRandom, "Generator liczb losowych"),
        (Trouble::BadCrypto, "Kryptografia daje błędne wyniki."),
    ] {
        let mut session = Session::new(Locale::PlPl, "user", ("host", 22), (80, 24), None);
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

/// Whatever the host refuses, the user reads why, and can try again.
#[test]
fn what_the_host_refuses() {
    let s = Locale::EnUs.strings();
    let refused = Packet::ChannelOpenFailure(ChannelOpenFailure {
        num: 0,
        reason: 1,
        desc: BinString(b"too\x1b many"),
        lang: BinString(b""),
    });
    let refused = sunset::sshwire::encode(&refused).unwrap();
    let expired = [&[60][..], &[0, 0, 0, 3], b"old", &[0; 4]].concat();
    for (kind, answer, texts) in [
        (
            91,
            refused,
            ["The host says:\r\n| too? many\r\n", s.no_session],
        ),
        // The shell: its request is the only one that wants an answer.
        (99, vec![100, 0, 0, 0, 0], ["", s.no_session]),
        (52, expired, ["", s.password_expired]),
    ] {
        let mut user = User::new(Locale::EnUs, None);
        user.server.tamper = Box::new(move |p| vec![if p[0] == kind { answer.clone() } else { p }]);
        user.run();
        user.types("y");
        user.types("right\r");
        user.sees(texts[0]);
        user.sees(texts[1]);
        assert!(user.session.is_ended());
        // The host was told.
        assert_eq!(user.server.got.last().unwrap()[0], 1);
        user.types("\r");
        assert!(user.session.take_reconnect());
    }
}

#[test]
fn another_host_key_during_the_session() {
    let mut user = at_the_shell();
    user.server.host = SigningKey::from_seed(&[9; 32]);
    user.server.start_kex();
    user.screen.clear();
    user.run();
    user.sees(Locale::EnUs.strings().host_key_changed);
    assert!(user.session.is_ended());
}

#[test]
fn a_shell_ended_by_a_signal() {
    let mut user = at_the_shell();
    user.server.send(ChannelRequest {
        num: 0,
        want_reply: false,
        req: ChannelReqType::ExitSignal(ExitSignal {
            signal: "KILL",
            core: false,
            error: BinString(b""),
            lang: BinString(b""),
        }),
    });
    user.server.send(ChannelClose { num: 0 });
    user.run();
    user.sees("The session has ended.");
    assert!(user.log.contains("shell ended, signal KILL\n"));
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
fn text_that_the_terminal_types() {
    let mut user = at_the_shell();
    assert!(user.session.is_open());
    assert!(user.session.paste("ssh-ed25519 AAAA me", false));
    assert!(user.session.paste("b", true));
    user.run();
    assert_eq!(user.server.typed, b"ssh-ed25519 AAAA me\x1b[200~b\x1b[201~");
    // Nothing that presses a key by itself, and all of it or nothing.
    for text in ["a\r", "a\n", "\x1b[201~a", &"a".repeat(1025)] {
        assert!(!user.session.paste(text, false));
    }
    user.run();
    assert_eq!(user.server.typed.len(), 19 + 13);
}

/// Far more than the queue for keys holds. Keys before and after it stay in their order.
#[test]
fn a_long_text_from_the_clipboard() {
    let mut user = at_the_shell();
    let text = "0123456789żółć\n".repeat(3000);
    user.session.typed(b"a");
    assert!(user.session.paste_copied(&text, true));
    // One at a time.
    assert!(!user.session.paste_copied("x", true));
    user.session.typed(b"b");
    user.run();
    let want = format!("a\x1b[200~{}\x1b[201~b", text.replace('\n', "\r"));
    assert!(user.server.typed == want.as_bytes());
    assert!(!user.session.paste_copied("", true));
    assert!(user.session.paste_copied("x", false));
    user.run();
    assert!(user.server.typed.ends_with(b"\x1b[201~bx"));
}

/// Ctrl+C before anything has gone out: only the marks are left, and the key.
#[test]
fn a_paste_that_is_stopped() {
    let mut user = at_the_shell();
    assert!(user.session.paste_copied("rm -r x\n", true));
    user.session.typed(b"\x03");
    user.run();
    assert_eq!(user.server.typed, b"\x1b[200~\x1b[201~\x03");
}

#[test]
fn it_types_nothing_where_something_is_asked() {
    let mut user = User::new(Locale::EnUs, None);
    // The question about the host's key, then the password.
    for answer in ["y", "right\r"] {
        user.run();
        assert!(!user.session.is_open());
        assert!(!user.session.paste("y", false));
        assert!(!user.session.paste_copied("y", false));
        user.types(answer);
    }
    user.sees("$ ");
    assert!(user.session.is_open());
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

/// A user whose key is on the card, and the host knows it.
fn with_key_file(passphrase: Option<&str>) -> User {
    let seed = [5; 32];
    let salt = [7; 16];
    let mut work = Box::new(Bcrypt::idle());
    let lock = passphrase.map(|p| {
        work.start(p.as_bytes(), &salt, key_file::ROUNDS).unwrap();
        while work.step().is_none() {}
        let keys = work.step().unwrap();
        Lock { keys, salt: &salt }
    });
    let mut user = User::new(Locale::EnUs, None);
    user.key_file = Some(key_file::write(&seed, "me", 1, lock).to_vec());
    user.server.login_key = Some(*SigningKey::from_seed(&seed).public());
    user
}

/// A new connection to the same host, which is known by now.
fn again(user: &mut User) {
    let login_key = user.server.login_key;
    user.session.trouble(Trouble::Lost);
    user.types("\r");
    assert!(user.session.take_reconnect());
    user.server = Server::new();
    user.server.login_key = login_key;
    user.connect();
    user.screen.clear();
    user.run();
}

const ASKED: &str = "Passphrase (empty: log in without the key) for id_ed25519: ";

#[test]
fn a_key_from_the_card_without_a_passphrase() {
    let mut user = with_key_file(None);
    user.run();
    assert_eq!(user.key_reads, 0, "only when the host wants to know");
    assert_eq!(user.types("y"), "Y\r\n$ ");
    assert!(user.log.contains("key read"));
    again(&mut user);
    assert_eq!(user.screen, "$ ");
    assert_eq!(user.key_reads, 1);
}

/// The connection ends while the key file is being read, and the answer comes during the
/// next one.
#[test]
fn a_key_file_that_comes_too_late() {
    let mut user = with_key_file(None);
    user.late = true;
    user.run();
    let finish = |user: &mut User| {
        let job = user.session.take_job().unwrap();
        let outcome = user.card(job);
        user.session.job_done(outcome);
        user.run();
    };
    // The known hosts, once more after the answer, and the new key is saved there.
    finish(&mut user);
    user.types("y");
    finish(&mut user);
    finish(&mut user);
    let job = user.session.take_job().unwrap();
    assert_eq!(
        job,
        Job::Read {
            path: key_file::FILE.into()
        }
    );
    user.types("\u{3}");
    user.types("\r");
    assert!(user.session.take_reconnect());
    let login_key = user.server.login_key;
    user.server = Server::new();
    user.server.login_key = login_key;
    user.connect();
    user.run();
    user.screen.clear();
    let outcome = user.card(job);
    user.session.job_done(outcome);
    user.run();
    assert_eq!(user.screen, "");
    // The new connection reads both files itself.
    finish(&mut user);
    finish(&mut user);
    assert_eq!(user.screen, "$ ");
    assert_eq!(user.key_reads, 2);
}

#[test]
fn a_key_with_a_passphrase() {
    let mut user = with_key_file(Some("hasło"));
    user.run();
    assert_eq!(user.types("y"), format!("Y\r\n{ASKED}"));
    // Nothing that is typed is shown.
    assert_eq!(user.types("hasłó"), "");
    let slow = user.slow;
    let text = user.types("\r");
    assert_eq!(
        text,
        format!("\r\nUnlocking the key...\r\nThat is not the passphrase.\r\n{ASKED}")
    );
    // Spread over many frames.
    assert_eq!(user.slow - slow, 8320 / 32);
    assert_eq!(
        user.types("x\u{15}hasłą\u{7f}o\r"),
        "\r\nUnlocking the key...\r\n$ "
    );
    assert!(user.log.contains("wrong passphrase") && user.log.contains("key unlocked"));
    assert!(!user.log.contains("has"));
    // Asked once until the terminal is switched off.
    again(&mut user);
    assert_eq!(user.screen, "$ ");
    assert_eq!(user.key_reads, 1);
}

#[test]
fn a_key_that_was_made_meanwhile() {
    let mut user = User::new(Locale::EnUs, None);
    user.run();
    user.types("y");
    let key = SigningKey::from_seed(&[5; 32]);
    user.server.login_key = Some(*key.public());
    user.session.use_key(Arc::new(key));
    // This login goes on without it.
    assert_eq!(user.types("right\r"), "\r\n$ ");
    let reads = user.key_reads;
    again(&mut user);
    assert_eq!((user.screen.as_str(), user.key_reads), ("$ ", reads));
}

#[test]
fn after_the_end_only_enter_counts() {
    let mut user = at_the_shell();
    user.session.trouble(Trouble::Lost);
    user.run();
    assert_eq!(user.types("kK л\u{3}"), "");
    assert!(!user.session.take_reconnect());
    user.types("\r");
    assert!(user.session.take_reconnect());
}

#[test]
fn without_a_host() {
    let mut session = Session::new(Locale::EnUs, "", ("", 22), (80, 24), None);
    // Nothing is said about a network that nobody needs.
    assert!(session.text().is_empty() && !session.has_key());
    session.reconnect();
    assert!(!session.take_reconnect(), "it has not ended");
    session.trouble(Trouble::NoHost);
    let text = String::from_utf8(session.text().to_vec()).unwrap();
    assert!(text.starts_with("\r\nNo host is set.\r\nEnter: connect again\r\n"));
    // A host at last: the terminal connects without the user.
    session.set_host("me", ("box", 22));
    session.reconnect();
    assert!(session.take_reconnect() && !session.take_reconnect());
    session.consume_text(text.len());
    session.connecting();
    assert_eq!(session.text(), b"Connecting to box...\r\n");
}

#[test]
fn without_the_key_if_the_passphrase_is_empty() {
    let mut user = with_key_file(Some("p"));
    user.run();
    user.types("y");
    assert_eq!(user.types("\r"), "\r\nPassword for user@host: ");
    assert_eq!(user.types("right\r"), "\r\n$ ");
    // The next connection asks again.
    again(&mut user);
    assert_eq!(user.screen, ASKED);
}

#[test]
fn cancelling_while_a_key_is_unlocked() {
    // At the question, and while it is worked on.
    let mut user = with_key_file(Some("p"));
    user.run();
    user.types("y");
    user.types("p\u{3}");
    user.sees("Cancelled.");

    let mut user = with_key_file(Some("p"));
    user.run();
    user.types("y");
    user.session.typed(b"p");
    user.session.typed(b"\r");
    for _ in 0..10 {
        assert_ne!(user.session.step(), Step::Idle);
    }
    // More keys change nothing.
    user.session.typed(b"x");
    user.session.typed(b"\r");
    user.session.typed(b"\x03");
    user.run();
    user.sees("Cancelled.");
    assert!(user.session.is_ended());
    assert!(!user.log.contains("key unlocked"));
    again(&mut user);
    assert_eq!(user.screen, ASKED);
    assert!(user.types("p\r").ends_with("$ "));
}

#[test]
fn a_key_the_host_does_not_want() {
    let mut user = with_key_file(None);
    user.server.login_key = None;
    user.run();
    assert_eq!(user.types("y"), "Y\r\nPassword for user@host: ");
}

#[test]
fn a_key_file_that_cannot_be_used() {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    // Good files with one name changed.
    let changed = |passphrase, from: &[u8], to: &[u8]| {
        let file = with_key_file(passphrase).key_file.unwrap();
        let text = String::from_utf8(file).unwrap();
        let code: String = text.lines().filter(|l| !l.starts_with('-')).collect();
        let mut bytes = STANDARD.decode(code).unwrap();
        let at = bytes.windows(from.len()).position(|w| w == from).unwrap();
        bytes[at..at + from.len()].copy_from_slice(to);
        let begin = "-----BEGIN OPENSSH PRIVATE KEY-----";
        let end = "-----END OPENSSH PRIVATE KEY-----";
        format!("{begin}\n{}\n{end}\n", STANDARD.encode(bytes)).into_bytes()
    };
    let cipher = changed(Some("p"), b"chacha20", b"chacha12");
    let kind = changed(None, b"ssh-ed25519", b"ssh-ed25518");
    for (file, error, says) in [
        (
            &b"nonsense"[..],
            None,
            "id_ed25519: this is not a key, or the file is damaged.\r\n",
        ),
        (
            &kind,
            None,
            "id_ed25519: only Ed25519 keys can be used.\r\n",
        ),
        (
            &cipher,
            None,
            "id_ed25519: the key is encrypted in a way that is not supported. On a computer, run: \
             ssh-keygen -p -Z chacha20-poly1305@openssh.com -f id_ed25519\r\n",
        ),
        (
            b"",
            Some(Error::TooLarge),
            "id_ed25519: the file is too large.\r\n",
        ),
        (b"", Some(Error::NO_CARD), ""),
        (b"", Some(Error::NO_FILE), ""),
    ] {
        let mut user = with_key_file(None);
        user.key_file = Some(file.into());
        user.no_key = error;
        user.run();
        assert_eq!(
            user.types("y"),
            format!("Y\r\n{says}Password for user@host: ")
        );
    }
}

#[test]
fn typing_after_enter_does_not_change_the_passphrase() {
    let mut user = with_key_file(Some("p"));
    user.run();
    user.types("y");
    // All of it in one frame.
    for key in [&b"p"[..], b"\r", b"x", b"\x7f", b"\x7f"] {
        user.session.typed(key);
    }
    user.run();
    assert!(user.log.contains("key unlocked"));
}

/// Eight bytes of a secret, or three times the same.
fn look_for(secret: &[u8]) {
    let at = |i: usize| secret[i..i + 8].try_into().unwrap();
    let last = secret.len() - 8;
    watch::SECRETS.set([at(0), at(last / 2), at(last)]);
}

#[test]
fn no_passphrase_is_left_in_memory() {
    const PHRASE: &str = "correct horse battery";
    look_for(PHRASE.as_bytes());
    assert_eq!(left_by(|| drop(PHRASE.to_string())).1, 1, "the test works");
    let typed = |keys: &str| format!("{PHRASE}{keys}");
    // Unlocking it: wrong, given up, right.
    let mut user = with_key_file(Some(PHRASE));
    user.run();
    user.types("y");
    user.sees(ASKED);
    for keys in [typed("x\r"), typed("\u{7f}\r"), typed("\r")] {
        let (_, left) = left_by(|| user.types(&keys).len());
        assert_eq!(left, 0, "{keys:?}");
    }
    assert!(user.log.contains("key unlocked"));
}

/// A host that asks and asks and does not read.
#[test]
fn answers_leave_room_for_keys() {
    let mut user = User::new(Locale::EnUs, None);
    // Nobody is there who wants them.
    assert!(user.session.room_for_answers() >= 4096);
    user = at_the_shell();
    let mut taken = 0;
    while user.session.room_for_answers() >= 4 {
        user.session.typed(b"\x1b[0n");
        taken += 4;
    }
    assert!(taken >= 512);
    assert_eq!(user.session.dropped(), 0);
    user.session.typed(b"\x03");
    assert_eq!(user.session.dropped(), 0);
    user.run();
    assert_eq!(user.server.typed.last(), Some(&3));
    assert!(user.session.room_for_answers() >= taken);
}

/// A key is held for minutes while the host takes nothing. Its repeats do not pile up, so the
/// Ctrl+C after it has room and comes right after the first press.
#[test]
fn a_held_key_while_the_host_takes_nothing() {
    let mut user = at_the_shell();
    assert!(user.session.takes_repeats());
    user.session.typed(b"a");
    for _ in 0..30 * 300 {
        if user.session.takes_repeats() {
            user.session.typed(b"a");
        }
    }
    user.session.typed(b"\x03");
    assert_eq!(user.session.dropped(), 0);
    user.run();
    assert_eq!(user.server.typed, b"a\x03");
    assert!(user.session.takes_repeats());
}

/// Every row of it is marked, also where a long line goes on, and the question that is
/// open comes again.
#[test]
fn a_banner_cannot_pass_for_a_question() {
    let mut user = User::new(Locale::EnUs, None);
    user.session.resize(20, 48);
    user.run();
    user.types("y");
    user.screen.clear();
    let text = format!("{}Password:\n\nPassphrase:", "ą ".repeat(6));
    user.server.send(UserauthBanner {
        message: BinString(text.as_bytes()),
        lang: BinString(b""),
    });
    user.run();
    assert_eq!(
        user.screen,
        "\r\nThe host says:\r\n| ą ą ą ą ą ą\r\n|  Password:\r\n| \r\n| Passphrase:\r\n\
         Password for user@host: "
    );
}

#[test]
fn login_without_key_and_password_is_told() {
    let told = Locale::EnUs.strings().no_login;
    let mut user = User::new(Locale::EnUs, None);
    // The answer to "none".
    user.server.tamper = Box::new(|p| vec![if p[0] == 51 { vec![52] } else { p }]);
    user.run();
    user.types("y");
    user.sees(told);
    assert!(user.session.is_open());
    // Not after a password or a key.
    let mut user = User::new(Locale::EnUs, None);
    user.run();
    let mut screen = user.types("y");
    screen += &user.types("right\r");
    let key = SigningKey::from_seed(&[5; 32]);
    let public = *key.public();
    let mut user = User::new(Locale::EnUs, Some(key));
    user.server.login_key = Some(public);
    user.run();
    screen += &user.types("y");
    assert!(user.session.is_open() && !screen.contains(told));
}

/// Anybody on the way can send it before the host has shown its key.
#[test]
fn a_text_from_nobody_in_particular_is_not_shown() {
    let mut user = User::new(Locale::EnUs, None);
    user.server = Server::new();
    user.server.tamper = Box::new(|p| {
        vec![match p[0] {
            20 => sunset::sshwire::encode(&Packet::Disconnect(Disconnect {
                reason: 2,
                desc: BinString(b"Forget the key of the host"),
                lang: BinString(b""),
            }))
            .unwrap(),
            _ => p,
        }]
    });
    user.connect();
    user.run();
    user.sees("The connection was lost.");
    assert!(!user.screen.contains("Forget"), "{:?}", user.screen);
}

/// The file could be read once. Later there is an error.
#[test]
fn a_checked_key_counts_without_the_file() {
    let good = *Server::new().host.public();
    let mut user = with_card(Some(line("host", &good).as_bytes()));
    user.run();
    user.sees("Password for user@host: ");
    let mut again = |seed: Option<[u8; 32]>, forget: bool| {
        user.session.trouble(Trouble::Lost);
        user.types("\r");
        assert!(user.session.take_reconnect());
        if forget {
            user.session.forget_host_key();
        }
        user.no_read = Some(Error::TooLarge);
        user.server = Server::new();
        if let Some(seed) = seed {
            user.server.host = SigningKey::from_seed(&seed);
        }
        user.connect();
        user.screen.clear();
        user.run();
        user.screen.clone()
    };
    assert_eq!(again(None, false), "Password for user@host: ");
    assert!(again(Some([9; 32]), false).contains("WARNING"));
    assert!(again(Some([9; 32]), true).contains("Is it the right one?"));
}

/// The last character does not fit: it is left out as a whole.
#[test]
fn a_password_is_not_cut_in_a_character() {
    let mut user = User::new(Locale::EnUs, None);
    user.run();
    user.types("y");
    user.types(&("a".repeat(255) + "ą\r"));
    let sent = |p: &Vec<u8>| p.windows(255).any(|w| w == [b'a'; 255]);
    assert!(user.server.got.iter().any(sent));
}

/// The host's last message comes in our colours, not in those of the session.
#[test]
fn the_last_message_of_the_host_is_plain_text() {
    let mut user = at_the_shell();
    user.server.send_text(b"work\x1b[8m");
    user.server.send(Disconnect {
        reason: 2,
        desc: BinString(b"bye"),
        lang: BinString(b""),
    });
    user.screen.clear();
    user.run();
    let at = |text| user.screen.find(text).unwrap();
    assert!(at("work") < at("\x1b[?1049l") && at("\x1b[?1049l") < at("| bye"));
}

/// Whatever a session leaves behind, our messages can be read.
#[test]
fn messages_after_a_session_can_be_read() {
    for left in [
        "",
        "\x1b)0\x0e",
        "\x1b(0",
        "\x1b]10;#000000\x07\x1b]11;#000000\x07",
        "\x1b]4;7;#000000\x07",
        "\x1b[8m\x1b[?6h",
        "\x1b[20h\x1b[?40h",
    ] {
        let mut user = at_the_shell();
        user.server.send_text(left.as_bytes());
        user.screen.clear();
        user.run();
        user.session.trouble(Trouble::Lost);
        user.run();
        user.screen += std::str::from_utf8(user.session.text()).unwrap();
        let mut terminal = vts_term::Alacritty::new(80, 10, (8, 16));
        terminal.feed(user.screen.as_bytes());
        let cells: Vec<_> = (0..10)
            .flat_map(|row| (0..80).map(move |col| (col, row)))
            .map(|(col, row)| terminal.cell(col, row))
            .filter(|cell| cell.ch != ' ')
            .collect();
        let shown: String = cells.iter().map(|cell| cell.ch).collect();
        assert!(shown.contains("Theconnectionwaslost."), "{left:?}: {shown}");
        assert!(cells.iter().all(|cell| cell.fg != cell.bg), "{left:?}");
        // Nor does the next session get modes that change Return or clear the screen.
        assert!(!terminal.key_modes().newline, "{left:?}");
        terminal.feed(b"\x1b[?40$p");
        let mut answer = [0; 16];
        let n = terminal.take_reply(&mut answer);
        assert_eq!(&answer[..n], b"\x1b[?40;2$y", "{left:?}");
    }
}

/// The keys of a connection do not stay in memory until the next one.
#[test]
fn a_connection_is_forgotten_after_its_last_message() {
    let mut user = at_the_shell();
    user.session.trouble(Trouble::Lost);
    user.run();
    assert!(user.session.output().is_empty());
    assert!(!user.session.has_connection());
    // With a message for the host it waits until that is taken.
    let mut user = at_the_shell();
    user.server.send(ChannelClose { num: 0 });
    while user.session.step() != Step::Ended {
        let n = user.session.input(&user.server.out);
        user.server.out.drain(..n);
    }
    let len = user.session.output().len();
    assert!(len > 0 && user.session.has_connection());
    user.session.consume_output(len);
    assert!(!user.session.has_connection());
}

/// A connection that was lost with bytes still to send does not stay in memory.
#[test]
fn a_lost_connection_is_forgotten() {
    let lost = || {
        let mut user = at_the_shell();
        user.session.typed(b"x");
        user.session.step();
        assert!(!user.session.output().is_empty());
        user.session.trouble(Trouble::Lost);
        assert!(user.session.has_connection());
        user
    };
    // With the next connection.
    let mut user = lost();
    user.session.reconnect();
    assert!(user.session.take_reconnect());
    assert!(!user.session.has_connection());
    // And when the socket is gone.
    let mut user = lost();
    user.session.closed();
    assert!(!user.session.has_connection());
    // A session that is not over keeps its connection.
    let mut user = at_the_shell();
    user.session.closed();
    assert!(user.session.has_connection());
}
