//! What of the RAM survives a restart (`vts.run=ram-test`): the pattern that is
//! written before it, and what the next boot finds in its place.
//!
//! Every word is different and depends on its address and on a number for the run,
//! so old contents of an earlier run are told apart from new ones.

/// Words that are judged together: 4 KB.
pub const BLOCK: usize = 1024;

const FACTOR: u32 = 0x9e37_79b1;

/// `FACTOR * INVERSE` is 1 (each round of Newton's method doubles the right bits; an odd
/// number is its own inverse in the lowest three).
const INVERSE: u32 = {
    let (mut x, mut round) = (FACTOR, 0);
    while round < 4 {
        x = x.wrapping_mul(2u32.wrapping_sub(FACTOR.wrapping_mul(x)));
        round += 1;
    }
    x
};

/// The word for this address (of a whole word) in this run.
pub fn word(run: u32, address: u32) -> u32 {
    address.wrapping_mul(FACTOR) ^ run
}

/// What a wrong word looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// All bits are 0.
    Zero,
    /// A word of this run, but the one that belongs to another address below `end`.
    Moved,
    /// Only a few bits differ.
    Bits,
    /// More than a few, but all in one byte.
    Byte,
    /// None of these.
    Other,
}

impl Wrong {
    /// Names for the report, in the order of the variants.
    pub const NAMES: [&str; 5] = ["zero", "from elsewhere", "few bits", "one byte", "other"];

    /// `found` is not the word for this address. The RAM ends at `end`.
    pub fn new(found: u32, run: u32, address: u32, end: u32) -> Self {
        let from = (found ^ run).wrapping_mul(INVERSE);
        let changed = found ^ word(run, address);
        if found == 0 {
            Wrong::Zero
        } else if from < end && from.is_multiple_of(4) {
            Wrong::Moved
        } else if changed.count_ones() <= FADED_BITS {
            Wrong::Bits
        } else if changed.to_le_bytes().iter().filter(|b| **b != 0).count() == 1 {
            Wrong::Byte
        } else {
            Wrong::Other
        }
    }
}

/// Up to this many different bits a word counts as faded, not as overwritten.
const FADED_BITS: u32 = 3;

/// What became of a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// It is as it was written.
    Kept,
    /// Some bits have changed, a few in each word at most.
    Faded,
    /// More than half of it is from an earlier run: the last writes were lost.
    Old,
    /// Something else is there now.
    Overwritten,
}

impl State {
    /// Its name for the report.
    pub fn name(self) -> &'static str {
        match self {
            State::Kept => "kept",
            State::Faded => "faded",
            State::Old => "from an earlier run",
            State::Overwritten => "overwritten",
        }
    }
}

/// The value that more than half of the items have, if there is one: a candidate only,
/// which has to be counted (Boyer and Moore).
#[derive(Clone, Copy, Debug, Default)]
pub struct Majority {
    value: u32,
    lead: u32,
}

impl Majority {
    /// Count one more item.
    pub fn add(&mut self, value: u32) {
        if self.lead == 0 {
            self.value = value;
        }
        if self.value == value {
            self.lead += 1;
        } else {
            self.lead -= 1;
        }
    }

    /// The candidate.
    pub fn value(self) -> u32 {
        self.value
    }
}

/// The run that wrote more than half of this block.
pub fn run_of(block: &[u32], address: u32) -> Option<u32> {
    let runs = || {
        let at = (address..).step_by(4);
        block.iter().zip(at).map(|(w, at)| w ^ word(0, at))
    };
    let mut majority = Majority::default();
    runs().for_each(|run| majority.add(run));
    let run = majority.value();
    (runs().filter(|r| *r == run).count() > block.len() / 2).then_some(run)
}

/// What became of a block that this run wrote, and how many words are wrong.
pub fn judge(block: &[u32], address: u32, run: u32) -> (State, u32) {
    let (mut wrong, mut most) = (0, 0);
    for (w, at) in block.iter().zip((address..).step_by(4)) {
        let bits = (w ^ word(run, at)).count_ones();
        wrong += u32::from(bits != 0);
        most = most.max(bits);
    }
    let state = match most {
        0 => State::Kept,
        _ if run_of(block, address).is_some_and(|r| r != run) => State::Old,
        1..=FADED_BITS => State::Faded,
        _ => State::Overwritten,
    };
    (state, wrong)
}

/// Neighbouring blocks of one state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    /// The first address.
    pub start: u32,
    /// The first address behind it.
    pub end: u32,
    /// What became of all these blocks.
    pub state: State,
    /// Words that are not as they were written.
    pub wrong: u32,
}

/// The damaged ranges, and how much of the RAM is in which state.
pub struct Survey<const N: usize> {
    ranges: [Option<Range>; N],
    used: usize,
    /// Ranges that found no room.
    pub more: u32,
    /// Bytes kept.
    pub kept: u32,
}

