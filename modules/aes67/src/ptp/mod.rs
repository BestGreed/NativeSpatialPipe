//! PTP follower for the sender. The sender is a slave only: it follows one
//! external grandmaster, never announces and never runs BMCA. AES67 allows
//! slave-only operation; ST 2110-30 conformance, which would require BMCA, is
//! not a goal of this sender.
//!
//! Spec citations: AES67-2023 Annex A Table A.1 (domain 0..127, logAnnounce 1,
//! logSync -3, logMinDelayReq 0, announceReceiptTimeout 3), A.2.3 (E2E delay
//! request-response), Annex B Table B.1 (224.0.1.129, UDP 319/320), section
//! 6.2 Table 1 (clock traffic DSCP EF 46). Message layouts and flag bits are
//! cross-checked against the local linuxptp mirror and live board captures.
pub mod codec;

use crate::{
    net::{TOS_EF, mark_dscp, multicast_interface},
    time::{ClockFit, FitResult, MediaClock, NS_PER_S, TimestampMode, TimestampSource},
};
use codec::{Body, ClockId, DecodeError, Message, PortId, UNICAST};
use std::{
    collections::VecDeque,
    hash::{BuildHasher, RandomState},
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    time::{SystemTime, UNIX_EPOCH},
};

const REQUEST_INTERVAL: i128 = 125_000_000;
const EXCHANGE_MAX_AGE: i128 = 2_000_000_000;
const MAX_ROUND_TRIP: i128 = 40_000_000;
const SYNC_HISTORY: usize = 16;
const ANNOUNCE_MISSES: i128 = 5;
/// AES67 Annex A fixes the announce interval at 2 s (logMessageInterval 1) and
/// IEEE 1588 deployments stay within -3..=3. A malformed log interval (up to
/// 2^20 s) must not stretch the foreign-master timeout into days, so the
/// accepted cadence is clamped instead of rejected: Sync/Follow_Up following
/// still works for an unusual but reachable master.
const MIN_ANNOUNCE_INTERVAL_NS: i128 = 125_000_000;
const MAX_ANNOUNCE_INTERVAL_NS: i128 = 8_000_000_000;
const DELAY_RESPONSE_TIMEOUT: i128 = 1_000_000_000;

/// PTP multicast TTL. TTL is an IEEE 1588-2008 Annex D/E profile choice and a
/// deployment decision, not an RFC rule: RFC 1112 sec 6.1 only says an
/// unspecified multicast TTL should default to 1, and RFC 5771 sec 5 places
/// 224.0.1.129 in the Internetwork Control Block (224.0.1.0/24), not the
/// Local Network Control Block. 16 matches the validated board GM profile
/// (tspi-ptp-rx rt-stack/ptp/etc/ptp4l-master-udp.conf.example udp_ttl 16;
/// 2026-11-22 capture DSCP46/TTL16), so a sender and that GM look identical
/// on the wire. EXTENSION / deployment choice.
pub const PTP_MULTICAST_TTL: u32 = 16;

fn announce_interval(log: i8) -> Option<i128> {
    // 0x7f denotes an unspecified interval, which cannot establish cadence.
    match log {
        -20..=-1 => Some(1_000_000_000 >> (-log as u32)),
        0..=20 => Some(1_000_000_000 << log as u32),
        _ => None,
    }
}

/// Traceable clock classes of IEEE 1588-2008 Table 5: primary-reference and
/// previously-synchronized classes. time_traceable is
/// the TIME_TRACEABLE flag (or a traceable clockClass), never ptpTimescale;
/// the board GM proves the two differ (ptpTimescale=1, timeTraceable=0).
fn time_traceable(message: &Message) -> bool {
    if message.flags & codec::TIME_TRACEABLE != 0 {
        return true;
    }
    match message.body {
        Body::Announce(announce) => matches!(announce.clock_class, 6 | 7 | 166 | 187),
        _ => false,
    }
}

#[allow(dead_code)]
fn unix_now_ns() -> i128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as i128
}


/// The sender never becomes a master, so the topology mode has one value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PtpMode {
    #[default]
    Slave,
}
impl PtpMode {
    pub fn as_abi(self) -> u32 { 0 }
    pub fn as_str(self) -> &'static str { "slave" }
}

/// Reported role: listening for a master, or following one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Init,
    Listening,
    Slave,
}
impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Init => "init",
            Self::Listening => "listening",
            Self::Slave => "slave",
        }
    }
    pub fn as_abi(self) -> u32 {
        match self {
            Self::Init => 0,
            Self::Listening => 1,
            Self::Slave => 2,
        }
    }
}

/// Reported clock source. The sender only ever follows an external GM.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    None,
    ExternalGm,
    Holdover,
}
impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ExternalGm => "external-gm",
            Self::Holdover => "holdover",
        }
    }
    pub fn as_abi(self) -> u32 {
        match self {
            Self::None => 0,
            Self::ExternalGm => 1,
            Self::Holdover => 4,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub domain: u8,
    /// Test seam: pins the follower to a fixed grandmaster. The ABI never sets
    /// this, so production always runs with `None`.
    pub pinned_gm: Option<ClockId>,
    pub interface: Ipv4Addr,
    pub multicast: Ipv4Addr,
    pub unicast_master: Option<Ipv4Addr>,
    pub event_port: u16,
    pub general_port: u16,
    pub local_event_port: u16,
    pub local_general_port: u16,
    /// Foreign-master timeout floor (AES67 Annex A announceReceiptTimeout
    /// default 3 x 2 s = 6 s). Not user-configurable.
    pub announce_timeout_ns: i128,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            domain: 0,
            pinned_gm: None,
            interface: Ipv4Addr::UNSPECIFIED,
            multicast: Ipv4Addr::new(224, 0, 1, 129),
            unicast_master: None,
            event_port: 319,
            general_port: 320,
            local_event_port: 0,
            local_general_port: 0,
            announce_timeout_ns: 6 * NS_PER_S,
        }
    }
}


