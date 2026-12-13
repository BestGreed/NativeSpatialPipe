//! One coalescing event for ingress and completed upmix, plus an absolute
//! monotonic deadline checked by the render thread after every wake.
use std::{
    ffi::c_void,
    ptr::null_mut,
    sync::atomic::{AtomicU64, Ordering::{Acquire, Relaxed, Release}},
    time::{Duration, Instant},
};

type Handle = *mut c_void;

/// Fixed measurement window for deadline overruns: 60 s split into 100
/// sub-windows of 600 ms. Each sub-window keeps only its largest sample, so the
/// whole distribution costs 100 atomics instead of a sample buffer or a
/// histogram.
///
/// Why the k-th largest of the sub-window maxima is a percentile: a sub-window
/// maximum is always >= any sample inside that sub-window, so the k-th largest
/// maximum bounds the true k-th largest sample from above. The estimate is
/// therefore conservative: it can overstate, never understate.
const LATENCY_SUBWINDOWS: usize = 100;
const LATENCY_SUBWINDOW_NS: u64 = 600_000_000;
/// p99 drops the single largest maximum (1 % of 100 sub-windows) and p95 drops
/// the five largest (5 %): p99 is the 2nd largest, p95 the 6th largest.
const LATENCY_P99_DROP: usize = 1;
const LATENCY_P95_DROP: usize = 5;

/// One diagnostics snapshot of the deadline-overrun distribution. Built only by
/// `stats()`; the reader sorts a stack copy of the sub-window maxima.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OverrunDistribution {
    pub(crate) p95_us: u64,
    pub(crate) p99_us: u64,
    /// Exact lifetime maximum in µs (rounded up), not limited to the window.
    pub(crate) max_us: u64,
    /// Measured deadline wakes included in the distribution, including on-time
    /// wakes: the denominator every percentile is worth.
    pub(crate) samples: u64,
    pub(crate) estimator: LatencyEstimator,
}

/// Which statistic the two percentiles actually are (never silently switch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LatencyEstimator {
    /// Window not filled: the percentiles fall back to the exact lifetime max.
    #[default]
    Max,
    /// 100 sub-window maxima: p99 = 2nd largest, p95 = 6th largest.
    P95Subwindow,
}

impl LatencyEstimator {
    /// Machine-readable name for the diagnostics line / JSON (`estimator=`).
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::P95Subwindow => "p95_subwindow",
            Self::Max => "max",
        }
    }
}

/// 60 s rolling window of deadline overruns, one single writer (the render
/// thread) and any number of readers.
///
/// The writer never takes a lock, never allocates and never loops: one atomic
/// stamp compare per wake plus `fetch_max`/`fetch_add`/`store`. Rotation is
/// implicit in the stamp: a slot belongs to the newest sub-window index
/// (`elapsed_ns / 600 ms`) it recorded, and a mismatching index is the only
/// reset, so there is no clear pass a reader could observe half-done.
struct OverrunWindow {
    /// Largest overrun of the slot's current sub-window, in µs (rounded up).
    overrun_us: [AtomicU64; LATENCY_SUBWINDOWS],
    /// Sub-window index that `overrun_us[slot]`/`overrun_slots[slot]` belong
    /// to; `u64::MAX` until the slot is used for the first time.
    overrun_stamp: [AtomicU64; LATENCY_SUBWINDOWS],
    /// Samples recorded in the slot's current sub-window.
    overrun_slots: [AtomicU64; LATENCY_SUBWINDOWS],
    /// Lifetime sample count, monotonic.
    overrun_samples: AtomicU64,
}

impl Default for OverrunWindow {
    fn default() -> Self {
        Self {
            overrun_us: std::array::from_fn(|_| AtomicU64::new(0)),
            overrun_stamp: std::array::from_fn(|_| AtomicU64::new(u64::MAX)),
            overrun_slots: std::array::from_fn(|_| AtomicU64::new(0)),
            overrun_samples: AtomicU64::new(0),
        }
    }
}

