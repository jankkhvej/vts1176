// Modified for VTS1176: a cut-down copy, see `README.md` for what was removed.
// Other changes are marked inline.
#![cfg_attr(not(test), no_std)]
#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

extern crate alloc;

// So that `src/test_device.rs` can name this crate as `xarxa` both here and in the
// integration tests that `#[path]`-include it.
#[cfg(test)]
extern crate self as xarxa;

// Must go first so other modules see its macros.
#[macro_use]
mod fmt;

#[macro_use]
mod macros;

mod buffers;
mod byteorder;
pub mod config;

pub mod dns;
pub mod error;
mod icmp_error;
pub mod iface;
mod limit;
mod multicast;
mod neighbor;
mod pool;
mod rand;
pub mod route;
mod stack;
mod storage;
pub mod tcp;
#[cfg(test)]
mod test_device;
pub mod time;
pub mod udp;
pub mod wire;

// Modified for VTS1176: upstream has this in a crate of its own, `xarxa-driver`.
pub mod driver;

pub use buffers::Buf;

pub use neighbor::{Neighbor, NeighborCache, NeighborState};
pub use pool::{Align, Pool, ValidAlign};
pub use pool::{AllocPool, StaticPool};
pub use stack::Stack;
pub use storage::BoundedVec;
