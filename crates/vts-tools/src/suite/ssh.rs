//! Logins to OpenSSH's `sshd` on this computer (`sshd.rs`).

use std::fs;

use super::{
    MAIN_LOOP, REPORT, Test, cards, cells, dump, keys, left_in_memory, letters, must, same,
};
use crate::Result;
use crate::command::{run, text};
use crate::pattern::{check, escape, find, find_all};
use crate::probe;
use crate::qemu::Boot;
use crate::sshd::{SCRIPT, Sshd, hex, make_key, secret_of, test_key};
use crate::temp::TempDir;
use crate::value::json;

/// The end of the line has to be there, too.
pub(super) const CLOSED: &str = "ssh: session closed\r\n";
/// QEMU's own network: this computer is 10.0.2.2 there.
const NETWORK: [&str; 8] = [
    "-netdev",
    "user,id=lan",
    "-device",
    "usb-hub,port=1",
    "-device",
    "usb-net,netdev=lan,port=1.1",
    "-device",
    "usb-kbd,port=1.2",
];

/// With the host on the command line.
fn without_card(sshd: &Sshd, seed: &[u8; 32], until: &str) -> Boot {
    let host = format!(
        "vts.ssh={}@10.0.2.2:{} vts.lang=pl_PL",
        sshd.user, sshd.port
    );
    boot(&format!("{host} {}", test_key(seed)), until)
}

/// With the host in the settings on the card, and without a `seed` the key as well.
pub(super) fn with_card(card: &std::path::Path, seed: Option<&[u8; 32]>, until: &str) -> Boot {
    boot(&seed.map(test_key).unwrap_or_default(), until).with(&["-drive", &cards::drive(card)])
}

fn boot(cmdline: &str, until: &str) -> Boot {
    Boot::new(format!("{cmdline} vts.keylog=on"), until)
        .seconds(40)
        .with(&NETWORK)
}

/// Say yes to the host key. The question comes before or after the keyboard is found; both are
/// there by the next report.
pub(super) fn accept(boot: Boot) -> Boot {
    boot.wait("ssh: host key SHA256").on(REPORT, keys("y"))
}

/// The section `[host]` of `terminal.toml`.
pub(super) fn host(sshd: &Sshd) -> String {
    host_at(sshd, sshd.port)
}

pub(super) fn host_at(sshd: &Sshd, port: u16) -> String {
    format!(
        "\n[host]\nname = \"10.0.2.2\"\nport = {port}\nuser = \"{}\"\n",
        sshd.user
    )
}

/// Log in with a key made for this run. The script on the host writes down the terminal's size,
/// `LANG`, `TERM` and `COLORTERM`, sends more than a window of text, waits for a typed line and
/// ends with status 7.
pub(super) fn session(t: &mut Test<'_>) -> Result<()> {
    let sshd = Sshd::new(SCRIPT)?;
    let boot = without_card(&sshd, &sshd.seed, CLOSED);
    whole_session(t, &sshd, boot, "rotation 0", "pl_PL").map(drop)
}

fn whole_session(
    t: &mut Test<'_>,
    sshd: &Sshd,
    boot: Boot,
    shown: &str,
    lang: &str,
) -> Result<String> {
    // By the time of the report after the start all the output is there.
    let text = t.boot(
        &accept(boot)
            .wait("ssh: session open")
            .on(REPORT, keys("o k ret")),
    )?;
    check(
        &text,
        &[
            &format!(r"ssh: host key {}\n", escape(&sshd.fingerprint)),
            r"ssh: logged in\n",
            r"ssh: session open\n",
            r"ssh: shell ended, status 7\n",
            r"ssh: session closed\n",
        ],
    )?;
    must(!text.contains(&hex(&sshd.seed)), "a log without the key")?;
    must(!text.contains("key: 0x"), "a log without what is typed")?;
    let (columns, rows) = cells(&text, shown)?;
    let want = format!("{lang}.UTF-8 xterm-256color truecolor {rows} {columns} ok");
    same("text from the shell", &sshd.result(), &want)?;
    Ok(text)
}

