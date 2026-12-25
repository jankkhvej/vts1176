// Modified for VTS1176: whole numbers in place of `f64`. The ARM1176's floating point unit needs
// support code for some values (subnormal numbers), which our kernel does not have.
#![cfg_attr(not(test), deny(clippy::float_arithmetic))]

use crate::{
    tcp::RttEstimator,
    time::{Duration, Instant},
};

use super::Controller;

// Constants for the Cubic congestion control algorithm.
// See RFC 9438.
// β_cubic = 0.7 is in `reduced`, C = 0.4 in `recompute_k` and `w_cubic`.
// RFC 9438 §4.3: α_cubic = 3(1-β)/(1+β) = 9/17 for β=0.7, as numerator and denominator.
const ALPHA_CUBIC: (u64, u64) = (9, 17);
// `w_est` is in parts of a byte, because an ACK may add less than one.
const W_EST_ONE: u64 = 1024;
// Times beyond this (17 minutes) count as this, so that the cube of a difference fits.
const MAX_MS: u64 = 1_000_000;

const DEFAULT_MSS: usize = 1024;

#[derive(Debug)]
pub struct Cubic {
    w_max: usize, // window size prior to loss
    cwnd: usize,
    mss: usize,
    ssthresh: usize,
    rwnd: usize,
    k: u64,            // cubic curve offset in milliseconds; depends only on w_max and mss
    w_est: u64,        // in 1/W_EST_ONE bytes; RFC 9438 §4.3 reno-friendly window, integrated per ACK
    cwnd_prior: usize, // cwnd at the most recent congestion event; gates α_cubic

    recovery_start: Option<Instant>,
    in_fast_recovery: bool,
    // Set on RTO, cleared when new data is ACKed. While set, further RTOs
    // are retransmissions of the same segment and must not reduce ssthresh
    // again (RFC 5681 section 3.1).
    in_rto_recovery: bool,
    idle_start: Option<Instant>, // RFC 9438 §4.2: when in-flight last hit 0
}

impl Cubic {
    pub fn new() -> Cubic {
        let mut cubic = Cubic {
            w_max: DEFAULT_MSS * 2,
            cwnd: DEFAULT_MSS * 2,
            mss: DEFAULT_MSS,
            rwnd: 64 * DEFAULT_MSS,
            ssthresh: usize::MAX,
            k: 0,
            w_est: (DEFAULT_MSS * 2) as u64 * W_EST_ONE,
            cwnd_prior: DEFAULT_MSS * 2,

            recovery_start: None,
            in_fast_recovery: false,
            in_rto_recovery: false,
            idle_start: None,
        };
        cubic.recompute_k();
        cubic
    }

    // K = cbrt(w_max * (1 - beta) / C) ^ 1/3
    fn recompute_k(&mut self) {
        // (1 - beta) / C is 3/4, and a second cubed is 10^9 milliseconds cubed.
        self.k = cube_root(self.w_max as u64 * 750_000_000 / self.mss.max(1) as u64);
    }

    // RFC 9438 §4.2: W_cubic(t) = C(t - K)^3 + w_max in bytes, `t` in milliseconds since the
    // start of the recovery phase.
    fn w_cubic(&self, t: u64) -> u64 {
        let d = t.min(MAX_MS) as i64 - self.k.min(MAX_MS) as i64;
        // C is 4/10. In two steps, so that it fits: up to 10^12, times up to 4 * 65535.
        let growth = d * d * d / 1_000_000 * (4 * self.mss as i64) / 10_000;
        (self.w_max as u64).saturating_add_signed(growth)
    }

    // RFC 9438 §4.2: subtract the most recent idle period from t by sliding
    // recovery_start forward by the idle duration.
    fn absorb_idle(&mut self, now: Instant) {
        if let (Some(idle), Some(start)) = (self.idle_start, self.recovery_start)
            && now >= idle
        {
            self.recovery_start = Some(start + (now - idle));
        }
        self.idle_start = None;
    }
}

