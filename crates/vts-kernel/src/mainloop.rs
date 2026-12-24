//! The main loop (brief, Event loop and robustness): a frame every 16 ms,
//! phases in a fixed order, each with a time budget measured on the 1 MHz
//! system timer, the watchdog kicked once per frame, and `wfi` until the
//! next frame or timer.
//!
//! USB and the network are also served while the loop would sleep, so a
//! transfer that ends is followed by the next one at once.
//!
//! First the result of the self-test is on the screen (`vts_core::selftest`). Then it
//! belongs to the SSH session (ssh.rs), all rows of it. When there is no host,
//! no network, or no answer, the setup menu opens over it. With `vts.run` on the command
//! line and no host, the host is a demo source: a page that
//! shows what the renderer draws (`vts_core::sample::demo_page`), then
//! sample lines scrolling through the region above the status line, first
//! one line at a time, then as fast as the parser budget allows. Typing on
//! the keyboard interrupts the demo and shows what a host would receive,
//! until no key was pressed for 30 s. The status line on the screen's
//! last row and the serial log show the timings.
//!
//! Frames are coherent: while the renderer is still drawing a screen state
//! (its budget ran out), host output waits, so the screen only ever shows
//! whole states. During a fast scroll it jumps many lines at a time
//! instead of showing rows from different moments. A host can mark where its own
//! states begin and end; then the picture waits for the end (`vts_core::hold`).
//! If the firmware gives a
//! framebuffer of two screens, a new state is drawn on the part the display
//! does not show and then the window moves there (`vts_core::render`).

use alloc::string::String;
use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use vts_board::phases::PhaseStats;
use vts_board::resetnote::{Phase, Reason};
use vts_board::timerq::TimerQueue;
use vts_core::bell::Bell;
use vts_core::hold::Hold;
use vts_core::idle::Idle;
use vts_core::keyboard::KeyModes;
use vts_core::render::{self, Fonts, GLYPH_SLOTS, Glyph, Renderer, Rotation};
use vts_core::screen::Screen;
use vts_core::selftest::SelfTest;
use vts_core::settings::{FontSize, Problems, Settings};
use vts_core::strings::Strings;
use vts_core::{Attrs, Cell, Display, Rgb, memory, sample};
use vts_session::Trouble;
use vts_term::Alacritty;

use crate::display::{self, FbCopy, FbDisplay};
use crate::fb::{self, Framebuffer};
use crate::files::Files;
use crate::input::Input;
use crate::keytest::{self, KeyTest};
use crate::ramtest::Watch;
use crate::setup::Setup;
use crate::text::{self, Line};
use crate::{console, heap, led, note, ssh, surface, timer, uart, usb, watchdog};

/// One frame of the loop (brief: target 60 per second, about 16 ms).
const FRAME_US: u64 = 16_000;
/// Phase budgets per frame (brief, table of phases).
const RENDER_BUDGET_US: u32 = 8_000;
const PARSER_BUDGET_US: u32 = 5_000;
/// Keyboard (0.5 ms) and USB (1 ms) together.
const INPUT_BUDGET_US: u32 = 1_500;
const NETWORK_BUDGET_US: u32 = 3_000;
/// The SD card, only while a file is read or saved.
const FILES_BUDGET_US: u32 = 1_000;
/// While the loop has nothing to do, USB and the network have their turn after
/// this much work on a file.
const FILES_SLICE_US: u64 = 100;
/// The panel shows at most 30 frames per second, so a new screen state is
/// drawn at most that often; a drawing that ran out of time goes on in
/// the next loop frame.
const RENDER_PERIOD_US: u64 = 33_333;
/// The setup menu opens when there has been no network for so long (brief, Network wait).
const OFFLINE_US: u64 = 10_000_000;
/// Host output is fed in slices of up to this many bytes. The clock is read between them, so
/// a large slice wastes the end of the parser's budget or goes far beyond it: 4 KB of coloured
/// text take more than a millisecond.
const SLICE: usize = 1024;
/// How long each part of the demo runs.
const DEMO_PART_US: u64 = 20_000_000;
/// The demo goes on when no key was pressed for this long.
const TYPING_US: u64 = 30_000_000;

/// In the demo's slow scroll, one line this often.
const LINE_US: u64 = 50_000;

/// Most cells the renderer's shadow holds: two pages of Terminus 8x16 on
/// the panel (256x96) with 16 spare rows each.
const MAX_CELLS: usize = 2 * 256 * 112;

/// The longest side of a framebuffer asked for: the limit set in
/// boot/config.txt (`max_framebuffer_width`).
const MAX_FB_SIDE: u32 = 4096;

