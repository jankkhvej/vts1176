//! The menu on a real terminal screen, with a card that these tests play.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

mod common;

use vts_core::screen::Screen;
use vts_core::settings::{self, parse};
use vts_core::strings::{Locale, Setup};
use vts_files::{Done, Error, Job, Outcome};
use vts_session::{key_file, known_hosts};
use vts_setup::{Draft, Menu, display};
use vts_term::Alacritty;

const FILE: &str = "\
# My terminal.
[host]
name = \"box.example\" # in the cellar
user = \"me\"
";

const UP: &str = "\x1b[A";
const DOWN: &str = "\x1b[B";
const RIGHT: &str = "\x1b[C";
const LEFT: &str = "\x1b[D";
const HOME: &str = "\x1b[H";
const END: &str = "\x1b[F";
const CLEAR: &str = "\x15";
const ESC: &str = "\x1b";

struct Test {
    menu: Menu,
    screen: Alacritty,
}

impl Test {
    /// Open, and nothing has come from the card yet.
    fn waiting(draft: Draft, size: (u16, u16)) -> Self {
        Test {
            menu: Menu::open(draft, size, ""),
            screen: Alacritty::new(size.0, size.1, (8, 16)),
        }
    }

    fn open(file: &str) -> Self {
        let mut t = Test::waiting(Draft::new(file), (80, 24));
        t.read(file);
        t
    }

    fn done(&mut self, outcome: Outcome) {
        self.menu.job_done(outcome);
    }

    /// The menu wants the file; this is what the card has.
    fn read(&mut self, file: &str) {
        let path = settings::FILE.into();
        assert_eq!(self.menu.take_job(), Some(Job::Read { path }));
        self.done(Ok(Done::Read(file.as_bytes().to_vec().into())));
    }

    /// The menu saves; what does it save?
    fn saves(&mut self) -> String {
        let Some(Job::Save {
            path,
            bytes,
            keep_old: true,
        }) = self.menu.take_job()
        else {
            panic!("nothing is saved");
        };
        assert_eq!(path, settings::FILE);
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn keys(&mut self, keys: &[&str]) {
        for key in keys {
            self.menu.typed(key.as_bytes());
        }
    }

    /// Letter by letter.
    fn text(&mut self, text: &str) {
        for c in text.chars() {
            self.keys(&[&c.to_string()]);
        }
    }

    fn look(&mut self) -> Vec<String> {
        if let Some(text) = self.menu.take_text() {
            self.screen.feed(text.as_bytes());
        }
        let (cols, rows) = self.screen.size();
        let row = |r| {
            let row: String = (0..cols).map(|c| self.screen.cell(c, r).ch).collect();
            row.trim_end().to_owned()
        };
        (0..rows).map(row).collect()
    }

    fn sees(&mut self, text: &str) -> bool {
        self.look().join("\n").contains(text)
    }

    /// Goes to the line with this label.
    fn go_to(&mut self, label: &str) {
        self.keys(&[HOME]);
        for _ in 0..40 {
            if self.chosen().trim() == label {
                return;
            }
            self.keys(&[DOWN]);
        }
        panic!("no line {label}");
    }

    /// The label of the chosen line, by its colours.
    fn chosen(&mut self) -> String {
        self.look();
        let (cols, rows) = self.screen.size();
        let plain = self.screen.background();
        let inverse = |c, r| self.screen.cell(c, r).bg != plain;
        let row = (1..rows - 1).find(|r| inverse(2, *r)).expect("no choice");
        let cells = (2..cols).take_while(|c| inverse(*c, row));
        cells.map(|c| self.screen.cell(c, row).ch).collect()
    }
}

fn s() -> &'static Setup {
    &Locale::EnUs.strings().setup
}

#[test]
fn the_first_look() {
    let mut t = Test::open(FILE);
    let rows = t.look();
    let expected = "
 VTS1176  Settings

    Save and close

  Host
    Name or address                box.example
    Port                           22
    User                           me
    SSH key of this terminal
    Forget the key of the host

  Terminal
    Language                       English (US)
    Font                           automatic
    Rotation                       0°
    Cursor                         block
    Cursor blinks                  yes
    Programs change cursor         yes                                        ↓





  ↑↓: choose   ←→: change   Enter: open   Esc: close";
    let expected: Vec<_> = expected.lines().skip(1).collect();
    assert_eq!(rows, expected, "{}", rows.join("\n"));
    assert_eq!(t.screen.cursor(), None);
    t.keys(&[END]);
    assert!(t.sees("IPv6 "));
    let rows = t.look();
    assert!(rows[2].ends_with(" ↑") && !rows[17].contains('↓'));
    assert_eq!(t.chosen().trim(), "IPv6");
}

