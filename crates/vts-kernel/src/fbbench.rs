//! Memory and drawing timings on the board (`vts.run=fb-bench`).
//!
//! A full redraw of the 128x48 grid took about 127 ms on the board, while
//! a plain clear of the same framebuffer with word stores takes about
//! 17 ms. This bench separates the costs:
//!
//! - stores of 1 MB into the framebuffer (normal non-cacheable), into
//!   cached RAM whose lines are not in the data cache (the ARM1176JZF-S
//!   does not allocate a line on a write, TRM Table 6-3, so such stores
//!   also go straight to the write buffer), and into 4 KB of cached RAM
//!   that is in the cache: 16-bit stores, 32-bit stores, 8-word store
//!   multiples, and 64-byte spans (one rotated 16x32 cell line, as the
//!   renderer writes them) with `memcpy` and with bursts;
//! - a full redraw of a screen full of text: reading the cells only,
//!   drawing into nothing (the renderer's own work), into cached RAM, and
//!   into the framebuffer with `memcpy` and with bursts;
//! - one-line scrolls above a status line on two pages, drawn into
//!   nothing: the cheapest state (only the new rows are drawn), the
//!   average, and the longest (a page starts again with a full redraw).
//!
//! Results go to the serial log and stay on the screen, with the CPU line
//! from the boot log: for good, or for a while before the next test
//! (`vts.run=all`). Test code: the watchdog gets a long time and is kicked
//! between the tests; the ACT LED blinks while the results are shown.

use alloc::vec;
use core::fmt::Write;
use core::hint::black_box;
use core::ptr::{read_volatile, write_volatile};

use vts_board::resetnote::{Phase, Reason};
use vts_core::render::{self, Fonts, GLYPH_SLOTS, Glyph, Renderer, Rotation};
use vts_core::screen::Screen;
use vts_core::{Display, Rgb, sample};
use vts_term::Alacritty;

use crate::display::{FbCopy, FbDisplay, copy_span};
use crate::fb::{self, Framebuffer};
use crate::surface::{self, Surface};
use crate::text::{self, Line, Painter};
use crate::{console, cpu, led, mainloop, note, timer, watchdog};

const MB: usize = 1 << 20;
/// Size of the copies' source and of the cached target: together half of
/// the 16 KB data cache, so both stay in it.
const HOT: usize = 4 * 1024;
/// Runs of each store test, and of each redraw.
const STORE_RUNS: u32 = 4;
const REDRAW_RUNS: u32 = 3;
/// Screen states of the scroll test.
const SCROLL_RUNS: u32 = 60;
const WATCHDOG_MS: u32 = 10_000;
/// Rows of results kept for the screen.
const MAX_RESULTS: usize = 24;

#[repr(C, align(32))]
struct Hot([u8; HOT]);
/// What the copies read: zeroed in .bss, filled at run time.
static mut SOURCE: Hot = Hot([0; HOT]);
/// The cached target.
static mut HOT_TARGET: Hot = Hot([0; HOT]);

#[derive(Clone, Copy)]
enum Store {
    U16,
    U32,
    Bursts,
    SpansMemcpy,
    SpansBursts,
}

impl Store {
    const ALL: [Store; 5] = [
        Store::U16,
        Store::U32,
        Store::Bursts,
        Store::SpansMemcpy,
        Store::SpansBursts,
    ];

    fn name(self) -> &'static str {
        match self {
            Store::U16 => "u16 stores",
            Store::U32 => "u32 stores",
            Store::Bursts => "8-word bursts",
            Store::SpansMemcpy => "64 B spans memcpy",
            Store::SpansBursts => "64 B spans bursts",
        }
    }
}

/// Write `len` bytes at `dst` (4-byte aligned, a multiple of 64) the
/// given way.
///
/// # Safety
///
/// `dst..dst + len` is writable memory that nothing else uses.
unsafe fn store(kind: Store, dst: usize, len: usize) {
    let src = (&raw const SOURCE).cast::<u8>();
    // In all arms, writes stay inside dst..dst + len (the caller's contract),
    // reads inside SOURCE (offsets are taken modulo HOT and chunks never pass
    // its end); all addresses are aligned for their access size.
    match kind {
        Store::U16 => {
            for i in (0..len).step_by(2) {
                // SAFETY: see above.
                unsafe { write_volatile((dst + i) as *mut u16, i as u16) };
            }
        }
        Store::U32 => {
            for i in (0..len).step_by(4) {
                // SAFETY: see above.
                unsafe { write_volatile((dst + i) as *mut u32, i as u32) };
            }
        }
        Store::Bursts => {
            let mut i = 0;
            while i < len {
                let n = (len - i).min(HOT);
                // SAFETY: see above.
                unsafe { cpu::copy_bursts((dst + i) as *mut u8, src, n) };
                i += n;
            }
        }
        Store::SpansMemcpy | Store::SpansBursts => {
            let copy = if matches!(kind, Store::SpansMemcpy) {
                FbCopy::Memcpy
            } else {
                FbCopy::Bursts
            };
            for i in (0..len).step_by(64) {
                let src = src.wrapping_add(i % HOT);
                // SAFETY: see above.
                unsafe { copy_span(copy, (dst + i) as *mut u8, src, 64) };
            }
        }
    }
}

