//! The setup menu, and the screen that goes off.

use std::fs;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;

use super::ssh::{CLOSED, accept, host, host_at, with_card};
use super::{
    MAIN_LOOP, REPORT, Test, cards, cells, dump, keys, left_in_memory, letters, must, same,
};
use crate::command::{run, text};
use crate::pattern::{check, escape};
use crate::qemu::Boot;
use crate::sshd::{SCRIPT, Sshd, private, secret_of, test_key};
use crate::temp::TempDir;
use crate::{Result, root};

/// Make a key in the setup menu, with a passphrase. The next connection offers it without
/// asking, ssh-keygen can open it, the next boot logs in with it, and neither the secret key nor
/// the passphrase is left in the memory.
pub(super) fn new_key(t: &mut Test<'_>) -> Result<()> {
    let phrase = "kwz7hdqv";
    let typed = keys(&format!("{} ret", letters(phrase)));
    let sshd = Sshd::new(SCRIPT)?;
    let dir = TempDir::new()?;
    let card = cards::with(&dir, &host(&sshd), &[])?;
    let copy = dir.join("memory");
    // The host takes no passwords and knows no key of ours yet, so the login ends.
    let boot = accept(with_card(&card, None, "nothing"))
        .wait("ssh: error")
        .on(REPORT, keys("print"))
        .on("setup: open", keys("tab tab tab tab ret"))
        .on(REPORT, typed.repeat(2))
        .on("setup: ssh key saved", keys("esc esc"))
        .on("setup: closed", keys("ret"))
        .wait("ssh: host key known")
        .wait("ssh: error")
        .on(REPORT, dump(&copy));
    let log = t.boot(&boot)?;
    let want = [
        r"ssh: host key saved\n",
        r"setup: ssh key saved\n",
        r"ssh: host key known\n",
        "ssh: error",
    ];
    check(&log, &want)?;

    let key = dir.join("key");
    private(&key, 0o600, &cards::file(&card, "id_ed25519")?)?;
    let open = ["-q", "-p", "-P", phrase, "-N", "", "-f"].map(Path::new);
    run("ssh-keygen", &[&open[..], &[&key]].concat())?;
    let public = text("ssh-keygen", &[Path::new("-y"), Path::new("-f"), &key])? + "\n";
    let on_card = cards::file(&card, "id_ed25519.pub")?;
    same(
        "the public key on the card",
        &String::from_utf8_lossy(&on_card).as_ref(),
        &public.as_str(),
    )?;
    let (seed, line) = secret_of(&key)?;
    let secrets: [(&str, &[u8]); 3] = [
        ("key", &seed),
        ("open key file", &line),
        ("passphrase", phrase.as_bytes()),
    ];
    left_in_memory(&copy, "name = \"10.0.2.2\"", &secrets)?;

    sshd.let_in(public.as_bytes())?;
    let boot = with_card(&card, None, "ssh: session open")
        .wait("ssh: host key known")
        .on(REPORT, typed);
    check(
        &t.boot(&boot)?,
        &[r"ssh: key unlocked\n", r"ssh: logged in\n"],
    )
}

/// The menu types the public key into the session: the line, marked as pasted because the host
/// asks for it, and a command that adds it. The host runs that one, with another home.
pub(super) fn type_key(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
printf '\033[?2004h'
read -r pasted
printf '\033[?2004l'
read -r command
HOME="{out}.home" sh -c "$command"
printf '%s' "$pasted" > "{out}.new"
mv "{out}.new" "{out}"
"#;
    let sshd = Sshd::new(script)?;
    let home = sshd.file("out.home");
    fs::create_dir(&home)?;
    let dir = TempDir::new()?;
    let card = cards::with(&dir, &host(&sshd), &[])?;
    let to_key = keys("tab tab tab tab ret");
    let boot = accept(with_card(&card, Some(&sshd.seed), CLOSED))
        .wait("ssh: session open")
        .on(REPORT, keys("print"))
        .on("setup: open", to_key.clone())
        .on(REPORT, keys("ret y"))
        .on("setup: ssh key saved", keys("1"))
        .on("setup: closed", keys("ret print"))
        .on("setup: open", to_key)
        .on(REPORT, keys("2"))
        .on("setup: closed", keys("ret"));
    let typed = r"setup: the public key is typed\nsetup: closed\n";
    let want = [
        r"setup: ssh key saved\n",
        typed,
        typed,
        r"ssh: shell ended, status 0\n",
    ];
    check(&t.boot(&boot)?, &want)?;
    let file = cards::file(&card, "id_ed25519.pub")?;
    let line = String::from_utf8_lossy(&file).trim().to_string();
    must(!line.is_empty(), "a public key on the card")?;
    same(
        "the pasted line",
        &sshd.result(),
        &format!("\x1b[200~{line}\x1b[201~"),
    )?;
    let added = fs::read_to_string(home.join(".ssh/authorized_keys")).unwrap_or_default();
    same("authorized_keys", &added, &format!("\n{line}\n"))
}

