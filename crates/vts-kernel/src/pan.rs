//! Smooth-scroll experiment (`vts.run=pan-test`): does the firmware's
//! virtual offset (mailbox tag 0x00048009) move the picture smoothly
//! enough to scroll the whole screen without moving memory? See the
//! brief, MVP cursor and smooth scroll.
//!
//! The framebuffer is made wider than the display. With the panel turned
//! 270 degrees a logical line is a physical column, so scrolling moves
//! the window along X. The buffer is a ring of `R` line slots (the lines
//! on the screen, one more, and as many as the fastest speed draws ahead
//! of the window), followed by a copy of the first screenful of slots:
//! each line is drawn in its slot and, if the slot is in the first
//! screenful, again `R` slots further on. When the window
//! passes the end of the ring it jumps back by the ring's size and shows
//! the same picture, so wrapping costs nothing.
//!
//! Before allocating, the firmware is asked which virtual widths it would
//! accept (test tag 0x00044004), and the answers are logged. If it gives a
//! narrower buffer than asked (on the board it capped the width at twice
//! the display's, 20 Dec 2026), the ring is cut to fit, down to exactly the
//! screen's lines: then each new line is drawn into the slot of the line
//! at the top of the window, which shows it there for up to a frame before
//! the move. Narrower than that, the test stops.
//!
//! Logged and drawn into each new line: how long each set-offset call
//! takes (if the firmware waits for the next frame, about a frame time),
//! and what the firmware answers. The video of the panel shows whether
//! the move tears (a step in the `─` rules across each line). Test code,
//! paced by the system timer; the watchdog is kicked every frame.

use core::fmt::Write;

use vts_board::phases::PhaseStats;
use vts_board::resetnote::{Phase, Reason};

use crate::fb::{self, Framebuffer};
use crate::surface::{Rotation, Surface};
use crate::text::{self, Line, Painter};
use crate::{console, note, timer, watchdog};

/// The panel shows 30 frames per second.
const FRAME_US: u64 = 33_333;
/// Scroll speeds tried in turn, in pixels per frame: about DEC's 6 lines
/// per second at 32-pixel lines, one line per frame, two lines per frame.
const SPEEDS: [u32; 3] = [6, 32, 64];
const SPEED_US: u64 = 15_000_000;
/// Back-to-back set-offset calls timed at the start.
const BURST: u32 = 60;
/// The test's results are drawn again every this many lines.
const REPEAT: u32 = 50;
/// Each call may wait on the firmware for a frame or more.
const WATCHDOG_MS: u32 = 10_000;

// RGB565 colours.
const BLACK: u16 = 0x0000;
const DARK: u16 = 0x2104;
const GREY: u16 = 0xc618;
const AMBER: u16 = 0xfd20;

/// How long a failure stays on the screen when the test runs `once`.
const FAIL_HOLD_MS: u32 = 20_000;

/// Run the test. With `once`, go through each speed one time, release the
/// framebuffer and return (`vts.run=all`); otherwise run until reset. A
/// failure is shown on the screen, for 20 s with `once`, else for good.
pub(crate) fn run(fb: Option<Framebuffer>, once: bool) {
    let size = fb::display_size().unwrap_or(fb::FALLBACK_SIZE);
    if let Err(why) = test(fb, size, once) {
        fail(size, why.as_str(), once);
    }
}

