//! Keyboard layouts: the characters each key position gives.
//!
//! A key has up to four levels: plain, Shift, AltGr and AltGr+Shift. The
//! data follows xkeyboard-config's symbol files (`us`, `latin` + `gb`,
//! `latin` + `pl`, `ua` "unicode" on top of `ua` "legacy"), which describe
//! the layouts people use on Linux and match the Windows ones closely.
//! Dead keys give nothing until compose is supported.
//!
//! Keys are USB HID usage IDs. Like xkb, the US backslash key (0x31) and
//! the ISO key next to Enter (Non-US #, 0x32) give the same characters; the
//! ISO key next to the left Shift (Non-US \, 0x64) has its own entry.

use crate::keyboard::usage;

/// A keyboard layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    /// US English. Right Alt is Alt, not AltGr.
    #[default]
    Us,
    /// UK English (xkb `gb`).
    Uk,
    /// Ukrainian (xkb `ua`, the "unicode" default: Windows layout plus
    /// AltGr extras).
    Ukrainian,
    /// Polish programmer's (xkb `pl`): US positions, Polish letters on
    /// AltGr.
    Polish,
}

impl Layout {
    /// All layouts there are.
    pub const ALL: [Layout; 4] = [Layout::Us, Layout::Uk, Layout::Ukrainian, Layout::Polish];

    /// Short name, for the status line and the configuration file.
    pub fn code(self) -> &'static str {
        match self {
            Layout::Us => "us",
            Layout::Uk => "uk",
            Layout::Ukrainian => "ua",
            Layout::Polish => "pl",
        }
    }

    /// The layout with this [`code`](Self::code).
    pub fn from_code(code: &str) -> Option<Layout> {
        Layout::ALL.into_iter().find(|l| l.code() == code)
    }

    /// Layouts from a comma-separated list of codes, such as `pl,ua`:
    /// the ones that exist, in that order.
    pub fn list(codes: &str) -> impl Iterator<Item = Layout> + '_ {
        codes.split(',').filter_map(Layout::from_code)
    }

    /// Whether Right Alt is AltGr (third and fourth level) here.
    pub fn has_altgr(self) -> bool {
        self != Layout::Us
    }

    /// The characters of `key` at levels 1 to 4 (plain, Shift, AltGr,
    /// AltGr+Shift). `None` where the level gives nothing.
    pub fn levels(self, key: u8) -> [Option<char>; 4] {
        if self == Layout::Us {
            return us(key);
        }
        match self.row(key) {
            Some(row) => row.map(|c| (c != NONE && c != DEAD).then_some(c)),
            None if key == usage::SPACE => [Some(' '), Some(' '), None, None],
            None => [None; 4],
        }
    }

    /// Whether `key` has an AltGr level (3 or 4) in this layout, a dead
    /// one included. Like xkb's two-level keys, keys without one ignore
    /// AltGr and give their plain or shifted character.
    pub fn has_altgr_levels(self, key: u8) -> bool {
        self.has_altgr() && self.row(key).is_some_and(|r| r[2] != NONE || r[3] != NONE)
    }

    /// The table row of `key` on a layout with AltGr.
    fn row(self, key: u8) -> Option<[char; 4]> {
        match self {
            Layout::Us => None,
            Layout::Uk => find(UK, key).or_else(|| find(LATIN, key)),
            Layout::Polish => find(PL, key).or_else(|| find(LATIN, key)),
            Layout::Ukrainian => find(UA, key),
        }
    }

    /// The decimal key on the numeric keypad: a comma on Polish keyboards
    /// (xkb `kpdl(comma)`), a full stop elsewhere.
    pub fn keypad_decimal(self) -> char {
        if self == Layout::Polish { ',' } else { '.' }
    }
}

/// Marks a level the key does not have.
const NONE: char = '\0';

/// Marks a dead key level. It gives nothing until compose is supported,
/// but unlike [`NONE`] it counts as a level: AltGr on such a key does not
/// fall back to the plain characters.
const DEAD: char = '\u{1}';

type Row = (u8, [char; 4]);

fn find(table: &[Row], key: u8) -> Option<[char; 4]> {
    table.iter().find(|(k, _)| *k == key).map(|(_, row)| *row)
}

fn us(key: u8) -> [Option<char>; 4] {
    match find(LATIN, key) {
        Some([a, b, _, _]) => [Some(a), Some(b), None, None],
        None if key == usage::SPACE => [Some(' '), Some(' '), None, None],
        None => [None; 4],
    }
}

