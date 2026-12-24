use vts_crypto::random::Random;

/// A generator that is ready, always with the same numbers.
pub(crate) fn random(start: u32) -> Random {
    let mut random = Random::new();
    let mut n = start;
    let mut word = || {
        n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        Some(n ^ n >> 16)
    };
    while random.poll(0, &mut word).is_none() {}
    random
}
