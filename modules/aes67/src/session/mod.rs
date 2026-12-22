//! AES67 send session: RTP pacing on a PTP-anchored media clock.
//!
//! # Latency budget: 15 ms from app buffer to wire
//!
//! Pinned by `the_latency_budget_adds_up_to_fifteen_ms`; changing any row moves
//! the budget and the test fails on purpose.
//!
//! | stage | value | where |
//! | --- | --- | --- |
//! | capture block quantization | 10 ms | host raw tap hands the engine 480-frame blocks |
//! | ring cushion | 4 ms | `CONSUME_DELAY_SLOTS`, held by the consume gate |
//! | send lead | 1 ms (min(slot, 2 ms)) | `LEAD_NS_MAX`, every packet leaves early |
//!
//! The first row is upstream quantization, not something the sender can shrink;
//! the other two are the sender's own late-tolerance.
//!
//! # Parameters that look tunable but are coupled to the budget
//!
//! * `CONSUME_DELAY_SLOTS = 4` - how many slots the consume gate waits after the
//!   producer fills a block. This is THE cushion: while the ring holds more than
//!   one packet the sender can wake late and still put the packet on the wire at
//!   its own timestamp. Raising it raises latency 1:1; lowering it clips exactly
//!   the wake lateness the cushion was meant to absorb.
//! * `CATCH_UP_SLOTS_MAX = 4` / `CATCH_UP_BUDGET_NS = 4 ms` - how many slots one
//!   wake may still send after being late, before the rest are dropped as
//!   `dropped_slots`. Bounded by the cushion, not by the latency budget: inside
//!   4 ms the ring still has the packet, so catching up keeps the stream on time.
//!   Past 4 ms the packets on the wire are genuinely late and only the receiver's
//!   jitter buffer can save them, so bursting more would just push expired audio
//!   at a receiver that then has to drop it anyway.
//! * `LEAD_NS_MAX = 2 ms` - each packet is sent up to this early so a late wake
//!   still lands inside its slot (1 ms at 1 ms ptime, 2 ms at 4 ms ptime).
//! * prebuffer gate = one host block (480 frames) - consumption only starts once a
//!   whole block exists, which is what makes the gate close on block boundaries
//!   instead of dribbling packets.
//! * `clock_servo`: `KP = 0.5`, `KI = 0.01`, `WINDOW_SLOTS = 500`,
//!   `PPM_LIMIT = 200`, target level 456 frames (see `clock_servo.rs`). The level
//!   is sampled once per consumed slot and the PI output moves the consume rate, so
//!   the ring follows the host's sample clock instead of drifting off the PTP grid.
//!
//! # Diagnostic-only environment variables
//!
//! None of these change production behaviour when unset; they exist for
//! measurement sessions and every one of them is described where it is read.
//!
//! * `NSP_AES67_PTP_DIAGNOSTICS=1` - emit the `nsp_aes67 pacing` / `nsp_aes67 ptp`
//!   lines (and the per-session `nsp latency` lines) to stderr. Formatted on the
//!   pacer thread but written by a BELOW_NORMAL helper thread: a synchronous
//!   stderr write on the real-time thread once blocked it for 184 ms, which cost
//!   4% of the slots and was audible as tearing.
//! * `NSP_AES67_CLOCK_SERVO=off` - keep measuring the servo (level mean, windows,
//!   ppm) but stop it from resampling the ring, so the frame accounting is exactly
//!   1:1. Diagnostic only: the session validation gate compares frames received
//!   with frames the host produced, and a correcting consume drifts off that
//!   equality by design.
//! * `NSP_AES67_BUFFER_MS=<8..=1024>` - override the ring capacity (default
//!   100 ms). Used to show that the pre-fix 11.7 s session deaths were ring
//!   overflow (400 ms capacity: `dropped_slots=0` over 165 s).
//! * `NSP_AES67_HOLDOVER_MS` - see the read site; not part of the budget.
//!
use crate::{
    ptp::{self, MediaSource, OpenError, PtpRuntime},
    rtp::{self, Encoding, Flow, Grid, Output, ring::Ring},
    sdp::{self, Reference, Sap},
    time::{
        ClockFit, NS_PER_MS, PacketTiming, RATE_LIMIT_PPM, TimestampMode, TimestampSource,
        fit_rms_limit_ns, timestamp_source,
    },
};
use std::{
    collections::VecDeque,
    fmt,
    io::{self, Write},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use std::fmt::Write as _;

pub const INVALID: i32 = -22;
pub const STATE: i32 = -2;
pub const IO: i32 = -3;
pub const UNAVAILABLE: i32 = -4;
pub const LOCK_TIMEOUT: i32 = -5;
pub const JOIN_TIMEOUT: i32 = -6;
pub const QUEUE_FULL: i32 = -7;
pub const WORKER_FAILURE: i32 = -8;
pub const BUFFER_TOO_SMALL: i32 = -9;
/// EXTENSION: gm mode was requested but the interface MAC could not provide an
/// EUI-64 clock identity, so the sender refuses to fake a grandmaster identity.
pub const PTP_IDENTITY: i32 = -10;
pub const CANCELLED: i32 = -11;

const STARTED: u32 = 1;
const SENDER_EXITED: u32 = 2;
const STOP_COMPLETE: u32 = 3;
const PTP_LOST: u32 = 4;
const MAX_EVENTS: usize = 32;
/// DNS-SD/SAP: repeat a deletion three times for loss robustness, as the
/// daemon does (sap.hpp max_deletions = 3).
const SAP_DELETE_REPEATS: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Event {
    pub kind: u32,
    pub code: i32,
    pub detail: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Counters {
    pub packets: u64,
    pub silent: u64,
    pub dropped: u64,
    pub late: u64,
    pub errors: u64,
    pub bytes: u64,
    pub locked: u32,
    pub timestamping: u32,
    pub offset_ns: f64,
    pub rate_ppm: f64,
    pub fit_rms_ns: f64,
}

/// Wake strategy for the RTP send grid. Chosen once per session through
/// playback.json `aes67.pacing` and carried in ABI reserved byte 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pacing {
    /// Whole-interval QPC spin: p99 wake lateness stays far below one packet
    /// time at the cost of one pinned core. The core is per output session, not
    /// per flow: all of a session's flows are sent from the same pacing thread.
    #[default]
    LowLatency,
    /// Waitable timer only, no spinning: minimal CPU, wake lateness follows
    /// the OS timer granularity (about 0.5 ms typical, ~1.2 ms p99 here).
    Standard,
}

impl Pacing {
    /// ABI byte: 0 keeps the low-latency default, 1 selects the timer.
    pub fn from_abi(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::LowLatency),
            1 => Some(Self::Standard),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::LowLatency => "low_latency",
            Self::Standard => "standard",
        }
    }
}

pub struct Config {
    pub channels: usize,
    pub inputs: usize,
    pub map: Vec<usize>,
    pub labels: Vec<String>,
    pub name: String,
    pub capacity: usize,
    pub prebuffer: usize,
    pub ptp: ptp::Config,
    pub mode: TimestampMode,
    pub lock_timeout: Duration,
    pub flows: Vec<Flow>,
    pub sap: bool,
    pub sap_interval: Duration,
    pub sap_destination: std::net::Ipv4Addr,
    pub timing: PacketTiming,
    pub encoding: Encoding,
    pub pacing: Pacing,
}

#[derive(Clone, Copy, Debug)]
struct Failure {
    code: i32,
    detail: i32,
}
impl Failure {
    fn new(code: i32) -> Self {
        Self { code, detail: 0 }
    }
}
impl From<io::Error> for Failure {
    fn from(err: io::Error) -> Self {
        Self {
            code: IO,
            detail: err.raw_os_error().unwrap_or(0),
        }
    }
}

type Events = Arc<Mutex<VecDeque<Event>>>;
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}
fn event(events: &Events, kind: u32, failure: Failure) {
    let mut events = lock(events);
    if events.len() == MAX_EVENTS {
        events.pop_front();
    }
    events.push_back(Event {
        kind,
        code: failure.code,
        detail: failure.detail,
    });
}

struct Audio {
    ring: Ring,
    accept: bool,
    discard: bool,
}

/// One announced SDP and its RFC 2974 message identifier hash. The hash is a
/// CRC-16 of exactly the bytes announced, so any description change yields a
/// new identity and a deletion can reference the old one.
#[derive(Clone)]
struct Description {
    sdp: String,
    hash: u16,
}

struct Run {
    config: Arc<Config>,
    audio: Mutex<Audio>,
    cancel: AtomicBool,
    counters: Mutex<Counters>,
    /// Latest PTP status snapshot, refreshed every worker iteration for the
    /// nsp_aes67_ptp_status export.
    ptp_status: Mutex<Option<ptp::PtpStatus>>,
    descriptions: Mutex<Vec<Description>>,
}

struct Worker {
    join: JoinHandle<()>,
    run: Arc<Run>,
}

// The worker may prepare the first SDP at lock, but the first announcement
// and media send require one final acceptance from the start caller.
type StartupReply = Result<mpsc::SyncSender<()>, Failure>;

#[derive(Default)]
pub struct Session {
    config: Mutex<Option<Arc<Config>>>,
    worker: Mutex<Option<Worker>>,
    audio_handle: Mutex<Option<Arc<Run>>>,
    events: Events,
    last: Mutex<Counters>,
}

impl Session {
    pub fn configure(&self, config: Config) -> i32 {
        if lock(&self.worker).is_some() {
            return STATE;
        }
        *lock(&self.config) = Some(Arc::new(config));
        0
    }

    pub fn start(&self) -> i32 {
        self.start_cancellable(|| false)
    }