impl OverrunWindow {
    /// Record one measured deadline wake. `elapsed_ns` is monotonic time since
    /// the wake object was built; `overrun_ns` is how far past the absolute
    /// deadline the thread woke (0 when on time or early).
    fn record(&self, elapsed_ns: u64, overrun_ns: u64) {
        // Round up: these numbers are upper bounds on lateness, so a 1 ns
        // overrun must not report as 0 µs.
        let overrun_us = overrun_ns.div_ceil(1_000);
        let index = elapsed_ns / LATENCY_SUBWINDOW_NS;
        let slot = (index % LATENCY_SUBWINDOWS as u64) as usize;
        if self.overrun_stamp[slot].load(Relaxed) == index {
            self.overrun_us[slot].fetch_max(overrun_us, Relaxed);
            self.overrun_slots[slot].fetch_add(1, Relaxed);
        } else {
            // First sample of a new generation (the previous maximum in this
            // slot is one full window old): a plain store is enough because
            // this is the only writer, and the stamp is published last so a
            // reader that sees it also sees the value and count above it.
            self.overrun_us[slot].store(overrun_us, Relaxed);
            self.overrun_slots[slot].store(1, Relaxed);
            self.overrun_stamp[slot].store(index, Release);
        }
        self.overrun_samples.fetch_add(1, Relaxed);
    }

    /// Read the 100 sub-window maxima and derive the percentiles. The window is
    /// "filled" only when every slot holds a sample from the last 60 s; until
    /// then (and after a gap longer than the window) it degrades to the exact
    /// lifetime maximum instead of presenting a percentile it cannot support.
    fn snapshot(&self, now_ns: u64, lifetime_max_ns: u64) -> OverrunDistribution {
        let now_index = now_ns / LATENCY_SUBWINDOW_NS;
        let mut maxima = [0u64; LATENCY_SUBWINDOWS];
        let mut filled = true;
        for (slot, entry) in maxima.iter_mut().enumerate() {
            // Stamp first (Acquire) so the value/count belong to the
            // generation it names.
            let stamp = self.overrun_stamp[slot].load(Acquire);
            let overrun_us = self.overrun_us[slot].load(Relaxed);
            let samples = self.overrun_slots[slot].load(Relaxed);
            if stamp == u64::MAX
                || stamp > now_index
                || now_index - stamp >= LATENCY_SUBWINDOWS as u64
                || samples == 0
            {
                filled = false;
                continue;
            }
            *entry = overrun_us;
        }
        overrun_distribution(
            &maxima,
            self.overrun_samples.load(Relaxed),
            lifetime_max_ns.div_ceil(1_000),
            filled,
        )
    }
}

