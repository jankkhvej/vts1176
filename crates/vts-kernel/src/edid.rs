//! Display identification (EDID 1.3/1.4 base block and CEA-861 extension),
//! read through the firmware's "Get EDID block" mailbox tag.
//!
//! Structure per the VESA EDID 1.4 layout: header at 0..8, vendor 8..10,
//! established timings 35..38, standard timings 38..54, four 18-byte
//! descriptors at 54, 72, 90, 108, extension count at 126.

use crate::mailbox::{self, Message};

const TAG_GET_EDID_BLOCK: u32 = 0x0003_0020;
const HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
const MAX_MODES: usize = 40;
const MAX_EXTENSIONS: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Detailed timing descriptor (the first one is the preferred mode).
    Detailed,
    /// Standard timing (bytes 38..54).
    Standard,
    /// Established timing bit (bytes 35..38).
    Established,
    /// CEA-861 video identification code.
    Cea(u8),
}

#[derive(Clone, Copy, Debug)]
pub struct Mode {
    pub width: u16,
    pub height: u16,
    pub hz: u16,
    /// Pixel clock in kHz, 0 if not given.
    pub clock_khz: u32,
    pub interlaced: bool,
    pub source: Source,
}

pub struct Edid {
    pub vendor: [u8; 3],
    pub product: u16,
    pub name: [u8; 13],
    pub name_len: usize,
    /// From the range-limits descriptor: vertical Hz and max pixel clock MHz.
    pub v_range: Option<(u8, u8)>,
    pub max_clock_mhz: Option<u16>,
    pub extensions: u8,
    pub modes: [Option<Mode>; MAX_MODES],
}

impl Edid {
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }

    pub fn vendor(&self) -> &str {
        core::str::from_utf8(&self.vendor).unwrap_or("???")
    }

    pub fn modes(&self) -> impl Iterator<Item = &Mode> {
        self.modes.iter().flatten()
    }

    fn push(&mut self, mode: Mode) {
        if self.modes().any(|m| {
            m.width == mode.width
                && m.height == mode.height
                && m.hz == mode.hz
                && m.interlaced == mode.interlaced
        }) {
            return;
        }
        if let Some(slot) = self.modes.iter_mut().find(|m| m.is_none()) {
            *slot = Some(mode);
        }
    }
}

/// Read and parse the display's EDID. None if the firmware has none (no
/// display, or an emulator) or block 0 is invalid.
pub fn read() -> Option<Edid> {
    let block0 = read_block(0)?;
    if block0[..8] != HEADER {
        return None;
    }
    let mut edid = Edid {
        vendor: vendor(block0[8], block0[9]),
        product: u16::from_le_bytes([block0[10], block0[11]]),
        name: [0; 13],
        name_len: 0,
        v_range: None,
        max_clock_mhz: None,
        extensions: block0[126],
        modes: [None; MAX_MODES],
    };
    for at in [54, 72, 90, 108] {
        descriptor(&mut edid, &block0[at..at + 18]);
    }
    standard_timings(&mut edid, &block0[38..54]);
    established_timings(&mut edid, &block0[35..38]);
    for n in 1..=(block0[126] as u32).min(MAX_EXTENSIONS) {
        if let Some(ext) = read_block(n) {
            cea_extension(&mut edid, &ext);
        }
    }
    Some(edid)
}

