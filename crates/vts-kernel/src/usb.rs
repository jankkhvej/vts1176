//! The BCM2835's USB host controller (Synopsys DWC2) for `vts_usb`.
//!
//! Buffer DMA: a channel moves a whole transfer by itself and interrupts
//! once, when it halts. The interrupt handler only notes the result, or
//! carries a split transaction to its next part; start-of-frame interrupts
//! stay off, and the wait between the parts comes from the system timer
//! (`timer::alarm`). The main loop picks results up in `Host::poll`.
//!
//! Register values are in `vts_usb::dwc2`, with their sources. The set-up
//! order follows Plan 9 `usbdwc.c` (MIT) and FreeBSD `dwc_otg.c`
//! (BSD-2-Clause).

use core::sync::atomic::{AtomicU32, Ordering};

use vts_board::intc::Irq;
use vts_usb::dwc2::{
    self, Next, Part, State, Stopping, gahbcfg, gint, grstctl, gusbcfg, hcfg, hcint, hprt, reg,
};
use vts_usb::host::CHANNELS;
use vts_usb::host::net::{RX_CHANNEL, TX_CHANNEL, capacity};
use vts_usb::{Controller, Dir, Endpoint, MAX_TRANSFER, Outcome, Pid, RootPort, Speed};

use crate::mmio::{self, Reg};
use crate::once::TakeOnce;
use crate::{cpu, irq, mailbox, timer};

/// USB controller interrupt. The data sheet does not name it (see `timer::IRQ`).
pub(crate) const IRQ: Irq = Irq::Gpu(9);

const BASE: Reg = Reg::at(dwc2::OFFSET);
const ALL_CHANNELS: u32 = (1 << CHANNELS) - 1;

/// Longest wait for each step of the set-up.
const SETUP_US: u64 = 100_000;

// Shared with the interrupt handler. One core, and the handler runs with
// IRQs masked: plain loads and stores are enough there; the main loop masks
// IRQs where it reads and writes back.
/// A [`State`] as a number, which is `Idle` when it is 0.
static STATE: [AtomicU32; CHANNELS] = [const { AtomicU32::new(0) }; CHANNELS];
/// A [`Part`] as a number.
static PART: [AtomicU32; CHANNELS] = [const { AtomicU32::new(0) }; CHANNELS];
/// HCTSIZ at the end.
static LEFT: [AtomicU32; CHANNELS] = [const { AtomicU32::new(0) }; CHANNELS];
/// Channels whose complete-split is due at the next alarm.
static SPLITS_DUE: AtomicU32 = AtomicU32::new(0);
/// Interrupts taken, for the log.
pub(crate) static INTERRUPTS: AtomicU32 = AtomicU32::new(0);
/// Why transfers failed: HCINT of the last error, for the log.
pub(crate) static LAST_ERROR: AtomicU32 = AtomicU32::new(0);

/// DMA buffers, whole cache lines each.
#[repr(C, align(32))]
struct Buffer<const N: usize>([u8; N]);
const SMALL: usize = CHANNELS - 2;
static mut BUFFERS: [Buffer<MAX_TRANSFER>; SMALL] = [const { Buffer([0; MAX_TRANSFER]) }; SMALL];
static mut TX_BUFFER: Buffer<{ capacity(TX_CHANNEL) }> = Buffer([0; _]);
static mut RX_BUFFER: Buffer<{ capacity(RX_CHANNEL) }> = Buffer([0; _]);
const _: () = {
    assert!(TX_CHANNEL == SMALL && RX_CHANNEL == SMALL + 1);
    let mut ch = 0;
    while ch < CHANNELS {
        assert!(capacity(ch).is_multiple_of(cpu::CACHE_LINE));
        ch += 1;
    }
};

/// The buffer of a channel; it is `capacity(ch)` bytes long.
fn buffer(ch: usize) -> *mut u8 {
    match ch {
        TX_CHANNEL => (&raw mut TX_BUFFER).cast(),
        RX_CHANNEL => (&raw mut RX_BUFFER).cast(),
        // SAFETY: only the address is computed, and the index is checked.
        _ => unsafe { (&raw mut BUFFERS[ch]).cast() },
    }
}

