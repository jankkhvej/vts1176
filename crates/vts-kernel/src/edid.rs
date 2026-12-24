//! The display's EDID, read through the firmware's "Get EDID block" mailbox tag.

pub(crate) use vts_board::edid::{Edid, Source};

use vts_board::edid::BLOCK;

use crate::mailbox::{self, Message};

const TAG_GET_EDID_BLOCK: u32 = 0x0003_0020;

/// None if the firmware has none (no display, or an emulator) or it makes no sense.
pub(crate) fn read() -> Option<Edid> {
    vts_board::edid::read(read_block)
}

fn read_block(n: u32) -> Option<[u8; BLOCK]> {
    // header(2) + tag(3) + value 136 bytes (34 words) + end tag(1) = 40 words.
    let mut msg = Message([0u32; 40]);
    msg.0[2] = TAG_GET_EDID_BLOCK;
    msg.0[3] = 136;
    msg.0[4] = 0;
    msg.0[5] = n;
    if !mailbox::call(&mut msg) || msg.0[5] != n || msg.0[6] != 0 {
        return None;
    }
    let mut block = [0u8; BLOCK];
    for (i, word) in msg.0[7..39].iter().enumerate() {
        block[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    Some(block)
}
