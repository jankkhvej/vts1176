/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2010,2011 Aleksandr Rybalko. All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

//! Synopsys DWC2 (DesignWare Hi-Speed USB 2.0 OTG) host registers: offsets,
//! field layout, and what to do when a channel halts.
//!
//! The BCM2835 datasheet (chapter 15) refers to the Synopsys documents,
//! which are not public. Register offsets and bits are ported for VTS1176
//! from FreeBSD `sys/dev/usb/controller/dwc_otgreg.h` (freebsd-src
//! 566fc6d9420bb7dea6ff3f06e54721241bbabc46). The order of a split
//! transaction follows `dwc_otg.c` of the same revision, which also gave
//! the idea to send interrupt transfers through a transaction translator
//! as control transfers. Buffer DMA mode follows Plan 9 `usbdwc.c` (MIT,
//! Richard Miller).

use crate::{Dir, Endpoint, Kind, Pid, Speed};

/// Offset of the controller from the peripheral base (bus address
/// 0x7E98_0000).
pub const OFFSET: usize = 0x98_0000;

/// Register offsets.
#[expect(missing_docs, reason = "the controller's own names")]
pub mod reg {
    pub const GOTGCTL: usize = 0x000;
    pub const GAHBCFG: usize = 0x008;
    pub const GUSBCFG: usize = 0x00c;
    pub const GRSTCTL: usize = 0x010;
    pub const GINTSTS: usize = 0x014;
    pub const GINTMSK: usize = 0x018;
    pub const GRXFSIZ: usize = 0x024;
    pub const GNPTXFSIZ: usize = 0x028;
    pub const GSNPSID: usize = 0x040;
    pub const GHWCFG2: usize = 0x048;
    pub const GHWCFG3: usize = 0x04c;
    pub const HPTXFSIZ: usize = 0x100;
    pub const HCFG: usize = 0x400;
    pub const HFNUM: usize = 0x408;
    pub const HAINT: usize = 0x414;
    pub const HAINTMSK: usize = 0x418;
    pub const HPRT: usize = 0x440;
    pub const PCGCCTL: usize = 0xe00;

    /// Registers of a host channel.
    pub const fn hcchar(ch: usize) -> usize {
        0x500 + 32 * ch
    }
    pub const fn hcsplt(ch: usize) -> usize {
        0x504 + 32 * ch
    }
    pub const fn hcint(ch: usize) -> usize {
        0x508 + 32 * ch
    }
    pub const fn hcintmsk(ch: usize) -> usize {
        0x50c + 32 * ch
    }
    pub const fn hctsiz(ch: usize) -> usize {
        0x510 + 32 * ch
    }
    pub const fn hcdma(ch: usize) -> usize {
        0x514 + 32 * ch
    }
}

/// GAHBCFG. Bits 4:1 are the BCM2835's own (datasheet, 15.2): bit 4 waits
/// for outstanding AXI writes before a DMA is reported complete, bits 2:1
/// = 0 allow the longest AXI bursts.
#[expect(missing_docs, reason = "the controller's own names")]
pub mod gahbcfg {
    pub const GLOBAL_INTERRUPT: u32 = 1 << 0;
    pub const WAIT_AXI_WRITES: u32 = 1 << 4;
    pub const DMA: u32 = 1 << 5;
}

/// GUSBCFG.
#[expect(missing_docs, reason = "the controller's own names")]
pub mod gusbcfg {
    pub const FORCE_HOST: u32 = 1 << 29;
    pub const FORCE_DEVICE: u32 = 1 << 30;
    /// Session and host negotiation (OTG), not used.
    pub const SRP: u32 = 1 << 8;
    pub const HNP: u32 = 1 << 9;
}

/// GRSTCTL.
#[expect(missing_docs, reason = "the controller's own names")]
pub mod grstctl {
    pub const CORE_RESET: u32 = 1 << 0;
    pub const FLUSH_RX: u32 = 1 << 4;
    pub const FLUSH_TX: u32 = 1 << 5;
    /// With `FLUSH_TX`: all transmit FIFOs.
    pub const ALL_TX: u32 = 0x10 << 6;
    pub const AHB_IDLE: u32 = 1 << 31;
}

/// GINTSTS and GINTMSK.
#[expect(missing_docs, reason = "the controller's own names")]
pub mod gint {
    pub const HOST_MODE: u32 = 1 << 0;
    pub const CHANNELS: u32 = 1 << 25;
}