/// The probe for the real board (`probe.rs`) examines the terminal in QEMU, without a pause and
/// without typing.
pub(super) fn probe(t: &mut Test<'_>) -> Result<()> {
    let tool = std::env::current_exe()?;
    let script = format!(
        "#!/bin/sh\nexec '{}' probe '{{out}}' --idle 0 --typing 0\n",
        tool.display()
    );
    let sshd = Sshd::new(&script)?;
    let text = t.boot(&accept(without_card(&sshd, &sshd.seed, CLOSED)))?;
    check(&text, &[r"ssh: shell ended, status 0\n"])?;
    let results = json(&sshd.result())?;
    must(
        probe::is_done(&sshd.file("out")) && results.get("failed").list().is_empty(),
        &format!("a probe without failures, got {}", results.to_json()),
    )
}

/// Everything the session needs comes from `terminal.toml`: the host, a fixed address (DHCP
/// would give another one), language, font and rotation.
pub(super) fn settings_file(t: &mut Test<'_>) -> Result<()> {
    let sshd = Sshd::new(SCRIPT)?;
    let dir = TempDir::new()?;
    let settings = format!(
        r#"{}[terminal]
language = "uk_UA"
font = "8x16"
rotation = 270
[keyboard]
layouts = ["us", "pl"]
switch = "caps-lock"
[network]
address = "10.0.2.77/24"
router = "10.0.2.2"
dns = ["10.0.2.3"]
ipv6 = false
"#,
        host(&sshd)
    );
    let card = cards::with(&dir, &settings, &[])?;
    let boot = with_card(&card, Some(&sshd.seed), CLOSED);
    let text = whole_session(t, &sshd, boot, "rotation 270", "uk_UA")?;
    check(
        &text,
        &[
            r"settings: terminal.toml, \d+ bytes, 0 problem\(s\)\n",
            r"keyboard: layouts us pl, caps-lock switches\n",
            r"rotation 270, \d+x\d+ cells of 8x16",
            r"self-test: OK\n",
            MAIN_LOOP,
            r"network: link .*; address 10\.0\.2\.77/24",
        ],
    )?;
    check(
        &text,
        &[
            r"network: IPv6 is off\n",
            r"network: fixed address 10\.0\.2\.77/24, router 10\.0\.2\.2\n",
            r"network: DNS 10\.0\.2\.3\n",
        ],
    )?;
    let other = text.contains("from DHCP") || find(&text, "network: address .*:")?.is_some();
    must(!other, "no other address")
}

/// The key of the host is asked about once and kept on the card, where ssh-keygen finds it. At
/// the next boot nobody asks, and a host with another key is refused, until the user makes the
/// menu forget the old one.
pub(super) fn known_hosts(t: &mut Test<'_>) -> Result<()> {
    let first = Sshd::new(SCRIPT)?;
    let dir = TempDir::new()?;
    let card = cards::with(&dir, &host(&first), &[])?;
    let fingerprint = format!(r"ssh: host key {}\n", escape(&first.fingerprint));
    let boot = || with_card(&card, Some(&first.seed), "ssh: session open");
    let text = t.boot(&accept(boot()))?;
    check(
        &text,
        &[&fingerprint, r"ssh: host key saved\n", r"ssh: logged in\n"],
    )?;
    let text = t.boot(&boot())?;
    check(
        &text,
        &[&fingerprint, r"ssh: host key known\n", r"ssh: logged in\n"],
    )?;

    let port = first.port;
    drop(first);
    let second = Sshd::on(SCRIPT, port)?;
    let boot = with_card(&card, Some(&second.seed), "ssh: session open")
        .wait("ssh: the host key is not the right one\r\n")
        .on(REPORT, keys("print"))
        .on("setup: open", keys("tab tab tab tab tab ret y"))
        .wait("host's key is forgotten")
        .on(REPORT, keys("esc"))
        .on("setup: closed", keys("ret"));
    let text = t.boot(&accept(boot))?;
    check(
        &text,
        &[
            "ssh: host key SHA256",
            r"the host key is not the right one\n",
            r"setup: the host's key is forgotten\n",
            r"setup: closed\n",
            r"ssh: host key saved\n",
            r"ssh: logged in\n",
        ],
    )?;
    let file = cards::file(&card, "known_hosts")?;
    let lines = String::from_utf8_lossy(&file);
    must(
        lines.lines().count() == 1,
        &format!("one line for the host, got {lines:?}"),
    )?;
    let found = dir.join("known_hosts");
    fs::write(&found, &file)?;
    let host = format!("[10.0.2.2]:{port}");
    let said = text_of_lookup(&host, &found)?;
    must(
        said.contains(&second.fingerprint),
        &format!("the new key for the host, got {said:?}"),
    )
}

