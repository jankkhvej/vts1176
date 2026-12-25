//! Making an SSH key in the menu, on a real terminal screen and with a card that these
//! tests play.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

mod common;
#[path = "../../vts-session/tests/watch/mod.rs"]
mod watch;

use std::collections::BTreeMap;

use vts_core::screen::Screen;
use vts_core::strings::{Locale, Strings};
use vts_crypto::bcrypt::Bcrypt;
use vts_crypto::random::Random;
use vts_crypto::{Secret, SigningKey};
use vts_files::{Done, Error, Job, Outcome};
use vts_session::BCRYPT_STEPS;
use vts_session::key_file::{self, FILE, KeyFile, PUBLIC_FILE};
use vts_setup::{Draft, Menu};
use vts_term::Alacritty;
use watch::left_by;

const ESC: &str = "\x1b";
/// All steps of the passphrase, in parts.
const PARTS: usize = 8320 / BCRYPT_STEPS;

fn s() -> &'static Strings {
    Locale::EnUs.strings()
}

struct User {
    menu: Menu,
    screen: Alacritty,
    card: BTreeMap<String, Vec<u8>>,
    /// What the card says to reading and saving a file.
    trouble: BTreeMap<String, Error>,
    random: Random,
}

impl User {
    fn sized(locale: Locale, size: (u16, u16)) -> Self {
        let file = format!("[terminal]\nlanguage = \"{}\"\n", locale.code());
        let mut user = User {
            menu: Menu::open(Draft::new(&file), size, ""),
            screen: Alacritty::new(size.0, size.1, (8, 16)),
            card: BTreeMap::from([("terminal.toml".into(), file.into())]),
            trouble: BTreeMap::new(),
            random: common::random(1),
        };
        user.jobs();
        user
    }

    /// The key's line of the menu is chosen.
    fn new() -> Self {
        let mut user = User::sized(Locale::EnUs, (80, 24));
        user.keys("\t\t\t\t");
        user
    }

    fn work(&mut self, job: Job) -> Outcome {
        match job {
            Job::Read { path } => {
                if let Some(e) = self.trouble.get(&path) {
                    return Err(*e);
                }
                let file = self.card.get(&path).ok_or(Error::NO_FILE)?;
                Ok(Done::Read(file.clone().into()))
            }
            Job::Save {
                path,
                bytes,
                keep_old,
            } => {
                if let Some(e) = self.trouble.get(&path) {
                    return Err(*e);
                }
                assert_eq!(keep_old, path != PUBLIC_FILE);
                self.card.insert(path, bytes.to_vec());
                Ok(Done::Saved)
            }
        }
    }

    fn jobs(&mut self) {
        while let Some(job) = self.menu.take_job() {
            assert!(self.menu.take_job().is_none());
            let outcome = self.work(job);
            self.menu.job_done(outcome);
        }
    }

    /// Time for all the work on a key.
    fn wait(&mut self) {
        for _ in 0..PARTS + 5 {
            self.menu.work(&mut self.random);
            self.jobs();
        }
    }

    /// Key by key, with the card but without time for a key.
    fn keys(&mut self, keys: &str) {
        for key in keys.chars() {
            self.menu.typed(key.encode_utf8(&mut [0; 4]).as_bytes());
            self.jobs();
        }
    }

    /// What is on the screen between title and message, and in the last row the cursor is.
    fn text(&mut self) -> String {
        let rows = self.rows();
        let text: Vec<_> = rows[1..rows.len() - 5].iter().map(|r| r.trim()).collect();
        text.join("\n").trim().to_owned()
    }

    fn rows(&mut self) -> Vec<String> {
        if let Some(text) = self.menu.take_text() {
            self.screen.feed(text.as_bytes());
        }
        let (cols, rows) = self.screen.size();
        let row = |r| (0..cols).map(|c| self.screen.cell(c, r).ch).collect();
        (0..rows).map(row).collect()
    }

    /// The text without its line ends, up to the key's line.
    fn says(&mut self) -> String {
        let text = self.text();
        let text = text.split("\n\n").next().unwrap_or_default();
        text.replace('\n', " ")
    }

    fn public_file(&self) -> String {
        String::from_utf8(self.card[PUBLIC_FILE].clone()).unwrap()
    }

