//! The main loop (brief, Event loop and robustness): a frame every 16 ms
//! (`vts_board::pace`), or earlier when a timer is due,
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

use alloc::boxed::Box;
use alloc::string::String;
use core::fmt::Write;
use core::sync::atomic::Ordering;

use vts_board::pace::next_frame;
use vts_board::phases::PhaseStats;
use vts_board::resetnote::{Phase, Reason};
use vts_board::timerq::TimerQueue;
use vts_core::bell::Bell;
use vts_core::hold::{Hold, Next};
use vts_core::idle::Idle;
use vts_core::keyboard::KeyModes;
use vts_core::layer::Layer;
use vts_core::mousereport::MouseModes;
use vts_core::mouseselect::{Action, Pending};
use vts_core::render::{self, Fonts, GLYPH_SLOTS, Glyph, Renderer, Rotation};
use vts_core::screen::Screen;
use vts_core::selftest::SelfTest;
use vts_core::settings::{FontSize, Problems, Settings};
use vts_core::strings::Strings;
use vts_core::{Attrs, Cell, Display, Rgb, memory, sample};
use vts_session::Trouble;
use vts_term::Alacritty;
use vts_term::view::{Key, View};

use crate::display::{self, FbCopy, FbDisplay};
use crate::fb::{self, Framebuffer};
use crate::files::Files;
use crate::input::{Front, Input};
use crate::once::TakeOnce;
use crate::setup::Setup;
use crate::tests::{self, KeyTest, Watch};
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
pub(crate) const SLICE: usize = 1024;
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
static SHADOW: TakeOnce<[Cell; MAX_CELLS]> = TakeOnce::new([ZERO_CELL; MAX_CELLS]);
static GLYPHS: TakeOnce<[Glyph; GLYPH_SLOTS]> = TakeOnce::new([Glyph::EMPTY; GLYPH_SLOTS]);

type Buffers = (&'static mut [Cell], &'static mut [Glyph]);

/// The renderer's shadow and glyph buffers; `None` after the first call.
fn take_buffers() -> Option<Buffers> {
    Some((SHADOW.take()?, GLYPHS.take()?))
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
    /// From the start of one frame to that of the next.
    gap: PhaseStats,
    bytes: usize,
    /// Screen states drawn to the end.
    complete: u32,
    /// Frames in which host output waited for the renderer.
    waits: u32,
    /// Frames since boot in which a picture waited for the end of a synchronized update.
    held: u32,
    /// Pictures since boot of updates that were not finished, because they took long.
    unfinished: u32,
    /// Updates since boot whose end did not come.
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
            gap: self.gap.take_window(),
            bytes: core::mem::take(&mut self.bytes),
            complete: core::mem::take(&mut self.complete),
            waits: core::mem::take(&mut self.waits),
            held: self.held,
            unfinished: self.unfinished,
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
    /// back to restarts.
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
                no_picture()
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
            no_picture()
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
        let buffer = display.fb.size();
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

/// What the main loop starts with.
pub(crate) struct Start<'a> {
    /// The boot log's framebuffer, or none to ask for a new one.
    pub(crate) fb: Option<Framebuffer>,
    pub(crate) copy: FbCopy,
    pub(crate) two_pages: bool,
    pub(crate) input: Box<Input>,
    pub(crate) files: Option<Files>,
    pub(crate) settings: &'a Settings<'a>,
    pub(crate) problems: &'a Problems<'a>,
    pub(crate) setup: Box<Setup>,
    pub(crate) key_test: Option<KeyTest>,
    pub(crate) ram_watch: Option<Watch>,
    /// Without a host the demo runs in its place.
    pub(crate) demo: bool,
    pub(crate) self_test: SelfTest,
}

/// Run the loop. Never returns.
pub(crate) fn run(start: Start<'_>) -> ! {
    #[expect(clippy::expect_used, reason = "main calls this once")]
    let buffers = take_buffers().expect("main loop runs once");
    let mut start = start;
    let mut picture = Picture::new(
        start.fb.take(),
        start.copy,
        start.two_pages,
        start.settings.font,
        start.settings.rotation,
        buffers,
    );
    let mut main = MainLoop::new(start, &picture);
    loop {
        let start = main.begin();
        main.keyboard(start, &mut picture);
        main.switch_screen(start);
        main.render(start, &mut picture);
        main.parser();
        main.network();
        main.card();
        if let Some(text) = main.setup.take_settings() {
            picture = main.use_settings(&text, picture);
        }
        main.menu(&mut picture);
        // USB, the sixth phase, has its turn while the loop sleeps.
        main.timers(&mut picture);
        main.log_events();
        main.sleep(start);
    }
}

