//! Display identification (EDID 1.3/1.4 base block and CEA-861 extension).
//! What a display says about itself may be damaged or nonsense.
//!
//! Structure per the VESA EDID 1.4 layout: header at 0..8, vendor 8..10,
//! established timings 35..38, standard timings 38..54, four 18-byte
//! descriptors at 54, 72, 90, 108, extension count at 126.
// The data come from outside: no index or number without a check, or a reason.
#![cfg_attr(
    not(test),
    warn(clippy::cast_possible_truncation, clippy::indexing_slicing)
)]

/// The base block and each extension have this size.
pub const BLOCK: usize = 128;

const HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
const MAX_MODES: usize = 40;
const MAX_EXTENSIONS: u32 = 3;

/// Which part of the EDID a mode is from.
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

/// A picture size that the display knows.
#[derive(Clone, Copy, Debug)]
pub struct Mode {
    /// In pixels.
    pub width: u16,
    /// In pixels.
    pub height: u16,
    /// The refresh rate.
    pub hz: u16,
    /// Pixel clock in kHz, 0 if not given.
    pub clock_khz: u32,
    /// Each picture has only every other line.
    pub interlaced: bool,
    /// Where it is from.
    pub source: Source,
}

/// What a display says about itself.
pub struct Edid {
    /// The maker's three letters.
    pub vendor: [u8; 3],
    /// The maker's number for the model.
    pub product: u16,
    /// The model's name, of which [`name_len`](Self::name_len) bytes count.
    pub name: [u8; 13],
    /// Length of the name.
    pub name_len: usize,
    /// From the range-limits descriptor: vertical Hz and max pixel clock MHz.
    pub v_range: Option<(u8, u8)>,
    /// The highest pixel clock in MHz, if it is given.
    pub max_clock_mhz: Option<u16>,
    /// How many blocks follow the first one, as that says.
    pub extensions: u8,
    /// The modes, without duplicates.
    pub modes: [Option<Mode>; MAX_MODES],
}

impl Edid {
    /// The model's name, `?` if it cannot be shown.
    pub fn name(&self) -> &str {
        let name = self.name.get(..self.name_len).unwrap_or(b"?");
        core::str::from_utf8(name).unwrap_or("?")
    }

    /// The maker's three letters.
    pub fn vendor(&self) -> &str {
        core::str::from_utf8(&self.vendor).unwrap_or("???")
    }

