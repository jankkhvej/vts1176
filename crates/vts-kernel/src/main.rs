//! VTS1176 kernel for the Raspberry Pi 1 Model B.
//!
//! Boot: exception vectors, the memory map with MMU and caches, the boot
//! log on the screen (console.rs), interrupts and the wake-up timer, a
//! check of the terminal engine's memory use and speed (engine.rs), then
//! the main loop with the terminal on the screen (mainloop.rs). With
//! `vts.fault=NAME` on the command line, a deliberate fault first
//! (faulttest.rs), once per power-on. `vts.run=display-test` runs the
//! display test (framebuffer sizes and font scales, see demo.rs) instead
//! of the main loop, `vts.run=pan-test` the smooth-scroll experiment
//! (pan.rs), `vts.run=fb-bench` the memory and drawing timings
//! (fbbench.rs), `vts.run=crypto-bench` a check and timings of the
//! cryptography (cryptobench.rs), `vts.run=sd-bench` the read speed of the SD
//! card (sd.rs), `vts.run=sd-write-test` saves a file on it for 20 s, both then
//! the main loop, `vts.run=key-test` shows whether the work on an SSH key disturbs the
//! screen (keytest.rs), `vts.run=ram-test` restarts the board over and over to find out
//! what of the RAM survives, `vts.run=ram-watch` looks after the RAM while the main loop runs
//! (both ramtest.rs), `vts.run=all` the memory bench, one pass of the pan test and
//! then the main loop, `vts.run=demo` the main loop with a demo in place of a host;
//! `vts.fbcopy=bursts|memcpy` picks how the terminal
//! copies pixels to the framebuffer (display.rs), `vts.keylog=on` writes key
//! events to the serial log (input.rs), and `vts.dns=NAME` looks up a name once
//! the network is up (net.rs).
//!
//! The user's settings are in `terminal.toml` on the card
//! (`vts_core::settings`). Four of them can also be given on the command line,
//! which then counts, so that tests need no card: `vts.ssh=USER@HOST[:PORT]`,
//! `vts.lang=pl_PL`, `vts.layouts=pl,ua` and `vts.rotate=0|90|180|270`.

#![no_std]
#![no_main]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(clippy::multiple_unsafe_ops_per_block)]

extern crate alloc;

mod boottags;
mod console;
mod cpu;
mod cryptobench;
mod demo;
mod display;
mod edid;
mod engine;
mod exceptions;
mod faulttest;
mod fb;
mod fbbench;
mod files;
mod heap;
mod input;
mod irq;
mod keytest;
mod led;
mod mailbox;
mod mainloop;
mod mmio;
mod mmu;
mod net;
mod note;
mod once;
mod pan;
mod ramtest;
mod rng;
mod sd;
mod setup;
mod ssh;
mod surface;
mod text;
mod timer;
mod uart;
mod usb;
mod watchdog;

use alloc::vec::Vec;
use core::fmt::Write;
use core::panic::PanicInfo;

use vts_board::atags;
use vts_board::fault::Exception;
use vts_board::resetnote::{Phase, Reason, Record};
use vts_board::wdog;
use vts_core::render::Rotation;
use vts_core::selftest::{Part, SelfTest};
use vts_core::settings::{self, Layouts, Problem, Problems};
use vts_core::strings::Locale;
use vts_crypto::Secret;

use crate::display::FbCopy;
use crate::text::Line;

core::arch::global_asm!(include_str!("start.s"));

/// Called from `_start` with interrupts masked, the stack set, `.bss`
/// cleared and VFP enabled. `boot_tags` is the r2 value from the firmware:
/// the ATAG list address (or a device tree, which we do not use yet).
#[unsafe(no_mangle)]
extern "C" fn kernel_main(boot_tags: usize) -> ! {
    let boot = start_hardware(boot_tags);
    log_command_line(&boot);
    start_watchdog(&boot);
    check_engine(boot.last);
    let crypto_ok = crypto_check();
    let mut card = sd::init();
    let file = load_settings(card.as_mut().filter(|c| c.info().is_some()));
    hold_log(&boot);
    run_tests(&boot, &mut card);
    run_terminal(&boot, card, file, crypto_ok)
}