    pub fn start_cancellable(&self, mut cancelled: impl FnMut() -> bool) -> i32 {
        let mut worker = lock(&self.worker);
        if worker.is_some() {
            return STATE;
        }
        let Some(config) = lock(&self.config).clone() else {
            return STATE;
        };
        if cancelled() {
            return CANCELLED;
        }
        *lock(&self.last) = Counters::default();
        let (mode, source) = match timestamp_source(config.mode) {
            Ok(pair) => pair,
            Err(_) => return UNAVAILABLE,
        };
        let network = match Network::open(&config, source) {
            Ok(network) => network,
            Err(failure) => return failure.code,
        };
        if cancelled() {
            return CANCELLED;
        }
        let run = Arc::new(Run {
            audio: Mutex::new(Audio {
                // Capacity is the only bound. A steady 10 ms block fills at
                // most one block; the ring must never treat its arrival as
                // backlog. Re-anchoring is reserved for a producer jump larger
                // than the whole ring (see Ring::copy).
                ring: Ring::new(config.capacity, config.channels),
                accept: true,
                discard: false,
            }),
            config,
            cancel: AtomicBool::new(false),
            counters: Mutex::new(Counters {
                timestamping: mode as u32,
                ..Counters::default()
            }),
            ptp_status: Mutex::new(None),
            descriptions: Mutex::new(Vec::new()),
        });
        let (start_tx, start_rx) = mpsc::sync_channel(1);
        let thread_run = Arc::clone(&run);
        let events = Arc::clone(&self.events);
        let join = match thread::Builder::new()
            .name("nsp-aes67".into())
            .spawn(move || {
                let mut startup = Some(start_tx);
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    network.run(&thread_run, &events, &mut startup)
                }))
                .unwrap_or_else(|_| Err(Failure::new(WORKER_FAILURE)));
                {
                    let mut audio = lock(&thread_run.audio);
                    audio.accept = false;
                    audio.ring.clear();
                }
                lock(&thread_run.counters).locked = 0;
                lock(&thread_run.descriptions).clear();
                match (startup, outcome) {
                    (Some(tx), Err(failure)) => {
                        let _ = tx.send(Err(failure));
                    }
                    (Some(tx), Ok(())) => {
                        let _ = tx.send(Err(Failure::new(STATE)));
                    }
                    (None, Err(failure)) => event(&events, SENDER_EXITED, failure),
                    (None, Ok(())) => (),
                }
            }) {
            Ok(join) => join,
            Err(_) => return IO,
        };
        self.await_start(&mut worker, Worker { join, run }, start_rx, cancelled)
    }

    // The host callback belongs to the control thread. Never move it or its
    // borrowed context into the pacer, or make stop race the startup mutex.
    fn await_start(
        &self,
        worker: &mut Option<Worker>,
        pending: Worker,
        rx: mpsc::Receiver<StartupReply>,
        mut cancelled: impl FnMut() -> bool,
    ) -> i32 {
        let run = &pending.run;
        // Preserve the legacy status/counters view during clock acquisition.
        *lock(&self.audio_handle) = Some(Arc::clone(run));
        let wait = run.config.lock_timeout.min(Duration::from_secs(120)) + Duration::from_secs(1);
        let deadline = Instant::now() + wait;
        let result = loop {
            if cancelled() {
                break CANCELLED;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break LOCK_TIMEOUT;
            }
            let response = rx.recv_timeout(remaining.min(Duration::from_millis(25)));
            if matches!(response, Err(mpsc::RecvTimeoutError::Timeout)) {
                continue;
            }
            // Cancellation takes precedence even if the sender just locked.
            if cancelled() {
                break CANCELLED;
            }
            match response {
                Ok(Ok(accept)) => {
                    event(&self.events, STARTED, Failure::new(0));
                    let _ = accept.send(());
                    break 0;
                }
                failure => {
                    let _ = pending.join.join();
                    *lock(&self.audio_handle) = None;
                    *lock(&self.last) = *lock(&run.counters);
                    return failure.ok().and_then(Result::err)
                        .map_or(WORKER_FAILURE, |failure| failure.code);
                }
            }
        };
        if result != 0 {
            run.cancel.store(true, Ordering::Release);
            *lock(&self.audio_handle) = None;
        }
        // On cancellation or timeout close() retains the worker until joined.
        *worker = Some(pending);
        result
    }

    pub fn stop(&self, timeout_ms: u32) -> i32 {
        let mut worker = lock(&self.worker);
        let Some(current) = &*worker else {
            return 0;
        };
        current.run.cancel.store(true, Ordering::Release);
        *lock(&self.audio_handle) = None;
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        while !current.join.is_finished() {
            if Instant::now() >= deadline {
                return JOIN_TIMEOUT;
            }
            thread::sleep(Duration::from_micros(100));
        }
        let current = worker.take().unwrap();
        let joined = current.join.join();
        *lock(&self.last) = *lock(&current.run.counters);
        drop(current.run);
        if joined.is_err() {
            return WORKER_FAILURE;
        }
        event(&self.events, STOP_COMPLETE, Failure::new(0));
        0
    }
    pub fn poll(&self) -> Option<Event> {
        lock(&self.events).pop_front()
    }

    /// Re-anchors, queued frames and capacity. Read before stop: the ring lives
    /// with the worker, and Counters has a last-value fallback while this does
    /// not.
    pub fn ring_stats(&self) -> Option<(u64, u64, u64)> {
        let handle = lock(&self.audio_handle);
        let run = handle.as_ref()?;
        let audio = lock(&run.audio);
        Some((
            audio.ring.resyncs(),
            audio.ring.frames() as u64,
            audio.ring.capacity_frames() as u64,
        ))
    }

    pub fn counters(&self) -> Counters {
        let worker = lock(&self.worker);
        worker
            .as_ref()
            .map_or_else(|| *lock(&self.last), |w| *lock(&w.run.counters))
    }

    /// Latest PTP mode/role/source snapshot (EXTENSION export; the counters
    /// struct is size-stable so the role is reported through this function and
    /// the diagnostics log line).
    pub fn ptp_status(&self) -> Option<ptp::PtpStatus> {
        lock(&self.audio_handle)
            .as_ref()
            .and_then(|run| *lock(&run.ptp_status))
    }

    pub fn with_sdp(&self, index: usize, use_sdp: impl FnOnce(&str) -> i32) -> i32 {
        let worker = lock(&self.worker);
        let Some(worker) = &*worker else {
            return STATE;
        };
        if index >= worker.run.config.flows.len() {
            return INVALID;
        }
        let descriptions = lock(&worker.run.descriptions);
        descriptions
            .get(index)
            .map_or(STATE, |sdp| use_sdp(&sdp.sdp))
    }

    /// The caller keeps the PCM readable until this function returns. Shared
    /// handle and ring locks are released before returning to the C release hook.
    pub unsafe fn submit(
        &self,
        first: u64,
        pcm: *const f32,
        frames: usize,
        channels: usize,
    ) -> i32 {
        // Keep the handle guard until the ring copy returns. Stop waits for any
        // in-progress copy before dropping its last references and acknowledging.
        let handle = lock(&self.audio_handle);
        let Some(run) = &*handle else {
            return STATE;
        };
        if channels != run.config.inputs {
            return INVALID;
        }
        let mut audio = lock(&run.audio);
        if !audio.accept {
            return STATE;
        }
        if audio.discard {
            lock(&run.counters).dropped += frames as u64;
            return 0;
        }
        if frames > run.config.capacity {
            lock(&run.counters).dropped += frames as u64;
            return QUEUE_FULL;
        }
        let input = unsafe { std::slice::from_raw_parts(pcm, frames * channels) };
        match audio.ring.copy(first, input, channels, &run.config.map) {
            Some(accepted) => {
                lock(&run.counters).late += accepted.late;
                0
            }
            None => {
                lock(&run.counters).dropped += frames as u64;
                QUEUE_FULL
            }
        }
    }
}

/// Converts a time budget into the number of grid slots one wake-up may send
/// before dropping the rest. A fixed slot count is ptime-dependent: 8 slots is
/// 8 ms at 1 ms ptime but 32 ms at 4 ms, a burst large enough to overflow the
/// ASIO host buffer. Bounding the burst in real time keeps it constant.
pub(crate) fn catch_up_slots(slot_period_ns: i128, budget_ns: i128) -> u32 {
    (budget_ns / slot_period_ns.max(1)).clamp(1, i128::from(CATCH_UP_SLOTS_MAX)) as u32
}

/// Local policy, not an AES67 requirement. The protocol fixes what a packet means
/// (RTP timestamps on a PTP media clock) and puts recovery on the receiver, so
/// nothing standard says how much a sender may burst after waking late; Dante and
/// RAVENNA style senders simply send the backlog and let the receiver's jitter
/// buffer absorb it.
///
/// The window is deliberately the same 4 ms the consume cushion holds
/// (`CONSUME_DELAY_SLOTS`): a wake that late is covered by the cushion, so the
/// audio leaves as a short burst instead of being discarded here. A receiver whose
/// buffer cannot take four 1 ms packets drops them itself, and that is the outcome
/// we prefer: losing audio at the receiver because its buffer overflowed beats
/// losing it at the sender while the receiver still had room.
const CATCH_UP_SLOTS_MAX: u32 = 4;

/// Catch-up budget: 4 ms of audio, matching the cushion above. Slots beyond the
/// batch are dropped by `Grid::due` and counted in `dropped_slots`.
const CATCH_UP_BUDGET_NS: i128 = 4_000_000;

/// How far ahead of its own grid instant a packet is sent. The RTP timestamp,
/// not the send instant, carries the sample position, so the lead spends no
/// playout latency: it only moves each arrival earlier, which is exactly the
/// headroom a late wake-up would otherwise eat. One slot is the natural bound,
/// but one slot is not enough at 1 ms ptime -- the pacer wakes about 0.5 ms late
/// typically and ~1.2 ms at p99 (see Pacing::Standard), so a 1 ms lead would
/// cover the mean and miss the tail that turns into catch-up bursts. The 2 ms
/// cap covers that tail at 1 ms ptime and is still half a slot at 4 ms.
pub(crate) fn lead_ns(slot_period_ns: i128) -> i128 {
    slot_period_ns.min(LEAD_NS_MAX)
}

/// Longest lead any ptime gets: two milliseconds.
const LEAD_NS_MAX: i128 = 2_000_000;

/// Spin budget for the final approach to a packet deadline. Windows rounds a
/// relative waitable timer up by roughly the system timer tick (~0.5 ms on the
/// target machines), which is larger than the 1 ms packet period. At 1 ms the
/// worker therefore spins the whole slot and never arms the timer; wake lateness
/// falls to sub-millisecond and the remaining tail is Windows scheduling/DPC,
/// not the timer. A PTP fit update can move the remaining time above one slot
/// for one iteration; arming the timer there would add another ~0.5 ms wake-up,
/// so the whole-slot mode skips the timer entirely and busy-waits through that
/// short window. At 4 ms the short spin lets the timer cover the wait.
/// Spin budget for the chosen pacing profile. `standard` spends no CPU
/// spinning while a high-resolution timer exists; without one `wait()`
/// returns immediately, so the standard profile would become a busy loop
/// and the shipped per-packet-time heuristic applies instead.
fn spin_budget(pacing: Pacing, timer_ready: bool, packet_time_us: u32, slot_period_ns: i128) -> i128 {
    match pacing {
        Pacing::Standard if timer_ready => 0,
        _ => spin_budget_ns(packet_time_us, slot_period_ns),
    }
}

