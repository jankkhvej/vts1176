//! One line of text that is being typed.

use alloc::string::String;
use alloc::vec::Vec;

use crate::menu::Key;

/// More than any setting may have.
const MAX_CHARS: usize = 300;

pub(crate) struct Field {
    chars: Vec<char>,
    /// In front of this one.
    cursor: usize,
}

impl Field {
    pub(crate) fn new(text: &str) -> Self {
        let chars: Vec<char> = text.chars().take(MAX_CHARS).collect();
        Field {
            cursor: chars.len(),
            chars,
        }
    }

    pub(crate) fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub(crate) fn key(&mut self, key: Key<'_>) {
        match key {
            Key::Text(text) => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    if self.chars.len() < MAX_CHARS {
                        self.chars.insert(self.cursor, c);
                        self.cursor += 1;
                    }
                }
            }
            Key::Left => self.cursor = self.cursor.saturating_sub(1),
            Key::Right => self.cursor = (self.cursor + 1).min(self.chars.len()),
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = self.chars.len(),
            Key::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.chars.remove(self.cursor);
            }
            Key::Delete if self.cursor < self.chars.len() => {
                self.chars.remove(self.cursor);
            }
            Key::Clear => *self = Field::new(""),
            _ => {}
        }
    }

    /// The part around the cursor that fits into `width`, and where the cursor is in it.
    pub(crate) fn view(&self, width: usize) -> (String, usize) {
        let from = (self.cursor + 1).saturating_sub(width.max(1));
        let part = self.chars.iter().skip(from).take(width).collect();
        (part, self.cursor - from)
    }
}