/// What ssh-keygen finds about a host.
fn text_of_lookup(host: &str, file: &std::path::Path) -> Result<String> {
    text(
        "ssh-keygen",
        &[
            "-l".as_ref(),
            "-F".as_ref(),
            host.as_ref(),
            "-f".as_ref(),
            file.as_os_str(),
        ],
    )
}

/// The seed file is written after the first host key was saved, used at the next boot and not
/// changed there. Both times nothing of it is left in the memory.
pub(super) fn seed_file(t: &mut Test<'_>) -> Result<()> {
    let sshd = Sshd::new(SCRIPT)?;
    let dir = TempDir::new()?;
    let card = cards::with(&dir, &host(&sshd), &[])?;
    let copy = dir.join("memory");
    let boot = || with_card(&card, Some(&sshd.seed), "nothing");
    let seed_is_only_on_the_card = || -> Result<Vec<u8>> {
        let seed = cards::file(&card, "random.seed")?;
        let mut different = seed.clone();
        different.sort_unstable();
        different.dedup();
        let good = seed.len() == 32 && different.len() >= 16;
        must(
            good,
            &format!("32 random bytes on the card, got {}", seed.len()),
        )?;
        left_in_memory(&copy, "name = \"10.0.2.2\"", &[("seed", &seed)])?;
        Ok(seed)
    };

    let text = t.boot(&accept(boot()).on("random: seed file saved", dump(&copy)))?;
    check(
        &text,
        &[r"ssh: host key saved\n", r"random: seed file saved\n"],
    )?;
    let first = seed_is_only_on_the_card()?;
    fs::remove_file(&copy)?;

    let text = t.boot(&boot().on("ssh: session open", dump(&copy)))?;
    check(
        &text,
        &[r"random: seed file in use\n", r"ssh: host key known\n"],
    )?;
    let second = seed_is_only_on_the_card()?;
    must(first == second, "the same seed file after the second boot")
}

/// Log in with a key that ssh-keygen made, from the card: once without a passphrase and once
/// with one, which is typed. Afterwards neither the secret key as it is in the file nor the
/// passphrase is left in the memory.
pub(super) fn key_login(t: &mut Test<'_>) -> Result<()> {
    let phrase = "kwz7hdqv";
    let sshd = Sshd::new(SCRIPT)?;
    let dir = TempDir::new()?;
    let key = dir.join("key");
    make_key(&key)?;
    sshd.let_in(&fs::read(dir.join("key.pub"))?)?;
    let (seed, line) = secret_of(&key)?;
    let secrets: [(&str, &[u8]); 3] = [
        ("key", &seed),
        ("key's file", &line),
        ("passphrase", phrase.as_bytes()),
    ];

    let open = TempDir::new()?;
    let card = cards::with(&open, &host(&sshd), &[("id_ed25519", &fs::read(&key)?)])?;
    let copy = open.join("memory");
    let text =
        t.boot(&accept(with_card(&card, None, "nothing")).on("ssh: session open", dump(&copy)))?;
    check(&text, &[r"ssh: key read\n", r"ssh: logged in\n"])?;
    left_in_memory(&copy, "name = \"10.0.2.2\"", &secrets)?;
    drop(open);

    let lock = [
        "-q",
        "-p",
        "-P",
        "",
        "-N",
        phrase,
        "-Z",
        "chacha20-poly1305@openssh.com",
        "-f",
    ];
    run(
        "ssh-keygen",
        &[&lock.map(std::path::Path::new)[..], &[&key]].concat(),
    )?;
    let locked = TempDir::new()?;
    let card = cards::with(&locked, &host(&sshd), &[("id_ed25519", &fs::read(&key)?)])?;
    let copy = locked.join("memory");
    // The question for the passphrase comes when the host key was saved.
    let boot = accept(with_card(&card, None, "nothing"))
        .wait("random: seed file saved")
        .on(REPORT, keys(&format!("{} ret", letters(phrase))))
        .on("ssh: session open", dump(&copy));
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            r"ssh: unlocking the key\n",
            r"ssh: key unlocked\n",
            r"ssh: logged in\n",
        ],
    )?;
    left_in_memory(&copy, "name = \"10.0.2.2\"", &secrets)
}