/// The controller and its buffers, for the one [`Usb`].
static CONTROLLER: TakeOnce<()> = TakeOnce::new(());

fn read(offset: usize) -> u32 {
    mmio::read(BASE.plus(offset))
}

fn write(offset: usize, value: u32) {
    mmio::write(BASE.plus(offset), value);
}

/// Poll until `done`, at most [`SETUP_US`]. Boot only.
fn wait(mut done: impl FnMut() -> bool) -> bool {
    // The barriers between the two devices are in `now`.
    let end = timer::now() + SETUP_US;
    while !done() {
        if timer::now() > end {
            return false;
        }
    }
    true
}

#[derive(Debug)]
pub(crate) enum InitError {
    /// The firmware did not switch the controller on.
    NoPower,
    /// No DWC2 answers (the value of its id register).
    NotFound(#[expect(dead_code, reason = "shown by Debug")] u32),
    /// The core reset did not end.
    Reset,
    NotHostMode,
    /// Fewer channels or less FIFO memory than needed.
    TooSmall,
    /// Called twice.
    Taken,
}

/// What the controller says about itself.
pub(crate) struct Info {
    pub id: u32,
    pub channels: u32,
    pub fifo_words: u32,
}

/// A transfer as it was started.
#[derive(Clone, Copy)]
struct Started {
    dir: Dir,
    pid: Pid,
    max_packet: u16,
    len: usize,
}

/// A channel that was told to stop.
#[derive(Clone, Copy, Default)]
struct Stop {
    /// When it was told last.
    told: u64,
    /// It is in the log.
    logged: bool,
    /// Times it was told again.
    again: u8,
}

pub(crate) struct Usb {
    started: [Started; CHANNELS],
    stops: [Stop; CHANNELS],
    /// A channel that did not halt in time, for the log.
    stuck: Option<usize>,
    received: [usize; CHANNELS],
    moved: [u32; CHANNELS],
}

/// Switch the controller on, reset it and put it into host mode with power
/// on the root port. Takes about 60 ms; boot only.
pub(crate) fn init() -> Result<(Usb, Info), InitError> {
    if CONTROLLER.take().is_none() {
        return Err(InitError::Taken);
    }
    if !mailbox::power_on(mailbox::Device::Usb) {
        return Err(InitError::NoPower);
    }
    cpu::dmb();
    let id = read(reg::GSNPSID);
    if !dwc2::is_dwc2(id) {
        return Err(InitError::NotFound(id));
    }

    write(reg::GAHBCFG, 0);
    write(reg::GINTMSK, 0);
    let idle = || read(reg::GRSTCTL) & grstctl::AHB_IDLE != 0;
    let started = wait(idle) && {
        write(reg::GRSTCTL, grstctl::CORE_RESET);
        wait(|| read(reg::GRSTCTL) & grstctl::CORE_RESET == 0) && wait(idle)
    };
    if !started {
        return Err(InitError::Reset);
    }
    // The PHY selection stays as the firmware and the reset left it.
    let config = read(reg::GUSBCFG) & !(gusbcfg::FORCE_DEVICE | gusbcfg::SRP | gusbcfg::HNP);
    write(reg::GUSBCFG, config | gusbcfg::FORCE_HOST);
    cpu::dmb();
    // The mode takes up to 25 ms to change.
    timer::delay_ms(50);
    cpu::dmb();
    if !wait(|| read(reg::GINTSTS) & gint::HOST_MODE != 0) {
        return Err(InitError::NotHostMode);
    }
    write(reg::PCGCCTL, 0);
    let clock = read(reg::HCFG) & !(hcfg::FS_LS_ONLY | hcfg::CLOCK_MASK);
    write(reg::HCFG, clock | hcfg::CLOCK_48);

    let info = Info {
        id,
        channels: dwc2::channels(read(reg::GHWCFG2)),
        fifo_words: dwc2::fifo_words(read(reg::GHWCFG3)),
    };
    let fifos = dwc2::fifo_layout(info.fifo_words);
    let (Some([rx, tx, periodic]), true) = (fifos, info.channels >= CHANNELS as u32) else {
        return Err(InitError::TooSmall);
    };
    write(reg::GRXFSIZ, rx);
    write(reg::GNPTXFSIZ, tx);
    write(reg::HPTXFSIZ, periodic);
    for (flush, bit) in [
        (grstctl::FLUSH_TX | grstctl::ALL_TX, grstctl::FLUSH_TX),
        (grstctl::FLUSH_RX, grstctl::FLUSH_RX),
    ] {
        write(reg::GRSTCTL, flush);
        if !wait(|| read(reg::GRSTCTL) & bit == 0) {
            return Err(InitError::Reset);
        }
    }

    for ch in 0..CHANNELS {
        write(reg::hcint(ch), u32::MAX);
        write(reg::hcintmsk(ch), hcint::HALTED);
    }
    write(reg::HAINTMSK, ALL_CHANNELS);
    write(reg::GINTSTS, u32::MAX);
    write(reg::GINTMSK, gint::CHANNELS);
    write(
        reg::GAHBCFG,
        gahbcfg::DMA | gahbcfg::WAIT_AXI_WRITES | gahbcfg::GLOBAL_INTERRUPT,
    );
    write(reg::HPRT, hprt::keep(read(reg::HPRT)) | hprt::POWER);
    cpu::dmb();
    // A stale match from before a reset finds no split due and does nothing.
    irq::enable(timer::ALARM_IRQ);
    irq::enable(IRQ);

    let nothing = Started {
        dir: Dir::Out,
        pid: Pid::Data0,
        max_packet: 8,
        len: 0,
    };
    let usb = Usb {
        started: [nothing; CHANNELS],
        stops: [Stop::default(); CHANNELS],
        stuck: None,
        received: [0; CHANNELS],
        moved: [0; CHANNELS],
    };
    Ok((usb, info))
}

fn state(ch: usize) -> State {
    State::from_bits(STATE[ch].load(Ordering::Relaxed))
}

fn set_state(ch: usize, state: State) {
    STATE[ch].store(state.to_bits(), Ordering::Relaxed);
}

/// Whether a transfer has ended that [`Controller::poll`] was not asked
/// about yet.
pub(crate) fn finished() -> bool {
    (0..CHANNELS).any(|ch| state(ch).is_finished())
}

/// Called by the IRQ handler: channels have halted.
pub(crate) fn on_interrupt() {
    INTERRUPTS.store(
        INTERRUPTS.load(Ordering::Relaxed).wrapping_add(1),
        Ordering::Relaxed,
    );
    let halted = read(reg::HAINT) & ALL_CHANNELS;
    for ch in (0..CHANNELS).filter(|ch| halted & 1 << ch != 0) {
        let int = read(reg::hcint(ch));
        write(reg::hcint(ch), int);
        if int & hcint::HALTED == 0 {
            continue;
        }
        match state(ch) {
            State::Stopping => set_state(ch, State::Idle),
            State::Running => {
                let part = Part::from_bits(PART[ch].load(Ordering::Relaxed));
                let result = match dwc2::after_halt(part, int) {
                    Next::CompleteSplit(n) => {
                        PART[ch].store(Part::CompleteSplit(n).to_bits(), Ordering::Relaxed);
                        let due = SPLITS_DUE.load(Ordering::Relaxed) | 1 << ch;
                        SPLITS_DUE.store(due, Ordering::Relaxed);
                        cpu::dmb();
                        timer::alarm(dwc2::SPLIT_WAIT_US);
                        cpu::dmb();
                        continue;
                    }
                    Next::Done => State::Done,
                    Next::Nak => State::Nak,
                    Next::Stall => State::Stall,
                    Next::Error => {
                        LAST_ERROR.store(int, Ordering::Relaxed);
                        State::Error
                    }
                };
                LEFT[ch].store(read(reg::hctsiz(ch)), Ordering::Relaxed);
                // With what was stored before it, for the `Acquire` in `poll`.
                STATE[ch].store(result.to_bits(), Ordering::Release);
            }
            // Nothing is expected of it.
            State::Idle | State::Done | State::Nak | State::Stall | State::Error => {}
        }
    }
}

/// Called by the IRQ handler when the alarm goes off: send the
/// complete-splits that are due.
pub(crate) fn on_alarm() {
    let due = SPLITS_DUE.load(Ordering::Relaxed);
    SPLITS_DUE.store(0, Ordering::Relaxed);
    cpu::dmb();
    for ch in (0..CHANNELS).filter(|ch| due & 1 << ch != 0) {
        write(
            reg::hcsplt(ch),
            read(reg::hcsplt(ch)) | dwc2::COMPLETE_SPLIT,
        );
        let character = read(reg::hcchar(ch)) & !dwc2::CHANNEL_DISABLE;
        write(reg::hcchar(ch), character | dwc2::CHANNEL_ENABLE);
    }
    cpu::dmb();
}

impl Usb {
    /// A channel that did not halt in time since the last call.
    pub(crate) fn take_stuck(&mut self) -> Option<usize> {
        self.stuck.take()
    }