pub(crate) fn spin_budget_ns(packet_time_us: u32, slot_period_ns: i128) -> i128 {
    if packet_time_us <= 1_000 {
        slot_period_ns.max(1)
    } else {
        (slot_period_ns / 8).clamp(1, 500_000)
    }
}

/// Whether a new SDP set needs the previous SAP session withdrawn. Identical
/// hashes are a plain refresh; a changed hash must be deleted per RFC 2974
/// section 3.2 or receivers keep the stale session until the implicit timeout.
fn descriptions_changed(old: &[Description], new: &[Description]) -> bool {
    old.len() != new.len()
        || old
            .iter()
            .map(|description| description.hash)
            .ne(new.iter().map(|description| description.hash))
}

mod clock_servo;
mod pacer;

/// One diagnostics publish, from the pacer thread to the writer thread.
///
/// Every field is plain data: building this formats nothing, allocates nothing
/// and touches no I/O, so the send path only ever hands over values. The writer
/// thread renders the two lines from it.
#[derive(Clone, Copy)]
struct DiagSnapshot {
    unix_ns: u128,
    state: &'static str,
    timer: &'static str,
    priority: &'static str,
    rate: u32,
    ptime_us: u32,
    samples_per_packet: u32,
    max_catch_up: u32,
    packets: u64,
    frames: u64,
    due_slots: u64,
    caught_up_slots: u64,
    dropped_slots: u64,
    max_wake_late_us: u64,
    p99_wake_late_us: u64,
    ring_dropped: u64,
    send_errors: u64,
    silent_packets: u64,
    ring_frames: usize,
    consumed_frames: u64,
    nonzero_frames: u64,
    peak_abs: f32,
    nonzero_frames_total: u64,
    pacing: &'static str,
    clock_ppm: f64,
    clock_mean_frames: f64,
    clock_windows: u64,
    wake_p50_us: u64,
    wake_p90_us: u64,
    wake_p95_us: u64,
    wake_p99_us: u64,
    wake_real_max_us: i64,
    wake_samples: u64,
    ptp_mode: &'static str,
    role: &'static str,
    source: &'static str,
    gm: Option<[u8; 8]>,
    domain: u8,
    time_traceable: bool,
    ptp_timescale: bool,
    reason: &'static str,
    timestamping: TimestampMode,
    offset_ns: f64,
    rate_ppm: f64,
    fit_rms_ns: f64,
    rms_limit_ns: f64,
    holdover_ms: u32,
    sap_interval_ms: u128,
    transitions: u64,
    /// `ptp::Diagnostics` is private field by field and neither `Copy` nor
    /// `Clone`, so its `Debug` text is the only way to keep the follower
    /// counters on the line. Rendering it is the one formatter call the pacer
    /// still makes: bounded, allocation free, once a second.
    follower: FollowerDump,
}

impl DiagSnapshot {
    /// The exact two lines the pacer used to write. Field order, separators and
    /// every number format are unchanged, so report parsers keep their columns.
    fn render(&self) -> String {
        let mut text = String::with_capacity(1536);
        let _ = writeln!(
            text,
            "nsp_aes67 pacing unix_ns={} state={} timer={} priority={} rate={} ptime_us={} samples_per_packet={} max_catch_up_slots={} packetsSent={} framesSent={} due_slots={} caught_up_slots={} dropped_slots={} max_wake_late_us={} p99_wake_late_us={} ring_dropped={} send_errors={} silent_packets={} ring_frames={} consumed_frames={} nonzero_frames={} peak_abs={:.3} nonzero_frames_total={} pacing={} clock_ppm={:.2} clock_mean_frames={:.1} clock_windows={} wake_p50_us={} wake_p90_us={} wake_p95_us={} wake_p99_us={} wake_real_max_us={} wake_samples={}",
            self.unix_ns,
            self.state,
            self.timer,
            self.priority,
            self.rate,
            self.ptime_us,
            self.samples_per_packet,
            self.max_catch_up,
            self.packets,
            self.frames,
            self.due_slots,
            self.caught_up_slots,
            self.dropped_slots,
            self.max_wake_late_us,
            self.p99_wake_late_us,
            self.ring_dropped,
            self.send_errors,
            self.silent_packets,
            self.ring_frames,
            self.consumed_frames,
            self.nonzero_frames,
            self.peak_abs,
            self.nonzero_frames_total,
            self.pacing,
            self.clock_ppm,
            self.clock_mean_frames,
            self.clock_windows,
            self.wake_p50_us,
            self.wake_p90_us,
            self.wake_p95_us,
            self.wake_p99_us,
            self.wake_real_max_us,
            self.wake_samples,
        );
        let _ = writeln!(
            text,
            "nsp_aes67 ptp unix_ns={} state={} mode={} role={} source={} gm={} domain={} time_traceable={} ptp_timescale={} reason={} timestamping={:?} offset_ns={} rate_ppm={} fit_rms_ns={} rms_limit_ns={} rate_limit_ppm={RATE_LIMIT_PPM} holdover_ms={} sap_interval_ms={} transitions={} {}",
            self.unix_ns,
            self.state,
            self.ptp_mode,
            self.role,
            self.source,
            Gm(self.gm),
            self.domain,
            self.time_traceable,
            self.ptp_timescale,
            self.reason,
            self.timestamping,
            self.offset_ns,
            self.rate_ppm,
            self.fit_rms_ns,
            self.rms_limit_ns,
            self.holdover_ms,
            self.sap_interval_ms,
            self.transitions,
            self.follower.text(),
        );
        text
    }
}

/// Room for the `Debug` text of `ptp::Diagnostics`: the widest value it can
/// print (every counter at u64::MAX, an i128 interval, a long reason string)
/// stays under this, so the dump is not truncated in practice.
const FOLLOWER_DUMP_CAP: usize = 1024;

/// Allocation-free sink for the follower diagnostics text.
#[derive(Clone, Copy)]
struct FollowerDump {
    bytes: [u8; FOLLOWER_DUMP_CAP],
    len: u16,
}

impl FollowerDump {
    /// `Debug` text of the follower counters, rendered into the fixed buffer.
    fn of(diagnostics: &ptp::Diagnostics) -> Self {
        struct Sink<'a>(&'a mut FollowerDump);
        impl fmt::Write for Sink<'_> {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                let start = usize::from(self.0.len);
                let end = start + text.len();
                if end > FOLLOWER_DUMP_CAP {
                    // Truncation only ever costs trailing diagnostics text.
                    return Err(fmt::Error);
                }
                self.0.bytes[start..end].copy_from_slice(text.as_bytes());
                self.0.len = end as u16;
                Ok(())
            }
        }
        let mut dump = Self {
            bytes: [0; FOLLOWER_DUMP_CAP],
            len: 0,
        };
        let _ = write!(Sink(&mut dump), "{diagnostics:?}");
        dump
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

/// A grandmaster identity as the dash separated uppercase octets the line has
/// always printed, without the per-line `Vec<String>` the pacer used to build.
#[derive(Clone, Copy)]
struct Gm(Option<[u8; 8]>);

impl fmt::Display for Gm {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(identity) = self.0 else {
            return formatter.write_str("-");
        };
        for (index, octet) in identity.iter().enumerate() {
            if index > 0 {
                formatter.write_str("-")?;
            }
            write!(formatter, "{octet:02X}")?;
        }
        Ok(())
    }
}

/// How often the writer looks for a new snapshot. Ten times faster than the
/// once-per-second publish on purpose: an equal period aliases the publish and
/// drops a line whenever two snapshots fall inside one wait.
const DIAG_POLL: Duration = Duration::from_millis(100);

/// The pacer side of the diagnostics: a one-way mailbox plus the writer thread
/// that drains it. Diagnostics off means no slot, no thread and no snapshot.
struct DiagSink {
    slot: Option<Arc<Mutex<Option<DiagSnapshot>>>>,
    /// Closing this wakes the writer out of its poll wait; nothing is ever sent.
    wake: Option<mpsc::Sender<()>>,
    writer: Option<JoinHandle<()>>,
}

impl DiagSink {
    fn start(enabled: bool) -> Self {
        if !enabled {
            return Self {
                slot: None,
                wake: None,
                writer: None,
            };
        }
        let slot = Arc::new(Mutex::new(None));
        let (wake, wait) = mpsc::channel::<()>();
        let spawned = {
            let slot = Arc::clone(&slot);
            thread::Builder::new()
                .name("nsp-aes67-diagnostics".into())
                .spawn(move || write_diagnostics(&slot, &wait))
        };
        match spawned {
            Ok(writer) => Self {
                slot: Some(slot),
                wake: Some(wake),
                writer: Some(writer),
            },
            Err(_) => {
                // No helper thread: drop the diagnostics instead of moving the
                // write back onto the pacer, which is exactly what must not
                // happen. One startup line says why they are missing.
                let _ = writeln!(
                    io::stderr(),
                    "nsp_aes67 diagnostics warning=writer_thread_unavailable"
                );
                Self {
                    slot: None,
                    wake: None,
                    writer: None,
                }
            }
        }
    }

    /// Called on the pacer thread once a second: no format, no allocation, no
    /// blocking. A busy writer keeps the previous snapshot; the newer one wins.
    fn publish(&self, snapshot: DiagSnapshot) {
        let Some(slot) = self.slot.as_ref() else {
            return;
        };
        if let Ok(mut slot) = slot.try_lock() {
            *slot = Some(snapshot);
        }
    }
}

impl Drop for DiagSink {
    fn drop(&mut self) {
        // stop/close bound the wait for this worker. Never report completion
        // while a detached writer could still execute code in the DLL.
        self.wake.take();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

/// The diagnostics writer: the only place that formats a line, allocates or
/// touches stderr. It runs at below normal priority so a slow console costs the
/// pacer nothing.
fn write_diagnostics(slot: &Mutex<Option<DiagSnapshot>>, wait: &mpsc::Receiver<()>) {
    if !thread_priority::below_normal() {
        let _ = writeln!(
            io::stderr(),
            "nsp_aes67 diagnostics warning=thread_priority_unavailable"
        );
    }
    let mut stderr = io::stderr();
    loop {
        match wait.recv_timeout(DIAG_POLL) {
            // The session dropped the channel: nothing more to write.
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            // Poll tick, or a stray wake: take whatever the pacer published.
            Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => (),
        }
        let snapshot = match slot.lock() {
            Ok(mut slot) => slot.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        let Some(snapshot) = snapshot else {
            continue;
        };
        let text = snapshot.render();
        // A broken stderr ends the thread instead of retrying every second.
        if stderr.write_all(text.as_bytes()).is_err() {
            break;
        }
        let _ = stderr.flush();
    }
}

/// Drops the diagnostics thread below normal priority so its stderr write never
/// competes with the pacer or the host audio thread.
#[cfg(windows)]
mod thread_priority {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> Handle;
        fn SetThreadPriority(thread: Handle, priority: i32) -> i32;
    }

    pub(super) fn below_normal() -> bool {
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) != 0 }
    }
}

