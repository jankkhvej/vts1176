//! The screen as a console, for as long as there is no terminal on it:
//! the boot log, and the report of a fault or panic.
//!
//! Without a serial cable the screen is the only way to see what the boot
//! did and why the last run ended. [`Log`] writes each boot log line to
//! the serial console and to a framebuffer of its own, which the display
//! test takes over afterwards ([`take_framebuffer`]). Whatever framebuffer
//! is on the screen is registered here ([`show`]), so the fault handler
//! can paint its report on it ([`Report`]).
//!
//! Developer output, like the serial log: English only, not through the
//! string table.

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::fb::{self, Framebuffer};
use crate::surface::{Rotation, Surface};
use crate::text::{self, Line, Painter};
use crate::{cpu, note, timer, uart, watchdog};

/// The boot log comes before the settings, so the rotation is a guess: a display that is
/// higher than wide is the panel in its usual landscape mounting (brief, display plan).
fn rotation_for(fb: &Framebuffer) -> Rotation {
    if fb.height() > fb.width() {
        Rotation::R270
    } else {
        Rotation::R0
    }
}

/// Boot log lines kept for repainting.
const KEPT: usize = 48;

// RGB565 colours.
const BLACK: u16 = 0x0000;
const WHITE: u16 = 0xffff;
const GREY: u16 = 0xc618;
const AMBER: u16 = 0xfd20;
const RED: u16 = 0xa800;

/// The boot log on the screen.
struct BootLog {
    fb: Option<Framebuffer>,
    /// The last [`KEPT`] complete lines, oldest first.
    lines: [Line; KEPT],
    count: usize,
    /// The line being written.
    partial: Line,
    /// The next free row on the screen.
    row: u32,
}

static mut BOOT_LOG: BootLog = BootLog {
    fb: None,
    lines: [const { Line::new() }; KEPT],
    count: 0,
    partial: Line::new(),
    row: 0,
};

fn boot_log() -> *mut BootLog {
    &raw mut BOOT_LOG
}

/// The boot log: each line goes to the serial console and, once
/// [`init_screen`] has a framebuffer, to the screen. Lines end with `\n`;
/// `\r` is dropped on the screen.
pub(crate) struct Log;

impl Write for Log {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        uart::write_str(s);
        // SAFETY: single core; the boot log is used only by the main code
        // during boot (never from an interrupt or the fault handler), and
        // no reference to it outlives this call.
        let log = unsafe { &mut *boot_log() };
        for part in s.split_inclusive('\n') {
            let (text, ends) = match part.strip_suffix('\n') {
                Some(t) => (t, true),
                None => (part, false),
            };
            let _ = log.partial.write_str(text.trim_end_matches('\r'));
            if ends {
                log.end_line();
            }
        }
        Ok(())
    }
}

impl BootLog {
    fn end_line(&mut self) {
        if self.count == KEPT {
            self.lines.rotate_left(1);
            self.count -= 1;
        }
        let line = &mut self.lines[self.count];
        line.clear();
        let _ = line.write_str(self.partial.as_str());
        self.count += 1;
        self.partial.clear();
        if self.fb.is_some() {
            self.paint_last();
        }
    }