/// What the start has found out.
struct Boot {
    /// The r2 value from the firmware, and what it is.
    tags: usize,
    kind: &'static str,
    cmdline: Option<&'static str>,
    /// The end of the ARM's RAM, if the firmware has said.
    ram_end: Option<u32>,
    /// A device tree from the firmware, which stays out of the heap.
    reserved: Option<(usize, usize)>,
    /// How the last run ended.
    last: Option<Record>,
    last_reset: Line,
}

impl Boot {
    /// The value of `NAME=VALUE` on the command line.
    fn arg(&self, name: &str) -> Option<&'static str> {
        self.cmdline.and_then(|c| atags::arg(c, name))
    }

    fn runs(&self, test: &str) -> bool {
        self.arg("vts.run") == Some(test)
    }
}

/// Memory, the boot log on the screen, interrupts and timer.
#[inline(never)]
fn start_hardware(boot_tags: usize) -> Boot {
    // Before anything else touches them: what the firmware left in the
    // watchdog and reset registers.
    let pm_at_entry = watchdog::registers();
    uart::init();
    // Serial console output is a developer log, not user-facing UI, so it is
    // English-only and does not go through the string table.
    let _ = write!(
        console::Log,
        "{} {}\r\n",
        vts_core::NAME,
        env!("CARGO_PKG_VERSION")
    );
    exceptions::init();
    let aborts = if exceptions::enable_imprecise() {
        "on, one from before the start was dropped"
    } else {
        "on"
    };
    let _ = write!(console::Log, "imprecise aborts: {aborts}\r\n");
    // It warms up while the rest starts.
    rng::start();
    let ram_end = memory_map();
    // What the last run left in the reset note; from now on the note says
    // this run is starting up.
    let (last, found) = note::init(ram_end);
    note::set(Reason::Running(Phase::Boot));
    console::init_screen();
    let (kind, cmdline) = boottags::cmdline(boot_tags);
    let boot = Boot {
        tags: boot_tags,
        kind,
        cmdline,
        ram_end,
        reserved: boottags::reserved(boot_tags),
        last,
        last_reset: last_reset_line(last, found, pm_at_entry.rsts),
    };
    if boot.runs("ram-test") {
        ramtest::look(ram_end, boot.reserved);
    }
    start_memory(&boot);
    let _ = write!(console::Log, "{}\r\n", boot.last_reset.as_str());
    let _ = write!(
        console::Log,
        "power management at entry: RSTC {:#010x}, RSTS {:#010x}, WDOG {:#010x} ({} ms)\r\n",
        pm_at_entry.rstc,
        pm_at_entry.rsts,
        pm_at_entry.wdog,
        pm_at_entry.remaining_ms()
    );
    irq::init();
    let wakeup = timer::init();
    cpu::enable_irq();
    timer_check(wakeup);
    boot
}

/// Clear the RAM that the heap gets, try it and start the heap.
fn start_memory(boot: &Boot) {
    // Only this function asks for it.
    let Some(mut free) = heap::free(boot.ram_end, boot.reserved) else {
        return;
    };
    let start = timer::now();
    let cleared = free.clear();
    let _ = write!(
        console::Log,
        "memory: {} MB cleared in {} ms\r\n",
        cleared >> 20,
        (timer::now() - start) / 1000
    );
    let start = timer::now();
    match free.sample() {
        Ok(n) => {
            let took = timer::now() - start;
            let _ = write!(console::Log, "memory: {n} samples fine, {took} us\r\n");
        }
        // Nothing can be trusted any more, so there is no terminal either.
        #[expect(clippy::panic, reason = "see above")]
        Err(bad) => panic!(
            "VTS1176 memory error at {:#x}: wrote {:#010x}, read {:#010x}",
            bad.at, bad.wrote, bad.read
        ),
    }
    heap_check(free);
}