/// A key that the host does not know, and no password asked for: the session ends with a
/// message, and Enter tries again without asking about the host.
pub(super) fn refused(t: &mut Test<'_>) -> Result<()> {
    let sshd = Sshd::new(SCRIPT)?;
    let boot = accept(without_card(&sshd, &[0; 32], "nothing"))
        .on("ssh: error: no way left", keys("ret"))
        .on("ssh: error: no way left", "quit");
    let text = t.boot(&boot)?;
    let once = ["ssh: host key SHA256:", "ssh: error: no way left"];
    check(&text, &[once, once].concat())
}

/// The picture waits for the end of an update (mode 2026), also when the updates come without a
/// pause. One that takes long is shown on the way, and only one that never ends is cut.
pub(super) fn synchronized_updates(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
i=0
while [ $i -lt 100 ]; do
    printf '\033[?2026h\033[2J'
    sleep 0.04
    printf '\033[Hmenu\033[?2026l'
    i=$((i + 1))
done
page=$(printf '\033[?2026h\033[2J\033[H'; seq 1000 1400; printf '\033[?2026l')
i=0
while [ $i -lt 1500 ]; do
    echo "$page"
    i=$((i + 1))
done
i=0
while [ $i -lt 10 ]; do
    printf '\033[?2026hlong'
    sleep 0.3
    printf '\033[?2026l'
    i=$((i + 1))
done
printf '\033[?2026hno end'
read line
echo "$line" >> "{out}"
"#;
    let sshd = Sshd::new(script)?;
    // The last update has no end, so its cut says that all the output has arrived. A busy
    // computer takes long for it.
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .wait("ssh: session open")
        .on("shown unfinished, 1 cut", keys("a ret"))
        .seconds(120);
    let text = t.boot(&boot)?;
    check(&text, &[r"ssh: session open\n", r"ssh: session closed\n"])?;
    let counts = find_all(
        &text,
        r"held in (\d+) frames, (\d+) shown unfinished, (\d+) cut",
    )?;
    let last = counts.last().ok_or("a count of the frames that waited")?;
    let number = |n| last.group(n).parse().unwrap_or(0);
    let good = number(1) >= 100 && number(2) >= 30 && number(3) == 1;
    must(
        good,
        &format!(
            "held in 100 frames, 30 shown unfinished, or more, and 1 cut, got {}",
            last.all()
        ),
    )
}

/// A few KB from the host that are as much work as megabytes of text. The main loop goes on
/// between them, or the watchdog would restart the board.
pub(super) fn much_work(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
while :; do
    printf 'x\033[65535b\033#8\033[2J\033[99S\033[3J\033c'
done &
read line
kill $!
echo "$line" >> "{out}"
"#;
    let sshd = Sshd::new(script)?;
    // The report is about the second before it.
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .wait("ssh: session open")
        .wait(REPORT)
        .on(REPORT, keys("a ret"));
    let text = t.boot(&boot)?;
    check(&text, &[r"ssh: session open\n", r"ssh: session closed\n"])?;
    let times = find_all(&text, r"parser avg \d+ max (\d+) us")?;
    let longest = times
        .iter()
        .filter_map(|f| f.group(1).parse().ok())
        .max()
        .unwrap_or(0);
    must(
        (1..200_000).contains(&longest),
        &format!("a parser phase of 200 ms at most, got {longest} us"),
    )
}

