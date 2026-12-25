//! HID mice: where buttons, movement and the wheel are in a report.
//!
//! The boot protocol (HID 1.11, appendix B.2) has three buttons and the movement, but no wheel.
//! So the device's report descriptor (6.2.2) is read, too, and if a mouse is found in it, the
//! mouse sends its own reports instead.

use vts_core::mouse::MouseEvent;

/// Buttons that are used; the others are ignored.
const BUTTONS: u8 = 5;
/// Fields of one input item that are looked at. Mice have the buttons in one item and two or
/// three axes in another.
const FIELDS: usize = 16;
/// Reports with a number of their own in one descriptor.
const REPORTS: usize = 8;
/// Saved states (Push).
const STACK: usize = 4;

const PAGE_DESKTOP: u32 = 1;
const PAGE_BUTTON: u32 = 9;
const X: u32 = PAGE_DESKTOP << 16 | 0x30;
const Y: u32 = PAGE_DESKTOP << 16 | 0x31;
const WHEEL: u32 = PAGE_DESKTOP << 16 | 0x38;

/// Some bits of a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Field {
    /// The first one; the lowest bit of the first byte is 0.
    at: u32,
    bits: u32,
}

impl Field {
    /// Bits that are behind the end of the report are 0.
    fn unsigned(self, report: &[u8]) -> u32 {
        let bit = |i: u32| {
            let byte = usize::try_from(i / 8).ok().and_then(|n| report.get(n));
            byte.is_some_and(|b| b >> (i % 8) & 1 != 0)
        };
        (0..self.bits.min(32))
            .filter(|&i| bit(self.at.saturating_add(i)))
            .fold(0, |value, i| value | 1 << i)
    }

    fn signed(self, report: &[u8]) -> i16 {
        let unused = 32 - self.bits.clamp(1, 32);
        let value = (self.unsigned(report) << unused).cast_signed() >> unused;
        i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
    }
}

/// What a mouse's reports look like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseReport {
    /// The number of the report, its first byte, if the device's reports have one.
    id: Option<u8>,
    /// One bit for each.
    buttons: Field,
    x: Field,
    y: Field,
    wheel: Option<Field>,
}

impl MouseReport {
    /// The boot protocol's.
    pub const BOOT: MouseReport = MouseReport {
        id: None,
        buttons: Field { at: 0, bits: 3 },
        x: Field { at: 8, bits: 8 },
        y: Field { at: 16, bits: 8 },
        wheel: None,
    };

    /// Find the mouse in a report descriptor. `None`: there is none, or not one that moves by
    /// steps (a tablet says where it is).
    pub fn from_descriptor(descriptor: &[u8]) -> Option<MouseReport> {
        let mut parser = Parser::default();
        for item in items(descriptor) {
            parser.item(item);
        }
        let (x, y) = (parser.x?, parser.y?);
        // All from the same report.
        let of_x = |(id, field): (u8, Field)| (id == x.0).then_some(field);
        Some(MouseReport {
            id: parser.has_ids.then_some(x.0),
            buttons: parser
                .buttons
                .and_then(of_x)
                .unwrap_or(Field { at: 0, bits: 0 }),
            x: x.1,
            y: of_x(y)?,
            wheel: parser.wheel.and_then(of_x),
        })
    }

    /// What a report says. `None`: it is not one of the mouse.
    pub fn read(&self, report: &[u8]) -> Option<MouseEvent> {
        let report = match self.id {
            None => report,
            Some(id) => report.strip_prefix(&[id])?,
        };
        if report.is_empty() {
            return None;
        }
        #[expect(clippy::cast_possible_truncation, reason = "BUTTONS bits")]
        let buttons = self.buttons.unsigned(report) as u8;
        Some(MouseEvent {
            buttons,
            dx: self.x.signed(report),
            dy: self.y.signed(report),
            wheel: self.wheel.map_or(0, |w| w.signed(report)),
        })
    }
}

/// An item of a descriptor: its tag and type, how many bytes of data it has, and these as a
/// number.
struct Item {
    kind: u8,
    len: usize,
    data: u32,
}

/// The short items; long ones (there are none in use) are passed over. Ends where the
/// descriptor is cut.
fn items(mut rest: &[u8]) -> impl Iterator<Item = Item> {
    core::iter::from_fn(move || {
        loop {
            let (&prefix, after) = rest.split_first()?;
            if prefix == 0xfe {
                let (&len, after) = after.split_first()?;
                rest = after.get(usize::from(len) + 1..)?;
                continue;
            }
            let len = match prefix & 3 {
                3 => 4,
                len => usize::from(len),
            };
            let (data, after) = after.split_at_checked(len)?;
            rest = after;
            let data = data.iter().rev().fold(0, |n, &b| n << 8 | u32::from(b));
            return Some(Item {
                kind: prefix & 0xfc,
                len,
                data,
            });
        }
    })
}

/// The state that lasts from item to item (6.2.2.7).
#[derive(Clone, Copy, Default)]
struct Global {
    page: u32,
    size: u32,
    count: u32,
    id: u8,
}

