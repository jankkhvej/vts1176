//! An SSH client without input and output of its own: the caller carries the
//! bytes between [`Runner`] and the network and answers its questions.
//!
//! A cut-down fork of [sunset](https://github.com/mkj/sunset); README.md lists
//! the changes. One key exchange (curve25519-sha256), one kind of key
//! (ssh-ed25519), one cipher (chacha20-poly1305@openssh.com), strict key
//! exchange always, one session per connection.

#![no_std]
// The data come from outside: no index or number without a check, or a reason.
#![cfg_attr(
    not(test),
    warn(clippy::cast_possible_truncation, clippy::indexing_slicing)
)]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![forbid(unsafe_code)]
#![deny(unused_must_use)]

extern crate alloc;

mod channel;
mod cliauth;
mod conn;
mod encrypt;
mod error;
mod ident;
mod kex;
mod namelist;
pub mod packets;
pub mod sshnames;
pub mod sshwire;
mod traffic;

pub use channel::{MAX_PACKET, WINDOW};
pub use conn::{Event, Exit, Runner};
pub use error::{Error, Result};
pub use namelist::NameList;
