//! Media-clock lock: the send path's half of the AES67 clock requirement.
//!
//! The ring is filled by the host in 480-frame blocks every 10 ms and drained
//! by the pacer one packet per send slot. The host's 48 kHz sample clock and
//! the PTP-referenced send grid are independent clocks, so the ring level
//! drifts by the clock difference (tens of ppm, ~23 ppm measured on this host)
//! unless the drain follows the host. This module holds the level on the
//! documented operating point with a slow PI servo and turns the ppm
//! correction into a fractional read position, so the consumed input rate
//! follows the correction without ever skipping or repeating a frame.
//!
//! Three measurement choices are deliberate and were wrong in the withdrawn
//! first attempt:
//!
//! - The measurement is the MEAN level over [WINDOW_SLOTS] slots, never the
//!   instantaneous level: the level is a 10 ms sawtooth (a 480-frame jump every
//!   ten slots) plus jitter, and the sawtooth is far larger than the drift.
//!   Five hundred slots is fifty whole 10 ms host-block periods, so the
//!   sawtooth cancels exactly instead of aliasing into the error.
//! - The rate is never inferred from block counts over short windows: at 5 s
//!   and one 480-frame block per 10 ms that quantises to +-2000 ppm.
//! - A starved ring never integrates. Below one packet the level says nothing
//!   about the clock, so the servo holds its last output and drops the partial
//!   window instead of winding the integrator towards its clamp.
//!
//! One limit is physical and worth stating: the level can only be sampled once
//! per send slot, so the block arrival phase inside a slot is invisible and the
//! window mean moves in steps of one packet (48 frames), not smoothly. The loop
//! holds the band within one slot of the 192..672 operating point and the
//! correction hunts a few ppm around the true drift; finer than that would need
//! sub-slot arrival times the send path never sees.
//!
//! The output is piecewise constant: the correction is updated once per window
//! and held in between, which is far below audibility and keeps the per-slot
//! path free of per-slot control work. With ppm = 0 the drain takes the integer
//! fast path and is bit-identical to Ring::consume.

use crate::rtp::ring::Ring;

/// Slots per measurement window: 500 ms at 1 ms ptime. 500 slots is fifty
/// whole 10 ms host blocks, so the block sawtooth cancels exactly.
pub(crate) const WINDOW_SLOTS: u32 = 500;

/// Ring level the loop holds, in frames: the midpoint of the documented
/// 192..672 frame band (192 at the block boundary trough, 672 just after a
/// block lands).
pub(crate) const TARGET_FRAMES: f64 = 432.0;

/// Hard limit on the drain correction, in ppm. Nominal host drift is tens of
/// ppm and the 4 ms cushion tolerates far less than this.
pub(crate) const PPM_LIMIT: f64 = 200.0;

/// Correction in ppm per frame of level error.
///
/// The plant is an integrator (the level integrates the rate difference) but
/// the measurement is coarse: the level is sampled once per slot, so the mean
/// steps by one packet (48 frames) rather than ramping. The loop is tuned
/// against that step, not against a continuous sensor. One ppm moves the level
/// by 48 kHz * 1e-6 = 0.048 frames/s, so a one-packet step (48 frames * KP =
/// 24 ppm) moves it at 1.15 frames/s -- just faster than a 20 ppm drift -- and
/// a stepped error is turned around within about one slip interval instead of
/// running away.
const KP: f64 = 0.5;

/// Correction in ppm per frame-second of accumulated level error. The integral
/// time KP / KI is 50 s, one slip interval at 20 ppm, so the correction settles
/// on the actual drift in about a minute.
const KI: f64 = 0.01;

/// Seconds covered by one window (500 slots of 1 ms).
const WINDOW_SECONDS: f64 = 0.5;