#[derive(Default)]
struct Parser {
    global: Global,
    saved: [Global; STACK],
    depth: usize,
    /// Usages since the last main item (6.2.2.8), with their pages.
    usages: [u32; FIELDS],
    used: usize,
    first: Option<u32>,
    /// How long each report is so far, by its number.
    lengths: [(u8, u32); REPORTS],
    has_ids: bool,
    /// What was found, with the number of its report.
    buttons: Option<(u8, Field)>,
    x: Option<(u8, Field)>,
    y: Option<(u8, Field)>,
    wheel: Option<(u8, Field)>,
}

impl Parser {
    fn item(&mut self, item: Item) {
        let Item { kind, len, data } = item;
        // A usage of four bytes has its own page.
        let usage = if len == 4 {
            data
        } else {
            self.global.page << 16 | data
        };
        match kind {
            // Input, output, collection, feature, end of a collection.
            0x80 => {
                self.input(data);
                self.forget_usages();
            }
            0x90 | 0xa0 | 0xb0 | 0xc0 => self.forget_usages(),
            0x04 => self.global.page = data & 0xffff,
            0x74 => self.global.size = data,
            0x94 => self.global.count = data,
            0x84 => {
                self.global.id = u8::try_from(data).unwrap_or(0);
                self.has_ids = true;
            }
            0xa4 => {
                if let Some(place) = self.saved.get_mut(self.depth) {
                    *place = self.global;
                    self.depth += 1;
                }
            }
            0xb4 => {
                if let Some(depth) = self.depth.checked_sub(1)
                    && let Some(saved) = self.saved.get(depth)
                {
                    self.global = *saved;
                    self.depth = depth;
                }
            }
            0x08 => self.usage(usage),
            0x18 => self.first = Some(usage),
            0x28 => {
                if let Some(first) = self.first.take() {
                    let room = u32::try_from(FIELDS).unwrap_or(0);
                    (first..=usage)
                        .take_while(|u| u - first < room)
                        .for_each(|u| self.usage(u));
                }
            }
            _ => {}
        }
    }

    fn usage(&mut self, usage: u32) {
        if let Some(place) = self.usages.get_mut(self.used) {
            *place = usage;
            self.used += 1;
        }
    }

    fn forget_usages(&mut self) {
        self.used = 0;
        self.first = None;
    }