/// All zeros, so the shadow sits in .bss and adds nothing to kernel.img;
/// the renderer marks every cell stale before its first drawing.
pub(crate) const ZERO_CELL: Cell = Cell {
    ch: '\0',
    fg: Rgb { r: 0, g: 0, b: 0 },
    bg: Rgb { r: 0, g: 0, b: 0 },
    attrs: Attrs(0),
};
static mut SHADOW: [Cell; MAX_CELLS] = [ZERO_CELL; MAX_CELLS];
static mut GLYPHS: [Glyph; GLYPH_SLOTS] = [Glyph::EMPTY; GLYPH_SLOTS];
static BUFFERS_TAKEN: AtomicBool = AtomicBool::new(false);

type Buffers = (&'static mut [Cell], &'static mut [Glyph]);

/// The renderer's shadow and glyph buffers; `None` after the first call.
fn take_buffers() -> Option<Buffers> {
    if BUFFERS_TAKEN.swap(true, Ordering::Relaxed) {
        return None;
    }
    // SAFETY: the flag above hands out the only reference, once.
    let shadow = unsafe { &mut *addr_of_mut!(SHADOW) };
    // SAFETY: as above.
    let glyphs = unsafe { &mut *addr_of_mut!(GLYPHS) };
    Some((shadow, glyphs))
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
    Lines,
    Scroll,
    Typing,
    /// No demo: a real host.
    Session,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Part::Page => "page",
            Part::Lines => "lines",
            Part::Scroll => "scroll",
            Part::Typing => "typing",
            Part::Session => "session",
        }
    }
}

/// Timings since the last status line.
#[derive(Default)]
struct Window {
    /// Keyboard and USB phase.
    input: PhaseStats,
    render: PhaseStats,
    /// Drawing time of each finished screen state, over all its frames.
    state: PhaseStats,
    parser: PhaseStats,
    network: PhaseStats,
    /// Only the frames in which there was a job.
    files: PhaseStats,
    /// Loop work per frame, without the sleep.
    frame: PhaseStats,
    bytes: usize,
    /// Screen states drawn to the end.
    complete: u32,
    /// Frames in which host output waited for the renderer.
    waits: u32,
    /// Frames since boot in which a picture waited for the end of a synchronized update.
    held: u32,
    /// Updates since boot that were shown unfinished, because they took too long.
    cut: u32,
    /// From when the screen changed first to when that was on the display.
    delay: PhaseStats,
}

impl Window {
    /// The window so far; the next one starts empty, but overruns and
    /// the counts of synchronized updates go on from boot.
    fn take(&mut self) -> Window {
        Window {
            input: self.input.take_window(),
            render: self.render.take_window(),
            state: self.state.take_window(),
            parser: self.parser.take_window(),
            network: self.network.take_window(),
            files: self.files.take_window(),
            frame: self.frame.take_window(),
            bytes: core::mem::take(&mut self.bytes),
            complete: core::mem::take(&mut self.complete),
            waits: core::mem::take(&mut self.waits),
            held: self.held,
            cut: self.cut,
            delay: self.delay.take_window(),
        }
    }
}

/// The timings on their way to the serial log. A line takes about 40 ms at
/// 115200 baud, far longer than a frame, so each frame sends only what the
/// UART's FIFO has room for.
struct SerialLine {
    buf: [u8; 1024],
    len: usize,
    sent: usize,
    /// Writes that found no room.
    dropped: u32,
}

impl SerialLine {
    const fn new() -> Self {
        SerialLine {
            buf: [0; 1024],
            len: 0,
            sent: 0,
            dropped: 0,
        }
    }

    /// Everything is out.
    fn is_empty(&self) -> bool {
        self.sent == self.len
    }

    fn send(&mut self) {
        self.sent += uart::write_ready(&self.buf[self.sent..self.len]);
        if self.is_empty() {
            (self.len, self.sent) = (0, 0);
        }
    }
}

impl Write for SerialLine {
    /// Text that does not fit is dropped and counted, a whole write at a
    /// time.
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        if s.len() > self.buf.len() - self.len {
            self.buf.copy_within(self.sent..self.len, 0);
            self.len -= self.sent;
            self.sent = 0;
        }
        match self.buf[self.len..].get_mut(..s.len()) {
            Some(room) => {
                room.copy_from_slice(s.as_bytes());
                self.len += s.len();
            }
            None => self.dropped = self.dropped.wrapping_add(1),
        }
        Ok(())
    }
}

/// The framebuffer and what draws on it, for one font and one rotation.
struct Picture {
    display: FbDisplay,
    renderer: Renderer<'static>,
    /// Pixels of a cell.
    cell_px: (u16, u16),
    font: FontSize,
    rotation: Rotation,
}

