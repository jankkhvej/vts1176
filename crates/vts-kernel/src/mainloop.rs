//! The main loop (brief, Event loop and robustness): a frame every 16 ms,
//! phases in a fixed order, each with a time budget measured on the 1 MHz
//! system timer, the watchdog kicked once per frame, and `wfi` until the
//! next frame or timer.
//!
//! There is no keyboard, network or USB yet, so of the six phases only
//! render, parser and timers run. The host is a demo source: a page that
//! shows what the renderer draws (`vts_core::sample::demo_page`), then a
//! scroll of sample lines through the region above the status line as fast
//! as the parser budget allows, in turn. The status line on the screen's
//! last row and the serial log show the timings.
//!
//! Frames are coherent: while the renderer is still drawing a screen state
//! (its budget ran out), host output waits, so the screen only ever shows
//! whole states. During a fast scroll it jumps many lines at a time
//! instead of showing rows from different moments.

use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use vts_board::phases::PhaseStats;
use vts_board::resetnote::{Phase, Reason};
use vts_board::timerq::TimerQueue;
use vts_core::render::{self, Fonts, GLYPH_SLOTS, Glyph, Renderer, Rotation};
use vts_core::screen::Screen;
use vts_core::{Attrs, Cell, Display, Rgb, memory, sample};
use vts_term::Alacritty;

use crate::display::{FbCopy, FbDisplay};
use crate::fb::Framebuffer;
use crate::text::{self, Line};
use crate::{console, heap, led, note, surface, timer, watchdog};

/// One frame of the loop (brief: target 60 per second, about 16 ms).
const FRAME_US: u64 = 16_000;
/// Phase budgets per frame (brief, table of phases).
const RENDER_BUDGET_US: u32 = 8_000;
const PARSER_BUDGET_US: u32 = 4_000;
/// The panel shows at most 30 frames per second, so a new screen state is
/// drawn at most that often; a drawing that ran out of time goes on in
/// the next loop frame.
const RENDER_PERIOD_US: u64 = 33_333;
/// Host output is fed in slices of up to this many bytes.
const SLICE: usize = 4096;
/// How long each part of the demo runs.
const DEMO_PART_US: u64 = 20_000_000;

/// Most cells the renderer's shadow holds: Terminus 8x16 on a rotated
/// 2048x1536 screen (256x96).
const MAX_CELLS: usize = 256 * 96;

/// All zeros, so the shadow sits in .bss and adds nothing to kernel.img;
/// the renderer marks every cell stale before its first drawing.
pub const ZERO_CELL: Cell = Cell {
    ch: '\0',
    fg: Rgb { r: 0, g: 0, b: 0 },
    bg: Rgb { r: 0, g: 0, b: 0 },
    attrs: Attrs(0),
};
static mut SHADOW: [Cell; MAX_CELLS] = [ZERO_CELL; MAX_CELLS];
static mut GLYPHS: [Glyph; GLYPH_SLOTS] = [Glyph::EMPTY; GLYPH_SLOTS];
static BUFFERS_TAKEN: AtomicBool = AtomicBool::new(false);

/// The renderer's shadow and glyph buffers; `None` after the first call.
fn take_buffers() -> Option<(&'static mut [Cell], &'static mut [Glyph])> {
    if BUFFERS_TAKEN.swap(true, Ordering::Relaxed) {
        return None;
    }
    // SAFETY: the flag above hands out the only references, once.
    Some(unsafe { (&mut *addr_of_mut!(SHADOW), &mut *addr_of_mut!(GLYPHS)) })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TimerId {
    /// Refresh the status line (once a second).
    Status,
    /// Write the timings to the serial log.
    Log,
    /// Switch between the demo page and the scroll.
    DemoPart,
    /// Toggle the ACT LED.
    Heartbeat,
}

const STATUS_US: u64 = 1_000_000;
const HEARTBEAT_US: u64 = 500_000;
const LOG_US: u64 = 5_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Page,
    Scroll,
}