/// MB/s as a whole number and a tenth, from bytes and microseconds.
fn rate(bytes: usize, us: u64) -> (u64, u64) {
    let tenths = (bytes as u64 * 10).checked_div(us).unwrap_or(0) * 1_000_000 / MB as u64;
    (tenths / 10, tenths % 10)
}

struct Results {
    lines: [Line; MAX_RESULTS],
    n: usize,
}

impl Results {
    fn add(&mut self, l: Line) {
        let _ = write!(console::Log, "{}\r\n", l.as_str());
        if self.n < MAX_RESULTS {
            self.lines[self.n] = l;
            self.n += 1;
        }
    }
}

/// Time `STORE_RUNS` runs of each store kind over `len` bytes at `dst`
/// (repeated `repeat` times per run), as one result line.
fn store_line(results: &mut Results, label: &str, dst: usize, len: usize, repeat: usize) {
    let mut l = Line::new();
    let _ = write!(l, "{label}:");
    for kind in Store::ALL {
        // A repeated target is meant to be in the cache: read it first,
        // as reads allocate lines and writes do not.
        if repeat > 1 {
            for i in (0..len).step_by(cpu::CACHE_LINE) {
                // SAFETY: inside the caller's memory.
                black_box(unsafe { read_volatile((dst + i) as *const u8) });
            }
        }
        let start = timer::now();
        for _ in 0..STORE_RUNS {
            for _ in 0..repeat {
                // SAFETY: the caller passes memory that is ours alone.
                unsafe { store(kind, dst, len) };
            }
        }
        cpu::dsb();
        let us = timer::now() - start;
        let (r, t) = rate(len * repeat * STORE_RUNS as usize, us);
        let _ = write!(l, " {} {r}.{t}", kind.name());
        watchdog::kick();
    }
    let _ = write!(l, " MB/s");
    results.add(l);
}

/// A display that only looks at the pixels: the renderer's own work.
struct NullDisplay((u32, u32));

impl Display for NullDisplay {
    type Pixel = u16;
    fn size(&self) -> (u32, u32) {
        self.0
    }
    fn pixel(&self, c: Rgb) -> u16 {
        c.rgb565()
    }
    fn write_span(&mut self, x: u32, y: u32, pixels: &[u16]) {
        black_box((x, y, pixels));
    }
    fn present(&mut self) {}
    fn move_window(&mut self, _: u32, _: u32) -> Option<u64> {
        Some(0)
    }
}

/// A display in cached RAM, laid out like the framebuffer.
struct RamDisplay {
    base: *mut u8,
    pitch: u32,
    size: (u32, u32),
}

impl Display for RamDisplay {
    type Pixel = u16;
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn pixel(&self, c: Rgb) -> u16 {
        c.rgb565()
    }
    fn write_span(&mut self, x: u32, y: u32, pixels: &[u16]) {
        if y >= self.size.1 || x >= self.size.0 {
            return;
        }
        let n = pixels.len().min((self.size.0 - x) as usize);
        let offset = (y * self.pitch) as usize + x as usize * 2;
        let at = self.base.wrapping_add(offset);
        // SAFETY: inside the buffer of size.1 rows of `pitch` bytes that
        // `base` points to (clipped above), which only this display uses.
        unsafe { core::ptr::copy_nonoverlapping(pixels.as_ptr().cast(), at, n * 2) };
    }
    fn present(&mut self) {}
}

/// Average and longest of `REDRAW_RUNS` full redraws onto `display`.
fn redraw<D: Display>(
    renderer: &mut Renderer<'_>,
    screen: &mut Alacritty,
    display: &mut D,
) -> (u32, u32) {
    let (mut total, mut max) = (0u32, 0u32);
    for _ in 0..REDRAW_RUNS {
        renderer.invalidate();
        let start = timer::now();
        renderer.render(screen, display, 0);
        display.present();
        let us = (timer::now() - start) as u32;
        total += us;
        max = max.max(us);
        watchdog::kick();
    }
    (total / REDRAW_RUNS, max)
}