pub(crate) struct ClockServo {
    /// Samples per output packet, i.e. frames a nominal slot drains.
    samples: usize,
    channels: usize,
    /// The 192..672 operating point belongs to the 1 ms media profile: there a
    /// 480-frame host block is exactly ten slots. At 4 ms ptime the same block
    /// is two and a half slots, the identical gate holds a different band, and
    /// a fixed 432-frame target would drain the ring into under-runs. The servo
    /// therefore stays inert on that profile and the ring behaves exactly as
    /// before.
    engaged: bool,
    /// Interpolation source: one packet plus the extra frame it reads towards.
    /// Owned here so the per-slot path never allocates.
    scratch: Vec<f32>,
    /// Fractional read position inside the ring, in frames, always below one.
    phase: f64,
    /// Drain correction in ppm, piecewise constant between windows.
    ppm: f64,
    /// Integral of the level error, in frames x seconds.
    integral: f64,
    window_sum: f64,
    window_slots: u32,
    /// Mean level of the last completed window, for diagnostics.
    mean: f64,
    /// Completed windows, for diagnostics.
    windows: u64,
    /// Sampled-mean image of TARGET_FRAMES: see new().
    target: f64,
}

/// Diagnostics switch: `NSP_AES67_CLOCK_SERVO=off` keeps the measurement
/// (level mean, windows, ppm) but stops the servo from resampling the ring.
/// The session validation gate compares the frames the host produced with the
/// frames the send path consumed; a resampled consume drifts off that equality
/// by design, so the gate rejects any session that ran with the correction on.
fn correction_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        matches!(
            std::env::var("NSP_AES67_CLOCK_SERVO").as_deref(),
            Ok("off") | Ok("0")
        )
    })
}

impl ClockServo {
    pub(crate) fn new(samples: usize, channels: usize, sample_rate: u32) -> Self {
        Self {
            samples,
            channels,
            engaged: sample_rate == 48_000 && samples == 48,
            scratch: vec![0.0; (samples + 2) * channels],
            phase: 0.0,
            ppm: 0.0,
            integral: 0.0,
            window_sum: 0.0,
            window_slots: 0,
            mean: 0.0,
            windows: 0,
            // The level is sampled before the slot drains, so each sample sits
            // at the top of that slot's ramp. Over the 192..672 band those
            // samples average 432 + samples/2 (456 at 48 samples per slot).
            // Regulating the sampled mean to 432 itself would pull the whole
            // band down by half a packet and eat half of the 4 ms cushion, so
            // the loop holds the sampled-mean image of the 432-frame band.
            target: TARGET_FRAMES + samples as f64 / 2.0,
        }
    }

    /// Drops every trace of the previous stream. A fresh gate must never
    /// inherit a correction or a partial window from the old one.
    pub(crate) fn reset(&mut self) {
        self.phase = 0.0;
        self.ppm = 0.0;
        self.integral = 0.0;
        self.window_sum = 0.0;
        self.window_slots = 0;
        self.mean = 0.0;
        self.windows = 0;
    }

    /// One consumed slot: level_frames is the ring level sampled before the
    /// slot drains. Every WINDOW_SLOTS samples the mean becomes one PI update;
    /// the output stays constant in between.
    pub(crate) fn tick(&mut self, level_frames: usize) {
        if !self.engaged {
            return;
        }
        if level_frames < self.samples {
            // Starved: the level carries no clock information, and integrating
            // an empty ring is exactly how a servo runs away. Drop the partial
            // window so starved slots never bias the mean, and hold the output.
            self.window_sum = 0.0;
            self.window_slots = 0;
            return;
        }
        self.window_sum += level_frames as f64;
        self.window_slots += 1;
        if self.window_slots >= WINDOW_SLOTS {
            let mean = self.window_sum / f64::from(WINDOW_SLOTS);
            self.settle(mean);
            self.window_sum = 0.0;
            self.window_slots = 0;
        }
    }

    /// One PI update on a completed window mean.
    fn settle(&mut self, mean: f64) {
        self.mean = mean;
        self.windows = self.windows.saturating_add(1);
        let error = mean - self.target;
        let integral = self.integral + error * WINDOW_SECONDS;
        let candidate = KP * error + KI * integral;
        // Conditional integration plus a hard clamp: a saturated output must
        // not keep charging the integral, or the loop sits on the clamp long
        // after the level has come back.
        let saturated =
            (candidate > PPM_LIMIT && error > 0.0) || (candidate < -PPM_LIMIT && error < 0.0);
        if !saturated {
            let limit = PPM_LIMIT / KI;
            self.integral = integral.clamp(-limit, limit);
        }
        self.ppm = candidate.clamp(-PPM_LIMIT, PPM_LIMIT);
    }