/// Pure percentile step, kept separate so the unit tests pin the documented
/// order statistics without any OS wait (the reader sorts a 100-entry copy).
fn overrun_distribution(
    maxima_us: &[u64; LATENCY_SUBWINDOWS],
    samples: u64,
    lifetime_max_us: u64,
    filled: bool,
) -> OverrunDistribution {
    if !filled {
        // Too few samples / a sub-window without data: say `max` and report
        // the exact lifetime maximum, never a percentile the window cannot
        // support.
        return OverrunDistribution {
            p95_us: lifetime_max_us,
            p99_us: lifetime_max_us,
            max_us: lifetime_max_us,
            samples,
            estimator: LatencyEstimator::Max,
        };
    }
    let mut sorted = *maxima_us;
    sorted.sort_unstable();
    OverrunDistribution {
        // p99 = 2nd largest, p95 = 6th largest of the 100 sub-window maxima.
        p95_us: sorted[LATENCY_SUBWINDOWS - 1 - LATENCY_P95_DROP],
        p99_us: sorted[LATENCY_SUBWINDOWS - 1 - LATENCY_P99_DROP],
        // The lifetime maximum is the exact Pmax and upper-bounds any window
        // maximum; it is what the degraded branch reports as well.
        max_us: lifetime_max_us,
        samples,
        estimator: LatencyEstimator::P95Subwindow,
    }
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(attributes: Handle, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn CreateWaitableTimerExW(attributes: Handle, name: *const u16, flags: u32, access: u32) -> Handle;
    fn SetWaitableTimer(timer: Handle, due: *const i64, period: i32, callback: Handle, context: Handle, resume: i32) -> i32;
    fn SetEvent(event: Handle) -> i32;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn WaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, millis: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
}

pub(crate) struct RenderWake {
    event: usize,
    timer: usize,
    timer_mode: &'static str,
    high_resolution_create_error: u32,
    standard_create_error: u32,
    /// Monotonic origin of the latency sub-window stamps. `Instant` is QPC on
    /// Windows, so a wall-clock adjustment cannot move a sub-window boundary.
    origin: Instant,
    diagnostics: Diagnostics,
}

#[derive(Default)]
struct Diagnostics {
    timed_waits: AtomicU64,
    event_wakes: AtomicU64,
    timer_wakes: AtomicU64,
    fallback_waits: AtomicU64,
    fallback_timeouts: AtomicU64,
    timer_arm_failures: AtomicU64,
    wait_failures: AtomicU64,
    notify_failures: AtomicU64,
    last_timer_arm_error: AtomicU64,
    last_wait_error: AtomicU64,
    last_wait_result: AtomicU64,
    last_notify_error: AtomicU64,
    deadline_wakes: AtomicU64,
    deadline_overrun_ns_total: AtomicU64,
    deadline_overrun_ns_max: AtomicU64,
    overrun: OverrunWindow,
}

/// A best-effort atomic snapshot; timer_mode describes creation, while
/// fallback_waits also exposes per-wait degradation after an arm failure.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderWakeStats {
    pub(crate) timer_mode: &'static str,
    pub(crate) high_resolution_create_error: u32,
    pub(crate) standard_create_error: u32,
    pub(crate) timed_waits: u64,
    pub(crate) event_wakes: u64,
    pub(crate) timer_wakes: u64,
    pub(crate) fallback_waits: u64,
    pub(crate) fallback_timeouts: u64,
    pub(crate) timer_arm_failures: u64,
    pub(crate) wait_failures: u64,
    pub(crate) notify_failures: u64,
    pub(crate) last_timer_arm_error: u32,
    pub(crate) last_wait_error: u32,
    pub(crate) last_wait_result: u32,
    pub(crate) last_notify_error: u32,
    /// Successful timed waits returning after the original requested deadline,
    /// including event wakes. Does not measure later ingress/render work.
    pub(crate) deadline_wakes: u64,
    pub(crate) deadline_overrun_ns_total: u64,
    pub(crate) deadline_overrun_ns_max: u64,
    /// 60 s sub-window p95/p99 of the same overruns, in µs. Both fall back to
    /// `deadline_overrun_us_max` when `deadline_overrun_estimator` is "max".
    pub(crate) deadline_overrun_p95_us: u64,
    pub(crate) deadline_overrun_p99_us: u64,
    /// Exact lifetime maximum in µs (rounded up), same samples as
    /// `deadline_overrun_ns_max`.
    pub(crate) deadline_overrun_us_max: u64,
    /// Number of deadline wakes the distribution measured, including on-time
    /// wakes; the denominator the percentiles are worth.
    pub(crate) deadline_overrun_samples: u64,
    /// "p95_subwindow" when the 60 s window is complete, "max" when degraded.
    pub(crate) deadline_overrun_estimator: &'static str,
}

fn last_error() -> u32 {
    // WAIT_FAILED/SetEvent failure must not turn into an apparent success if
    // a provider unexpectedly leaves last-error unset.
    std::io::Error::last_os_error().raw_os_error().filter(|&code| code != 0)
        .map_or(31, |code| code as u32) // ERROR_GEN_FAILURE
}

fn timeout_millis(timeout: Duration) -> u32 {
    timeout.as_nanos().div_ceil(1_000_000).min((u32::MAX - 1) as u128) as u32
}