/// Time `SCROLL_RUNS` screen states, each one line further than the last,
/// on two pages with a third of a screen to spare each, drawn into nothing.
fn scroll_line(fonts: Fonts<'_>, rotation: Rotation, size: (u32, u32)) -> Line {
    let mut l = Line::new();
    let (cols, rows) = render::grid_size(size, rotation, &fonts.normal);
    // At the panel's size: 4096x2048, as the main loop asks for.
    let buffer = match rotation {
        Rotation::R0 | Rotation::R180 => (size.0, size.1 * 8 / 3),
        Rotation::R90 | Rotation::R270 => (size.0 * 8 / 3, size.1),
    };
    let cells = usize::from(cols) * usize::from(rows) * 8 / 3;
    let mut shadow = vec![mainloop::ZERO_CELL; cells];
    let mut glyphs = vec![Glyph::EMPTY; GLYPH_SLOTS];
    let mut display = NullDisplay(size);
    let renderer = Renderer::new(fonts, rotation, size, cols, rows, &mut shadow, &mut glyphs);
    let Some(mut renderer) = renderer.filter(|_| rows > 1) else {
        let _ = write!(l, "scroll: no grid fits");
        return l;
    };
    renderer.use_buffer(buffer, &mut display);
    let mut screen = Alacritty::new(cols, rows, (8, 16));
    let mut line = [0u8; 512];
    let len = sample::text_line(0, cols, &mut line);
    let mut setup = Line::new();
    let _ = write!(
        setup,
        "\x1b[1;{}r\x1b[{rows};1H\x1b[7m status \x1b[m\x1b[H",
        rows - 1
    );
    screen.feed(setup.as_str().as_bytes());
    screen.feed(&line[..len]);
    let (mut feed, mut total, mut min, mut max) = (0u32, 0u32, u32::MAX, 0u32);
    let mut n = 0;
    for run in 0..u32::from(rows) + SCROLL_RUNS {
        n += 1;
        let len = sample::text_line(n, cols, &mut line);
        let start = timer::now();
        screen.feed(&line[..len]);
        let fed = timer::now();
        renderer.render(&mut screen, &mut display, 0);
        let us = (timer::now() - fed) as u32;
        // The first screenful only fills the screen.
        if run >= u32::from(rows) {
            feed += (fed - start) as u32;
            total += us;
            min = min.min(us);
            max = max.max(us);
        }
        watchdog::kick();
    }
    let _ = write!(
        l,
        "one-line scroll {cols}x{rows}, {} spare rows, to nothing, us: parse {}; state min {min} avg {} max {max}",
        renderer.spare_rows().unwrap_or(0),
        feed / SCROLL_RUNS,
        total / SCROLL_RUNS,
    );
    l
}