#[expect(
    clippy::result_large_err,
    reason = "test code, called once: the reason for stopping is a line on the stack"
)]
fn test(fb: Option<Framebuffer>, (pw, ph): (u32, u32), once: bool) -> Result<(), Line> {
    note::set(Reason::Running(Phase::DisplayTest));
    watchdog::set_timeout(WATCHDOG_MS);
    if let Some(f) = fb {
        console::hide();
        fb::release(f);
    }
    // Logical lines run along physical X (rotation 270).
    let font = if ph >= 1600 {
        text::large_font()
    } else {
        text::small_font()
    };
    let line_px = font.height();
    // Lines on the screen, counting a partly shown one.
    let visible = pw.div_ceil(line_px);
    // New lines are drawn before the window moves, up to the fastest
    // speed ahead of it: the ring holds the screen, one more line and
    // that much more, so a slot is drawn only after its line has left.
    let max_speed = SPEEDS.iter().copied().max().unwrap_or(0);
    let mut slots = visible + 1 + max_speed.div_ceil(line_px);
    let ring_px = slots * line_px;
    // The copy after the ring: whole lines, so every copied row is drawn.
    let copied = visible;
    let virt_w = ring_px + copied * line_px;
    let _ = write!(
        console::Log,
        "pan: display {pw}x{ph}, lines of {line_px} px, {slots} slots, asking for a virtual {virt_w}x{ph}\r\n"
    );
    // What the firmware would accept, without allocating.
    let mut sizes = Line::new();
    let _ = write!(sizes, "test virtual size:");
    for (w, h) in [(virt_w, ph), (2 * pw, ph), (4096, ph), (pw, 2 * ph)] {
        let got = fb::test_virtual_size(w, h);
        let _ = write!(
            console::Log,
            "pan: test virtual size {w}x{h} -> {got:?}\r\n"
        );
        let _ = match got {
            Some((gw, gh)) => write!(sizes, " {w}x{h}->{gw}x{gh}"),
            None => write!(sizes, " {w}x{h}->failed"),
        };
    }
    let fbuf = match fb::init_virtual((pw, ph), (virt_w, ph)) {
        Ok((f, window)) if window == (pw, ph) => f,
        Ok((f, window)) => {
            let mut l = Line::new();
            let _ = write!(
                l,
                "pan test: the firmware made the window {}x{} instead of {pw}x{ph}; stopped",
                window.0, window.1
            );
            fb::release(f);
            return Err(l);
        }
        Err(e) => {
            let mut l = Line::new();
            let _ = write!(
                l,
                "pan test: a virtual {virt_w}x{ph} framebuffer was refused ({e:?}); stopped"
            );
            return Err(l);
        }
    };
    let _ = write!(
        console::Log,
        "pan: got a virtual {}x{}, pitch {} bytes, at {:#x}\r\n",
        fbuf.width(),
        fbuf.height(),
        fbuf.pitch(),
        fbuf.base()
    );
    // A narrower buffer: cut the ring to what fits, but never below the
    // screen's lines (see the top of this file).
    let asked = (virt_w, slots);
    let fits = (fbuf.width() / line_px).saturating_sub(copied);
    if fits < slots {
        if fits < visible {
            let mut l = Line::new();
            let _ = write!(
                l,
                "pan test: got a virtual {}x{}, narrower than the {} needed for {visible} slots; stopped ({})",
                fbuf.width(),
                fbuf.height(),
                (visible + copied) * line_px,
                sizes.as_str()
            );
            fb::release(fbuf);
            return Err(l);
        }
        slots = fits;
    }
    let ring_px = slots * line_px;
    let virt_w = ring_px + copied * line_px;
    console::show(&fbuf, Rotation::R270);
    let painter = Painter {
        surface: Surface {
            fb: &fbuf,
            rotation: Rotation::R270,
        },
        font,
        scale: 1,
    };

    // The results so far, repeated on the screen every `REPEAT` lines
    // (there may be no serial cable).
    let mut summary = [const { Line::new() }; 5];
    let _ = write!(
        summary[0],
        "pan test: display {pw}x{ph}, virtual {}x{} asked {}, pitch {}, {slots} slots of {line_px} px{}",
        fbuf.width(),
        fbuf.height(),
        asked.0,
        fbuf.pitch(),
        if slots < asked.1 {
            " (ring cut to fit: the newest line is drawn while its slot is still at the top)"
        } else {
            ""
        }
    );
    summary[4] = sizes;

    // What the firmware says about some offsets, without moving.
    let _ = write!(summary[1], "test offset:");
    for (x, y) in [
        (0, 0),
        (line_px, 0),
        (ring_px, 0),
        (virt_w - pw + 1, 0),
        (virt_w, 0),
        (0, 8),
    ] {
        let got = fb::test_offset(x, y);
        let _ = write!(console::Log, "pan: test offset ({x}, {y}) -> {got:?}\r\n");
        let _ = match got {
            Some((gx, gy)) => write!(summary[1], " ({x},{y})->({gx},{gy})"),
            None => write!(summary[1], " ({x},{y})->failed"),
        };
    }

    // Back-to-back calls: if each waits for the next frame, they take
    // about a frame time each.
    let mut burst = PhaseStats::new();
    let mut answers_differ = 0;
    let mut readback_differs = 0;
    for i in 0..BURST {
        let x = (i % 2) * line_px;
        let start = timer::now();
        let got = fb::set_offset(x, 0);
        burst.record((timer::now() - start) as u32, 0);
        if got != Some((x, 0)) {
            answers_differ += 1;
        }
        if fb::get_offset() != Some((x, 0)) {
            readback_differs += 1;
        }
        watchdog::kick();
    }
    let _ = write!(
        console::Log,
        "pan: {BURST} set-offset calls back to back: avg {} us, max {} us, {answers_differ} answers not as asked, {readback_differs} read back different\r\n",
        burst.average_us(),
        burst.max_us
    );
    let _ = write!(
        summary[2],
        "{BURST} set-offset calls back to back: avg {} us, max {} us, {answers_differ} answers not as asked, {readback_differs} read back different",
        burst.average_us(),
        burst.max_us
    );
    let _ = write!(
        summary[3],
        "speeds {SPEEDS:?} px/frame, {} s each; at a frame time per call the firmware waits for the next frame",
        SPEED_US / 1_000_000
    );

    let mut scroll = 0u64; // absolute scroll position in pixels
    let mut next_line = 0u32; // first line not drawn yet
    let mut calls = PhaseStats::new();
    let mut draw = PhaseStats::new();
    let mut late = 0u32;
    let mut wrong = 0u32;
    let mut speed_i = 0;
    let mut speed_end = timer::now() + SPEED_US;
    let mut next_frame = timer::now();
    let mut label = Line::new();
    loop {
        let speed = SPEEDS[speed_i];
        // Lines that will be in the window after this frame's move.
        let start = timer::now();
        let bottom = scroll + u64::from(speed) + u64::from(pw);
        while u64::from(next_line) * u64::from(line_px) < bottom {
            label.clear();
            let k = (next_line % REPEAT) as usize;
            let _ = if k < summary.len() {
                write!(label, "{next_line:6} {}  ", summary[k].as_str())
            } else {
                write!(
                    label,
                    "{next_line:6} {speed:2} px/frame  set offset avg {:5} max {:5} us  late {late} wrong {wrong}  draw {:4} us ",
                    calls.average_us(),
                    calls.max_us,
                    draw.last_us,
                )
            };
            let slot = next_line % slots;
            let bg = if next_line % 2 == 0 { BLACK } else { DARK };
            let fg = if next_line % 10 == 0 { AMBER } else { GREY };
            for row in [slot, slot + slots] {
                if row < slots + copied {
                    let used = painter.text(0, row, label.as_str(), fg, bg);
                    let (cols, _) = painter.grid();
                    for c in used..cols {
                        painter.text(c, row, "─", fg, bg);
                    }
                }
            }
            next_line += 1;
        }
        draw.record((timer::now() - start) as u32, 0);

        // Wait for the frame, then move.
        if timer::now() > next_frame + 2_000 {
            late += 1;
            next_frame = timer::now();
        }
        while timer::now() < next_frame {
            timer::sleep_until(next_frame);
        }
        next_frame += FRAME_US;
        scroll += u64::from(speed);
        let x = (scroll % u64::from(ring_px)) as u32;
        let start = timer::now();
        let got = fb::set_offset(x, 0);
        calls.record((timer::now() - start) as u32, 0);
        if got != Some((x, 0)) {
            wrong += 1;
        }
        watchdog::kick();

        if timer::now() >= speed_end {
            let _ = write!(
                console::Log,
                "pan: {speed} px/frame for {} s: set offset avg {} us, max {} us; drawing new lines avg {} max {} us; {late} late frames, {wrong} answers not as asked\r\n",
                SPEED_US / 1_000_000,
                calls.average_us(),
                calls.max_us,
                draw.average_us(),
                draw.max_us,
            );
            calls = PhaseStats::new();
            draw = PhaseStats::new();
            late = 0;
            wrong = 0;
            speed_i = (speed_i + 1) % SPEEDS.len();
            if once && speed_i == 0 {
                // Back to the start, in case the firmware keeps the offset
                // for the next framebuffer.
                let _ = fb::set_offset(0, 0);
                console::hide();
                fb::release(fbuf);
                return Ok(());
            }
            speed_end = timer::now() + SPEED_US;
        }
    }
}

/// The test cannot go on: say why on the serial log and on a plain
/// framebuffer of the display's size (there may be no serial cable), then
/// keep the board alive.
fn fail(size: (u32, u32), why: &str, once: bool) {
    let _ = write!(console::Log, "{why}\r\n");
    let shown = fb::init(size.0, size.1).ok();
    if let Some(f) = &shown {
        f.clear(BLACK);
        console::show(f, Rotation::R270);
        let surface = Surface {
            fb: f,
            rotation: Rotation::R270,
        };
        let painter = Painter {
            surface,
            font: text::font_for(&surface),
            scale: 1,
        };
        painter.wrapped(1, why, AMBER, BLACK);
    }
    let end = timer::now() + u64::from(FAIL_HOLD_MS) * 1000;
    while !once || timer::now() < end {
        watchdog::kick();
        timer::delay_ms(200);
    }
    if let Some(f) = shown {
        console::hide();
        fb::release(f);
    }
}
