// Modified for VTS1176: no_std; the event_loop, tty, sync and thread modules
// are removed, and clippy's lints are left to upstream (see Cargo.toml).
//! Alacritty - The GPU Enhanced Terminal.

#![warn(rust_2018_idioms, future_incompatible)]
#![no_std]

extern crate alloc;

pub mod event;
pub mod grid;
pub mod index;
pub mod selection;
pub mod term;
pub mod vi_mode;

pub use crate::grid::Grid;
pub use crate::term::Term;
pub use vte;