/// Run the bench. With `hold_s`, keep the results on the screen that long
/// and return the framebuffer; without, keep them until reset.
pub(crate) fn run(fb: Option<Framebuffer>, hold_s: Option<u32>) -> Option<Framebuffer> {
    note::set(Reason::Running(Phase::DisplayTest));
    watchdog::set_timeout(WATCHDOG_MS);
    let fbuf = match fb.map(Ok).unwrap_or_else(|| {
        let (w, h) = fb::display_size().unwrap_or(fb::FALLBACK_SIZE);
        fb::init(w, h)
    }) {
        Ok(f) => f,
        Err(e) => {
            let _ = write!(console::Log, "fb-bench: no framebuffer ({e:?})\r\n");
            while hold_s.is_none() {
                watchdog::kick();
                timer::delay_ms(200);
            }
            return None;
        }
    };
    // From here on the bench draws over the boot log; a fault report
    // paints over whatever is there.
    console::show(&fbuf, surface::Rotation::R270);
    let mut results = Results {
        lines: [const { Line::new() }; MAX_RESULTS],
        n: 0,
    };
    let mut l = Line::new();
    let _ = write!(
        l,
        "fb-bench: framebuffer {}x{}, pitch {}, at {:#x}",
        fbuf.width(),
        fbuf.height(),
        fbuf.pitch(),
        fbuf.base()
    );
    results.add(l);
    results.add(crate::cpu_summary());

    let source = &raw mut SOURCE;
    // SAFETY: the bench is the only user of SOURCE and HOT_TARGET, and
    // runs once (`run` never returns).
    let source = unsafe { &mut (*source).0 };
    let hot = &raw mut HOT_TARGET;
    for (i, b) in source.iter_mut().enumerate() {
        *b = i as u8;
    }

    // Stores: 1 MB, or the whole framebuffer if it is smaller (QEMU's
    // 640x480).
    let fb_bytes = (fbuf.pitch() * fbuf.height()) as usize;
    store_line(
        &mut results,
        "framebuffer",
        fbuf.base(),
        fb_bytes.min(MB) & !63,
        1,
    );
    let mut cold = vec![0u32; MB / 4];
    store_line(
        &mut results,
        "cached RAM, lines not in cache",
        cold.as_mut_ptr() as usize,
        MB,
        1,
    );
    store_line(
        &mut results,
        "cached RAM, 4 KB in cache",
        hot as usize,
        HOT,
        MB / HOT,
    );
    drop(cold);

    // Full redraws of a screen of text, at the panel's rotation.
    let rotation = Rotation::R270;
    let size = fbuf.size();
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
    // On the heap, so the main loop's shadow stays free for `vts.run=all`.
    let mut shadow = vec![mainloop::ZERO_CELL; usize::from(cols) * usize::from(rows)];
    let mut glyphs = vec![Glyph::EMPTY; GLYPH_SLOTS];
    match Renderer::new(fonts, rotation, size, cols, rows, &mut shadow, &mut glyphs) {
        Some(mut renderer) => {
            let (cols, rows) = renderer.size();
            let cell_px = (normal.width() as u16, normal.height() as u16);
            let mut screen = Alacritty::new(cols, rows, cell_px);
            let mut line = [0u8; 512];
            for n in 0..u32::from(rows) * 2 {
                let len = sample::text_line(n, cols, &mut line);
                screen.feed(&line[..len]);
            }
            // Reading the cells alone, in pieces as the renderer does.
            let mut cells = [mainloop::ZERO_CELL; 64];
            let start = timer::now();
            for _ in 0..REDRAW_RUNS {
                for row in 0..rows {
                    for col in (0..cols).step_by(cells.len()) {
                        screen.cells(col, row, &mut cells);
                        black_box(&cells);
                    }
                }
            }
            let cells_us = (timer::now() - start) as u32 / REDRAW_RUNS;
            watchdog::kick();
            let null = redraw(&mut renderer, &mut screen, &mut NullDisplay(size));
            let mut ram_buf = vec![0u32; fb_bytes / 4];
            let ram = redraw(
                &mut renderer,
                &mut screen,
                &mut RamDisplay {
                    base: ram_buf.as_mut_ptr().cast(),
                    pitch: fbuf.pitch(),
                    size,
                },
            );
            drop(ram_buf);
            let mut d = FbDisplay {
                fb: fbuf,
                copy: FbCopy::Memcpy,
                window: None,
            };
            let fb_memcpy = redraw(&mut renderer, &mut screen, &mut d);
            d.copy = FbCopy::Bursts;
            let fb_bursts = redraw(&mut renderer, &mut screen, &mut d);
            let fbuf = d.fb;
            let mut l = Line::new();
            let _ = write!(
                l,
                "redraw {cols}x{rows} cells, avg/max us: read cells only {cells_us}; draw to nothing {}/{}; to cached RAM {}/{}; to framebuffer memcpy {}/{}, bursts {}/{}",
                null.0, null.1, ram.0, ram.1, fb_memcpy.0, fb_memcpy.1, fb_bursts.0, fb_bursts.1
            );
            results.add(l);
            results.add(scroll_line(fonts, rotation, size));
            Some(show(fbuf, &results, hold_s))
        }
        None => {
            let mut l = Line::new();
            let _ = write!(l, "redraw: no grid fits");
            results.add(l);
            Some(show(fbuf, &results, hold_s))
        }
    }
}

/// Paint the results on the screen and keep them there, blinking the ACT
/// LED: for `hold_s` seconds, or for good.
fn show(fbuf: Framebuffer, results: &Results, hold_s: Option<u32>) -> Framebuffer {
    fbuf.clear(0x0000);
    let surface = Surface {
        fb: &fbuf,
        rotation: surface::Rotation::R270,
    };
    let painter = Painter {
        surface,
        font: text::font_for(&surface),
        scale: 1,
    };
    let mut row = 0;
    for (i, l) in results.lines[..results.n].iter().enumerate() {
        let fg = if i == 0 { 0xfd20 } else { 0xc618 };
        row += painter.wrapped(row, l.as_str(), fg, 0x0000) + 1;
    }
    let _ = write!(console::Log, "fb-bench: done, results on the screen\r\n");
    led::init();
    let end = hold_s.map(|s| timer::now() + u64::from(s) * 1_000_000);
    while end.is_none_or(|end| timer::now() < end) {
        watchdog::kick();
        led::toggle();
        timer::delay_ms(500);
    }
    fbuf
}