/// How far the current state of the screen is drawn, and how long that took.
struct Drawing {
    /// The last state is drawn to its end. Until then the parser waits.
    done: bool,
    /// Not before then the next one.
    next: u64,
    /// Time spent on the current state so far, and on the last full redraw.
    us: u32,
    full_us: u32,
    /// The current state is a full redraw.
    full: bool,
    /// When the oldest text came that is not on the display yet.
    fed: Option<u64>,
}

/// The host's place when there is none: what it shows, and its scrolling text.
struct Demo {
    part: Part,
    /// The part begins with a page of its own, which is not there yet.
    page_pending: bool,
    line_no: u32,
    next_line: u64,
}

/// Everything that the loop knows from one frame to the next, except for the picture, which is
/// replaced as a whole with another font or rotation.
struct MainLoop<'a> {
    screen: Alacritty,
    cols: u16,
    rows: u16,
    /// Scrollback is trimmed when the heap holds more.
    heap_limit: usize,
    input: Box<Input>,
    /// Bytes from the keyboard on their way to the host.
    typed: Typed,
    /// What Shift+Insert pastes. The host can put a text there, 64 KB at most.
    clipboard: String,
    /// Looking back, and copy mode.
    view: View,
    /// What the mouse has done since the picture was begun.
    pending: Pending,
    files: Option<Files>,
    setup: Box<Setup>,
    two_pages: bool,
    problems: &'a Problems<'a>,
    strings: &'static Strings,

    /// There is a real host, or will be.
    session: bool,
    may_demo: bool,
    demo: Demo,
    self_test: Option<SelfTest>,
    /// What is wrong in the settings is on the screen.
    told: bool,
    /// When the session began to wait for the network, and whether the menu is open for that.
    offline: Option<u64>,
    open_offline: bool,

    drawing: Drawing,
    hold: Hold,
    bell: Bell,
    idle: Idle,

    key_test: Option<KeyTest>,
    ram_watch: Option<Watch>,

    timers: TimerQueue<TimerId, 4>,
    timer_overflows: u32,
    /// When the current frame began.
    began: u64,
    serial: SerialLine,
    win: Window,
    last: Window,
    dropped_lines: usize,
    slice: [u8; SLICE],
}

impl<'a> MainLoop<'a> {
    /// On the heap, where it stays: a frame of the stack that lasts for ever would keep every copy
    /// that is made on the way.
    #[inline(never)]
    fn new(from: Start<'a>, picture: &Picture) -> Box<Self> {
        let settings = from.settings;
        let mut input = from.input;
        let (cols, rows) = picture.renderer.size();
        let mut screen = Alacritty::new(cols, rows, picture.cell_px);
        input.resize_pointer((cols, rows), picture.cell_px);
        screen.set_theme(settings.theme);
        screen.set_cursor(settings.cursor, settings.cursor_from_host);
        watchdog::set_timeout(watchdog::TIMEOUT_MS);

        led::init();
        let mut timers = TimerQueue::new();
        let start = timer::now();
        let _ = timers.schedule(TimerId::Status, start + STATUS_US);
        let _ = timers.schedule(TimerId::Log, start + LOG_US);
        let session = input.start_session((cols, rows), settings.locale, from.demo);
        let strings = settings.locale.strings();
        // With a host its list comes first on the screen, then what is wrong in the settings,
        // then the session's texts, which wait so long.
        let self_test = session.then_some(from.self_test);
        let told = !session && tell_problems(&mut screen, from.problems, strings);
        // The demo comes later if there is something to read first.
        let (part, page_pending) = match (session, told) {
            (true, _) => (Part::Session, false),
            (false, true) => (Part::Typing, false),
            (false, false) => (Part::Page, true),
        };
        let key_test = from.key_test;
        if !session && key_test.is_none() {
            let wait = if told { TYPING_US } else { DEMO_PART_US };
            let _ = timers.schedule(TimerId::DemoPart, start + wait);
        }
        let _ = timers.schedule(TimerId::Heartbeat, start + HEARTBEAT_US);
        Box::new(MainLoop {
            screen,
            cols,
            rows,
            heap_limit: heap::stats().map_or(usize::MAX, |s| memory::heap_limit(s.size)),
            input,
            typed: Typed::new(),
            clipboard: String::new(),
            view: View::default(),
            pending: Pending::default(),
            files: from.files,
            setup: from.setup,
            two_pages: from.two_pages,
            problems: from.problems,
            strings,
            session,
            may_demo: from.demo,
            demo: Demo {
                part,
                page_pending,
                line_no: 0,
                next_line: start,
            },
            self_test,
            told,
            offline: None,
            open_offline: false,
            drawing: Drawing {
                done: true,
                next: start,
                us: 0,
                full_us: 0,
                full: true,
                fed: None,
            },
            hold: Hold::default(),
            bell: Bell::default(),
            idle: Idle::new(settings.screen_off, start),
            key_test,
            ram_watch: from.ram_watch,
            timers,
            timer_overflows: 0,
            began: start,
            serial: SerialLine::new(),
            win: Window::default(),
            last: Window::default(),
            dropped_lines: 0,
            slice: [0; SLICE],
        })
    }

