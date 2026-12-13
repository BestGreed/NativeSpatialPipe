use std::collections::VecDeque;

/// A bounded interleaved ring on the host frame timeline. Output channel
/// selection and duplication are done once while copying the producer's lease.
///
/// Two independent concerns share this buffer:
/// - `next_host` is the host frame cursor used to place producer blocks on a
///   continuous timeline. Only `copy` moves it.
/// - `samples` holds the buffered audio drained by `consume` (sent output
///   slots) or `skip` (slots the pacer dropped). Neither of those may move the
///   host cursor: the producer keeps advancing at real time, so tying the two
///   together lets a large skip push the cursor past every future block and
///   starve the ring permanently.
pub struct Ring {
    samples: VecDeque<f32>,
    capacity_frames: usize,
    channels: usize,
    next_host: Option<u64>,
    resyncs: u64,
}

pub struct Accepted {
    pub late: u64,
}

impl Ring {
    pub fn new(capacity_frames: usize, channels: usize) -> Self {
        Self {
            samples: VecDeque::with_capacity(capacity_frames * channels),
            capacity_frames,
            channels,
            next_host: None,
            resyncs: 0,
        }
    }
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels
    }
    pub fn capacity_frames(&self) -> usize {
        self.capacity_frames
    }
    pub fn clear(&mut self) {
        self.samples.clear();
        self.next_host = None;
    }
    /// Producer timeline re-anchors caused by a jump larger than the ring.
    pub fn resyncs(&self) -> u64 {
        self.resyncs
    }

    /// Copies one producer block onto the host frame timeline.
    ///
    /// The first accepted block anchors the timeline at `first`. A block that
    /// starts after the cursor inserts silence for the missing frames; a block
    /// that starts before it is trimmed as late. A rejection caused by capacity
    /// leaves the cursor untouched so the producer timeline is never corrupted.
    pub fn copy(
        &mut self,
        first: u64,
        input: &[f32],
        inputs: usize,
        map: &[usize],
    ) -> Option<Accepted> {
        let frames = (input.len() / inputs) as u64;
        let end = first.checked_add(frames)?;
        let cursor = self.next_host.unwrap_or(first);
        let late = cursor.saturating_sub(first).min(frames);
        let gap = first.saturating_sub(cursor);
        let accepted = frames - late;
        let needed = gap.checked_add(accepted)?;
        let available = self.capacity_frames.saturating_sub(self.frames()) as u64;
        if needed > available {
            // A producer that jumps further than the whole ring can never catch
            // up with the stale cursor, so every later block would be rejected
            // forever. Re-anchor on the new block: this submission is refused
            // once (the caller sees QUEUE_FULL) and the next one lands normally.
            if gap > self.capacity_frames as u64 {
                self.samples.clear();
                self.next_host = Some(first);
                self.resyncs = self.resyncs.saturating_add(1);
            }
            return None;
        }
        self.next_host = Some(cursor.max(end));
        self.samples
            .extend(std::iter::repeat_n(0.0, gap as usize * self.channels));
        for frame in input[late as usize * inputs..].chunks_exact(inputs) {
            self.samples.extend(map.iter().map(|&source| frame[source]));
        }
        Some(Accepted { late })
    }

    /// Discards the oldest buffered frames for output slots the pacer dropped.
    /// The host frame cursor is deliberately left alone.
    pub fn skip(&mut self, frames: u64) -> u64 {
        let discard = (self.frames() as u64).min(frames) as usize;
        self.samples.drain(..discard * self.channels);
        discard as u64
    }

    /// Consumes one output interval and zero pads the portion currently missing.
    /// An under-run drains what is buffered without moving the host cursor.
    pub fn consume(&mut self, out: &mut [f32]) -> bool {
        let available = out.len().min(self.samples.len());
        for (dst, sample) in out[..available]
            .iter_mut()
            .zip(self.samples.drain(..available))
        {
            *dst = sample;
        }
        out[available..].fill(0.0);
        available != out.len()
    }

    /// Copies up to `frames` whole frames into the front of `out` without
    /// moving the read cursor, and reports how many were copied.
    ///
    /// The sample-clock servo reads one packet plus the single extra frame a
    /// linear interpolation needs, then advances the cursor by the whole frames
    /// it actually consumed. Never allocates: `out` is the caller's scratch.
    pub fn peek_frames(&self, frames: usize, out: &mut [f32]) -> usize {
        let channels = self.channels;
        if channels == 0 {
            return 0;
        }
        let frames = frames.min(self.frames()).min(out.len() / channels);
        for (dst, sample) in out[..frames * channels].iter_mut().zip(self.samples.iter()) {
            *dst = *sample;
        }
        frames
    }

    /// Drops up to `frames` whole frames from the front of the ring and reports
    /// how many were dropped. Like `skip`, this leaves the host frame cursor
    /// alone: only `copy` may move it.
    pub fn advance_frames(&mut self, frames: usize) -> usize {
        let frames = frames.min(self.frames());
        self.samples.drain(..frames * self.channels);
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_10_ms_blocks_are_drained_without_reanchoring() {
        // 10 ms producer blocks, 1 ms output slots. The old high-water rule
        // compared a whole 480-frame block against 144 frames and cleared the
        // ring on every arrival, which dropped the block the pacer was about to
        // send. A steady producer must simply fill 480 frames and be drained.
        const SLOT: usize = 48;
        const BLOCK: usize = 10 * SLOT;
        let mut ring = Ring::new(30 * SLOT, 1);
        let mut first = 0u64;
        for period in 0..1_000 {
            assert!(ring.copy(first, &[0.5; BLOCK], 1, &[0]).is_some());
            first += BLOCK as u64;
            for slot in 0..10 {
                let mut out = [0.0f32; SLOT];
                assert!(
                    !ring.consume(&mut out),
                    "under-run at period {period} slot {slot}"
                );
                assert!(out.iter().all(|sample| *sample == 0.5));
            }
            assert_eq!(ring.frames(), 0, "ring did not drain at period {period}");
        }
        assert_eq!(ring.resyncs(), 0);
    }

    #[test]
    fn a_jump_beyond_the_ring_reanchors_instead_of_blocking_forever() {
        let mut ring = Ring::new(10, 1);
        assert!(ring.copy(0, &[1.0; 4], 1, &[0]).is_some());
        // 96 frames ahead of the cursor with a 10-frame ring: refuse once, but
        // move the cursor so the next submission can proceed.
        assert!(ring.copy(100, &[2.0; 4], 1, &[0]).is_none());
        assert_eq!(ring.resyncs(), 1);
        assert!(ring.copy(100, &[2.0; 4], 1, &[0]).is_some());
        assert_eq!(ring.resyncs(), 1);
    }

    #[test]
    fn routing_and_gaps_use_a_bounded_frame_timeline() {
        let mut ring = Ring::new(4, 2);
        assert!(ring.copy(100, &[1.0, 2.0, 3.0], 3, &[2, 0]).is_some());
        assert!(ring.copy(105, &[4.0, 5.0, 6.0], 3, &[1, 1]).is_none());
        assert!(ring.copy(102, &[4.0, 5.0, 6.0], 3, &[1, 1]).is_some());
        let mut out = [0.0; 8];
        assert!(ring.consume(&mut out));
        assert_eq!(out, [3.0, 1.0, 0.0, 0.0, 5.0, 5.0, 0.0, 0.0]);
        assert_eq!(
            ring.copy(102, &[4.0, 5.0, 6.0], 3, &[1, 1]).unwrap().late,
            1
        );
    }

    #[test]
    fn pacer_slot_drops_do_not_break_the_host_timeline() {
        const SLOT: usize = 48;
        const BLOCK: usize = 10 * SLOT;
        const LEVEL: f32 = 0.25;
        const PERIODS: u64 = 24_000; // four simulated minutes of 10 ms periods.

        let mut ring = Ring::new(100 * SLOT, 1); // 100 ms buffer.
        ring.copy(0, &[LEVEL; BLOCK], 1, &[0]).unwrap();
        let mut first = BLOCK as u64;
        let mut silent = 0u64;
        let mut audible = 0u64;
        let mut slots = 0u64;
        for period in 0..PERIODS {
            // Every 100 ms the worker wakes after an OS stall and drops 91
            // slots, one skip call per slot. That is far more audio than the
            // ring holds, which is exactly what used to desynchronize the
            // producer timeline.
            let stalled = period % 100 == 0;
            if stalled {
                for _ in 0..91 {
                    ring.skip(SLOT as u64);
                }
            }
            ring.copy(first, &[LEVEL; BLOCK], 1, &[0]).unwrap();
            first += BLOCK as u64;
            for _ in 0..if stalled { 9 } else { 10 } {
                let mut out = [0.0f32; SLOT];
                let short = ring.consume(&mut out);
                assert!(!short, "ring under-ran at period {period}");
                slots += 1;
                if out.iter().all(|sample| *sample == 0.0) {
                    silent += SLOT as u64;
                } else {
                    audible += SLOT as u64;
                    assert!(
                        out.iter().all(|sample| *sample == LEVEL),
                        "partial or corrupt block at period {period}"
                    );
                }
            }
        }
        assert_eq!(silent, 0);
        assert_eq!(audible, slots * SLOT as u64);
    }

    #[test]
    fn under_run_zero_pads_only_the_missing_part() {
        let mut ring = Ring::new(16, 1);
        ring.copy(0, &[0.5; 5], 1, &[0]).unwrap();
        let mut out = [9.0f32; 8];
        assert!(ring.consume(&mut out));
        assert_eq!(out, [0.5, 0.5, 0.5, 0.5, 0.5, 0.0, 0.0, 0.0]);
        // The under-run must not move the host cursor: the block at the next
        // host frame is accepted whole rather than being treated as late.
        let accepted = ring.copy(5, &[0.25; 3], 1, &[0]).unwrap();
        assert_eq!(accepted.late, 0);
        let mut next = [9.0f32; 3];
        assert!(!ring.consume(&mut next));
        assert_eq!(next, [0.25; 3]);
    }

    #[test]
    fn skip_discards_oldest_samples_without_moving_the_host_cursor() {
        let mut ring = Ring::new(16, 1);
        ring.copy(0, &[1.0; 2], 1, &[0]).unwrap();
        assert_eq!(ring.skip(5), 2);
        let accepted = ring.copy(2, &[2.0; 3], 1, &[0]).unwrap();
        assert_eq!(accepted.late, 0);
        let mut out = [9.0f32; 3];
        assert!(!ring.consume(&mut out));
        assert_eq!(out, [2.0; 3]);
    }

    #[test]
    fn host_gap_inserts_silence_and_duplicate_blocks_are_trimmed() {
        let mut ring = Ring::new(32, 1);
        ring.copy(0, &[1.0; 2], 1, &[0]).unwrap();
        assert_eq!(ring.copy(4, &[2.0; 2], 1, &[0]).unwrap().late, 0);
        let mut out = [9.0f32; 6];
        assert!(!ring.consume(&mut out));
        assert_eq!(out, [1.0, 1.0, 0.0, 0.0, 2.0, 2.0]);
        // A duplicate block entirely behind the cursor is dropped, not replayed.
        assert_eq!(ring.copy(2, &[3.0; 4], 1, &[0]).unwrap().late, 4);
        let mut behind = [9.0f32; 4];
        assert!(ring.consume(&mut behind));
        assert_eq!(behind, [0.0; 4]);
        // A block overlapping the cursor keeps only its unseen tail.
        assert_eq!(ring.copy(4, &[4.0; 4], 1, &[0]).unwrap().late, 2);
        let mut tail = [9.0f32; 2];
        assert!(!ring.consume(&mut tail));
        assert_eq!(tail, [4.0, 4.0]);
    }

    #[test]
    fn capacity_rejection_keeps_the_host_cursor() {
        let mut ring = Ring::new(4, 1);
        ring.copy(0, &[1.0; 3], 1, &[0]).unwrap();
        // Two frames needed, one free: refused, and the cursor stays at 3
        // because the block is within the ring's reach.
        assert!(ring.copy(3, &[2.0; 2], 1, &[0]).is_none());
        assert_eq!(ring.resyncs(), 0);
        let accepted = ring.copy(3, &[2.0], 1, &[0]).unwrap();
        assert_eq!(accepted.late, 0);
        let mut out = [9.0f32; 4];
        assert!(!ring.consume(&mut out));
        assert_eq!(out, [1.0, 1.0, 1.0, 2.0]);
    }

    #[test]
    fn peeking_does_not_consume_and_advancing_drops_whole_frames() {
        let mut ring = Ring::new(8, 2);
        ring.copy(0, &[1.0, 10.0, 2.0, 20.0, 3.0, 30.0], 2, &[0, 1])
            .unwrap();
        // The servo reads a packet plus the neighbour frame, so a peek must
        // never move the cursor and must stop at what is buffered.
        let mut peeked = [9.0f32; 10];
        assert_eq!(ring.peek_frames(3, &mut peeked), 3);
        assert_eq!(peeked, [1.0, 10.0, 2.0, 20.0, 3.0, 30.0, 9.0, 9.0, 9.0, 9.0]);
        assert_eq!(ring.frames(), 3);
        // Advancing drops whole frames only, and clamps at the buffered count.
        assert_eq!(ring.advance_frames(1), 1);
        assert_eq!(ring.frames(), 2);
        let mut rest = [0.0f32; 4];
        assert!(!ring.consume(&mut rest));
        assert_eq!(rest, [2.0, 20.0, 3.0, 30.0]);
        assert_eq!(ring.advance_frames(9), 0);
        // The host cursor is untouched: the next block continues the timeline.
        assert_eq!(ring.copy(3, &[4.0, 40.0], 2, &[0, 1]).unwrap().late, 0);
    }

    #[test]
    fn clear_resets_the_host_cursor() {
        let mut ring = Ring::new(8, 1);
        ring.copy(0, &[1.0; 4], 1, &[0]).unwrap();
        ring.clear();
        assert_eq!(ring.copy(100, &[2.0; 4], 1, &[0]).unwrap().late, 0);
        let mut out = [9.0f32; 4];
        assert!(!ring.consume(&mut out));
        assert_eq!(out, [2.0; 4]);
    }
}
