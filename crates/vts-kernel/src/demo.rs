//! Display test: cycles through framebuffer sizes and font scales on the
//! HDMI mode chosen in config.txt, with a label on each screen, so the
//! result can be photographed. Boot-time test code: it busy-waits.

use crate::edid::{self, Edid, Source};
use crate::fb::{self, Framebuffer};
use crate::surface::{Rotation, Surface};
use crate::text::{self, Line, Painter};
use crate::{console, note, timer, uart, watchdog};
use core::fmt::Write;
use vts_board::resetnote::{Phase, Reason};

const SCREEN_MS: u32 = 5_000;
/// Watchdog stall time while the display test runs.
const DISPLAY_TEST_WATCHDOG_MS: u32 = 10_000;
const EDID_SCREEN_MS: u32 = 10_000;

// RGB565 colours.
const BLACK: u16 = 0x0000;
const WHITE: u16 = 0xffff;
const GREY: u16 = 0xc618;
const AMBER: u16 = 0xfd20;
const GREEN: u16 = 0x07e0;
const CYAN: u16 = 0x07ff;
const BARS: [u16; 8] = [
    0xffff, 0xffe0, 0x07ff, 0x07e0, 0xf81f, 0xf800, 0x001f, 0x0000,
];

#[derive(Clone, Copy)]
enum Font {
    Small,
    Large,
}

#[derive(Clone, Copy)]
enum Size {
    /// Framebuffer = HDMI signal size, no GPU scaling.
    Native,
    /// Half the HDMI size in each direction; the GPU scales it up x2.
    Half,
}

struct Screen {
    title: &'static str,
    size: Size,
    font: Font,
    scale: u32,
    edid_page: bool,
}

const SCREENS: [Screen; 5] = [
    Screen {
        title: "1x: 8x16 glyphs, native framebuffer",
        size: Size::Native,
        font: Font::Small,
        scale: 1,
        edid_page: false,
    },
    Screen {
        title: "2x retina: true 16x32 glyphs, native framebuffer",
        size: Size::Native,
        font: Font::Large,
        scale: 1,
        edid_page: false,
    },
    Screen {
        title: "2x pixel-doubled: 8x16 glyphs drawn at 2x (same grid as retina)",
        size: Size::Native,
        font: Font::Small,
        scale: 2,
        edid_page: false,
    },
    Screen {
        title: "Half-size framebuffer, 8x16 glyphs, GPU scales x2",
        size: Size::Half,
        font: Font::Small,
        scale: 1,
        edid_page: false,
    },
    Screen {
        title: "Display EDID: modes the display advertises",
        size: Size::Native,
        font: Font::Small,
        scale: 1,
        edid_page: true,
    },
];

const SAMPLES: [&str; 7] = [
    "The quick brown fox jumps over the lazy dog. 0123456789 !@#$%^&*()[]{}",
    "Zażółć gęślą jaźń. ZAŻÓŁĆ GĘŚLĄ JAŹŃ.",
    "Жебракують філософи при ґанку церкви в Гадячі, ще й шатро їхнє п’яне знаємо.",
    "Ξεσκεπάζω την ψυχοφθόρα βδελυγμία.",
    "┌────────┬────────┐  ░░▒▒▓▓██  ←↑→↓  •·°±×÷",
    "│ VT220  │ kitty  │  il1I| O0o  rn m  ,.;:",
    "└────────┴────────┘  $ ssh user@host  ~/src/vts1176",
];

macro_rules! line {
    ($($arg:tt)*) => {{
        let mut l = Line::new();
        let _ = write!(l, $($arg)*);
        l
    }};
}

// Stages of a step, kept in the reset note (see `stage_name`).
const STAGE_FRAMEBUFFER: u8 = 1;
const STAGE_DRAWING: u8 = 2;
const STAGE_WAITING: u8 = 3;

/// What a stage number in the reset note means.
pub fn stage_name(stage: u8) -> Option<&'static str> {
    match stage {
        STAGE_FRAMEBUFFER => Some("getting a framebuffer from the firmware"),
        STAGE_DRAWING => Some("drawing"),
        STAGE_WAITING => Some("showing the screen"),
        _ => None,
    }
}

