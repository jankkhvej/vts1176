//! The stack's storage: growable containers with a compile-time bound, and the
//! lent-or-boxed wrapper for what the user gives the stack.
//!
//! Everything is on the heap. [`Slab`] ignores its bound `N`: only the application
//! adds items to it. [`Vec`], [`BoundedVec`] and [`BoundedDeque`] hold at most `N`
//! items: their bound is a policy (how many neighbors to remember, how
//! much a slow consumer may pin), and some are filled from the network.
//!
//! The bounds come from `crate::config`.

// Which methods are used depends on the enabled features; the unused ones are
// not worth a `#[cfg]` each.
#![allow(dead_code)]

mod assembler;
mod bounded_deque;
mod bounded_vec;
mod maybe_box;
mod slab;
mod vec;

// Which containers are used depends on the enabled features.
#[allow(unused_imports)]
pub(crate) use assembler::Assembler;
#[allow(unused_imports)]
pub(crate) use bounded_deque::BoundedDeque;
#[allow(unused_imports)]
pub use bounded_vec::BoundedVec;
#[allow(unused_imports)]
pub(crate) use maybe_box::MaybeBox;
#[allow(unused_imports)]
pub(crate) use slab::Slab;
#[allow(unused_imports)]
pub(crate) use vec::Vec;