// HID usages of the alphanumeric block, named after the xkb key names
// (row E is the digits, D the top letter row, C the home row, B the bottom
// row).
const TLDE: u8 = usage::GRAVE;
const AE01: u8 = usage::KEY_1;
const AE02: u8 = usage::KEY_1 + 1;
const AE03: u8 = usage::KEY_1 + 2;
const AE04: u8 = usage::KEY_1 + 3;
const AE05: u8 = usage::KEY_1 + 4;
const AE06: u8 = usage::KEY_1 + 5;
const AE07: u8 = usage::KEY_1 + 6;
const AE08: u8 = usage::KEY_1 + 7;
const AE09: u8 = usage::KEY_1 + 8;
const AE10: u8 = usage::KEY_0;
const AE11: u8 = usage::MINUS;
const AE12: u8 = usage::EQUAL;
const AD11: u8 = usage::LEFT_BRACKET;
const AD12: u8 = usage::RIGHT_BRACKET;
const BKSL: u8 = usage::BACKSLASH;
const ISO_HASH: u8 = usage::NON_US_HASH;
const AC10: u8 = usage::SEMICOLON;
const AC11: u8 = usage::APOSTROPHE;
const AB08: u8 = usage::COMMA;
const AB09: u8 = usage::PERIOD;
const AB10: u8 = usage::SLASH;
const LSGT: u8 = usage::NON_US_BACKSLASH;

/// HID usage of a letter key, by its US letter.
const fn k(letter: u8) -> u8 {
    usage::A + (letter - b'a')
}

/// xkb `latin` "basic": the US characters on levels 1 and 2 and the
/// AltGr characters UK and Polish inherit. Dead keys are `DEAD`.
#[rustfmt::skip]
const LATIN: &[Row] = &[
    (AE01, ['1', '!', '¹', '¡']),
    (AE02, ['2', '@', '²', '⅛']),
    (AE03, ['3', '#', '³', '£']),
    (AE04, ['4', '$', '¼', '$']),
    (AE05, ['5', '%', '½', '⅜']),
    (AE06, ['6', '^', '¾', '⅝']),
    (AE07, ['7', '&', '{', '⅞']),
    (AE08, ['8', '*', '[', '™']),
    (AE09, ['9', '(', ']', '±']),
    (AE10, ['0', ')', '}', '°']),
    (AE11, ['-', '_', '\\', '¿']),
    (AE12, ['=', '+', DEAD, DEAD]),
    (k(b'q'), ['q', 'Q', '@', 'Ω']),
    (k(b'w'), ['w', 'W', 'ſ', '§']),
    (k(b'e'), ['e', 'E', 'e', 'E']),
    (k(b'r'), ['r', 'R', '¶', '®']),
    (k(b't'), ['t', 'T', 'ŧ', 'Ŧ']),
    (k(b'y'), ['y', 'Y', '←', '¥']),
    (k(b'u'), ['u', 'U', '↓', '↑']),
    (k(b'i'), ['i', 'I', '→', 'ı']),
    (k(b'o'), ['o', 'O', 'ø', 'Ø']),
    (k(b'p'), ['p', 'P', 'þ', 'Þ']),
    (AD11, ['[', '{', DEAD, DEAD]),
    (AD12, [']', '}', DEAD, DEAD]),
    (k(b'a'), ['a', 'A', 'æ', 'Æ']),
    (k(b's'), ['s', 'S', 'ß', 'ẞ']),
    (k(b'd'), ['d', 'D', 'ð', 'Ð']),
    (k(b'f'), ['f', 'F', 'đ', 'ª']),
    (k(b'g'), ['g', 'G', 'ŋ', 'Ŋ']),
    (k(b'h'), ['h', 'H', 'ħ', 'Ħ']),
    (k(b'j'), ['j', 'J', DEAD, DEAD]),
    (k(b'k'), ['k', 'K', 'ĸ', '&']),
    (k(b'l'), ['l', 'L', 'ł', 'Ł']),
    (AC10, [';', ':', DEAD, DEAD]),
    (AC11, ['\'', '"', DEAD, DEAD]),
    (TLDE, ['`', '~', '¬', '¬']),
    (BKSL, ['\\', '|', DEAD, DEAD]),
    (ISO_HASH, ['\\', '|', DEAD, DEAD]),
    (k(b'z'), ['z', 'Z', '«', '<']),
    (k(b'x'), ['x', 'X', '»', '>']),
    (k(b'c'), ['c', 'C', '¢', '©']),
    (k(b'v'), ['v', 'V', '„', '‚']),
    (k(b'b'), ['b', 'B', '“', '‘']),
    (k(b'n'), ['n', 'N', '”', '’']),
    (k(b'm'), ['m', 'M', 'µ', 'º']),
    (AB08, [',', '<', '•', '×']),
    (AB09, ['.', '>', '·', '÷']),
    (AB10, ['/', '?', DEAD, DEAD]),
    // xkb `us` maps the ISO key like the backslash key.
    (LSGT, ['\\', '|', NONE, NONE]),
];