/// Run the test forever. `fb`: a framebuffer to start with (the boot
/// log's), if any.
pub fn run(
    mode_label: &str,
    boot_tags: usize,
    boot_kind: &str,
    last_reset: &str,
    fb: Option<Framebuffer>,
) -> ! {
    note::set(Reason::Running(Phase::DisplayTest));
    // The display test waits on the firmware (EDID, mode changes,
    // framebuffer allocation) with no time bound of its own, so it gets a
    // longer watchdog time than the main loop, and kicks at every step.
    watchdog::set_timeout(DISPLAY_TEST_WATCHDOG_MS);
    let small = text::small_font();
    let large = text::large_font();

    let signal = fb::display_size();
    let (sw, sh) = signal.unwrap_or(fb::FALLBACK_SIZE);
    let edid = edid::read();

    let _ = write!(
        uart::Console,
        "display: {sw}x{sh} (known: {}), config: {mode_label}\r\n",
        signal.is_some()
    );
    if let Some(e) = &edid {
        let _ = write!(
            uart::Console,
            "edid: {} {:#06x} '{}', {} modes\r\n",
            e.vendor(),
            e.product,
            e.name(),
            e.modes().count()
        );
    }

    // Every rotation (the usual landscape mounting first) through screens
    // 1-4, then the EDID page once.
    let mut steps = [(0usize, Rotation::R0); 17];
    let mut n = 0;
    for rotation in [Rotation::R270, Rotation::R0, Rotation::R90, Rotation::R180] {
        for screen in 0..4 {
            steps[n] = (screen, rotation);
            n += 1;
        }
    }
    steps[n] = (4, Rotation::R270);

    let mut current = fb;
    loop {
        for (step, &(i, rotation)) in steps.iter().enumerate() {
            watchdog::kick();
            // Steps count from 1; fewer than 256 of them.
            let step_no = (step + 1) as u8;
            note::set_progress(step_no, STAGE_FRAMEBUFFER);
            let screen = &SCREENS[i];
            let (w, h) = match screen.size {
                Size::Native => (sw, sh),
                Size::Half => ((sw / 2) & !1, sh / 2),
            };
            if let Some(old) = current.take() {
                if old.width != w || old.height != h {
                    console::hide();
                    fb::release(old);
                } else {
                    current = Some(old);
                }
            }
            if current.is_none() {
                current = match fb::init(w, h) {
                    Ok(f) => Some(f),
                    Err(e) => {
                        let _ = write!(
                            uart::Console,
                            "screen {}: fb {w}x{h} failed: {e:?}\r\n",
                            i + 1
                        );
                        fb::init(sw, sh).ok()
                    }
                };
            }
            let Some(fbuf) = current.as_ref() else {
                note::set_progress(step_no, STAGE_WAITING);
                // No framebuffer: wait out the screen time a second at a
                // time, kicking the watchdog.
                for _ in 0..SCREEN_MS / 1000 {
                    watchdog::kick();
                    timer::delay_ms(1000);
                }
                continue;
            };
            let font = match screen.font {
                Font::Small => small,
                Font::Large => large,
            };
            // The EDID page uses the large font on big screens so it can be read.
            let surface = Surface { fb: fbuf, rotation };
            let font = if screen.edid_page && surface.width() >= 1600 {
                large
            } else {
                font
            };
            let p = Painter {
                surface,
                font,
                scale: screen.scale,
            };
            let at = Step {
                index: step,
                total: steps.len(),
                rotation,
            };
            let start = timer::now_us();
            let boot = line!("Boot data: r2 = {boot_tags:#010x} ({boot_kind})");
            let info = Info {
                signal: (sw, sh),
                signal_known: signal.is_some(),
                mode_label,
                boot: boot.as_str(),
                last_reset,
                edid: edid.as_ref(),
            };
            watchdog::kick();
            note::set_progress(step_no, STAGE_DRAWING);
            console::show(fbuf, rotation);
            draw(&p, &at, screen, &info);
            watchdog::kick();
            note::set_progress(step_no, STAGE_WAITING);
            let draw_ms = timer::now_us().wrapping_sub(start) / 1000;
            let _ = write!(
                uart::Console,
                "step {}: screen {}, rotation {}, fb {}x{} pitch {}, cell {}x{}, drawn in {} ms\r\n",
                step + 1,
                i + 1,
                rotation.degrees(),
                fbuf.width,
                fbuf.height,
                fbuf.pitch,
                p.cell_width(),
                p.cell_height(),
                draw_ms
            );
            let total = if screen.edid_page {
                EDID_SCREEN_MS
            } else {
                SCREEN_MS
            };
            countdown(&p, &at, draw_ms, total);
        }
    }
}