    fn painter(fb: &Framebuffer) -> Painter<'_> {
        let surface = Surface {
            fb,
            rotation: rotation_for(fb),
        };
        Painter {
            surface,
            font: text::font_for(&surface),
            scale: 1,
        }
    }

    /// Paint the newest line below the others; when the screen is full,
    /// start again at the top with as many of the newest lines as fit.
    fn paint_last(&mut self) {
        let Some(fb) = self.fb.as_ref() else { return };
        let p = Self::painter(fb);
        let (cols, rows) = p.grid();
        let line = self.lines[self.count - 1].as_str();
        if self.row + rows_for(line, cols) > rows {
            self.repaint();
            return;
        }
        self.row += p.wrapped(self.row, line, GREY, BLACK);
    }

    /// The title bar: boot number and `extra`.
    fn title(p: &Painter<'_>, extra: &str) {
        let mut l = Line::new();
        let _ = write!(l, " VTS1176 boot log | boot {}", note::boot());
        uptime(&mut l);
        let _ = l.write_str(extra);
        p.surface
            .fill_rect(0, 0, p.surface.width(), p.cell_height(), AMBER);
        p.text(0, 0, l.as_str(), BLACK, AMBER);
    }

    /// Clear the screen and paint the newest lines that fit under the title.
    fn repaint(&mut self) {
        let Some(fb) = self.fb.as_ref() else { return };
        let p = Self::painter(fb);
        let (cols, rows) = p.grid();
        fb.clear(BLACK);
        Self::title(&p, "");
        let mut first = self.count;
        let mut need = 1;
        while first > 0 && need + rows_for(self.lines[first - 1].as_str(), cols) <= rows {
            first -= 1;
            need += rows_for(self.lines[first].as_str(), cols);
        }
        let mut row = 1;
        for line in &self.lines[first..self.count] {
            row += p.wrapped(row, line.as_str(), GREY, BLACK);
        }
        self.row = row;
    }
}

/// Rows a line takes when wrapped at `cols` columns.
fn rows_for(line: &str, cols: u32) -> u32 {
    (line.chars().count() as u32).div_ceil(cols.max(1)).max(1)
}

/// Put the boot log on the screen: a framebuffer the size of the display,
/// with the lines logged so far. Without an answer from the firmware the
/// log stays on the serial console only.
pub(crate) fn init_screen() {
    let (w, h) = fb::display_size().unwrap_or(fb::FALLBACK_SIZE);
    let Ok(fbuf) = fb::init(w, h) else {
        uart::write_str("console: no framebuffer, boot log on serial only\r\n");
        return;
    };
    show(&fbuf, rotation_for(&fbuf));
    // SAFETY: as in `Log::write_str`.
    let log = unsafe { &mut *boot_log() };
    log.fb = Some(fbuf);
    log.repaint();
}

/// Hand the boot log's framebuffer to the next user (the display test);
/// the screen keeps showing the log until that user draws.
pub(crate) fn take_framebuffer() -> Option<Framebuffer> {
    // SAFETY: as in `Log::write_str`.
    unsafe { (*boot_log()).fb.take() }
}

/// How long the boot log and fault reports stay on the screen, from
/// `vts.hold=SECONDS` (0 = the defaults below).
static HOLD_MS: AtomicU32 = AtomicU32::new(0);
/// The boot log after a reset that was not a power-on.
const BOOT_HOLD_MS: u32 = 8_000;
/// A fault or panic report, before the watchdog resets the board.
const REPORT_HOLD_MS: u32 = 15_000;
/// Longest hold `vts.hold` can ask for.
const MAX_HOLD_S: u32 = 600;

/// Use `seconds` (capped at 10 minutes) for both holds instead of the
/// defaults.
pub(crate) fn set_hold(seconds: u32) {
    HOLD_MS.store(seconds.min(MAX_HOLD_S) * 1000, Ordering::Relaxed);
}

fn hold_ms(default: u32) -> u32 {
    match HOLD_MS.load(Ordering::Relaxed) {
        0 => default,
        ms => ms,
    }
}

/// How long [`hold_boot_log`] holds, in seconds.
pub(crate) fn boot_hold_seconds() -> u32 {
    hold_ms(BOOT_HOLD_MS) / 1000
}