    /// The key's line on the screen. It is in one piece there, apart from row ends.
    fn line(&mut self) -> String {
        let text = self.text();
        let (_, line) = text.split_once("\n\n").expect("no line");
        // The last space in a row does not count as text here, so none may be there.
        line.replace('\n', "")
    }
}

#[test]
fn a_failed_generator_ends_it() {
    let mut user = User::new();
    let mut broken = Random::new();
    assert!((0..100).any(|_| broken.poll(0, || Some(7)).is_some()));
    assert!(broken.has_failed());
    user.random = broken;
    user.keys("\rword\rword\r");
    assert_eq!(user.says(), s().key_making);
    user.wait();
    assert_eq!(user.says(), s().key_no_random);
    assert!(user.menu.take_key().is_none());
    assert_eq!(user.card.len(), 1);
}

#[test]
fn with_a_passphrase() {
    let mut user = User::new();
    user.keys("\r");
    assert_eq!(user.says(), s().key_new_passphrase);
    let rows = user.rows();
    assert!(rows[0].contains(s().setup.own_key) && rows[23].contains(s().setup.keys_key));
    let cursor = user.screen.cursor().expect("no cursor");
    let after = 2 + s().key_new_passphrase.chars().count() as u16 + 1;
    assert_eq!(cursor, (after, 2));
    // Nothing of it is shown, not even how long it is.
    user.keys("hasłą\u{7f}o");
    assert_eq!(user.says(), s().key_new_passphrase);
    assert_eq!(user.screen.cursor().unwrap().0, after);
    user.keys("\r");
    assert_eq!(user.says(), s().key_passphrase_again);
    user.keys("hasło\r");
    assert_eq!(user.says(), s().key_making);
    assert_eq!(user.screen.cursor(), None);
    // Spread over many frames.
    for _ in 0..PARTS {
        user.menu.work(&mut user.random);
        assert!(user.menu.take_job().is_none());
    }
    user.wait();
    assert_eq!(user.says(), s().key_saved);
    let line = user.public_file();
    assert!(line.starts_with("ssh-ed25519 ") && line.ends_with(" vts1176\n"));
    assert_eq!(user.line(), line.trim_end());

    // The terminal gets the key once, and the file is the same key.
    let key = user.menu.take_key().expect("no key");
    assert!(user.menu.take_key().is_none());
    assert_eq!(key_file::public_line(key.public(), "vts1176") + "\n", line);
    let locked = |user: &User| match key_file::read(&user.card[FILE]) {
        Ok(KeyFile::Locked(locked)) => locked,
        _ => panic!("not locked"),
    };
    let file = locked(&user);
    let (salt, rounds) = file.salt_and_rounds();
    assert!(salt.len() == 16 && salt != [0; 16]);
    let mut work = Bcrypt::<64>::idle();
    work.start("hasło".as_bytes(), salt, rounds).unwrap();
    while work.step().is_none() {}
    let keys: &Secret<64> = work.step().unwrap();
    assert_eq!(file.open(keys).unwrap().public(), key.public());

    // Enter goes back to the list, and nothing of the settings has changed.
    user.keys("\r");
    assert!(user.rows()[0].contains(s().setup.title));
    // Now the key is shown, and nothing changes.
    let card = user.card.clone();
    user.keys("\r");
    assert_eq!(
        (user.says(), user.line()),
        (s().key_exists.into(), line.trim_end().into())
    );
    user.wait();
    user.keys(ESC);
    user.keys(ESC);
    assert!(user.menu.is_closed() && user.card == card);
    assert!(user.menu.take_key().is_none() && user.menu.take_settings().is_none());

    // The salt is random.
    let mut other = User::new();
    other.random = common::random(2);
    other.keys("\rhasło\rhasło\r");
    other.wait();
    assert_ne!(locked(&other).salt_and_rounds().0, salt);
}

