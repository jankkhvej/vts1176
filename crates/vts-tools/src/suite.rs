//! Tests of `kernel.img` in QEMU, each with a boot of its own or several.
//!
//! What a test wants to see is on the serial console, as patterns in their order
//! (`pattern.rs`), or in the files of a card, or was written down by a script on a host. QEMU
//! has no LAN9512, so that chip's driver is not part of this.
//!
//! The tests run a few at a time and print as they finish, the longest first.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Instant;

use crate::Result;
use crate::pattern::escape;
use crate::qemu::Boot;

mod boots;
mod cards;
mod faults;
mod setup;
mod ssh;
mod usb;

/// QEMUs at a time: few enough that none of them runs late.
pub const PARALLEL: usize = 4;

/// QEMU's clock goes on while this computer does something else, so a few overruns say
/// nothing. The board tests check the budgets.
const MAIN_LOOP: &str = r"main loop: render avg \d+ max \d+ us \(\d+ runs, \d overruns\)";
/// With this option the clock counts instructions instead (1,000 are 1 us), so there must be
/// none. Not for tests with work on the SD card: the loop then asks the controller all the time
/// instead of sleeping, which takes minutes (`cards::sd_write_in_time` counts differently). Nor for the hang test, which gets no reset.
const COUNTED: [&str; 2] = ["-icount", "shift=0"];
const IN_TIME: &str = r"main loop: render avg \d+ max \d+ us \(\d+ runs, 0 overruns\)";

/// Text of the report that the main loop writes every 5 s.
const REPORT: &str = "timer overflows";
const KEYBOARD: [&str; 2] = ["-device", "usb-kbd,usb_version=2,port=1"];

/// A test while it runs.
struct Test<'a> {
    name: &'static str,
    image: &'a Path,
    /// What all its boots have printed.
    log: String,
}

impl Test<'_> {
    fn boot(&mut self, boot: &Boot) -> Result<String> {
        let text = boot.run(self.image)?;
        self.log.push_str(&text);
        self.log.push('\n');
        Ok(text)
    }
}