#[test]
fn the_title_of_the_host() {
    let mut t = Test::open(FILE);
    let first = |t: &mut Test| t.look().first().cloned().unwrap_or_default();
    let without = first(&mut t);
    assert!(!without.contains(s().host_title));
    t.menu.set_host_title("mc [box]:~");
    let want = format!("{}   {} mc [box]:~", without.trim_end(), s().host_title);
    assert_eq!(first(&mut t).trim_end(), want);
    // It cannot leave its row, and is no command.
    let rows = t.look();
    t.menu
        .set_host_title(&format!("a\x1b[2J\n\u{9b}5;1Hb\x07{}", "x".repeat(5000)));
    let evil = t.look();
    assert!(evil[0].contains("a[2J5;1Hbxxx"), "{}", evil[0]);
    assert_eq!(evil[1..], rows[1..]);
    t.menu.set_host_title("");
    assert_eq!(first(&mut t), without);
}

#[test]
fn all_texts_have_room_on_80_columns() {
    for locale in Locale::ALL {
        let file = format!("[terminal]\nlanguage = \"{}\"\n", locale.code());
        let mut t = Test::open(&file);
        let s = &locale.strings().setup;
        let mut seen = Vec::new();
        for page in 0..3 {
            for _ in 0..30 {
                seen.extend(t.look());
                t.keys(&[DOWN]);
            }
            if page == 0 {
                t.go_to(s.colors);
                t.keys(&["\r"]);
            } else if page == 1 {
                // A colour is typed.
                t.keys(&["\r"]);
                seen.extend(t.look());
                t.keys(&[ESC, ESC]);
                display_page(&mut t, s, &panel_config());
            }
        }
        t.keys(&["\r"]);
        seen.extend(t.look());
        let cut: Vec<_> = seen.iter().filter(|r| r.contains('…')).collect();
        assert!(cut.is_empty(), "{cut:?}");
        let words = seen.join(" ");
        let words: Vec<_> = words.split_whitespace().collect();
        let words = words.join(" ");
        let hints = [
            s.hint_host,
            s.hint_port,
            s.hint_own_key,
            s.hint_forget_host,
            s.hint_language,
            s.hint_font,
            s.hint_cursor,
            s.hint_screen_off,
            s.hint_display,
            s.hint_mode,
            s.hint_layouts,
            s.hint_setup_f3,
            s.hint_address,
            s.hint_router,
            s.hint_dns,
            s.hint_color,
        ];
        let keys = [s.keys_list, s.keys_edit].map(|k| k.split_whitespace().collect::<Vec<_>>());
        for text in hints
            .map(str::to_owned)
            .into_iter()
            .chain(keys.map(|k| k.join(" ")))
        {
            assert!(words.contains(&text), "{}: {text}", locale.code());
        }
    }
}

#[test]
fn every_reason_not_to_save_has_room() {
    use vts_fat::Error::*;
    let reasons = [Damaged, Full, Protected, NoVolume, NotWritten];
    let reasons = reasons.map(Error::Fat).into_iter();
    for why in reasons.chain([Error::NO_CARD, Error::TooLarge]) {
        for locale in Locale::ALL {
            let mut t = Test::open(&format!("[terminal]\nlanguage = \"{}\"\n", locale.code()));
            t.keys(&["\r"]);
            t.menu.take_job();
            t.done(Err(why));
            let rows = t.look();
            let message = format!("{} {}", rows[21].trim(), rows[22].trim());
            let strings = locale.strings();
            let expected = format!("{} {}", strings.setup.not_saved, why.text(strings));
            assert_eq!(message.trim(), expected);
        }
    }
}

#[test]
fn a_changed_value_is_saved_and_the_rest_stays() {
    let mut t = Test::open(FILE);
    t.go_to(s().name);
    t.keys(&["\r", CLEAR]);
    t.text("192.0.2.7");
    t.keys(&["\r"]);
    t.go_to(s().rotation);
    t.keys(&[RIGHT]);
    assert_eq!(t.menu.take_settings(), None);
    t.go_to(s().save);
    t.keys(&["\r"]);
    assert!(t.sees(s().saving));
    // Somebody has changed the file on a computer since.
    t.read(&FILE.replace("\"me\"", "\"you\""));
    let saved = t.saves();
    let expected = "\
# My terminal.
[host]
name = \"192.0.2.7\" # in the cellar
user = \"you\"

[terminal]
rotation = 90
";
    assert_eq!(saved, expected);
    assert!(!t.menu.is_closed());
    // Not before the card has it.
    assert_eq!(t.menu.take_settings(), None);
    t.keys(&[ESC, "n"]);
    assert!(!t.menu.is_closed());
    t.done(Ok(Done::Saved));
    assert_eq!(t.menu.take_settings(), Some(expected));
    assert_eq!(t.menu.take_settings(), None);
    assert!(t.menu.is_closed());
    let draft = t.menu.into_draft();
    assert_eq!(draft.in_use(), expected);
    // The menu has the new text without the card, too.
    let mut t = Test::waiting(draft.clone(), (80, 24));
    t.menu.take_job();
    t.done(Err(Error::NO_CARD));
    assert!(t.sees("192.0.2.7"));
    // Nothing is left to save, not even over a newer file.
    let mut t = Test::waiting(draft.clone(), (80, 24));
    t.read(FILE);
    assert!(t.sees("box.example"));
    let mut t = Test::waiting(draft, (80, 24));
    t.read(expected);
    t.keys(&[ESC]);
    assert!(t.menu.is_closed());
}