impl Controller for Cubic {
    fn window(&self) -> usize {
        self.cwnd
    }

    fn on_ack(&mut self, now: Instant, len: usize, in_flight: usize, rtt: &RttEstimator) {
        let segment = len.min(self.mss);

        self.absorb_idle(now);

        if in_flight == 0 {
            self.idle_start = Some(now);
        }

        // RFC 9438 only acts on ACKs of new data. The socket also notifies us
        // of accepted segments that acknowledge nothing (window updates, data
        // segments from the remote): those must not exit fast recovery nor
        // grow the window.
        if len == 0 {
            return;
        }

        // New data was ACKed: a timer-based loss episode, if any, is over.
        self.in_rto_recovery = false;

        // First new-data-ack exits fast recovery and deflates `cwnd`
        if self.in_fast_recovery {
            self.in_fast_recovery = false;
            self.cwnd = self.ssthresh;
            self.w_est = self.cwnd as u64 * W_EST_ONE;
            return;
        } else if self.cwnd < self.ssthresh {
            // Slow start: increase `cwnd` by 1 MSS per ACK.
            self.cwnd = self.cwnd.saturating_add(segment).min(self.rwnd).max(self.mss);
            return;
        }

        // ca: RFC 9438 §4.2 and §4.3: Calculate W_cubic and W_est. Use whichever grows faster.
        let recovery_start = match self.recovery_start {
            Some(t) => t,
            None => {
                // RFC 9438 §4.8: set W_max = cwnd and K = 0 at start of CA
                self.w_max = self.cwnd;
                self.k = 0;
                self.w_est = self.cwnd as u64 * W_EST_ONE;
                self.recovery_start = Some(now);
                now
            }
        };

        // Elapsed time since the start of the recovery phase, in milliseconds.
        let Some(t) = now.checked_duration_since(recovery_start) else {
            return;
        };
        let t = u64::from(t.as_millis());
        let cwnd = self.cwnd.max(1) as u64;

        // RFC 9438 §4.3: use cubic function to get suggested cwnd.
        let w_cubic = self.w_cubic(t);

        // RFC 9438 §4.3: advance our reno-like suggested cwnd.
        // When cwnd exceeds prior cwnd, change α_cubic to match Reno's AIMD.
        let w_est = {
            let (num, den) = if self.w_est >= self.cwnd_prior as u64 * W_EST_ONE {
                (1, 1)
            } else {
                ALPHA_CUBIC
            };

            self.w_est += self.mss as u64 * segment as u64 * W_EST_ONE * num / (cwnd * den);
            self.w_est / W_EST_ONE
        };

        // RFC 9438 §4.3: use the suggested window that grows fastest.
        if w_cubic < w_est {
            self.cwnd = (w_est as usize).min(self.rwnd).max(self.mss);
            return;
        }

        // RFC 9438 §4.2: the congestion window target is W_cubic one RTT into the future.
        let w_cubic_target = {
            // Floor srtt at 1ms to ensure sub-ms RTTs don't ruin the lookahead.
            let srtt = rtt.smoothed_rtt().max(Duration::from_millis(1));

            let raw = self.w_cubic(t + u64::from(srtt.as_millis()));
            raw.min(cwnd + cwnd / 2) // clamp to avoid increasing faster than slow-start would
        };

        // TODO: clamps to 0 on small w_cubic_target (i.e. close to plateau)
        // add additional counter (linux `cwnd_cnt`?) to track "lost" bytes
        // In 64 bits: half of a very large window times a segment is more than 32.
        let increment = w_cubic_target.saturating_sub(cwnd) * segment as u64 / cwnd;
        self.cwnd = (self.cwnd + increment as usize).min(self.rwnd).max(self.mss);
    }

    fn on_dup_ack(&mut self, _now: Instant, len: usize, _in_flight: usize) {
        if self.in_fast_recovery {
            self.cwnd = self.cwnd.saturating_add(len).min(self.rwnd).max(self.mss);
        }
    }