/// HCFG.
#[expect(missing_docs, reason = "the controller's own names")]
pub mod hcfg {
    /// Clock select: 48 MHz (used at full and low speed).
    pub const CLOCK_48: u32 = 1;
    pub const CLOCK_MASK: u32 = 3;
    /// Full and low speed only.
    pub const FS_LS_ONLY: u32 = 1 << 2;
}

/// HPRT, the root port. Four bits clear when written as 1, so a write
/// always starts from [`hprt::keep`].
#[expect(missing_docs, reason = "the controller's own names")]
pub mod hprt {
    pub const CONNECTED: u32 = 1 << 0;
    pub const CONNECT_CHANGED: u32 = 1 << 1;
    pub const ENABLED: u32 = 1 << 2;
    pub const ENABLE_CHANGED: u32 = 1 << 3;
    pub const OVERCURRENT_CHANGED: u32 = 1 << 5;
    pub const RESET: u32 = 1 << 8;
    pub const POWER: u32 = 1 << 12;
    pub const CHANGES: u32 = CONNECT_CHANGED | ENABLE_CHANGED | OVERCURRENT_CHANGED;

    /// The value to write back without clearing changes or switching the
    /// port off (writing `ENABLED` as 1 disables it).
    pub const fn keep(value: u32) -> u32 {
        value & !(CHANGES | ENABLED)
    }

    /// The speed of the device at the port.
    pub const fn speed(value: u32) -> crate::Speed {
        match (value >> 17) & 3 {
            0 => crate::Speed::High,
            2 => crate::Speed::Low,
            _ => crate::Speed::Full,
        }
    }
}

/// GSNPSID holds "OT" in its upper half on every DWC2.
pub const fn is_dwc2(id: u32) -> bool {
    id >> 16 == 0x4f54
}

/// Host channels, from GHWCFG2.
pub const fn channels(ghwcfg2: u32) -> u32 {
    ((ghwcfg2 >> 14) & 15) + 1
}

/// FIFO memory in 32-bit words, from GHWCFG3.
pub const fn fifo_words(ghwcfg3: u32) -> u32 {
    ghwcfg3 >> 16
}

/// The split of the FIFO memory: values for GRXFSIZ, GNPTXFSIZ and
/// HPTXFSIZ (Plan 9's sizes), or `None` if there is less memory than that.
pub const fn fifo_layout(words: u32) -> Option<[u32; 3]> {
    const RX: u32 = 0x306;
    const TX: u32 = 0x100;
    const PERIODIC: u32 = 0x200;
    if words < RX + TX + PERIODIC {
        return None;
    }
    Some([RX, TX << 16 | RX, PERIODIC << 16 | (RX + TX)])
}

/// HCCHAR bits to start and stop a channel.
pub const CHANNEL_ENABLE: u32 = 1 << 31;
/// Stops the channel.
pub const CHANNEL_DISABLE: u32 = 1 << 30;
const ODD_FRAME: u32 = 1 << 29;

/// HCCHAR for a transfer, with the channel enabled.
///
/// `frame` is HFNUM. A periodic transfer runs in the next (micro)frame, so
/// the odd-frame bit is the opposite of the current one.
///
/// An interrupt transfer through a transaction translator is sent as a
/// control transfer, as FreeBSD does: the hub keeps the result of a
/// non-periodic split until it is fetched, while a periodic one must be
/// fetched within a few microframes, which a loop with other work cannot
/// promise.
pub fn hcchar(ep: &Endpoint, dir: Dir, frame: u32) -> u32 {
    let kind = match ep.kind {
        Kind::Interrupt if ep.tt.is_some() => Kind::Control,
        k => k,
    };
    let (kind, periodic) = match kind {
        Kind::Control => (0, false),
        Kind::Bulk => (2, false),
        Kind::Interrupt => (3, true),
    };
    let mut v = CHANNEL_ENABLE
        | u32::from(ep.address & 0x7f) << 22
        | 1 << 20 // one packet per (micro)frame
        | kind << 18
        | u32::from(ep.number & 0xf) << 11
        | u32::from(ep.max_packet & 0x7ff);
    if ep.speed == Speed::Low {
        v |= 1 << 17;
    }
    if dir == Dir::In {
        v |= 1 << 15;
    }
    if periodic && frame & 1 == 0 {
        v |= ODD_FRAME;
    }
    v
}