#[test]
fn a_wrong_value_is_not_taken_over() {
    let wrong = [
        (s().port, "0"),
        (s().port, "65536"),
        (s().port, "2 # 2"),
        (s().port, "1_0"),
        (s().layouts, "us ru"),
        (s().address, "192.0.2.1"),
        (s().address, "192.0.2.1/33"),
        (s().dns, "192.0.2.1 x"),
        (s().dns, "192.0.2.1 192.0.2.2 192.0.2.3 192.0.2.4"),
        (s().name, "a b"),
    ];
    for (label, value) in wrong {
        let mut t = Test::open(FILE);
        t.go_to(label);
        t.keys(&["\r", CLEAR]);
        t.text(value);
        t.keys(&["\r"]);
        assert!(t.sees(s().wrong_value), "{label} {value}");
        // Still there to be put right, or not.
        assert!(t.sees(value), "{label} {value}");
        assert!(t.screen.cursor().is_some());
        t.keys(&[ESC, ESC]);
        assert!(t.menu.is_closed(), "{label} {value}");
    }
}

#[test]
fn values_that_are_typed() {
    let right = [
        (s().port, "2222", "port = 2222\n"),
        (s().user, "żółw", "user = \"żółw\"\n"),
        (
            s().layouts,
            "ua, pl us",
            "layouts = [\"ua\", \"pl\", \"us\"]\n",
        ),
        (
            s().address,
            " 192.0.2.10/24 ",
            "address = \"192.0.2.10/24\"\n",
        ),
        (s().router, "192.0.2.1", "router = \"192.0.2.1\"\n"),
        (
            s().dns,
            "192.0.2.1 2001:db8::1",
            "dns = [\"192.0.2.1\", \"2001:db8::1\"]\n",
        ),
    ];
    for (label, value, line) in right {
        let mut t = Test::open("");
        t.go_to(label);
        t.keys(&["\r", CLEAR]);
        t.text(value);
        t.keys(&["\r"]);
        t.go_to(s().save);
        t.keys(&["\r"]);
        t.read("");
        let saved = t.saves();
        assert!(saved.ends_with(line), "{saved}");
    }
}

#[test]
fn an_empty_value_is_the_default() {
    let file = "[host]\nport = 23\n[colors]\ncolor3 = \"#010203\"\n";
    let mut t = Test::open(file);
    t.go_to(s().port);
    t.keys(&["\r", "\x7f", "\x7f", "\r"]);
    t.go_to(s().colors);
    t.keys(&["\r"]);
    t.go_to("Colour 3");
    assert!(t.sees("#010203"));
    t.keys(&["\r", CLEAR, "\r"]);
    assert!(!t.sees("#010203"));
    t.keys(&[ESC]);
    assert_eq!(t.chosen().trim(), s().colors);
    t.keys(&[ESC, "y"]);
    t.read(file);
    assert_eq!(t.saves(), "[host]\n[colors]\n");
}

#[test]
fn a_value_that_was_only_looked_at_is_no_change() {
    let file = "[host]\nport = 0x16\n[keyboard]\nlayouts = [ 'us' ]\n";
    let mut t = Test::open(file);
    for label in [s().port, s().layouts, s().address, s().name] {
        t.go_to(label);
        t.keys(&["\r", "\r"]);
    }
    t.keys(&[ESC]);
    assert!(t.menu.is_closed());
}

#[test]
fn choices_go_round_both_ways() {
    let chosen = [
        s().language,
        s().font,
        s().rotation,
        s().cursor,
        s().cursor_blink,
        s().cursor_from_host,
        s().screen_off,
        s().switch,
        s().setup_f3,
        s().ipv6,
    ];
    for label in chosen {
        for (there, back) in [(RIGHT, LEFT), (LEFT, RIGHT), ("\r", LEFT), (" ", LEFT)] {
            let mut t = Test::open("");
            t.go_to(label);
            let before = t.look();
            t.keys(&[there]);
            assert_ne!(t.look(), before, "{label}");
            t.keys(&[back]);
            assert_eq!(t.look(), before, "{label}");
            // English in two kinds, 270°, all as at the start.
            let mut n = 0;
            loop {
                t.keys(&[there]);
                n += 1;
                if t.look() == before {
                    break;
                }
                assert!(n < 5, "{label}");
            }
        }
    }
}