    /// A frame begins.
    fn begin(&mut self) -> u64 {
        let start = timer::now();
        watchdog::kick();
        self.win
            .gap
            .record((start - self.began) as u32, FRAME_US as u32);
        self.began = start;
        if let Some(turn) = self.key_test.as_mut().and_then(|t| t.frame(start)) {
            self.demo.part = if turn.fast { Part::Scroll } else { Part::Lines };
        }
        start
    }

    /// Phase 1: the keyboard, with the USB transfers behind it.
    fn keyboard(&mut self, start: u64, picture: &mut Picture) {
        note::set(Reason::Running(Phase::Usb));
        self.input.new_frame();
        self.input.poll_usb();
        let in_menu = self.setup.is_open();
        // Only the host's programs know the modes that they set: a password, too, ends with a
        // plain CR.
        let modes = if in_menu || self.view.is_copying() || !self.input.is_session_open() {
            KeyModes::default()
        } else {
            self.screen.key_modes()
        };
        // Repeats wait for nothing. Those for the host are skipped while it takes no data, those
        // that move the view until the picture is complete.
        let repeats = if in_menu {
            true
        } else if self.view.is_open() {
            self.drawing.done
        } else {
            self.input.takes_repeats()
        };
        let pressed = self.input.keys(
            modes,
            in_menu,
            repeats,
            &mut self.idle,
            &mut self.serial,
            &mut |b| {
                self.typed.push(b.as_bytes());
            },
        );
        let mouse_modes = if self.input.is_session_open() {
            self.screen.mouse_modes()
        } else {
            MouseModes::default()
        };
        let front = if in_menu {
            Front::Menu
        } else if self.view.is_open() {
            Front::View
        } else {
            Front::Host
        };
        let mut paste = pressed.paste;
        self.input.mouse(
            mouse_modes,
            front,
            &mut self.idle,
            &mut self.serial,
            &mut |action| match action {
                Action::Start(unit, place) => {
                    self.pending.take();
                    self.screen.select(unit, place);
                }
                Action::To(place) => {
                    if let Some(place) = self.pending.to(place, !self.drawing.done) {
                        self.screen.select_to(place);
                    }
                }
                Action::Copy => {
                    if let Some(place) = self.pending.take() {
                        self.screen.select_to(place);
                    }
                    if let Some(text) = self.screen.selected_text() {
                        self.clipboard = text;
                    }
                }
                Action::Paste => paste = true,
                Action::Scroll(notches) if self.session => {
                    let notches = self.pending.scroll(notches, !self.drawing.done);
                    if notches != 0 {
                        self.view.wheel(notches, &mut self.screen);
                    }
                }
                Action::Scroll(_) => {}
            },
        );
        if in_menu {
            self.typed.give(|key| self.setup.typed(key));
            if pressed.setup {
                // It closes the menu as well.
                self.setup.typed(b"\x1b");
            }
        } else if self.session {
            if !self.input.is_session_open() {
                self.view.drop_question();
            }
            self.typed.give(|key| {
                let modal = |view: &View| view.is_open() || view.is_asking();
                let before = modal(&self.view);
                let result = self.view.typed(key, &mut self.screen);
                // A key that has ended the view or the question was for them alone. Held
                // longer, it must not repeat at the host.
                if before && !modal(&self.view) && !matches!(result, Key::Host) {
                    self.input.stop_repeat();
                }
                match result {
                    Key::Host => {
                        self.pending.forget_scroll();
                        self.input.send_to_host(key);
                    }
                    Key::Taken => {}
                    Key::Copied(text) => self.clipboard = text,
                    Key::Paste(text) => {
                        self.input
                            .paste_copied(&text, self.screen.bracketed_paste());
                    }
                }
            });
            if pressed.copy {
                self.view.copy(&mut self.screen);
            }
            if paste {
                self.pending.forget_scroll();
            }
            // In copy mode nothing goes to the host.
            if paste
                && !self.view.is_copying()
                && self.input.is_session_open()
                && self.view.may_paste(&self.clipboard, &mut self.screen)
            {
                self.input
                    .paste_copied(&self.clipboard, self.screen.bracketed_paste());
            }
        } else if pressed.any && !pressed.setup && self.key_test.is_none() {
            if self.demo.part != Part::Typing {
                self.demo.part = Part::Typing;
                self.demo.page_pending = true;
            }
            let _ = self.timers.schedule(TimerId::DemoPart, start + TYPING_US);
        }
        if pressed.setup && !self.setup.is_open() && self.key_test.is_none() {
            self.open_menu("", picture);
        }
        self.win
            .input
            .record((timer::now() - start) as u32, INPUT_BUDGET_US);
    }