/// Keep the boot log on the screen, with a countdown in its title, kicking
/// the watchdog, so it can be read or photographed.
pub(crate) fn hold_boot_log() {
    let end = timer::now() + u64::from(hold_ms(BOOT_HOLD_MS)) * 1000;
    loop {
        let now = timer::now();
        if now >= end {
            break;
        }
        let left = (end - now).div_ceil(1_000_000);
        // The title every pass, with the registers read just before the
        // kick (the lowest the countdown gets), so the last picture before
        // an unexpected reset shows them.
        // SAFETY: as in `Log::write_str`.
        let log = unsafe { &*boot_log() };
        if let Some(fb) = log.fb.as_ref() {
            let mut l = Line::new();
            let _ = write!(l, " | holding, {left} s left");
            watchdog_state(&mut l);
            BootLog::title(&BootLog::painter(fb), l.as_str());
        }
        watchdog::kick();
        timer::delay_ms(KICK_EVERY_MS);
    }
}

/// How often the holds kick the watchdog and repaint their title.
const KICK_EVERY_MS: u32 = 200;

/// `" | t N.N s"`: the system timer, to time a reset against the boot
/// on a video of the screen.
fn uptime(l: &mut Line) {
    let ms = timer::now() / 1000;
    let _ = write!(l, " | t {}.{} s", ms / 1000, ms % 1000 / 100);
}

/// `" | wdog on 1.7 s, rstc 0x..."`: whether we started the watchdog,
/// and its registers as read now (also when it is off, to see whether
/// anything else arms it).
fn watchdog_state(l: &mut Line) {
    let r = watchdog::registers();
    let ms = r.remaining_ms();
    let _ = write!(
        l,
        " | wdog {} {}.{} s, rstc {:#x} ",
        if watchdog::running() { "on" } else { "off" },
        ms / 1000,
        ms % 1000 / 100,
        r.rstc
    );
}

// The framebuffer on the screen, for the fault report: base 0 = none.
static TARGET_BASE: AtomicU32 = AtomicU32::new(0);
static TARGET_WIDTH: AtomicU32 = AtomicU32::new(0);
static TARGET_HEIGHT: AtomicU32 = AtomicU32::new(0);
static TARGET_PITCH: AtomicU32 = AtomicU32::new(0);
static TARGET_ROTATION: AtomicU32 = AtomicU32::new(0);

/// Register the framebuffer that is on the screen now, drawn with
/// `rotation`. Call again whenever it changes, and [`hide`] before it is
/// released.
pub(crate) fn show(fb: &Framebuffer, rotation: Rotation) {
    TARGET_BASE.store(0, Ordering::Relaxed);
    TARGET_WIDTH.store(fb.width(), Ordering::Relaxed);
    TARGET_HEIGHT.store(fb.height(), Ordering::Relaxed);
    TARGET_PITCH.store(fb.pitch(), Ordering::Relaxed);
    TARGET_ROTATION.store(rotation.degrees(), Ordering::Relaxed);
    TARGET_BASE.store(fb.base() as u32, Ordering::Relaxed);
}

/// No framebuffer on the screen any more (it is being released).
pub(crate) fn hide() {
    TARGET_BASE.store(0, Ordering::Relaxed);
}

/// Set by the first [`Report`]: a fault while reporting must not report
/// again.
static REPORTING: AtomicBool = AtomicBool::new(false);

/// A fault or panic report: each line goes to the serial console and onto
/// the registered framebuffer, which the first line turns red. Only for
/// the fatal paths, which never return to the code they interrupted.
pub(crate) struct Report {
    /// Where to paint: `None` when no framebuffer is registered, or this
    /// is a second report (a fault inside the first one).
    fb: Option<Framebuffer>,
    rotation: Rotation,
    line: Line,
    row: u32,
    cleared: bool,
    nested: bool,
}