#[test]
fn the_screen_can_stay_on() {
    let mut t = Test::open("[terminal]\nscreen_off = 7\n");
    t.go_to(s().screen_off);
    assert!(t.sees(" 7 min"));
    // Not one of the choices: go on from the first.
    t.keys(&[LEFT]);
    assert!(t.sees(" never"));
}

#[test]
fn the_language_changes_at_once() {
    let mut t = Test::open(FILE);
    t.go_to(s().language);
    t.keys(&[LEFT]);
    assert!(t.sees("Ustawienia"));
    t.keys(&[LEFT]);
    assert!(t.sees("Налаштування"));
}

#[test]
fn leaving_with_changes_asks() {
    let changed = |t: &mut Test| {
        t.go_to(s().font);
        t.keys(&[RIGHT, ESC]);
        assert!(t.sees(s().ask_save));
        assert!(!t.menu.is_closed());
    };
    // On, as if nothing had been asked.
    let mut t = Test::open(FILE);
    changed(&mut t);
    t.keys(&["x"]);
    assert!(t.sees(s().ask_save));
    t.keys(&[ESC]);
    assert!(!t.sees(s().ask_save) && !t.menu.is_closed());
    for no in ["n", "N", "т", "Т"] {
        let mut t = Test::open(FILE);
        changed(&mut t);
        t.keys(&[no]);
        assert!(t.menu.is_closed());
        assert_eq!(t.menu.take_job(), None);
        assert_eq!(t.menu.take_settings(), None);
        let mut t = Test::waiting(t.menu.into_draft(), (80, 24));
        t.read(FILE);
        assert!(!t.sees("8x16"));
    }
    for yes in ["y", "Y", "н", "Н"] {
        let mut t = Test::open(FILE);
        changed(&mut t);
        t.keys(&[yes]);
        t.read(FILE);
        assert!(t.saves().ends_with("font = \"8x16\"\n"));
    }
}

#[test]
fn back_to_the_old_value_is_no_change() {
    let file = "[terminal]\nfont = \"auto\"\n";
    let mut t = Test::open(file);
    t.go_to(s().font);
    t.keys(&[RIGHT, LEFT, ESC]);
    assert!(t.menu.is_closed());
    // And it does not come back with another file.
    let mut t = Test::waiting(t.menu.into_draft(), (80, 24));
    t.read("[terminal]\nfont = \"16x32\"\n");
    assert!(t.sees("16x32"));
}

#[test]
fn without_a_card_the_changes_count_until_it_is_off() {
    let mut t = Test::waiting(Draft::new(FILE), (80, 24));
    t.menu.take_job();
    t.done(Err(Error::NO_CARD));
    let missing = Locale::EnUs.strings().card_missing;
    assert!(t.sees(&format!("terminal.toml: {missing}")));
    assert!(t.sees("box.example"));
    t.go_to(s().cursor);
    t.keys(&[RIGHT, ESC, "y"]);
    t.menu.take_job();
    t.done(Err(Error::NO_CARD));
    assert!(t.sees(missing));
    let in_use = format!("{FILE}\n[terminal]\ncursor = \"underline\"\n");
    assert_eq!(t.menu.take_settings(), Some(&*in_use));
    // The user knows.
    t.keys(&[ESC]);
    assert!(t.menu.is_closed());
    // There and back is nothing new.
    let mut t = Test::waiting(t.menu.into_draft(), (80, 24));
    t.read(FILE);
    t.go_to(s().cursor);
    t.keys(&[RIGHT, LEFT, ESC]);
    assert!(t.menu.is_closed());
    // The next time they are still waiting, and "no" is only about newer ones.
    let mut t = Test::waiting(t.menu.into_draft(), (80, 24));
    t.read(FILE);
    assert!(t.sees("underline"));
    t.go_to(s().cursor);
    t.keys(&[RIGHT, ESC, "n"]);
    let draft = t.menu.into_draft();
    assert_eq!(draft.in_use(), in_use);
    // Back to what the card has is a change, too: something else is in use.
    let mut t = Test::waiting(draft.clone(), (80, 24));
    t.read(&in_use.replace("underline", "block"));
    t.go_to(s().cursor);
    t.keys(&[LEFT, ESC]);
    assert!(t.sees(s().ask_save));
    // With a card they are saved.
    let mut t = Test::waiting(draft, (80, 24));
    t.read(FILE);
    t.keys(&["\r"]);
    t.read(FILE);
    assert_eq!(t.saves(), in_use);
    t.done(Ok(Done::Saved));
    assert!(t.menu.is_closed());
    assert_eq!(t.menu.take_settings(), None);
}