impl RenderWake {
    pub(crate) fn new() -> Result<Self, String> {
        let event = unsafe { CreateEventW(null_mut(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(format!("Render wake event: {}", std::io::Error::last_os_error()));
        }
        const TIMER_ACCESS: u32 = 0x0010_0002; // SYNCHRONIZE | TIMER_MODIFY_STATE
        let mut timer = unsafe { CreateWaitableTimerExW(null_mut(), std::ptr::null(), 2, TIMER_ACCESS) };
        let mut timer_mode = "highResolution";
        let mut high_resolution_create_error = 0;
        let mut standard_create_error = 0;
        if timer.is_null() {
            high_resolution_create_error = last_error();
            // Older systems may reject the high-resolution flag while still
            // supporting a waitable timer. Keep that fallback observable.
            timer = unsafe { CreateWaitableTimerExW(null_mut(), std::ptr::null(), 0, TIMER_ACCESS) };
            timer_mode = "standard";
            if timer.is_null() {
                standard_create_error = last_error();
                timer_mode = "millisecondFallback";
            }
        }
        Ok(Self {
            event: event as usize,
            timer: timer as usize,
            timer_mode,
            high_resolution_create_error,
            standard_create_error,
            origin: Instant::now(),
            diagnostics: Diagnostics::default(),
        })
    }

    pub(crate) fn event(&self) -> Handle { self.event as Handle }

    pub(crate) fn notify(&self) {
        if unsafe { SetEvent(self.event()) } == 0 {
            let error = last_error();
            self.diagnostics.notify_failures.fetch_add(1, Relaxed);
            self.diagnostics.last_notify_error.store(error as u64, Relaxed);
        }
    }

    pub(crate) fn stats(&self) -> RenderWakeStats {
        let d = &self.diagnostics;
        let elapsed_ns = self.origin.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        let overrun_max_ns = d.deadline_overrun_ns_max.load(Relaxed);
        let distribution = d.overrun.snapshot(elapsed_ns, overrun_max_ns);
        RenderWakeStats {
            timer_mode: self.timer_mode,
            high_resolution_create_error: self.high_resolution_create_error,
            standard_create_error: self.standard_create_error,
            timed_waits: d.timed_waits.load(Relaxed),
            event_wakes: d.event_wakes.load(Relaxed),
            timer_wakes: d.timer_wakes.load(Relaxed),
            fallback_waits: d.fallback_waits.load(Relaxed),
            fallback_timeouts: d.fallback_timeouts.load(Relaxed),
            timer_arm_failures: d.timer_arm_failures.load(Relaxed),
            wait_failures: d.wait_failures.load(Relaxed),
            notify_failures: d.notify_failures.load(Relaxed),
            last_timer_arm_error: d.last_timer_arm_error.load(Relaxed) as u32,
            last_wait_error: d.last_wait_error.load(Relaxed) as u32,
            last_wait_result: d.last_wait_result.load(Relaxed) as u32,
            last_notify_error: d.last_notify_error.load(Relaxed) as u32,
            deadline_wakes: d.deadline_wakes.load(Relaxed),
            deadline_overrun_ns_total: d.deadline_overrun_ns_total.load(Relaxed),
            deadline_overrun_ns_max: overrun_max_ns,
            deadline_overrun_p95_us: distribution.p95_us,
            deadline_overrun_p99_us: distribution.p99_us,
            deadline_overrun_us_max: distribution.max_us,
            deadline_overrun_samples: distribution.samples,
            deadline_overrun_estimator: distribution.estimator.as_str(),
        }
    }

    /// Compatibility adapter. Deadline-aware callers should use wait_until so
    /// time between choosing a target and entering this function is not added
    /// back to the requested delay.
    #[allow(dead_code)]
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> Result<(), u32> {
        let deadline = timeout.map(|timeout| Instant::now().checked_add(timeout)
            .ok_or(87u32)).transpose()?; // ERROR_INVALID_PARAMETER: unrepresentable deadline
        self.wait_until(deadline)
    }

    /// Wait for ingress/upmix notification or the original monotonic deadline.
    /// None waits only for an event; an expired deadline returns immediately
    /// without consuming an event. Callers recheck their state after every wake.
    /// OS wait failures propagate instead of causing a retry/busy loop here.
    pub(crate) fn wait_until(&self, deadline: Option<Instant>) -> Result<(), u32> {
        let Some(deadline) = deadline else {
            let result = unsafe { WaitForSingleObject(self.event(), u32::MAX) };
            return self.complete_wait(result, false, None);
        };
        if deadline <= Instant::now() { return Ok(()); }
        self.diagnostics.timed_waits.fetch_add(1, Relaxed);
        let timer = self.timer as Handle;
        let armed = if !timer.is_null() {
            // SetWaitableTimer uses a relative duration, not an Instant/QPC
            // deadline. Recompute as close to the arm call as possible. A
            // preemption inside/after the syscall can still delay the wake.
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() { return Ok(()); }
            let ticks = -(remaining.as_nanos().div_ceil(100).min(i64::MAX as u128) as i64);
            (unsafe { SetWaitableTimer(timer, &ticks, 0, null_mut(), null_mut(), 0) }) != 0
        } else { false };
        if armed {
            let handles = [self.event(), timer];
            let result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, u32::MAX) };
            self.complete_wait(result, true, Some(deadline))
        } else {
            if !timer.is_null() {
                let error = last_error();
                self.diagnostics.timer_arm_failures.fetch_add(1, Relaxed);
                self.diagnostics.last_timer_arm_error.store(error as u64, Relaxed);
            }
            // Preserve the same target after an unsuccessful timer arm.
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() { return Ok(()); }
            self.diagnostics.fallback_waits.fetch_add(1, Relaxed);
            let millis = timeout_millis(remaining);
            let result = unsafe { WaitForSingleObject(self.event(), millis) };
            self.complete_wait(result, false, Some(deadline))
        }
    }

