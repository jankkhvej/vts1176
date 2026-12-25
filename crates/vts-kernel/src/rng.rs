//! The hardware random number generator (register values in
//! `vts_board::rng`, ported from FreeBSD).

use vts_board::rng;

use crate::cpu;
use crate::mmio::{Reg, read, write};

const RNG: Reg = Reg::at(rng::OFFSET);

fn reg(at: usize, value: Option<u32>) -> u32 {
    let at = RNG.plus(at);
    match value {
        Some(v) => {
            write(at, v);
            0
        }
        None => read(at),
    }
}

/// Start it, early in the boot: it takes a while to warm up.
pub(crate) fn start() {
    cpu::dmb();
    rng::start(reg);
    cpu::dmb();
}

/// The next random word, or `None` if there is none yet.
pub(crate) fn next() -> Option<u32> {
    cpu::dmb();
    let word = rng::next(reg);
    cpu::dmb();
    word
}