/// Timings since the last status line.
#[derive(Default)]
struct Window {
    render: PhaseStats,
    parser: PhaseStats,
    /// Loop work per frame, without the sleep.
    frame: PhaseStats,
    bytes: usize,
    /// Screen states drawn to the end.
    complete: u32,
    /// Frames in which host output waited for the renderer.
    waits: u32,
}

impl Window {
    /// The window so far; the next one starts empty, but overruns keep
    /// counting from boot.
    fn take(&mut self) -> Window {
        Window {
            render: self.render.take_window(),
            parser: self.parser.take_window(),
            frame: self.frame.take_window(),
            bytes: core::mem::take(&mut self.bytes),
            complete: core::mem::take(&mut self.complete),
            waits: core::mem::take(&mut self.waits),
        }
    }
}

/// Run the loop with the boot log's framebuffer (or a new one). Never
/// returns; without a framebuffer it says so and falls back to the
/// display test's own framebuffer handling.
pub fn run(fb: Option<Framebuffer>, rotation: Rotation, copy: FbCopy) -> ! {
    let fb = match fb.map(Ok).unwrap_or_else(|| {
        let (w, h) = crate::fb::display_size().unwrap_or(crate::fb::FALLBACK_SIZE);
        crate::fb::init(w, h)
    }) {
        Ok(fb) => fb,
        Err(e) => {
            let _ = write!(console::Log, "main loop: no framebuffer ({e:?})\r\n");
            crate::demo::run("main loop had no framebuffer", 0, "", "", None)
        }
    };
    let mut display = FbDisplay { fb, copy };
    let size = display.size();
    let (lw, _) = rotation.logical(size);
    let large = lw >= 1600;
    let normal = if large {
        text::large_font()
    } else {
        text::small_font()
    };
    let fonts = Fonts {
        normal,
        bold: Some(text::bold_font(large)),
    };
    let (cols, rows) = render::grid_size(size, rotation, &normal);
    let (shadow, glyphs) = take_buffers().expect("main loop runs once");
    // A very large screen with the small font has more cells than the
    // shadow holds: use the rows that fit (the rest stays margin).
    let rows =
        rows.min((shadow.len() / usize::from(cols.max(1))).min(usize::from(u16::MAX)) as u16);
    let Some(mut renderer) = Renderer::new(fonts, rotation, size, cols, rows, shadow, glyphs)
    else {
        let _ = write!(
            console::Log,
            "main loop: no grid fits a {}x{} screen\r\n",
            size.0,
            size.1
        );
        crate::demo::run("main loop had no grid", 0, "", "", Some(display.fb))
    };
    let (cols, rows) = renderer.size();
    let cell_px = (normal.width() as u16, normal.height() as u16);
    let mut screen = Alacritty::new(cols, rows, cell_px);
    let limit = heap::stats().map_or(usize::MAX, |s| memory::heap_limit(s.size));

    let _ = write!(
        console::Log,
        "main loop: {}x{} framebuffer, rotation {}, {cols}x{rows} cells of {}x{}, frame {} ms, budgets render {} ms, parser {} ms, copy {}\r\n",
        size.0,
        size.1,
        rotation.degrees(),
        cell_px.0,
        cell_px.1,
        FRAME_US / 1000,
        RENDER_BUDGET_US / 1000,
        PARSER_BUDGET_US / 1000,
        copy.name(),
    );
    // From here on the terminal owns the screen; a fault report paints
    // over it.
    console::show(&display.fb, surface_rotation(rotation));
    watchdog::set_timeout(watchdog::TIMEOUT_MS);

    led::init();
    let mut timers: TimerQueue<TimerId, 4> = TimerQueue::new();
    let start = timer::now();
    let _ = timers.schedule(TimerId::Status, start + STATUS_US);
    let _ = timers.schedule(TimerId::Log, start + LOG_US);
    let _ = timers.schedule(TimerId::DemoPart, start + DEMO_PART_US);
    let _ = timers.schedule(TimerId::Heartbeat, start + HEARTBEAT_US);
    let mut timer_overflows = 0u32;

    let mut part = Part::Page;
    let mut page_pending = true;
    let mut line_no = 0u32;
    let mut slice = [0u8; SLICE];
    let mut win = Window::default();
    let mut last = Window::default();
    let mut dropped_lines = 0usize;
    // Time spent on the current screen state so far, and the last one
    // drawn from a full redraw.
    let mut drawing_us = 0u32;
    let mut full_redraw_us = 0u32;
    let mut full_pending = true;
    let mut next_render = start;
    let mut render_done = true;
    let mut next_frame = start;

    loop {
        let frame_start = timer::now();
        watchdog::kick();

        // 2. Render: at most once per panel frame, then until done.
        if !render_done || frame_start >= next_render {
            note::set(Reason::Running(Phase::Render));
            if render_done {
                next_render = frame_start + RENDER_PERIOD_US;
            }
            // While a state is unfinished the parser waits, so its time
            // goes to the renderer.
            let budget = if render_done {
                RENDER_BUDGET_US
            } else {
                RENDER_BUDGET_US + PARSER_BUDGET_US
            };
            let deadline = frame_start + u64::from(budget);
            let out = renderer.render_until(&mut screen, &mut display, frame_start, &mut || {
                timer::now() < deadline
            });
            if out.drew {
                display.present();
            }
            let took = (timer::now() - frame_start) as u32;
            if out.drew || !out.done {
                win.render.record(took, budget);
                drawing_us += took;
            }
            render_done = out.done;
            if out.done {
                if out.drew {
                    win.complete += 1;
                }
                if full_pending && out.drew {
                    full_redraw_us = drawing_us;
                    full_pending = false;
                }
                drawing_us = 0;
            }
        }

        // 3. Parser: demo host output into the engine, within its budget,
        // but only once the last screen state is fully drawn (coherent
        // frames, see the top of this file). The host's bytes wait in its
        // buffer meanwhile; with a network, TCP flow control slows it.
        note::set(Reason::Running(Phase::Parser));
        let parse_start = timer::now();
        let parse_end = parse_start + u64::from(PARSER_BUDGET_US);
        let parse = render_done;
        if !parse {
            win.waits += 1;
        }
        if parse && page_pending {
            page_pending = false;
            // A scroll region of all rows but the last, which holds the
            // status line.
            let mut l = Line::new();
            let _ = write!(l, "\x1b[1;{}r", rows.max(2) - 1);
            screen.feed(l.as_str().as_bytes());
            let mut fed = 0;
            sample::demo_page(cols, &mut |b| {
                screen.feed(b);
                fed += b.len();
            });
            win.bytes += fed;
        }
        while parse && part == Part::Scroll && timer::now() < parse_end {
            let mut len = 0;
            while len + usize::from(cols) + 16 <= SLICE {
                len += sample::text_line(line_no, cols, &mut slice[len..]);
                line_no = line_no.wrapping_add(1);
            }
            dropped_lines += memory::feed(&mut screen, &slice[..len], limit, in_use);
            win.bytes += len;
        }
        // Answers to host queries have nowhere to go yet.
        while screen.take_reply(&mut slice) > 0 {}
        if parse {
            win.parser
                .record((timer::now() - parse_start) as u32, PARSER_BUDGET_US);
        }

        // 6. Timers, then sleep until the next frame or timer.
        note::set(Reason::Running(Phase::Timers));
        let now = timer::now();
        while let Some(id) = timers.pop_expired(now) {
            let again = match id {
                TimerId::Status => {
                    last = win.take();
                    status_line(&mut screen, cols, rows, &last, full_redraw_us, part);
                    now + STATUS_US
                }
                TimerId::Log => {
                    log(&last, full_redraw_us, dropped_lines, timer_overflows);
                    now + LOG_US
                }
                TimerId::DemoPart => {
                    part = match part {
                        Part::Page => Part::Scroll,
                        Part::Scroll => {
                            page_pending = true;
                            Part::Page
                        }
                    };
                    // Time the next screen state's drawing from scratch.
                    renderer.invalidate();
                    full_pending = true;
                    drawing_us = 0;
                    now + DEMO_PART_US
                }
                TimerId::Heartbeat => {
                    led::toggle();
                    now + HEARTBEAT_US
                }
            };
            if timers.schedule(id, again).is_err() {
                timer_overflows += 1;
            }
        }
        win.frame
            .record((timer::now() - frame_start) as u32, FRAME_US as u32);

        next_frame += FRAME_US;
        let now = timer::now();
        if next_frame < now {
            // Late: start the next frame now rather than catch up.
            next_frame = now;
        }
        let wake = timers
            .next_deadline()
            .map_or(next_frame, |t| t.min(next_frame));
        while timer::now() < wake {
            timer::sleep_until(wake);
        }
    }
}