/// xkb `gb` "basic", on top of `latin`.
#[rustfmt::skip]
const UK: &[Row] = &[
    (TLDE, ['`', '¬', '|', '|']),
    (AE02, ['2', '"', '²', '⅛']),
    (AE03, ['3', '£', '³', '£']),
    (AE04, ['4', '$', '€', '¼']),
    (AC11, ['\'', '@', DEAD, DEAD]),
    (BKSL, ['#', '~', DEAD, DEAD]),
    (ISO_HASH, ['#', '~', DEAD, DEAD]),
    (LSGT, ['\\', '|', '|', '¦']),
];

/// xkb `pl` "basic" (programmer's), on top of `latin`.
#[rustfmt::skip]
const PL: &[Row] = &[
    (TLDE, ['`', '~', '¬', '∨']),
    (AE01, ['1', '!', '≠', '¡']),
    (AE02, ['2', '@', '²', '¿']),
    (AE04, ['4', '$', '¢', '¼']),
    (AE05, ['5', '%', '€', '‰']),
    (AE06, ['6', '^', '½', '∧']),
    (AE07, ['7', '&', '§', '≈']),
    (AE08, ['8', '*', '⋅', '¾']),
    (AE09, ['9', '(', '«', '±']),
    (AE10, ['0', ')', '»', '°']),
    (AE11, ['-', '_', '–', '\u{2014}']),
    (k(b'q'), ['q', 'Q', 'π', 'Ω']),
    (k(b'w'), ['w', 'W', 'œ', 'Œ']),
    (k(b'e'), ['e', 'E', 'ę', 'Ę']),
    (k(b'r'), ['r', 'R', '©', '®']),
    (k(b't'), ['t', 'T', 'ß', '™']),
    (k(b'i'), ['i', 'I', '→', '↔']),
    (k(b'o'), ['o', 'O', 'ó', 'Ó']),
    (k(b'a'), ['a', 'A', 'ą', 'Ą']),
    (k(b's'), ['s', 'S', 'ś', 'Ś']),
    (k(b'f'), ['f', 'F', 'æ', 'Æ']),
    (k(b'h'), ['h', 'H', '’', '•']),
    (k(b'j'), ['j', 'J', 'ə', 'Ə']),
    (k(b'k'), ['k', 'K', '…', NONE]),
    (k(b'z'), ['z', 'Z', 'ż', 'Ż']),
    (k(b'x'), ['x', 'X', 'ź', 'Ź']),
    (k(b'c'), ['c', 'C', 'ć', 'Ć']),
    (k(b'v'), ['v', 'V', '„', '‘']),
    (k(b'b'), ['b', 'B', '”', '“']),
    (k(b'n'), ['n', 'N', 'ń', 'Ń']),
    (k(b'm'), ['m', 'M', 'μ', '∞']),
    (AB08, [',', '<', '≤', '×']),
    (AB09, ['.', '>', '≥', '÷']),
    (usage::SPACE, [' ', ' ', '\u{a0}', '\u{a0}']),
];