#[test]
fn without_a_passphrase() {
    let mut user = User::new();
    user.keys("\r\r");
    assert_eq!(user.says(), s().key_no_passphrase);
    // Only a clear answer counts; no leads back.
    user.keys("x\r");
    assert_eq!(user.says(), s().key_no_passphrase);
    user.keys("n");
    assert_eq!(user.says(), s().key_new_passphrase);
    user.keys("\r");
    user.wait();
    assert!(!user.card.contains_key(FILE));
    user.keys("y");
    assert_eq!(user.says(), s().key_making);
    user.wait();
    assert_eq!(user.says(), s().key_saved);
    let Ok(KeyFile::Open(key)) = key_file::read(&user.card[FILE]) else {
        panic!("not open")
    };
    assert_eq!(user.line(), key_file::public_line(key.public(), "vts1176"));
    // Two keys are never the same.
    let mut other = User::new();
    other.random = common::random(2);
    other.keys("\r\rн");
    other.wait();
    assert_ne!(other.public_file(), user.public_file());
    // One of the open kind is shown as well.
    user.keys("\r\r");
    assert_eq!(user.says(), s().key_exists);
}

#[test]
fn a_passphrase_typed_wrong_the_second_time() {
    let mut user = User::new();
    user.keys("\rone\ronE\r");
    let text = format!("{} {}", s().key_passphrases_differ, s().key_new_passphrase);
    assert_eq!(user.says(), text);
    // The cursor is behind the question, in the second row.
    let after = 2 + s().key_new_passphrase.chars().count() as u16 + 1;
    let cursor = user.screen.cursor().unwrap();
    assert_eq!(cursor, (after, 3));
    user.keys("two\rtwo\r");
    user.wait();
    assert_eq!(user.says(), s().key_saved);
}

#[test]
fn going_back() {
    for keys in ["\r", "\rab", "\rab\r", "\rab\ra", "\r\r", "\ra\ra\r"] {
        for back in [ESC, "\u{3}"] {
            let mut user = User::new();
            user.keys(keys);
            for _ in 0..10 {
                user.menu.work(&mut user.random);
            }
            user.keys(back);
            assert!(user.rows()[0].contains(s().setup.title), "{keys:?}");
            user.wait();
            assert!(!user.card.contains_key(FILE) && user.menu.take_key().is_none());
            // It begins anew.
            user.keys("\r");
            assert_eq!(user.says(), s().key_new_passphrase);
        }
    }
    // Enter and letters do nothing while it is made.
    let mut user = User::new();
    user.keys("\ra\ra\r\rky");
    assert_eq!(user.says(), s().key_making);
}

#[test]
fn trouble_with_the_card() {
    let mut user = User::new();
    user.keys("\ra\ra\r");
    user.trouble.insert(FILE.into(), Error::TooLarge);
    user.wait();
    let why = Error::TooLarge.text(s());
    assert_eq!(user.says(), format!("{} {why}", s().key_not_saved));
    // It is not used either.
    assert!(user.menu.take_key().is_none() && !user.card.contains_key(PUBLIC_FILE));

    // Only the public part.
    let mut user = User::new();
    user.trouble.insert(PUBLIC_FILE.into(), Error::TooLarge);
    user.keys("\ra\ra\r");
    user.wait();
    assert_eq!(
        user.says(),
        format!("{PUBLIC_FILE}: {why} {}", s().key_saved)
    );
    assert!(user.line().starts_with("ssh-ed25519 "));
    assert!(user.menu.take_key().is_some() && user.card.contains_key(FILE));

    // A key that cannot be read is not replaced.
    let mut user = User::new();
    user.card.insert(FILE.into(), b"nonsense".to_vec());
    user.keys("\r");
    assert_eq!(user.says(), format!("{FILE}: {}", s().key_damaged));
    user.wait();
    assert_eq!(user.card[FILE], b"nonsense");
    let mut user = User::new();
    user.trouble.insert(FILE.into(), Error::NO_CARD);
    user.keys("\r");
    assert_eq!(user.says(), format!("{FILE}: {}", s().card_missing));
}

#[test]
fn it_waits_for_random_numbers() {
    for keys in ["\ra\ra\r", "\r\ry"] {
        let mut user = User::new();
        user.random = Random::new();
        user.keys(keys);
        user.wait();
        assert_eq!(user.says(), s().key_making);
        assert!(!user.card.contains_key(FILE));
        user.random = common::random(1);
        user.wait();
        assert_eq!(user.says(), s().key_saved);
    }
}

