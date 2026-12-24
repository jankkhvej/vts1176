//! Fault status decoding for the exception report.
//!
//! Encodings from the ARM1176JZF-S Technical Reference Manual (ARM DDI
//! 0301H): Table 6-11 "Fault Status Register encoding" and Table 3-61
//! "Data Fault Status Register bit functions".

/// The processor exceptions, in vector table order after reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Exception {
    /// An instruction that the processor does not know.
    UndefinedInstruction = 1,
    /// The `svc` instruction, which only a test uses.
    SupervisorCall = 2,
    /// Code was fetched from where there is none.
    PrefetchAbort = 3,
    /// A read or write that is not allowed.
    DataAbort = 4,
    /// An interrupt.
    Irq = 6,
    /// A fast interrupt.
    Fiq = 7,
}

impl Exception {
    /// The exception for a vector number (offset / 4), as the entry code
    /// passes it.
    pub fn from_vector(n: u32) -> Option<Exception> {
        use Exception::*;
        [
            UndefinedInstruction,
            SupervisorCall,
            PrefetchAbort,
            DataAbort,
            Irq,
            Fiq,
        ]
        .into_iter()
        .find(|e| *e as u32 == n)
    }

    /// Its name for the report.
    pub fn name(self) -> &'static str {
        match self {
            Exception::UndefinedInstruction => "undefined instruction",
            Exception::SupervisorCall => "supervisor call",
            Exception::PrefetchAbort => "prefetch abort",
            Exception::DataAbort => "data abort",
            Exception::Irq => "unexpected IRQ",
            Exception::Fiq => "unexpected FIQ",
        }
    }
}

/// The fault status field, `FSR[10]` and `FSR[3:0]`, in words.
pub fn status(fsr: u32) -> &'static str {
    match (fsr >> 6) & 0b1_0000 | fsr & 0b1111 {
        0b00001 => "alignment fault",
        0b00000 => "TLB miss",
        0b00100 => "instruction cache maintenance fault",
        0b01100 => "external abort on translation, first level",
        0b01110 => "external abort on translation, second level",
        0b00101 => "translation fault (section): address not mapped",
        0b00111 => "translation fault (page): address not mapped",
        0b00011 => "access bit fault (section)",
        0b00110 => "access bit fault (page)",
        0b01001 => "domain fault (section)",
        0b01011 => "domain fault (page)",
        0b01101 => "permission fault (section)",
        0b01111 => "permission fault (page)",
        0b01000 => "precise external abort",
        0b10110 => "imprecise external abort",
        0b11000 => "parity error",
        0b00010 => "debug event",
        _ => "reserved fault status",
    }
}

/// Whether a data abort was caused by a write (DFSR bit 11).
pub fn is_write(dfsr: u32) -> bool {
    dfsr & (1 << 11) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_from_the_manual() {
        assert_eq!(
            status(0b0101),
            "translation fault (section): address not mapped"
        );
        assert_eq!(
            status(0b0111),
            "translation fault (page): address not mapped"
        );
        assert_eq!(status(0b1101), "permission fault (section)");
        assert_eq!(status(0b1111), "permission fault (page)");
        // Bit 10 is part of the status.
        assert_eq!(status(1 << 10 | 0b0110), "imprecise external abort");
        assert_eq!(status(0b0110), "access bit fault (page)");
        // Domain [7:4] and WnR [11] do not change the status.
        assert_eq!(status(1 << 11 | 0xf0 | 0b1111), "permission fault (page)");
        assert_eq!(status(0b1010), "reserved fault status");
    }

    #[test]
    fn write_bit() {
        assert!(is_write(0x80f));
        assert!(!is_write(0x00f));
    }

    #[test]
    fn vectors() {
        assert_eq!(Exception::from_vector(4), Some(Exception::DataAbort));
        assert_eq!(
            Exception::from_vector(1),
            Some(Exception::UndefinedInstruction)
        );
        assert_eq!(Exception::from_vector(0), None);
        assert_eq!(Exception::from_vector(5), None);
        assert_eq!(
            Exception::from_vector(7).map(Exception::name),
            Some("unexpected FIQ")
        );
    }
}