/// xkb `ua` "unicode": the "legacy" letters with the Windows number row
/// and AltGr extras. Complete: nothing is inherited.
#[rustfmt::skip]
const UA: &[Row] = &[
    (TLDE, ['\'', 'ʼ', '\u{301}', '~']),
    (AE01, ['1', '!', '¹', NONE]),
    (AE02, ['2', '"', '²', '’']),
    (AE03, ['3', '№', '§', '₴']),
    (AE04, ['4', ';', '$', '€']),
    (AE05, ['5', '%', '°', NONE]),
    (AE06, ['6', ':', '<', NONE]),
    (AE07, ['7', '?', '>', NONE]),
    (AE08, ['8', '*', '•', NONE]),
    (AE09, ['9', '(', '[', '{']),
    (AE10, ['0', ')', ']', '}']),
    (AE11, ['-', '_', '\u{2014}', '–']),
    (AE12, ['=', '+', '≠', '±']),
    (k(b'q'), ['й', 'Й', 'ј', 'Ј']),
    (k(b'w'), ['ц', 'Ц', 'џ', 'Џ']),
    (k(b'e'), ['у', 'У', 'ў', 'Ў']),
    (k(b'r'), ['к', 'К', '®', NONE]),
    (k(b't'), ['е', 'Е', 'ё', 'Ё']),
    (k(b'y'), ['н', 'Н', 'њ', 'Њ']),
    (k(b'u'), ['г', 'Г', 'ґ', 'Ґ']),
    (k(b'i'), ['ш', 'Ш', NONE, NONE]),
    (k(b'o'), ['щ', 'Щ', NONE, NONE]),
    (k(b'p'), ['з', 'З', NONE, NONE]),
    (AD11, ['х', 'Х', NONE, NONE]),
    (AD12, ['ї', 'Ї', 'ъ', 'Ъ']),
    (k(b'a'), ['ф', 'Ф', NONE, NONE]),
    (k(b's'), ['і', 'І', 'ы', 'Ы']),
    (k(b'd'), ['в', 'В', NONE, NONE]),
    (k(b'f'), ['а', 'А', NONE, NONE]),
    (k(b'g'), ['п', 'П', NONE, NONE]),
    (k(b'h'), ['р', 'Р', NONE, NONE]),
    (k(b'j'), ['о', 'О', NONE, NONE]),
    (k(b'k'), ['л', 'Л', 'љ', 'Љ']),
    (k(b'l'), ['д', 'Д', 'ђ', 'Ђ']),
    (AC10, ['ж', 'Ж', NONE, NONE]),
    (AC11, ['є', 'Є', 'э', 'Э']),
    (BKSL, ['ґ', 'Ґ', '\\', '|']),
    (ISO_HASH, ['ґ', 'Ґ', '\\', '|']),
    (LSGT, ['/', '|', NONE, NONE]),
    (k(b'z'), ['я', 'Я', NONE, NONE]),
    (k(b'x'), ['ч', 'Ч', 'ћ', 'Ћ']),
    (k(b'c'), ['с', 'С', '©', NONE]),
    (k(b'v'), ['м', 'М', NONE, NONE]),
    (k(b'b'), ['и', 'И', NONE, NONE]),
    (k(b'n'), ['т', 'Т', '™', NONE]),
    (k(b'm'), ['ь', 'Ь', NONE, NONE]),
    (AB08, ['б', 'Б', '«', '„']),
    (AB09, ['ю', 'Ю', '»', '“']),
    (AB10, ['.', ',', '/', '…']),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn at(layout: Layout, key: u8) -> [Option<char>; 4] {
        layout.levels(key)
    }

    #[test]
    fn us_has_two_levels() {
        assert_eq!(at(Layout::Us, k(b'a')), [Some('a'), Some('A'), None, None]);
        assert_eq!(at(Layout::Us, AE02)[1], Some('@'));
        assert_eq!(at(Layout::Us, LSGT)[0], Some('\\'));
        assert_eq!(at(Layout::Us, usage::SPACE)[0], Some(' '));
        assert_eq!(at(Layout::Us, usage::F1), [None; 4]);
    }

    #[test]
    fn uk_differs_from_us_where_the_keycaps_do() {
        assert_eq!(at(Layout::Uk, AE02)[1], Some('"'));
        assert_eq!(at(Layout::Uk, AE03)[1], Some('£'));
        assert_eq!(at(Layout::Uk, AC11)[1], Some('@'));
        assert_eq!(at(Layout::Uk, ISO_HASH)[..2], [Some('#'), Some('~')]);
        assert_eq!(at(Layout::Uk, LSGT)[..2], [Some('\\'), Some('|')]);
        assert_eq!(at(Layout::Uk, TLDE)[1], Some('¬'));
        assert_eq!(at(Layout::Uk, AE04)[2], Some('€'));
        // Inherited from latin.
        assert_eq!(at(Layout::Uk, k(b'q'))[..2], [Some('q'), Some('Q')]);
    }

    #[test]
    fn polish_letters_on_altgr() {
        let altgr = |c: u8| at(Layout::Polish, k(c))[2..].to_vec();
        assert_eq!(altgr(b'a'), [Some('ą'), Some('Ą')]);
        assert_eq!(altgr(b'c'), [Some('ć'), Some('Ć')]);
        assert_eq!(altgr(b'e'), [Some('ę'), Some('Ę')]);
        assert_eq!(altgr(b'l'), [Some('ł'), Some('Ł')]); // from latin
        assert_eq!(altgr(b'n'), [Some('ń'), Some('Ń')]);
        assert_eq!(altgr(b'o'), [Some('ó'), Some('Ó')]);
        assert_eq!(altgr(b's'), [Some('ś'), Some('Ś')]);
        assert_eq!(altgr(b'x'), [Some('ź'), Some('Ź')]);
        assert_eq!(altgr(b'z'), [Some('ż'), Some('Ż')]);
        assert_eq!(at(Layout::Polish, AE05)[2], Some('€'));
        assert_eq!(Layout::Polish.keypad_decimal(), ',');
    }

    #[test]
    fn ukrainian_letters_and_extras() {
        let row: alloc::string::String = (b'a'..=b'z')
            .filter_map(|c| at(Layout::Ukrainian, k(c))[0])
            .collect();
        // The letter keys in US order a..z.
        assert_eq!(row, "фисвуапршолдьтщзйкіегмцчня");
        assert_eq!(at(Layout::Ukrainian, BKSL)[..2], [Some('ґ'), Some('Ґ')]);
        assert_eq!(at(Layout::Ukrainian, k(b'u'))[2], Some('ґ'));
        assert_eq!(at(Layout::Ukrainian, AD12)[0], Some('ї'));
        assert_eq!(at(Layout::Ukrainian, AC11)[0], Some('є'));
        assert_eq!(at(Layout::Ukrainian, AE03)[1], Some('№'));
        assert_eq!(at(Layout::Ukrainian, AE03)[3], Some('₴'));
        assert_eq!(at(Layout::Ukrainian, TLDE)[..2], [Some('\''), Some('ʼ')]);
        assert_eq!(at(Layout::Ukrainian, AB10)[..2], [Some('.'), Some(',')]);
        assert_eq!(at(Layout::Ukrainian, usage::SPACE)[0], Some(' '));
    }

    #[test]
    fn every_alphanumeric_key_gives_a_character_in_every_layout() {
        let keys = (usage::A..=usage::KEY_0).chain(usage::MINUS..=usage::SLASH);
        for layout in Layout::ALL {
            for key in keys.clone() {
                let l = layout.levels(key);
                assert!(l[0].is_some() && l[1].is_some(), "{layout:?} {key:#x}");
            }
        }
    }

    #[test]
    fn lists_keep_their_order_and_skip_unknown_codes() {
        assert!(Layout::list("pl,ua").eq([Layout::Polish, Layout::Ukrainian]));
        assert!(Layout::list("uk,,xx,us").eq([Layout::Uk, Layout::Us]));
        assert_eq!(Layout::list("").count(), 0);
    }

    #[test]
    fn altgr_levels_count_dead_keys_but_not_missing_ones() {
        // Two-level keys: AltGr is ignored.
        assert!(!Layout::Ukrainian.has_altgr_levels(k(b'i'))); // ш
        assert!(!Layout::Ukrainian.has_altgr_levels(usage::SPACE));
        assert!(!Layout::Uk.has_altgr_levels(usage::SPACE));
        assert!(!Layout::Us.has_altgr_levels(k(b'q')));
        // Keys with a level 3 or 4, dead or not.
        assert!(Layout::Ukrainian.has_altgr_levels(k(b'u'))); // ґ
        assert!(Layout::Ukrainian.has_altgr_levels(AE01)); // ¹, no level 4
        assert!(Layout::Polish.has_altgr_levels(usage::SPACE));
        assert!(Layout::Uk.has_altgr_levels(AC11)); // dead circumflex
        assert_eq!(at(Layout::Uk, AC11)[2..], [None, None]);
        assert!(Layout::Polish.has_altgr_levels(AD11)); // dead diaeresis
    }

    #[test]
    fn tables_have_no_duplicate_keys() {
        for table in [LATIN, UK, PL, UA] {
            for (i, (key, _)) in table.iter().enumerate() {
                assert!(
                    table[i + 1..].iter().all(|(other, _)| other != key),
                    "duplicate {key:#x}"
                );
            }
        }
    }

    #[test]
    fn codes_round_trip() {
        for layout in Layout::ALL {
            assert_eq!(Layout::from_code(layout.code()), Some(layout));
        }
        assert_eq!(Layout::from_code("de"), None);
    }
}