#[test]
fn keys_do_not_count_while_it_is_saved() {
    let mut user = User::new();
    user.keys("\r\r");
    user.menu.typed(b"y");
    user.menu.work(&mut user.random);
    let type_all = |user: &mut User| {
        for key in ["\x03", "\r", ESC, "n"] {
            user.menu.typed(key.as_bytes());
        }
        assert_eq!(user.says(), s().key_making);
    };
    // Before the card has the job, and while it is at work, twice.
    for _ in 0..2 {
        type_all(&mut user);
        let job = user.menu.take_job().unwrap();
        type_all(&mut user);
        let outcome = user.work(job);
        user.menu.job_done(outcome);
    }
    assert_eq!(user.says(), s().key_saved);
}

/// The settings are still being read when the user asks for a key.
#[test]
fn it_waits_for_the_first_look() {
    let mut menu = Menu::open(Draft::new(""), (80, 24), "");
    let first = menu.take_job().unwrap();
    for key in ["\t", "\t", "\t", "\t", "\r"] {
        menu.typed(key.as_bytes());
    }
    assert!(menu.take_job().is_none());
    assert_eq!(
        first,
        Job::Read {
            path: "terminal.toml".into()
        }
    );
    menu.job_done(Err(Error::NO_FILE));
    assert_eq!(menu.take_job(), Some(Job::Read { path: FILE.into() }));
}

#[test]
fn all_texts_have_room() {
    for locale in Locale::ALL {
        let s = locale.strings();
        for size in [(80, 24), (128, 48)] {
            let mut user = User::sized(locale, size);
            user.trouble.insert(PUBLIC_FILE.into(), Error::NO_CARD);
            let mut seen = vec![];
            for keys in ["\t\t\t\t\r", "\r", "na\rb\r", "a\r", "a\r"] {
                user.keys(keys);
                seen.push(user.says());
            }
            user.wait();
            seen.push(user.says());
            let differ = format!("{} {}", s.key_passphrases_differ, s.key_new_passphrase);
            let public = format!("{PUBLIC_FILE}: {} {}", s.card_missing, s.key_saved);
            let want = [
                s.key_new_passphrase,
                s.key_no_passphrase,
                &differ,
                s.key_passphrase_again,
                s.key_making,
                &public,
            ];
            assert_eq!(seen, want);
            let line = user.line();
            assert!(line.ends_with(" vts1176") && line.len() == 88, "{line}");
            assert!(user.rows().concat().contains(s.setup.keys_key));
            // The offer, in two rows of its own.
            user.menu.set_session(true);
            let rows = user.rows();
            let offer = format!(
                "{} {}",
                rows[rows.len() - 5].trim(),
                rows[rows.len() - 4].trim()
            );
            assert_eq!(offer.trim(), s.setup.type_key);
        }
    }
    // On any screen without a panic.
    for size in [(1, 1), (3, 5), (5, 9), (400, 2)] {
        let mut user = User::sized(Locale::PlPl, size);
        user.keys("\t\t\t\t\r\ry");
        user.rows();
        user.wait();
        user.rows();
    }
}

/// The key is there, on its page.
fn with_a_key() -> User {
    let mut user = User::new();
    user.keys("\r\ry");
    user.wait();
    user
}

#[test]
fn the_line_is_typed_into_the_session() {
    let mut user = with_a_key();
    let line = user.line();
    // The offer wraps.
    let offers = |user: &mut User| user.rows().concat().contains("1: type this line");
    // Without a session the keys do nothing.
    assert!(!offers(&mut user));
    user.keys("12");
    assert!(!user.menu.is_closed() && user.menu.take_typing().is_none());
    user.menu.set_session(true);
    assert!(offers(&mut user));
    user.menu.set_session(false);
    assert!(!offers(&mut user));
    user.menu.set_session(true);
    user.keys("3");
    assert!(!user.menu.is_closed());
    user.keys("1");
    assert!(user.menu.is_closed());
    assert_eq!(user.menu.take_typing(), Some(line));
    assert_eq!(user.menu.take_typing(), None);
}

#[test]
fn digits_belong_to_the_passphrase() {
    let mut user = User::new();
    user.menu.set_session(true);
    user.keys("\r12\r12\r");
    user.wait();
    let locked = key_file::read(&user.card[FILE]);
    assert!(matches!(locked, Ok(KeyFile::Locked(_))));
    assert!(user.menu.take_typing().is_none() && !user.menu.is_closed());
}