/// Without a host the menu opens by itself, the host is typed there and saved, and the terminal
/// connects at once. Opened again during the session, the menu keeps its keys to itself, and the
/// session goes on in it.
pub(super) fn menu(t: &mut Test<'_>) -> Result<()> {
    let old = "# Mine.\n[terminal]\nrotation = 270 # as it stands\n";
    let sshd = Sshd::new(SCRIPT)?;
    let dir = TempDir::new()?;
    let card = cards::with(&dir, old, &[])?;
    let port = letters(&sshd.port.to_string());
    let typed = format!(
        "tab ret {} ret tab ret ctrl-u {port} ret tab ret {} ret home ret",
        letters("10.0.2.2"),
        letters(&sshd.user)
    );
    let boot = with_card(&card, Some(&sshd.seed), CLOSED)
        .wait("setup: open by itself")
        .on(REPORT, keys(&typed));
    let boot = accept(boot)
        .wait("ssh: session open")
        .on(REPORT, keys("ctrl-shift-f3"))
        .on("setup: open", keys("x tab tab tab tab tab tab left esc y"))
        .on("setup: closed", keys("o k ret"));
    check(
        &t.boot(&boot)?,
        &[
            r"setup: open by itself\n",
            r"setup: other settings in use\nsetup: closed\n",
            r"ssh: host key saved\n",
            r"ssh: logged in\n",
            r"ssh: session open\n",
            r"setup: open\n",
            r"setup: other settings in use\nsetup: closed\n",
            r"ssh: shell ended, status 7\n",
        ],
    )?;
    let result = sshd.result();
    must(
        result.ends_with(" ok"),
        &format!("only what was typed for the host, got {result:?}"),
    )?;
    let first = format!("{old}{}", host(&sshd));
    let second = first.replace("it stands\n", "it stands\nlanguage = \"pl_PL\"\n");
    let file = |name| cards::file(&card, name).map(|f| String::from_utf8_lossy(&f).into_owned());
    same("terminal.toml", &file("terminal.toml")?, &second)?;
    same("terminal.toml.bak", &file("terminal.toml.bak")?, &first)
}

/// The menu opens when there is no network for 10 s, and closes when there is one, but not if
/// the user has begun to work in it. It opens again when the host does not answer, and with the
/// right port in it the terminal connects at once.
pub(super) fn by_itself(t: &mut Test<'_>) -> Result<()> {
    let sshd = Sshd::new(SCRIPT)?;
    // Nobody answers there once it is closed.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port();
    let boot = |card: &Path, until: &str| {
        Boot::new(test_key(&sshd.seed), until)
            .seconds(60)
            .with(&[
                "-netdev",
                "user,id=lan",
                "-device",
                "usb-hub,port=1",
                "-device",
                "usb-kbd,port=1.2",
            ])
            .with(&["-drive", &cards::drive(card)])
    };
    let plug_in = "device_add usb-net,netdev=lan,port=1.1";

    let dir = TempDir::new()?;
    let card = cards::with(&dir, &host_at(&sshd, port), &[])?;
    let right_port = format!(
        "tab tab ret ctrl-u {} ret home ret",
        letters(&sshd.port.to_string())
    );
    let untouched = boot(&card, "ssh: session open")
        .wait("setup: open by itself")
        .on(REPORT, plug_in)
        .wait("ssh: NoAnswer")
        .wait("setup: open by itself")
        .on(REPORT, keys(&right_port));
    let text = t.boot(&accept(untouched))?;
    check(
        &text,
        &[
            r"self-test: Adapter\n",
            r"setup: open by itself\n",
            r"ssh: NoAnswer\n",
            r"setup: closed\nsetup: open by itself\n",
            r"setup: other settings in use\n",
            r"ssh: logged in\n",
        ],
    )?;

    let dir = TempDir::new()?;
    let card = cards::with(&dir, &host_at(&sshd, port), &[])?;
    let touched = boot(&card, "nothing")
        .on("setup: open by itself", keys("tab"))
        .on(REPORT, plug_in)
        .wait("ssh: NoAnswer")
        .wait(REPORT)
        .on(REPORT, "quit");
    let text = t.boot(&touched)?;
    check(&text, &[r"setup: open by itself\n", r"ssh: NoAnswer\n"])?;
    must(!text.contains("setup: closed"), "a menu that stays open")
}