    fn post_transmit(&mut self, now: Instant, _len: usize) {
        self.absorb_idle(now);
    }

    fn on_loss(&mut self, now: Instant, in_flight: usize) {
        self.idle_start = None;
        // Only cut window size on first entrance to fast recovery.
        if !self.in_fast_recovery {
            // RFC 9438 §4.3: remember the cwnd at this congestion event so W_est can
            // detect when it has recovered and switch α_cubic to 1.
            self.cwnd_prior = self.cwnd;

            // TODO: Make this optional?
            // RFC recommends (SHOULD) disabling if only a single CUBIC flow is on a network.
            //
            // RFC 9438.4.7: Fast Convergence
            // If loss happened at a smaller cwnd than before, it indicates a new flow.
            // Reduce the cubic plateau more than usual to create headroom.
            self.w_max = if self.cwnd < self.w_max {
                // (1 + beta) / 2
                (self.cwnd as u64 * 17 / 20) as usize
            } else {
                self.cwnd
            };

            self.ssthresh = reduced(in_flight).max(2 * self.mss);
            self.cwnd = self.ssthresh.min(self.rwnd).saturating_add(3 * self.mss);

            self.recovery_start = Some(now);
            self.in_fast_recovery = true;
            self.recompute_k();
        }
    }

    fn on_rto(&mut self, _now: Instant, in_flight: usize) {
        // RFC 5681: when the retransmission timer fires for a segment that has
        // already been retransmitted by the timer (no new data was ACKed since
        // the previous RTO), ssthresh is held constant.
        if !self.in_rto_recovery {
            self.ssthresh = reduced(in_flight).max(2 * self.mss);
            self.in_rto_recovery = true;
        }

        self.cwnd = self.mss;
        self.cwnd_prior = in_flight;

        // RFC 9438 §4.8: defer W_max and K reset to the start of the next CA stage.
        self.recovery_start = None;
        self.in_fast_recovery = false;
        self.idle_start = None;
    }

    fn set_mss(&mut self, mss: usize) {
        self.mss = mss;
        self.recompute_k();
    }

    fn set_remote_window(&mut self, remote_window: usize) {
        if self.rwnd < remote_window {
            self.rwnd = remote_window;
        }
    }
}

/// The window after a loss: beta_cubic = 0.7 of it.
fn reduced(window: usize) -> usize {
    (window as u64 * 7 / 10) as usize
}

/// The cube root, rounded down: bit by bit from the top, 22 of them.
fn cube_root(a: u64) -> u64 {
    // The cube of 2^22 does not fit; the root of `u64::MAX` is 2642245.
    (0..22).rev().fold(0u64, |root, bit| {
        let next = root | 1 << bit;
        match next.checked_pow(3) {
            Some(cube) if cube <= a => next,
            _ => root,
        }
    })
}

#[cfg(test)]
mod test {
    use crate::{tcp::RttEstimator, time::Instant};

    use super::*;

    const MSS: usize = 1024;

    fn ack(cubic: &mut Cubic, len: usize, now: Instant) {
        cubic.on_ack(now, len, cubic.window().saturating_sub(MSS), &rtte())
    }

    fn rtte() -> RttEstimator {
        RttEstimator::default()
    }