#[derive(Debug, Default)]
struct PacketCounts {
    received: u64,
    matched: u64,
    rejected: u64,
}

#[derive(Debug, Default)]
pub struct Diagnostics {
    announce: PacketCounts,
    sync: PacketCounts,
    follow_up: PacketCounts,
    delay_req: PacketCounts,
    delay_resp: PacketCounts,
    delay_req_sent: u64,
    delay_req_icmp_unreachable: u64,
    delay_resp_timeout: u64,
    last_delay_reject: Option<&'static str>,
    last_fit_reject: Option<FitResult>,
    last_lost_reason: Option<&'static str>,
    announce_interval_ns: i128,
}


#[derive(Clone, Copy, PartialEq, Eq)]
struct Master {
    gm: ClockId,
    port: PortId,
    ip: Ipv4Addr,
    /// TIME_TRACEABLE flag / traceable clockClass of the accepted announce.
    time_traceable: bool,
    /// PTP_TIMESCALE flag of the accepted announce: PTP (TAI) timescale in use.
    ptp_timescale: bool,
}

struct SyncPair {
    local_ns: Option<i128>,
    remote_ns: Option<i128>,
    correction_scaled: i128,
    arrival: i128,
}
#[derive(Clone, Copy)]
struct SyncSample {
    local_ns: i128,
    remote_scaled_ns: i128,
}
struct Delay {
    seq: u16,
    issued_ns: i128,
    sent_ns: Option<i128>,
    received_scaled_ns: Option<i128>,
    sync: Option<SyncSample>,
}

/// The slave follower state machine. Socket I/O lives in [PtpRuntime], so the
/// follower can share one socket pair with the grandmaster engine.
pub(crate) struct FollowerState {
    domain: u8,
    pin: Option<ClockId>,
    mode: TimestampMode,
    diagnostics: Diagnostics,
    port: PortId,
    master: Option<Master>,
    /// Foreign-master timeout budget from the configured announce timeout;
    /// expire() takes max(this, 5 x clamped cadence).
    announce_timeout_ns: i128,
    announce_at: i128,
    last_good: Option<i128>,
    sync_pairs: VecDeque<(u16, SyncPair)>,
    latest_sync: Option<SyncSample>,
    pending: Option<Delay>,
    next_seq: u16,
    next_req: i128,
    clock: MediaClock,
}

impl FollowerState {
    fn new(config: &Config, port: PortId, mode: TimestampMode) -> Self {
        Self {
            domain: config.domain,
            pin: config.pinned_gm,
            mode,
            diagnostics: Diagnostics::default(),
            port,
            master: None,
            announce_timeout_ns: config.announce_timeout_ns,
            announce_at: 0,
            last_good: None,
            sync_pairs: VecDeque::with_capacity(SYNC_HISTORY),
            latest_sync: None,
            pending: None,
            next_seq: 0,
            next_req: 0,
            clock: MediaClock::default(),
        }
    }

    fn clear(&mut self) {
        self.master = None;
        self.last_good = None;
        self.sync_pairs.clear();
        self.latest_sync = None;
        self.pending = None;
        self.clock.clear();
        self.next_req = 0;
    }

    /// Pin the follower to one GM identity (None accepts any eligible source).
    /// Used when a sender in gm/passive mode follows the winning foreign GM.
    fn set_pin(&mut self, pin: Option<ClockId>) {
        if self.pin != pin {
            self.pin = pin;
            if self
                .master
                .is_some_and(|master| pin.is_some_and(|pin| pin != master.gm))
            {
                self.clear();
            }
        }
    }

    fn expire(&mut self, now: i128) {
        // The configured announce timeout is the floor: a sender advertising a
        // slow cadence may stretch it, but never to the days a hostile
        // logMessageInterval of 20 would imply (clamped at accept time).
        let budget = self
            .announce_timeout_ns
            .max(self.diagnostics.announce_interval_ns * ANNOUNCE_MISSES);
        if self.master.is_some() && now - self.announce_at >= budget {
            if self.clock.fit().is_some() {
                self.diagnostics.last_lost_reason = Some("announce_timeout");
            }
            self.clear();
        } else if self.last_good.is_some_and(|last| now - last >= budget) {
            self.diagnostics.last_lost_reason = Some("clock_fit_stale");
            self.last_good = None;
            self.clock.clear();
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|delay| now - delay.issued_ns >= DELAY_RESPONSE_TIMEOUT)
        {
            self.diagnostics.delay_resp_timeout += 1;
            self.diagnostics.last_delay_reject = Some("response_timeout");
            self.pending = None;
        }
    }

    fn master_identity(&self) -> Option<ClockId> {
        self.master.map(|master| master.gm)
    }

    /// Traceability comes from the accepted Announce, never from ptpTimescale.
    fn time_traceable(&self) -> bool {
        self.master.is_some_and(|master| master.time_traceable)
    }

    fn ptp_timescale(&self) -> bool {
        self.master.is_some_and(|master| master.ptp_timescale)
    }