#[test]
fn a_key_from_the_card_is_typed_with_our_comment() {
    let mut user = with_a_key();
    let line = user.line();
    let seed = [7; 32];
    let file = key_file::write(&seed, "x\\nssh-ed25519 y'; rm", 1, None);
    user.card.insert(FILE.into(), file.to_vec());
    user.keys("\x1b\r");
    user.menu.set_session(true);
    user.keys("1");
    let typed = user.menu.take_typing().unwrap();
    let public = SigningKey::from_seed(&seed);
    assert_eq!(typed, key_file::public_line(public.public(), "vts1176"));
    assert_ne!(typed, line);
}

#[test]
fn changes_are_not_lost_by_typing() {
    let mut user = with_a_key();
    user.menu.set_session(true);
    // Another language, then the key again.
    user.keys("\x1b\t\t");
    user.menu.typed(b"\x1b[C");
    user.menu.typed(b"\x1b[Z");
    user.menu.typed(b"\x1b[Z");
    user.keys("\r1");
    assert!(!user.menu.is_closed() && user.menu.take_typing().is_none());
}

/// What a host does with the command, in shells that users have.
#[test]
fn the_command_adds_the_line() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    let mut user = with_a_key();
    let line = user.line();
    user.menu.set_session(true);
    user.keys("2");
    let command = user.menu.take_typing().unwrap();
    assert!(command.is_ascii() && !command.contains(|c: char| c.is_control()));
    let home = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("type-key home");
    for shell in ["sh", "bash", "zsh", "tcsh", "csh", "dash", "ksh"] {
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let run = || {
            let mut shell = Command::new(shell);
            let done = shell.args(["-c", &command]).env("HOME", &home).output();
            let done = done.unwrap();
            assert!(done.status.success() && done.stderr.is_empty(), "{done:?}");
        };
        let file = home.join(".ssh/authorized_keys");
        let mode = |p: &std::path::Path| p.metadata().unwrap().permissions().mode() & 0o777;
        run();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{line}\n"));
        assert_eq!((mode(&home.join(".ssh")), mode(&file)), (0o700, 0o600));
        // Behind a line without an end, behind one with it, and in an empty file.
        for (before, between) in [
            ("ssh-ed25519 other", "\n"),
            ("ssh-ed25519 other\n", ""),
            ("", ""),
        ] {
            std::fs::write(&file, before).unwrap();
            run();
            let both = format!("{before}{between}{line}\n");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), both, "{shell}");
        }
    }
    std::fs::remove_dir_all(&home).unwrap();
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
    // Typed twice, the second time wrong, given up at each place.
    let typed = |keys: &str| format!("{PHRASE}{keys}");
    let mut user = User::new();
    for keys in [
        typed(ESC),
        typed("\u{7f}\u{7f}\u{3}"),
        typed(&("\u{7f}".repeat(PHRASE.len()) + ESC)),
        typed("\u{15}\u{3}"),
        typed("\r\u{3}"),
        typed("\r") + &typed(ESC),
        typed("\r") + &typed("x\r\u{3}"),
        typed("\r") + &typed("\r\u{3}"),
    ] {
        let (_, left) = left_by(|| {
            user.keys("\r");
            user.keys(&keys);
            user.rows();
        });
        assert_eq!(left, 0, "{keys:?}");
        assert!(!user.card.contains_key(FILE));
    }
    let twice = typed("\r") + &typed("\r");
    let (_, left) = left_by(|| {
        user.keys("\r");
        user.keys(&twice);
        user.wait();
    });
    assert!(user.card.contains_key(FILE));
    assert_eq!(left, 0);
}

#[test]
fn no_new_key_is_left_in_memory() {
    // The numbers are the same each time, and the key is the first thing made of them.
    let mut seed = [0; 32];
    common::random(1).fill(&mut seed).unwrap();
    look_for(&seed);
    assert_eq!(left_by(|| drop(seed.to_vec())).1, 1, "the test works");
    let mut user = User::new();
    user.keys("\r\r");
    let (_, left) = left_by(|| {
        user.keys("y");
        user.wait();
        user.rows();
    });
    assert_eq!(left, 0);
    let key = user.menu.take_key().unwrap();
    assert_eq!(key.public(), SigningKey::from_seed(&seed).public());
}
