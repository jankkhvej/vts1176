//! Boots with nothing but the kernel, and its tests and benches (`vts.run=`).

use super::{COUNTED, IN_TIME, MAIN_LOOP, REPORT, Test, cards, must, same};
use crate::Result;
use crate::pattern::{check, find, find_all};
use crate::qemu::Boot;
use crate::temp::TempDir;

/// The boot gets past the MMU, a timed sleep wakes up through the timer interrupt, the check
/// of the terminal engine fills the scrollback, trims it and frees it all, and the main loop
/// draws on two pages and logs its times.
pub(super) fn normal(t: &mut Test<'_>) -> Result<()> {
    let text = t.boot(
        &Boot::new("vts.run=demo vts.mode=hello", REPORT)
            .seconds(30)
            .with(&COUNTED),
    )?;
    check(
        &text,
        &[
            r"VTS1176 \d+\.\d+\.\d+\n",
            r"imprecise aborts: on\n",
            "mmu: on",
            r"memory: \d+ MB cleared in \d+ ms",
            r"heap: \d+ MB at 0x1000000\.\.0x[0-9a-f]+, self-test ok",
            "Last reset: power-on",
            // 10 to 19 ms, with at least one interrupt.
            r"timer: 10 ms sleep took 1\d{4} us, [1-9]\d* wake-up interrupt",
            "watchdog: on, 2000 ms",
            // Scrollback full, nothing dropped below the heap limit, a trim halves it, and all
            // memory comes back.
            "engine: 128x48, .*, 1000 lines of scrollback",
            r"engine: parsed \d+ KB",
            r"heap limit \d+ MB, 0 lines dropped",
            r"engine: trim dropped 500 lines, \d+ -> \d+ KB in use; all freed",
            r"cryptography: ok, \d+ ms",
            "sd: no card",
            "settings: no terminal.toml, using the defaults",
            r"main loop: \d+x\d+ framebuffer, rotation 0, \d+x\d+ cells",
            r"main loop: two pages in a \d+x\d+ buffer",
            IN_TIME,
        ],
    )
}

/// With nothing connected the self-test names what is missing, each cause once, and only then
/// the menu opens.
pub(super) fn self_test(t: &mut Test<'_>) -> Result<()> {
    let text = t.boot(&Boot::new("vts.mode=hello", "setup: open by itself").seconds(30))?;
    check(
        &text,
        &[
            r"memory: 7\d{3} samples fine",
            r"self-test: Card Keyboard Adapter\n",
            "setup: open by itself",
        ],
    )
}

/// A release goes on with the terminal.
pub(super) fn without_tests(t: &mut Test<'_>) -> Result<()> {
    let boot = Boot::new("vts.run=fb-bench vts.fault=undefined", REPORT)
        .seconds(30)
        .with(&COUNTED);
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            "vts.run=fb-bench: this is a release, without tests",
            "vts.fault=undefined: this is a release, without tests",
            IN_TIME,
        ],
    )
}

pub(super) fn one_page(t: &mut Test<'_>) -> Result<()> {
    let boot = Boot::new("vts.pages=1 vts.run=demo vts.mode=hello", REPORT)
        .seconds(30)
        .with(&COUNTED);
    let text = t.boot(&boot)?;
    check(&text, &["main loop: one page, drawn in sight", IN_TIME])
}

/// A frame begins 16 ms after the one before, or earlier when a timer is due, but never later.
/// The clock does not follow this computer's while the kernel sleeps, or waking up late here
/// would count as well.
pub(super) fn frame_starts(t: &mut Test<'_>) -> Result<()> {
    let boot = Boot::new("vts.run=demo vts.mode=hello", "nothing")
        .seconds(30)
        .with(&["-icount", "shift=0,sleep=off"])
        .wait(REPORT)
        .on(REPORT, "quit");
    let text = t.boot(&boot)?;
    let in_time = &format!(r"{IN_TIME}.*, starts at most 160\d\d us apart \(0 late\);");
    check(&text, &[in_time, in_time])
}

pub(super) fn display_test(t: &mut Test<'_>) -> Result<()> {
    let text = t.boot(&Boot::new("vts.run=display-test vts.mode=hello", "step 1:").seconds(30))?;
    check(&text, &["Last reset: power-on", "step 1:"])
}

/// All the RAM is filled, and after the restart it is found as it was. In QEMU nothing else
/// uses it; what the firmware does with it only the board can show.
pub(super) fn ram_test(t: &mut Test<'_>) -> Result<()> {
    let dir = TempDir::new()?;
    let card = cards::with_config(&dir)?;
    let boot = Boot::new("vts.run=ram-test vts.mode=hello", "no end of its own")
        .seconds(60)
        .with(&["-drive", &cards::drive(&card)])
        .wait("after the restart")
        .wait("after the restart")
        .on("display mode 1536x2048", "quit");
    let text = t.boot(&boot)?;
    check_ram_test(&text)
}

fn check_ram_test(text: &str) -> Result<()> {
    let filled =
        r"fill with run ([0-9a-f]{8}), \w+, wait (?:2 s|20 ms), (?:no )?check, display mode \S+";
    let found = r"run ([0-9a-f]{8}), last writes of each spot:(?: 20000)+ of 20000, (?:not )?read before\nram-test: after the restart: (\d+) of (\d+) KB kept, 0 more ranges";
    let filled: Vec<_> = find_all(text, filled)?
        .iter()
        .map(|f| f.group(1).to_string())
        .collect();
    let found = find_all(text, found)?;
    must(
        found.len() >= 2,
        "two restarts or more with all writes kept",
    )?;
    let runs: Vec<_> = found.iter().map(|f| f.group(1).to_string()).collect();
    same(
        "the runs that were written",
        &runs,
        &filled.into_iter().take(runs.len()).collect(),
    )?;
    for run in found {
        same("KB kept", &run.group(2), &run.group(3))?;
    }
    must(
        find(text, r"(?:wrong at|from 20 MB on:.* [1-9]\d*)")?.is_none(),
        "no wrong words",
    )?;
    check(text, &["nothing from an earlier run", "Last reset: wanted"])
}