#[test]
fn a_failed_write_keeps_the_changes_too() {
    let mut t = Test::open(FILE);
    t.go_to(s().font);
    t.keys(&[RIGHT, ESC, "y"]);
    t.read(FILE);
    t.saves();
    t.done(Err(Error::Fat(vts_fat::Error::Protected)));
    assert!(t.sees(Locale::EnUs.strings().card_read_only));
    assert!(t.menu.take_settings().is_some());
    t.go_to(s().save);
    t.keys(&["\r"]);
    t.read(FILE);
    assert!(t.saves().ends_with("font = \"8x16\"\n"));
}

#[test]
fn a_save_that_finds_no_file_has_failed() {
    let mut t = Test::open(FILE);
    t.go_to(s().font);
    t.keys(&[RIGHT, ESC, "y"]);
    t.read(FILE);
    t.saves();
    t.done(Err(Error::NO_FILE));
    assert!(t.sees(Error::NO_FILE.text(Locale::EnUs.strings())));
    assert!(!t.menu.is_closed());
}

#[test]
fn a_card_without_the_file_gets_one() {
    let mut t = Test::waiting(Draft::new(FILE), (80, 24));
    t.menu.take_job();
    t.done(Err(Error::NO_FILE));
    assert!(t.sees("box.example"));
    t.keys(&["\r"]);
    t.menu.take_job();
    t.done(Err(Error::NO_FILE));
    assert_eq!(t.saves(), FILE);
    // Nothing at all does not need a file.
    let mut t = Test::waiting(Draft::new(""), (80, 24));
    t.menu.take_job();
    t.done(Err(Error::NO_FILE));
    t.keys(&["\r"]);
    t.menu.take_job();
    t.done(Err(Error::NO_FILE));
    assert_eq!(t.menu.take_job(), None);
    assert!(t.menu.is_closed());
}

#[test]
fn a_file_that_is_no_text() {
    let bad = || Ok(Done::Read(vec![0xff, 0xfe].into()));
    let mut t = Test::waiting(Draft::new(""), (80, 24));
    t.menu.take_job();
    t.done(bad());
    assert!(t.sees(Locale::EnUs.strings().settings_unreadable));
    t.keys(&["\r"]);
    t.menu.take_job();
    t.done(bad());
    assert_eq!(t.menu.take_job(), None);
    assert!(t.menu.is_closed());
    let mut t = Test::waiting(Draft::new(""), (80, 24));
    t.menu.take_job();
    t.done(bad());
    t.go_to(s().font);
    t.keys(&[RIGHT, ESC, "y"]);
    t.menu.take_job();
    t.done(bad());
    assert_eq!(t.saves(), "[terminal]\nfont = \"8x16\"\n");
    // What was read at the start is still right.
    let mut t = Test::waiting(Draft::new(FILE), (80, 24));
    t.menu.take_job();
    t.done(bad());
    assert!(t.sees("box.example"));
    t.keys(&["\r"]);
    t.menu.take_job();
    t.done(bad());
    assert_eq!(t.saves(), FILE);
}

#[test]
fn a_file_from_a_computer_counts_after_save() {
    let new = FILE.replace("box", "other");
    let mut t = Test::waiting(Draft::new(FILE), (80, 24));
    t.read(&new);
    assert!(t.sees("other.example"));
    assert_eq!(t.menu.take_settings(), None);
    t.keys(&["\r"]);
    t.read(&new);
    assert_eq!(t.menu.take_job(), None);
    assert_eq!(t.menu.take_settings(), Some(&*new));
    assert!(t.menu.is_closed());
}

#[test]
fn saving_while_the_first_read_goes_on() {
    let mut t = Test::waiting(Draft::new(FILE), (80, 24));
    assert!(t.menu.take_job().is_some());
    t.go_to(s().font);
    t.keys(&[RIGHT]);
    t.go_to(s().save);
    t.keys(&["\r"]);
    assert_eq!(t.menu.take_job(), None);
    t.done(Ok(Done::Read(FILE.as_bytes().to_vec().into())));
    assert!(t.saves().ends_with("font = \"8x16\"\n"));
}

#[test]
fn a_file_that_would_be_too_large_is_not_saved() {
    let file = format!("#{}\n", "x".repeat(settings::MAX_BYTES - 5));
    let mut t = Test::open(&file);
    t.go_to(s().font);
    t.keys(&[RIGHT, ESC, "y"]);
    t.read(&file);
    assert_eq!(t.menu.take_job(), None);
    assert!(t.sees(Locale::EnUs.strings().file_too_large));
    assert_eq!(t.menu.take_settings(), None);
    assert!(!t.menu.is_closed());
}