/// The firmware puts many words of its own before cmdline.txt; only
/// ours are shown.
fn log_command_line(boot: &Boot) {
    let _ = write!(
        console::Log,
        "r2 = {:#x} ({}), cmdline:",
        boot.tags,
        boot.kind
    );
    let Some(c) = boot.cmdline else {
        let _ = write!(console::Log, " none\r\n");
        return;
    };
    let words = c.split_ascii_whitespace();
    let others = words.clone().filter(|w| !w.starts_with("vts.")).count();
    for w in words.filter(|w| w.starts_with("vts.")) {
        let w = if w.starts_with("vts.testkey=") {
            "vts.testkey=(not shown)"
        } else {
            w
        };
        let _ = write!(console::Log, " {w}");
    }
    let _ = write!(console::Log, " (+{others} firmware words)\r\n");
}

/// QEMU resets as soon as the watchdog is armed; its scripts pass
/// vts.watchdog=off.
fn start_watchdog(boot: &Boot) {
    if boot.arg("vts.watchdog") == Some("off") {
        let _ = write!(console::Log, "watchdog: off (vts.watchdog=off)\r\n");
    } else {
        watchdog::start();
        let _ = write!(
            console::Log,
            "watchdog: on, {} ms (reset status {:#x})\r\n",
            watchdog::TIMEOUT_MS,
            watchdog::reset_status()
        );
    }
    // How long the boot log and fault reports stay on the screen.
    if let Some(s) = boot.arg("vts.hold") {
        match s.parse() {
            Ok(seconds) => console::set_hold(seconds),
            Err(_) => {
                let _ = write!(console::Log, "vts.hold={s}: not a number of seconds\r\n");
            }
        }
    }
}

/// The engine check runs before the hold, so its lines stay on the
/// screen with the rest of the log. If the last run ended inside it (a
/// panic, or a stall the watchdog caught), it is skipped once so the
/// board cannot loop.
fn check_engine(last: Option<Record>) {
    if last.is_some_and(|r| r.reason.phase() == Phase::EngineCheck) {
        let _ = write!(
            console::Log,
            "engine: check skipped, the last run ended in it\r\n"
        );
    } else {
        engine::check();
    }
}

/// After a reset that nobody asked for, or after any boot when
/// vts.hold is set (to read the reset status after a power-on), keep
/// the boot log on the screen long enough to photograph it.
fn hold_log(boot: &Boot) {
    let wanted = boot
        .last
        .is_none_or(|r| matches!(r.reason, Reason::Restart(_)));
    if !wanted || boot.arg("vts.hold").is_some() {
        let _ = write!(
            console::Log,
            "holding this screen for {} s\r\n",
            console::boot_hold_seconds()
        );
        console::hold_boot_log();
    }
}

/// The tests and benches of `vts.run` and `vts.fault` that come before the terminal. Most of
/// them never return.
#[inline(never)]
fn run_tests(boot: &Boot, card: &mut Option<sd::Card>) {
    // A fault test runs once per power-on: after the reset it causes (the
    // watchdog restarts the stopped board), and after any later one, the
    // boot carries on to the display test.
    if let Some(name) = boot.arg("vts.fault") {
        if note::fault_test_done() {
            let _ = write!(
                console::Log,
                "fault test {name}: skipped, one already ran since power-on\r\n"
            );
            faulttest::check_cleared(name);
        } else {
            note::mark_fault_test_done();
            faulttest::run(name);
        }
    }
    match boot.arg("vts.run") {
        Some("ram-test") if note::boot() <= ramtest::RESTARTS => {
            ramtest::run(card.take(), boot.ram_end, boot.reserved)
        }
        Some("display-test") => {
            let mode = boot
                .arg("vts.mode")
                .unwrap_or("not set (no vts.mode in cmdline.txt)");
            demo::run(
                mode,
                boot.tags,
                boot.kind,
                boot.last_reset.as_str(),
                console::take_framebuffer(),
            )
        }
        Some("crypto-bench") => cryptobench::run(),
        Some("sd-bench") => {
            if let Some(card) = card.as_mut().filter(|c| c.info().is_some()) {
                sd::bench(card);
            }
        }
        Some("pan-test") => {
            pan::run(console::take_framebuffer(), false);
            cpu::halt()
        }
        _ => {}
    }
}