impl Report {
    /// Start a report. Gives the watchdog the longest time it has while
    /// the report is painted; [`Report::hold_then_stop`] ends it.
    pub(crate) fn start() -> Report {
        // After a panic they are still on.
        cpu::disable_irq();
        watchdog::set_timeout(watchdog::MAX_TIMEOUT_MS);
        let first = !REPORTING.load(Ordering::Relaxed);
        REPORTING.store(true, Ordering::Relaxed);
        if first && fb::is_off() {
            // Without an answer the report still goes to the serial console.
            let _ = fb::set_off(false);
        }
        let base = TARGET_BASE.load(Ordering::Relaxed) as usize;
        let fb = (first && base != 0).then(|| {
            let size = (
                TARGET_WIDTH.load(Ordering::Relaxed),
                TARGET_HEIGHT.load(Ordering::Relaxed),
            );
            let pitch = TARGET_PITCH.load(Ordering::Relaxed);
            // SAFETY: `show` has stored them all from one framebuffer, the base last, and `hide`
            // clears the base before it is released.
            unsafe { Framebuffer::from_parts(base, size, pitch) }
        });
        let rotation = match TARGET_ROTATION.load(Ordering::Relaxed) {
            90 => Rotation::R90,
            180 => Rotation::R180,
            270 => Rotation::R270,
            _ => Rotation::R0,
        };
        Report {
            fb,
            rotation,
            line: Line::new(),
            row: 1,
            cleared: false,
            nested: !first,
        }
    }

    /// Whether this is a second report, started while the first was still
    /// being written (a fault in the fault handler).
    pub(crate) fn nested(&self) -> bool {
        self.nested
    }

    fn title(p: &Painter<'_>, extra: &str) {
        let mut l = Line::new();
        let _ = write!(l, " VTS1176 stopped | boot {}", note::boot());
        uptime(&mut l);
        let _ = l.write_str(extra);
        // Black, not red, on white: thin red strokes vanished on white in
        // a video of the panel.
        p.surface
            .fill_rect(0, 0, p.surface.width(), p.cell_height(), WHITE);
        p.text(0, 0, l.as_str(), BLACK, WHITE);
    }

    /// Keep the report on the screen (by default 15 s, or `vts.hold`),
    /// with a countdown, kicking the watchdog every [`KICK_EVERY_MS`];
    /// then stop the CPU and let the watchdog (if running) reset the board
    /// after its normal time. Polls the timer: interrupts are masked on
    /// the fatal paths.
    pub(crate) fn hold_then_stop(self) -> ! {
        let start = timer::now();
        let end = start + u64::from(hold_ms(REPORT_HOLD_MS)) * 1000;
        let mut next_kick = start;
        loop {
            let now = timer::now();
            if now >= end {
                break;
            }
            if now < next_kick {
                continue;
            }
            next_kick = now + u64::from(KICK_EVERY_MS) * 1000;
            let left = (end - now).div_ceil(1_000_000);
            {
                if let Some(fb) = self.fb.as_ref() {
                    let surface = Surface {
                        fb,
                        rotation: self.rotation,
                    };
                    let p = Painter {
                        surface,
                        font: text::font_for(&surface),
                        scale: 1,
                    };
                    let mut l = Line::new();
                    let _ = write!(l, " | stopping in {left} s");
                    watchdog_state(&mut l);
                    Self::title(&p, l.as_str());
                }
            }
            watchdog::kick();
        }
        watchdog::set_timeout(watchdog::TIMEOUT_MS);
        cpu::halt()
    }

    fn paint_line(&mut self) {
        let Some(fb) = self.fb.as_ref() else { return };
        let surface = Surface {
            fb,
            rotation: self.rotation,
        };
        let p = Painter {
            surface,
            font: text::font_for(&surface),
            scale: 1,
        };
        if !self.cleared {
            fb.clear(RED);
            Self::title(&p, "");
            self.cleared = true;
        }
        self.row += p.wrapped(self.row, self.line.as_str(), WHITE, RED);
    }
}

impl Write for Report {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        uart::write_str(s);
        for part in s.split_inclusive('\n') {
            let (text, ends) = match part.strip_suffix('\n') {
                Some(t) => (t, true),
                None => (part, false),
            };
            let _ = self.line.write_str(text.trim_end_matches('\r'));
            if ends {
                self.paint_line();
                self.line.clear();
            }
        }
        Ok(())
    }
}