    /// Fields of a report. `flags`: bit 0 for padding, bit 1 for one value per usage, bit 2 for
    /// steps.
    fn input(&mut self, flags: u32) {
        let Global {
            size, count, id, ..
        } = self.global;
        let Some(length) = self
            .lengths
            .iter_mut()
            .find(|(number, bits)| *number == id || *bits == 0)
        else {
            return;
        };
        let start = length.1;
        // A length without sense only leads out of the report, where all bits are 0.
        *length = (id, start.saturating_add(size.saturating_mul(count)));
        if flags & 1 != 0 || flags & 2 == 0 || size == 0 {
            return;
        }
        let relative = flags & 4 != 0;
        let usages = self.usages.get(..self.used).unwrap_or_default();
        for (&usage, i) in usages.iter().zip(0..count) {
            let field = Field {
                at: start.saturating_add(size.saturating_mul(i)),
                bits: size,
            };
            let found = match usage {
                X if relative => &mut self.x,
                Y if relative => &mut self.y,
                WHEEL if relative => &mut self.wheel,
                // The first button; the others follow it.
                _ if usage == PAGE_BUTTON << 16 | 1 && size == 1 => {
                    let bits = (count - i).min(BUTTONS.into());
                    self.buttons.get_or_insert((id, Field { bits, ..field }));
                    continue;
                }
                _ => continue,
            };
            found.get_or_insert((id, field));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The example of the HID specification (1.11, appendix E.10): three buttons, X and Y.
    const PLAIN: [u8; 50] = [
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29,
        0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05,
        0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95,
        0x02, 0x81, 0x06, 0xc0, 0xc0,
    ];

    /// Reports with numbers: media keys in 1; in 2 a mouse with 8 buttons, 12 bits for X and Y,
    /// and a wheel.
    pub(crate) const NUMBERED: [u8; 82] = [
        0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x01, 0x19, 0x00, 0x2a, 0x3c, 0x02, 0x75, 0x10,
        0x95, 0x01, 0x81, 0x00, 0xc0, // consumer page
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x02, 0x09, 0x01, 0xa1, 0x00, // mouse
        0x05, 0x09, 0x19, 0x01, 0x29, 0x08, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, // buttons
        0x05, 0x01, 0x16, 0x01, 0xf8, 0x26, 0xff, 0x07, 0x75, 0x0c, 0x95, 0x02, 0x09, 0x30, 0x09,
        0x31, 0x81, 0x06, // X, Y
        0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x09, 0x38, 0x81, 0x06, 0xc0, 0xc0, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    fn event(buttons: u8, dx: i16, dy: i16, wheel: i16) -> Option<MouseEvent> {
        Some(MouseEvent {
            buttons,
            dx,
            dy,
            wheel,
        })
    }

    #[test]
    fn the_example_of_the_specification() {
        let mouse = MouseReport::from_descriptor(&PLAIN).unwrap();
        assert_eq!(mouse, MouseReport::BOOT);
        assert_eq!(mouse.read(&[5, 0xff, 3]), event(5, -1, 3, 0));
        // More than it says, less, and nothing.
        assert_eq!(mouse.read(&[0xf8, 0x80, 0x7f, 9]), event(0, -128, 127, 0));
        assert_eq!(mouse.read(&[1]), event(1, 0, 0, 0));
        assert_eq!(mouse.read(&[]), None);
    }

    #[test]
    fn numbered_reports_with_odd_sizes() {
        let mouse = MouseReport::from_descriptor(&NUMBERED).unwrap();
        // X = -2 and Y = 0x123 in three bytes.
        assert_eq!(
            mouse.read(&[2, 0xff, 0xfe, 0x3f, 0x12, 0xff]),
            event(0x1f, -2, 0x123, -1)
        );
        assert_eq!(mouse.read(&[1, 0xff, 0xff]), None);
    }

    #[test]
    fn no_mouse() {
        // A tablet: absolute.
        let mut tablet = PLAIN;
        tablet[47] = 0x02;
        assert_eq!(MouseReport::from_descriptor(&tablet), None);
        assert_eq!(MouseReport::from_descriptor(&[]), None);
        // Cut before its last item with a field.
        assert_eq!(MouseReport::from_descriptor(&PLAIN[..47]), None);
    }

    /// X and Y in one byte each, relative.
    const XY: [u8; 12] = [
        0x05, 0x01, 0x75, 0x08, 0x95, 0x02, 0x09, 0x30, 0x09, 0x31, 0x81, 0x06,
    ];

    fn read(parts: &[&[u8]], report: &[u8]) -> Option<MouseEvent> {
        MouseReport::from_descriptor(&parts.concat())?.read(report)
    }

    #[test]
    fn rare_items() {
        assert_eq!(read(&[&XY], &[1, 2]), event(0, 1, 2, 0));
        // A long item and one with four bytes, whose data look like a report number.
        let long = [0xfe, 2, 0x55, 0x85, 7];
        assert_eq!(read(&[&long, &XY], &[1, 2]), event(0, 1, 2, 0));
        let four = [0x17, 0, 0, 0x85, 7];
        assert_eq!(read(&[&four, &XY], &[1, 2]), event(0, 1, 2, 0));
        // Push, a field of 16 bits, pop: the wheel has 8 bits again.
        let field = [0xa4, 0x75, 0x10, 0x95, 0x01, 0x81, 0x01, 0xb4];
        let wheel = [0x95, 0x01, 0x09, 0x38, 0x81, 0x06];
        assert_eq!(
            read(&[&XY, &field, &wheel], &[1, 2, 9, 9, 3, 1]),
            event(0, 1, 2, 3)
        );
    }

    #[test]
    fn fields_that_are_not_the_mouse() {
        // Padding that is named X.
        let padding = [0x05, 0x01, 0x75, 0x08, 0x95, 0x01, 0x09, 0x30, 0x81, 0x07];
        assert_eq!(read(&[&padding, &XY], &[9, 1, 2]), event(0, 1, 2, 0));
        // A place before the steps.
        let place = [0x05, 0x01, 0x75, 0x08, 0x95, 0x01, 0x09, 0x30, 0x81, 0x02];
        assert_eq!(read(&[&place, &XY], &[9, 1, 2]), event(0, 1, 2, 0));
        // A wheel, and then Y, in another report than X.
        let wheel = [0x85, 2, 0x95, 0x01, 0x09, 0x38, 0x81, 0x06];
        assert_eq!(
            read(&[&[0x85, 1], &XY, &wheel], &[1, 1, 2]),
            event(0, 1, 2, 0)
        );
        let mut y = wheel;
        y[5] = 0x31;
        let x = [&[0x85, 1], &XY[..8], &[0x81, 0x06]].concat();
        assert_eq!(read(&[&x, &y], &[1, 1, 2]), None);
    }

    /// Each byte replaced by each value, and each length: no panic, and no mouse that moves
    /// without a cause.
    #[test]
    fn damaged_descriptors() {
        for good in [&PLAIN[..], &NUMBERED] {
            for at in 0..good.len() {
                let _ = MouseReport::from_descriptor(&good[..at]);
                for value in 0..=255 {
                    let mut bad = good.to_vec();
                    bad[at] = value;
                    let Some(mouse) = MouseReport::from_descriptor(&bad) else {
                        continue;
                    };
                    let mut report = [0; 8];
                    report[0] = mouse.id.unwrap_or(0);
                    assert_eq!(mouse.read(&report), event(0, 0, 0, 0));
                    let _ = mouse.read(&[0xff; 64]);
                }
            }
        }
    }
}