    #[test]
    fn congestion_avoidance_works() {
        let mut cubic = Cubic::new();
        cubic.set_mss(MSS);
        cubic.w_max = MSS * 32;
        cubic.recompute_k();

        // Post-fast-recovery state: cwnd = ssthresh ≈ w_max * beta.
        cubic.cwnd = (MSS * 32 * 7) / 10;
        cubic.ssthresh = cubic.cwnd;
        cubic.recovery_start = Some(Instant::from_millis(0));

        // CA at small time intervals should grow by less than 1 MSS per ACK.
        for i in 1..10 {
            let initial_cwnd = cubic.window();
            ack(&mut cubic, MSS, Instant::from_millis(i));
            assert!(cubic.window() < initial_cwnd + MSS);
        }

        // CA approaches w_max as t approaches K, and exceeds it past K.
        let pre = cubic.window();
        for i in 0..60 {
            ack(&mut cubic, MSS, Instant::from_millis(i * 100));
        }
        assert!(cubic.window() >= cubic.w_max);
        assert!(cubic.window() > pre);

        // RFC 9438 §4.2: the target is clamped to 1.5 * cwnd
        let pre = cubic.window();
        ack(&mut cubic, MSS, Instant::from_millis(100_000));
        assert!(cubic.window() <= pre + MSS);

        // CA should still cap at the receive window once enough ACKs accrue.
        for i in 0..200 {
            ack(&mut cubic, MSS, Instant::from_millis(100_000 + i * 100));
        }
        assert_eq!(cubic.window(), cubic.rwnd);
    }

    #[test]
    fn fast_recovery_works() {
        let mut cubic = Cubic::new();
        cubic.set_mss(MSS);
        cubic.cwnd = MSS * 32;

        // duplicate ACKs before fast recovery should do nothing
        let initial_cwnd = cubic.window();
        for _ in 0..3 {
            cubic.on_dup_ack(Instant::from_millis(0), MSS, initial_cwnd);
        }
        assert_eq!(cubic.window(), initial_cwnd);

        // we enter fast recovery upon minor loss (three duplicate ACKs).
        // ssthresh = flight_size * beta_cubic, cwnd = ssthresh + 3*MSS, recovery_start = now.
        // w_max = cwnd since the prior w_max (initial 2*MSS) is below cwnd.
        let in_flight = initial_cwnd / 2;
        let expected_ssthresh = reduced(in_flight);
        cubic.on_loss(Instant::from_millis(0), in_flight);
        assert_eq!(cubic.ssthresh, expected_ssthresh);
        assert_eq!(cubic.cwnd, expected_ssthresh + 3 * MSS);
        assert_eq!(cubic.w_max, initial_cwnd);
        assert!(cubic.in_fast_recovery);
        assert_eq!(cubic.recovery_start, Some(Instant::from_millis(0)));

        // in fast recovery, each dup-ACK should increase the cwnd by 1 MSS
        let initial_cwnd = cubic.window();
        for i in 0..3 {
            for _ in 0..3 {
                let initial_cwnd = cubic.window();
                cubic.on_dup_ack(Instant::from_millis(i), MSS, initial_cwnd);
                assert_eq!(cubic.window(), initial_cwnd + MSS);
            }

            // multiple loss events (trip-dup-ack) should not trigger additional fast recovery reductions
            let initial_cwnd = cubic.window();
            let initial_ssthresh = cubic.ssthresh;
            let initial_w_max = cubic.w_max;
            cubic.on_loss(Instant::from_millis(i), initial_cwnd);
            assert_eq!(cubic.window(), initial_cwnd);
            assert_eq!(cubic.ssthresh, initial_ssthresh);
            assert_eq!(cubic.w_max, initial_w_max);
        }
        assert_eq!(cubic.window(), initial_cwnd + MSS * 9);

        // a non-duplicate ACK exits fast recovery and deflates cwnd to ssthresh
        ack(&mut cubic, MSS, Instant::from_millis(10));
        assert_eq!(cubic.window(), cubic.ssthresh);
        assert!(!cubic.in_fast_recovery);
    }

    #[test]
    fn zero_length_ack_does_not_exit_fast_recovery() {
        let mut cubic = Cubic::new();
        cubic.set_mss(MSS);
        cubic.cwnd = MSS * 32;

        cubic.on_loss(Instant::from_millis(0), cubic.cwnd);
        assert!(cubic.in_fast_recovery);

        let cwnd = cubic.window();
        let ssthresh = cubic.ssthresh;

        // Accepted segments that acknowledge no new data (window updates,
        // data segments from the remote) must not end fast recovery or
        // change the window.
        ack(&mut cubic, 0, Instant::from_millis(1));
        assert!(cubic.in_fast_recovery);
        assert_eq!(cubic.window(), cwnd);
        assert_eq!(cubic.ssthresh, ssthresh);

        // The first ACK of new data still exits and deflates.
        ack(&mut cubic, MSS, Instant::from_millis(2));
        assert!(!cubic.in_fast_recovery);
        assert_eq!(cubic.window(), ssthresh);
    }

