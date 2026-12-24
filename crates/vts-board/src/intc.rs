//! BCM2835 interrupt controller: which source to serve next.
//!
//! From the BCM2835 ARM Peripherals datasheet, chapter 7 ("Interrupts"):
//! there is no vector module, so software reads three pending registers.
//! The basic pending register has the eight ARM-local interrupts, a few
//! "shortcut" GPU interrupts, and two bits saying that GPU pending register
//! 1 or 2 has bits set. Those two bits do not count the shortcut
//! interrupts, so the shortcuts are taken from the basic register and
//! masked out of the GPU registers (the datasheet's own example code,
//! section 7.4, does the same and cites SW-5809).

/// An interrupt source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Irq {
    /// GPU peripheral interrupt 0..63 (datasheet "ARM peripherals
    /// interrupts table"), e.g. system timer match 0..3, USB 9, UART 57.
    Gpu(u8),
    /// ARM-local interrupt 0..7 (ARM timer, mailbox, doorbells, ...).
    Arm(u8),
}

/// Register offsets from the controller base (bus 0x7E00_B000).
#[expect(missing_docs, reason = "the datasheet's names")]
pub mod reg {
    pub const PENDING_BASIC: usize = 0x200;
    pub const PENDING_1: usize = 0x204;
    pub const PENDING_2: usize = 0x208;
    pub const FIQ_CONTROL: usize = 0x20c;
    pub const ENABLE_1: usize = 0x210;
    pub const ENABLE_2: usize = 0x214;
    pub const ENABLE_BASIC: usize = 0x218;
    pub const DISABLE_1: usize = 0x21c;
    pub const DISABLE_2: usize = 0x220;
    pub const DISABLE_BASIC: usize = 0x224;
}

/// The eight ARM-local bits of the basic pending register.
const BASIC_ARM: u32 = 0xff;
/// "One or more bits set in pending register 1 / 2."
const BASIC_PENDING_1: u32 = 1 << 8;
const BASIC_PENDING_2: u32 = 1 << 9;

/// Basic pending bits 10..20 and the GPU interrupts they show (datasheet
/// table "IRQ pend base").
const SHORTCUTS: [(u32, u8); 11] = [
    (10, 7),
    (11, 9),
    (12, 10),
    (13, 18),
    (14, 19),
    (15, 53),
    (16, 54),
    (17, 55),
    (18, 56),
    (19, 57),
    (20, 62),
];

/// GPU interrupts with a shortcut, as masks over pending register 1
/// (interrupts 0..31) and 2 (32..63).
const fn shortcut_mask(bank: u8) -> u32 {
    let mut mask = 0;
    let mut i = 0;
    while i < SHORTCUTS.len() {
        let irq = SHORTCUTS[i].1;
        if irq / 32 == bank {
            mask |= 1 << (irq % 32);
        }
        i += 1;
    }
    mask
}
const SHORTCUTS_1: u32 = shortcut_mask(0);
const SHORTCUTS_2: u32 = shortcut_mask(1);

/// The next pending source, lowest number first within each group, or
/// `None`. `pending_1` and `pending_2` read the GPU pending registers; they
/// are only called when the basic register says they have bits set.
pub fn next_pending(
    basic: u32,
    pending_1: impl FnOnce() -> u32,
    pending_2: impl FnOnce() -> u32,
) -> Option<Irq> {
    if basic & BASIC_ARM != 0 {
        return Some(Irq::Arm((basic & BASIC_ARM).trailing_zeros() as u8));
    }
    if let Some(&(_, irq)) = SHORTCUTS.iter().find(|(bit, _)| basic & (1 << bit) != 0) {
        return Some(Irq::Gpu(irq));
    }
    if basic & BASIC_PENDING_1 != 0 {
        let p = pending_1() & !SHORTCUTS_1;
        if p != 0 {
            return Some(Irq::Gpu(p.trailing_zeros() as u8));
        }
    }
    if basic & BASIC_PENDING_2 != 0 {
        let p = pending_2() & !SHORTCUTS_2;
        if p != 0 {
            return Some(Irq::Gpu(32 + p.trailing_zeros() as u8));
        }
    }
    None
}

