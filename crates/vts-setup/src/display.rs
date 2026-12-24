//! The display mode in the firmware's `config.txt`.
//!
//! Only the four lines that choose the mode are changed, and only where they count for every
//! board: before the first section and in `[all]`. All else in the file stays as it is.

use alloc::vec::Vec;

/// In the root of the SD card.
pub const FILE: &str = "config.txt";

/// What the firmware is asked to do with the display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// No lines: the firmware asks the display (EDID). So is `boot/config.txt`.
    Auto,
    /// 1536x2048 at 30 Hz, for the 9.7" panel. The timing is explained in `boot/config.txt`.
    Native,
    /// 768x1024 at 60 Hz.
    Half,
}

const KEYS: [&str; 4] = ["hdmi_timings", "hdmi_cvt", "hdmi_group", "hdmi_mode"];

type Lines = &'static [(&'static str, &'static str)];

impl Mode {
    /// In the order in which the menu offers them.
    pub const ALL: [Mode; 3] = [Mode::Auto, Mode::Native, Mode::Half];

    fn lines(self) -> Lines {
        match self {
            Mode::Auto => &[],
            Mode::Native => &[
                (
                    "hdmi_timings",
                    "1536 0 48 32 80 2048 0 126 4 70 0 0 0 30 0 114378240 1",
                ),
                ("hdmi_group", "2"),
                ("hdmi_mode", "87"),
            ],
            Mode::Half => &[
                ("hdmi_cvt", "768 1024 60 1 0 0 1"),
                ("hdmi_group", "2"),
                ("hdmi_mode", "87"),
            ],
        }
    }

    /// The mode that the file asks for. `None`: another one than these.
    pub fn of(file: &[u8]) -> Option<Mode> {
        let mut found = [None; KEYS.len()];
        for line in lines(file) {
            if let Kind::Display(key, value) = line.kind {
                // The last one counts.
                found[key] = Some(value);
            }
        }
        Mode::ALL.into_iter().find(|mode| {
            KEYS.iter().zip(&found).all(|(key, found)| {
                let wanted = mode.lines().iter().find(|(k, _)| k == key);
                match (wanted, found) {
                    (Some((_, wanted)), Some(found)) => {
                        wanted.split(' ').eq(found.split_ascii_whitespace())
                    }
                    (None, None) => true,
                    _ => false,
                }
            })
        })
    }

    /// The file with this mode in it.
    pub fn put(self, file: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(file.len() + 128);
        // In place of the old lines, or else before the first section.
        let at = lines(file)
            .position(|l| matches!(l.kind, Kind::Display(..)))
            .or_else(|| lines(file).position(|l| matches!(l.kind, Kind::Section)));
        for (i, line) in lines(file).enumerate() {
            if Some(i) == at {
                self.write(&mut out, file);
            }
            if !matches!(line.kind, Kind::Display(..)) {
                out.extend_from_slice(line.bytes);
            }
        }
        if at.is_none() {
            if !out.is_empty() && !out.ends_with(b"\n") {
                out.extend_from_slice(end_of_line(file));
            }
            self.write(&mut out, file);
        }
        out
    }

    fn write(self, out: &mut Vec<u8>, file: &[u8]) {
        for (key, value) in self.lines() {
            out.extend_from_slice(key.as_bytes());
            out.push(b'=');
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(end_of_line(file));
        }
    }
}

/// As the file has it: it may come from Windows.
fn end_of_line(file: &[u8]) -> &'static [u8] {
    let first = file.split_inclusive(|b| *b == b'\n').next();
    match first {
        Some(line) if line.ends_with(b"\r\n") => b"\r\n",
        _ => b"\n",
    }
}

enum Kind<'a> {
    /// Index in [`KEYS`], and the value.
    Display(usize, &'a str),
    Section,
    Other,
}

struct Line<'a> {
    /// With its end.
    bytes: &'a [u8],
    kind: Kind<'a>,
}

fn lines(file: &[u8]) -> impl Iterator<Item = Line<'_>> {
    let mut for_all = true;
    file.split_inclusive(|b| *b == b'\n').map(move |bytes| {
        // Comments can be in any encoding; the lines meant here are ASCII.
        let text = core::str::from_utf8(bytes).unwrap_or_default().trim();
        let kind = if text.starts_with('[') {
            for_all = text.eq_ignore_ascii_case("[all]");
            Kind::Section
        } else {
            let pair = text.split_once('=').filter(|_| for_all);
            pair.and_then(|(key, value)| {
                let key = KEYS.iter().position(|k| *k == key.trim())?;
                Some(Kind::Display(key, value.trim()))
            })
            .unwrap_or(Kind::Other)
        };
        Line { bytes, kind }
    })
}