#[cfg(not(windows))]
mod thread_priority {
    /// Nothing to lower on this platform.
    pub(super) fn below_normal() -> bool {
        true
    }
}

struct Network {
    ptp: PtpRuntime,
    outputs: Vec<Output>,
    sap: Vec<Sap>,
    id: u64,
}
impl Network {
    fn open(config: &Config, source: Box<dyn TimestampSource>) -> Result<Self, Failure> {
        let ptp = PtpRuntime::open(config.ptp.clone(), source).map_err(|error| match error {
            OpenError::Io(error) => Failure::from(error),
            OpenError::GmIdentityUnavailable => Failure::new(PTP_IDENTITY),
        })?;
        let outputs: Vec<_> = config
            .flows
            .iter()
            .cloned()
            .map(|flow| Output::open(flow, config.encoding))
            .collect::<io::Result<_>>()?;

        let id = stable_session_id(config);
        let sap = if config.sap {
            outputs
                .iter()
                .map(|output| Sap::open(output, config.sap_destination))
                .collect::<io::Result<_>>()?
        } else {
            Vec::new()
        };
        Ok(Self {
            ptp,
            outputs,
            sap,
            id,
        })
    }

    fn run(
        mut self,
        run: &Run,
        events: &Events,
        startup: &mut Option<mpsc::SyncSender<StartupReply>>,
    ) -> Result<(), Failure> {
        let mut stream = Stream::new(
            run.config.channels,
            self.outputs.len(),
            run.config.timing,
        );
        stream.version = 0;
        // 0 (the default) means no holdover: losing the reference stops RTP in
        // the same step, so the sender never transmits without a PTP-locked
        // media clock. A positive value rides out a short reference hiccup on
        // the last fit; the stream is free-running while that lasts, so the SAP
        // refresh below is gated on a live clock and the announcement ages out
        // instead of renewing a lock the sender no longer has.
        let holdover_ms = std::env::var("NSP_AES67_HOLDOVER_MS")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|ms| *ms == 0 || (1000..=3000).contains(ms))
            .unwrap_or(0);
        let holdover_ns = i128::from(holdover_ms) * NS_PER_MS;
        let diagnostic = std::env::var("NSP_AES67_PTP_DIAGNOSTICS").as_deref() == Ok("1");
        // Diagnostics are a background job: the pacer only publishes a plain
        // snapshot once a second and a low-priority thread formats and writes it.
        // A synchronous stderr write can block for hundreds of milliseconds (file
        // system, AV scan on a redirected file), and on the pacer thread that
        // stall shows up as dropped slots and audible gaps.
        let diagnostics = DiagSink::start(diagnostic);
        // Fixed budget: an override could put seconds of stale audio on the wire.
        let max_catch_up = catch_up_slots(run.config.timing.slot_period_ns(), CATCH_UP_BUDGET_NS);
        let pacer = pacer::Pacer::new();
        let slot_period_ns = run.config.timing.slot_period_ns();
        // Every packet goes out up to this far ahead of its own grid instant, so
        // a wake-up that is late still lands inside the slot instead of turning
        // into a catch-up burst of already expired packets.
        let lead = lead_ns(slot_period_ns);
        // Pacing profiles: lowLatency spins through the whole packet interval
        // (below one packet time the timer alone cannot hold p99), standard
        // sleeps on the high-resolution timer and spends no CPU spinning.
        let timer_ready = pacer.timer() == "high_resolution_waitable_timer";
        let spin_ns = spin_budget(
            run.config.pacing,
            timer_ready,
            run.config.timing.packet_time_us(),
            slot_period_ns,
        );
        // A whole-slot spin leaves no room for the timer's ~0.5 ms rounding.
        // Keep the timer for the coarser modes only; in the fine modes an
        // occasional fit update that moves the deadline more than one slot
        // ahead is short enough to spin through.
        let full_spin = spin_ns >= slot_period_ns;
        let mut next_log = 0;
        let mut deadline = Instant::now() + run.config.lock_timeout;
        let mut last_status = self.ptp.status();
        let mut last_role = last_status.role;
        let outcome = 'sender: loop {
            if run.cancel.load(Ordering::Acquire) {
                break Ok(());
            }
            let now = self.ptp.now_ns();
            // Session-owned timing signals for the role state machine: a real
            // holdover expiry is a fallback trigger in auto mode, and the
            // startup lock deadline distinguishes degraded from failed startup.
            let lost = stream.holdover_until.is_some_and(|until| now >= until)
                && self.ptp.media_clock().is_none();
            self.ptp.note_loss_expired(lost);
            let lock_expired = self.ptp.media_clock().is_none() && Instant::now() >= deadline;
            self.ptp.note_lock_expired(lock_expired);
            if let Err(error) = self.ptp.tick() {
                break Err(error.into());
            }
            let now = self.ptp.now_ns();
            let status = self.ptp.status();
            *lock(&run.ptp_status) = Some(status);
            let transitioned = status != last_status;
            let planned = status.role != last_role;
            if transitioned {
                last_status = status;
                last_role = status.role;
            }
            let clock = self.ptp.media_clock();
            if clock.is_some() {
                // While a media clock exists the lock deadline only counts the
                // time since the last good clock; it gates startup and the
                // paused rediscovery window, not ordinary holdover.
                deadline = Instant::now() + run.config.lock_timeout;
            }
            let mut log_transition = transitioned;
            if stream.source.is_some()
                && stream.holdover_until.is_none()
                && clock.is_none()
                && !planned
            {
                if holdover_ns > 0 {
                    // Opt-in holdover keeps RTP alive on the last accepted fit
                    // for a short reference hiccup.
                    stream.holdover_until = Some(now + holdover_ns);
                    lock(&run.counters).locked = 0;
                    event(events, PTP_LOST, Failure::new(0));
                    log_transition = true;
                } else {
                    // Default: no media clock means no RTP. Stopping the stream
                    // and withdrawing the announcement in the same step is what
                    // keeps a free-running stream off the wire.
                    self.deactivate(run, &mut stream, true);
                    deadline = Instant::now() + run.config.lock_timeout;
                    event(events, PTP_LOST, Failure::new(0));
                    log_transition = true;
                }
            }
            if stream.holdover_until.is_some_and(|until| now >= until) && clock.is_none() {
                // No role fallback produced a media clock. Explicit slave mode
                // keeps the pre-existing behavior: pause, then exit LOCK_TIMEOUT
                // when the lock deadline passes.
                self.deactivate(run, &mut stream, true);
                deadline = Instant::now() + run.config.lock_timeout;
                log_transition = true;
            }
            if let Some((media, fit)) = clock {
                // The media clock always comes from the followed grandmaster.
                let MediaSource::Ptp(gm) = media;
                let reference = Reference::Ptp {
                    gm,
                    domain: run.config.ptp.domain,
                };
                if stream.source != Some(media) || stream.reference != Some(reference) {
                    let preserve_grid = stream.source == Some(media)
                        && stream.last_fit.is_some_and(|old| {
                            (old.ptp_ns(now) - fit.ptp_ns(now)).abs() <= NS_PER_MS
                        });
                    if run.cancel.load(Ordering::Acquire) {
                        break Ok(());
                    }
                    self.activate(run, &mut stream, media, reference, now, preserve_grid);
                    log_transition = true;
                    self.update_clock(run, now, fit, media);
                    if let Some(tx) = startup.take() {
                        // Startup only. No callback, file I/O or handshake is
                        // needed on subsequent media slots or PTP relocks.
                        let (accept, permission) = mpsc::sync_channel(1);
                        if tx.send(Ok(accept)).is_err() || permission.recv().is_err() {
                            // An unpublished SDP needs no SAP withdrawal.
                            stream.descriptions.clear();
                            break Ok(());
                        }
                    }
                }
                // Re-locking to the same GM also ends this holdover window.
                if stream.holdover_until.take().is_some() {
                    log_transition = true;
                }
                stream.last_fit = Some(fit);
                self.update_clock(run, now, fit, media);
            }
            // SAP follows the media clock: refresh only while the sender is
            // actually locked. In opt-in holdover the stream is free-running,
            // so the previous announcement is left to age out rather than
            // renewed as if the lock still held. A role change raises the SDP
            // version, so activate() withdraws the previous session hash and
            // announces the new one (RFC 2974 section 3.2).
            if now >= stream.next_sap
                && !self.sap.is_empty()
                && !stream.descriptions.is_empty()
                && clock.is_some()
            {
                self.announce(run, &stream.descriptions, false);
                stream.next_sap = now
                    + duration_ns(run.config.sap_interval)
                    + rfc2974_offset(run.config.sap_interval, self.id ^ now as u64);
            }
            let pacing_fit = clock
                .map(|(_, fit)| fit)
                .or_else(|| stream.holdover_until.and(stream.last_fit));
            if diagnostic && (log_transition || now >= next_log) {
                let state = if clock.is_some() {
                    "locked"
                } else if stream.holdover_until.is_some() {
                    "holdover"
                } else if startup.is_some() {
                    "acquiring"
                } else {
                    "paused"
                };
                let counters = *lock(&run.counters);
                let timestamping = if counters.timestamping == TimestampMode::Hardware as u32 {
                    TimestampMode::Hardware
                } else {
                    TimestampMode::Software
                };
                let pcm = stream.pcm.take();
                let metrics = &stream.pacing;
                let latency = metrics.wake_latency();
                let samples = run.config.timing.samples_per_packet();
                // Publication only: no format, no allocation, no I/O and no
                // blocking. The writer thread turns this into the two lines.
                diagnostics.publish(DiagSnapshot {
                    unix_ns: SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos(),
                    state,
                    timer: pacer.timer(),
                    priority: pacer.priority(),
                    rate: run.config.timing.sample_rate(),
                    ptime_us: run.config.timing.packet_time_us(),
                    samples_per_packet: samples,
                    max_catch_up,
                    packets: counters.packets,
                    frames: counters.packets.saturating_mul(u64::from(samples)),
                    due_slots: metrics.due_slots,
                    caught_up_slots: metrics.caught_up_slots,
                    dropped_slots: metrics.dropped_slots,
                    max_wake_late_us: metrics.max_wake_late_us,
                    p99_wake_late_us: latency.p99_us,
                    ring_dropped: counters.dropped,
                    send_errors: metrics.send_errors,
                    silent_packets: counters.silent,
                    ring_frames: lock(&run.audio).ring.frames(),
                    consumed_frames: pcm.consumed_frames,
                    nonzero_frames: pcm.nonzero_frames,
                    peak_abs: pcm.peak_abs,
                    nonzero_frames_total: pcm.nonzero_frames_total,
                    pacing: run.config.pacing.label(),
                    clock_ppm: stream.servo.ppm(),
                    clock_mean_frames: stream.servo.mean_frames(),
                    clock_windows: stream.servo.windows(),
                    wake_p50_us: latency.p50_us,
                    wake_p90_us: latency.p90_us,
                    wake_p95_us: latency.p95_us,
                    wake_p99_us: latency.p99_us,
                    wake_real_max_us: latency.real_max_us,
                    wake_samples: latency.samples,
                    ptp_mode: status.mode.as_str(),
                    role: status.role.as_str(),
                    source: status.source.as_str(),
                    gm: status.gm,
                    domain: status.domain,
                    time_traceable: status.time_traceable,
                    ptp_timescale: status.ptp_timescale,
                    reason: status.reason,
                    timestamping,
                    offset_ns: counters.offset_ns,
                    rate_ppm: counters.rate_ppm,
                    fit_rms_ns: counters.fit_rms_ns,
                    rms_limit_ns: fit_rms_limit_ns(timestamping),
                    holdover_ms,
                    sap_interval_ms: run.config.sap_interval.as_millis(),
                    transitions: status.transitions,
                    follower: FollowerDump::of(self.ptp.follower_diagnostics()),
                });
                next_log = now + 1_000 * NS_PER_MS;
            }
            if let Some(fit) = pacing_fit {
                // Sample again after PTP processing and diagnostics. Deadline checks
                // before blocking work would undercount lateness and add idle time.
                // The lead is added here, not to the grid: the grid keeps the
                // exact rational slots and the timestamps they produce, only the
                // instant a slot is sent moves earlier.
                let ptp_ns = fit.ptp_ns(self.ptp.now_ns()) + lead;
                if let Some(batch) = stream.grid.due(ptp_ns, max_catch_up) {
                    stream.pacing.batch(&batch, lead);
                    self.drop_backlog(run, &stream, batch.dropped);
                    for slot in batch.slot_range() {
                        if let Err(failure) = self.send_interval(
                            run,
                            &mut stream,
                            stream_timestamp(run, slot),
                            diagnostic,
                        ) {
                            break 'sender Err(failure);
                        }
                    }
                }
                let deadline = stream.grid.next_ns() - lead;
                let remaining = deadline - fit.ptp_ns(self.ptp.now_ns());
                if !full_spin && remaining > spin_ns {
                    pacer.wait(Duration::from_nanos(
                        (remaining - spin_ns).min(NS_PER_MS) as u64
                    ));
                }
                // In case a new fit has moved the next grid slot noticeably,
                // return to PTP polling instead of spinning for the entire gap.
                while {
                    let remaining = deadline - fit.ptp_ns(self.ptp.now_ns());
                    (1..=spin_ns).contains(&remaining)
                } {
                    std::hint::spin_loop();
                }
            } else {
                // No media clock yet: wait for a master until the lock deadline.
                if Instant::now() >= deadline {
                    break Err(Failure::new(LOCK_TIMEOUT));
                }
                pacer.wait(Duration::from_micros(100));
            }
        };
        self.deactivate(run, &mut stream, false);
        outcome
    }

    fn activate(
        &mut self,
        run: &Run,
        stream: &mut Stream,
        media: MediaSource,
        reference: Reference,
        now: i128,
        preserve_grid: bool,
    ) {
        stream.source = Some(media);
        stream.reference = Some(reference);
        if !preserve_grid {
            stream.grid = Grid::new(run.config.timing);
        }
        stream.next_sap = now;
        let build = |version: u64| -> Vec<Description> {
            self.outputs
                .iter()
                .enumerate()
                .map(|(i, output)| {
                    let sdp = sdp::describe(
                        &run.config.name,
                        output,
                        i,
                        &run.config.labels,
                        Some(reference),
                        self.id.wrapping_add(i as u64),
                        version,
                        run.config.timing,
                    );
                    Description {
                        hash: sdp::crc16(sdp.as_bytes()),
                        sdp,
                    }
                })
                .collect()
        };
        // The o= version is a pure function of the rendered SDP: two identical
        // configurations produce the same version, and any content change
        // (labels, group, port, ptime, clock reference) produces a new one.
        let probe: Vec<String> = build(0).into_iter().map(|item| item.sdp).collect();
        stream.version = content_version(&probe);
        let descriptions = build(stream.version);
        // RFC 2974 section 3.2: a changed SDP changes the session id hash and a
        // receiver keeps the old hash until the implicit timeout
        // (max(10 x announcement period, 1 h)). Withdraw the previous session
        // once when the hash set changes; re-announcing an unchanged document
        // stays a plain refresh without a delete/re-add flap.
        if descriptions_changed(&stream.descriptions, &descriptions)
            && !stream.descriptions.is_empty()
        {
            self.announce(run, &stream.descriptions, true);
        }
        stream.descriptions = descriptions;
        *lock(&run.descriptions) = stream.descriptions.clone();
        lock(&run.audio).discard = false;
        stream.prebuffered = false;
    }

    fn deactivate(&self, run: &Run, stream: &mut Stream, rediscover: bool) {
        {
            let mut audio = lock(&run.audio);
            let discarded = audio.ring.frames() as u64;
            audio.ring.clear();
            audio.accept = rediscover;
            audio.discard = rediscover;
            let mut counters = lock(&run.counters);
            counters.locked = 0;
            counters.dropped += discarded;
        }
        if !stream.descriptions.is_empty() {
            self.announce(run, &stream.descriptions, true);
        }
        stream.descriptions.clear();
        lock(&run.descriptions).clear();
        stream.source = None;
        stream.reference = None;
        stream.holdover_until = None;
        stream.last_fit = None;
        stream.prebuffered = false;
        stream.consume_delay = 0;
        // A new stream starts clean: no inherited correction, no partial
        // measurement window, no carried phase.
        stream.servo.reset();
    }

    fn update_clock(&self, run: &Run, now: i128, fit: ClockFit, media: MediaSource) {
        let mut counters = lock(&run.counters);
        // Counters.locked keeps its pre-existing meaning: the media clock is
        // the PTP epoch (slave lock, passive winner, or our own GM clock). In
        // local mode RTP flows but locked stays 0, so the host never reports a
        // PTP lock for a local reference.
        counters.locked = u32::from(matches!(media, MediaSource::Ptp(_)));
        counters.offset_ns = fit.offset_ns(now) as f64;
        counters.rate_ppm = fit.rate_ppm;
        counters.fit_rms_ns = fit.rms_ns;
    }

    fn announce(&self, run: &Run, descriptions: &[Description], delete: bool) {
        let repeats = if delete { SAP_DELETE_REPEATS } else { 1 };
        let mut failures = 0;
        for _ in 0..repeats {
            for (sap, description) in self.sap.iter().zip(descriptions) {
                if sap
                    .publish(description.hash, &description.sdp, delete)
                    .is_err()
                {
                    failures += 1;
                }
            }
        }
        if failures != 0 {
            lock(&run.counters).errors += failures as u64;
        }
    }

    fn drop_backlog(&mut self, run: &Run, stream: &Stream, dropped: u64) {
        if dropped == 0 {
            return;
        }
        let frames = dropped.saturating_mul(u64::from(run.config.timing.samples_per_packet()));
        let discarded = if stream.prebuffered {
            lock(&run.audio).ring.skip(frames)
        } else {
            0
        };
        let mut c = lock(&run.counters);
        c.late = c.late.saturating_add(frames);
        c.dropped = c.dropped.saturating_add(discarded);
        for output in self.outputs.iter_mut() {
            output.drop_slots(dropped);
        }
    }

    fn send_interval(
        &mut self,
        run: &Run,
        stream: &mut Stream,
        stamp: u32,
        diagnostic: bool,
    ) -> Result<(), Failure> {
        let samples = run.config.timing.samples_per_packet() as usize;
        let len = samples * run.config.channels;
        let silent = {
            let mut audio = lock(&run.audio);
            // Open the gate on a full host block, then hold consumption for
            // CONSUME_DELAY_SLOTS more slots. The producer delivers 480-frame
            // (10 ms) blocks and consumption drains one packet per slot, so
            // starting 4 ms after the block arrives leaves 192 frames (4 ms)
            // in the ring at every block boundary: the level then runs 192-672
            // frames instead of 0-480, i.e. the send path carries a deliberate
            // 4 ms of cushion that jitter cannot eat and a clock servo can
            // regulate against.
            if !stream.prebuffered && audio.ring.frames() >= run.config.prebuffer {
                stream.prebuffered = true;
                stream.consume_delay = CONSUME_DELAY_SLOTS;
            }
            if stream.prebuffered && stream.consume_delay > 0 {
                stream.consume_delay -= 1;
                stream.samples[..len].fill(0.0);
                true
            } else if stream.prebuffered {
                // The clock servo samples the level once per consumed slot,
                // before draining it, and then drains a packet at its rate: the
                // long-term consumption follows the host sample clock instead
                // of the (drifting) PTP grid. It only ever runs inside the
                // gate, and its output is bit-identical to a plain consume
                // while the correction is zero.
                let level = audio.ring.frames();
                stream.servo.tick(level);
                stream
                    .servo
                    .consume(&mut audio.ring, &mut stream.samples[..len])
            } else {
                stream.samples[..len].fill(0.0);
                true
            }
        };
        if diagnostic {
            stream
                .pcm
                .account(&stream.samples[..len], run.config.channels);
        }
        let mut packets = 0;
        let mut bytes = 0;
        let mut errors = 0;
        let mut fatal = None;
        for (channel, output) in self.outputs.iter_mut().enumerate()
        {
            match output.send(stamp, &stream.samples[..len], run.config.channels) {
                Ok(size) => {
                    packets += 1;
                    bytes += size as u64;
                    stream.io_streak[channel] = 0;
                }
                Err(err) => {
                    errors += 1;
                    if err.kind() != io::ErrorKind::WouldBlock {
                        stream.io_streak[channel] += 1;
                        if stream.io_streak[channel] >= 32 {
                            fatal = Some(Failure::from(err));
                        }
                    }
                }
            }
        }
        let mut c = lock(&run.counters);
        c.packets += packets;
        c.bytes += bytes;
        c.errors += errors;
        stream.pacing.send_errors += errors;
        if silent {
            c.silent += packets;
        }
        fatal.map_or(Ok(()), Err)
    }
}


