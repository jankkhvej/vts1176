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
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::fb::{self, Framebuffer};
use crate::surface::{Rotation, Surface};
use crate::text::{self, Line, Painter};
use crate::{timer, uart, watchdog};

/// The usual landscape mounting of the panel (brief, display plan).
const ROTATION: Rotation = Rotation::R270;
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

/// The boot log: each line goes to the serial console and, once
/// [`init_screen`] has a framebuffer, to the screen. Lines end with `\n`;
/// `\r` is dropped on the screen.
pub struct Log;

impl Write for Log {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        uart::write_str(s);
        // SAFETY: single core; the boot log is used only by the main code
        // during boot (never from an interrupt or the fault handler), and
        // no reference to it outlives this call.
        let log = unsafe { &mut *addr_of_mut!(BOOT_LOG) };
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
            rotation: ROTATION,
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

    /// Clear the screen and paint the newest lines that fit under the title.
    fn repaint(&mut self) {
        let Some(fb) = self.fb.as_ref() else { return };
        let p = Self::painter(fb);
        let (cols, rows) = p.grid();
        fb.clear(BLACK);
        p.surface
            .fill_rect(0, 0, p.surface.width(), p.cell_height(), AMBER);
        p.text(0, 0, " VTS1176 boot log", BLACK, AMBER);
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
pub fn init_screen() {
    let (w, h) = fb::display_size().unwrap_or(fb::FALLBACK_SIZE);
    let Ok(fbuf) = fb::init(w, h) else {
        uart::write_str("console: no framebuffer, boot log on serial only\r\n");
        return;
    };
    show(&fbuf, ROTATION);
    // SAFETY: as in `Log::write_str`.
    let log = unsafe { &mut *addr_of_mut!(BOOT_LOG) };
    log.fb = Some(fbuf);
    log.repaint();
}

/// Hand the boot log's framebuffer to the next user (the display test);
/// the screen keeps showing the log until that user draws.
pub fn take_framebuffer() -> Option<Framebuffer> {
    // SAFETY: as in `Log::write_str`.
    unsafe { (*addr_of_mut!(BOOT_LOG)).fb.take() }
}

/// Keep the screen as it is for `ms` milliseconds, kicking the watchdog,
/// so it can be read or photographed.
pub fn hold(ms: u32) {
    let end = timer::now() + u64::from(ms) * 1000;
    while timer::now() < end {
        watchdog::kick();
        timer::delay_ms(250);
    }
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
pub fn show(fb: &Framebuffer, rotation: Rotation) {
    TARGET_BASE.store(0, Ordering::Relaxed);
    TARGET_WIDTH.store(fb.width, Ordering::Relaxed);
    TARGET_HEIGHT.store(fb.height, Ordering::Relaxed);
    TARGET_PITCH.store(fb.pitch, Ordering::Relaxed);
    TARGET_ROTATION.store(rotation.degrees(), Ordering::Relaxed);
    TARGET_BASE.store(fb.base as u32, Ordering::Relaxed);
}

/// No framebuffer on the screen any more (it is being released).
pub fn hide() {
    TARGET_BASE.store(0, Ordering::Relaxed);
}

/// Set by the first [`Report`]: a fault while reporting must not report
/// again.
static REPORTING: AtomicBool = AtomicBool::new(false);

/// A fault or panic report: each line goes to the serial console and onto
/// the registered framebuffer, which the first line turns red. Only for
/// the fatal paths, which never return to the code they interrupted.
pub struct Report {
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
    /// Start a report. Also gives the watchdog `hold_ms` before it resets
    /// the board, so the screen can be photographed.
    pub fn start(hold_ms: u32) -> Report {
        watchdog::set_timeout(hold_ms);
        let first = !REPORTING.load(Ordering::Relaxed);
        REPORTING.store(true, Ordering::Relaxed);
        let base = TARGET_BASE.load(Ordering::Relaxed) as usize;
        let fb = (first && base != 0).then(|| Framebuffer {
            base,
            width: TARGET_WIDTH.load(Ordering::Relaxed),
            height: TARGET_HEIGHT.load(Ordering::Relaxed),
            pitch: TARGET_PITCH.load(Ordering::Relaxed),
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
    pub fn nested(&self) -> bool {
        self.nested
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
            p.surface
                .fill_rect(0, 0, surface.width(), p.cell_height(), WHITE);
            p.text(0, 0, " VTS1176 stopped", RED, WHITE);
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