    fn complete_wait(&self, result: u32, timer_wait: bool, deadline: Option<Instant>) -> Result<(), u32> {
        // Read last-error immediately, before another operation could replace it.
        let error = (result == u32::MAX).then(last_error);
        // One clock read for both the overrun and the sub-window stamp.
        let now = Instant::now();
        let overrun = deadline.map(|deadline| now.saturating_duration_since(deadline));
        let d = &self.diagnostics;
        d.last_wait_result.store(result as u64, Relaxed);
        match result {
            0 => { d.event_wakes.fetch_add(1, Relaxed); }
            1 if timer_wait => { d.timer_wakes.fetch_add(1, Relaxed); }
            258 if !timer_wait && deadline.is_some() => { d.fallback_timeouts.fetch_add(1, Relaxed); }
            _ => {
                let error = error.unwrap_or(13); // ERROR_INVALID_DATA: unexpected wait result
                d.wait_failures.fetch_add(1, Relaxed);
                d.last_wait_error.store(error as u64, Relaxed);
                return Err(error);
            }
        }
        if let Some(overrun) = overrun {
            let overrun_ns = overrun.as_nanos().min(u64::MAX as u128) as u64;
            if overrun_ns > 0 {
                d.deadline_wakes.fetch_add(1, Relaxed);
                d.deadline_overrun_ns_total.fetch_add(overrun_ns, Relaxed);
                d.deadline_overrun_ns_max.fetch_max(overrun_ns, Relaxed);
            }
            // The distribution counts every deadline-bound wake, including
            // exact on-time ones: percentiles drawn only from late wakes would
            // answer "how late when late" instead of "how late does the render
            // thread wake". The legacy counters above keep their late-only
            // meaning.
            let elapsed_ns = now.saturating_duration_since(self.origin).as_nanos().min(u64::MAX as u128) as u64;
            d.overrun.record(elapsed_ns, overrun_ns);
        }
        Ok(())
    }
}

