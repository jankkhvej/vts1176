//! Terminal state behind [`vts_core::screen::Screen`]: our no_std fork of
//! `alacritty_terminal` 0.26 (`vts-alacritty`), driven by `vte` 0.15.
//!
//! Chosen in the terminal-core spike (see `docs/spike-terminal-core.md`).
//! A crate of its own, apart from `vts-core`, so the engine and its
//! dependencies stay out of the core; the kernel and the desktop harness
//! both link it.

#![no_std]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(missing_docs)]
#![forbid(unsafe_code)]

extern crate alloc;

mod alacritty;
mod reply;
pub mod view;

pub use alacritty::Alacritty;

/// Most bytes of answers to host queries kept until the main loop sends
/// them. More are dropped and counted: a host that floods queries without
/// reading the answers must not grow memory.
pub const REPLY_LIMIT: usize = 4096;

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;
