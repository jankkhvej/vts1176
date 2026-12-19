//! Hardware logic for the Raspberry Pi 1 (BCM2835, ARM1176JZF-S) that can
//! be computed without the hardware: page-table contents and fault-status
//! decoding. The kernel applies the results with a few privileged
//! instructions; everything here runs and is tested on the host too.

#![no_std]

pub mod fault;
pub mod mmu;