#[test]
fn a_long_value_moves_under_the_cursor() {
    let mut t = Test::open("");
    t.go_to(s().user);
    t.keys(&["\r"]);
    let text: String = ('a'..='z').cycle().take(60).collect();
    t.text(&text);
    let (col, _) = {
        t.look();
        t.screen.cursor().unwrap()
    };
    assert_eq!(col, 77);
    assert!(t.sees(&text[30..]) && !t.sees("abcdefghijklmnopqrstuvwxyzabcdefghijkl"));
    t.keys(&[HOME]);
    assert!(t.sees(&text[..30]));
    t.keys(&["X", RIGHT, "\x1b[3~", "Y", "\r"]);
    t.keys(&["\r", HOME]);
    assert!(t.sees("XaYcdef"));
}

#[test]
fn a_reason_for_opening_stays_until_a_key() {
    let menu = Menu::open(Draft::new(FILE), (80, 24), "No answer.");
    let screen = Alacritty::new(80, 24, (8, 16));
    let mut t = Test { menu, screen };
    t.menu.take_job();
    t.done(Err(Error::NO_CARD));
    assert!(t.sees("No answer."));
    t.keys(&[UP]);
    assert!(!t.sees("No answer."));
}

/// The menu wants the keys of known hosts; this is what the card has.
fn known(t: &mut Test, outcome: Outcome) {
    let path = known_hosts::FILE.into();
    assert_eq!(t.menu.take_job(), Some(Job::Read { path }));
    t.done(outcome);
}

fn text(text: &str) -> Outcome {
    Ok(Done::Read(text.as_bytes().to_vec().into()))
}

#[test]
fn forgetting_the_key_of_the_host() {
    let host = "box.example ssh-ed25519 AAAA\n";
    let port = "[box.example]:2222 ssh-ed25519 AAAA\n";
    let mut t = Test::open(FILE);
    t.go_to(s().forget_host);
    // Only a clear answer counts.
    for no in ["n", ESC] {
        t.keys(&["\r", "x", "\r", " "]);
        assert!(t.sees("box.example: Forget the key of this host? Y: yes, N: no."));
        t.keys(&[no]);
        assert!(!t.sees("Forget the key of this host?"));
        assert!(!t.menu.take_forgotten() && t.menu.take_job().is_none());
    }
    t.keys(&["\r", "y"]);
    assert!(t.menu.take_forgotten() && !t.menu.take_forgotten());
    known(&mut t, text(&(host.to_owned() + port)));
    let Some(Job::Save {
        path,
        bytes,
        keep_old: true,
    }) = t.menu.take_job()
    else {
        panic!("nothing is saved");
    };
    assert_eq!((&*path, &*bytes), (known_hosts::FILE, port.as_bytes()));
    // Keys do not count until it is done.
    t.keys(&[HOME, "\r"]);
    assert!(!t.sees(s().host_forgotten));
    t.done(Ok(Done::Saved));
    assert!(t.sees(s().host_forgotten));
    assert_eq!(t.chosen().trim(), s().forget_host);
    // It is no change of the settings.
    t.keys(&[ESC]);
    assert!(t.menu.is_closed() && t.menu.take_settings().is_none());
}

#[test]
fn forgetting_a_host_that_the_card_does_not_know() {
    let forget = |file: &str| {
        let mut t = Test::open(file);
        t.go_to(s().forget_host);
        t.keys(&["\r", "y"]);
        t
    };
    for outcome in [text("other ssh-ed25519 AAAA\n"), Err(Error::NO_FILE)] {
        let mut t = forget(FILE);
        known(&mut t, outcome);
        // It may have been in the memory only.
        assert!(t.menu.take_forgotten() && t.sees(s().host_forgotten));
        assert_eq!(t.menu.take_job(), None);
    }
    // The menu says what is wrong with the card, also when saving.
    let mut t = forget(FILE);
    known(&mut t, Err(Error::NO_CARD));
    assert!(t.menu.take_forgotten() && t.sees("known_hosts: there is no SD card."));
    // The port as it is shown counts, also before it is saved.
    let mut t = Test::open(FILE);
    t.go_to(s().port);
    t.keys(&["\r", CLEAR, "7", "\r", DOWN, DOWN, DOWN, "\r", "y"]);
    known(&mut t, text("[box.example]:7 ssh-ed25519 AAAA\n"));
    assert!(matches!(t.menu.take_job(), Some(Job::Save { .. })));
    t.done(Err(Error::TooLarge));
    assert!(t.sees("known_hosts: the file is too large."));
    // Without a host there is nothing to forget.
    let mut t = forget("");
    assert!(!t.menu.take_forgotten() && t.menu.take_job().is_none());
}

