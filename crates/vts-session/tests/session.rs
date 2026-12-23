//! What the user sees and types, with the small SSH server of vts-sunset's
//! tests on the other side.

#[path = "../../vts-sunset/tests/common/mod.rs"]
mod common;
mod watch;

use std::sync::Arc;

use common::Server;
use sunset::Runner;
use sunset::packets::*;
use sunset::sshwire::BinString;
use vts_core::strings::Locale;
use vts_crypto::SigningKey;
use vts_crypto::bcrypt::Bcrypt;
use vts_crypto::random::Random;
use vts_files::{Done, Error, Job, Outcome};
use vts_session::key_file::{self, KeyFile, Lock};
use vts_session::known_hosts::{FILE, Found, add, forget, look_up, name};
use vts_session::{Session, Step, Trouble, fingerprint};
use watch::left_by;

/// A generator that is ready, always with the same numbers.
fn random() -> Random {
    random_from(1)
}

fn random_from(start: u32) -> Random {
    let mut random = Random::new();
    let mut n = start;
    let word = || {
        n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        Some(n ^ n >> 16)
    };
    let mut word = word;
    while random.poll(0, &mut word).is_none() {}
    random
}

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
    public_file: String,
    no_public: Option<Error>,
    random: Random,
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
            public_file: String::new(),
            no_public: None,
            random: random(),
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
                if path == key_file::FILE {
                    assert!(keep_old);
                    self.key_file = Some(bytes.to_vec());
                    return Ok(Done::Saved);
                }
                if path == key_file::PUBLIC_FILE {
                    assert!(!keep_old);
                    self.public_file = String::from_utf8(bytes.to_vec()).unwrap();
                    return self.no_public.map_or(Ok(Done::Saved), Err);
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
            let step = match self.session.is_ended() {
                true => self.session.work(&mut self.random),
                false => self.session.step(),
            };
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
        user.sees("Cancelled.\r\nEnter: connect again\r\nK: SSH key of this terminal\r\n");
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

/// A user who has given up at the password.
fn without_a_session() -> User {
    let mut user = User::new(Locale::EnUs, None);
    user.run();
    user.types("y");
    user.types("\u{3}");
    user.sees("Enter: connect again\r\nK: SSH key of this terminal\r\n");
    user
}

const NEW: &str = "\r\nPassphrase for a new key (empty: none): ";
const AGAIN: &str = "\r\nThe same passphrase again: ";
const MAKING: &str = "\r\nMaking the key...\r\n";
const SAVED: &str = "The key was saved on the SD card. Add this line to ~/.ssh/authorized_keys on the \
                     host; it is also in the file id_ed25519.pub:\r\n";
const EXISTS: &str = "\r\nThere is a key on the SD card. This line belongs in ~/.ssh/authorized_keys \
                      on the host:\r\n";
const MORE: &str = "Enter: connect again\r\nK: SSH key of this terminal\r\n";

fn public_of(line: &str) -> [u8; 32] {
    use base64::Engine;
    let code = line.split(' ').nth(1).unwrap();
    let blob = base64::engine::general_purpose::STANDARD
        .decode(code)
        .unwrap();
    blob[blob.len() - 32..].try_into().unwrap()
}

#[test]
fn making_a_key_with_a_passphrase() {
    let mut user = without_a_session();
    assert_eq!(user.types("k"), NEW);
    // Nothing of it is shown.
    assert_eq!(user.types("hasłą\u{7f}o"), "");
    assert_eq!(user.types("\r"), AGAIN);
    let slow = user.slow;
    let text = user.types("hasło\r");
    let line = user.public_file.trim_end().to_string();
    assert!(line.starts_with("ssh-ed25519 ") && line.ends_with(" vts1176"));
    assert_eq!(text, format!("{MAKING}{SAVED}{line}\r\n{MORE}"));
    // Spread over many frames.
    assert_eq!(user.slow - slow, 8320 / 32);
    assert!(user.log.contains("key saved") && !user.log.contains("has"));

    // The salt is random.
    let salt_of = |user: &User| match key_file::read(user.key_file.as_deref().unwrap()) {
        Ok(KeyFile::Locked(locked)) => locked.salt_and_rounds().0.to_vec(),
        _ => panic!("not locked"),
    };
    let salt = salt_of(&user);
    assert!(salt.len() == 16 && salt != [0; 16]);
    let mut other = without_a_session();
    other.random = random_from(2);
    other.types("k");
    other.types("hasło\r");
    other.types("hasło\r");
    assert_ne!(salt_of(&other), salt);

    // It is in use at once. No passphrase is asked for.
    user.server.login_key = Some(public_of(&line));
    again(&mut user);
    assert_eq!(user.screen, "$ ");
    // After switching off and on it is on the card.
    let (file, known) = (user.key_file.take(), user.file.take());
    let mut user = User::new(Locale::EnUs, None);
    (user.key_file, user.file) = (file, known);
    user.server.login_key = Some(public_of(&line));
    user.run();
    user.sees(ASKED);
    assert!(user.types("hasło\r").ends_with("$ "));
    // K shows the key that is there and changes nothing.
    let file = user.key_file.clone();
    user.session.trouble(Trouble::Lost);
    user.run();
    assert_eq!(user.types("K"), format!("{EXISTS}{line}\r\n{MORE}"));
    assert_eq!(user.key_file, file);
}

#[test]
fn making_a_key_without_a_passphrase() {
    let mut user = without_a_session();
    user.types("k");
    let question = "\r\nWithout a passphrase anyone who has the SD card can log in with the key. \
                    Make it like that? (Y/N) ";
    assert_eq!(user.types("\r"), question);
    // Only a clear answer counts; no leads back.
    assert_eq!(user.types("x\r"), "");
    assert_eq!(user.types("n"), format!("N{NEW}"));
    assert_eq!(user.types("\r"), question);
    assert!(user.key_file.is_none());
    let text = user.types("y");
    let line = user.public_file.trim_end().to_string();
    assert_eq!(text, format!("Y{MAKING}{SAVED}{line}\r\n{MORE}"));
    let Ok(KeyFile::Open(key)) = key_file::read(user.key_file.as_deref().unwrap()) else {
        panic!("not open")
    };
    assert_eq!(*key.public(), public_of(&line));
    // Two keys are never the same.
    let mut other = without_a_session();
    other.random = random_from(2);
    other.types("k");
    other.types("\r");
    other.types("y");
    assert_ne!(other.public_file, user.public_file);
    // One of the open kind is shown as well.
    assert_eq!(user.types("л"), format!("{EXISTS}{line}\r\n{MORE}"));
}

#[test]
fn a_passphrase_typed_wrong_the_second_time() {
    let mut user = without_a_session();
    user.types("k");
    user.types("one\r");
    let text = user.types("onE\r");
    assert_eq!(text, format!("\r\nThese were not the same.{NEW}"));
    user.types("two\r");
    assert!(user.types("two\r").contains(SAVED));
}

#[test]
fn giving_up_a_new_key() {
    let over = format!("\r\nCancelled.\r\n{MORE}");
    for keys in ["k", "kab", "kab\r", "kab\ra", "k\r"] {
        let mut user = without_a_session();
        user.types(keys);
        assert_eq!(user.types("\u{3}"), over, "{keys:?}");
        assert!(user.key_file.is_none());
        // Enter connects again.
        assert_eq!(user.types("\r"), "");
        assert!(user.session.take_reconnect());
    }
    // While it is made.
    let mut user = without_a_session();
    user.types("ka\r");
    user.session.typed(b"a");
    user.session.typed(b"\r");
    for _ in 0..10 {
        assert_ne!(user.session.work(&mut user.random), Step::Idle);
    }
    // Enter and letters do nothing now.
    user.session.typed(b"\r");
    user.session.typed(b"k");
    user.session.typed(b"\x03");
    user.run();
    user.sees("Cancelled.");
    assert!(user.key_file.is_none());
    assert!(!user.session.take_reconnect());
}

#[test]
fn a_new_key_that_cannot_be_saved() {
    let mut user = without_a_session();
    user.no_save = Some(Error::TooLarge);
    user.types("k");
    user.types("a\r");
    let text = user.types("a\r");
    let why = "The key was not saved: the file is too large.\r\n";
    assert_eq!(text, format!("{MAKING}{why}{MORE}"));
    // It is not used either: the terminal looks at the card again.
    let reads = user.key_reads;
    again(&mut user);
    assert_eq!(user.key_reads, reads + 1);
    assert_eq!(user.screen, "Password for user@host: ");

    // Only the public part.
    let mut user = without_a_session();
    user.no_public = Some(Error::TooLarge);
    user.types("k");
    user.types("a\r");
    let text = user.types("a\r");
    let why = "id_ed25519.pub: the file is too large.\r\n";
    assert!(text.starts_with(&format!("{MAKING}{why}{SAVED}ssh-ed25519 ")));
    assert!(user.key_file.is_some());
}

#[test]
fn no_new_key_if_the_card_cannot_be_read_or_has_a_file() {
    for (error, file, says) in [
        (Some(Error::NO_CARD), None, "there is no SD card."),
        (
            None,
            Some(b"nonsense".to_vec()),
            "this is not a key, or the file is damaged.",
        ),
    ] {
        let mut user = without_a_session();
        user.no_key = error;
        user.key_file = file.clone();
        assert_eq!(user.types("k"), format!("\r\nid_ed25519: {says}\r\n{MORE}"));
        assert_eq!(user.key_file, file);
    }
}

#[test]
fn a_new_key_waits_for_random_numbers() {
    for keys in ["ka\ra\r", "k\ry"] {
        let mut user = without_a_session();
        user.random = Random::new();
        let slow = user.slow;
        user.types(keys);
        assert!(user.key_file.is_none());
        // Not even the salt can be made.
        assert_eq!(user.slow, slow);
        assert_eq!(user.session.work(&mut user.random), Step::Idle);
        user.random = random();
        user.screen.clear();
        user.run();
        user.sees(SAVED);
    }
}

#[test]
fn keys_do_not_count_while_a_new_key_is_saved() {
    let mut user = without_a_session();
    user.types("k");
    user.types("\r");
    user.late = true;
    user.types("y");
    let job = user.session.take_job().unwrap();
    assert_eq!(user.types("\u{3}\rk"), "");
    let outcome = user.card(job);
    user.session.job_done(outcome);
    user.late = false;
    user.run();
    user.sees(SAVED);
}

#[test]
fn after_enter_there_is_only_the_new_connection() {
    let mut user = without_a_session();
    let reads = user.key_reads;
    assert_eq!(user.types("\rk"), "");
    assert_eq!(user.key_reads, reads);
    assert!(user.session.take_reconnect());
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

    // Making a key: typed twice, the second time wrong, given up at each place.
    let mut user = without_a_session();
    let twice = typed("\r") + &typed("\r");
    for keys in [
        typed("\u{3}"),
        typed("\u{7f}\u{7f}\u{3}"),
        typed(&("\u{7f}".repeat(PHRASE.len()) + "\u{3}")),
        typed("\u{15}\u{3}"),
        typed("\r\u{3}"),
        typed("\r") + &typed("\u{3}"),
        typed("\r") + &typed("x\r\u{3}"),
    ] {
        let (_, left) = left_by(|| {
            user.types("k");
            user.types(&keys);
        });
        assert_eq!(left, 0, "{keys:?}");
        assert!(user.key_file.is_none());
    }
    let (_, left) = left_by(|| {
        user.types("k");
        user.types(&twice);
    });
    assert!(user.key_file.is_some());
    assert_eq!(left, 0);

    // Unlocking it: wrong, given up, right.
    let (file, known) = (user.key_file.take(), user.file.take());
    let mut user = User::new(Locale::EnUs, None);
    (user.key_file, user.file) = (file, known);
    user.run();
    user.sees(ASKED);
    for keys in [typed("x\r"), typed("\u{7f}\r"), typed("\r")] {
        let (_, left) = left_by(|| user.types(&keys).len());
        assert_eq!(left, 0, "{keys:?}");
    }
    assert!(user.log.contains("key unlocked"));
}

#[test]
fn no_new_key_is_left_in_memory() {
    // The numbers are the same each time, so the first run tells the key.
    let seed_of = |user: &User| {
        let file = String::from_utf8(user.key_file.clone().unwrap()).unwrap();
        let code: String = file.lines().filter(|l| !l.starts_with('-')).collect();
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(code)
            .unwrap();
        let public = public_of(&user.public_file);
        let at = bytes.windows(32).rposition(|w| w == public).unwrap();
        bytes[at - 32..at].to_vec()
    };
    let make = || {
        let mut user = without_a_session();
        user.types("k");
        user.types("\r");
        user
    };
    let mut user = make();
    user.types("y");
    let seed = seed_of(&user);
    look_for(&seed);
    assert_eq!(left_by(|| drop(seed.clone())).1, 1, "the test works");

    let mut user = make();
    assert_eq!(left_by(|| user.types("y").len()).1, 0);
    assert_eq!(seed_of(&user), seed);
}