fn in_use() -> usize {
    heap::stats().map_or(0, |s| s.in_use)
}

fn ms(us: u32) -> (u32, u32) {
    (us / 1000, us % 1000 / 100)
}

/// Write the timings onto the last row, in inverse video, without moving
/// the cursor (DECSC / DECRC around it).
fn status_line(screen: &mut Alacritty, cols: u16, rows: u16, w: &Window, full_us: u32, part: Part) {
    let r = &w.render;
    let mut l = Line::new();
    let (avg, max, full) = (ms(r.average_us()), ms(r.max_us), ms(full_us));
    let _ = write!(
        l,
        " {} | render avg {}.{} max {}.{} ms, full {}.{} ms, {}/s | parse {} KB/s, waited {}/s | over R{} P{} F{} | heap {} KB | {} s",
        if part == Part::Page { "page" } else { "scroll" },
        avg.0,
        avg.1,
        max.0,
        max.1,
        full.0,
        full.1,
        w.complete,
        w.bytes >> 10,
        w.waits,
        r.overruns,
        w.parser.overruns,
        w.frame.overruns,
        in_use() >> 10,
        timer::now() / 1_000_000,
    );
    let mut out = Line::new();
    let _ = write!(out, "\x1b7\x1b[{rows};1H\x1b[0;7m");
    screen.feed(out.as_str().as_bytes());
    // Cut or pad to the width, so the line never wraps or scrolls.
    let text = l.as_str();
    let shown = text
        .char_indices()
        .nth(usize::from(cols))
        .map_or(text, |(i, _)| &text[..i]);
    screen.feed(shown.as_bytes());
    for _ in shown.chars().count()..usize::from(cols) {
        screen.feed(b" ");
    }
    screen.feed(b"\x1b8");
}

fn log(w: &Window, full_us: u32, dropped_lines: usize, timer_overflows: u32) {
    let (r, p, f) = (&w.render, &w.parser, &w.frame);
    let _ = write!(
        console::Log,
        "main loop: render avg {} max {} us ({} runs, {} overruns), full redraw {} us, {} states/s; parser avg {} max {} us, {} KB/s ({} overruns, waited in {} frames); frame work avg {} max {} us ({} overruns); heap {} KB, {} lines trimmed, {} timer overflows\r\n",
        r.average_us(),
        r.max_us,
        r.runs,
        r.overruns,
        full_us,
        w.complete,
        p.average_us(),
        p.max_us,
        w.bytes >> 10,
        p.overruns,
        w.waits,
        f.average_us(),
        f.max_us,
        f.overruns,
        in_use() >> 10,
        dropped_lines,
        timer_overflows,
    );
}

/// The same rotation as the console's type, for fault reports.
fn surface_rotation(r: Rotation) -> surface::Rotation {
    match r {
        Rotation::R0 => surface::Rotation::R0,
        Rotation::R90 => surface::Rotation::R90,
        Rotation::R180 => surface::Rotation::R180,
        Rotation::R270 => surface::Rotation::R270,
    }
}