impl Drop for RenderWake {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.event());
            if self.timer != 0 { CloseHandle(self.timer as Handle); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn millisecond_fallback_rounds_up_without_becoming_infinite() {
        assert_eq!(timeout_millis(Duration::ZERO), 0);
        assert_eq!(timeout_millis(Duration::from_micros(200)), 1);
        assert_eq!(timeout_millis(Duration::from_micros(500)), 1);
        assert_eq!(timeout_millis(Duration::MAX), u32::MAX - 1);
    }

    #[test]
    fn event_notification_and_timer_expiry_are_reported_separately() {
        let wake = RenderWake::new().unwrap();
        wake.notify();
        wake.wait(None).unwrap();
        wake.wait(Some(Duration::from_millis(1))).unwrap();
        let stats = wake.stats();
        assert_eq!(stats.event_wakes, 1);
        assert_eq!(stats.timed_waits, 1);
        assert_eq!(stats.timer_wakes + stats.fallback_timeouts, 1);
        assert_eq!(stats.wait_failures, 0);
        assert_eq!(stats.notify_failures, 0);
    }

    #[test]
    fn unexpected_wait_result_is_an_error_not_a_successful_wake() {
        let wake = RenderWake::new().unwrap();
        assert_eq!(wake.complete_wait(128, true, None), Err(13));
        let stats = wake.stats();
        assert_eq!(stats.wait_failures, 1);
        assert_eq!(stats.last_wait_result, 128);
        assert_eq!(stats.last_wait_error, 13);
        assert_eq!(stats.event_wakes + stats.timer_wakes, 0);
    }

    #[test]
    fn expired_deadline_does_not_arm_timer_or_consume_pending_event() {
        let wake = RenderWake::new().unwrap();
        let deadline = Instant::now();
        wake.notify();
        wake.wait_until(Some(deadline)).unwrap();
        assert_eq!(wake.stats().timed_waits, 0);
        assert_eq!(wake.stats().event_wakes, 0);
        wake.wait_until(None).unwrap();
        assert_eq!(wake.stats().event_wakes, 1);
    }

    #[test]
    fn overrun_is_measured_from_original_absolute_deadline() {
        let wake = RenderWake::new().unwrap();
        let deadline = Instant::now() - Duration::from_millis(2);
        wake.complete_wait(1, true, Some(deadline)).unwrap();
        let stats = wake.stats();
        assert_eq!(stats.deadline_wakes, 1);
        assert!(stats.deadline_overrun_ns_total >= 2_000_000);
        assert_eq!(stats.deadline_overrun_ns_total, stats.deadline_overrun_ns_max);
        // The distribution also records the same wake; one sample cannot fill
        // the 60 s window, so it degrades to the exact maximum and says so.
        assert_eq!(stats.deadline_overrun_samples, 1);
        assert_eq!(stats.deadline_overrun_estimator, "max");
        assert_eq!(
            stats.deadline_overrun_us_max,
            stats.deadline_overrun_ns_max.div_ceil(1_000)
        );
        assert_eq!(stats.deadline_overrun_p95_us, stats.deadline_overrun_us_max);
        assert_eq!(stats.deadline_overrun_p99_us, stats.deadline_overrun_us_max);
    }

    #[test]
    fn on_time_deadline_wakes_count_as_distribution_samples() {
        let wake = RenderWake::new().unwrap();
        // A timer wake whose deadline is still in the future: no late-wake
        // counter moves, but the wake is a real latency sample (0 µs overrun).
        wake.complete_wait(1, true, Some(Instant::now() + Duration::from_millis(50)))
            .unwrap();
        let stats = wake.stats();
        assert_eq!(stats.deadline_wakes, 0);
        assert_eq!(stats.deadline_overrun_ns_total, 0);
        assert_eq!(stats.deadline_overrun_ns_max, 0);
        assert_eq!(stats.deadline_overrun_samples, 1);
        assert_eq!(stats.deadline_overrun_us_max, 0);
        assert_eq!(stats.deadline_overrun_estimator, "max");
    }

    #[test]
    fn subwindow_order_statistics_are_the_documented_percentiles() {
        // 100 sub-window maxima 1..=100 in descending order: the 6th largest
        // (95) is p95, the 2nd largest (99) is p99, the largest is the max.
        let mut maxima = [0u64; LATENCY_SUBWINDOWS];
        for (slot, value) in maxima.iter_mut().enumerate() {
            *value = (LATENCY_SUBWINDOWS - slot) as u64;
        }
        let distribution = overrun_distribution(&maxima, 1_234, 100, true);
        assert_eq!(distribution.p95_us, 95);
        assert_eq!(distribution.p99_us, 99);
        assert_eq!(distribution.max_us, 100);
        assert_eq!(distribution.samples, 1_234);
        assert_eq!(distribution.estimator, LatencyEstimator::P95Subwindow);
        assert_eq!(distribution.estimator.as_str(), "p95_subwindow");
    }

    #[test]
    fn a_single_subwindow_outlier_moves_only_the_maximum() {
        // 99 sub-windows at 5 µs and one at 10 ms: both order statistics drop
        // the outlier, only the exact maximum keeps it.
        let mut maxima = [5u64; LATENCY_SUBWINDOWS];
        maxima[37] = 10_000;
        let distribution = overrun_distribution(&maxima, 500, 10_000, true);
        assert_eq!(distribution.p95_us, 5, "p95 drops the top 5 sub-windows");
        assert_eq!(distribution.p99_us, 5, "p99 drops the top 1 sub-window");
        assert_eq!(distribution.max_us, 10_000, "the exact maximum still sees it");
    }

    #[test]
    fn an_unfilled_window_reports_the_lifetime_maximum() {
        let maxima = [7u64; LATENCY_SUBWINDOWS];
        let distribution = overrun_distribution(&maxima, 9, 42, false);
        assert_eq!(
            (distribution.p95_us, distribution.p99_us, distribution.max_us),
            (42, 42, 42)
        );
        assert_eq!(distribution.samples, 9);
        assert_eq!(distribution.estimator, LatencyEstimator::Max);
        assert_eq!(distribution.estimator.as_str(), "max");
    }

    #[test]
    fn overrun_window_keeps_one_maximum_per_600ms_slot() {
        let window = OverrunWindow::default();
        // Every sub-window carries a small and a larger sample: the larger one
        // must win the fetch_max and the slot must count both.
        for index in 0..LATENCY_SUBWINDOWS as u64 {
            let base = index * LATENCY_SUBWINDOW_NS + 1_000;
            window.record(base, 1_000); // 1 µs
            window.record(base + 1_000, (9 + index) * 1_000); // 9..=108 µs
        }
        // Snapshot inside sub-window 99: index 0 is not yet a full window old.
        let now_ns = (LATENCY_SUBWINDOWS as u64 - 1) * LATENCY_SUBWINDOW_NS + 1;
        let distribution = window.snapshot(now_ns, (9 + 99) * 1_000);
        assert_eq!(distribution.samples, 200);
        assert_eq!(distribution.estimator, LatencyEstimator::P95Subwindow);
        assert_eq!(distribution.max_us, 108);
        // Sorted maxima are 9..=108 µs: p99 = 2nd largest = 107, p95 = 6th
        // largest = 103.
        assert_eq!(distribution.p99_us, 107);
        assert_eq!(distribution.p95_us, 103);
    }

    #[test]
    fn a_subwindow_without_samples_degrades_the_estimate() {
        let window = OverrunWindow::default();
        for index in 0..LATENCY_SUBWINDOWS as u64 {
            if index == 50 {
                continue;
            }
            window.record(index * LATENCY_SUBWINDOW_NS + 1, (index + 1) * 1_000);
        }
        let now_ns = (LATENCY_SUBWINDOWS as u64 - 1) * LATENCY_SUBWINDOW_NS + 1;
        let distribution = window.snapshot(now_ns, 100 * 1_000);
        assert_eq!(distribution.estimator, LatencyEstimator::Max);
        assert_eq!(distribution.p95_us, 100);
        assert_eq!(distribution.p99_us, 100);
        assert_eq!(distribution.max_us, 100);
        assert_eq!(distribution.samples, LATENCY_SUBWINDOWS as u64 - 1);
    }

    #[test]
    fn overrun_window_resets_a_slot_after_one_full_window() {
        let window = OverrunWindow::default();
        for index in 0..LATENCY_SUBWINDOWS as u64 {
            window.record(index * LATENCY_SUBWINDOW_NS + 1, (index + 1) * 1_000);
        }
        // One full window later slot 0 belongs to sub-window 100 again; the
        // oldest maximum (1 µs) must not survive into the new generation.
        window.record(100 * LATENCY_SUBWINDOW_NS + 1, 500_000); // 500 µs
        let distribution = window.snapshot(100 * LATENCY_SUBWINDOW_NS + 2, 500_000);
        assert_eq!(distribution.samples, 101);
        assert_eq!(distribution.estimator, LatencyEstimator::P95Subwindow);
        // Sorted maxima: 2..=100 µs plus the 500 µs outlier -> p99 = 100,
        // p95 = 96, and only the exact maximum reports 500.
        assert_eq!(distribution.p95_us, 96);
        assert_eq!(distribution.p99_us, 100);
        assert_eq!(distribution.max_us, 500);
    }
}