/// HCSPLT: 0 without a transaction translator.
pub fn hcsplt(ep: &Endpoint) -> u32 {
    ep.tt.map_or(0, |tt| {
        // Bits 15:14 = 3: the whole payload in one transaction.
        1 << 31 | 3 << 14 | u32::from(tt.hub & 0x7f) << 7 | u32::from(tt.port & 0x7f)
    })
}

/// HCSPLT bit: this is the complete-split.
pub const COMPLETE_SPLIT: u32 = 1 << 16;

/// Packets for `len` bytes; an empty transfer is one empty packet.
#[expect(clippy::cast_possible_truncation, reason = "a transfer is far smaller")]
pub fn packets(len: usize, max_packet: u16) -> u32 {
    len.div_ceil(usize::from(max_packet.max(1))).max(1) as u32
}

/// Packets that brought `len` of the `wanted` bytes (whole packets). A
/// read that ends early ends with a short packet, which may be empty.
#[expect(clippy::cast_possible_truncation, reason = "a transfer is far smaller")]
pub fn packets_received(len: usize, wanted: usize, max_packet: u16) -> u32 {
    if len < wanted {
        (len / usize::from(max_packet.max(1))) as u32 + 1
    } else {
        packets(len, max_packet)
    }
}

/// HCTSIZ for `len` bytes.
#[expect(clippy::cast_possible_truncation, reason = "a transfer is far smaller")]
pub fn hctsiz(len: usize, packets: u32, pid: Pid) -> u32 {
    let pid = match pid {
        Pid::Data0 => 0,
        Pid::Data1 => 2,
        Pid::Setup => 3,
    };
    pid << 29 | (packets & 0x3ff) << 19 | (len as u32 & 0x7_ffff)
}

/// Bytes HCTSIZ says are still missing.
pub fn bytes_left(hctsiz: u32) -> usize {
    (hctsiz & 0x7_ffff) as usize
}

/// Packets HCTSIZ says are still missing.
pub fn packets_left(hctsiz: u32) -> u32 {
    hctsiz >> 19 & 0x3ff
}

/// HCINT: why a channel stopped.
#[expect(missing_docs, reason = "the controller's own names")]
pub mod hcint {
    pub const COMPLETE: u32 = 1 << 0;
    pub const HALTED: u32 = 1 << 1;
    pub const AHB_ERROR: u32 = 1 << 2;
    pub const STALL: u32 = 1 << 3;
    pub const NAK: u32 = 1 << 4;
    pub const ACK: u32 = 1 << 5;
    pub const NYET: u32 = 1 << 6;
    pub const TRANSACTION_ERROR: u32 = 1 << 7;
    pub const BABBLE: u32 = 1 << 8;
    pub const FRAME_OVERRUN: u32 = 1 << 9;
    pub const TOGGLE_ERROR: u32 = 1 << 10;
}

/// Which part of a transfer a channel is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// No transaction translator.
    Whole,
    /// The first half of a split transaction.
    StartSplit,
    /// The complete-split, asked for `u8` times without an answer so far.
    CompleteSplit(u8),
}

impl Part {
    /// For a place that holds numbers only.
    pub fn to_bits(self) -> u32 {
        match self {
            Part::Whole => 0,
            Part::StartSplit => 1,
            Part::CompleteSplit(n) => 2 + u32::from(n),
        }
    }

    /// The reverse of [`to_bits`](Self::to_bits).
    pub fn from_bits(bits: u32) -> Part {
        match bits {
            0 => Part::Whole,
            1 => Part::StartSplit,
            n => Part::CompleteSplit(u8::try_from(n - 2).unwrap_or(u8::MAX)),
        }
    }
}

/// What a channel is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Free.
    Idle,
    /// A transfer is on its way.
    Running,
    /// Told to stop, not halted yet.
    Stopping,
    /// The transfer is complete.
    Done,
    /// It ended with nothing to say.
    Nak,
    /// The device refused.
    Stall,
    /// It failed.
    Error,
}

impl State {
    /// For a place that holds numbers only.
    pub fn to_bits(self) -> u32 {
        match self {
            State::Idle => 0,
            State::Running => 1,
            State::Stopping => 2,
            State::Done => 3,
            State::Nak => 4,
            State::Stall => 5,
            State::Error => 6,
        }
    }

    /// The reverse of [`to_bits`](Self::to_bits).
    pub fn from_bits(bits: u32) -> State {
        match bits {
            0 => State::Idle,
            1 => State::Running,
            2 => State::Stopping,
            3 => State::Done,
            4 => State::Nak,
            5 => State::Stall,
            _ => State::Error,
        }
    }