/// The benches that draw on the framebuffer. What is left of it is for the terminal.
#[inline(never)]
fn run_benches(boot: &Boot, fb: Option<fb::Framebuffer>) -> Option<fb::Framebuffer> {
    match boot.arg("vts.run") {
        Some("fb-bench") => {
            fbbench::run(fb, None);
            cpu::halt()
        }
        // One boot for a whole board test: the bench (results held for a
        // photo), one pass of the pan test, then the main loop.
        Some("all") => {
            // vts.hold, if set, also sets how long the results stay.
            let hold = boot
                .arg("vts.hold")
                .and_then(|s| s.parse().ok())
                .unwrap_or(ALL_BENCH_HOLD_S);
            pan::run(fbbench::run(fb, Some(hold)), true);
            None
        }
        _ => fb,
    }
}

/// How spans reach the framebuffer: load/store-multiple bursts by
/// default, plain memcpy to compare.
fn copy_method(boot: &Boot) -> FbCopy {
    let Some(s) = boot.arg("vts.fbcopy") else {
        return FbCopy::Bursts;
    };
    FbCopy::from_arg(s).unwrap_or_else(|| {
        let _ = write!(
            console::Log,
            "vts.fbcopy={s}: not bursts or memcpy; using bursts\r\n"
        );
        FbCopy::Bursts
    })
}

/// The settings on the command line. They go before terminal.toml; a wrong word there changes
/// nothing.
fn words(boot: &Boot) -> setup::Words {
    let mut words = setup::Words {
        host: boot.arg("vts.ssh"),
        test_key: boot.arg("vts.testkey"),
        ..Default::default()
    };
    if let Some(s) = boot.arg("vts.rotate") {
        match s.parse().ok().and_then(Rotation::from_degrees) {
            Some(r) => words.rotation = Some(r),
            None => {
                let _ = write!(console::Log, "vts.rotate={s}: not 0, 90, 180 or 270\r\n");
            }
        }
    }
    if let Some(s) = boot.arg("vts.lang") {
        match Locale::from_code(s) {
            Some(locale) => words.locale = Some(locale),
            None => {
                let _ = write!(
                    console::Log,
                    "vts.lang={s}: not en_US, en_GB, uk_UA or pl_PL\r\n"
                );
            }
        }
    }
    if let Some(s) = boot.arg("vts.layouts") {
        match Layouts::from_codes(s.split(',')) {
            Some(layouts) => words.layouts = Some(layouts),
            None => {
                let _ = write!(
                    console::Log,
                    "vts.layouts={s}: not a list of us, uk, ua and pl\r\n"
                );
            }
        }
    }
    words
}

