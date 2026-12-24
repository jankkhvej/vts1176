//! The setup menu, without hardware: keys go in, text for a terminal screen comes out,
//! and what it needs from the SD card it asks for as a job.
//!
//! [`Menu`] works on the text of `terminal.toml` itself. What the user changes is a list of
//! changes to that text ([`Draft`]), and what is shown is what the parser reads from the
//! result. So the menu cannot show anything else than what the terminal will do, and all
//! that people wrote in the file stays.
//!
//! It also makes the terminal's SSH key (`new_key`), forgets the key of a host, and changes
//! the display mode in the firmware's `config.txt` ([`display`]).
//!
//! The file is read when the menu opens and once more just before it is saved, because the
//! card may have been changed on a computer in between.
//!
//! Try it in any terminal: `cargo run -p vts-setup --example menu -- DIRECTORY`.

#![no_std]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(missing_docs)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod display;
pub mod edit;
mod field;
mod item;
mod menu;
mod new_key;

pub use menu::{Draft, Menu};