/// The host puts a text into the clipboard that is far longer than the queue for keys, and
/// Shift+Insert gives it back, with the marks of a paste around it.
pub(super) fn clipboard(t: &mut Test<'_>) -> Result<()> {
    let text: String = (1..=3000).map(|n| format!("{n}\r")).collect();
    let want = format!("\x1b[200~{text}\x1b[201~k");
    let script = r#"#!/bin/sh
stty raw -echo
printf '\033]52;c;%s\007\033[?2004h' "$(seq 1 3000 | base64 | tr -d '\n')"
head -c {length} > "{out}.new"
mv "{out}.new" "{out}"
"#;
    let sshd = Sshd::new(&script.replace("{length}", &want.len().to_string()))?;
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .wait("ssh: session open")
        .wait(REPORT)
        .on(REPORT, keys("shift-insert k"));
    let text = t.boot(&boot)?;
    check(&text, &[r"ssh: session open\n", r"ssh: session closed\n"])?;
    must(sshd.result() == want, "the whole text back, then the key")
}

/// Two lines for a program without mode 2004: after N nothing is pasted, another key goes to the
/// host in place of the lines, and after Y they are pasted.
pub(super) fn paste_question(t: &mut Test<'_>) -> Result<()> {
    let want = "xa\rbk";
    let script = r#"#!/bin/sh
stty raw -echo
printf '\033]52;c;%s\007' "$(printf 'a\nb' | base64)"
head -c {length} > "{out}.new"
mv "{out}.new" "{out}"
"#;
    let sshd = Sshd::new(&script.replace("{length}", &want.len().to_string()))?;
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .wait("ssh: session open")
        .wait(REPORT)
        .on(REPORT, keys("shift-insert n shift-insert x"))
        .on(REPORT, keys("shift-insert y k"));
    let text = t.boot(&boot)?;
    check(&text, &[r"ssh: session open\n", r"ssh: session closed\n"])?;
    same("only what was meant", &sshd.result().as_str(), &want)
}

/// A program that wants to know of clicks, the wheel and movement with a button held.
pub(super) fn mouse(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
printf '\033[?1002h\033[?1006h'
IFS= read -r line
printf '%s\n' "$line" > "{out}"
"#;
    let sshd = Sshd::new(script)?;
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .with(&["-device", "usb-mouse,port=1.3"])
        .wait("ssh: session open")
        // QEMU puts movement that follows at once into the report of the button.
        .on(REPORT, "mouse_button 1")
        .on(
            REPORT,
            ["mouse_move 64 0", "mouse_button 0", "mouse_move 0 0 1"].join("\n"),
        )
        .on(REPORT, keys("ret"));
    let text = t.boot(&boot)?;
    check(&text, &[r"ssh: session open\n", r"ssh: session closed\n"])?;
    let sent = sshd.result();
    let numbers: Vec<u16> = sent
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .collect();
    let [_, x, y, _, to, ..] = numbers[..] else {
        return Err(format!("no reports: {sent:?}").into());
    };
    let want = format!("\x1b[<0;{x};{y}M\x1b[<32;{to};{y}M\x1b[<0;{to};{y}m\x1b[<64;{to};{y}M\n");
    same("press, movement, release, wheel", &sent, &want)?;
    // 8 cells are 64 pixels. Such a jump is fast, so it goes further, at most 4 times.
    must((x + 9..=x + 32).contains(&to), "a fast movement")
}