    /// A channel is wanted that was told to stop and has not reported that it did. Without this
    /// it would be lost for good if the interrupt never comes.
    fn look_after(&mut self, ch: usize) {
        let was_masked = cpu::irq_masked();
        cpu::disable_irq();
        // Unless the interrupt came just now.
        if state(ch) == State::Stopping {
            cpu::dmb();
            let character = read(reg::hcchar(ch));
            let now = timer::now();
            let next = dwc2::stopping(character, now - self.stops[ch].told);
            match next {
                Stopping::Wait => {}
                Stopping::Halted => set_state(ch, State::Idle),
                Stopping::TellAgain => {
                    write(reg::hcchar(ch), character | dwc2::CHANNEL_DISABLE);
                    self.stops[ch].told = now;
                    self.stops[ch].again = self.stops[ch].again.saturating_add(1);
                }
            }
            if next != Stopping::Wait && !self.stops[ch].logged {
                self.stops[ch].logged = true;
                self.stuck = Some(ch);
            }
            cpu::dmb();
        }
        if !was_masked {
            cpu::enable_irq();
        }
    }
}

impl Controller for Usb {
    fn root_port(&mut self) -> RootPort {
        cpu::dmb();
        let v = read(reg::HPRT);
        if v & hprt::CHANGES != 0 {
            write(reg::HPRT, hprt::keep(v) | v & hprt::CHANGES);
        }
        cpu::dmb();
        RootPort {
            connected: v & hprt::CONNECTED != 0,
            enabled: v & hprt::ENABLED != 0,
            speed: hprt::speed(v),
            changed: v & hprt::CONNECT_CHANGED != 0,
        }
    }