    /// Whether a transfer has ended and its result waits to be fetched.
    pub fn is_finished(self) -> bool {
        match self {
            State::Done | State::Nak | State::Stall | State::Error => true,
            State::Idle | State::Running | State::Stopping => false,
        }
    }
}

/// What to do after a channel halted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// The transfer is complete.
    Done,
    /// The device has nothing to say now: try again later.
    Nak,
    /// The device refuses.
    Stall,
    /// No answer, or a damaged one.
    Error,
    /// Wait [`SPLIT_WAIT_US`], then send a complete-split.
    CompleteSplit(u8),
}

/// Time between the parts of a split transaction: about one microframe.
pub const SPLIT_WAIT_US: u32 = 125;

/// Complete-splits sent for one transaction before giving up. A low-speed
/// packet of 8 bytes needs well under 1 ms on its bus, but the hub's
/// translator may first finish other work; this allows about 5 ms.
const MAX_COMPLETE_SPLITS: u8 = 40;

/// A channel that was told to stop halts within a few (micro)frames. After this time without
/// its interrupt, look what is wrong.
pub const HALT_TIME_US: u64 = 10_000;

/// A channel that was told this many times more to stop, [`HALT_TIME_US`] apart, and is still on
/// counts as stuck.
pub const STUCK_AFTER: u8 = 10;

/// What to do with a channel that was told to stop and has not reported that it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopping {
    /// It still has time.
    Wait,
    /// It has halted, and only the interrupt is missing: it can be used again.
    Halted,
    /// It is still on: tell it once more.
    TellAgain,
}

/// Decide from HCCHAR, so long after the channel was told to stop.
pub fn stopping(hcchar: u32, waited_us: u64) -> Stopping {
    if waited_us < HALT_TIME_US {
        Stopping::Wait
    } else if hcchar & CHANNEL_ENABLE == 0 {
        Stopping::Halted
    } else {
        Stopping::TellAgain
    }
}