    /// Switch the screen off when nothing has happened for long, and on again. Before that the
    /// last state is finished.
    fn switch_screen(&mut self, start: u64) {
        if matches!(self.demo.part, Part::Page | Part::Lines | Part::Scroll) {
            // The demo is a host.
            self.idle.active(start);
        }
        let off = self.idle.is_off(start);
        if off == fb::is_off() || (off && !self.drawing.done) {
            return;
        }
        let start = timer::now();
        let answer = if fb::set_off(off) { "" } else { ", no answer" };
        let state = if off { "off" } else { "on" };
        let took = timer::now() - start;
        let mut line = Line::new();
        let _ = write!(line, "screen: {state} after {took} us{answer}\r\n");
        let _ = self.serial.write_str(line.as_str());
    }

    /// Whether to draw in this frame: at most once per panel frame, then until done. Not while
    /// the screen is off.
    fn draws(&mut self, start: u64) -> bool {
        if fb::is_off() {
            return false;
        }
        if !self.drawing.done {
            return true;
        }
        if start < self.drawing.next {
            return false;
        }
        // The menu has a screen of its own, which the host does not update.
        let updating = self.screen.is_updating() && !self.setup.is_open();
        match self.hold.next(updating, start) {
            Next::Wait => {
                self.win.held += 1;
                return false;
            }
            Next::Draw => self.win.unfinished += u32::from(updating),
            Next::End => {
                self.screen.end_update();
                self.win.cut += 1;
            }
        }
        true
    }

    /// Phase 2: render.
    fn render(&mut self, start: u64, picture: &mut Picture) {
        if !self.draws(start) {
            return;
        }
        note::set(Reason::Running(Phase::Render));
        // While a state is unfinished the parser waits, so its time goes to the renderer.
        let budget = if self.drawing.done {
            if let Some(place) = self.pending.take() {
                self.screen.select_to(place);
            }
            let notches = self.pending.scroll(0, false);
            if notches != 0 {
                self.view.wheel(notches, &mut self.screen);
            }
            self.drawing.next = start + RENDER_PERIOD_US;
            picture.renderer.set_flash(self.bell.is_on(start));
            RENDER_BUDGET_US
        } else {
            RENDER_BUDGET_US + PARSER_BUDGET_US
        };
        let deadline = start + u64::from(budget);
        self.view
            .update(&self.screen, self.strings.copy_keys, self.strings.ask_paste);
        let (pointer, bar) = self.input.overlays();
        let mut viewed = self.view.over(&mut self.screen);
        let mut pointed = pointer.over(match self.setup.screen() {
            Some(menu) => menu,
            None => &mut viewed,
        });
        let mut shown = bar.over(&mut pointed);
        let out =
            picture
                .renderer
                .render_until(&mut shown, &mut picture.display, start, &mut || {
                    timer::now() < deadline
                });
        if out.drew {
            picture.display.present();
        }
        let drawing = &mut self.drawing;
        if out.done && !out.drew {
            // Nothing to draw, or the other page is still on the display: look again in
            // the next loop frame, so that new text does not wait for a whole period.
            drawing.next = start;
        }
        let took = (timer::now() - start) as u32;
        if out.drew || !out.done {
            self.win.render.record(took, budget);
            drawing.us += took;
        }
        drawing.done = out.done;
        if !out.done {
            return;
        }
        if !out.waiting {
            self.bell.drawn(timer::now());
        }
        if out.drew {
            if let Some(test) = &mut self.key_test {
                test.picture(timer::now());
            }
            self.win.complete += 1;
            if let Some(fed) = drawing.fed {
                self.win.delay.record((timer::now() - fed) as u32, 0);
            }
            self.win.state.record(drawing.us, 0);
            if drawing.full {
                drawing.full_us = drawing.us;
                drawing.full = false;
            }
        }
        drawing.us = 0;
        if !out.waiting {
            drawing.fed = None;
        }
    }

