//! Bitmap fonts: a BDF reader and a compact packed format.
//!
//! BDF is the Glyph Bitmap Distribution Format (Adobe, version 2.1), a plain
//! text format. The reader here needs no allocation, so it runs on the
//! device too (fonts from the SD card, later). It accepts fixed-cell fonts
//! only: every glyph must have the font's bounding box, at most 32 pixels
//! wide and 64 high.
//!
//! The packed format ([`PackedFont`]) is what the renderer uses: a sorted
//! code point table for binary search, then one bitmap per glyph.

/// Largest supported glyph cell.
pub const MAX_WIDTH: u32 = 32;
/// The height that goes with [`MAX_WIDTH`].
pub const MAX_HEIGHT: u32 = 64;

/// Why a font file cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BdfError {
    /// Missing or malformed `FONTBOUNDINGBOX`.
    BoundingBox,
    /// Cell larger than MAX_WIDTH x MAX_HEIGHT.
    TooLarge,
    /// A glyph's `BBX` differs from the font bounding box.
    NotFixedCell,
    /// Bad `ENCODING`, `BITMAP` row or missing `ENDCHAR`.
    Glyph,
}

/// Read a fixed-cell BDF font. Calls `on_glyph(code_point, rows)` for each
/// glyph with a Unicode code point; `rows[y]` holds row `y`, leftmost pixel
/// in bit `width - 1`. Glyphs without an encoding (`ENCODING -1`) are
/// skipped. Returns the cell size (width, height).
pub fn read_bdf(src: &str, mut on_glyph: impl FnMut(u32, &[u32])) -> Result<(u32, u32), BdfError> {
    let mut cell: Option<(u32, u32)> = None;
    let mut lines = src.lines();
    let mut rows = [0u32; MAX_HEIGHT as usize];

    while let Some(line) = lines.next() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("FONTBOUNDINGBOX") => {
                let w = parse_u32(words.next()).ok_or(BdfError::BoundingBox)?;
                let h = parse_u32(words.next()).ok_or(BdfError::BoundingBox)?;
                if w == 0 || h == 0 {
                    return Err(BdfError::BoundingBox);
                }
                if w > MAX_WIDTH || h > MAX_HEIGHT {
                    return Err(BdfError::TooLarge);
                }
                cell = Some((w, h));
            }
            Some("STARTCHAR") => {
                let (w, h) = cell.ok_or(BdfError::BoundingBox)?;
                let mut code: Option<u32> = None;
                let mut row_count = 0usize;
                let mut in_bitmap = false;
                let mut ended = false;
                for line in lines.by_ref() {
                    let mut words = line.split_ascii_whitespace();
                    let keyword = words.next();
                    if in_bitmap {
                        if keyword == Some("ENDCHAR") {
                            ended = true;
                            break;
                        }
                        let hex = keyword.ok_or(BdfError::Glyph)?;
                        if row_count >= h as usize || hex.len() > 8 {
                            return Err(BdfError::Glyph);
                        }
                        let bits = u32::from_str_radix(hex, 16).map_err(|_| BdfError::Glyph)?;
                        // A row is padded to whole bytes: drop the padding.
                        let padded = hex.len() as u32 * 4;
                        if padded < w {
                            return Err(BdfError::Glyph);
                        }
                        rows[row_count] = bits >> (padded - w);
                        row_count += 1;
                        continue;
                    }
                    match keyword {
                        Some("ENCODING") => {
                            // Negative = no standard encoding: skip glyph.
                            code = words.next().and_then(|s| s.parse::<u32>().ok());
                        }
                        Some("BBX") => {
                            let bw = parse_u32(words.next());
                            let bh = parse_u32(words.next());
                            if bw != Some(w) || bh != Some(h) {
                                return Err(BdfError::NotFixedCell);
                            }
                        }
                        Some("BITMAP") => in_bitmap = true,
                        Some("ENDCHAR") => {
                            ended = true;
                            break;
                        }
                        _ => {}
                    }
                }
                if !ended || row_count != h as usize {
                    return Err(BdfError::Glyph);
                }
                if let Some(code) = code {
                    on_glyph(code, &rows[..row_count]);
                }
            }
            _ => {}
        }
    }
    cell.ok_or(BdfError::BoundingBox)
}

fn parse_u32(word: Option<&str>) -> Option<u32> {
    word?.parse().ok()
}

const MAGIC: &[u8; 4] = b"VTSF";
const HEADER_LEN: usize = 12;

/// A packed fixed-cell font, borrowed from static or loaded bytes.
///
/// Layout (little endian): `"VTSF"`, u16 width, u16 height, u32 glyph
/// count, then `count` u32 code points in ascending order, then `count`
/// bitmaps of `height * bytes_per_row` bytes, rows top to bottom, leftmost
/// pixel in the most significant bit of the first byte.
#[derive(Clone, Copy)]
pub struct PackedFont<'a> {
    width: u32,
    height: u32,
    count: usize,
    codes: &'a [u8],
    bitmaps: &'a [u8],
}