    fn root_reset(&mut self, on: bool) {
        cpu::dmb();
        let v = hprt::keep(read(reg::HPRT)) & !hprt::RESET;
        write(reg::HPRT, if on { v | hprt::RESET } else { v });
        cpu::dmb();
    }

    fn start(
        &mut self,
        ch: usize,
        ep: &Endpoint,
        dir: Dir,
        pid: Pid,
        out: &[u8],
        in_len: usize,
    ) -> bool {
        if state(ch) == State::Stopping {
            self.look_after(ch);
        }
        if state(ch) != State::Idle {
            return false;
        }
        let (address, room) = (buffer(ch) as usize, capacity(ch));
        let max = usize::from(ep.max_packet.max(1));
        let len = match dir {
            Dir::Out => {
                let n = out.len().min(room);
                // SAFETY: the channel is idle, so the controller does not
                // use its buffer, and only this struct (of which there is
                // one) touches the buffers on the CPU. `n` bytes fit.
                let to = unsafe { core::slice::from_raw_parts_mut(buffer(ch), n) };
                to.copy_from_slice(&out[..n]);
                n
            }
            // The controller receives whole packets.
            Dir::In => {
                let whole = in_len.next_multiple_of(max);
                if whole > room {
                    room / max * max
                } else {
                    whole
                }
            }
        };
        // For Out, the data must be in RAM; for In, no dirty line may be
        // written back over what arrives.
        cpu::clean_dcache(address, len.next_multiple_of(cpu::CACHE_LINE));
        // Nothing to read until this transfer is over.
        self.received[ch] = 0;
        self.started[ch] = Started {
            dir,
            pid,
            max_packet: ep.max_packet,
            len,
        };
        let splits = dwc2::hcsplt(ep);
        let part = if splits == 0 {
            Part::Whole
        } else {
            Part::StartSplit
        };
        PART[ch].store(part.to_bits(), Ordering::Relaxed);
        set_state(ch, State::Running);

        cpu::dmb();
        write(reg::hcint(ch), u32::MAX);
        write(
            reg::hctsiz(ch),
            dwc2::hctsiz(len, dwc2::packets(len, ep.max_packet), pid),
        );
        write(reg::hcdma(ch), mailbox::arm_to_bus(address));
        write(reg::hcsplt(ch), splits);
        let frame = read(reg::HFNUM);
        write(reg::hcchar(ch), dwc2::hcchar(ep, dir, frame));
        cpu::dmb();
        true
    }