/// The main loop looks after 128 MB of the RAM; the first pass finds it in order.
pub(super) fn ram_watch(t: &mut Test<'_>) -> Result<()> {
    let text = t.boot(&Boot::new("vts.run=ram-watch vts.mode=hello", " so far").seconds(90))?;
    check(
        &text,
        &[
            r"ram-watch: 0x\w+\.\.0x\w+ filled",
            MAIN_LOOP,
            "pass 1 over, 0 words wrong",
        ],
    )
}

/// The memory and drawing bench runs to the end. QEMU's times say nothing about the board.
pub(super) fn fb_bench(t: &mut Test<'_>) -> Result<()> {
    let text =
        t.boot(&Boot::new("vts.run=fb-bench vts.mode=hello", "fb-bench: done").seconds(60))?;
    check(
        &text,
        &[
            "cpu: control 0x[0-9a-f]+, aux control 0x[0-9a-f]+, cache type 0x[0-9a-f]+",
            r"fb-bench: framebuffer \d+x\d+",
            r"framebuffer: u16 stores [\d.]+ .* 64 B spans bursts [\d.]+ MB/s",
            "cached RAM, lines not in cache: u16 stores",
            "cached RAM, 4 KB in cache: u16 stores",
            r"redraw \d+x\d+ cells, avg/max us: read cells only \d+; draw to nothing \d+/\d+",
            "fb-bench: done",
        ],
    )
}

/// The ARM code of the cryptography gives the value that the tests on the Mac have computed
/// with two implementations, and wipes its stack.
pub(super) fn crypto_bench(t: &mut Test<'_>) -> Result<()> {
    let text = t.boot(&Boot::new("vts.run=crypto-bench", "crypto-bench: done").seconds(60))?;
    check(
        &text,
        &[
            r"crypto-bench: self-test ok, \d+ rounds",
            r"X25519 shared secret: \d+ us",
            r"Ed25519 sign: \d+ us",
            r"packet of 32 KB: \d+ us",
            r"random: new block and a key: \d+ us",
            "crypto-bench: bcrypt_pbkdf ok, 4 rounds",
            r"a careless function: [1-9]\d* pieces",
            "random block: 0 pieces",
            "random output: 0 pieces",
            "shared secret: 0 pieces",
            "signing key: 0 pieces",
            "crypto-bench: done",
        ],
    )?;
    let left = find_all(&text, r"crypto-bench: .*, [1-9]\d* words left")?;
    // Verifying has no secrets.
    let left = left
        .iter()
        .find(|f| !f.all().starts_with("crypto-bench: Ed25519 verify"));
    left.map_or(
        Ok(()),
        |f| Err(format!("a clean stack: {}", f.all()).into()),
    )
}

/// The main loop can look at the clock often enough, whatever the host sends. The times are
/// counted instructions, so they are the same in each run; the board needs about 3.5 times as long.
pub(super) fn parser_bench(t: &mut Test<'_>) -> Result<()> {
    let boot = Boot::new("vts.run=parser-bench", "parser-bench: done")
        .seconds(60)
        .with(&["-icount", "shift=0,sleep=off"]);
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            r"parser-bench: clipboard: .*, 65535 bytes copied",
            r"parser-bench: reset: ",
            r"parser-bench: trim, marks: .*, [1-9]\d* lines left",
            "parser-bench: done",
        ],
    )?;
    for case in find_all(&text, r"parser-bench: ([\w, ]+): longest step (\d+) us")? {
        let most = match case.group(1) {
            // The whole screen at once, and the parser stops behind it.
            "repeat" => 800,
            "reset, marks" => 2_000,
            _ => 320,
        };
        let took = case.group(2).parse::<u32>();
        must(
            took.is_ok_and(|us| us <= most),
            &format!("{most} us at most: {}", case.all()),
        )?;
    }
    Ok(())
}

/// The test for the eye runs through its first two turns. With a line every 50 ms no picture
/// comes 100 ms or more after the last one. How smooth it is only the board can show.
pub(super) fn key_test(t: &mut Test<'_>) -> Result<()> {
    let text = t.boot(
        &Boot::new("vts.run=key-test", "slow text, WITH key work")
            .seconds(90)
            .with(&COUNTED),
    )?;
    check(
        &text,
        &[
            r"key-test: slow text, without key work: [1-9]\d* pictures, avg \d+ max \d{5} us apart; .* key work max 0 us",
            "key-test: slow text, WITH key work",
        ],
    )
}

/// One boot for a whole board test: the bench, one pass of the pan test (three speeds of 15 s),
/// then the main loop.
pub(super) fn whole_board_test(t: &mut Test<'_>) -> Result<()> {
    let text = t.boot(&Boot::new("vts.run=all vts.hold=1 vts.mode=hello", REPORT).seconds(120))?;
    check(
        &text,
        &[
            "fb-bench: done",
            "pan: test virtual size",
            "pan: 64 px/frame for 15 s",
            r"main loop: \d+x\d+ framebuffer, rotation 0, .*copy bursts",
            r"main loop: two pages in a \d+x\d+ buffer",
            MAIN_LOOP,
        ],
    )
}