    fn locked(&self) -> Option<(ClockId, ClockFit)> {
        Some((self.master?.gm, self.clock.fit()?))
    }

    fn receive(&mut self, msg: Message, ip: Ipv4Addr, now: i128, event: bool) {
        let result = self.accept(msg, ip, now, event);
        let counts = match msg.body {
            Body::Announce(_) => &mut self.diagnostics.announce,
            Body::Sync => &mut self.diagnostics.sync,
            Body::FollowUp(_) => &mut self.diagnostics.follow_up,
            Body::DelayReq(_) => &mut self.diagnostics.delay_req,
            Body::DelayResp { .. } => &mut self.diagnostics.delay_resp,
        };
        counts.received += 1;
        match result {
            Ok(()) => counts.matched += 1,
            Err(reason) => {
                counts.rejected += 1;
                if matches!(msg.body, Body::DelayResp { .. }) {
                    self.diagnostics.last_delay_reject = Some(reason);
                }
            }
        }
    }

    // A candidate must pass the same checks as an accepted Announce before
    // its votes can replace the active master. Check the GM pin separately.
    fn announce_cadence(&self, msg: &Message, event: bool) -> Result<i128, &'static str> {
        if msg.domain != self.domain || msg.source == self.port {
            return Err("wrong_domain_or_self");
        }
        let Body::Announce(announce) = msg.body else {
            return Err("invalid_announce");
        };
        if event || announce.validate().is_err() || announce.clock_class == 255 {
            return Err("invalid_announce");
        }
        if msg.flags & codec::PTP_TIMESCALE == 0 {
            // ptpTimescale=0 (ARB) anchors the media clock to an arbitrary
            // epoch. AES67 SDP cannot express that: ts-refclk plus
            // mediaclk:direct=0 assert the shared PTP/TAI epoch, so
            // accepting an ARB master would make the sender announce a
            // clock reference it does not have. Reject it instead.
            return Err("arb_timescale_unsupported");
        }
        announce_interval(msg.log_interval)
            .map(|ns| ns.clamp(MIN_ANNOUNCE_INTERVAL_NS, MAX_ANNOUNCE_INTERVAL_NS))
            .ok_or("invalid_announce_interval")
    }

    fn accept(
        &mut self,
        msg: Message,
        ip: Ipv4Addr,
        now: i128,
        event: bool,
    ) -> Result<(), &'static str> {
        if msg.domain != self.domain || msg.source == self.port {
            return Err("wrong_domain_or_self");
        }
        if let Body::Announce(announce) = msg.body {
            let cadence = self.announce_cadence(&msg, event)?;
            if self.pin.is_some_and(|pin| pin != announce.grandmaster) {
                return Err("wrong_grandmaster");
            }
            let master = Master {
                gm: announce.grandmaster,
                port: msg.source,
                ip,
                time_traceable: time_traceable(&msg),
                ptp_timescale: msg.flags & codec::PTP_TIMESCALE != 0,
            };
            if let Some(existing) = self.master {
                if existing.port != master.port || existing.ip != master.ip {
                    // The runtime decides which master to follow (three
                    // announces), so the follower never switches to a
                    // better-ranked foreigner on its own.
                    return Err("wrong_master");
                } else if existing.gm != master.gm {
                    if self.clock.fit().is_some() {
                        self.diagnostics.last_lost_reason = Some("grandmaster_changed");
                    }
                    self.clear();
                }
            }
            self.master = Some(master);
            self.announce_at = now;
            self.diagnostics.announce_interval_ns = cadence;
            return Ok(());
        }
        if !self
            .master
            .is_some_and(|master| master.port == msg.source && master.ip == ip)
        {
            return Err("wrong_master");
        }
        match msg.body {
            // AES67 media-clock recovery needs the two-step originTimestamp.
            // Keep this reason distinct from unrelated unsupported traffic.
            Body::Sync if event && msg.flags & codec::TWO_STEP == 0 => {
                Err("one_step_sync_unsupported")
            }
            Body::Sync if event => self.sync(msg, now, Some(now), None),
            Body::FollowUp(stamp) if !event => self.sync(msg, now, None, Some(stamp)),
            Body::DelayResp {
                received_ns,
                requester,
            } if !event => {
                if requester != self.port {
                    return Err("wrong_requesting_port_identity");
                }
                let delay = self.pending.as_mut().ok_or("no_pending_delay_req")?;
                if delay.seq != msg.seq {
                    return Err("wrong_sequence_id");
                }
                if now - delay.issued_ns >= DELAY_RESPONSE_TIMEOUT {
                    return Err("late_response");
                }
                if delay.received_scaled_ns.is_some() {
                    return Err("duplicate_response");
                }
                delay.received_scaled_ns =
                    Some((received_ns << 16) - i128::from(msg.correction_scaled_ns));
                Ok(())
            }
            _ => Err("unsupported_message_or_socket"),
        }
    }

    fn sync(
        &mut self,
        msg: Message,
        now: i128,
        local: Option<i128>,
        remote: Option<i128>,
    ) -> Result<(), &'static str> {
        self.sync_pairs
            .retain(|(_, pair)| now - pair.arrival <= EXCHANGE_MAX_AGE);
        let idx = match self.sync_pairs.iter().position(|(seq, _)| *seq == msg.seq) {
            Some(idx) => idx,
            None => {
                if self.sync_pairs.len() == SYNC_HISTORY {
                    self.sync_pairs.pop_front();
                }
                self.sync_pairs.push_back((
                    msg.seq,
                    SyncPair {
                        local_ns: None,
                        remote_ns: None,
                        correction_scaled: 0,
                        arrival: now,
                    },
                ));
                self.sync_pairs.len() - 1
            }
        };
        let (_, pair) = &mut self.sync_pairs[idx];
        if (local.is_some() && pair.local_ns.is_some())
            || (remote.is_some() && pair.remote_ns.is_some())
        {
            return Err("duplicate_sync_component");
        }
        pair.local_ns = pair.local_ns.or(local);
        pair.remote_ns = pair.remote_ns.or(remote);
        pair.correction_scaled += i128::from(msg.correction_scaled_ns);
        if let (Some(local_ns), Some(remote_ns)) = (pair.local_ns, pair.remote_ns) {
            if self.latest_sync.is_none_or(|sync| local_ns > sync.local_ns) {
                self.latest_sync = Some(SyncSample {
                    local_ns,
                    remote_scaled_ns: (remote_ns << 16) + pair.correction_scaled,
                });
            }
            self.sync_pairs.remove(idx);
        }
        Ok(())
    }

    fn request(&mut self, now: i128, unicast: bool) -> Option<Message> {
        self.master?;
        let sync = self
            .latest_sync
            .filter(|sync| now - sync.local_ns <= EXCHANGE_MAX_AGE)?;
        if now < self.next_req || self.pending.is_some() {
            return None;
        }
        self.next_req = now + REQUEST_INTERVAL;
        let seq = self.next_seq;
        self.next_seq = seq.wrapping_add(1);
        self.pending = Some(Delay {
            seq,
            issued_ns: now,
            sent_ns: None,
            received_scaled_ns: None,
            sync: Some(sync),
        });
        self.latest_sync = None;
        Some(Message {
            domain: self.domain,
            source: self.port,
            seq,
            flags: if unicast { UNICAST } else { 0 },
            correction_scaled_ns: 0,
            log_interval: 0x7f,
            body: Body::DelayReq(0),
        })
    }

    fn finish_exchange(&mut self, now: i128) {
        let Some(delay) = &self.pending else {
            return;
        };
        let (Some(sent), Some(received), Some(sync)) =
            (delay.sent_ns, delay.received_scaled_ns, delay.sync)
        else {
            return;
        };
        self.pending = None;
        // Allow for rate error between the forward and reverse measurements. Once
        // locked, use the previous fit to reject implausible path delays more tightly.
        let elapsed = sent - sync.local_ns;
        let inferred = received - sync.remote_scaled_ns;
        let expected = elapsed
            + (elapsed as f64 * self.clock.fit().map_or(0.0, |fit| fit.rate_ppm) / 1e6) as i128;
        let round_trip = (inferred >> 16) - expected;
        if !(-1_000_000..=MAX_ROUND_TRIP).contains(&round_trip) {
            self.diagnostics.last_delay_reject = Some("invalid_round_trip");
            return;
        }
        let local = (sent + sync.local_ns) / 2;
        let remote = (received + sync.remote_scaled_ns) >> 17;
        match self.clock.observe(local, remote, self.mode) {
            FitResult::Accepted => self.last_good = Some(now),
            FitResult::WarmingUp => (),
            result => self.diagnostics.last_fit_reject = Some(result),
        }
    }
}