/// FNV-1a over the rendered descriptions. The SDP o= version changes when the
/// advertised content changes and stays stable when it does not, so a restart
/// does not look like a new session.
fn content_version(descriptions: &[String]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for text in descriptions {
        for byte in text.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x1000_0000_01b3);
        }
    }
    if hash == 0 { 1 } else { hash }
}

/// Stable per-configuration session id for the SDP origin line. Hashing the
/// transport configuration keeps o= stable while the stream shape is
/// unchanged (audit 2026-11-23, item 2).
fn stable_session_id(config: &Config) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
        }
    };
    feed(config.name.as_bytes());
    feed(&(config.channels as u32).to_be_bytes());
    feed(&config.timing.sample_rate().to_be_bytes());
    feed(&config.timing.packet_time_us().to_be_bytes());
    feed(&config.encoding.abi().to_be_bytes());
    for flow in &config.flows {
        feed(&flow.destination.ip().octets());
        feed(&flow.destination.port().to_be_bytes());
        feed(&(flow.channels as u32).to_be_bytes());
        feed(&(flow.offset as u32).to_be_bytes());
        feed(&flow.payload_type.to_be_bytes());
    }
    if hash == 0 { 1 } else { hash }
}

/// RFC 2974 clause 3.1 offset: rand(interval*2/3) - interval/3, keeping the
/// average announcement interval while avoiding lockstep with other senders.
fn rfc2974_offset(interval: Duration, seed: u64) -> i128 {
    let interval_ns = duration_ns(interval);
    if interval_ns <= 0 {
        return 0;
    }
    let random = ((seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407))
        >> 33) as i128;
    random % interval_ns - interval_ns / 3
}