/// The terminal with the settings of `file`, or its problems: the main loop.
fn run_terminal(
    boot: &Boot,
    mut card: Option<sd::Card>,
    file: Result<Vec<u8>, Problems<'static>>,
    crypto_ok: bool,
) -> ! {
    let copy = copy_method(boot);
    let fb = console::take_framebuffer();
    // A bench keeps it.
    let has_screen = fb.is_some();
    let fb = run_benches(boot, fb);
    let problems = match &file {
        Ok(file) => settings::parse(file).1,
        Err(problems) => problems.clone(),
    };
    let file = file.as_deref().unwrap_or_default();
    let words = words(boot);
    let settings = words.settings(file);
    let key_test = boot.runs("key-test");
    // That test needs the demo's text.
    let host = if key_test {
        None
    } else {
        ssh::Config::new(&words, &settings)
    };
    // With a host, passwords are typed.
    let mut keylog = boot.arg("vts.keylog") == Some("on");
    if keylog && host.is_some() {
        let _ = write!(console::Log, "vts.keylog: off, because there is a host\r\n");
        keylog = false;
    }
    // The devices behind USB get their results in the main loop.
    let mut self_test = SelfTest::new(timer::now() + SELF_TEST_US);
    let has_card = card.as_ref().is_some_and(|c| c.info().is_some());
    for (part, ok) in [
        (Part::Memory, true),
        (Part::Firmware, boot.ram_end.is_some()),
        (Part::Screen, has_screen),
        (Part::Card, has_card),
        (Part::Settings, problems.count == 0),
        (Part::Cryptography, crypto_ok),
    ] {
        self_test.set(part, ok);
    }
    let mut input = input::Input::new(keylog, &settings, boot.arg("vts.dns"));
    if !crypto_ok {
        input.no_cryptography();
    }
    if let Some(card) = card.as_mut().filter(|c| c.info().is_some()) {
        load_seed(card, &mut input);
    }
    input.set_ssh(host);
    let ram_watch = match boot.arg("vts.run") {
        Some("ram-watch" | "ram-test") => ramtest::Watch::new(),
        _ => None,
    };
    let setup = setup::Setup::new(core::str::from_utf8(file).unwrap_or(""), words);
    mainloop::run(mainloop::Start {
        fb,
        copy,
        // vts.pages=1 draws on the visible screen, to compare.
        two_pages: boot.arg("vts.pages") != Some("1"),
        input,
        files: card.map(|c| files::Files::new(c, boot.runs("sd-write-test"))),
        settings: &settings,
        problems: &problems,
        setup,
        key_test,
        ram_watch,
        // All tests show it, too, if there is no host.
        demo: boot.arg("vts.run").is_some(),
        self_test,
    })
}

/// How long the self-test waits for what is slow. The network cable has a link about 3 s after
/// the start of the main loop.
const SELF_TEST_US: u64 = 5_000_000;

/// One round of the cryptography's self-test, on this board's own processor and memory.
fn crypto_check() -> bool {
    let start = timer::now();
    let ok = vts_crypto::selftest::quick();
    let ms = (timer::now() - start) / 1000;
    let verdict = if ok { "ok" } else { "WRONG RESULT, no network" };
    let _ = write!(console::Log, "cryptography: {verdict}, {ms} ms\r\n");
    ok
}

/// Read `terminal.toml`. Without a card or a file it is empty, which means the defaults.
#[expect(clippy::result_large_err, reason = "called once")]
fn load_settings(card: Option<&mut sd::Card>) -> Result<Vec<u8>, Problems<'static>> {
    let file = match card.map(sd::read_settings) {
        Some(Ok(Some(file))) => file,
        Some(Err(e)) => {
            let _ = write!(console::Log, "settings: {}: {e:?}\r\n", settings::FILE);
            let mut problems = Problems::default();
            problems.add(Problem::UNREADABLE);
            return Err(problems);
        }
        None | Some(Ok(None)) => {
            let _ = write!(
                console::Log,
                "settings: no {}, using the defaults\r\n",
                settings::FILE
            );
            return Ok(Vec::new());
        }
    };
    let size = file.len();
    let problems = settings::parse(&file).1;
    let _ = write!(
        console::Log,
        "settings: {}, {size} bytes, {} problem(s)\r\n",
        settings::FILE,
        problems.count
    );
    for problem in problems.iter() {
        let mut line = Line::new();
        let _ = problem.describe(Locale::EnUs.strings(), &mut line);
        let _ = write!(console::Log, "settings: {}\r\n", line.as_str());
    }
    Ok(file)
}

/// Give the random generator the seed file. In a function of its own, because `main`
/// never returns: here the seed is wiped where it was, and it is not moved.
#[inline(never)]
fn load_seed(card: &mut sd::Card, input: &mut input::Input) {
    let mut seed = Secret::zero();
    match sd::read_seed(card, &mut seed) {
        Ok(true) => {
            input.set_seed(seed.expose());
            let _ = write!(console::Log, "random: seed file in use\r\n");
        }
        Ok(false) => {}
        Err(e) => {
            let _ = write!(console::Log, "random: seed file: {e:?}\r\n");
        }
    }
}