    /// Phase 3: the parser. Host output into the engine, within its budget, but only once the last
    /// screen state is fully drawn (coherent frames, see the top of this file). The host's
    /// bytes wait in its buffer meanwhile; TCP flow control slows it.
    fn parser(&mut self) {
        note::set(Reason::Running(Phase::Parser));
        let start = timer::now();
        let bytes = self.win.bytes;
        if self.drawing.done {
            let end = start + u64::from(PARSER_BUDGET_US);
            if core::mem::take(&mut self.demo.page_pending) {
                self.demo_page();
            }
            self.setup.draw();
            if !self.session {
                self.typed.show(&mut self.screen);
            }
            self.tell_self_test(start);
            if self.session && self.self_test.is_none() {
                self.host_text(start, end);
            }
            self.demo_lines(start, end);
            while timer::now() < end && self.screen.free_dropped() {}
        } else {
            self.win.waits += 1;
        }
        // A key that is held was for the view. It must not go on to repeat at the host.
        if self.view.follow(&mut self.screen) {
            self.input.stop_repeat();
        }
        if let Some(text) = self.screen.take_copied() {
            self.clipboard = text;
        }
        if self.screen.take_bell() {
            self.bell.ring(timer::now());
        }
        self.answer();
        if self.win.bytes > bytes {
            self.drawing.fed = self.drawing.fed.or(Some(start));
        }
        if self.drawing.done {
            self.win
                .parser
                .record((timer::now() - start) as u32, PARSER_BUDGET_US);
        }
    }

    /// The page with which a part of the demo begins.
    fn demo_page(&mut self) {
        // A scroll region of all rows but the last, which holds the
        // status line.
        let mut l = Line::new();
        let _ = write!(l, "\x1b[1;{}r", self.rows.max(2) - 1);
        self.screen.feed(l.as_str().as_bytes());
        if self.demo.part == Part::Typing {
            self.screen.feed(b"\x1b[0m\x1b[2J\x1b[H");
        } else {
            sample::demo_page(self.cols, &mut |b| {
                self.screen.feed(b);
                self.win.bytes += b.len();
            });
        }
    }

    /// The lines of the self-test that have become known, and at its end what is wrong in the
    /// settings.
    fn tell_self_test(&mut self, now: u64) {
        let Some(test) = &mut self.self_test else {
            return;
        };
        self.input.self_test(test);
        let mut text = String::new();
        let over = test.tell(now, &self.strings.self_test, &mut text);
        self.screen.feed(text.as_bytes());
        // Writing into a `String` does not fail.
        if !over.unwrap_or(true) {
            return;
        }
        let _ = write!(self.serial, "self-test:");
        let _ = match test.problems().next() {
            None => write!(self.serial, " OK"),
            Some(_) => test
                .problems()
                .try_for_each(|p| write!(self.serial, " {p:?}")),
        };
        let _ = write!(self.serial, "\r\n");
        self.self_test = None;
        self.told = tell_problems(&mut self.screen, self.problems, self.strings);
    }

    /// What the session has to show, until `end`.
    fn host_text(&mut self, start: u64, end: u64) {
        while timer::now() < end {
            let mut ended = false;
            let len = self.input.feed_from_host(SLICE, |text| {
                let used;
                (used, ended) = self.screen.feed_to_update_end(text);
                self.dropped_lines += memory::enforce(&mut self.screen, in_use(), self.heap_limit);
                used
            });
            self.win.bytes += len;
            if len == 0 {
                break;
            }
            self.idle.active(start);
            if ended && timer::now() >= self.drawing.next {
                // A whole update, and a picture is due: draw it before the next one begins.
                break;
            }
        }
    }

    /// The demo's text: as fast as it can, until `end`, or a line now and then.
    fn demo_lines(&mut self, start: u64, end: u64) {
        while self.demo.part == Part::Scroll && timer::now() < end {
            let mut len = 0;
            while len + usize::from(self.cols) + 16 <= SLICE {
                len += self.demo_line(len);
            }
            self.feed_demo(len);
        }
        if self.demo.part == Part::Lines && start >= self.demo.next_line {
            self.demo.next_line = start + LINE_US;
            let len = self.demo_line(0);
            self.feed_demo(len);
        }
    }

    /// Write the demo's next line into the slice, at `at`. Returns its length.
    fn demo_line(&mut self, at: usize) -> usize {
        let len = sample::text_line(self.demo.line_no, self.cols, &mut self.slice[at..]);
        self.demo.line_no = self.demo.line_no.wrapping_add(1);
        len
    }

    fn feed_demo(&mut self, len: usize) {
        self.dropped_lines += memory::feed(
            &mut self.screen,
            &self.slice[..len],
            self.heap_limit,
            in_use,
        );
        self.win.bytes += len;
    }

    /// Answers to the host's questions; the demo asks none.
    fn answer(&mut self) {
        loop {
            let room = self.input.room_for_answers().min(SLICE);
            let len = self.screen.take_reply(&mut self.slice[..room]);
            if len == 0 {
                break;
            }
            self.input.send_to_host(&self.slice[..len]);
        }
    }