/// A double click on a word, wherever the pointer is, and a click with the middle button, which
/// pastes the word.
pub(super) fn mouse_select(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
yes "$(printf '%070d' 0)" | head -n 60
IFS= read -r line
printf '%s\n' "$line" > "{out}"
"#;
    let sshd = Sshd::new(script)?;
    // 4 is the middle button here.
    let clicks = [1, 0, 1, 0, 4, 0].map(|buttons| format!("mouse_button {buttons}"));
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .with(&["-device", "usb-mouse,port=1.3"])
        .wait("ssh: session open")
        .on(REPORT, clicks.join("\n"))
        .on(REPORT, keys("ret"));
    let text = t.boot(&boot)?;
    check(&text, &[r"ssh: session open\n", r"ssh: session closed\n"])?;
    let want = format!("{}\n", "0".repeat(70));
    same("the word", &sshd.result(), &want)
}

/// A line that has scrolled away is copied with the keyboard and pasted. The keys of copy mode
/// do not reach the host.
pub(super) fn copy_mode(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
seq 1 200
IFS= read -r line
printf '%s\n' "$line" > "{out}"
"#;
    let sshd = Sshd::new(script)?;
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .wait("ssh: session open")
        .on(REPORT, keys("ctrl-shift-spc pgup pgup spc end ret"))
        .on(REPORT, keys("shift-insert ret"));
    let text = t.boot(&boot)?;
    check(&text, &[r"ssh: session open\n", r"ssh: session closed\n"])?;
    // The last of 30 rows is empty and the one above has 200, so the first has 172. Another
    // page is 29 rows.
    same("the line", &sshd.result(), &"143\n".to_string())
}

/// Enter, held after it has left copy mode, does not repeat at the host.
pub(super) fn held_enter(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
echo ready
IFS= read -r line
printf '%s\n' "$line" > "{out}"
"#;
    let sshd = Sshd::new(script)?;
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .wait("ssh: session open")
        .on(REPORT, keys("ctrl-shift-spc"))
        .on(REPORT, "sendkey ret 1500\n")
        .on(REPORT, keys("x ret"));
    t.boot(&boot)?;
    same("the line", &sshd.result(), &"x\n".to_string())
}

/// A key held in copy mode does not repeat at the host when the host closes the view, here by
/// going to the alternate screen.
pub(super) fn held_key_view_closed(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
IFS= read -r go
sleep 3
printf '\033[?1049h'
IFS= read -r line
printf '%s\n' "$line" > "{out}"
"#;
    let sshd = Sshd::new(script)?;
    // The key goes down before the host switches and is still down when it does.
    let held = format!("{}sendkey a 8000\n", keys("g ret ctrl-shift-spc"));
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .wait("ssh: session open")
        .on(REPORT, held)
        .wait(REPORT)
        .on(REPORT, keys("x ret"));
    t.boot(&boot)?;
    same("the line", &sshd.result(), &"x\n".to_string())
}

/// A key held for 1.5 s repeats at the host: after 0.5 s, 30 times a second at most. QEMU may
/// be slower.
pub(super) fn held_key(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
IFS= read -r line
printf '%s\n' "$line" > "{out}"
"#;
    let sshd = Sshd::new(script)?;
    let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
        .wait("ssh: session open")
        .on(REPORT, "sendkey a 1500\n")
        .on(REPORT, keys("ret"));
    t.boot(&boot)?;
    let line = sshd.result();
    let line = line.trim_end();
    must(
        line.bytes().all(|b| b == b'a') && (10..=40).contains(&line.len()),
        &format!("repeats of one key, not {line:?}"),
    )
}

/// Output from the host turns the screen on, and a key is sent as always then.
pub(super) fn screen_off_host(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
sleep 65
echo here
read line
echo "$line" >> "{out}"
"#;
    let sshd = Sshd::new(script)?;
    let dir = TempDir::new()?;
    let card = cards::with(
        &dir,
        &format!("{}[terminal]\nscreen_off = 1\n", host(&sshd)),
        &[],
    )?;
    let boot = accept(with_card(&card, Some(&sshd.seed), CLOSED)).seconds(120);
    let text = t.boot(&boot.on("screen: on", keys("a ret")))?;
    check(
        &text,
        &[
            r"ssh: session open\n",
            r"screen: off after \d+ us\n",
            r"screen: on after \d+ us\n",
            r"ssh: session closed\n",
        ],
    )?;
    same("text in the shell", &sshd.result().trim(), &"a")
}
