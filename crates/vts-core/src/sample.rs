//! Sample host output for measuring the terminal engine on the target
//! (memory per line, parsing speed) without a host: lines written into a
//! buffer the caller owns, so no heap is needed to make them. Also the
//! demo page the kernel's main loop shows until there is a host.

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

/// Text in the scripts and symbols of the built-in font, one line each.
pub const SAMPLES: [&str; 7] = [
    "The quick brown fox jumps over the lazy dog. 0123456789 !@#$%^&*()[]{}",
    "Zażółć gęślą jaźń. ZAŻÓŁĆ GĘŚLĄ JAŹŃ.",
    "Жебракують філософи при ґанку церкви в Гадячі, ще й шатро їхнє п’яне знаємо.",
    "Ξεσκεπάζω την ψυχοφθόρα βδελυγμία.",
    "┌────────┬────────┐  ░░▒▒▓▓██  ←↑→↓  •·°±×÷",
    "│ VT220  │ kitty  │  il1I| O0o  rn m  ,.;:",
    "└────────┴────────┘  $ ssh user@host  ~/src/vts1176",
];

/// Rows the demo page uses, from the top. The rest of the screen is free.
pub const DEMO_PAGE_ROWS: u16 = 24;

/// A screen that shows what the renderer draws: attributes, the 16 and
/// 256 colours, a direct-colour ramp, the font's scripts and the cursor.
/// Clears the screen and homes the cursor first; ends with the cursor
/// blinking after a prompt. Passed to `emit` piece by piece, so it needs
/// no buffer. `cols` sets how many colours fit on a row.
pub fn demo_page(cols: u16, emit: &mut dyn FnMut(&[u8])) {
    let mut out = Out(emit);
    out.put("\x1b[H\x1b[2J\x1b[1mVTS1176\x1b[m main loop demo: no host yet, this page is fed to the terminal engine\r\n\r\n");
    out.put(
        "normal \x1b[1mbold\x1b[m \x1b[2mfaint\x1b[m \x1b[3mitalic\x1b[m \x1b[4munderline\x1b[m ",
    );
    out.put("\x1b[4:2mdouble\x1b[m \x1b[4:3mcurly\x1b[m \x1b[9mstrike\x1b[m \x1b[5mblink\x1b[m ");
    out.put("\x1b[7minverse\x1b[m \x1b[1;4;5;31mall at once\x1b[m\r\n\r\n");
    // The 16 colours as foreground and as background.
    for bg in [false, true] {
        for i in 0..16u8 {
            out.put(if bg { "\x1b[48;5;" } else { "\x1b[38;5;" });
            out.num(i);
            out.put(if bg { "m   " } else { "m## " });
        }
        out.put("\x1b[m\r\n");
    }
    out.put("\r\n");
    // 256 colours, two cells each, as many per row as fit.
    let per_row = (usize::from(cols) / 2).clamp(1, 64);
    for i in 0..=255u8 {
        out.put("\x1b[48;5;");
        out.num(i);
        out.put("m  ");
        if (usize::from(i) + 1) % per_row == 0 || i == 255 {
            out.put("\x1b[m\r\n");
        }
    }
    out.put("\r\n");
    // A grey and a red ramp in direct colour.
    for red in [false, true] {
        let n = usize::from(cols).min(64);
        for k in 0..n {
            let v = (k * 255 / n.saturating_sub(1).max(1)) as u8;
            out.put("\x1b[48;2;");
            out.num(v);
            out.put(";");
            out.num(if red { 0 } else { v });
            out.put(";");
            out.num(if red { 0 } else { v });
            out.put("m ");
        }
        out.put("\x1b[m\r\n");
    }
    out.put("\r\n");
    for line in SAMPLES {
        out.put(line);
        out.put("\r\n");
    }
    out.put("\r\nThe cursor is a blinking block, as on the VT220: $ ");
}

/// Passes text and numbers to an `emit` callback.
struct Out<'a>(&'a mut dyn FnMut(&[u8]));

impl Out<'_> {
    fn put(&mut self, s: &str) {
        (self.0)(s.as_bytes());
    }

    fn num(&mut self, n: u8) {
        let mut buf = [0u8; 3];
        (self.0)(decimal(n, &mut buf));
    }
}

/// `n` in decimal, in `buf`.
fn decimal(n: u8, buf: &mut [u8; 3]) -> &[u8] {
    let digits = [n / 100, n / 10 % 10, n % 10];
    let skip = if n >= 100 {
        0
    } else if n >= 10 {
        1
    } else {
        2
    };
    for (b, d) in buf.iter_mut().zip(digits) {
        *b = b'0' + d;
    }
    &buf[skip..]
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

    #[test]
    fn decimal_numbers() {
        let mut buf = [0u8; 3];
        assert_eq!(decimal(0, &mut buf), b"0");
        assert_eq!(decimal(42, &mut buf), b"42");
        assert_eq!(decimal(255, &mut buf), b"255");
    }

    #[test]
    fn demo_page_starts_clean_and_has_every_colour() {
        let mut page = alloc::vec::Vec::new();
        demo_page(128, &mut |b| page.extend_from_slice(b));
        let text = core::str::from_utf8(&page).unwrap();
        assert!(text.starts_with("\x1b[H\x1b[2J"));
        for i in 0..=255 {
            assert!(
                text.contains(&alloc::format!("\x1b[48;5;{i}m  ")),
                "colour {i}"
            );
        }
        assert!(text.contains("\x1b[48;2;255;0;0m"));
        let lines = text.matches("\r\n").count();
        assert!(lines < usize::from(DEMO_PAGE_ROWS), "{lines} lines");
    }
}