/// Where the media clock comes from: the PTP epoch of the followed master.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSource {
    Ptp(ClockId),
}

/// Reported role/source snapshot. The counters ABI
/// struct is size-stable, so this is surfaced through the extra
/// nsp_aes67_ptp_status export and the diagnostics log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtpStatus {
    pub mode: PtpMode,
    pub role: Role,
    pub source: Source,
    pub gm: Option<ClockId>,
    pub domain: u8,
    pub time_traceable: bool,
    pub ptp_timescale: bool,
    pub reason: &'static str,
    pub transitions: u64,
}

#[derive(Debug)]
pub enum OpenError {
    Io(io::Error),
    /// GM mode was requested but the interface MAC could not be read, so no
    /// EUI-64 clock identity exists. Refuse instead of inventing one.
    GmIdentityUnavailable,
}
impl From<io::Error> for OpenError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// One UDP socket pair shared by the follower and the GM engine. The event
/// socket (319) carries Sync and Delay_Req, the general socket (320) carries
/// Announce, Follow_Up and Delay_Resp (IEEE 1588-2008 Annex D/E; AES67
/// Annex A line 2029 and Annex B Table B.1).
struct Sockets {
    event: UdpSocket,
    general: UdpSocket,
}

impl Sockets {
    fn open(config: &Config) -> io::Result<Self> {
        let open = |configured: u16, remote: u16| -> io::Result<UdpSocket> {
            let (address, port) = if config.unicast_master.is_some() {
                (config.interface, configured)
            } else {
                (
                    Ipv4Addr::UNSPECIFIED,
                    if configured != 0 { configured } else { remote },
                )
            };
            let socket = UdpSocket::bind((address, port))?;
            socket.set_nonblocking(true)?;
            if config.unicast_master.is_none() {
                socket.join_multicast_v4(&config.multicast, &config.interface)?;
                multicast_interface(&socket, config.interface)?;
                socket.set_multicast_loop_v4(false)?;
            }
            // AES67-2023 sec 6.2 Table 1: clock traffic EF (46). The TTL is a
            // deployment choice, not an RFC rule; see PTP_MULTICAST_TTL.
            socket.set_multicast_ttl_v4(PTP_MULTICAST_TTL)?;
            mark_dscp(&socket, TOS_EF);
            Ok(socket)
        };
        Ok(Self {
            event: open(config.local_event_port, config.event_port)?,
            general: open(config.local_general_port, config.general_port)?,
        })
    }
}

