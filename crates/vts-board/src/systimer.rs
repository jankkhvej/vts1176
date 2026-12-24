//! BCM2835 system timer: the arithmetic of arming a compare channel.
//!
//! BCM2835 ARM Peripherals, chapter 12: a free-running 64-bit counter at
//! 1 MHz and four 32-bit compare registers. A channel fires when the low 32
//! bits of the counter become equal to its compare value, so a value that
//! has already passed would fire only after the counter wraps, 71 minutes
//! later. [`compare`] guards against that.

/// Shortest wait worth programming: closer deadlines count as expired, as
/// the counter might pass the compare value before it is written.
pub const MIN_WAIT_US: u64 = 5;

/// Longest single sleep. The main loop wakes at least this often even with
/// no timer due, so it keeps kicking the watchdog.
pub const MAX_SLEEP_US: u64 = 250_000;

/// What to do for a wake-up at `deadline` when the counter reads `now`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arm {
    /// The deadline is (about) now: do not sleep.
    Expired,
    /// Write this value to the compare register, then sleep.
    Compare(u32),
}

/// Decide between sleeping until `deadline` and not sleeping at all.
pub fn compare(deadline: u64, now: u64) -> Arm {
    if deadline < now + MIN_WAIT_US {
        Arm::Expired
    } else {
        Arm::Compare(deadline.min(now + MAX_SLEEP_US) as u32)
    }
}

/// Whether the low counter word `clo`, read after writing `value`, may
/// already be past it, so the match could have been missed. Wrapping
/// comparison over half the 32-bit range.
pub fn missed(value: u32, clo: u32) -> bool {
    clo.wrapping_sub(value).cast_signed() >= 0
}

/// Combine two reads of the high word around one of the low word into a
/// 64-bit time: if the high word changed, the low word wrapped in between
/// and is read again by the caller. Returns `None` in that case.
pub fn combine(hi_before: u32, lo: u32, hi_after: u32) -> Option<u64> {
    (hi_before == hi_after).then(|| u64::from(hi_before) << 32 | u64::from(lo))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_or_past_deadlines_do_not_sleep() {
        assert_eq!(compare(100, 100), Arm::Expired);
        assert_eq!(compare(50, 100), Arm::Expired);
        assert_eq!(compare(104, 100), Arm::Expired);
        assert_eq!(compare(105, 100), Arm::Compare(105));
    }

    #[test]
    fn long_waits_are_capped() {
        assert_eq!(compare(10_000_000, 0), Arm::Compare(MAX_SLEEP_US as u32));
    }

    #[test]
    fn compare_value_is_the_low_word() {
        let now = 0x1_ffff_ff00;
        assert_eq!(compare(now + 0x200, now), Arm::Compare(0x0000_0100));
    }

    #[test]
    fn missed_handles_wrap() {
        assert!(!missed(1000, 999));
        assert!(missed(1000, 1000));
        assert!(missed(1000, 1001));
        assert!(!missed(5, 0xffff_fff0), "counter just before wrap");
        assert!(missed(0xffff_fff0, 5), "counter just after wrap");
    }

    #[test]
    fn combine_detects_a_carry() {
        assert_eq!(combine(1, 7, 1), Some(0x1_0000_0007));
        assert_eq!(combine(1, 7, 2), None);
    }
}