fn read_block(n: u32) -> Option<[u8; 128]> {
    // header(2) + tag(3) + value 136 bytes (34 words) + end tag(1) = 40 words.
    let mut msg = Message([0u32; 40]);
    msg.0[2] = TAG_GET_EDID_BLOCK;
    msg.0[3] = 136;
    msg.0[4] = 0;
    msg.0[5] = n;
    if !mailbox::call(&mut msg) || msg.0[5] != n || msg.0[6] != 0 {
        return None;
    }
    let mut block = [0u8; 128];
    for (i, word) in msg.0[7..39].iter().enumerate() {
        block[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    Some(block)
}

/// Three-letter PNP vendor ID: three 5-bit letters, 1 = 'A'.
fn vendor(hi: u8, lo: u8) -> [u8; 3] {
    let v = u16::from_be_bytes([hi, lo]);
    let letter = |bits: u16| match (bits & 0x1f) as u8 {
        n @ 1..=26 => b'A' + n - 1,
        _ => b'?',
    };
    [letter(v >> 10), letter(v >> 5), letter(v)]
}

fn descriptor(edid: &mut Edid, d: &[u8]) {
    let clock = u16::from_le_bytes([d[0], d[1]]) as u32 * 10; // kHz
    if clock != 0 {
        if let Some(mode) = detailed(d, clock) {
            edid.push(mode);
        }
        return;
    }
    match d[3] {
        0xfc => {
            // Monitor name: up to 13 bytes, ends with 0x0a, padded with spaces.
            let text = &d[5..18];
            let len = text.iter().position(|&b| b == 0x0a).unwrap_or(13);
            let mut n = 0;
            for &b in &text[..len] {
                edid.name[n] = if b.is_ascii_graphic() || b == b' ' {
                    b
                } else {
                    b'?'
                };
                n += 1;
            }
            while n > 0 && edid.name[n - 1] == b' ' {
                n -= 1;
            }
            edid.name_len = n;
        }
        0xfd => {
            edid.v_range = Some((d[5], d[6]));
            edid.max_clock_mhz = Some(d[9] as u16 * 10);
        }
        _ => {}
    }
}

fn detailed(d: &[u8], clock_khz: u32) -> Option<Mode> {
    let h_active = d[2] as u32 | ((d[4] as u32 & 0xf0) << 4);
    let h_blank = d[3] as u32 | ((d[4] as u32 & 0x0f) << 8);
    let v_active = d[5] as u32 | ((d[7] as u32 & 0xf0) << 4);
    let v_blank = d[6] as u32 | ((d[7] as u32 & 0x0f) << 8);
    let interlaced = d[17] & 0x80 != 0;
    let total = (h_active + h_blank) * (v_active + v_blank);
    if h_active == 0 || v_active == 0 || total == 0 {
        return None;
    }
    let hz = (clock_khz as u64 * 1000 + total as u64 / 2) / total as u64;
    let (height, hz) = if interlaced {
        (v_active * 2, hz * 2)
    } else {
        (v_active, hz)
    };
    Some(Mode {
        width: h_active as u16,
        height: height as u16,
        hz: hz as u16,
        clock_khz,
        interlaced,
        source: Source::Detailed,
    })
}

fn standard_timings(edid: &mut Edid, bytes: &[u8]) {
    for pair in bytes.as_chunks::<2>().0 {
        if *pair == [0x01, 0x01] || pair[0] == 0 {
            continue;
        }
        let width = (pair[0] as u32 + 31) * 8;
        let height = match pair[1] >> 6 {
            0 => width * 10 / 16,
            1 => width * 3 / 4,
            2 => width * 4 / 5,
            _ => width * 9 / 16,
        };
        edid.push(Mode {
            width: width as u16,
            height: height as u16,
            hz: (pair[1] & 0x3f) as u16 + 60,
            clock_khz: 0,
            interlaced: false,
            source: Source::Standard,
        });
    }
}

/// Established timings I and II: (byte, bit) -> mode.
const ESTABLISHED: [(usize, u8, u16, u16, u16); 17] = [
    (0, 7, 720, 400, 70),
    (0, 6, 720, 400, 88),
    (0, 5, 640, 480, 60),
    (0, 4, 640, 480, 67),
    (0, 3, 640, 480, 72),
    (0, 2, 640, 480, 75),
    (0, 1, 800, 600, 56),
    (0, 0, 800, 600, 60),
    (1, 7, 800, 600, 72),
    (1, 6, 800, 600, 75),
    (1, 5, 832, 624, 75),
    (1, 4, 1024, 768, 87),
    (1, 3, 1024, 768, 60),
    (1, 2, 1024, 768, 70),
    (1, 1, 1024, 768, 75),
    (1, 0, 1280, 1024, 75),
    (2, 7, 1152, 870, 75),
];

fn established_timings(edid: &mut Edid, bytes: &[u8]) {
    for &(byte, bit, width, height, hz) in &ESTABLISHED {
        if bytes[byte] & (1 << bit) != 0 {
            edid.push(Mode {
                width,
                height,
                hz,
                clock_khz: 0,
                interlaced: width == 1024 && hz == 87,
                source: Source::Established,
            });
        }
    }
}

/// A few common CEA-861 VICs: (vic, width, height, hz, interlaced).
const VICS: [(u8, u16, u16, u16, bool); 12] = [
    (1, 640, 480, 60, false),
    (2, 720, 480, 60, false),
    (3, 720, 480, 60, false),
    (4, 1280, 720, 60, false),
    (5, 1920, 1080, 60, true),
    (16, 1920, 1080, 60, false),
    (17, 720, 576, 50, false),
    (18, 720, 576, 50, false),
    (19, 1280, 720, 50, false),
    (20, 1920, 1080, 50, true),
    (31, 1920, 1080, 50, false),
    (34, 1920, 1080, 30, false),
];

fn cea_extension(edid: &mut Edid, ext: &[u8; 128]) {
    if ext[0] != 0x02 {
        return;
    }
    let dtd_start = (ext[2] as usize).clamp(4, 127);
    // Data block collection: [4, dtd_start). Video data block = tag 2.
    let mut at = 4;
    while at < dtd_start {
        let tag = ext[at] >> 5;
        let len = (ext[at] & 0x1f) as usize;
        if at + 1 + len > dtd_start {
            break;
        }
        if tag == 2 {
            for &svd in &ext[at + 1..at + 1 + len] {
                let vic = svd & 0x7f;
                if let Some(&(_, w, h, hz, i)) = VICS.iter().find(|v| v.0 == vic) {
                    edid.push(Mode {
                        width: w,
                        height: h,
                        hz,
                        clock_khz: 0,
                        interlaced: i,
                        source: Source::Cea(vic),
                    });
                }
            }
        }
        at += 1 + len;
    }
    let mut at = dtd_start;
    while at + 18 <= 127 {
        let clock = u16::from_le_bytes([ext[at], ext[at + 1]]) as u32 * 10;
        if clock == 0 {
            break;
        }
        if let Some(mode) = detailed(&ext[at..at + 18], clock) {
            edid.push(mode);
        }
        at += 18;
    }
}
