//! Hardware logic for the Raspberry Pi 1 (BCM2835, ARM1176JZF-S) that can
//! be computed without the hardware: page-table contents, fault-status
//! decoding, interrupt decoding, timer arithmetic, the timer queue, when
//! the main loop's next frame begins, the heap region, the reset note, what
//! of the RAM survives a restart, what a display says about itself (EDID),
//! and the register values of the watchdog and the random number generator
//! (ported from FreeBSD, see `wdog.rs` and `rng.rs`). The kernel applies the
//! results with a few privileged instructions; everything here runs and is
//! tested on the host too.

#![no_std]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(missing_docs)]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

pub mod atags;
pub mod edid;
pub mod fault;
pub mod fdt;
pub mod heaprange;
pub mod intc;
pub mod mmu;
pub mod pace;
pub mod phases;
pub mod ramsample;
pub mod ramsurvey;
pub mod resetnote;
pub mod rng;
pub mod systimer;
pub mod timerq;
pub mod wdog;