    /// Produces exactly one output packet from the ring, resampling the input
    /// at the current correction, and returns true when the ring under-ran (the
    /// missing tail is zero-filled exactly as Ring::consume does).
    ///
    /// The frame advance samples * (1 + ppm * 1e-6) is split into `samples`
    /// output frames by linear interpolation across the ring, so the consumed
    /// input rate follows the correction while every packet still carries
    /// exactly `samples` frames on the wire.
    pub(crate) fn consume(&mut self, ring: &mut Ring, out: &mut [f32]) -> bool {
        // ppm = 0 with a whole-frame read position is the untouched path: no
        // interpolation, so the output is bit-identical to a plain consume.
        if !self.engaged || correction_disabled() || (self.ppm == 0.0 && self.phase == 0.0) {
            return ring.consume(out);
        }
        let channels = self.channels;
        if channels == 0 {
            return ring.consume(out);
        }
        let step = 1.0 + self.ppm * 1e-6;
        let frames_out = out.len() / channels;
        // The highest input frame this packet reads, plus the neighbour the
        // last output frame interpolates towards.
        let last = (self.phase + (frames_out as f64 - 1.0) * step).floor();
        let need = (last as usize)
            .saturating_add(2)
            .min(self.scratch.len() / channels);
        let available = ring.peek_frames(need, &mut self.scratch[..need * channels]);
        let mut phase = self.phase;
        let mut produced = 0;
        {
            let mut frames = out.chunks_exact_mut(channels);
            while produced < frames_out {
                let Some(frame) = frames.next() else {
                    break;
                };
                let index = phase.floor() as usize;
                if index + 1 >= available {
                    break;
                }
                let frac = (phase - index as f64) as f32;
                let base = index * channels;
                for (channel, sample) in frame.iter_mut().enumerate() {
                    let from = self.scratch[base + channel];
                    let to = self.scratch[base + channels + channel];
                    *sample = from + (to - from) * frac;
                }
                produced += 1;
                phase += step;
            }
        }
        if produced < frames_out {
            // Under-run: keep what the ring had, zero-fill the rest, and start
            // the next packet on a whole frame so the phase cannot creep.
            out[produced * channels..].fill(0.0);
            ring.advance_frames(available.min(frames_out));
            self.phase = 0.0;
            return true;
        }
        let whole = phase.floor() as usize;
        ring.advance_frames(whole);
        self.phase = phase - whole as f64;
        false
    }

    /// Drain correction in ppm: positive drains faster (level too high).
    pub(crate) fn ppm(&self) -> f64 {
        self.ppm
    }

    /// Mean ring level of the last completed window, in frames.
    pub(crate) fn mean_frames(&self) -> f64 {
        self.mean
    }