/// Rotation, font and network change in the menu without a restart: the shell learns the new
/// size, and after the loss of the old address the next login comes from the new one.
pub(super) fn live(t: &mut Test<'_>) -> Result<()> {
    let script = r#"#!/bin/sh
stty -echo
read line
size=$(stty size)
# The corner of the screen, as the terminal sees it.
stty raw
printf '\033[999;999H\033[6n'
corner=$(dd bs=1 count=8 2>/dev/null | tr -d '\033')
stty -raw
echo "$size $line $corner" >> "{out}"
read line
"#;
    let sshd = Sshd::new(script)?;
    let dir = TempDir::new()?;
    let card = cards::with(&dir, &host(&sshd), &[])?;
    let address = letters("10.0.2.77/24");
    let boot = accept(with_card(&card, Some(&sshd.seed), "nothing").seconds(70))
        .wait("ssh: session open")
        .on(REPORT, keys("print"))
        // 8x16 comes after "automatic", and rotation 90 after 0.
        .on(
            "setup: open",
            keys("tab tab tab tab tab tab tab spc tab spc esc y"),
        )
        .on("setup: closed", keys("a ret"))
        .on(REPORT, keys("print"))
        .on(
            "setup: open",
            keys(&format!("end up up up ret {address} ret esc y")),
        )
        .wait("setup: closed")
        .on("ssh: Lost", keys("ret"))
        .on("ssh: session open", "quit");
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            r"rotation 0, \d+x\d+ cells",
            r"ssh: session open\n",
            r"rotation 90, \d+x\d+ cells of 8x16",
            r"another picture after \d+ ms\n",
            MAIN_LOOP,
            r"network: fixed address 10\.0\.2\.77/24\n",
            r"ssh: Lost\n",
            r"ssh: logged in\n",
            r"ssh: session open\n",
        ],
    )?;
    let (columns, rows) = cells(&text, "rotation 90")?;
    let want = format!("{rows} {columns} a [{rows};{columns}R");
    same(
        "the new size in the shell",
        &sshd.result().trim(),
        &want.as_str(),
    )
}

/// Another display mode goes to `config.txt`, and the terminal restarts by itself, without
/// holding the boot log.
pub(super) fn display(t: &mut Test<'_>) -> Result<()> {
    let dir = TempDir::new()?;
    let card = cards::with(&dir, "[terminal]\nfont = \"8x16\"\n", &[])?;
    let boot = Boot::new("", "nothing")
        .seconds(60)
        .with(&["-device", "usb-kbd,port=1", "-drive", &cards::drive(&card)])
        .wait("setup: open by itself")
        .on(REPORT, keys(&("tab ".repeat(13) + "ret")))
        .on(REPORT, keys("tab tab tab ret y"))
        .wait("setup: display mode saved, restart")
        .on("setup: open by itself", "quit");
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            r"setup: display mode saved, restart\n",
            r"random: seed file saved\n",
            "Last reset: wanted, for a new display mode",
            r"setup: open by itself\n",
        ],
    )?;
    must(
        !text.contains("holding this screen"),
        "a start without a wait",
    )?;
    let old = fs::read_to_string(root().join("boot/config.txt"))?;
    let new = format!("{old}hdmi_cvt=768 1024 60 1 0 0 1\nhdmi_group=2\nhdmi_mode=87\n");
    let file = |name| cards::file(&card, name).map(|f| String::from_utf8_lossy(&f).into_owned());
    same("config.txt with the new mode", &file("config.txt")?, &new)?;
    same("config.txt.bak", &file("config.txt.bak")?, &old)
}

/// After a minute without a key the screen goes off. The key that turns it on does nothing
/// else, also when it is held; the next one closes the menu. QEMU only answers the call.
pub(super) fn screen_off(t: &mut Test<'_>) -> Result<()> {
    let dir = TempDir::new()?;
    let card = cards::with(&dir, "[terminal]\nscreen_off = 1\n", &[])?;
    let boot = Boot::new("", "setup: closed\r\n")
        .seconds(100)
        .with(&["-device", "usb-kbd,port=1", "-drive", &cards::drive(&card)])
        .on("screen: off", "sendkey esc 1500")
        .wait(REPORT)
        .on(REPORT, keys("esc"));
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            r"setup: open by itself\n",
            r"screen: off after \d+ us\n",
            r"screen: on after \d+ us\n",
            &escape(REPORT),
            &escape(REPORT),
            r"setup: closed\n",
        ],
    )?;
    must(
        text.matches("screen: ").count() == 2,
        "the screen off and on once",
    )
}
