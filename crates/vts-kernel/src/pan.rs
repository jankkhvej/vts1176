//! Smooth-scroll experiment (`vts.run=pan-test`): does the firmware's
//! virtual offset (mailbox tag 0x00048009) move the picture smoothly
//! enough to scroll the whole screen without moving memory? See the
//! brief, MVP cursor and smooth scroll.
//!
//! The framebuffer is made wider than the display. With the panel turned
//! 270 degrees a logical line is a physical column, so scrolling moves
//! the window along X. The buffer is a ring of `R` line slots (the lines
//! on the screen plus one partly shown), followed by a copy of the first
//! screenful of slots: each line is drawn in its slot and, if the slot is
//! in the first screenful, again `R` slots further on. When the window
//! passes the end of the ring it jumps back by the ring's size and shows
//! the same picture, so wrapping costs nothing.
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

pub fn run(fb: Option<Framebuffer>) -> ! {
    note::set(Reason::Running(Phase::DisplayTest));
    watchdog::set_timeout(WATCHDOG_MS);
    let (pw, ph) = fb::display_size().unwrap_or(fb::FALLBACK_SIZE);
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
    let visible = pw / line_px;
    let slots = visible + 1;
    let ring_px = slots * line_px;
    let virt_w = ring_px + pw;
    let _ = write!(
        console::Log,
        "pan: display {pw}x{ph}, lines of {line_px} px, {slots} slots, asking for a virtual {virt_w}x{ph}\r\n"
    );
    let fbuf = match fb::init_virtual((pw, ph), (virt_w, ph)) {
        Ok(f) => f,
        Err(e) => {
            let _ = write!(console::Log, "pan: virtual framebuffer refused ({e:?})\r\n");
            idle()
        }
    };
    let _ = write!(
        console::Log,
        "pan: got a virtual {}x{}, pitch {} bytes, at {:#x}\r\n",
        fbuf.width,
        fbuf.height,
        fbuf.pitch,
        fbuf.base
    );
    if fbuf.width < virt_w {
        let _ = write!(
            console::Log,
            "pan: buffer narrower than asked; stopping\r\n"
        );
        idle()
    }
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
    let mut summary = [const { Line::new() }; 4];
    let _ = write!(
        summary[0],
        "pan test: display {pw}x{ph}, virtual {}x{} asked {virt_w}, pitch {}, {slots} slots of {line_px} px",
        fbuf.width, fbuf.height, fbuf.pitch
    );

    // What the firmware says about some offsets, without moving.
    let _ = write!(summary[1], "test offset:");
    for (x, y) in [
        (0, 0),
        (line_px, 0),
        (ring_px, 0),
        (virt_w - pw, 0),
        (virt_w, 0),
        (0, 8),
    ] {
        let got = fb::test_offset(x, y);
        let _ = write!(console::Log, "pan: test offset ({x}, {y}) -> {got:?}\r\n");
        match got {
            Some((gx, gy)) => write!(summary[1], " ({x},{y})->({gx},{gy})"),
            None => write!(summary[1], " ({x},{y})->failed"),
        }
        .ok();
    }

    // Back-to-back calls: if each waits for the next frame, they take
    // about a frame time each.
    let mut burst = PhaseStats::new();
    let mut answers_differ = 0;
    for i in 0..BURST {
        let x = (i % 2) * line_px;
        let start = timer::now();
        let got = fb::set_offset(x, 0);
        burst.record((timer::now() - start) as u32, 0);
        if got != Some((x, 0)) {
            answers_differ += 1;
        }
        watchdog::kick();
    }
    let _ = write!(
        console::Log,
        "pan: {BURST} set-offset calls back to back: avg {} us, max {} us, {answers_differ} answers not as asked\r\n",
        burst.average_us(),
        burst.max_us
    );
    let _ = write!(
        summary[2],
        "{BURST} set-offset calls back to back: avg {} us, max {} us, {answers_differ} answers not as asked",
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
                if row * line_px < virt_w {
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
            speed_end = timer::now() + SPEED_US;
        }
    }
}

/// Nothing more to try: keep the log on the screen and the board alive.
fn idle() -> ! {
    loop {
        watchdog::kick();
        timer::delay_ms(200);
    }
}