    /// Completed windows since reset.
    pub(crate) fn windows(&self) -> u64 {
        self.windows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp::ring::Ring;

    const SAMPLES: usize = 48;
    const BLOCK: usize = 480;
    /// Host block period in send slots: 10 ms of 1 ms slots.
    const BLOCK_SLOTS: f64 = 10.0;
    /// Slots of simulated time.
    const MINUTE: u64 = 60 * 1_000;

    /// End-to-end model of the send path: the host delivers a 480-frame block
    /// every 10 ms (stretched by producer_ppm), the start gate opens on one
    /// whole block, consumption is held for CONSUME_DELAY_SLOTS slots and then
    /// one servo-driven packet goes out per 1 ms slot -- the same harness shape
    /// as the_gate_plus_the_four_slot_delay_holds_192_to_672_frames.
    struct Sim {
        ring: Ring,
        servo: ClockServo,
        producer_ppm: f64,
        first: u64,
        next_block: f64,
        slot: u64,
        prebuffered: bool,
        delay: u32,
        out: Vec<f32>,
        block: Vec<f32>,
        windows_seen: u64,
        low: usize,
        high: usize,
        underruns: u64,
        windows: u64,
        mean_sum: f64,
        mean_worst: f64,
        ppm_sum: f64,
        ppm_min: f64,
        ppm_max: f64,
    }

    impl Sim {
        fn new(producer_ppm: f64) -> Self {
            Self {
                ring: Ring::new(1440, 1),
                servo: ClockServo::new(SAMPLES, 1, 48_000),
                producer_ppm,
                first: 0,
                next_block: 0.0,
                slot: 0,
                prebuffered: false,
                delay: 0,
                out: vec![0.0; SAMPLES],
                block: vec![0.25; BLOCK],
                windows_seen: 0,
                low: usize::MAX,
                high: 0,
                underruns: 0,
                windows: 0,
                mean_sum: 0.0,
                mean_worst: 0.0,
                ppm_sum: 0.0,
                ppm_min: f64::INFINITY,
                ppm_max: f64::NEG_INFINITY,
            }
        }

        fn run(&mut self, slots: u64) {
            for _ in 0..slots {
                self.step();
            }
        }

        /// Forgets the settling transient: the next run only measures the
        /// settled band, the window means and the correction.
        fn reset_stats(&mut self) {
            self.low = usize::MAX;
            self.high = 0;
            self.underruns = 0;
            self.windows = 0;
            self.mean_sum = 0.0;
            self.mean_worst = 0.0;
            self.ppm_sum = 0.0;
            self.ppm_min = f64::INFINITY;
            self.ppm_max = f64::NEG_INFINITY;
        }

        fn mean(&self) -> f64 {
            self.mean_sum / self.windows as f64
        }

        fn ppm(&self) -> f64 {
            self.ppm_sum / self.windows as f64
        }

        fn step(&mut self) {
            let period = BLOCK_SLOTS / (1.0 + self.producer_ppm * 1e-6);
            while self.next_block <= self.slot as f64 {
                self.ring
                    .copy(self.first, &self.block, 1, &[0])
                    .expect("the producer outran the ring");
                self.first += BLOCK as u64;
                self.next_block += period;
            }
            if !self.prebuffered && self.ring.frames() >= BLOCK {
                self.prebuffered = true;
                self.delay = super::super::CONSUME_DELAY_SLOTS;
            }
            if self.prebuffered && self.delay > 0 {
                self.delay -= 1;
            } else if self.prebuffered {
                let level = self.ring.frames();
                self.high = self.high.max(level);
                self.servo.tick(level);
                if self.servo.windows() != self.windows_seen {
                    self.windows_seen = self.servo.windows();
                    self.windows += 1;
                    self.mean_sum += self.servo.mean_frames();
                    self.mean_worst = self
                        .mean_worst
                        .max((self.servo.mean_frames() - self.servo.target).abs());
                    self.ppm_sum += self.servo.ppm();
                    self.ppm_min = self.ppm_min.min(self.servo.ppm());
                    self.ppm_max = self.ppm_max.max(self.servo.ppm());
                }
                if self.servo.consume(&mut self.ring, &mut self.out) {
                    self.underruns += 1;
                }
                self.low = self.low.min(self.ring.frames());
            }
            self.slot += 1;
        }
    }

    #[test]
    fn a_zero_correction_is_bit_identical_to_a_plain_consume() {
        // ppm = 0 must keep the integer fast path: no interpolation, no phase
        // drift, exactly the frames Ring::consume would have produced.
        let mut plain = Ring::new(1440, 1);
        let mut servoed = Ring::new(1440, 1);
        let mut servo = ClockServo::new(SAMPLES, 1, 48_000);
        let block: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.37).sin()).collect();
        let mut plain_out = vec![0.0f32; SAMPLES];
        let mut servo_out = vec![0.0f32; SAMPLES];
        let mut first = 0u64;
        // Fewer than WINDOW_SLOTS slots, so the correction cannot move yet.
        for slot in 0..400 {
            if slot % 10 == 0 {
                plain.copy(first, &block, 1, &[0]).expect("ring refused the block");
                servoed
                    .copy(first, &block, 1, &[0])
                    .expect("ring refused the block");
                first += BLOCK as u64;
            }
            servo.tick(servoed.frames());
            assert!(!plain.consume(&mut plain_out));
            assert!(!servo.consume(&mut servoed, &mut servo_out));
            assert_eq!(plain_out, servo_out, "slot {slot} differs");
        }
        assert_eq!(servo.ppm(), 0.0);
    }

    #[test]
    fn a_window_on_the_operating_point_keeps_the_integer_path() {
        let mut servo = ClockServo::new(SAMPLES, 1, 48_000);
        let target = servo.target.round() as usize;
        for _ in 0..5 * WINDOW_SLOTS {
            servo.tick(target);
        }
        assert_eq!(servo.windows(), 5);
        assert_eq!(servo.ppm(), 0.0, "an on-target window moved the correction");
        let mut servoed = Ring::new(1440, 1);
        let mut plain = Ring::new(1440, 1);
        servoed.copy(0, &[0.25; BLOCK], 1, &[0]).expect("ring refused the block");
        plain.copy(0, &[0.25; BLOCK], 1, &[0]).expect("ring refused the block");
        let mut from_servo = vec![9.0f32; SAMPLES];
        let mut from_plain = vec![9.0f32; SAMPLES];
        assert!(!servo.consume(&mut servoed, &mut from_servo));
        assert!(!plain.consume(&mut from_plain));
        assert_eq!(from_servo, from_plain);
    }

    #[test]
    fn the_four_ms_profile_keeps_the_old_drain() {
        // 192 samples per slot against a 480-frame host block: the operating
        // point the target names does not exist there, so the servo must stay
        // inert and leave the ring exactly as it was.
        let mut ring = Ring::new(1440, 1);
        let mut servo = ClockServo::new(192, 1, 48_000);
        ring.copy(0, &[0.5; BLOCK], 1, &[0])
            .expect("ring refused the block");
        let mut out = vec![0.0f32; 192];
        for _ in 0..10 {
            servo.tick(1_000);
        }
        assert!(!servo.consume(&mut ring, &mut out));
        assert!(out.iter().all(|sample| *sample == 0.5));
        assert_eq!(servo.windows(), 0);
        assert_eq!(servo.ppm(), 0.0);
    }

    #[test]
    fn a_fast_producer_is_held_on_the_operating_band() {
        // A host 20 ppm fast against the PTP-referenced slot grid: without a
        // servo the ring climbs past the 192..672 band within minutes. The loop
        // must hold the band and settle on the drift, not on the clamp.
        let mut sim = Sim::new(20.0);
        sim.run(2 * MINUTE);
        assert_eq!(sim.underruns, 0, "the ring starved while settling");
        sim.reset_stats();
        sim.run(3 * MINUTE);
        assert_eq!(sim.underruns, 0, "the ring starved after settling");
        // The level is sampled once per slot, so the mean is quantised to one
        // packet: within one packet of the target is the resolution limit.
        assert!(
            sim.mean_worst <= SAMPLES as f64,
            "window mean wandered {:.2} frames off the operating point",
            sim.mean_worst
        );
        let mean = sim.mean();
        assert!(
            (mean - sim.servo.target).abs() <= 4.0,
            "settled mean {mean:.2} is not on {:.2}",
            sim.servo.target
        );
        let ppm = sim.ppm();
        assert!(
            (ppm - 20.0).abs() <= 2.5,
            "settled correction {ppm:.2} ppm did not converge on the 20 ppm drift"
        );
        assert!(
            (sim.ppm_min - 20.0).abs() <= 25.0 && (sim.ppm_max - 20.0).abs() <= 25.0,
            "correction hunted {:.2}..{:.2} ppm",
            sim.ppm_min,
            sim.ppm_max
        );
        let midpoint = (sim.low + sim.high) as f64 / 2.0;
        assert!(
            (midpoint - TARGET_FRAMES).abs() <= SAMPLES as f64,
            "the level band {}..{} is not centred on {TARGET_FRAMES}",
            sim.low,
            sim.high
        );
        assert!(
            sim.low >= 2 * SAMPLES && sim.high <= 16 * SAMPLES,
            "the level band {}..{} left the working range",
            sim.low,
            sim.high
        );
    }

    #[test]
    fn a_slow_producer_is_held_on_the_operating_band() {
        // The mirror case: the host clock runs 20 ppm slow, the ring drains
        // faster than it fills, and the correction must go negative.
        let mut sim = Sim::new(-20.0);
        sim.run(2 * MINUTE);
        assert_eq!(sim.underruns, 0, "the ring starved while settling");
        sim.reset_stats();
        sim.run(3 * MINUTE);
        assert_eq!(sim.underruns, 0, "the ring starved after settling");
        assert!(
            sim.mean_worst <= SAMPLES as f64,
            "window mean wandered {:.2} frames off the operating point",
            sim.mean_worst
        );
        let mean = sim.mean();
        assert!(
            (mean - sim.servo.target).abs() <= 4.0,
            "settled mean {mean:.2} is not on {:.2}",
            sim.servo.target
        );
        let ppm = sim.ppm();
        assert!(
            (ppm + 20.0).abs() <= 2.5,
            "settled correction {ppm:.2} ppm did not converge on the -20 ppm drift"
        );
        assert!(
            (sim.ppm_min + 20.0).abs() <= 25.0 && (sim.ppm_max + 20.0).abs() <= 25.0,
            "correction hunted {:.2}..{:.2} ppm",
            sim.ppm_min,
            sim.ppm_max
        );
        let midpoint = (sim.low + sim.high) as f64 / 2.0;
        assert!(
            (midpoint - TARGET_FRAMES).abs() <= SAMPLES as f64,
            "the level band {}..{} is not centred on {TARGET_FRAMES}",
            sim.low,
            sim.high
        );
    }

    #[test]
    fn a_starved_ring_holds_the_correction_and_never_integrates() {
        let mut servo = ClockServo::new(SAMPLES, 1, 48_000);
        // Two windows above the operating point: the integral charges up and
        // the correction turns positive.
        for _ in 0..2 * WINDOW_SLOTS {
            servo.tick(472);
        }
        let integral = servo.integral;
        let ppm = servo.ppm();
        assert!(ppm > 0.0, "the loop did not react to a high level");
        // The stream dies: sixty windows of an empty ring must change nothing.
        for _ in 0..60 * WINDOW_SLOTS {
            servo.tick(0);
        }
        assert_eq!(servo.integral, integral, "an empty ring wound the integrator");
        assert_eq!(servo.ppm(), ppm, "an empty ring moved the correction");
        assert_eq!(servo.windows(), 2, "a starved window was counted");
        // Audio returns and the loop resumes from where it stopped.
        for _ in 0..2 * WINDOW_SLOTS {
            servo.tick(472);
        }
        assert_eq!(servo.windows(), 4);
        assert!(servo.ppm() > ppm, "the loop did not resume after the starve");
    }


    #[test]
    fn the_correction_saturates_at_200_ppm_and_recovers() {
        let mut servo = ClockServo::new(SAMPLES, 1, 48_000);
        let target = servo.target.round() as usize;
        // A level far above the operating point pins the output to the clamp.
        for _ in 0..10 * WINDOW_SLOTS {
            servo.tick(4_000);
        }
        assert_eq!(servo.ppm(), PPM_LIMIT);
        // ... and far below it to the opposite clamp.
        for _ in 0..10 * WINDOW_SLOTS {
            servo.tick(SAMPLES);
        }
        assert_eq!(servo.ppm(), -PPM_LIMIT);
        // Back on the operating point the anti-windup must release at once
        // instead of crawling back from the clamp.
        for _ in 0..2 * WINDOW_SLOTS {
            servo.tick(target);
        }
        assert!(
            servo.ppm().abs() <= 1.0,
            "the loop stayed at the clamp: {} ppm",
            servo.ppm()
        );
    }
}