/// Position in the test cycle.
struct Step {
    index: usize,
    total: usize,
    rotation: Rotation,
}

fn header(p: &Painter, at: &Step, draw_ms: Option<u32>, seconds_left: u32) {
    let s = p.surface;
    s.fill_rect(0, 0, s.width(), p.cell_height(), AMBER);
    let drawn = match draw_ms {
        Some(ms) => line!("drawn in {ms} ms"),
        None => line!("drawing..."),
    };
    let l = line!(
        " VTS1176 display test | boot {} | step {}/{} | rotation {} | {} | next in {:>2} s ",
        note::boot(),
        at.index + 1,
        at.total,
        at.rotation.degrees(),
        drawn.as_str(),
        seconds_left
    );
    p.text(0, 0, l.as_str(), BLACK, AMBER);
}

fn countdown(p: &Painter, at: &Step, draw_ms: u32, total_ms: u32) {
    let mut left = total_ms / 1000;
    while left > 0 {
        header(p, at, Some(draw_ms), left);
        watchdog::kick();
        timer::delay_ms(1000);
        left -= 1;
    }
}

/// What the test knows about the boot and the display.
struct Info<'a> {
    signal: (u32, u32),
    signal_known: bool,
    mode_label: &'a str,
    boot: &'a str,
    last_reset: &'a str,
    edid: Option<&'a Edid>,
}

