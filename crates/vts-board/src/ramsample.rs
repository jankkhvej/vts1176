//! A quick look at the RAM at power-on: words all over a range are written and read back.
//!
//! All samples are written before the first is read, each with a word made from its
//! address, so an address line that does not work shows as well as a bit that does not. The
//! second time each bit has the other value. This finds broken memory, not single weak
//! cells between the samples.

/// From one sample to the next. The samples of 175 MB fill about 170 KB of cache lines,
/// more than both the ARM's cache and the GPU's hold, so they are read from the RAM.
const STEP: usize = 32 << 10;

/// A word that was not read as it was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bad {
    /// Its place in the RAM that is tested.
    pub at: usize,
    /// What was written.
    pub wrote: u32,
    /// What was read.
    pub read: u32,
}

/// First a word in the middle and those whose addresses differ from it in one bit, for
/// the address lines. Then one word in each `STEP`, each further into it than the last.
fn samples(start: usize, end: usize) -> impl Iterator<Item = usize> {
    let middle = (start + (end - start) / 2) & !3;
    let lines = (2..usize::BITS).map(move |line| middle ^ 1 << line);
    let all = (start..end)
        .step_by(STEP)
        .enumerate()
        .map(|(i, at)| at + i * 36 % STEP);
    core::iter::once(middle)
        .chain(lines)
        .chain(all)
        .filter(move |at| (start..end).contains(at) && end - at >= 4)
}

fn word(at: usize) -> u32 {
    (at as u32).wrapping_mul(0x9e37_79b1)
}

/// Test the RAM from `start` to `end` (word aligned), which nothing uses. It is left with
/// zeros in the samples. Returns how many there were.
pub fn test(
    start: usize,
    end: usize,
    mut write: impl FnMut(usize, u32),
    mut read: impl FnMut(usize) -> u32,
) -> Result<usize, Bad> {
    for flip in [0, u32::MAX] {
        samples(start, end).for_each(|at| write(at, word(at) ^ flip));
        for at in samples(start, end) {
            let (wrote, read) = (word(at) ^ flip, read(at));
            if read != wrote {
                return Err(Bad { at, wrote, read });
            }
        }
    }
    samples(start, end).for_each(|at| write(at, 0));
    Ok(samples(start, end).count())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    const START: usize = 0x0100_1000;
    const END: usize = 0x0c00_0000;

    /// RAM whose addresses and words go through these first.
    fn run(
        address: impl Fn(usize) -> usize,
        bits: impl Fn(usize, u32) -> u32,
    ) -> Result<usize, Bad> {
        let ram = RefCell::new(HashMap::new());
        let result = test(
            START,
            END,
            |at, w| {
                assert!((START..=END - 4).contains(&at) && at % 4 == 0);
                ram.borrow_mut().insert(address(at), w);
            },
            |at| bits(at, ram.borrow()[&address(at)]),
        );
        if result.is_ok() {
            assert!(ram.borrow().values().all(|w| *w == 0));
        }
        result
    }

    #[test]
    fn good_ram() {
        assert_eq!(run(|at| at, |_, w| w), Ok(5632 + 26));
    }

    #[test]
    fn every_bit_that_does_not_change() {
        for bit in 0..32 {
            assert!(run(|at| at, |_, w| w | 1 << bit).is_err());
            assert!(run(|at| at, |_, w| w & !(1 << bit)).is_err());
        }
    }

    #[test]
    fn every_address_line() {
        for line in 2..27 {
            assert!(run(|at| at & !(1 << line), |_, w| w).is_err(), "{line}");
        }
    }

    #[test]
    fn says_where() {
        let at = START + 2 * STEP + 72;
        let bad = run(|at| at, |a, w| if a == at { w ^ 8 } else { w }).unwrap_err();
        assert_eq!((bad.at, bad.wrote ^ bad.read), (at, 8));
    }

    #[test]
    fn small_ranges() {
        let test = |end| test(0, end, |_, _| (), |_| 0);
        assert_eq!(test(0), Ok(0));
        // The word at address 0 is 0, but not the second time.
        assert_eq!(test(4).unwrap_err().wrote, u32::MAX);
        assert_eq!(test(3), Ok(0));
    }
}