/// How long `vts.run=all` keeps the bench's results on the screen
/// (unless `vts.hold` is set).
const ALL_BENCH_HOLD_S: u32 = 90;

/// One line about how the last run ended, for the log and the screen.
/// `found` says which copies of the note held it (see note.rs), `rsts` is the reset status
/// register as the firmware left it.
fn last_reset_line(last: Option<Record>, found: [bool; 2], rsts: u32) -> Line {
    let mut l = Line::new();
    let Some(Record { reason, progress }) = last else {
        let _ = if wdog::is_power_on(rsts) {
            write!(l, "Last reset: power-on (no note from the last run)")
        } else {
            write!(l, "Last reset: a restart, but its note is lost")
        };
        return l;
    };
    // Where the run was: "while <phase>[, step N (stage)]".
    let mut at = Line::new();
    let _ = write!(at, "while {}", reason.phase().name());
    let _ = self::progress(&mut at, reason.phase(), progress.step, progress.stage);
    let at = at.as_str();
    let _ = match reason {
        Reason::Running(_) => write!(
            l,
            "Last reset: restarted {at}, by the watchdog or the reset button"
        ),
        Reason::Exception {
            vector,
            pc,
            address,
            ..
        } => {
            let name = Exception::from_vector(vector).map_or("unknown exception", Exception::name);
            write!(
                l,
                "Last reset: after a {name} at pc {pc:#010x}, address {address:#010x}, {at}"
            )
        }
        Reason::Panic(_) => write!(l, "Last reset: after a panic {at}"),
        Reason::Restart(_) => write!(l, "Last reset: wanted, for a new display mode or a test"),
    };
    let yes_no = |b| if b { "yes" } else { "no" };
    let _ = write!(
        l,
        " [note at {} MB: {}, at {} MB: {}]",
        note::COPIES[0] >> 20,
        yes_no(found[0]),
        note::COPIES[1] >> 20,
        yes_no(found[1])
    );
    l
}

/// Ask the firmware how the RAM is split, then build the map and turn on
/// the MMU and caches. Without the split only the kernel and the
/// peripherals are mapped, and the display test will fault. Returns the
/// end of the ARM's RAM if it is mapped.
fn memory_map() -> Option<u32> {
    let split = mailbox::memory_split();
    match &split {
        Some(s) => {
            let _ = write!(
                console::Log,
                "memory: ARM {:#x}+{:#x}, GPU {:#x}+{:#x}\r\n",
                s.arm.0,
                s.arm.1,
                s.gpu.0,
                s.gpu.1
            );
        }
        None => {
            let _ = write!(console::Log, "memory: no answer from the firmware\r\n");
        }
    }
    match mmu::init(split.as_ref()) {
        Ok(tables) => {
            let _ = write!(
                console::Log,
                "mmu: on, {tables} page table(s), control {:#010x}\r\n",
                mmu::control_register()
            );
            let _ = write!(console::Log, "{}\r\n", cpu_summary().as_str());
            split.map(|s| s.arm.0.saturating_add(s.arm.1))
        }
        Err(e) => {
            let _ = write!(console::Log, "mmu: not enabled: {e:?}\r\n");
            None
        }
    }
}

/// What the CPU runs with: the auxiliary control register (branch
/// prediction and friends, as the firmware left them), the L1 cache sizes,
/// and the ARM, core (bus) and SDRAM clocks as set and as measured.
pub fn cpu_summary() -> Line {
    let mut l = Line::new();
    let ctr = cpu::cache_type();
    let (d_kb, i_kb) = cpu::cache_sizes_kb(ctr);
    let _ = write!(
        l,
        "cpu: control {:#010x}, aux control {:#010x}, cache type {ctr:#010x} (D {d_kb} KB, I {i_kb} KB), clocks MHz",
        mmu::control_register(),
        cpu::auxiliary_control(),
    );
    for (name, clock) in [
        ("arm", mailbox::Clock::Arm),
        ("core", mailbox::Clock::Core),
        ("sdram", mailbox::Clock::Sdram),
    ] {
        let mhz = |hz: Option<u32>| hz.map_or(0, |hz| hz / 1_000_000);
        let (set, measured) = mailbox::clock_rate(clock);
        let _ = write!(l, " {name} {}/{}", mhz(set), mhz(measured));
    }
    let _ = write!(l, " (set/measured)");
    l
}