impl<const N: usize> Default for Survey<N> {
    fn default() -> Self {
        Survey {
            ranges: [None; N],
            used: 0,
            more: 0,
            kept: 0,
        }
    }
}

impl<const N: usize> Survey<N> {
    /// The next block, in the order of the addresses.
    pub fn add(&mut self, address: u32, bytes: u32, (state, wrong): (State, u32)) {
        if state == State::Kept {
            self.kept += bytes;
            return;
        }
        if let Some(Some(last)) = self.used.checked_sub(1).map(|i| &mut self.ranges[i])
            && last.end == address
            && last.state == state
            && self.more == 0
        {
            last.end += bytes;
            last.wrong += wrong;
        } else if let Some(free) = self.ranges.get_mut(self.used) {
            *free = Some(Range {
                start: address,
                end: address + bytes,
                state,
                wrong,
            });
            self.used += 1;
        } else {
            self.more += 1;
        }
    }

    /// The ranges, from the lowest address on.
    pub fn ranges(&self) -> impl Iterator<Item = &Range> {
        self.ranges.iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: u32 = 0x0123_4000;

    fn block(run: u32) -> [u32; BLOCK] {
        core::array::from_fn(|i| word(run, AT + 4 * i as u32))
    }

    #[test]
    fn whole_blocks() {
        assert_eq!(judge(&block(7), AT, 7), (State::Kept, 0));
        assert_eq!(run_of(&block(7), AT), Some(7));
        // The same words at another address are not right.
        assert_eq!(judge(&block(7), AT + 4096, 7).0, State::Overwritten);
    }

    #[test]
    fn words_differ_from_each_other() {
        let mut words = block(7);
        words.sort_unstable();
        assert!(words.windows(2).all(|w| w[0] != w[1]));
    }

    #[test]
    fn faded_and_overwritten() {
        let mut b = block(7);
        b[3] ^= 0x8000_0101;
        b[900] ^= 1;
        assert_eq!(judge(&b, AT, 7), (State::Faded, 2));
        b[4] ^= 0b1111;
        assert_eq!(judge(&b, AT, 7), (State::Overwritten, 3));
        assert_eq!(judge(&[0; BLOCK], AT, 7).0, State::Overwritten);
        assert_eq!(run_of(&[0; BLOCK], AT), None);
    }

    #[test]
    fn damage_at_the_start_does_not_hide_the_run() {
        let mut b = block(7);
        b[..100].fill(0);
        assert_eq!(run_of(&b, AT), Some(7));
    }

    #[test]
    fn kinds_of_wrong_words() {
        let end = 192 << 20;
        let kind = |found| Wrong::new(found, 7, AT, end);
        assert_eq!(kind(0), Wrong::Zero);
        assert_eq!(kind(word(7, AT + 4)), Wrong::Moved);
        assert_eq!(kind(word(7, end - 4)), Wrong::Moved);
        assert_eq!(kind(word(7, end)), Wrong::Other);
        assert_eq!(kind(word(7, AT + 1)), Wrong::Other);
        assert_eq!(kind(word(7, AT) ^ 0x8000_0101), Wrong::Bits);
        assert_eq!(kind(word(7, AT) ^ 0x00f0_0000), Wrong::Byte);
        assert_eq!(kind(word(7, AT) ^ 0x0110_1100), Wrong::Other);
    }

    #[test]
    fn an_earlier_run() {
        // The numbers of two runs may differ in one bit only.
        assert_eq!(judge(&block(6), AT, 7), (State::Old, BLOCK as u32));
        let (mut half, old) = (block(7), block(6));
        half[..BLOCK / 2].copy_from_slice(&old[..BLOCK / 2]);
        assert_eq!(run_of(&half, AT), None);
        half[BLOCK / 2] = old[BLOCK / 2];
        assert_eq!(run_of(&half, AT), Some(6));
        assert_eq!(judge(&half, AT, 7), (State::Old, 513));
    }

    #[test]
    fn ranges_grow_and_run_out() {
        let mut s = Survey::<2>::default();
        let bad = (State::Overwritten, 5);
        s.add(0, 4096, (State::Kept, 0));
        s.add(4096, 4096, bad);
        s.add(8192, 4096, bad);
        s.add(12288, 4096, (State::Faded, 1));
        s.add(16384, 4096, (State::Kept, 0));
        // Not next to the one before, and no room.
        s.add(20480, 4096, (State::Faded, 1));
        s.add(24576, 4096, (State::Faded, 1));
        let range = |start, end, state, wrong| Range {
            start,
            end,
            state,
            wrong,
        };
        assert!(s.ranges().eq(&[
            range(4096, 12288, State::Overwritten, 10),
            range(12288, 16384, State::Faded, 1),
        ]));
        assert_eq!((s.kept, s.more), (8192, 2));
    }
}
