//! Sample host output for measuring the terminal engine on the target
//! (memory per line, parsing speed) without a host: lines written into a
//! buffer the caller owns, so no heap is needed to make them.

/// A line of `cols` cells ending in CR LF, as `cat` of a text file sends
/// it: the line number, then printable ASCII. Every fourth line is
/// coloured (SGR 31..36, reset at the end), so the parser also sees
/// control sequences. Returns the bytes written to `out`, which must hold
/// `cols + 16` bytes; a shorter buffer gets a shorter line.
pub fn text_line(n: u32, cols: u16, out: &mut [u8]) -> usize {
    let mut w = Writer { out, len: 0 };
    let coloured = n % 4 == 0;
    if coloured {
        w.put(b"\x1b[3");
        w.put(&[b'1' + (n / 4 % 6) as u8]);
        w.put(b"m");
    }
    let mut digits = [0u8; 10];
    let mut i = digits.len();
    let mut v = n;
    loop {
        i -= 1;
        digits[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let number = &digits[i..];
    let width = usize::from(cols);
    w.put(&number[..number.len().min(width)]);
    for c in number.len()..width {
        // Cycle through the printable ASCII range, shifted per line.
        w.put(&[b' ' + ((c + (n % 95) as usize) % 95) as u8]);
    }
    if coloured {
        w.put(b"\x1b[m");
    }
    w.put(b"\r\n");
    w.len
}

/// Most combining marks a cell keeps (the engine's cap, see the brief).
pub const MARKS_PER_CELL: usize = 5;

/// A line of `cols` cells ending in CR LF where every cell is `e` with
/// [`MARKS_PER_CELL`] combining acute accents (U+0301): the most memory a
/// line of plain characters can take. Returns the bytes written to `out`,
/// which must hold `cols * 11 + 2` bytes; a shorter buffer gets a shorter
/// line.
pub fn combining_line(cols: u16, out: &mut [u8]) -> usize {
    let mut w = Writer { out, len: 0 };
    for _ in 0..cols {
        w.put(b"e");
        for _ in 0..MARKS_PER_CELL {
            w.put("\u{301}".as_bytes());
        }
    }
    w.put(b"\r\n");
    w.len
}

/// Appends whole pieces only: a piece that does not fit is left out.
struct Writer<'a> {
    out: &'a mut [u8],
    len: usize,
}

impl Writer<'_> {
    fn put(&mut self, bytes: &[u8]) {
        if let Some(dst) = self.out.get_mut(self.len..self.len + bytes.len()) {
            dst.copy_from_slice(bytes);
            self.len += bytes.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_line_has_number_and_width() {
        let mut buf = [0u8; 32];
        let n = text_line(7, 10, &mut buf);
        assert_eq!(&buf[..n], b"7()*+,-./0\r\n");
    }

    #[test]
    fn every_fourth_line_is_coloured() {
        let mut buf = [0u8; 32];
        let n = text_line(12, 4, &mut buf);
        assert_eq!(&buf[..n], b"\x1b[34m12./\x1b[m\r\n");
        let n = text_line(0, 3, &mut buf);
        assert_eq!(&buf[..n], b"\x1b[31m0!\"\x1b[m\r\n");
    }

    #[test]
    fn long_number_is_cut_to_the_width() {
        let mut buf = [0u8; 32];
        let n = text_line(123_457, 3, &mut buf);
        assert_eq!(&buf[..n], b"123\r\n");
    }

    #[test]
    fn line_fits_the_documented_buffer() {
        let mut buf = [0u8; 128 + 16];
        let n = text_line(u32::MAX - 3, 128, &mut buf);
        assert!(buf[..n].ends_with(b"\x1b[m\r\n"));
        assert_eq!(n, 5 + 128 + 3 + 2);
    }

    #[test]
    fn combining_line_has_five_marks_per_cell() {
        let mut buf = [0u8; 2 * 11 + 2];
        let n = combining_line(2, &mut buf);
        assert_eq!(n, buf.len());
        let s = core::str::from_utf8(&buf[..n]).unwrap();
        assert_eq!(s.matches('e').count(), 2);
        assert_eq!(s.matches('\u{301}').count(), 10);
        assert!(s.ends_with("\r\n"));
    }

    #[test]
    fn short_buffer_gets_whole_pieces_only() {
        let mut buf = [0u8; 13];
        // The second 'e' fits, its first mark does not.
        let n = combining_line(2, &mut buf);
        assert_eq!(n, 12);
        assert!(core::str::from_utf8(&buf[..n]).is_ok());
    }
}
