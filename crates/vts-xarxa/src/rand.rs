//! The stack's random numbers: from a source of the user's, or for tests from a
//! small PRNG that is not cryptographic.
//!
//! This is used for:
//! - Source ports for TCP and UDP.
//! - TCP initial sequence numbers.
//! - DHCP transaction ids and DNS query ids.
//! - Nonces and delays of duplicate address detection, delays of MLD reports.
//!
//! Modified for VTS1176: upstream has only the PRNG. Two of its numbers, which
//! DHCP broadcasts, are enough to compute all that follow.

// In test builds the TCP initial sequence number is a fixed value, and without
// sockets nothing needs random numbers at all, leaving the PRNG unused.
#![cfg_attr(test, allow(dead_code))]

use alloc::boxed::Box;

pub(crate) enum Rand {
    Seeded(u64),
    Source(Box<dyn FnMut() -> u32>),
}

impl core::fmt::Debug for Rand {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Rand")
    }
}

impl Rand {
    pub(crate) const fn new(seed: u64) -> Self {
        Self::Seeded(seed)
    }

    pub(crate) fn rand_u32(&mut self) -> u32 {
        let state = match self {
            Self::Seeded(state) => state,
            Self::Source(source) => return source(),
        };

        // sPCG32 from https://www.pcg-random.org/paper.html
        // see also https://nullprogram.com/blog/2017/09/21/
        const M: u64 = 0xbb2efcec3c39611d;
        const A: u64 = 0x7590ef39;

        let s = state.wrapping_mul(M).wrapping_add(A);
        *state = s;

        let shift = 29 - (s >> 61);
        (s >> shift) as u32
    }

    #[allow(unused)]
    pub(crate) fn rand_u16(&mut self) -> u16 {
        let n = self.rand_u32();
        (n ^ (n >> 16)) as u16
    }
}