impl Picture {
    /// With the boot log's framebuffer, or a new one. Without any it says so and falls
    /// back to the display test's own framebuffer handling.
    fn new(
        fb: Option<Framebuffer>,
        copy: FbCopy,
        two_pages: bool,
        font: FontSize,
        rotation: Rotation,
        buffers: Buffers,
    ) -> Self {
        let size = fb::display_size().unwrap_or(fb::FALLBACK_SIZE);
        let (fb, large) = if two_pages {
            two_page_framebuffer(fb, size, rotation)
        } else {
            (fb, false)
        };
        let fb = match fb.map(Ok).unwrap_or_else(|| fb::init(size.0, size.1)) {
            Ok(fb) => fb,
            Err(e) => {
                let _ = write!(console::Log, "main loop: no framebuffer ({e:?})\r\n");
                crate::demo::run("main loop had no framebuffer", 0, "", "", None)
            }
        };
        let window = large.then_some(display::Window { size, rotation });
        Picture::on(FbDisplay { fb, copy, window }, font, rotation, buffers)
    }

    /// The same with another font or rotation. `two_pages` as for `new`.
    fn change(self, two_pages: bool, font: FontSize, rotation: Rotation) -> Self {
        let buffers = self.renderer.into_buffers();
        let mut display = self.display;
        // The two pages lie side by side or one below the other.
        if two_pages && is_sideways(rotation) != is_sideways(self.rotation) {
            return Picture::new(
                Some(display.fb),
                display.copy,
                two_pages,
                font,
                rotation,
                buffers,
            );
        }
        if let Some(window) = &mut display.window {
            window.rotation = rotation;
        }
        Picture::on(display, font, rotation, buffers)
    }

    fn on(
        mut display: FbDisplay,
        font: FontSize,
        rotation: Rotation,
        (shadow, glyphs): Buffers,
    ) -> Self {
        let size = display.size();
        let (lw, _) = rotation.logical(size);
        let large = match font {
            FontSize::Auto => lw >= 1600,
            FontSize::Small => false,
            FontSize::Large => true,
        };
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
        // A very large screen with the small font has more cells than the
        // shadow holds: use the rows that fit (the rest stays margin).
        let fit = shadow.len() / usize::from(cols.max(1));
        let rows = rows.min(fit.min(usize::from(u16::MAX)) as u16);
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
            display.copy.name(),
        );
        // From here on the terminal owns the screen; a fault report paints
        // over it.
        let shown = display.fb.part(0, 0, size);
        console::show(&shown, surface_rotation(rotation));
        let buffer = (display.fb.width, display.fb.height);
        if display.window.is_some() && !renderer.use_buffer(buffer, &mut display) {
            // The one page is the first.
            let _ = display.move_window(0, 0);
        }
        let _ = match renderer.spare_rows() {
            Some(n) => write!(
                console::Log,
                "main loop: two pages in a {}x{} buffer, {n} spare rows each\r\n",
                buffer.0,
                buffer.1
            ),
            None => write!(console::Log, "main loop: one page, drawn in sight\r\n"),
        };
        Picture {
            display,
            renderer,
            cell_px,
            font,
            rotation,
        }
    }
}