/// The enable or disable register and bit for `irq`: `(offset, mask)`,
/// with `enable` choosing the register family.
pub fn control(irq: Irq, enable: bool) -> (usize, u32) {
    match (irq, enable) {
        (Irq::Gpu(n), true) if n < 32 => (reg::ENABLE_1, 1 << n),
        (Irq::Gpu(n), true) => (reg::ENABLE_2, 1 << (n % 32)),
        (Irq::Gpu(n), false) if n < 32 => (reg::DISABLE_1, 1 << n),
        (Irq::Gpu(n), false) => (reg::DISABLE_2, 1 << (n % 32)),
        (Irq::Arm(n), true) => (reg::ENABLE_BASIC, 1 << (n % 8)),
        (Irq::Arm(n), false) => (reg::DISABLE_BASIC, 1 << (n % 8)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never() -> u32 {
        panic!("GPU pending register read without its basic bit")
    }

    #[test]
    fn nothing_pending() {
        assert_eq!(next_pending(0, never, never), None);
    }

    #[test]
    fn arm_local_first_lowest_bit() {
        assert_eq!(
            next_pending(0b0110 | 1 << 8, never, never),
            Some(Irq::Arm(1))
        );
    }

    #[test]
    fn system_timer_match_3_through_pending_1() {
        assert_eq!(
            next_pending(BASIC_PENDING_1, || 1 << 3, never),
            Some(Irq::Gpu(3))
        );
    }

    #[test]
    fn shortcuts_come_from_the_basic_register() {
        // USB (GPU 9) shows as basic bit 11, and pending bit 8 stays clear
        // when only shortcut interrupts are pending.
        assert_eq!(next_pending(1 << 11, never, never), Some(Irq::Gpu(9)));
        // UART (GPU 57) as basic bit 19.
        assert_eq!(next_pending(1 << 19, never, never), Some(Irq::Gpu(57)));
        assert_eq!(next_pending(1 << 20, never, never), Some(Irq::Gpu(62)));
    }

    #[test]
    fn shortcut_bits_are_masked_out_of_the_gpu_registers() {
        // Pending 1 shows USB (9) and timer 1; the basic register has no
        // shortcut bit any more (already served): only timer 1 is new.
        assert_eq!(
            next_pending(BASIC_PENDING_1, || 1 << 9 | 1 << 1, never),
            Some(Irq::Gpu(1))
        );
        // Only shortcut bits in pending 1: nothing to serve there.
        assert_eq!(next_pending(BASIC_PENDING_1, || 1 << 9, never), None);
        // Pending 2: GPU 49 (GPIO 0) is bit 17; 57 (UART, bit 25) is masked.
        assert_eq!(
            next_pending(BASIC_PENDING_2, never, || 1 << 25 | 1 << 17),
            Some(Irq::Gpu(49))
        );
    }

    #[test]
    fn masks_cover_exactly_the_shortcuts() {
        assert_eq!(SHORTCUTS_1, 1 << 7 | 1 << 9 | 1 << 10 | 1 << 18 | 1 << 19);
        assert_eq!(
            SHORTCUTS_2,
            1 << 21 | 1 << 22 | 1 << 23 | 1 << 24 | 1 << 25 | 1 << 30
        );
    }

    #[test]
    fn enable_and_disable_registers() {
        assert_eq!(control(Irq::Gpu(3), true), (reg::ENABLE_1, 1 << 3));
        assert_eq!(control(Irq::Gpu(57), true), (reg::ENABLE_2, 1 << 25));
        assert_eq!(control(Irq::Gpu(9), false), (reg::DISABLE_1, 1 << 9));
        assert_eq!(control(Irq::Gpu(57), false), (reg::DISABLE_2, 1 << 25));
        assert_eq!(control(Irq::Arm(1), true), (reg::ENABLE_BASIC, 1 << 1));
        assert_eq!(control(Irq::Arm(0), false), (reg::DISABLE_BASIC, 1));
    }
}