fn draw(p: &Painter, at: &Step, screen: &Screen, info: &Info) {
    let Info {
        signal,
        signal_known,
        mode_label,
        boot,
        last_reset,
        edid,
    } = *info;
    let s = p.surface;
    let fb = s.fb;
    s.clear(BLACK);
    header(p, at, None, 0);
    let (cols, rows) = p.grid();
    let mut row = 2;

    p.text(1, row, screen.title, WHITE, BLACK);
    row += 2;
    let l = line!(
        "HDMI signal: {}x{}{}   config.txt mode: {}",
        signal.0,
        signal.1,
        if signal_known {
            ""
        } else {
            " (unknown, fallback)"
        },
        mode_label
    );
    p.text(1, row, l.as_str(), GREY, BLACK);
    row += 1;
    let scaling = if fb.width == signal.0 && fb.height == signal.1 {
        "1:1, no GPU scaling"
    } else {
        "GPU scales it to the HDMI signal"
    };
    let l = line!(
        "Framebuffer: {}x{} RGB565, {}; rotation {} -> {}x{} logical",
        fb.width,
        fb.height,
        scaling,
        at.rotation.degrees(),
        s.width(),
        s.height()
    );
    p.text(1, row, l.as_str(), GREY, BLACK);
    row += 1;
    let l = line!(
        "Glyphs: {}x{} drawn at {}x = {}x{} px cells   Grid: {} columns x {} rows",
        p.font.width(),
        p.font.height(),
        p.scale,
        p.cell_width(),
        p.cell_height(),
        cols,
        rows
    );
    p.text(1, row, l.as_str(), GREY, BLACK);
    row += 1;
    p.text(1, row, boot, GREY, BLACK);
    row += 1;
    p.text(1, row, last_reset, GREY, BLACK);
    row += 2;

    if screen.edid_page {
        edid_page(p, row, edid);
        return;
    }

    for s in SAMPLES {
        p.text(1, row, s, GREEN, BLACK);
        row += 1;
    }
    row += 1;
    p.text(1, row, "Inverse video, colours:", WHITE, BLACK);
    let mut col = 25;
    for (i, &c) in BARS.iter().enumerate() {
        let fg = if i < 4 { BLACK } else { WHITE };
        col += p.text(col, row, " RGB ", fg, c);
    }
    row += 2;

    if let Some(e) = edid {
        let l = line!(
            "EDID: {} '{}', {} modes, preferred {}",
            e.vendor(),
            e.name(),
            e.modes().count(),
            preferred(e).as_str()
        );
        p.text(1, row, l.as_str(), CYAN, BLACK);
    } else {
        p.text(1, row, "EDID: not available", CYAN, BLACK);
    }
    row += 2;

    // Sharpness patches: 1-pixel lines and a checkerboard, in framebuffer
    // pixels. Blur or moire here shows scaling by the GPU or the display.
    let y = row * p.cell_height();
    let size = 64;
    let mut x = p.cell_width();
    // Only where they fit below the text.
    let patches = if y + size < s.height() { 4 } else { 0 };
    for patch in 0..patches {
        for dy in 0..size {
            for dx in 0..size {
                let on = match patch {
                    0 => dx % 2 == 0,
                    1 => dy % 2 == 0,
                    2 => (dx + dy) % 2 == 0,
                    _ => (dx / 2 + dy / 2) % 2 == 0,
                };
                s.put(x + dx, y + dy, if on { WHITE } else { BLACK });
            }
        }
        x += size + 16;
    }
    // One-pixel white frame around the whole framebuffer.
    s.fill_rect(0, 0, s.width(), 1, WHITE);
    s.fill_rect(0, s.height() - 1, s.width(), 1, WHITE);
    s.fill_rect(0, 0, 1, s.height(), WHITE);
    s.fill_rect(s.width() - 1, 0, 1, s.height(), WHITE);
}

fn preferred(e: &Edid) -> Line {
    match e.modes().find(|m| m.source == Source::Detailed) {
        Some(m) => line!("{}x{}@{}", m.width, m.height, m.hz),
        None => line!("none"),
    }
}

fn edid_page(p: &Painter, mut row: u32, edid: Option<&Edid>) {
    let Some(e) = edid else {
        p.text(
            1,
            row,
            "No EDID from the firmware (no display detected, or emulator).",
            AMBER,
            BLACK,
        );
        return;
    };
    let l = line!(
        "Vendor {}  product {:#06x}  name '{}'  extension blocks {}",
        e.vendor(),
        e.product,
        e.name(),
        e.extensions
    );
    p.text(1, row, l.as_str(), WHITE, BLACK);
    row += 1;
    let l = match (e.v_range, e.max_clock_mhz) {
        (Some((lo, hi)), Some(clk)) => {
            line!("Range limits: vertical {lo}-{hi} Hz, max pixel clock {clk} MHz")
        }
        _ => line!("Range limits: not given"),
    };
    p.text(1, row, l.as_str(), WHITE, BLACK);
    row += 2;
    let (_, rows) = p.grid();
    for m in e.modes() {
        if row + 1 >= rows {
            p.text(1, row, "... more modes not shown", GREY, BLACK);
            break;
        }
        let source = match m.source {
            Source::Detailed => line!("detailed timing"),
            Source::Standard => line!("standard timing"),
            Source::Established => line!("established timing"),
            Source::Cea(vic) => line!("CEA VIC {vic}"),
        };
        let clock = if m.clock_khz > 0 {
            line!("{}.{:02} MHz", m.clock_khz / 1000, m.clock_khz % 1000 / 10)
        } else {
            line!("")
        };
        let l = line!(
            "{:>5} x {:<5} @ {:>3} Hz{}  {:<10} {}",
            m.width,
            m.height,
            m.hz,
            if m.interlaced { "i" } else { " " },
            clock.as_str(),
            source.as_str()
        );
        p.text(1, row, l.as_str(), GREEN, BLACK);
        row += 1;
    }
}