fn duration_ns(duration: Duration) -> i128 {
    duration.as_nanos() as i128
}

fn stream_timestamp(run: &Run, slot: i128) -> u32 {
    run.config.timing.timestamp(slot)
}
/// Slots consumption is held back after the gate opens: 4 ms at 1 ms ptime.
/// With 480-frame (10 ms) host blocks this leaves one 4 ms packet worth of
/// audio in the ring at every block boundary (192 frames), so the working
/// level is 192-672 frames and the send path carries a deliberate 4 ms.
pub(crate) const CONSUME_DELAY_SLOTS: u32 = 4;

const WAKE_BUCKET_US: u64 = 10;
const WAKE_BUCKETS: usize = 1201; // 0-12 ms, with the last bucket including larger delays.

struct PacingMetrics {
    due_slots: u64,
    caught_up_slots: u64,
    dropped_slots: u64,
    send_errors: u64,
    max_wake_late_us: u64,
    /// Exact number of wake samples. The histogram sums to this and it is the
    /// denominator of every percentile; kept exact so the line can say how much
    /// the percentiles are worth.
    samples: u64,
    /// Exact signed maximum of the real RTP lateness (`wake_late_ns - lead`).
    /// Negative while the packet leaves before its own deadline, which is the
    /// normal case now that the grid is probed one lead early.
    max_real_late_ns: i128,
    histogram: [u64; WAKE_BUCKETS],
}

/// One diagnostics-line snapshot of the wake-latency distribution. Built only
/// when the line is printed: the percentiles walk the histogram there, once a
/// second, and never on the per-slot path.
struct WakeLatency {
    p50_us: u64,
    p90_us: u64,
    p95_us: u64,
    p99_us: u64,
    /// Exact maximum real lateness in µs, signed (see `max_real_late_ns`).
    real_max_us: i64,
    samples: u64,
}

impl PacingMetrics {
    fn new() -> Self {
        Self {
            due_slots: 0,
            caught_up_slots: 0,
            dropped_slots: 0,
            send_errors: 0,
            max_wake_late_us: 0,
            samples: 0,
            max_real_late_ns: i128::MIN,
            histogram: [0; WAKE_BUCKETS],
        }
    }

    /// Record one wake-up. `lead` is how far ahead of its own grid instant the
    /// slot is sent (see `lead_ns`): the grid is probed at `ptp_ns + lead`, so
    /// the reported wake lateness is measured against that earlier target and
    /// the real lateness against the RTP deadline is it minus `lead`.
    fn batch(&mut self, batch: &rtp::Batch, lead: i128) {
        self.due_slots += u64::from(batch.slots) + batch.dropped;
        self.caught_up_slots += u64::from(batch.slots - 1);
        self.dropped_slots += batch.dropped;
        // Integer casts truncate, so the old `wake_late_ns as u64` turned a
        // negative value into about 1.8e19 and poisoned the maximum and the
        // tail bucket. The grid only reports a slot that is already due, so
        // today the value is non-negative; saturate at 0 anyway so a future
        // early-wake path cannot corrupt the metric silently.
        let late_us = batch
            .wake_late_ns
            .div_euclid(1000)
            .clamp(0, i128::from(u64::MAX)) as u64;
        self.max_wake_late_us = self.max_wake_late_us.max(late_us);
        let bin = late_us
            .div_ceil(WAKE_BUCKET_US)
            .min((WAKE_BUCKETS - 1) as u64) as usize;
        self.histogram[bin] += 1;
        self.samples += 1;
        let real_late_ns = batch.wake_late_ns - lead;
        self.max_real_late_ns = self.max_real_late_ns.max(real_late_ns);
    }

    fn wake_latency(&self) -> WakeLatency {
        WakeLatency {
            p50_us: self.percentile_wake_late_us(50),
            p90_us: self.percentile_wake_late_us(90),
            p95_us: self.percentile_wake_late_us(95),
            p99_us: self.percentile_wake_late_us(99),
            real_max_us: self.real_max_wake_late_us(),
            samples: self.samples,
        }
    }

    /// Nearest-rank percentile of the wake lateness, as an upper bound.
    ///
    /// The histogram keeps counts per 10 µs bucket and no samples, so the best
    /// a bucket can say is its upper edge: bucket `i` holds
    /// `((i-1)*10, i*10] µs` and reports `i * WAKE_BUCKET_US`, at or above every
    /// sample in it. The last bucket catches everything past 12 ms and has no
    /// usable edge, so it reports the exact (truncated) maximum instead.
    fn percentile_wake_late_us(&self, percent: u64) -> u64 {
        if self.samples == 0 {
            return 0;
        }
        let rank = (u128::from(self.samples) * u128::from(percent)).div_ceil(100);
        let mut seen = 0u128;
        for (i, count) in self.histogram.iter().enumerate() {
            seen += u128::from(*count);
            if seen >= rank {
                return if i == WAKE_BUCKETS - 1 {
                    self.max_wake_late_us
                } else {
                    (i as u64 * WAKE_BUCKET_US).min(self.max_wake_late_us)
                };
            }
        }
        unreachable!("histogram count tracks the number of samples");
    }

    /// Truncation toward zero on an early packet keeps every reported wake
    /// number an upper bound of how late the sender effectively was.
    fn real_max_wake_late_us(&self) -> i64 {
        if self.samples == 0 {
            return 0;
        }
        (self.max_real_late_ns / 1000).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }
}

/// Diagnostics-only view of the interleaved PCM the pacing loop consumes.
/// One packet block is accounted per send interval, and only while
/// NSP_AES67_PTP_DIAGNOSTICS is enabled, so the audio path stays unchanged.
#[derive(Default)]
struct PcmConsumption {
    consumed_frames: u64,
    nonzero_frames: u64,
    peak_abs: f32,
    nonzero_frames_total: u64,
}

struct PcmWindow {
    consumed_frames: u64,
    nonzero_frames: u64,
    peak_abs: f32,
    nonzero_frames_total: u64,
}

impl PcmConsumption {
    /// A frame counts as nonzero when any of its channel samples is nonzero.
    fn account(&mut self, samples: &[f32], channels: usize) {
        if channels == 0 {
            return;
        }
        self.consumed_frames += (samples.len() / channels) as u64;
        for frame in samples.chunks_exact(channels) {
            let peak = frame
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            if peak > 0.0 {
                self.nonzero_frames += 1;
                self.nonzero_frames_total += 1;
            }
            self.peak_abs = self.peak_abs.max(peak);
        }
    }

    /// Snapshot the window since the previous diagnostics line and restart it.
    fn take(&mut self) -> PcmWindow {
        let window = PcmWindow {
            consumed_frames: self.consumed_frames,
            nonzero_frames: self.nonzero_frames,
            peak_abs: self.peak_abs,
            nonzero_frames_total: self.nonzero_frames_total,
        };
        self.consumed_frames = 0;
        self.nonzero_frames = 0;
        self.peak_abs = 0.0;
        window
    }
}