    fn poll(&mut self, ch: usize) -> Option<Outcome> {
        // `Acquire`: what the handler stored before the result is read below.
        let result = State::from_bits(STATE[ch].load(Ordering::Acquire));
        if !result.is_finished() {
            return None;
        }
        set_state(ch, State::Idle);
        let s = self.started[ch];
        let hctsiz = LEFT[ch].load(Ordering::Relaxed);
        self.moved[ch] =
            dwc2::packets(s.len, s.max_packet).saturating_sub(dwc2::packets_left(hctsiz));
        Some(match result {
            State::Done => {
                let (len, packets) = match s.dir {
                    Dir::Out => (s.len, dwc2::packets(s.len, s.max_packet)),
                    Dir::In => {
                        let len = s.len.saturating_sub(dwc2::bytes_left(hctsiz));
                        // The lines are clean (see `start`); drop them, so
                        // the CPU reads what the controller wrote.
                        let room = len.next_multiple_of(cpu::CACHE_LINE);
                        // SAFETY: whole lines of the channel's buffer.
                        unsafe { cpu::invalidate_dcache(buffer(ch) as usize, room) };
                        (len, dwc2::packets_received(len, s.len, s.max_packet))
                    }
                };
                self.received[ch] = len;
                Outcome::Done {
                    len,
                    next: s.pid.after(packets),
                }
            }
            State::Nak => Outcome::Nak,
            State::Stall => Outcome::Stall,
            // The others are not finished.
            State::Error | State::Idle | State::Running | State::Stopping => Outcome::Error,
        })
    }

    fn packets_moved(&self, ch: usize) -> u32 {
        self.moved[ch]
    }

    fn data(&self, ch: usize) -> &[u8] {
        let len = self.received[ch].min(capacity(ch));
        // SAFETY: after a `start` there is nothing to read until the transfer
        // is over, and the borrow of `self` keeps `start` from being called,
        // so the controller does not write to the buffer meanwhile. `len`
        // bytes are inside it.
        unsafe { core::slice::from_raw_parts(buffer(ch), len) }
    }

    fn stuck(&self, ch: usize) -> bool {
        state(ch) == State::Stopping && self.stops[ch].again >= dwc2::STUCK_AFTER
    }

    fn cancel(&mut self, ch: usize) {
        let was_masked = cpu::irq_masked();
        cpu::disable_irq();
        match state(ch) {
            State::Running => {
                let due = SPLITS_DUE.load(Ordering::Relaxed);
                SPLITS_DUE.store(due & !(1 << ch), Ordering::Relaxed);
                cpu::dmb();
                let character = read(reg::hcchar(ch));
                if character & dwc2::CHANNEL_ENABLE != 0 {
                    // It halts a little later, with an interrupt.
                    set_state(ch, State::Stopping);
                    self.stops[ch] = Stop {
                        told: timer::now(),
                        logged: false,
                        again: 0,
                    };
                    write(reg::hcchar(ch), character | dwc2::CHANNEL_DISABLE);
                } else {
                    set_state(ch, State::Idle);
                }
                cpu::dmb();
            }
            State::Done | State::Nak | State::Stall | State::Error => set_state(ch, State::Idle),
            State::Idle | State::Stopping => {}
        }
        if !was_masked {
            cpu::enable_irq();
        }
    }
}

pub(crate) fn speed_name(speed: Speed) -> &'static str {
    match speed {
        Speed::High => "high",
        Speed::Full => "full",
        Speed::Low => "low",
    }
}