/// Decide from HCINT at the halt.
pub fn after_halt(part: Part, int: u32) -> Next {
    use hcint::*;
    if int & STALL != 0 {
        return Next::Stall;
    }
    if int & COMPLETE != 0 && part != Part::StartSplit {
        return Next::Done;
    }
    if int & (AHB_ERROR | TRANSACTION_ERROR | BABBLE | TOGGLE_ERROR) != 0 {
        return Next::Error;
    }
    // Too late for its (micro)frame: nothing was sent, so try again.
    if int & (NAK | FRAME_OVERRUN) != 0 {
        return Next::Nak;
    }
    match part {
        Part::StartSplit if int & ACK != 0 => Next::CompleteSplit(0),
        Part::CompleteSplit(n) if int & NYET != 0 => {
            if n < MAX_COMPLETE_SPLITS {
                Next::CompleteSplit(n + 1)
            } else {
                Next::Error
            }
        }
        Part::CompleteSplit(_) if int & ACK != 0 => Next::Done,
        _ => Next::Error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tt;

    fn keyboard(tt: Option<Tt>) -> Endpoint {
        Endpoint {
            address: 5,
            number: 1,
            kind: Kind::Interrupt,
            speed: Speed::Low,
            max_packet: 8,
            tt,
        }
    }

    #[test]
    fn a_channel_that_does_not_halt() {
        let on = CHANNEL_ENABLE | CHANNEL_DISABLE;
        for hcchar in [0, on] {
            assert_eq!(stopping(hcchar, 0), Stopping::Wait);
            assert_eq!(stopping(hcchar, HALT_TIME_US - 1), Stopping::Wait);
        }
        assert_eq!(stopping(on, HALT_TIME_US), Stopping::TellAgain);
        assert_eq!(stopping(CHANNEL_DISABLE, HALT_TIME_US), Stopping::Halted);
    }

    #[test]
    fn numbers_and_back() {
        use State::{Done, Error, Idle, Nak, Running, Stall, Stopping};
        for state in [Idle, Running, Stopping, Done, Nak, Stall, Error] {
            assert_eq!(State::from_bits(state.to_bits()), state);
            let finished = [Done, Nak, Stall, Error].contains(&state);
            assert_eq!(state.is_finished(), finished, "{state:?}");
        }
        let splits = (0..=u8::MAX).map(Part::CompleteSplit);
        for part in [Part::Whole, Part::StartSplit].into_iter().chain(splits) {
            assert_eq!(Part::from_bits(part.to_bits()), part);
        }
    }

    #[test]
    fn channel_character() {
        let v = hcchar(&keyboard(None), Dir::In, 6);
        assert_eq!(v & 0x7ff, 8);
        assert_eq!((v >> 11) & 0xf, 1);
        assert_ne!(v & 1 << 15, 0, "IN");
        assert_ne!(v & 1 << 17, 0, "low speed");
        assert_eq!((v >> 18) & 3, 3, "interrupt");
        assert_eq!((v >> 22) & 0x7f, 5);
        assert_ne!(v & ODD_FRAME, 0, "frame 6: run in 7");
        assert_eq!(hcchar(&keyboard(None), Dir::In, 7) & ODD_FRAME, 0);
        assert_eq!(hcchar(&keyboard(None), Dir::Out, 7) & 1 << 15, 0);
    }

    #[test]
    fn interrupt_through_a_translator_is_sent_as_control() {
        let ep = keyboard(Some(Tt { hub: 1, port: 3 }));
        let v = hcchar(&ep, Dir::In, 6);
        assert_eq!((v >> 18) & 3, 0);
        assert_eq!(v & ODD_FRAME, 0);
        assert_eq!(hcsplt(&ep), 0x8000_c083);
        assert_eq!(hcsplt(&keyboard(None)), 0);
    }

    #[test]
    fn transfer_size() {
        assert_eq!(packets(0, 64), 1);
        assert_eq!(packets(64, 64), 1);
        assert_eq!(packets(65, 64), 2);
        assert_eq!(packets_received(1024, 8192, 512), 3, "an empty one last");
        assert_eq!(packets_received(1025, 8192, 512), 3);
        assert_eq!(packets_received(8192, 8192, 512), 16);
        assert_eq!(packets_received(0, 8192, 512), 1);
        assert_eq!(packets_received(0, 0, 64), 1);
        assert_eq!(hctsiz(8, 1, Pid::Setup), 3 << 29 | 1 << 19 | 8);
        assert_eq!(bytes_left(hctsiz(130, 3, Pid::Data1)), 130);
        assert_eq!(packets_left(hctsiz(130, 3, Pid::Data1)), 3);
    }

    #[test]
    fn writing_the_port_back_changes_nothing() {
        let v = hprt::POWER | hprt::CONNECTED | hprt::ENABLED | hprt::CHANGES;
        assert_eq!(hprt::keep(v), hprt::POWER | hprt::CONNECTED);
        assert_eq!(hprt::speed(1 << 17), Speed::Full);
        assert_eq!(hprt::speed(2 << 17), Speed::Low);
        assert_eq!(hprt::speed(0), Speed::High);
    }

    #[test]
    fn fifos_fit_or_are_refused() {
        assert_eq!(
            fifo_layout(4080),
            Some([0x306, 0x100_0306, 0x200_0406]),
            "each starts where the one before ends"
        );
        assert_eq!(fifo_layout(0x605), None);
    }

    #[test]
    fn plain_transfers() {
        use hcint::*;
        let whole = |i| after_halt(Part::Whole, i | HALTED);
        assert_eq!(whole(COMPLETE | ACK), Next::Done);
        assert_eq!(whole(NAK), Next::Nak);
        assert_eq!(whole(STALL), Next::Stall);
        assert_eq!(whole(TRANSACTION_ERROR), Next::Error);
        assert_eq!(whole(FRAME_OVERRUN), Next::Nak);
        assert_eq!(whole(0), Next::Error, "halted for no stated reason");
    }

    #[test]
    fn split_transactions() {
        use hcint::*;
        let start = |i| after_halt(Part::StartSplit, i | HALTED);
        assert_eq!(start(ACK), Next::CompleteSplit(0));
        assert_eq!(start(ACK | COMPLETE), Next::CompleteSplit(0));
        assert_eq!(start(NAK), Next::Nak, "translator busy");
        assert_eq!(start(TRANSACTION_ERROR), Next::Error);
        let complete = |n, i| after_halt(Part::CompleteSplit(n), i | HALTED);
        assert_eq!(complete(0, NYET), Next::CompleteSplit(1));
        assert_eq!(complete(MAX_COMPLETE_SPLITS, NYET), Next::Error);
        assert_eq!(complete(3, NAK), Next::Nak);
        assert_eq!(complete(3, ACK | COMPLETE), Next::Done);
        assert_eq!(complete(3, STALL), Next::Stall);
    }
}