impl<'a> PackedFont<'a> {
    /// Check the header and sizes. Returns None for malformed data.
    pub fn new(data: &'a [u8]) -> Option<Self> {
        if data.len() < HEADER_LEN || &data[..4] != MAGIC {
            return None;
        }
        let width = u32::from(u16::from_le_bytes([data[4], data[5]]));
        let height = u32::from(u16::from_le_bytes([data[6], data[7]]));
        let count = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
        if width == 0 || width > MAX_WIDTH || height == 0 || height > MAX_HEIGHT {
            return None;
        }
        let codes_len = count.checked_mul(4)?;
        let glyph_len = (height * width.div_ceil(8)) as usize;
        let bitmaps_len = count.checked_mul(glyph_len)?;
        let rest = &data[HEADER_LEN..];
        if rest.len() != codes_len.checked_add(bitmaps_len)? {
            return None;
        }
        let (codes, bitmaps) = rest.split_at(codes_len);
        Some(PackedFont {
            width,
            height,
            count,
            codes,
            bitmaps,
        })
    }

    /// Width of a glyph in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height of a glyph in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Bytes from one row of a bitmap to the next.
    pub fn bytes_per_row(&self) -> usize {
        self.width.div_ceil(8) as usize
    }

    /// The bitmap of `ch`, or None if the font has no such glyph.
    pub fn glyph(&self, ch: char) -> Option<&'a [u8]> {
        let wanted = ch as u32;
        let (mut lo, mut hi) = (0usize, self.count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let at = mid * 4;
            let code = u32::from_le_bytes([
                self.codes[at],
                self.codes[at + 1],
                self.codes[at + 2],
                self.codes[at + 3],
            ]);
            if code == wanted {
                let len = self.height as usize * self.bytes_per_row();
                return Some(&self.bitmaps[mid * len..(mid + 1) * len]);
            }
            if code < wanted {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        None
    }

    /// Like [`glyph`](Self::glyph), falling back to U+FFFD, then '?'.
    pub fn glyph_or_replacement(&self, ch: char) -> Option<&'a [u8]> {
        self.glyph(ch)
            .or_else(|| self.glyph('\u{fffd}'))
            .or_else(|| self.glyph('?'))
    }
}

/// Build a packed font from a BDF file (host side: build scripts, tools).
#[cfg(any(feature = "pack", test))]
pub fn pack_bdf(src: &str) -> Result<alloc::vec::Vec<u8>, BdfError> {
    use alloc::vec::Vec;

    let mut glyphs: Vec<(u32, Vec<u32>)> = Vec::new();
    let (width, height) = read_bdf(src, |code, rows| glyphs.push((code, rows.to_vec())))?;
    glyphs.sort_by_key(|g| g.0);
    glyphs.dedup_by_key(|g| g.0);

    let row_bytes = width.div_ceil(8) as usize;
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(width as u16).to_le_bytes());
    out.extend_from_slice(&(height as u16).to_le_bytes());
    out.extend_from_slice(&(glyphs.len() as u32).to_le_bytes());
    for (code, _) in &glyphs {
        out.extend_from_slice(&code.to_le_bytes());
    }
    for (_, rows) in &glyphs {
        for &row in rows {
            // Left-align the row in row_bytes * 8 bits, most significant first.
            let aligned = row << (row_bytes as u32 * 8 - width);
            out.extend_from_slice(&aligned.to_be_bytes()[4 - row_bytes..]);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "STARTFONT 2.1
FONTBOUNDINGBOX 4 3 0 0
CHARS 2
STARTCHAR B
ENCODING 66
BBX 4 3 0 0
BITMAP
F0
90
F0
ENDCHAR
STARTCHAR A
ENCODING 65
BBX 4 3 0 0
BITMAP
60
F0
90
ENDCHAR
STARTCHAR unencoded
ENCODING -1
BBX 4 3 0 0
BITMAP
00
00
00
ENDCHAR
ENDFONT
";

    #[test]
    fn reads_rows_without_padding() {
        let mut seen = alloc::vec::Vec::new();
        let size = read_bdf(SAMPLE, |c, rows| seen.push((c, rows.to_vec()))).unwrap();
        assert_eq!(size, (4, 3));
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1], (65, alloc::vec![0b0110, 0b1111, 0b1001]));
    }

    #[test]
    fn packs_sorted_and_looks_up() {
        let data = pack_bdf(SAMPLE).unwrap();
        let font = PackedFont::new(&data).unwrap();
        assert_eq!((font.width(), font.height()), (4, 3));
        assert_eq!(font.glyph('A'), Some(&[0x60, 0xf0, 0x90][..]));
        assert_eq!(font.glyph('B'), Some(&[0xf0, 0x90, 0xf0][..]));
        assert_eq!(font.glyph('C'), None);
        assert_eq!(font.glyph_or_replacement('C'), None);
    }

    #[test]
    fn rejects_variable_cells() {
        let bad = SAMPLE.replacen("BBX 4 3 0 0", "BBX 3 3 0 0", 1);
        assert_eq!(read_bdf(&bad, |_, _| {}), Err(BdfError::NotFixedCell));
    }

    #[test]
    fn rejects_truncated_packed_data() {
        let data = pack_bdf(SAMPLE).unwrap();
        assert!(PackedFont::new(&data[..data.len() - 1]).is_none());
    }
}