    #[test]
    fn repeated_rto_holds_ssthresh() {
        let mut cubic = Cubic::new();
        cubic.set_mss(MSS);
        cubic.cwnd = MSS * 32;

        // First RTO reduces ssthresh based on the flight size.
        cubic.on_rto(Instant::from_millis(0), MSS * 32);
        let ssthresh = cubic.ssthresh;
        assert_eq!(ssthresh, reduced(32 * MSS));

        // Until new data is ACKed, further RTOs are retransmissions of the
        // same segment and must hold ssthresh constant instead of collapsing
        // it towards the minimum.
        cubic.on_rto(Instant::from_millis(1), MSS);
        assert_eq!(cubic.ssthresh, ssthresh);

        // Once new data is ACKed, the next RTO is a fresh loss detection
        // and reduces ssthresh again.
        ack(&mut cubic, MSS, Instant::from_millis(2));
        cubic.on_rto(Instant::from_millis(3), MSS * 4);
        assert_eq!(cubic.ssthresh, reduced(4 * MSS));
    }

    #[test]
    fn slow_start_works() {
        let mut cubic = Cubic::new();
        cubic.set_mss(MSS);
        cubic.cwnd = MSS * 32;
        cubic.ssthresh = MSS * 16;

        // we enter slow start upon major loss (an RTO)
        // window resets to MSS, ssthresh becomes a fraction of the inflight bytes,
        // recovery_start is cleared so any later CA uses a fresh epoch,
        // and w_max is preserved (RFC 9438 §4.8 defers it to the next CA stage).
        let w_max_before_rto = cubic.w_max;
        let inflight = cubic.window();
        cubic.on_rto(Instant::from_millis(0), inflight);
        assert_eq!(cubic.ssthresh, reduced(inflight));
        assert_eq!(cubic.window(), MSS);
        assert!(!cubic.in_fast_recovery);
        assert_eq!(cubic.recovery_start, None);
        assert_eq!(cubic.w_max, w_max_before_rto);

        // slow start grows by at most the MSS per ack
        let initial_cwnd = cubic.window();
        for i in 0..10 {
            let initial_cwnd = cubic.window();
            let now = Instant::from_millis(i);
            ack(&mut cubic, MSS * 2, now);
            assert_eq!(cubic.window(), initial_cwnd + MSS);
        }
        assert_eq!(cubic.window(), initial_cwnd + MSS * 10);

        // slow start uses the number of ACKed bytes if they're less than the MSS
        let initial_cwnd = cubic.window();
        for i in 0..10 {
            let initial_cwnd = cubic.window();
            let now = Instant::from_millis(10 + i);
            ack(&mut cubic, MSS / 2, now);
            assert_eq!(cubic.window(), initial_cwnd + MSS / 2);
        }
        assert_eq!(cubic.window(), initial_cwnd + MSS / 2 * 10);

        // slow start transitions to congestion avoidance at ssthresh
        let initial_cwnd = cubic.window();
        cubic.ssthresh = initial_cwnd + MSS;
        ack(&mut cubic, MSS, Instant::from_millis(30));
        assert_eq!(cubic.window(), initial_cwnd + MSS);
        assert_eq!(cubic.ssthresh, initial_cwnd + MSS);
    }