/// Give the heap its memory, try it once and log the result.
fn heap_check(free: heap::Free) {
    let has_tree = free.has_tree();
    let Some((start, end)) = free.start() else {
        let _ = write!(console::Log, "heap: none (ARM memory size unknown)\r\n");
        return;
    };
    // A block that grows (and so moves between size classes) and a small
    // one, then both freed: the heap must be empty again.
    let mut v = Vec::new();
    for i in 0..1000u32 {
        v.push(i);
    }
    let b = alloc::boxed::Box::new(0x5654_5331u32);
    let sum: u32 = v.iter().sum();
    let ok = sum == 499_500 && *b == 0x5654_5331;
    drop((v, b));
    let s = heap::stats().unwrap_or_default();
    let _ = write!(
        console::Log,
        "heap: {} MB at {start:#x}..{end:#x}, self-test {} (peak {} bytes, {} in use){}\r\n",
        (end - start) >> 20,
        if ok && s.in_use == 0 { "ok" } else { "FAILED" },
        s.peak,
        s.in_use,
        if has_tree {
            ", device tree kept out"
        } else {
            ""
        }
    );
}

/// Sleep 10 ms through the timer interrupt and report how it went: the
/// time should be just over 10 ms with at least one wake-up interrupt.
fn timer_check(wakeup: Result<(), timer::WakeupError>) {
    if let Err(e) = wakeup {
        let _ = write!(
            console::Log,
            "timer: wake-up interrupt not working ({e:?}), waits busy-wait\r\n"
        );
    }
    let wakeups = timer::WAKEUPS.load(core::sync::atomic::Ordering::Relaxed);
    let start = timer::now();
    timer::delay_ms(10);
    let took = timer::now() - start;
    let woke = timer::WAKEUPS
        .load(core::sync::atomic::Ordering::Relaxed)
        .wrapping_sub(wakeups);
    let _ = write!(
        console::Log,
        "timer: 10 ms sleep took {took} us, {woke} wake-up interrupt(s)\r\n"
    );
    if let Some(irq) = irq::first_stray() {
        let _ = write!(
            console::Log,
            "irq: {} stray source(s) disabled, first {irq:?}\r\n",
            irq::STRAY.load(core::sync::atomic::Ordering::Relaxed)
        );
    }
}

/// `, step N (stage)` for the display test's progress, if counted.
fn progress(out: &mut impl Write, phase: Phase, step: u8, stage: u8) -> core::fmt::Result {
    if phase != Phase::DisplayTest || step == 0 {
        return Ok(());
    }
    write!(out, ", step {step}")?;
    match demo::stage_name(stage) {
        Some(name) => write!(out, " ({name})"),
        None => Ok(()),
    }
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    let mut out = console::Report::start();
    if !out.nested() {
        note::set(Reason::Panic(note::phase()));
    }
    let _ = write!(out, "\r\n*** panic while {}", note::phase().name());
    let (step, stage) = note::progress();
    let _ = progress(&mut out, note::phase(), step, stage);
    if vts_crypto::secrets_in_use() {
        let _ = write!(out, "\r\n    message not shown, it may hold a secret\r\n");
    } else {
        let _ = write!(out, "\r\n    {}\r\n", info.message());
    }
    if let Some(s) = heap::stats() {
        let _ = write!(
            out,
            "heap: {} of {} bytes in use, peak {}, {} refused\r\n",
            s.in_use, s.size, s.peak, s.failures
        );
    }
    let _ = write!(out, "stopped.\r\n");
    out.hold_then_stop()
}