    /// The modes, in the order in which they were found.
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

/// Read an EDID; `block` gets block `n` of it. None if the display has none or block 0 is
/// not one.
pub fn read(mut block: impl FnMut(u32) -> Option<[u8; BLOCK]>) -> Option<Edid> {
    let block0 = block(0)?;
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
    for d in block0[54..126].as_chunks().0 {
        descriptor(&mut edid, d);
    }
    standard_timings(&mut edid, &block0[38..54]);
    established_timings(&mut edid, &block0[35..38]);
    for n in 1..=u32::from(block0[126]).min(MAX_EXTENSIONS) {
        if let Some(ext) = block(n) {
            cea_extension(&mut edid, &ext);
        }
    }
    Some(edid)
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

fn descriptor(edid: &mut Edid, d: &[u8; 18]) {
    let clock = u32::from(u16::from_le_bytes([d[0], d[1]])) * 10; // kHz
    if clock != 0 {
        if let Some(mode) = detailed(d, clock) {
            edid.push(mode);
        }
        return;
    }
    match d[3] {
        0xfc => {
            // Monitor name: up to 13 bytes, ends with 0x0a, padded with spaces.
            let text = d[5..18].split(|&b| b == 0x0a).next().unwrap_or(&[]);
            for (to, &b) in edid.name.iter_mut().zip(text) {
                *to = if b.is_ascii_graphic() || b == b' ' {
                    b
                } else {
                    b'?'
                };
            }
            edid.name_len = text.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
        }
        0xfd => {
            edid.v_range = Some((d[5], d[6]));
            edid.max_clock_mhz = Some(u16::from(d[9]) * 10);
        }
        _ => {}
    }
}

fn detailed(d: &[u8; 18], clock_khz: u32) -> Option<Mode> {
    let h_active = u32::from(d[2]) | ((u32::from(d[4]) & 0xf0) << 4);
    let h_blank = u32::from(d[3]) | ((u32::from(d[4]) & 0x0f) << 8);
    let v_active = u32::from(d[5]) | ((u32::from(d[7]) & 0xf0) << 4);
    let v_blank = u32::from(d[6]) | ((u32::from(d[7]) & 0x0f) << 8);
    let interlaced = d[17] & 0x80 != 0;
    let total = (h_active + h_blank) * (v_active + v_blank);
    if h_active == 0 || v_active == 0 || total == 0 {
        return None;
    }
    let hz = (u64::from(clock_khz) * 1000 + u64::from(total) / 2) / u64::from(total);
    // Interlaced: the lines and the rate are those of a field, half a picture. The rate stays,
    // as in the names of these modes (1080i at 50 Hz).
    let height = if interlaced { v_active * 2 } else { v_active };
    Some(Mode {
        width: u16::try_from(h_active).ok()?,
        height: u16::try_from(height).ok()?,
        // No display is that fast.
        hz: u16::try_from(hz).ok()?,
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
        let width = (u16::from(pair[0]) + 31) * 8;
        let height = match pair[1] >> 6 {
            0 => width * 10 / 16,
            1 => width * 3 / 4,
            2 => width * 4 / 5,
            _ => width * 9 / 16,
        };
        edid.push(Mode {
            width,
            height,
            hz: u16::from(pair[1] & 0x3f) + 60,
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
        if bytes.get(byte).is_some_and(|b| b & (1 << bit) != 0) {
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

fn cea_extension(edid: &mut Edid, ext: &[u8; BLOCK]) {
    if ext[0] != 0x02 {
        return;
    }
    let dtd_start = (ext[2] as usize).clamp(4, 127);
    // Data block collection: [4, dtd_start). Video data block = tag 2.
    let mut blocks = ext.get(4..dtd_start).unwrap_or(&[]);
    while let Some((&first, rest)) = blocks.split_first() {
        let Some((block, next)) = rest.split_at_checked((first & 0x1f).into()) else {
            break;
        };
        if first >> 5 == 2 {
            for &svd in block {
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
        blocks = next;
    }
    for d in ext.get(dtd_start..127).unwrap_or(&[]).as_chunks().0 {
        let clock = u32::from(u16::from_le_bytes([d[0], d[1]])) * 10;
        if clock == 0 {
            break;
        }
        if let Some(mode) = detailed(d, clock) {
            edid.push(mode);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// 1920x1080 at 60 Hz: 148.5 MHz, 2200 x 1125 with the blanking.
    const FULL_HD: [u8; 18] = [
        0x02, 0x3a, 0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c, 0x45, 0, 0, 0, 0, 0, 0, 0x1e,
    ];
    /// The same at 50 Hz, as two halves of 540 lines: 74.25 MHz, 2640 x 562.
    const HALVES: [u8; 18] = [
        0x01, 0x1d, 0x80, 0xd0, 0x72, 0x1c, 0x16, 0x20, 0x10, 0x2c, 0x25, 0, 0, 0, 0, 0, 0, 0x9e,
    ];

    /// A display with one extension.
    fn display() -> [[u8; BLOCK]; 2] {
        let mut base = [0; BLOCK];
        base[..8].copy_from_slice(&HEADER);
        // "ABC": 1, 2 and 3 in five bits each.
        base[8..12].copy_from_slice(&[0x04, 0x43, 0x34, 0x12]);
        base[35] = 1 << 5; // 640x480 at 60 Hz
        base[38..54].fill(1);
        base[38..40].copy_from_slice(&[0x81, 0x80]); // 1280x1024 at 60 Hz
        base[54..72].copy_from_slice(&FULL_HD);
        base[72..90].copy_from_slice(b"\0\0\0\xfc\0Test one  \n  ");
        base[90..108].copy_from_slice(b"\0\0\0\xfd\0\x32\x4b\x1e\x53\x11\0\n      ");
        base[126] = 1;
        let mut more = [0; BLOCK];
        // Video data: 720p at 60 Hz (the preferred one) and 1080p at 60 Hz, which is known.
        more[..7].copy_from_slice(&[2, 3, 7, 0, 0x42, 0x84, 16]);
        more[7..25].copy_from_slice(&HALVES);
        [base, more]
    }

    fn of(blocks: &[[u8; BLOCK]]) -> Option<Edid> {
        read(|n| blocks.get(n as usize).copied())
    }

    #[test]
    fn a_display() {
        let e = of(&display()).unwrap();
        assert_eq!(
            (e.vendor(), e.product, e.name()),
            ("ABC", 0x1234, "Test one")
        );
        assert_eq!((e.v_range, e.max_clock_mhz), (Some((50, 75)), Some(170)));
        let modes: Vec<_> = e
            .modes()
            .map(|m| (m.width, m.height, m.hz, m.interlaced, m.clock_khz, m.source))
            .collect();
        assert_eq!(
            modes,
            [
                (1920, 1080, 60, false, 148_500, Source::Detailed),
                (1280, 1024, 60, false, 0, Source::Standard),
                (640, 480, 60, false, 0, Source::Established),
                (1280, 720, 60, false, 0, Source::Cea(4)),
                (1920, 1080, 50, true, 74_250, Source::Detailed),
            ]
        );
    }

    #[test]
    fn no_display() {
        assert!(of(&[]).is_none());
        assert!(of(&[[0; BLOCK]]).is_none());
        // An extension that cannot be read.
        assert_eq!(of(&display()[..1]).unwrap().modes().count(), 3);
    }

    #[test]
    fn an_impossible_rate_is_no_mode() {
        let mut blocks = display();
        // One dot, one line, no blanking.
        blocks[0][56..62].copy_from_slice(&[1, 0, 0, 1, 0, 0]);
        assert_eq!(of(&blocks).unwrap().modes().next().unwrap().width, 1280);
    }

    /// Whatever a display says: no panic, and nothing that could not be shown.
    #[test]
    fn damaged_answers() {
        let mut state = 0x1176u64;
        let mut random = move |end: usize| {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            (state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as usize % end
        };
        let (mut most, mut names) = (0, 0);
        for _ in 0..100_000 {
            let mut blocks = display().to_vec();
            blocks.push(blocks[1]);
            blocks.push(blocks[1]);
            blocks[0][126] = random(6) as u8;
            // From a few bytes to all of it.
            for _ in 0..[1, 10, 100, 2000][random(4)] {
                let (block, at) = (random(4), random(BLOCK));
                if (block, at / 8) != (0, 0) && (at, block) != (0, 1) {
                    blocks[block][at] = random(256) as u8;
                }
            }
            blocks.truncate(1 + random(4));
            let e = of(&blocks).unwrap();
            assert!(
                e.vendor()
                    .bytes()
                    .all(|b| b == b'?' || b.is_ascii_uppercase())
            );
            assert!(e.name().bytes().all(|b| b == b' ' || b.is_ascii_graphic()));
            assert!(!e.name().ends_with(' '));
            let modes: Vec<_> = e
                .modes()
                .map(|m| (m.width, m.height, m.hz, m.interlaced))
                .collect();
            assert!(modes.iter().all(|m| m.0 > 0 && m.1 > 0));
            for (i, m) in modes.iter().enumerate() {
                assert!(!modes[..i].contains(m), "twice: {m:?}");
            }
            most = most.max(modes.len());
            names += usize::from(e.name() != "Test one");
        }
        assert!(most > 25 && names > 10_000, "{most} {names}");
    }
}