    #[test]
    fn progress_to_ca_via_rto() {
        let mut cubic = Cubic::new();
        cubic.set_mss(MSS);

        let mut time = 0;

        // slow start from default state
        let initial_cwnd = cubic.window();
        for _ in 0..30 {
            time += 1;
            ack(&mut cubic, MSS, Instant::from_millis(time));
        }
        assert_eq!(cubic.window(), initial_cwnd + MSS * 30);
        assert!(cubic.window() < cubic.ssthresh);

        // rto: cwnd resets to MSS and sstresh reduces
        let rto_cwnd = cubic.window();
        cubic.on_rto(Instant::from_millis(time), rto_cwnd);
        assert_eq!(cubic.window(), MSS);
        assert_eq!(cubic.ssthresh, reduced(rto_cwnd));

        // slow start again until cwnd reaches new ssthresh
        while cubic.window() < cubic.ssthresh {
            time += 1;
            let initial_cwnd = cubic.window();
            ack(&mut cubic, MSS, Instant::from_millis(time));
            assert_eq!(cubic.window(), initial_cwnd + MSS);
        }
        assert!(cubic.window() >= cubic.ssthresh);
        assert!(cubic.window() < cubic.ssthresh + MSS);

        // ca: first CA ACK starts a fresh epoch with W_max = cwnd and K = 0.
        time += 1;
        let cwnd_at_ca_entry = cubic.window();
        ack(&mut cubic, MSS, Instant::from_millis(time));
        assert_eq!(cubic.w_max, cwnd_at_ca_entry);
        assert_eq!(cubic.k, 0);
        assert!(cubic.window() >= cwnd_at_ca_entry);
    }

    #[test]
    fn progress_to_ca_via_loss() {
        let mut cubic = Cubic::new();
        cubic.set_mss(MSS);

        let mut time = 0;

        // slow start from default state
        let initial_cwnd = cubic.window();
        for _ in 0..30 {
            time += 1;
            ack(&mut cubic, MSS, Instant::from_millis(time));
        }
        assert_eq!(cubic.window(), initial_cwnd + MSS * 30);
        assert!(cubic.window() < cubic.ssthresh);

        // dup ACKs: ssthresh = cwnd * beta, cwnd = ssthresh + 3*MSS, recovery_start = now
        time += 1;
        let loss_cwnd = cubic.window();
        let expected_ssthresh = reduced(loss_cwnd);
        cubic.on_loss(Instant::from_millis(time), loss_cwnd);
        assert_eq!(cubic.ssthresh, expected_ssthresh);
        assert_eq!(cubic.window(), expected_ssthresh + 3 * MSS);
        assert!(cubic.in_fast_recovery);
        assert_eq!(cubic.recovery_start, Some(Instant::from_millis(time)));

        // inflate cwnd on each duplicate ACK
        for _ in 0..9 {
            time += 1;
            let initial_cwnd = cubic.window();
            cubic.on_dup_ack(Instant::from_millis(time), MSS, cubic.cwnd);
            assert_eq!(cubic.window(), initial_cwnd + MSS);
        }

        // non-duplicate ACK deflates cwnd to ssthresh
        time += 1;
        ack(&mut cubic, MSS, Instant::from_millis(time));
        assert_eq!(cubic.window(), expected_ssthresh);
        assert!(!cubic.in_fast_recovery);

        // ca: subsequent ACKs follow the cubic curve
        time += 1;
        let initial_cwnd = cubic.window();
        ack(&mut cubic, MSS, Instant::from_millis(time));
        assert!(cubic.window() >= initial_cwnd);
    }

    #[test]
    fn fast_convergence_reduces_w_max() {
        let mut cubic = Cubic::new();
        cubic.set_mss(MSS);
        cubic.w_max = MSS * 50;
        cubic.cwnd = MSS * 30;

        // Loss while cwnd < w_max (a new competing flow) should pull w_max down.
        let w_max_prev = cubic.w_max;
        cubic.on_loss(Instant::from_millis(0), cubic.cwnd);
        assert!(cubic.w_max < w_max_prev);
    }