    /// Phase 4: the network, what the adapter has brought.
    fn network(&mut self) {
        note::set(Reason::Running(Phase::Network));
        let start = timer::now();
        self.input
            .network(start + u64::from(NETWORK_BUDGET_US), &mut self.serial);
        self.input.work_on_key(&mut self.setup);
        if let Some(test) = &mut self.key_test {
            // Where the session does it.
            test.work(timer::now);
        }
        self.win
            .network
            .record((timer::now() - start) as u32, NETWORK_BUDGET_US);
        if let Some(watch) = &mut self.ram_watch {
            watch.frame();
        }
    }

    /// Phase 5: the SD card, if there is a job for it.
    fn card(&mut self) {
        self.input
            .serve_files(self.files.as_mut(), &mut self.setup, &mut self.serial);
        if let Some(files) = &mut self.files
            && files.busy()
        {
            note::set(Reason::Running(Phase::SdCard));
            let start = timer::now();
            files.poll(start + u64::from(FILES_BUDGET_US));
            self.win
                .files
                .record((timer::now() - start) as u32, FILES_BUDGET_US);
        }
    }

    /// What else the user has done in the setup menu, and whether it opens or closes by itself.
    fn menu(&mut self, picture: &mut Picture) {
        if let Some(key) = self.setup.take_key() {
            self.input.use_key(key);
        }
        if self.setup.take_forgotten() {
            self.input.forget_host_key();
        }
        let why = self.reason_to_open();
        self.setup.set_session(self.input.is_session_open());
        if let Some(text) = self.setup.take_typing() {
            self.input.paste(&text, self.screen.bracketed_paste());
        }
        if self.setup.take_closed() {
            self.open_offline = false;
            picture.renderer.invalidate();
        }
        // Now, because the menu may have been open for another reason.
        if let Some(why) = why
            && !self.setup.is_open()
        {
            self.open_menu(&why, picture);
        }
    }

    fn open_menu(&mut self, why: &str, picture: &mut Picture) {
        self.view.close(&mut self.screen);
        // A wheel turn or a selection end that still waits is not for under the menu.
        self.pending = Pending::default();
        // That of a session that is over says nothing any more.
        let title = if self.input.is_session_open() {
            self.screen.title()
        } else {
            ""
        };
        self.setup
            .open((self.cols, self.rows), picture.cell_px, why, title);
        picture.renderer.invalidate();
    }

    /// Work with the settings that were saved in the menu. Another font or rotation needs
    /// another picture.
    fn use_settings(&mut self, text: &str, mut picture: Picture) -> Picture {
        let settings = self.setup.words.settings(text.as_bytes());
        self.screen.set_theme(settings.theme);
        self.screen
            .set_cursor(settings.cursor, settings.cursor_from_host);
        self.idle.set_minutes(settings.screen_off);
        let host = ssh::Config::new(&self.setup.words, &settings);
        self.input.use_settings(&settings, host, &mut self.serial);
        if (settings.font, settings.rotation) != (picture.font, picture.rotation) {
            let start = timer::now();
            picture = picture.change(self.two_pages, settings.font, settings.rotation);
            let size = picture.renderer.size();
            (self.cols, self.rows) = size;
            self.screen.resize(size.0, size.1);
            self.screen.set_cell_px(picture.cell_px);
            self.setup.resize(size, picture.cell_px);
            self.input.resize(size);
            self.input.resize_pointer(size, picture.cell_px);
            // The demo's page has the old size.
            self.demo.page_pending = !self.session;
            self.drawing.done = true;
            self.drawing.full = true;
            self.drawing.us = 0;
            let took = (timer::now() - start) / 1000;
            let _ = write!(
                self.serial,
                "main loop: another picture after {took} ms\r\n"
            );
        }
        let size = (self.cols, self.rows);
        if !self.session
            && self
                .input
                .start_session(size, settings.locale, self.may_demo)
        {
            // In place of the demo.
            self.session = true;
            self.demo.part = Part::Session;
            self.demo.page_pending = false;
            self.timers.cancel(TimerId::DemoPart);
            self.screen.feed(b"\x1bc");
        }
        picture
    }