#[test]
fn forgetting_waits_for_the_first_look() {
    let mut t = Test::waiting(Draft::new(FILE), (80, 24));
    t.go_to(s().forget_host);
    t.keys(&["\r", "y"]);
    assert!(!t.menu.take_forgotten());
    t.read(FILE);
    t.keys(&["y"]);
    known(&mut t, Err(Error::NO_FILE));
    assert!(t.menu.take_forgotten());
}

#[test]
fn texts_about_a_forgotten_host_have_room() {
    let name = "a-rather-long-name.of-a-host.example";
    for locale in Locale::ALL {
        let code = locale.code();
        let mut t = Test::open(&format!(
            "[host]\nname = \"{name}\"\n[terminal]\nlanguage = \"{code}\"\n"
        ));
        let s = &locale.strings().setup;
        t.go_to(s.forget_host);
        let message = |t: &mut Test| {
            let rows = t.look();
            format!("{} {}", rows[21].trim(), rows[22].trim())
        };
        t.keys(&["\r"]);
        assert_eq!(
            message(&mut t).trim(),
            format!("{name}: {}", s.ask_forget_host)
        );
        t.keys(&["y"]);
        known(&mut t, Err(Error::NO_FILE));
        assert_eq!(message(&mut t).trim(), s.host_forgotten);
        // The message about a changed key names the line of the menu.
        assert!(locale.strings().host_key_replace.contains(s.forget_host));
    }
}

/// The real one, with the mode of the panel.
fn panel_config() -> String {
    let file = include_bytes!("../../../boot/config.txt");
    String::from_utf8(display::Mode::Native.put(file)).unwrap()
}

fn config(t: &mut Test, outcome: Outcome) {
    let path = display::FILE.into();
    assert_eq!(t.menu.take_job(), Some(Job::Read { path }));
    t.done(outcome);
}

fn display_page(t: &mut Test, s: &Setup, file: &str) {
    t.go_to(s.display);
    t.keys(&["\r"]);
    config(t, text(file));
}

#[test]
fn another_display_mode_is_saved_for_the_restart() {
    let file = panel_config();
    let mut t = Test::open(FILE);
    display_page(&mut t, s(), &file);
    let row = |t: &mut Test, label| {
        let rows = t.look();
        rows.into_iter().find(|r| r.contains(label)).unwrap()
    };
    assert!(row(&mut t, "1536x2048").ends_with(s().in_use));
    assert!(!row(&mut t, "768x1024").contains(s().in_use));
    // The one in use only leads back.
    t.go_to("1536x2048, 30 Hz");
    t.keys(&["\r"]);
    assert_eq!(t.chosen().trim(), s().display);
    display_page(&mut t, s(), &file);
    t.go_to("768x1024, 60 Hz");
    for no in ["n", ESC] {
        t.keys(&["\r"]);
        assert!(t.sees(s().ask_display));
        t.keys(&["x", no]);
        assert!(!t.sees(s().ask_display));
        assert_eq!(t.menu.take_job(), None);
    }
    t.keys(&["\r", "y"]);
    // Changed on a computer since.
    let newer = format!("{file}gpu_mem=64\n");
    config(&mut t, text(&newer));
    let Some(Job::Save {
        path,
        bytes,
        keep_old: true,
    }) = t.menu.take_job()
    else {
        panic!("nothing is saved");
    };
    assert_eq!(path, display::FILE);
    assert_eq!(*bytes, *display::Mode::Half.put(newer.as_bytes()));
    assert!(!t.menu.wants_restart());
    t.done(Ok(Done::Saved));
    assert!(t.menu.wants_restart() && t.sees(s().restarting));
    // It is too late for anything else.
    t.keys(&[ESC, ESC, "y"]);
    assert!(t.menu.wants_restart() && !t.menu.is_closed());
    assert_eq!(t.menu.take_job(), None);
}

#[test]
fn a_display_mode_that_cannot_be_read_or_saved() {
    let mut t = Test::open(FILE);
    t.go_to(s().display);
    t.keys(&["\r"]);
    config(&mut t, Err(Error::NO_FILE));
    assert!(t.sees("config.txt: there is no such file."));
    assert_eq!(t.chosen().trim(), s().display);
    display_page(&mut t, s(), "hdmi_group=1\n");
    assert!(!t.sees(s().in_use));
    t.go_to(s().automatic);
    t.keys(&["\r", "y"]);
    config(&mut t, text("hdmi_group=1\n"));
    assert!(t.menu.take_job().is_some());
    t.done(Err(Error::Fat(vts_fat::Error::Full)));
    assert!(t.sees("config.txt: the SD card is full."));
    assert!(!t.menu.wants_restart());
    t.keys(&[ESC, ESC]);
    assert!(t.menu.is_closed());
}