struct Stream {
    pacing: PacingMetrics,
    pcm: PcmConsumption,
    /// Media clock currently in use: the PTP epoch of a GM or the local
    /// reference epoch. None before the first media clock / after a pause.
    source: Option<MediaSource>,
    /// SDP clock reference currently announced (Ptp or Local).
    reference: Option<Reference>,
    holdover_until: Option<i128>,
    last_fit: Option<ClockFit>,
    grid: Grid,
    prebuffered: bool,
    /// Slots still to skip before consumption starts: the 4 ms that turns a
    /// gate into a working level (see CONSUME_DELAY_SLOTS).
    consume_delay: u32,
    /// Media-clock lock: trims the frames drained per slot so the ring level
    /// follows the host sample clock instead of drifting away from it.
    servo: clock_servo::ClockServo,
    samples: Vec<f32>,
    descriptions: Vec<Description>,
    version: u64,
    next_sap: i128,
    io_streak: Vec<u32>,
}
impl Stream {
    fn new(channels: usize, flows: usize, timing: PacketTiming) -> Self {
        Self {
            source: None,
            pacing: PacingMetrics::new(),
            pcm: PcmConsumption::default(),
            reference: None,
            holdover_until: None,
            last_fit: None,
            grid: Grid::new(timing),
            prebuffered: false,
            consume_delay: 0,
            servo: clock_servo::ClockServo::new(
                timing.samples_per_packet() as usize,
                channels,
                timing.sample_rate(),
            ),
            samples: vec![0.0; channels * timing.samples_per_packet() as usize],
            descriptions: Vec::new(),
            version: 0,
            next_sap: 0,
            io_streak: vec![0; flows],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn test_config() -> Config {
        Config {
            channels: 1,
            inputs: 1,
            map: vec![0],
            labels: vec!["CH1".into()],
            name: "test".into(),
            capacity: 48,
            prebuffer: 48,
            mode: TimestampMode::Auto,
            ptp: ptp::Config {
                domain: 0,
                pinned_gm: None,
                interface: Ipv4Addr::LOCALHOST,
                multicast: Ipv4Addr::new(224, 0, 1, 129),
                unicast_master: Some(Ipv4Addr::LOCALHOST),
                event_port: 319,
                general_port: 320,
                local_event_port: 0,
                local_general_port: 0,
                ..ptp::Config::default()
            },
            lock_timeout: Duration::from_secs(1),
            flows: vec![],
            sap: false,
            sap_interval: Duration::from_secs(30),
            sap_destination: std::net::Ipv4Addr::new(224, 2, 127, 254),
            timing: PacketTiming::new(48_000, 1_000).unwrap(),
            encoding: Encoding::L24,
            pacing: Pacing::LowLatency,
        }
    }

    fn description(hash: u16) -> Description {
        Description {
            hash,
            sdp: String::new(),
        }
    }

    fn wake_batch(wake_late_ns: i128) -> rtp::Batch {
        rtp::Batch {
            first_slot: 0,
            slots: 1,
            dropped: 0,
            wake_late_ns,
        }
    }


    #[test]
    fn sdp_version_is_a_pure_function_of_the_rendered_content() {
        assert_eq!(content_version(&["x".to_owned()]), content_version(&["x".to_owned()]));
        assert_ne!(content_version(&["x".to_owned()]), content_version(&["y".to_owned()]));
        assert_ne!(content_version(&[]), 0, "an empty set still yields a usable version");
    }

    #[test]
    fn only_a_changed_sdp_hash_set_requests_a_sap_delete() {
        let old = [description(0x1111), description(0x2222)];
        assert!(!descriptions_changed(&old, &old));
        assert!(descriptions_changed(&old, &[description(0x1111), description(0x3333)]));
        assert!(descriptions_changed(&old, &[description(0x1111)]));
        assert!(descriptions_changed(&[], &[description(0x1111)]));
    }



    #[test]
    fn the_gate_plus_the_four_slot_delay_holds_192_to_672_frames() {
        // Mirrors send_interval's gate: open on a full 480-frame block, hold
        // consumption for CONSUME_DELAY_SLOTS slots, then drain one packet per
        // slot. The steady-state level must sit between 192 and 672 frames.
        use crate::rtp::ring::Ring;
        let samples = 48usize;
        let block = 480usize;
        let mut ring = Ring::new(1440, 1);
        let mut prebuffered = false;
        let mut delay = 0u32;
        let feed = vec![0.25f32; block];
        let mut out = vec![0.0f32; samples];
        let mut first = 0u64;
        let mut low = usize::MAX;
        let mut high = 0usize;
        for slot in 0..400usize {
            if slot % 10 == 0 {
                assert!(ring.copy(first, &feed, 1, &[0]).is_some());
                first += block as u64;
                if slot >= 100 {
                    // Peak is the level just after a block lands, before that
                    // slot's packet is taken.
                    high = high.max(ring.frames());
                }
            }
            if !prebuffered && ring.frames() >= block {
                prebuffered = true;
                delay = CONSUME_DELAY_SLOTS;
            }
            if prebuffered && delay > 0 {
                delay -= 1;
            } else if prebuffered {
                assert!(!ring.consume(&mut out), "the ring starved");
            }
            if slot >= 100 {
                low = low.min(ring.frames());
            }
        }
        assert_eq!(low, 192, "the 4 ms cushion is not held: {low}");
        assert_eq!(high, 672, "the working level is wrong: {high}");
    }

    #[test]
    fn a_packet_goes_out_at_most_two_ms_before_its_slot() {
        // 1 ms ptime: the slot itself is the bound, so a lead never reaches into
        // the next slot and packets still leave in order.
        assert_eq!(lead_ns(1_000_000), 1_000_000);
        // 4 ms ptime: the 2 ms cap covers the ~1.2 ms p99 wake tail without
        // moving audio a whole slot early for no gain.
        assert_eq!(lead_ns(4_000_000), 2_000_000);
        // Hostile or degenerate periods stay inside the cap and stay positive.
        assert_eq!(lead_ns(10_000_000), 2_000_000);
        assert_eq!(lead_ns(1), 1);
    }

    #[test]
    fn catch_up_budget_bounds_the_burst_in_time_not_slots() {
        // 2 ms budget is two 1 ms slots.
        assert_eq!(catch_up_slots(1_000_000, 2_000_000), 2);
        // At 4 ms ptime the same budget is a single slot, not a 32 ms burst.
        assert_eq!(catch_up_slots(4_000_000, 2_000_000), 1);
        // Shorter slots are capped by the 4 ms catch-up window, not by the budget.
        assert_eq!(catch_up_slots(125_000, 2_000_000), 4);
        // Hostile or degenerate periods stay bounded.
        assert_eq!(catch_up_slots(1, 20_000_000), 4);
        assert_eq!(catch_up_slots(0, 2_000_000), 4);
        assert_eq!(catch_up_slots(1_000_000, 1), 1);
    }

    /// The latency target is 15 ms mouth-to-wire, composed of the host's 480-frame
    /// capture block (10 ms), the consume cushion (CONSUME_DELAY_SLOTS slots) and
    /// the send lead. Changing any of the three moves the budget, so this test
    /// fails instead of letting the sum drift silently.
    #[test]
    fn the_latency_budget_adds_up_to_fifteen_ms() {
        const CAPTURE_BLOCK_MS: i128 = 10; // host raw tap, 480 frames at 48 kHz
        let cushion_ms = i128::from(CONSUME_DELAY_SLOTS);
        let lead_ms = lead_ns(NS_PER_MS) / NS_PER_MS;
        assert_eq!(CAPTURE_BLOCK_MS + cushion_ms + lead_ms, 15);
        assert_eq!(cushion_ms, i128::from(CATCH_UP_SLOTS_MAX));
    }

    #[test]
    fn pacing_profile_maps_from_the_abi_reserved_byte_only() {
        assert_eq!(Pacing::from_abi(0), Some(Pacing::LowLatency));
        assert_eq!(Pacing::from_abi(1), Some(Pacing::Standard));
        assert_eq!(Pacing::from_abi(2), None);
        assert_eq!(Pacing::default(), Pacing::LowLatency);
        assert_eq!(Pacing::LowLatency.label(), "low_latency");
        assert_eq!(Pacing::Standard.label(), "standard");
    }

    #[test]
    fn standard_pacing_spins_nothing_while_the_timer_is_available() {
        // 1 ms: the low-latency profile spins the whole slot, standard none.
        assert_eq!(spin_budget(Pacing::LowLatency, true, 1_000, 1_000_000), 1_000_000);
        assert_eq!(spin_budget(Pacing::Standard, true, 1_000, 1_000_000), 0);
        // 4 ms keeps the eighth-slot spin for low latency, none for standard.
        assert_eq!(spin_budget(Pacing::LowLatency, true, 4_000, 4_000_000), 500_000);
        assert_eq!(spin_budget(Pacing::Standard, true, 4_000, 4_000_000), 0);
        // No high-resolution timer: wait() is a no-op, so standard must spin.
        assert_eq!(spin_budget(Pacing::Standard, false, 1_000, 1_000_000), 1_000_000);
        assert_eq!(spin_budget(Pacing::Standard, false, 4_000, 4_000_000), 500_000);
    }

    #[test]
    fn one_and_four_ms_packet_times_spin_the_whole_slot() {
        // The relative waitable timer wakes ~0.5 ms late on Windows, so 1 ms
        // spins the whole slot instead of arming it.
        assert_eq!(spin_budget_ns(1_000, 1_000_000), 1_000_000);
        // Longer packet times keep the timer wait and the short spin.
        assert_eq!(spin_budget_ns(4_000, 4_000_000), 500_000);
        assert_eq!(spin_budget_ns(4_000, 8_000_000), 500_000);
    }

    #[test]
    fn pcm_consumption_reports_nonzero_frames_and_peak() {
        let mut pcm = PcmConsumption::default();
        pcm.account(&[0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, -0.25], 2);
        let window = pcm.take();
        assert_eq!(window.consumed_frames, 4);
        assert_eq!(window.nonzero_frames, 2);
        assert_eq!(window.peak_abs, 0.5);
        assert_eq!(window.nonzero_frames_total, 2);
        pcm.account(&[0.0; 8], 2);
        let window = pcm.take();
        assert_eq!(window.consumed_frames, 4);
        assert_eq!(window.nonzero_frames, 0);
        assert_eq!(window.peak_abs, 0.0);
        assert_eq!(window.nonzero_frames_total, 2);
    }

    #[test]
    fn percentiles_from_a_synthetic_histogram_are_bucket_upper_bounds() {
        // 90 wakes at 105 µs land in bucket 11 (edge 110 µs) and 10 at 995 µs in
        // bucket 100 (edge 1000 µs). A bucket edge is the tightest bound the
        // histogram can give, so p50/p90 report 110 µs for samples that were
        // 105 µs late, and p95/p99 are clamped to the exact maximum.
        let mut metrics = PacingMetrics::new();
        for _ in 0..90 {
            metrics.batch(&wake_batch(105_000), 0);
        }
        for _ in 0..10 {
            metrics.batch(&wake_batch(995_000), 0);
        }
        let latency = metrics.wake_latency();
        assert_eq!(latency.samples, 100, "the sample count is exact");
        assert_eq!(latency.p50_us, 110);
        assert_eq!(latency.p90_us, 110);
        assert_eq!(latency.p95_us, 995);
        assert_eq!(latency.p99_us, 995);
        assert_eq!(metrics.percentile_wake_late_us(50), 110);
        assert!(latency.p50_us >= 105, "a bucket edge is an upper bound");
        assert_eq!(latency.real_max_us, 995, "a zero lead keeps the wake lateness");
    }

    #[test]
    fn an_empty_histogram_reports_zero_samples_and_zero_percentiles() {
        let metrics = PacingMetrics::new();
        let latency = metrics.wake_latency();
        assert_eq!(latency.samples, 0);
        assert_eq!(
            (latency.p50_us, latency.p90_us, latency.p95_us, latency.p99_us),
            (0, 0, 0, 0)
        );
        assert_eq!(latency.real_max_us, 0, "no sample means no maximum");
        assert_eq!(metrics.max_wake_late_us, 0);
    }

    #[test]
    fn a_negative_wake_late_ns_does_not_wrap_max_wake_late_us() {
        // The grid only reports a slot that is already due, so a negative wake
        // lateness cannot happen today. An int-to-int cast would still truncate it
        // to about 1.8e19 and poison the maximum and the tail bucket.
        let mut metrics = PacingMetrics::new();
        metrics.batch(&wake_batch(-1_499), 0);
        assert_eq!(metrics.max_wake_late_us, 0, "a negative value saturates at 0");
        assert_eq!(metrics.histogram[0], 1, "it still counts as a sample");
        assert_eq!(metrics.wake_latency().samples, 1);
        assert_eq!(
            metrics.real_max_wake_late_us(),
            -1,
            "the exact signed maximum survives"
        );
    }

    #[test]
    fn real_lateness_is_the_wake_lateness_minus_the_lead() {
        // The pacer probes the grid at ptp_ns + lead, so a wake that lands on the
        // shifted deadline reports zero lateness while the packet actually left a
        // whole lead early.
        let lead = 2_000_000;
        let mut on_time = PacingMetrics::new();
        on_time.batch(&wake_batch(0), lead);
        assert_eq!(on_time.real_max_wake_late_us(), -2_000);
        // 500 µs before the real deadline is still early, hence negative.
        let mut early = PacingMetrics::new();
        early.batch(&wake_batch(1_500_000), lead);
        assert_eq!(early.real_max_wake_late_us(), -500);
        // The maximum is signed and exact, not the last sample taken.
        let mut mixed = PacingMetrics::new();
        mixed.batch(&wake_batch(1_500_000), lead);
        mixed.batch(&wake_batch(2_500_000), lead);
        mixed.batch(&wake_batch(2_400_000), lead);
        assert_eq!(mixed.real_max_wake_late_us(), 500);
        assert_eq!(mixed.wake_latency().real_max_us, 500);
        // The old non-negative fields keep their old, lead-shifted meaning.
        assert_eq!(mixed.max_wake_late_us, 2_500);
    }

    fn test_run() -> Arc<Run> {
        Arc::new(Run {
            config: Arc::new(test_config()),
            audio: Mutex::new(Audio {
                ring: Ring::new(48, 1),
                accept: true,
                discard: false,
            }),
            cancel: AtomicBool::new(false),
            counters: Mutex::new(Counters::default()),
            ptp_status: Mutex::new(None),
            descriptions: Mutex::new(Vec::new()),
        })
    }

    #[test]
    fn startup_cancel_interrupts_wait_and_wins_over_late_lock() {
        for locked in [false, true] {
            let session = Session::default();
            let run = test_run();
            let observed = Arc::clone(&run);
            let join = thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(2);
                while !observed.cancel.load(Ordering::Acquire) {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
            });
            let (tx, rx) = mpsc::sync_channel(1);
            let (accept, permission) = mpsc::sync_channel(1);
            if locked {
                tx.send(Ok(accept)).unwrap();
            }
            let mut checks = 0;
            let status = session.await_start(&mut lock(&session.worker), Worker { join, run }, rx, || {
                checks += 1;
                checks == 2
            });
            assert_eq!(status, CANCELLED);
            if locked {
                assert_eq!(permission.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            }
            assert!(lock(&session.audio_handle).is_none());
            assert!(session.poll().is_none());
            assert!(lock(&session.worker).as_ref().unwrap().run.cancel.load(Ordering::Acquire));
            assert_eq!(session.stop(1000), 0);
            assert_eq!(session.poll().unwrap().kind, STOP_COMPLETE);
            assert!(lock(&session.worker).is_none());
        }
    }

    #[test]
    fn startup_worker_timeout_clears_the_pending_run_without_started() {
        let session = Session::default();
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Err(Failure::new(LOCK_TIMEOUT))).unwrap();
        let worker = Worker { join: thread::spawn(|| {}), run: test_run() };
        assert_eq!(session.await_start(&mut lock(&session.worker), worker, rx, || false), LOCK_TIMEOUT);
        assert!(session.poll().is_none());
        assert!(lock(&session.worker).is_none());
        assert!(lock(&session.audio_handle).is_none());
    }

    #[test]
    fn startup_success_publishes_started_and_retains_worker() {
        let session = Session::default();
        let (tx, rx) = mpsc::sync_channel(1);
        let (accept, permission) = mpsc::sync_channel(1);
        tx.send(Ok(accept)).unwrap();
        let worker = Worker { join: thread::spawn(|| {}), run: test_run() };
        assert_eq!(session.await_start(&mut lock(&session.worker), worker, rx, || false), 0);
        assert!(permission.try_recv().is_ok());
        assert_eq!(session.poll().unwrap().kind, STARTED);
        assert!(lock(&session.audio_handle).is_some());
        assert_eq!(session.stop(1000), 0);
        assert_eq!(session.poll().unwrap().kind, STOP_COMPLETE);
    }

    #[test]
    fn join_timeout_retains_handle_for_a_clean_retry() {
        let session = Session::default();
        let (finish, wait) = mpsc::channel::<()>();
        let join = thread::spawn(move || {
            wait.recv().unwrap();
        });
        let run = test_run();
        *lock(&session.worker) = Some(Worker { join, run });
        assert_eq!(session.stop(0), JOIN_TIMEOUT);
        assert!(session.poll().is_none());
        finish.send(()).unwrap();
        assert_eq!(session.stop(1000), 0);
        assert_eq!(session.poll().unwrap().kind, STOP_COMPLETE);
        assert!(lock(&session.worker).is_none());
    }

    #[test]
    fn a_diagnostics_snapshot_renders_the_two_legacy_lines() {
        let snapshot = DiagSnapshot {
            unix_ns: 17,
            state: "locked",
            timer: "high_resolution_waitable_timer",
            priority: "mmcss_pro_audio_high",
            rate: 48_000,
            ptime_us: 1_000,
            samples_per_packet: 48,
            max_catch_up: 2,
            packets: 3,
            frames: 144,
            due_slots: 4,
            caught_up_slots: 5,
            dropped_slots: 6,
            max_wake_late_us: 7,
            p99_wake_late_us: 8,
            ring_dropped: 9,
            send_errors: 10,
            silent_packets: 11,
            ring_frames: 12,
            consumed_frames: 13,
            nonzero_frames: 14,
            peak_abs: 0.5,
            nonzero_frames_total: 15,
            pacing: "low_latency",
            clock_ppm: 1.5,
            clock_mean_frames: 2.5,
            clock_windows: 16,
            wake_p50_us: 17,
            wake_p90_us: 18,
            wake_p95_us: 19,
            wake_p99_us: 20,
            wake_real_max_us: -21,
            wake_samples: 22,
            ptp_mode: "slave",
            role: "listening",
            source: "external-gm",
            gm: Some([0xAE, 0x6F, 0x0D, 0xFF, 0xFE, 0x8E, 0x86, 0xFC]),
            domain: 0,
            time_traceable: true,
            ptp_timescale: false,
            reason: "following_external_gm",
            timestamping: TimestampMode::Software,
            offset_ns: 1.25,
            rate_ppm: -2.5,
            fit_rms_ns: 3.75,
            rms_limit_ns: 2_000_000.0,
            holdover_ms: 0,
            sap_interval_ms: 30_000,
            transitions: 2,
            follower: FollowerDump::of(&ptp::Diagnostics::default()),
        };
        let text = snapshot.render();
        let mut lines = text.lines();
        assert_eq!(
            lines.next().unwrap(),
            "nsp_aes67 pacing unix_ns=17 state=locked timer=high_resolution_waitable_timer priority=mmcss_pro_audio_high rate=48000 ptime_us=1000 samples_per_packet=48 max_catch_up_slots=2 packetsSent=3 framesSent=144 due_slots=4 caught_up_slots=5 dropped_slots=6 max_wake_late_us=7 p99_wake_late_us=8 ring_dropped=9 send_errors=10 silent_packets=11 ring_frames=12 consumed_frames=13 nonzero_frames=14 peak_abs=0.500 nonzero_frames_total=15 pacing=low_latency clock_ppm=1.50 clock_mean_frames=2.5 clock_windows=16 wake_p50_us=17 wake_p90_us=18 wake_p95_us=19 wake_p99_us=20 wake_real_max_us=-21 wake_samples=22"
        );
        let ptp = lines.next().unwrap();
        assert!(lines.next().is_none(), "one snapshot is exactly two lines");
        assert!(ptp.starts_with(
            "nsp_aes67 ptp unix_ns=17 state=locked mode=slave role=listening source=external-gm gm=AE-6F-0D-FF-FE-8E-86-FC domain=0 time_traceable=true ptp_timescale=false reason=following_external_gm timestamping=Software offset_ns=1.25 rate_ppm=-2.5 fit_rms_ns=3.75 rms_limit_ns=2000000 rate_limit_ppm=500 holdover_ms=0 sap_interval_ms=30000 transitions=2 "
        ));
        // The follower counters keep the exact `Debug` text of the struct.
        assert!(ptp.ends_with(&format!("{:?}", ptp::Diagnostics::default())));
    }

    #[test]
    fn the_follower_diagnostics_dump_is_the_exact_debug_text() {
        let diagnostics = ptp::Diagnostics::default();
        let dump = FollowerDump::of(&diagnostics);
        assert_eq!(dump.text(), format!("{diagnostics:?}"));
        assert!(
            dump.text().len() < FOLLOWER_DUMP_CAP,
            "the dump fits the buffer"
        );
    }

    #[test]
    fn a_grandmaster_identity_stays_dash_separated_uppercase_octets() {
        assert_eq!(Gm(None).to_string(), "-");
        assert_eq!(
            Gm(Some([0xAE, 0x6F, 0x0D, 0xFF, 0xFE, 0x8E, 0x86, 0xFC])).to_string(),
            "AE-6F-0D-FF-FE-8E-86-FC"
        );
    }

    #[test]
    fn the_catch_up_budget_matches_the_cushion_window() {
        // 4 ms of budget is four 1 ms slots: exactly what the cushion can hold.
        assert_eq!(CATCH_UP_BUDGET_NS, 4 * NS_PER_MS);
        assert_eq!(catch_up_slots(1_000_000, CATCH_UP_BUDGET_NS), 4);
        assert_eq!(catch_up_slots(4_000_000, CATCH_UP_BUDGET_NS), 1);
    }
}