/// The sender PTP runtime: sockets plus the follower. There is no role
/// machine and no grandmaster engine; the only decision is which master to
/// follow, and that decision needs three consecutive announces (so two
/// announcers cannot make the stream flap).
pub struct PtpRuntime {
    config: Config,
    source: Box<dyn TimestampSource>,
    sockets: Option<Sockets>,
    follower: FollowerState,
    media: Option<(MediaSource, ClockFit)>,
    /// Master that announced, but has not yet been followed.
    candidate: Option<(ClockId, u32)>,
    role: Role,
    source_kind: Source,
    reason: &'static str,
    transitions: u64,
    loss_expired: bool,
    lock_expired: bool,
    invalid_packets: u64,
    last_decode_error: Option<DecodeError>,
}

/// Sentinel pin used before a master is chosen: no real grandmaster has this
/// identity, so the follower rejects everything until the runtime pins one.
const NO_MASTER: ClockId = [0; 8];
const ANNOUNCES_BEFORE_FOLLOW: u32 = 3;

impl PtpRuntime {
    pub fn open(config: Config, source: Box<dyn TimestampSource>) -> Result<Self, OpenError> {
        let sockets = Some(Sockets::open(&config)?);
        let follower_port = sockets
            .as_ref()
            .and_then(|sockets| sockets.general.local_addr().ok())
            .map_or([0x02, 0, 0, 0, 0, 0, 0, 0, 0, 1], |address| {
                let mut clock_id = RandomState::new().hash_one(address).to_be_bytes();
                clock_id[0] = (clock_id[0] | 2) & !1;
                let mut port = [0; 10];
                port[..8].copy_from_slice(&clock_id);
                port[9] = 1;
                port
            });
        let mut follower = FollowerState::new(&config, follower_port, TimestampMode::Software);
        if config.pinned_gm.is_none() {
            follower.set_pin(Some(NO_MASTER));
        }
        Ok(Self {
            config,
            source,
            sockets,
            follower,
            media: None,
            candidate: None,
            role: Role::Listening,
            source_kind: Source::None,
            reason: "listening_for_external_gm",
            transitions: 0,
            loss_expired: false,
            lock_expired: false,
            invalid_packets: 0,
            last_decode_error: None,
        })
    }

    pub fn now_ns(&self) -> i128 {
        self.source.now_ns()
    }

    pub fn mode(&self) -> PtpMode {
        PtpMode::Slave
    }

    pub fn status(&self) -> PtpStatus {
        PtpStatus {
            mode: PtpMode::Slave,
            role: self.role,
            source: self.source_kind,
            gm: self.follower.master_identity(),
            domain: self.config.domain,
            time_traceable: self.follower.time_traceable(),
            ptp_timescale: self.follower.ptp_timescale(),
            reason: self.reason,
            transitions: self.transitions,
        }
    }

    /// Media-clock mapping for the pacing loop: Some when RTP may flow.
    pub fn media_clock(&self) -> Option<(MediaSource, ClockFit)> {
        self.media
    }

    pub fn follower_diagnostics(&self) -> &Diagnostics {
        &self.follower.diagnostics
    }

    pub fn ptp_timescale(&self) -> bool {
        self.follower.ptp_timescale()
    }

    pub fn invalid_packets(&self) -> u64 {
        self.invalid_packets
    }

    pub fn last_decode_error(&self) -> Option<DecodeError> {
        self.last_decode_error
    }

    /// Session feedback kept for the worker timer plumbing. A loss pauses RTP
    /// after the holdover; there is no fallback role to switch to.
    pub fn note_loss_expired(&mut self, expired: bool) {
        self.loss_expired = expired;
    }

    pub fn note_lock_expired(&mut self, expired: bool) {
        self.lock_expired = expired;
    }

    /// Local bound ports, for loopback tests and diagnostics.
    pub fn local_event_port(&self) -> Option<u16> {
        self.sockets
            .as_ref()
            .and_then(|sockets| sockets.event.local_addr().ok())
            .map(|address| address.port())
    }

    pub fn local_general_port(&self) -> Option<u16> {
        self.sockets
            .as_ref()
            .and_then(|sockets| sockets.general.local_addr().ok())
            .map(|address| address.port())
    }

    pub fn tick(&mut self) -> io::Result<()> {
        if let Some(sockets) = self.sockets.take() {
            let result = self
                .receive_batch(&sockets)
                .and_then(|()| self.pump_follower(&sockets));
            self.sockets = Some(sockets);
            result?;
        } else {
            self.follower.expire(self.source.now_ns());
        }
        self.refresh();
        Ok(())
    }