/// Run the loop with the boot log's framebuffer (or a new one). Never
/// returns.
#[expect(clippy::too_many_arguments, reason = "called once")]
pub(crate) fn run(
    fb: Option<Framebuffer>,
    copy: FbCopy,
    two_pages: bool,
    mut input: Input,
    mut files: Option<Files>,
    settings: &Settings<'_>,
    problems: &Problems<'_>,
    mut setup: Setup,
    key_test: bool,
    mut ram_watch: Option<Watch>,
    demo: bool,
    self_test: SelfTest,
) -> ! {
    #[expect(clippy::expect_used, reason = "main calls this once")]
    let buffers = take_buffers().expect("main loop runs once");
    let mut picture = Picture::new(
        fb,
        copy,
        two_pages,
        settings.font,
        settings.rotation,
        buffers,
    );
    let (mut cols, mut rows) = picture.renderer.size();
    let mut screen = Alacritty::new(cols, rows, picture.cell_px);
    screen.set_theme(settings.theme);
    screen.set_cursor(settings.cursor);
    let limit = heap::stats().map_or(usize::MAX, |s| memory::heap_limit(s.size));
    watchdog::set_timeout(watchdog::TIMEOUT_MS);

    led::init();
    let mut timers: TimerQueue<TimerId, 4> = TimerQueue::new();
    let start = timer::now();
    let _ = timers.schedule(TimerId::Status, start + STATUS_US);
    let _ = timers.schedule(TimerId::Log, start + LOG_US);
    let mut session = input.start_session((cols, rows), settings.locale, demo);
    // With a host its list comes first on the screen, then what is wrong in the settings,
    // then the session's texts, which wait so long.
    let mut self_test = session.then_some(self_test);
    let strings = settings.locale.strings();
    let mut told = !session && tell_problems(&mut screen, problems, strings);
    // The demo comes later if there is something to read first.
    let (mut part, mut page_pending) = match (session, told) {
        (true, _) => (Part::Session, false),
        (false, true) => (Part::Typing, false),
        (false, false) => (Part::Page, true),
    };
    let mut key_test = key_test.then(|| KeyTest::new(start, 3 * STATUS_US));
    if !session && key_test.is_none() {
        let wait = if told { TYPING_US } else { DEMO_PART_US };
        let _ = timers.schedule(TimerId::DemoPart, start + wait);
    }
    let _ = timers.schedule(TimerId::Heartbeat, start + HEARTBEAT_US);
    let mut timer_overflows = 0u32;
    let mut serial = SerialLine::new();

    // Bytes from the keyboard on their way to the "host".
    let mut typed = Typed::new();
    let mut line_no = 0u32;
    let mut next_line = start;
    let mut slice = [0u8; SLICE];
    let mut win = Window::default();
    let mut last = Window::default();
    let mut dropped_lines = 0usize;
    // Time spent on the current screen state so far, and the last one
    // drawn from a full redraw.
    let mut drawing_us = 0u32;
    let mut full_redraw_us = 0u32;
    let mut full_pending = true;
    // When the oldest text came that is not on the display yet.
    let mut fed: Option<u64> = None;
    let mut next_render = start;
    let mut render_done = true;
    let mut hold = Hold::default();
    let mut bell = Bell::default();
    let mut next_frame = start;
    // When the session began to wait for the network, and whether the menu is open for that.
    let mut offline: Option<u64> = None;
    let mut open_offline = false;
    let mut idle = Idle::new(settings.screen_off, start);

    loop {
        let frame_start = timer::now();
        watchdog::kick();
        if let Some(turn) = key_test.as_mut().and_then(|t| t.frame(frame_start)) {
            part = if turn.fast { Part::Scroll } else { Part::Lines };
        }

        // 1. Keyboard, with the USB transfers behind it.
        note::set(Reason::Running(Phase::Usb));
        input.new_frame();
        input.poll_usb();
        let in_menu = setup.is_open();
        // Only the host's programs know the modes that they set: a password, too, ends with a
        // plain CR.
        let modes = if in_menu || !input.is_session_open() {
            KeyModes::default()
        } else {
            screen.key_modes()
        };
        let pressed = input.keys(modes, in_menu, &mut idle, &mut serial, &mut |b| {
            typed.push(b.as_bytes());
        });
        if setup.is_open() {
            typed.give(|key| setup.typed(key));
            if pressed.setup {
                // It closes the menu as well.
                setup.typed(b"\x1b");
            }
        } else if session {
            typed.give(|key| input.send_to_host(key));
        } else if pressed.any && !pressed.setup && key_test.is_none() {
            if part != Part::Typing {
                part = Part::Typing;
                page_pending = true;
            }
            let _ = timers.schedule(TimerId::DemoPart, frame_start + TYPING_US);
        }
        if pressed.setup && !setup.is_open() && key_test.is_none() {
            setup.open((cols, rows), picture.cell_px, "");
            picture.renderer.invalidate();
        }
        win.input
            .record((timer::now() - frame_start) as u32, INPUT_BUDGET_US);

        // 2. Render: at most once per panel frame, then until done. Not while the screen is
        // off; before that the last state is finished.
        if matches!(part, Part::Page | Part::Lines | Part::Scroll) {
            // The demo is a host.
            idle.active(frame_start);
        }
        let off = idle.is_off(frame_start);
        if off != fb::is_off() && (render_done || !off) {
            let start = timer::now();
            let answer = if fb::set_off(off) { "" } else { ", no answer" };
            let state = if off { "off" } else { "on" };
            let took = timer::now() - start;
            let mut line = Line::new();
            let _ = write!(line, "screen: {state} after {took} us{answer}\r\n");
            let _ = serial.write_str(line.as_str());
        }
        let mut draw = !fb::is_off() && (!render_done || frame_start >= next_render);
        if draw && render_done {
            // The menu has a screen of its own, which the host does not update.
            let updating = screen.is_updating() && !setup.is_open();
            if hold.wait(updating, frame_start) {
                draw = false;
                win.held += 1;
            } else if updating {
                screen.end_update();
                win.cut += 1;
            }
        }
        if draw {
            note::set(Reason::Running(Phase::Render));
            if render_done {
                next_render = frame_start + RENDER_PERIOD_US;
            }
            // While a state is unfinished the parser waits, so its time
            // goes to the picture.renderer.
            let budget = if render_done {
                RENDER_BUDGET_US
            } else {
                RENDER_BUDGET_US + PARSER_BUDGET_US
            };
            let deadline = frame_start + u64::from(budget);
            if render_done {
                picture.renderer.set_flash(bell.is_on(frame_start));
            }
            let mut shown = input.over(match setup.screen() {
                Some(menu) => menu,
                None => &mut screen,
            });
            let out = picture.renderer.render_until(
                &mut shown,
                &mut picture.display,
                frame_start,
                &mut || timer::now() < deadline,
            );
            if out.drew {
                picture.display.present();
            }
            if out.done && !out.drew {
                // Nothing to draw, or the other page is still on the display: look again in
                // the next loop frame, so that new text does not wait for a whole period.
                next_render = frame_start;
            }
            let took = (timer::now() - frame_start) as u32;
            if out.drew || !out.done {
                win.render.record(took, budget);
                drawing_us += took;
            }
            render_done = out.done;
            if out.done && !out.waiting {
                bell.drawn(timer::now());
            }
            if out.done {
                if out.drew {
                    if let Some(test) = &mut key_test {
                        test.picture(timer::now());
                    }
                    win.complete += 1;
                    if let Some(fed) = fed {
                        win.delay.record((timer::now() - fed) as u32, 0);
                    }
                    win.state.record(drawing_us, 0);
                }
                if full_pending && out.drew {
                    full_redraw_us = drawing_us;
                    full_pending = false;
                }
                drawing_us = 0;
                if !out.waiting {
                    fed = None;
                }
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
        let bytes = win.bytes;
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
            if part == Part::Typing {
                screen.feed(b"\x1b[0m\x1b[2J\x1b[H");
            } else {
                sample::demo_page(cols, &mut |b| {
                    screen.feed(b);
                    win.bytes += b.len();
                });
            }
        }
        if parse {
            setup.draw();
        }
        if parse && !session {
            typed.show(&mut screen);
        }
        if parse && let Some(test) = &mut self_test {
            input.self_test(test);
            let mut text = String::new();
            let over = test.tell(parse_start, &strings.self_test, &mut text);
            screen.feed(text.as_bytes());
            // Writing into a `String` does not fail.
            if over.unwrap_or(true) {
                let _ = write!(serial, "self-test:");
                let _ = match test.problems().next() {
                    None => write!(serial, " OK"),
                    Some(_) => test.problems().try_for_each(|p| write!(serial, " {p:?}")),
                };
                let _ = write!(serial, "\r\n");
                self_test = None;
                told = tell_problems(&mut screen, problems, strings);
            }
        }
        while parse && session && self_test.is_none() && timer::now() < parse_end {
            let mut ended = false;
            let len = input.feed_from_host(SLICE, |text| {
                let used;
                (used, ended) = screen.feed_to_update_end(text);
                dropped_lines += memory::enforce(&mut screen, in_use(), limit);
                used
            });
            win.bytes += len;
            if len == 0 {
                break;
            }
            idle.active(parse_start);
            if ended && timer::now() >= next_render {
                // A whole update, and a picture is due: draw it before the next one begins.
                break;
            }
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
        if parse && part == Part::Lines && parse_start >= next_line {
            next_line = parse_start + LINE_US;
            let len = sample::text_line(line_no, cols, &mut slice);
            line_no = line_no.wrapping_add(1);
            dropped_lines += memory::feed(&mut screen, &slice[..len], limit, in_use);
            win.bytes += len;
        }
        if screen.take_bell() {
            bell.ring(timer::now());
        }
        // Answers to the host's questions; the demo asks none.
        loop {
            let room = input.room_for_answers().min(SLICE);
            let len = screen.take_reply(&mut slice[..room]);
            if len == 0 {
                break;
            }
            input.send_to_host(&slice[..len]);
        }
        if win.bytes > bytes {
            fed = fed.or(Some(parse_start));
        }
        if parse {
            win.parser
                .record((timer::now() - parse_start) as u32, PARSER_BUDGET_US);
        }

        // 4. Network: what the adapter has brought.
        note::set(Reason::Running(Phase::Network));
        let start = timer::now();
        input.network(start + u64::from(NETWORK_BUDGET_US), &mut serial);
        input.work_on_key(&mut setup);
        if let Some(test) = &mut key_test {
            // Where the session does it.
            test.work(timer::now);
        }
        win.network
            .record((timer::now() - start) as u32, NETWORK_BUDGET_US);
        if let Some(watch) = &mut ram_watch {
            watch.frame();
        }

        // 5. The SD card, if there is a job for it.
        input.serve_files(files.as_mut(), &mut setup, &mut serial);
        if let Some(files) = &mut files
            && files.busy()
        {
            note::set(Reason::Running(Phase::SdCard));
            let start = timer::now();
            files.poll(start + u64::from(FILES_BUDGET_US));
            win.files
                .record((timer::now() - start) as u32, FILES_BUDGET_US);
        }

        // What the user has done in the setup menu.
        if let Some(text) = setup.take_settings() {
            let settings = setup.words.settings(text.as_bytes());
            screen.set_theme(settings.theme);
            screen.set_cursor(settings.cursor);
            idle.set_minutes(settings.screen_off);
            let host = ssh::Config::new(&setup.words, &settings);
            input.use_settings(&settings, host, &mut serial);
            if (settings.font, settings.rotation) != (picture.font, picture.rotation) {
                let start = timer::now();
                picture = picture.change(two_pages, settings.font, settings.rotation);
                (cols, rows) = picture.renderer.size();
                screen.resize(cols, rows);
                screen.set_cell_px(picture.cell_px);
                setup.resize((cols, rows), picture.cell_px);
                input.resize((cols, rows));
                // The demo's page has the old size.
                page_pending = !session;
                (render_done, full_pending, drawing_us) = (true, true, 0);
                let took = (timer::now() - start) / 1000;
                let _ = write!(serial, "main loop: another picture after {took} ms\r\n");
            }
            if !session && input.start_session((cols, rows), settings.locale, demo) {
                // In place of the demo.
                session = true;
                part = Part::Session;
                page_pending = false;
                timers.cancel(TimerId::DemoPart);
                screen.feed(b"\x1bc");
            }
        }
        if let Some(key) = setup.take_key() {
            input.use_key(key);
        }
        if setup.take_forgotten() {
            input.forget_host_key();
        }
        // The menu opens by itself when its settings may help.
        let mut why = None;
        if self_test.is_none()
            && let Some((trouble, text)) = input.take_trouble()
        {
            // What is wrong in the file is on the screen, and can be the reason: let the
            // user read it first.
            let read_first = core::mem::take(&mut told) && trouble == Trouble::NoHost;
            if !read_first {
                why = Some(text);
            }
        }
        if input.is_offline() {
            let now = timer::now();
            let since = *offline.get_or_insert(now);
            if since != u64::MAX && now - since >= OFFLINE_US {
                // Once.
                offline = Some(u64::MAX);
                open_offline = !setup.is_open();
                why = Some(setup.strings().no_network.into());
            }
        } else {
            offline = None;
            if core::mem::take(&mut open_offline) {
                setup.close_untouched();
            }
        }
        setup.set_session(input.is_session_open());
        if let Some(text) = setup.take_typing() {
            input.paste(&text, screen.bracketed_paste());
        }
        if setup.take_closed() {
            open_offline = false;
            picture.renderer.invalidate();
        }
        // Now, because the menu may have been open for another reason.
        if let Some(why) = why
            && !setup.is_open()
        {
            setup.open((cols, rows), picture.cell_px, &why);
            picture.renderer.invalidate();
        }

        // 7. Timers, then sleep until the next frame or timer.
        note::set(Reason::Running(Phase::Timers));
        let now = timer::now();
        while let Some(id) = timers.pop_expired(now) {
            let again = match id {
                TimerId::Status => {
                    last = win.take();
                    let pages = if picture.renderer.spare_rows().is_some() {
                        2
                    } else {
                        1
                    };
                    if !session {
                        status_line(
                            &mut screen,
                            (cols, rows),
                            &last,
                            full_redraw_us,
                            part,
                            key_test.as_ref().and_then(KeyTest::turn),
                            pages,
                            &input,
                        );
                    }
                    now + STATUS_US
                }
                TimerId::Log => {
                    // Skipped in the unlikely case that the last one is
                    // still on its way.
                    if serial.is_empty() {
                        log(
                            &mut serial,
                            &last,
                            full_redraw_us,
                            dropped_lines,
                            timer_overflows,
                            bell.flashes,
                            input.keyboards(),
                            screen.dropped_replies(),
                        );
                        input.log_network(&mut serial);
                        if last.files.runs > 0 {
                            log_files(&mut serial, &last.files);
                        }
                    }
                    now + LOG_US
                }
                TimerId::DemoPart => {
                    part = match part {
                        Part::Page => Part::Lines,
                        Part::Lines => Part::Scroll,
                        Part::Scroll | Part::Typing | Part::Session => {
                            page_pending = true;
                            Part::Page
                        }
                    };
                    // Time the next screen state's drawing from scratch.
                    picture.renderer.invalidate();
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
        if serial.is_empty()
            && let Some(line) = input.event_line()
        {
            let _ = serial.write_str(line.as_str());
        }
        if serial.is_empty()
            && let Some(line) = setup.event_line()
        {
            let _ = serial.write_str(line.as_str());
        }
        if serial.is_empty()
            && let Some(line) = files.as_mut().and_then(Files::event_line)
        {
            let _ = serial.write_str(line.as_str());
        }
        // All is said, and the card has all that there is to save.
        if setup.wants_restart()
            && serial.is_empty()
            && files.as_ref().is_none_or(|f| f.is_free() && !f.busy())
        {
            note::set(Reason::Restart(note::phase()));
            watchdog::restart();
        }
        if serial.is_empty()
            && let Some(line) = key_test.as_mut().and_then(KeyTest::event_line)
        {
            let _ = serial.write_str(line.as_str());
        }
        if serial.is_empty()
            && let Some(line) = ram_watch.as_mut().and_then(Watch::event_line)
        {
            let _ = write!(serial, "ram-watch: {}\r\n", line.as_str());
        }
        serial.send();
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
        // Until then USB gets the time: a transfer that ends wakes the CPU.
        while timer::now() < wake {
            note::set(Reason::Running(Phase::Usb));
            input.poll_usb();
            note::set(Reason::Running(Phase::Network));
            input.network(wake, &mut serial);
            // The card has no interrupt, so with a job there is no sleep.
            if let Some(files) = &mut files
                && files.busy()
            {
                note::set(Reason::Running(Phase::SdCard));
                files.poll(wake.min(timer::now() + FILES_SLICE_US));
                continue;
            }
            note::set(Reason::Running(Phase::Timers));
            let until = input.next_deadline().map_or(wake, |t| t.min(wake));
            timer::sleep_unless(until, usb::finished);
        }
    }
}

/// Say what is wrong in `terminal.toml`. False: nothing.
fn tell_problems(screen: &mut Alacritty, problems: &Problems<'_>, strings: &Strings) -> bool {
    for problem in problems.iter() {
        let mut line = Line::new();
        let _ = problem.describe(strings, &mut line);
        screen.feed(line.as_str().as_bytes());
        screen.feed(b"\r\n");
    }
    if problems.more() > 0 {
        let mut line = Line::new();
        let _ = write!(line, "{} {}\r\n", strings.settings_more, problems.more());
        screen.feed(line.as_str().as_bytes());
    }
    problems.count > 0
}

/// What the keyboard sends in one frame. Without a host it is shown on the
/// screen: text as it is, Enter, Tab and Backspace as they work in a shell, other
/// control characters as `^X`.
struct Typed {
    buf: [u8; 256],
    len: usize,
    /// Where each key ends: the session looks at one key at a time.
    ends: [u16; 32],
    keys: usize,
}

impl Typed {
    const fn new() -> Self {
        Typed {
            buf: [0; 256],
            len: 0,
            ends: [0; 32],
            keys: 0,
        }
    }

    /// Bytes that do not fit are dropped, a whole key at a time.
    fn push(&mut self, bytes: &[u8]) {
        if let Some(room) = self.buf[self.len..].get_mut(..bytes.len())
            && let Some(end) = self.ends.get_mut(self.keys)
        {
            room.copy_from_slice(bytes);
            self.len += bytes.len();
            *end = self.len as u16;
            self.keys += 1;
        }
    }

    /// Key by key.
    fn give(&mut self, mut to: impl FnMut(&[u8])) {
        let mut start = 0;
        for &end in &self.ends[..self.keys] {
            to(&self.buf[start..usize::from(end)]);
            start = usize::from(end);
        }
        // It may have been a password.
        vts_crypto::wipe(&mut self.buf[..self.len]);
        (self.len, self.keys) = (0, 0);
    }

    fn show(&mut self, screen: &mut Alacritty) {
        for &b in &self.buf[..self.len] {
            match b {
                b'\r' => screen.feed(b"\r\n"),
                b'\t' => screen.feed(b"\t"),
                0x7f => screen.feed(b"\x08 \x08"),
                0x07 => screen.feed(b"^G\x07"),
                0..0x20 => screen.feed(&[b'^', b + 0x40]),
                _ => screen.feed(&[b]),
            }
        }
        (self.len, self.keys) = (0, 0);
    }
}

fn is_sideways(rotation: Rotation) -> bool {
    matches!(rotation, Rotation::R90 | Rotation::R270)
}

/// A framebuffer with room for two screens one below the other (as the
/// rotated terminal sees them), in exchange for `fb`. Without one, a
/// framebuffer of the display's size, or `None` if that fails too. The
/// flag says whether it is larger than the display.
fn two_page_framebuffer(
    fb: Option<Framebuffer>,
    size: (u32, u32),
    rotation: Rotation,
) -> (Option<Framebuffer>, bool) {
    let sideways = is_sideways(rotation);
    let (long, asked) = if sideways {
        (size.0, (MAX_FB_SIDE, size.1))
    } else {
        (size.1, (size.0, MAX_FB_SIDE))
    };
    if 2 * long > MAX_FB_SIDE {
        return (fb, false);
    }
    if let Some(f) = fb {
        console::hide();
        fb::release(f);
    }
    match fb::init_virtual(size, asked) {
        Ok((f, window)) => {
            let _ = write!(
                console::Log,
                "main loop: asked for a virtual {}x{}, got {}x{} at {:#x}, window {}x{}\r\n",
                asked.0,
                asked.1,
                f.width,
                f.height,
                f.base,
                window.0,
                window.1
            );
            let got = if sideways { f.width } else { f.height };
            if window == size && got >= 2 * long {
                f.clear(0);
                return (Some(f), true);
            }
            fb::release(f);
        }
        Err(e) => {
            let _ = write!(
                console::Log,
                "main loop: a virtual {}x{} was refused ({e:?})\r\n",
                asked.0,
                asked.1
            );
        }
    }
    (fb::init(size.0, size.1).ok(), false)
}

fn in_use() -> usize {
    heap::stats().map_or(0, |s| s.in_use)
}

fn ms(us: u32) -> (u32, u32) {
    (us / 1000, us % 1000 / 100)
}

/// Write the timings onto the last row, in inverse video, without moving
/// the cursor (DECSC / DECRC around it).
#[expect(clippy::too_many_arguments, reason = "called once")]
fn status_line(
    screen: &mut Alacritty,
    (cols, rows): (u16, u16),
    w: &Window,
    full_us: u32,
    part: Part,
    key_test: Option<keytest::Turn>,
    pages: u32,
    input: &Input,
) {
    let r = &w.state;
    let mut l = Line::new();
    let (avg, max, full) = (ms(r.average_us()), ms(r.max_us), ms(full_us));
    if part == Part::Typing {
        let (avg, max) = (w.input.average_us(), w.input.max_us);
        let _ = write!(
            l,
            " typing | keyboards {}, layout {} (GUI+Space) | {} keys, {} lost | usb avg {avg} max {max} us | over I{} R{} P{} F{} | {} s",
            input.keyboards(),
            input.layout().code(),
            input.presses,
            input.dropped_keys(),
            w.input.overruns,
            w.render.overruns,
            w.parser.overruns,
            w.frame.overruns,
            timer::now() / 1_000_000,
        );
    } else {
        let _ = write!(
            l,
            " {} {pages}p | state avg {}.{} max {}.{} ms, full {}.{} ms, {}/s | parse {} KB/s, waited {}/s | over R{} P{} F{} | heap {} KB | {} s",
            key_test.map_or(part.name(), keytest::name),
            avg.0,
            avg.1,
            max.0,
            max.1,
            full.0,
            full.1,
            w.complete,
            w.bytes >> 10,
            w.waits,
            w.render.overruns,
            w.parser.overruns,
            w.frame.overruns,
            in_use() >> 10,
            timer::now() / 1_000_000,
        );
    }
    let mut out = Line::new();
    let _ = write!(out, "\x1b7\x1b[{rows};1H\x1b[0;7m");
    screen.feed(out.as_str().as_bytes());
    // Cut or pad to the width, so the line never wraps or scrolls.
    let text = l.as_str();
    let shown = text
        .char_indices()
        .nth(usize::from(cols))
        .map_or(text, |(i, _)| text.split_at(i).0);
    screen.feed(shown.as_bytes());
    for _ in shown.chars().count()..usize::from(cols) {
        screen.feed(b" ");
    }
    screen.feed(b"\x1b8");
}

#[expect(clippy::too_many_arguments, reason = "called once")]
fn log(
    out: &mut SerialLine,
    w: &Window,
    full_us: u32,
    dropped_lines: usize,
    timer_overflows: u32,
    flashes: u32,
    keyboards: usize,
    dropped_answers: u64,
) {
    let (r, p, f) = (&w.render, &w.parser, &w.frame);
    let log_drops = out.dropped;
    let _ = write!(
        out,
        "main loop: render avg {} max {} us ({} runs, {} overruns), full redraw {} us, {} states/s, each avg {} max {} us; parser avg {} max {} us, {} KB/s ({} overruns, waited in {} frames), updates held in {} frames, {} cut; frame work avg {} max {} us ({} overruns); usb and keys avg {} max {} us ({} overruns), {keyboards} keyboard(s), {} usb interrupts; network avg {} max {} us ({} overruns); text on the display after avg {} max {} us; heap {} KB, {} lines trimmed, {flashes} flashes, {} timer overflows, {log_drops} log drops, {dropped_answers} answers dropped\r\n",
        r.average_us(),
        r.max_us,
        r.runs,
        r.overruns,
        full_us,
        w.complete,
        w.state.average_us(),
        w.state.max_us,
        p.average_us(),
        p.max_us,
        w.bytes >> 10,
        p.overruns,
        w.waits,
        w.held,
        w.cut,
        f.average_us(),
        f.max_us,
        f.overruns,
        w.input.average_us(),
        w.input.max_us,
        w.input.overruns,
        usb::INTERRUPTS.load(Ordering::Relaxed),
        w.network.average_us(),
        w.network.max_us,
        w.network.overruns,
        w.delay.average_us(),
        w.delay.max_us,
        in_use() >> 10,
        dropped_lines,
        timer_overflows,
    );
}

fn log_files(out: &mut SerialLine, files: &PhaseStats) {
    let _ = write!(
        out,
        "main loop: sd card avg {} max {} us per frame ({} frames, {} overruns)\r\n",
        files.average_us(),
        files.max_us,
        files.runs,
        files.overruns,
    );
}

/// The same rotation as the console's type, for fault reports.
pub(crate) fn surface_rotation(r: Rotation) -> surface::Rotation {
    match r {
        Rotation::R0 => surface::Rotation::R0,
        Rotation::R90 => surface::Rotation::R90,
        Rotation::R180 => surface::Rotation::R180,
        Rotation::R270 => surface::Rotation::R270,
    }
}