    #[test]
    fn test_cube_root() {
        for a in (0..2_000_000).step_by(99).chain([7, 8, 26, 27, u64::MAX - 1, u64::MAX]) {
            let root = u128::from(cube_root(a));
            assert!(root.pow(3) <= a.into() && (root + 1).pow(3) > a.into(), "{a}: {root}");
        }
    }

    /// RFC 9438 §4.3: where the cubic curve is slower, 9/17 of a segment more in each round trip,
    /// and a whole one once the window of the last loss is reached.
    #[test]
    fn grows_like_reno_on_short_ways() {
        let mut cubic = Cubic::new();
        cubic.set_mss(MSS);
        cubic.set_remote_window(1000 * MSS);
        cubic.cwnd = 100 * MSS;
        cubic.on_loss(Instant::from_millis(0), 100 * MSS);
        ack(&mut cubic, MSS, Instant::from_millis(0));
        assert_eq!(cubic.window(), 70 * MSS);
        let round_trip = |cubic: &mut Cubic| {
            for _ in 0..cubic.window() / MSS {
                ack(cubic, MSS, Instant::from_millis(1));
            }
        };
        for _ in 0..34 {
            round_trip(&mut cubic);
        }
        assert!((87 * MSS..=88 * MSS).contains(&cubic.window()), "{}", cubic.window());
        for _ in 0..23 {
            round_trip(&mut cubic);
        }
        let window = cubic.window();
        assert!((99 * MSS..=101 * MSS).contains(&window), "{window}");
        for _ in 0..20 {
            round_trip(&mut cubic);
        }
        assert!((window + 19 * MSS..=window + 21 * MSS).contains(&cubic.window()));
    }

    /// The same curve as with the formulas of RFC 9438 in floating point.
    #[test]
    fn curve_as_in_floating_point() {
        let mut cubic = Cubic::new();
        for mss in [1, 536, 1024, 1460, 65535] {
            for w_max in [0, 1, mss, 10 * mss, 64 * 1024, 16 << 20, 1 << 30] {
                cubic.w_max = w_max;
                cubic.set_mss(mss);
                let c = 0.4 * mss as f64;
                let k = (w_max as f64 * 0.3 / c).cbrt();
                assert!((cubic.k as f64 / 1000.0 - k).abs() <= 0.001, "k for {w_max} {mss}");
                for t in [0, 1, 20, 999, 5_000, 60_000, 600_000] {
                    // With the same K, because a millisecond more or less is a lot far away from it.
                    let expected = c * (t as f64 / 1000.0 - cubic.k as f64 / 1000.0).powi(3) + w_max as f64;
                    let got = cubic.w_cubic(t) as f64;
                    // The cube is cut to a thousandth of a second cubed.
                    let error = 1.0 + 0.001 * c + expected.abs() * 1e-9;
                    assert!(
                        (got - expected.max(0.0)).abs() <= error,
                        "{got}, not {expected}, at {t} for {w_max} {mss}"
                    );
                }
            }
        }
    }

    /// Nothing that a host can bring about overflows: windows of up to 1 GB, any size of segment,
    /// long pauses.
    #[test]
    fn extreme_values() {
        for mss in [1, 48, 1460, 65535] {
            let mut cubic = Cubic::new();
            cubic.set_mss(mss);
            cubic.set_remote_window(1 << 30);
            // The clock starts again at 0 after 2^32 ms.
            for start in [0u32, u32::MAX - 500] {
                cubic.cwnd = 1 << 30;
                cubic.on_loss(Instant::from_millis(start), 1 << 30);
                for t in [0, 1, 1000, 5_000_000, 2_000_000_000] {
                    for _ in 0..3 {
                        let now = Instant::from_millis(start.wrapping_add(t));
                        cubic.on_ack(now, 1 << 30, 1, &rtte());
                        let window = cubic.window();
                        assert!((mss..=1 << 30).contains(&window), "{window}");
                    }
                }
                cubic.on_rto(Instant::from_millis(start), 0);
                assert_eq!(cubic.window(), mss);
            }
        }
    }
}