#[test]
fn a_restart_does_not_lose_changes() {
    let mut t = Test::open(FILE);
    t.go_to(s().rotation);
    t.keys(&[RIGHT]);
    t.go_to(s().display);
    t.keys(&["\r"]);
    assert!(t.sees(s().save_first));
    assert_eq!(t.menu.take_job(), None);
    // And it waits for the first look.
    let mut t = Test::waiting(Draft::new(FILE), (80, 24));
    t.go_to(s().display);
    t.keys(&["\r"]);
    t.read(FILE);
    assert_eq!(t.menu.take_job(), None);
}

#[test]
fn texts_about_the_display_mode_have_room() {
    for locale in Locale::ALL {
        let s = &locale.strings().setup;
        let mut t = Test::open(&format!("[terminal]\nlanguage = \"{}\"\n", locale.code()));
        display_page(&mut t, s, "");
        t.keys(&[END, "\r"]);
        for text in [s.ask_display, s.save_first, s.restarting] {
            assert!(text.chars().count() <= 2 * 76 - 20, "{text}");
        }
        let rows = t.look();
        let shown = format!("{} {}", rows[21].trim(), rows[22].trim());
        assert_eq!(shown.trim(), s.ask_display);
    }
}

#[test]
fn reasons_for_opening_have_room() {
    for locale in Locale::ALL {
        let s = locale.strings();
        for why in [s.no_network, s.no_host, s.could_not_connect] {
            let mut t = Test {
                menu: Menu::open(Draft::new(FILE), (80, 24), why),
                screen: Alacritty::new(80, 24, (8, 16)),
            };
            let rows = t.look();
            let message = format!("{} {}", rows[21].trim(), rows[22].trim());
            assert_eq!(message.trim(), why);
        }
    }
}

/// Any keys, on any screen, with any luck with the card: no panic, and what is in use or on
/// the card is always understood.
#[test]
fn any_keys() {
    let mut seed = 1u32;
    let mut random = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % n
    };
    let keys = [
        UP, DOWN, DOWN, LEFT, RIGHT, HOME, END, CLEAR, ESC, "\r", "\r", "\r", "\t", "\x1b[Z",
        "\x1b[5~", "\x1b[6~", "\x1b[3~", "\x7f", "1", "2", "#", "\"", "\\", " ", "y", "n", "ї",
        "us", ".", "/", ":", "\x01", "\x1bOP",
    ];
    let mut card = FILE.to_owned();
    let mut draft = Draft::new(FILE);
    let (mut saved, mut closed, mut forgotten, mut keys_begun) = (0, 0, 0, 0);
    let mut numbers = common::random(1);
    for _ in 0..600 {
        let size = (random(140) as u16 + 1, random(60) as u16 + 1);
        let mut t = Test::waiting(draft, size);
        if random(4) == 0 {
            // Random keys seldom come this far.
            t.keys(&[HOME, DOWN, DOWN, DOWN, DOWN, DOWN][random(2)..]);
        }
        for _ in 0..400 {
            t.keys(&[keys[random(keys.len())]]);
            if random(4) == 0 {
                match t.menu.take_job() {
                    None => {}
                    Some(_) if random(4) == 0 => t.done(Err(Error::NO_CARD)),
                    Some(Job::Read { path }) if path == known_hosts::FILE => {
                        t.done(text("* ssh-ed25519 AAAA\n"));
                    }
                    // The card never has a key.
                    Some(Job::Read { path }) if path == key_file::FILE => {
                        keys_begun += 1;
                        t.done(Err(Error::NO_FILE));
                    }
                    Some(Job::Save { path, .. }) if path.starts_with(key_file::FILE) => {
                        t.done(Ok(Done::Saved));
                    }
                    Some(Job::Save { path, bytes, .. }) if path == known_hosts::FILE => {
                        assert!(bytes.is_empty());
                        forgotten += 1;
                        t.done(Ok(Done::Saved));
                    }
                    Some(Job::Read { .. }) => {
                        t.done(Ok(Done::Read(card.clone().into_bytes().into())));
                    }
                    Some(Job::Save { bytes, .. }) => {
                        card = String::from_utf8(bytes.to_vec()).unwrap();
                        saved += 1;
                        t.done(Ok(Done::Saved));
                    }
                }
            }
            t.menu.work(&mut numbers);
            t.look();
            if let Some(text) = t.menu.take_settings() {
                let (_, problems) = parse(text.as_bytes());
                assert!(
                    problems.iter().all(|p| p.kind == settings::Kind::Missing),
                    "{text}"
                );
            }
            if t.menu.is_closed() {
                closed += 1;
                break;
            }
        }
        draft = t.menu.into_draft();
    }
    assert!(
        saved > 20 && closed > 100 && forgotten > 5 && keys_begun > 5,
        "{saved} saved, {closed} closed, {forgotten} forgotten, {keys_begun} keys begun"
    );
    assert!(card.starts_with("# My terminal.\n[host]\n"));
}
