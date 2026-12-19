//! Terminal-state spike: two candidate engines behind [`vts_core::screen::Screen`].
//!
//! - [`Alacritty`]: our no_std fork of `alacritty_terminal` 0.26 (`vts-alacritty`)
//!   driven by `vte` 0.15.
//! - [`Avt`]: `avt` 0.21, asciinema's terminal model with its own parser.
//!
//! Both are compared in the desktop harness on vttest and recorded byte
//! streams. This crate is temporary: the chosen adapter moves into
//! `vts-core` and the other engine is removed.

#![no_std]

extern crate alloc;

mod alacritty;
mod avt;
mod reply;

pub use alacritty::Alacritty;
pub use avt::Avt;

/// Most bytes of answers to host queries kept until the main loop sends
/// them. More are dropped and counted: a host that floods queries without
/// reading the answers must not grow memory.
pub const REPLY_LIMIT: usize = 4096;

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;
