//! The EMMC controller's registers (BCM2835 ARM Peripherals, chapter 5).

#![expect(missing_docs, reason = "the datasheet's names")]

/// Offset of the controller from the peripheral base (bus address
/// 0x7E30_0000).
pub const OFFSET: usize = 0x30_0000;

pub const BLKSIZECNT: usize = 0x04;
pub const ARG1: usize = 0x08;
pub const CMDTM: usize = 0x0c;
pub const RESP0: usize = 0x10;
pub const DATA: usize = 0x20;
pub const STATUS: usize = 0x24;
pub const CONTROL0: usize = 0x28;
pub const CONTROL1: usize = 0x2c;
pub const INTERRUPT: usize = 0x30;
pub const IRPT_MASK: usize = 0x34;
pub const IRPT_EN: usize = 0x38;
pub const CONTROL2: usize = 0x3c;

// CMDTM: transfer mode in the low half, the command in the high half.
pub const TM_BLKCNT_EN: u32 = 1 << 1;
pub const TM_AUTO_CMD12: u32 = 1 << 2;
pub const TM_READ: u32 = 1 << 4;
pub const TM_MULTI_BLOCK: u32 = 1 << 5;
pub const CMD_RESPONSE_136: u32 = 1 << 16;
pub const CMD_RESPONSE_48: u32 = 2 << 16;
pub const CMD_RESPONSE_48_BUSY: u32 = 3 << 16;
pub const CMD_CHECK_CRC: u32 = 1 << 19;
pub const CMD_CHECK_INDEX: u32 = 1 << 20;
pub const CMD_IS_DATA: u32 = 1 << 21;
pub const CMD_ABORT: u32 = 3 << 22;
pub const CMD_INDEX_SHIFT: u32 = 24;

// STATUS.
pub const CMD_INHIBIT: u32 = 1 << 0;
pub const DAT_INHIBIT: u32 = 1 << 1;

// CONTROL0.
pub const HCTL_DWIDTH: u32 = 1 << 1;
/// Card power on, 3.3 V. The datasheet marks these bits as reserved; in
/// the SD host controller standard they are the power control register,
/// and FreeBSD sets them on this chip.
pub const POWER_3V3: u32 = 0x0f << 8;

// CONTROL1.
pub const CLK_INTLEN: u32 = 1 << 0;
pub const CLK_STABLE: u32 = 1 << 1;
pub const CLK_EN: u32 = 1 << 2;
/// The longest data timeout the controller has.
pub const DATA_TIMEOUT_MAX: u32 = 0xe << 16;
pub const SRST_HC: u32 = 1 << 24;
pub const SRST_CMD: u32 = 1 << 25;
pub const SRST_DATA: u32 = 1 << 26;

// INTERRUPT; writing a 1 clears the flag.
pub const CMD_DONE: u32 = 1 << 0;
pub const DATA_DONE: u32 = 1 << 1;
pub const WRITE_RDY: u32 = 1 << 4;
pub const READ_RDY: u32 = 1 << 5;
pub const CTO_ERR: u32 = 1 << 16;
pub const CCRC_ERR: u32 = 1 << 17;
pub const CEND_ERR: u32 = 1 << 18;
pub const CBAD_ERR: u32 = 1 << 19;
pub const DTO_ERR: u32 = 1 << 20;
pub const DCRC_ERR: u32 = 1 << 21;
pub const DEND_ERR: u32 = 1 << 22;
pub const ACMD_ERR: u32 = 1 << 24;

pub const CMD_ERRORS: u32 = CTO_ERR | CCRC_ERR | CEND_ERR | CBAD_ERR;
pub const DATA_ERRORS: u32 = DTO_ERR | DCRC_ERR | DEND_ERR | ACMD_ERR;
/// The flags that the driver looks at.
pub const ALL_USED: u32 = CMD_DONE | DATA_DONE | WRITE_RDY | READ_RDY | CMD_ERRORS | DATA_ERRORS;

/// The clock divider bits of CONTROL1 for a card clock of at most `hz`,
/// and the clock that comes out. The controller divides by twice the
/// 10-bit value (0 = not at all).
pub fn divider(base_hz: u32, hz: u32) -> (u32, u32) {
    let half = if base_hz <= hz {
        0
    } else {
        base_hz.div_ceil(hz.saturating_mul(2).max(1)).min(0x3ff)
    };
    let out = if half == 0 {
        base_hz
    } else {
        base_hz / (2 * half)
    };
    ((half & 0xff) << 8 | (half >> 8) << 6, out)
}