/// `Err` says what is missing.
type Run = fn(&mut Test<'_>) -> Result<()>;

/// One test.
pub struct Case {
    /// Its name on the command line.
    pub name: &'static str,
    /// What it is about.
    pub title: &'static str,
    run: Run,
}

/// Tests that use tests of the kernel's own (`vts.run`), which a release does not have. Those
/// with a deliberate fault do so, too.
const NEED_TESTS: [&str; 16] = [
    "whole-board-test",
    "ram-test",
    "sd-write",
    "sd-write-in-time",
    "ram-watch",
    "key-test",
    "hang",
    "sd-write-pulled",
    "sd-files",
    "sd-card-sdhc",
    "sd-card-sdsc",
    "sd-card-pulled",
    "fb-bench",
    "crypto-bench",
    "parser-bench",
    "display-test",
];

/// The tests for the kernel of a release.
pub fn for_release() -> Vec<Case> {
    let mut cases = all();
    let is_fault = |case: &Case| faults::REPORTS.iter().any(|(name, _)| *name == case.name);
    cases.retain(|case| !is_fault(case) && !NEED_TESTS.contains(&case.name));
    cases.push(Case {
        name: "without-tests",
        title: "tests asked for that a release does not have",
        run: boots::without_tests,
    });
    cases
}

/// All tests, the longest first.
pub fn all() -> Vec<Case> {
    let cases: [(&str, &str, Run); 52] = [
        (
            "whole-board-test",
            "whole board test (vts.run=all)",
            boots::whole_board_test,
        ),
        ("screen-off", "screen off without keys", setup::screen_off),
        (
            "screen-off-host",
            "screen off, and on by output of the host",
            ssh::screen_off_host,
        ),
        (
            "ram-test",
            "RAM after a restart (vts.run=ram-test)",
            boots::ram_test,
        ),
        (
            "key-login",
            "key on the SD card, with and without a passphrase",
            ssh::key_login,
        ),
        ("new-key", "key made in the setup menu", setup::new_key),
        (
            "setup-live",
            "setup menu, font, rotation and network",
            setup::live,
        ),
        (
            "setup-by-itself",
            "setup menu that opens by itself",
            setup::by_itself,
        ),
        (
            "sd-write",
            "SD card, files saved (vts.run=sd-write-test)",
            cards::sd_write,
        ),
        (
            "sd-write-in-time",
            "SD card, files saved within the time for it",
            cards::sd_write_in_time,
        ),
        (
            "ram-watch",
            "RAM while the terminal runs (vts.run=ram-watch)",
            boots::ram_watch,
        ),
        (
            "known-hosts",
            "host key kept on the SD card, with sshd",
            ssh::known_hosts,
        ),
        (
            "type-key",
            "public key typed into the session",
            setup::type_key,
        ),
        (
            "seed-file",
            "seed file on the SD card, and none of it in memory",
            ssh::seed_file,
        ),
        ("setup-menu", "setup menu, with sshd", setup::menu),
        (
            "setup-display",
            "setup menu, display mode and restart",
            setup::display,
        ),
        (
            "key-test",
            "scrolling while a key is worked on (vts.run=key-test)",
            boots::key_test,
        ),
        (
            "synchronized-updates",
            "synchronized updates",
            ssh::synchronized_updates,
        ),
        ("hang", "hang (watchdog reset, reset note)", faults::hang),
        (
            "settings-file",
            "settings from terminal.toml, with sshd",
            ssh::settings_file,
        ),
        ("much-work", "output that is much work", ssh::much_work),
        (
            "clipboard",
            "clipboard filled by the host, and pasted",
            ssh::clipboard,
        ),
        (
            "paste-question",
            "a question before several lines are pasted",
            ssh::paste_question,
        ),
        (
            "mouse-reports",
            "mouse reports for a program on the host",
            ssh::mouse,
        ),
        (
            "mouse-select",
            "a word selected and pasted with the mouse",
            ssh::mouse_select,
        ),
        (
            "copy-mode",
            "scrolled text copied with the keyboard",
            ssh::copy_mode,
        ),
        ("held-key", "a held key repeats at the host", ssh::held_key),
        (
            "held-enter",
            "Enter held in copy mode does not repeat at the host",
            ssh::held_enter,
        ),
        (
            "held-key-view-closed",
            "a held key does not repeat at a host that closes the view",
            ssh::held_key_view_closed,
        ),
        (
            "usb-network",
            "USB network adapter and keyboard",
            usb::network,
        ),
        ("ssh-session", "SSH session with sshd", ssh::session),
        ("board-probe", "probe for the real board", ssh::probe),
        (
            "settings-wrong",
            "mistakes in terminal.toml",
            cards::settings_wrong,
        ),
        (
            "sd-write-pulled",
            "SD card pulled out while files are saved",
            cards::sd_write_pulled,
        ),
        ("sd-files", "SD card with FAT32", cards::sd_files),
        ("release-card", "SD card of a release", cards::release_card),
        ("sd-card-sdhc", "SD card, SDHC", cards::sdhc),
        ("sd-card-sdsc", "SD card, SDSC", cards::sdsc),
        ("sd-card-pulled", "SD card pulled out", cards::pulled),
        ("ssh-refused", "SSH login refused", ssh::refused),
        (
            "normal-boot",
            "boot without fault (engine check, main loop)",
            boots::normal,
        ),
        ("one-page", "one page (vts.pages=1)", boots::one_page),
        (
            "frame-starts",
            "frames that begin in time",
            boots::frame_starts,
        ),
        (
            "self-test",
            "self-test with nothing connected",
            boots::self_test,
        ),
        ("visual-bell", "visual bell", usb::visual_bell),
        (
            "usb-keyboard-on-root",
            "USB keyboard on the root port",
            usb::keyboard_on_root,
        ),
        ("usb-keyboard", "USB keyboard behind a hub", usb::keyboard),
        ("usb-mouse", "USB mouse next to a keyboard", usb::mouse),
        ("fb-bench", "fb bench (vts.run=fb-bench)", boots::fb_bench),
        (
            "crypto-bench",
            "cryptography (vts.run=crypto-bench)",
            boots::crypto_bench,
        ),
        (
            "parser-bench",
            "longest steps of the parser (vts.run=parser-bench)",
            boots::parser_bench,
        ),
        (
            "display-test",
            "display test (vts.run=display-test)",
            boots::display_test,
        ),
    ];
    let cases = cases.map(|(name, title, run)| Case { name, title, run });
    let faults = faults::REPORTS.iter().map(|(name, _)| Case {
        name,
        title: "report of a deliberate fault",
        run: faults::report,
    });
    cases.into_iter().chain(faults).collect()
}

/// Run these tests, so many at a time, and print the results: with `logs` the whole text of
/// each test, otherwise only of those that fail. Whether all have passed.
pub fn run(cases: &[Case], repeat: usize, jobs: usize, logs: bool, image: &Path) -> bool {
    let waiting: VecDeque<&Case> = cases.iter().cycle().take(cases.len() * repeat).collect();
    let (total, waiting) = (waiting.len(), Mutex::new(waiting));
    let (sender, results) = mpsc::channel();
    let mut passed = 0;
    thread::scope(|scope| {
        for _ in 0..jobs {
            let (sender, waiting) = (sender.clone(), &waiting);
            scope.spawn(move || {
                let next = || {
                    waiting
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .pop_front()
                };
                while let Some(case) = next() {
                    let start = Instant::now();
                    let mut test = Test {
                        name: case.name,
                        image,
                        log: String::new(),
                    };
                    let result = (case.run)(&mut test);
                    // The receiver waits for all of them.
                    let _ = sender.send((case, start.elapsed(), result, test.log));
                }
            });
        }
        drop(sender);
        for (case, time, result, log) in results {
            let word = if result.is_ok() { "ok  " } else { "FAIL" };
            println!(
                "{word} {:20} {:5.1} s  {}",
                case.name,
                time.as_secs_f32(),
                case.title
            );
            match &result {
                Ok(()) => passed += 1,
                Err(missing) => println!("  missing: {missing}"),
            }
            if logs || result.is_err() {
                println!("  {}", log.replace('\n', "\n  "));
            }
        }
    });
    // When a test panics, so does the scope above, after the others have ended.
    println!("{passed} passed, {} failed", total - passed);
    passed == total
}

/// Key presses for QEMU's monitor. In long rows use Tab and Space in the setup menu: an arrow
/// key takes two places in the queue of QEMU's keyboard, which then overflows.
fn keys(names: &str) -> String {
    names
        .split_whitespace()
        .map(|name| format!("sendkey {name}\n"))
        .collect()
}

/// The names of the keys for a text on a US keyboard.
fn letters(text: &str) -> String {
    let name = |c| match c {
        '.' => "dot".into(),
        '/' => "slash".into(),
        c => String::from(c),
    };
    text.chars().map(name).collect::<Vec<_>>().join(" ")
}

/// A command for QEMU's monitor that copies the machine's memory to a file and ends it.
fn dump(path: &Path) -> String {
    format!("pmemsave 0 0x20000000 \"{}\"\nquit", path.display())
}

/// What of the secrets is in a copy of the machine's memory. `there` has to be in it, to see
/// that the copy is good.
fn left_in_memory(copy: &Path, there: &str, secrets: &[(&str, &[u8])]) -> Result<()> {
    left_in(&std::fs::read(copy)?, there.as_bytes(), secrets)
}

fn left_in(memory: &[u8], there: &[u8], secrets: &[(&str, &[u8])]) -> Result<()> {
    if !memory.windows(there.len()).any(|w| w == there) {
        return Err(format!(
            "{:?} in a copy of the memory",
            String::from_utf8_lossy(there)
        )
        .into());
    }
    // Pieces of eight bytes, and a table to pass over most places fast.
    let mut pieces: Vec<(&[u8], &str, usize)> = vec![];
    let mut first = [false; 256];
    for (name, secret) in secrets {
        for (number, piece) in secret.as_chunks::<8>().0.iter().enumerate() {
            pieces.push((piece, name, number * 8));
            first[usize::from(piece[0])] = true;
        }
    }
    for (place, window) in memory.windows(8).enumerate() {
        if first[usize::from(window[0])]
            && let Some((_, name, byte)) = pieces.iter().find(|(piece, ..)| *piece == window)
        {
            return Err(format!("no {name} in memory (byte {byte} is at {place:#x})").into());
        }
    }
    Ok(())
}

/// The size of the screen in cells, as the main loop has written it after `before`.
fn cells(text: &str, before: &str) -> Result<(String, String)> {
    let found = crate::pattern::find(text, &format!(r"{}, (\d+)x(\d+) cells", escape(before)))?;
    let found = found.ok_or("a size of the screen")?;
    Ok((found.group(1).into(), found.group(2).into()))
}

/// An error unless both are the same.
fn same<T: PartialEq + std::fmt::Debug>(what: &str, got: &T, want: &T) -> Result<()> {
    if got == want {
        return Ok(());
    }
    Err(format!("{what}: {want:?}, got {got:?}").into())
}

/// An error with this text if something is not so.
fn must(good: bool, missing: &str) -> Result<()> {
    if good { Ok(()) } else { Err(missing.into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique() {
        let mut names: Vec<_> = all().iter().map(|case| case.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 64);
        assert!(NEED_TESTS.iter().all(|name| names.contains(name)));
        assert_eq!(for_release().len(), 37);
    }

    #[test]
    fn secrets_in_memory() {
        let secret: Vec<u8> = (1..=20).collect();
        let secrets = [("other", &b"xyz"[..]), ("key", &secret)];
        let mut memory = vec![0; 100];
        memory[50..55].copy_from_slice(b"there");
        assert!(
            left_in(&memory, b"nothing", &secrets)
                .unwrap_err()
                .0
                .contains("copy of the memory")
        );
        assert_eq!(left_in(&memory, b"there", &secrets), Ok(()));
        // Seven bytes can be there by chance.
        memory[71..78].copy_from_slice(&secret[8..15]);
        assert_eq!(left_in(&memory, b"there", &secrets), Ok(()));
        memory[78] = secret[15];
        let found = left_in(&memory, b"there", &secrets).unwrap_err().0;
        assert_eq!(found, "no key in memory (byte 8 is at 0x47)");
        // Also at the very end.
        memory.fill(0);
        memory[..5].copy_from_slice(b"there");
        memory[92..].copy_from_slice(&secret[..8]);
        assert!(left_in(&memory, b"there", &secrets).is_err());
    }

    #[test]
    fn names_of_keys() {
        assert_eq!(keys("tab ret"), "sendkey tab\nsendkey ret\n");
        assert_eq!(letters("a.1/"), "a dot 1 slash");
    }
}