    /// The menu opens by itself when its settings may help: what to say there.
    fn reason_to_open(&mut self) -> Option<String> {
        let mut why = None;
        if self.self_test.is_none()
            && let Some((trouble, text)) = self.input.take_trouble()
        {
            // What is wrong in the file is on the screen, and can be the reason: let the
            // user read it first.
            let read_first = core::mem::take(&mut self.told) && trouble == Trouble::NoHost;
            if !read_first {
                why = Some(text);
            }
        }
        if self.input.is_offline() {
            let now = timer::now();
            let since = *self.offline.get_or_insert(now);
            if since != u64::MAX && now - since >= OFFLINE_US {
                // Once.
                self.offline = Some(u64::MAX);
                self.open_offline = !self.setup.is_open();
                why = Some(self.setup.strings().no_network.into());
            }
        } else {
            self.offline = None;
            if core::mem::take(&mut self.open_offline) {
                self.setup.close_untouched();
            }
        }
        why
    }

    /// Phase 7: the timers.
    fn timers(&mut self, picture: &mut Picture) {
        note::set(Reason::Running(Phase::Timers));
        let now = timer::now();
        while let Some(id) = self.timers.pop_expired(now) {
            let again = match id {
                TimerId::Status => {
                    self.last = self.win.take();
                    if !self.session {
                        self.status_line(picture);
                    }
                    STATUS_US
                }
                TimerId::Log => {
                    // Skipped in the unlikely case that the last one is
                    // still on its way.
                    if self.serial.is_empty() {
                        self.log();
                    }
                    LOG_US
                }
                TimerId::DemoPart => {
                    self.next_part(picture);
                    DEMO_PART_US
                }
                TimerId::Heartbeat => {
                    led::toggle();
                    HEARTBEAT_US
                }
            };
            if self.timers.schedule(id, now + again).is_err() {
                self.timer_overflows += 1;
            }
        }
    }

    /// The demo goes on with its next part.
    fn next_part(&mut self, picture: &mut Picture) {
        self.demo.part = match self.demo.part {
            Part::Page => Part::Lines,
            Part::Lines => Part::Scroll,
            Part::Scroll | Part::Typing | Part::Session => {
                self.demo.page_pending = true;
                Part::Page
            }
        };
        // Time the next screen state's drawing from scratch.
        picture.renderer.invalidate();
        self.drawing.full = true;
        self.drawing.us = 0;
    }

    /// One line for the serial log at a time, when the last one is out; and the restart that
    /// the user wants, after all is said.
    fn log_events(&mut self) {
        self.log_event(|l| l.input.event_line());
        self.log_event(|l| l.setup.event_line());
        self.log_event(|l| l.files.as_mut().and_then(Files::event_line));
        // The card has all that there is to save.
        if self.setup.wants_restart()
            && self.serial.is_empty()
            && self.files.as_ref().is_none_or(|f| f.is_free() && !f.busy())
        {
            note::set(Reason::Restart(note::phase()));
            watchdog::restart();
        }
        self.log_event(|l| l.key_test.as_mut().and_then(KeyTest::event_line));
        if self.serial.is_empty()
            && let Some(line) = self.ram_watch.as_mut().and_then(Watch::event_line)
        {
            let _ = write!(self.serial, "ram-watch: {}\r\n", line.as_str());
        }
        self.serial.send();
    }

    fn log_event(&mut self, line: impl FnOnce(&mut Self) -> Option<Line>) {
        if self.serial.is_empty()
            && let Some(line) = line(self)
        {
            let _ = self.serial.write_str(line.as_str());
        }
    }

    /// The end of the frame that began at `start`. Until the next one or a timer USB gets the
    /// time: a transfer that ends wakes the CPU.
    fn sleep(&mut self, start: u64) {
        self.win
            .frame
            .record((timer::now() - start) as u32, FRAME_US as u32);
        // Late: start the next frame now rather than catch up.
        let next = next_frame(start, timer::now(), FRAME_US);
        let wake = self.timers.next_deadline().map_or(next, |t| t.min(next));
        while timer::now() < wake {
            note::set(Reason::Running(Phase::Usb));
            self.input.poll_usb();
            note::set(Reason::Running(Phase::Network));
            self.input.network(wake, &mut self.serial);
            // The card has no interrupt, so with a job there is no sleep.
            if let Some(files) = &mut self.files
                && files.busy()
            {
                note::set(Reason::Running(Phase::SdCard));
                files.poll(wake.min(timer::now() + FILES_SLICE_US));
                continue;
            }
            note::set(Reason::Running(Phase::Timers));
            let until = self.input.next_deadline().map_or(wake, |t| t.min(wake));
            timer::sleep_unless(until, usb::finished);
        }
    }