    /// Drain both sockets (bounded per socket so a flood cannot postpone RTP),
    /// count announces for the follow decision and feed the follower.
    fn receive_batch(&mut self, sockets: &Sockets) -> io::Result<()> {
        let mut buf = [0u8; 1536];
        for event in [true, false] {
            let socket = if event { &sockets.event } else { &sockets.general };
            for _ in 0..16 {
                match self.source.recv(socket, &mut buf) {
                    Ok((size, SocketAddr::V4(peer), now)) => {
                        let ip = *peer.ip();
                        if self
                            .config
                            .unicast_master
                            .is_some_and(|master| ip != master)
                        {
                            continue;
                        }
                        match codec::decode(&buf[..size]) {
                            Ok(message) => {
                                if let Body::Announce(ref body) = message.body {
                                    if self.follower.announce_cadence(&message, event).is_ok() {
                                        self.consider_master(body.grandmaster);
                                    }
                                }
                                self.follower.receive(message, ip, now, event);
                            }
                            Err(error) => {
                                self.invalid_packets += 1;
                                self.last_decode_error = Some(error);
                            }
                        }
                    }
                    Ok(_) => (),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if cfg!(windows) && error.raw_os_error() == Some(10054) => {
                        self.follower.diagnostics.delay_req_icmp_unreachable += 1;
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    }

    /// Follow a master only after three consecutive announces. A different
    /// grandmaster starts a fresh count, so a switch never happens on one
    /// packet.
    fn consider_master(&mut self, gm: ClockId) {
        if self.config.pinned_gm.is_some() {
            return;
        }
        if self.follower.master_identity() == Some(gm) {
            self.candidate = None;
            return;
        }
        match self.candidate {
            Some((candidate, count)) if candidate == gm => {
                let count = count + 1;
                if count >= ANNOUNCES_BEFORE_FOLLOW {
                    // set_pin clears the previous master, so a grandmaster
                    // change takes effect here and not before.
                    self.follower.set_pin(Some(gm));
                    self.candidate = None;
                } else {
                    self.candidate = Some((gm, count));
                }
            }
            _ => self.candidate = Some((gm, 1)),
        }
    }

    /// Finish timed exchanges, expire timers and send Delay_Req.
    fn pump_follower(&mut self, sockets: &Sockets) -> io::Result<()> {
        let now = self.source.now_ns();
        let following = self.follower.master_identity().is_some();
        if following
            && self
                .follower
                .pending
                .as_ref()
                .is_some_and(|delay| delay.sent_ns.is_none())
        {
            self.follower.pending.as_mut().unwrap().sent_ns = self.source.tx_timestamp()?;
        }
        if following {
            self.follower.finish_exchange(now);
        }
        self.follower.expire(now);
        if !following {
            return Ok(());
        }
        let Some(message) = self
            .follower
            .request(now, self.config.unicast_master.is_some())
        else {
            return Ok(());
        };
        let destination = SocketAddrV4::new(
            self.config.unicast_master.unwrap_or(self.config.multicast),
            self.config.event_port,
        );
        let mut bytes = [0u8; 64];
        let wire = codec::encode(message, &mut bytes);
        match self.source.send(&sockets.event, wire, destination) {
            Ok(sent) => {
                self.follower.diagnostics.delay_req_sent += 1;
                if let Some(pending) = self.follower.pending.as_mut() {
                    pending.sent_ns = sent;
                }
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.follower.pending = None;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn refresh(&mut self) {
        let locked = self.follower.locked();
        let master = self.follower.master_identity();
        let role = if locked.is_some() { Role::Slave } else { Role::Listening };
        let lost = self.follower.diagnostics.last_lost_reason;
        let source_kind = if locked.is_some() {
            Source::ExternalGm
        } else if master.is_none() && lost.is_some() {
            Source::Holdover
        } else {
            Source::None
        };
        let reason = if locked.is_some() {
            "following_external_gm"
        } else if self.candidate.is_some() {
            "master_candidate"
        } else {
            lost.unwrap_or("listening_for_external_gm")
        };
        if role != self.role || source_kind != self.source_kind || reason != self.reason {
            self.transitions += 1;
            self.role = role;
            self.source_kind = source_kind;
            self.reason = reason;
        }
        self.media = locked.map(|(gm, fit)| (MediaSource::Ptp(gm), fit));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::NS_PER_MS;

    const GM: ClockId = [7; 8];
    const MASTER: PortId = [2; 10];
    const PORT: PortId = [1; 10];

    fn follower_config(ip: Ipv4Addr) -> Config {
        Config {
            domain: 42,
            pinned_gm: Some(GM),
            interface: ip,
            unicast_master: Some(ip),
            event_port: 319,
            general_port: 320,
            local_event_port: 0,
            local_general_port: 0,
            ..Config::default()
        }
    }

    fn announce(grandmaster: ClockId) -> Body {
        Body::Announce(codec::Announce {
            origin_ns: 0,
            current_utc_offset: 0,
            priority1: 128,
            clock_class: 248,
            clock_accuracy: 0xFE,
            offset_scaled_log_variance: 0xFFFF,
            priority2: 128,
            grandmaster,
            steps_removed: 0,
            time_source: 0xA0,
        })
    }

    fn message(source: PortId, body: Body, seq: u16, flags: u16, log_interval: i8) -> Message {
        Message {
            domain: 42,
            source,
            seq,
            flags,
            log_interval,
            correction_scaled_ns: 0,
            body,
        }
    }

    #[test]
    fn one_step_sync_is_rejected_with_a_stable_reason() {
        // AES67 media-clock recovery needs two-step Sync/Follow_Up; a bare
        // one-step Sync must be distinguishable from malformed traffic.
        let ip = Ipv4Addr::LOCALHOST;
        let config = follower_config(ip);
        let mut state = FollowerState::new(&config, PORT, TimestampMode::Software);
        state.receive(
            message(MASTER, announce(GM), 0, codec::PTP_TIMESCALE, 1),
            ip,
            0,
            false,
        );
        let error = state
            .accept(message(MASTER, Body::Sync, 1, 0, 0), ip, 10, true)
            .unwrap_err();
        assert_eq!(error, "one_step_sync_unsupported");
    }

    #[test]
    fn announce_timeout_uses_the_config_and_clamps_a_hostile_cadence() {
        let ip = Ipv4Addr::LOCALHOST;
        let config = Config {
            domain: 42,
            interface: ip,
            unicast_master: Some(ip),
            announce_timeout_ns: 2 * NS_PER_S,
            ..Config::default()
        };
        let mut state = FollowerState::new(&config, PORT, TimestampMode::Software);
        // logMessageInterval 20 is about twelve days per announce. The cadence
        // is clamped to 8 s and the budget is max(configured 2 s, 5 x 8 s).
        state.receive(
            message(MASTER, announce(GM), 0, codec::PTP_TIMESCALE, 20),
            ip,
            0,
            false,
        );
        assert!(state.master.is_some());
        assert_eq!(state.diagnostics.announce_interval_ns, 8 * NS_PER_S);
        state.expire(39 * NS_PER_S);
        assert!(state.master.is_some(), "39 s is inside the 40 s budget");
        state.expire(41 * NS_PER_S);
        assert!(state.master.is_none(), "the master must never live for days");
    }

    #[test]
    fn two_step_pin_domain_corrections_loss_and_recovery() {
        let ip = Ipv4Addr::LOCALHOST;
        let mut config = follower_config(ip);
        // Keep the configured floor below 5 x the 125 ms cadence this test
        // advertises, so the expiry deadline stays at 625 ms as before.
        config.announce_timeout_ns = 125_000_000;
        let mut state = FollowerState::new(&config, PORT, TimestampMode::Software);
        let announce_body = || announce(GM);
        let msg = |body, seq, flags, correction_scaled_ns| Message {
            log_interval: -3,
            domain: 42,
            source: MASTER,
            seq,
            flags,
            correction_scaled_ns,
            body,
        };
        // Wrong grandmaster is rejected by the pin; wrong domain is rejected.
        state.receive(
            message(MASTER, announce([8; 8]), 0, codec::PTP_TIMESCALE, -3),
            ip,
            0,
            false,
        );
        state.receive(
            Message {
                domain: 0,
                ..message(MASTER, announce_body(), 0, 0, 1)
            },
            ip,
            0,
            false,
        );
        assert!(state.master.is_none());
        let epoch = 1_881_000_000_000_000_000_i128;
        for cycle in [0, 4_000_000_000] {
            for seq in 0..12 {
                let x = cycle + i128::from(seq) * 130_000_000;
                let t1 = epoch + x + x * 80 / 1_000_000;
                let tx = x + 100_000;
                state.receive(
                    message(MASTER, announce_body(), 0, codec::PTP_TIMESCALE, -3),
                    ip,
                    x,
                    false,
                );
                // FollowUp can be polled before Sync; they travel over separate sockets.
                state.receive(
                    msg(Body::FollowUp(t1), seq, 0, 25 << 16),
                    ip,
                    x + 50_000,
                    false,
                );
                state.receive(
                    msg(Body::Sync, seq, codec::TWO_STEP, 75 << 16),
                    ip,
                    x + 50_000,
                    true,
                );
                let req = state.request(tx, true).unwrap();
                state.pending.as_mut().unwrap().sent_ns = Some(tx);
                let received_ns = t1 + 149_908;
                state.receive(
                    msg(
                        Body::DelayResp {
                            received_ns,
                            requester: [9; 10],
                        },
                        req.seq,
                        0,
                        0,
                    ),
                    ip,
                    x + 200_000,
                    false,
                );
                assert!(state.pending.as_ref().unwrap().received_scaled_ns.is_none());
                assert_eq!(
                    state.diagnostics.last_delay_reject,
                    Some("wrong_requesting_port_identity")
                );
                state.receive(
                    msg(
                        Body::DelayResp {
                            received_ns,
                            requester: PORT,
                        },
                        req.seq.wrapping_add(1),
                        0,
                        0,
                    ),
                    ip,
                    x + 200_000,
                    false,
                );
                assert!(state.pending.as_ref().unwrap().received_scaled_ns.is_none());
                assert_eq!(
                    state.diagnostics.last_delay_reject,
                    Some("wrong_sequence_id")
                );
                state.receive(
                    msg(
                        Body::DelayResp {
                            received_ns,
                            requester: PORT,
                        },
                        req.seq,
                        0,
                        0,
                    ),
                    ip,
                    x + 200_000,
                    false,
                );
                state.finish_exchange(x + 200_000);
            }
            assert_eq!(state.locked().unwrap().0, GM);
            let fit = state.locked().unwrap().1;
            assert!((fit.rate_ppm - 80.0).abs() < 0.01);
            assert!((fit.ptp_ns(cycle) - (epoch + cycle + cycle * 80 / 1_000_000)).abs() <= 3);
            let announce_deadline = cycle + 11 * 130_000_000 + 5 * 125_000_000;
            state.expire(announce_deadline - 1);
            assert!(state.locked().is_some());
            state.expire(announce_deadline);
            assert_eq!(state.diagnostics.last_lost_reason, Some("announce_timeout"));
            assert!(state.locked().is_none());
            assert!(state.master.is_none());
        }
    }

    #[test]
    fn arb_announce_is_rejected_because_its_epoch_is_arbitrary() {
        // ptpTimescale=0 (ARB) gives frequency only: the media clock epoch
        // would be an arbitrary anchor, which AES67's SDP (ts-refclk +
        // mediaclk:direct=0) cannot express. The follower therefore refuses
        // the announce instead of announcing a lock it does not have.
        let ip = Ipv4Addr::LOCALHOST;
        let config = follower_config(ip);
        let mut state = FollowerState::new(&config, PORT, TimestampMode::Software);
        // Three announces would be enough to follow a valid master; an ARB
        // master is refused on the first one, so the follower never gets a
        // master and never builds a media clock from an arbitrary epoch.
        for seq in 0..3 {
            let at = i128::from(seq) * 130_000_000;
            state.receive(message(MASTER, announce(GM), seq, 0, 1), ip, at, false);
        }
        assert!(state.master.is_none(), "ARB master must be rejected");
        assert!(state.locked().is_none(), "ARB announce must not lock");
    }

    #[test]
    fn traceability_comes_from_the_time_traceable_flag_not_ptp_timescale() {
        // ptpTimescale=1 and timeTraceable=0 is the
        // real board dataset; they are different flags. linuxptp msg.h:66
        // names TIME_TRACEABLE as bit 4 of flagField[1] (mask 0x0010 in the
        // big-endian flags value), and UTC_OFF_VALID as bit 2 (mask 0x0004).
        assert_eq!(codec::TIME_TRACEABLE, 0x0010);
        assert_eq!(codec::CURRENT_UTC_OFFSET_VALID, 0x0004);
        let ip = Ipv4Addr::LOCALHOST;
        let config = follower_config(ip);
        let mut untraceable = FollowerState::new(&config, PORT, TimestampMode::Software);
        let mut traceable = FollowerState::new(&config, PORT, TimestampMode::Software);
        untraceable.receive(
            message(
                MASTER,
                announce(GM),
                0,
                codec::PTP_TIMESCALE | codec::CURRENT_UTC_OFFSET_VALID,
                1,
            ),
            ip,
            0,
            false,
        );
        assert!(untraceable.ptp_timescale());
        assert!(!untraceable.time_traceable());
        traceable.receive(
            message(
                MASTER,
                announce(GM),
                0,
                codec::PTP_TIMESCALE | codec::TIME_TRACEABLE,
                1,
            ),
            ip,
            1,
            false,
        );
        assert!(traceable.ptp_timescale());
        assert!(traceable.time_traceable());
    }

    #[test]
    fn multicast_ttl_matches_the_validated_board_profile() {
        // TTL is a deployment/profile choice: the board
        // GM profile and the 2026-11-22 capture use TTL 16, not TTL 1.
        let mut config = Config {
            interface: Ipv4Addr::LOCALHOST,
            unicast_master: Some(Ipv4Addr::LOCALHOST),
            ..Config::default()
        };
        config.local_event_port = 0;
        config.local_general_port = 0;
        let sockets = Sockets::open(&config).unwrap();
        assert_eq!(sockets.event.multicast_ttl_v4().unwrap(), PTP_MULTICAST_TTL);
        assert_eq!(
            sockets.general.multicast_ttl_v4().unwrap(),
            PTP_MULTICAST_TTL
        );
    }

    fn probe_ports() -> (u16, u16) {
        let event = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let general = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        (
            event.local_addr().unwrap().port(),
            general.local_addr().unwrap().port(),
        )
    }

    fn runtime_with_ephemeral_ports() -> PtpRuntime {
        let config = Config {
            domain: 42,
            interface: Ipv4Addr::LOCALHOST,
            unicast_master: Some(Ipv4Addr::LOCALHOST),
            event_port: 0,
            general_port: 0,
            ..Config::default()
        };
        let (_, source) = crate::time::timestamp_source(TimestampMode::Software).unwrap();
        PtpRuntime::open(config, source).unwrap()
    }

    fn send_announce(runtime: &PtpRuntime, gm: ClockId, seq: u16) {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = runtime.local_general_port().unwrap();
        let msg = message(MASTER, announce(gm), seq, codec::PTP_TIMESCALE, 1);
        let mut bytes = [0u8; 64];
        let wire = codec::encode(msg, &mut bytes);
        socket.send_to(wire, (Ipv4Addr::LOCALHOST, port)).unwrap();
    }

    #[test]
    fn three_consecutive_announces_are_required_before_following() {
        let mut runtime = runtime_with_ephemeral_ports();
        send_announce(&runtime, GM, 0);
        let _ = runtime.tick();
        send_announce(&runtime, GM, 1);
        let _ = runtime.tick();
        assert_eq!(runtime.status().gm, None, "two announces are not enough");
        send_announce(&runtime, GM, 2);
        let _ = runtime.tick();
        assert_eq!(runtime.status().gm, Some(GM));
    }

    #[test]
    fn a_grandmaster_change_needs_three_announces_again() {
        let mut runtime = runtime_with_ephemeral_ports();
        for seq in 0..3 {
            send_announce(&runtime, GM, seq);
            let _ = runtime.tick();
        }
        assert_eq!(runtime.status().gm, Some(GM));
        let other = [8; 8];
        send_announce(&runtime, other, 10);
        send_announce(&runtime, other, 11);
        let _ = runtime.tick();
        assert_eq!(runtime.status().gm, Some(GM), "the current master stays until the new one proves itself");
        send_announce(&runtime, other, 12);
        let _ = runtime.tick();
        assert_eq!(runtime.status().gm, Some(other));
    }
}