    /// Write the timings onto the last row, in inverse video, without moving
    /// the cursor (DECSC / DECRC around it).
    fn status_line(&mut self, picture: &Picture) {
        let w = &self.last;
        let turn = self.key_test.as_ref().and_then(KeyTest::turn);
        let pages = if picture.renderer.spare_rows().is_some() {
            2
        } else {
            1
        };
        let r = &w.state;
        let mut l = Line::new();
        let (avg, max, full) = (ms(r.average_us()), ms(r.max_us), ms(self.drawing.full_us));
        if self.demo.part == Part::Typing {
            let (avg, max) = (w.input.average_us(), w.input.max_us);
            let _ = write!(
                l,
                " typing | keyboards {}, layout {} (GUI+Space) | {} keys, {} lost | usb avg {avg} max {max} us | over I{} R{} P{} F{} | {} s",
                self.input.keyboards(),
                self.input.layout().code(),
                self.input.presses,
                self.input.dropped_keys(),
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
                turn.map_or(self.demo.part.name(), tests::turn_name),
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
        let _ = write!(out, "\x1b7\x1b[{};1H\x1b[0;7m", self.rows);
        self.screen.feed(out.as_str().as_bytes());
        // Cut or pad to the width, so the line never wraps or scrolls.
        let text = l.as_str();
        let shown = text
            .char_indices()
            .nth(usize::from(self.cols))
            .map_or(text, |(i, _)| text.split_at(i).0);
        self.screen.feed(shown.as_bytes());
        for _ in shown.chars().count()..usize::from(self.cols) {
            self.screen.feed(b" ");
        }
        self.screen.feed(b"\x1b8");
    }

    /// The timings for the serial log: averages of the last second, but the longest runs since the
    /// last report.
    fn log(&mut self) {
        let w = &self.last;
        let (r, p, f) = (&w.render, &w.parser, &w.frame);
        let [render, state, parser, frame, gap, input, network, delay] = [
            &mut self.win.render,
            &mut self.win.state,
            &mut self.win.parser,
            &mut self.win.frame,
            &mut self.win.gap,
            &mut self.win.input,
            &mut self.win.network,
            &mut self.win.delay,
        ]
        .map(PhaseStats::take_longest);
        let files = self.win.files.take_longest();
        let log_drops = self.serial.dropped;
        let _ = write!(
            self.serial,
            "main loop: render avg {} max {} us ({} runs, {} overruns), full redraw {} us, {} states/s, each avg {} max {} us; parser avg {} max {} us, {} KB/s ({} overruns, waited in {} frames), updates held in {} frames, {} shown unfinished, {} cut; frame work avg {} max {} us ({} overruns), starts at most {} us apart ({} late); usb and keys avg {} max {} us ({} overruns), {} keyboard(s), {} mice, {} usb interrupts; network avg {} max {} us ({} overruns); text on the display after avg {} max {} us; heap {} KB, {} lines trimmed, {} flashes, {} timer overflows, {log_drops} log drops, {} answers dropped\r\n",
            r.average_us(),
            render,
            r.runs,
            r.overruns,
            self.drawing.full_us,
            w.complete,
            w.state.average_us(),
            state,
            p.average_us(),
            parser,
            w.bytes >> 10,
            p.overruns,
            w.waits,
            w.held,
            w.unfinished,
            w.cut,
            f.average_us(),
            frame,
            f.overruns,
            gap,
            w.gap.overruns,
            w.input.average_us(),
            input,
            w.input.overruns,
            self.input.keyboards(),
            self.input.mice(),
            usb::INTERRUPTS.load(Ordering::Relaxed),
            w.network.average_us(),
            network,
            w.network.overruns,
            w.delay.average_us(),
            delay,
            in_use() >> 10,
            self.dropped_lines,
            self.bell.flashes,
            self.timer_overflows,
            self.screen.dropped_replies(),
        );
        self.input.log_network(&mut self.serial);
        if self.last.files.runs > 0 {
            log_files(&mut self.serial, &self.last.files, files);
        }
    }
}

/// There is no terminal without a picture, and the serial log has said why. Perhaps there is one
/// after a restart, so try that now and then.
fn no_picture() -> ! {
    let _ = write!(console::Log, "main loop: restart in a minute\r\n");
    for _ in 0..60 {
        watchdog::kick();
        timer::delay_ms(1000);
    }
    note::set(Reason::Restart(note::phase()));
    watchdog::restart()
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
        fb::release(f);
    }
    match fb::init_virtual(size, asked) {
        Ok((f, window)) => {
            let _ = write!(
                console::Log,
                "main loop: asked for a virtual {}x{}, got {}x{} at {:#x}, window {}x{}\r\n",
                asked.0,
                asked.1,
                f.width(),
                f.height(),
                f.base(),
                window.0,
                window.1
            );
            let got = if sideways { f.width() } else { f.height() };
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

fn log_files(out: &mut SerialLine, files: &PhaseStats, longest_us: u32) {
    let _ = write!(
        out,
        "main loop: sd card avg {} max {} us per frame ({} frames, {} overruns)\r\n",
        files.average_us(),
        longest_us,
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
