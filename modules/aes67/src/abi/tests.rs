use super::*;
use crate::ptp::codec::{self, Body, Message, PTP_TIMESCALE, TWO_STEP};
use std::{
    net::{SocketAddr, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

const IP: Ipv4Addr = Ipv4Addr::LOCALHOST;
const GM: [u8; 8] = [0x12; 8];

/// Full Announce data set for the loopback mock GM (IEEE 1588-2008 13.3.1).
fn codec_announce(grandmaster: [u8; 8]) -> ptp::codec::Announce {
    ptp::codec::Announce {
        origin_ns: 0,
        current_utc_offset: 0,
        priority1: 128,
        clock_class: 248,
        clock_accuracy: 0xfe,
        offset_scaled_log_variance: 0xffff,
        priority2: 128,
        grandmaster,
        steps_removed: 0,
        time_source: 0xa0,
    }
}
const EPOCH: i128 = 1_900_000_000_000_000_000;

struct Handle(*mut Session);
impl Handle {
    fn new() -> Self {
        let mut handle = ptr::null_mut();
        assert_eq!(unsafe { nsp_aes67_create(&mut handle) }, 0);
        Self(handle)
    }
    fn poll(&self) -> Option<Event> {
        let mut event = Event::default();
        (unsafe { nsp_aes67_poll_lifecycle_event(self.0, &mut event) } == 1).then_some(event)
    }
    fn configure(&self, config: &ConfigV1) -> i32 {
        unsafe { nsp_aes67_configure(self.0, config) }
    }
    fn configure_v2(&self, config: &ConfigV2) -> i32 {
        unsafe { nsp_aes67_configure(self.0, config.cast()) }
    }
    fn configure_v3(&self, config: &ConfigV3) -> i32 {
        unsafe { nsp_aes67_configure(self.0, config.cast()) }
    }
    fn ptp_status(&self) -> PtpStatusV1 {
        let mut status = PtpStatusV1::default();
        assert_eq!(unsafe { nsp_aes67_ptp_status(self.0, &mut status) }, 0);
        status
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        assert_eq!(unsafe { nsp_aes67_close(self.0, 1500) }, 0);
    }
}

fn bind() -> UdpSocket {
    UdpSocket::bind((IP, 0)).unwrap()
}
fn port(socket: &UdpSocket) -> u16 {
    socket.local_addr().unwrap().port()
}
/// RTP media ports must be even (RFC 3551 clause 8); ephemeral binds are
/// retried until the OS hands out an even port.
fn bind_even() -> UdpSocket {
    loop {
        let socket = bind();
        if port(&socket) % 2 == 0 {
            return socket;
        }
    }
}
fn config_base() -> ConfigV1 {
    ConfigV1 {
        struct_size: mem::size_of::<ConfigV1>() as u32,
        channels: 2,
        sample_rate: 48_000,
        ptp_interface_ip: IP.octets(),
        ptp_master_ip: IP.octets(),
        ptp_domain: 19,
        default_dest_ip: IP.octets(),
        default_src_interface_ip: IP.octets(),
        default_ttl: DEFAULT_TTL,
        ..ConfigV1::default()
    }
}

#[test]
fn startup_cancel_abi_before_network_open() {
    unsafe extern "C" fn cancel(context: *mut c_void) -> i32 {
        unsafe { *context.cast::<u32>() += 1 };
        1
    }
    let handle = Handle::new();
    assert_eq!(handle.configure(&config_base()), 0);
    let mut checks = 0u32;
    let context = ptr::from_mut(&mut checks).cast();
    assert_eq!(unsafe { nsp_aes67_start_cancellable(handle.0, None, context) }, session::INVALID);
    assert_eq!(unsafe { nsp_aes67_start_cancellable(handle.0, Some(cancel), context) }, session::CANCELLED);
    assert_eq!(checks, 1);
    assert!(handle.poll().is_none());
}

fn ptp_ports(
    config: &mut ConfigV1,
    event: u16,
    general: u16,
    local_event: u16,
    local_general: u16,
) {
    config.ptp_event_port = event;
    config.ptp_general_port = general;
    config.ptp_local_event_port = local_event;
    config.ptp_local_general_port = local_general;
}

struct Mock {
    stop: Arc<AtomicBool>,
    impair: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}
impl Mock {
    fn spawn(
        event: UdpSocket,
        general: UdpSocket,
        dest_event: u16,
        dest_general: u16,
        version: u8,
    ) -> Self {
        event.set_nonblocking(true).unwrap();
        general.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&stop);
        let impair = Arc::new(AtomicBool::new(false));
        let inject = Arc::clone(&impair);
        let join = thread::spawn(move || {
            let start = Instant::now();
            let stamp = || EPOCH + start.elapsed().as_nanos() as i128;
            let mut sequence = 0_u16;
            let mut next = Instant::now();
            let mut delayed = None;
            let mut buf = [0_u8; 64];
            let send = |socket: &UdpSocket, target: u16, sequence, flags, body| {
                let mut bytes = [0_u8; 64];
                let msg = Message {
                    domain: 19,
                    log_interval: if matches!(body, Body::Announce { .. }) {
                        -1
                    } else {
                        0
                    },
                    source: [7; 10],
                    seq: sequence,
                    flags,
                    correction_scaled_ns: 0,
                    body,
                };
                let length = codec::encode(msg, &mut bytes).len();
                bytes[1] = version;
                let _ = socket.send_to(&bytes[..length], (IP, target));
            };
            while !cancel.load(Ordering::Acquire) {
                if Instant::now() >= next {
                    // Eleven Syncs per advertised Announce interval. Occasionally miss one Announce.
                    if sequence % 11 == 0 && !(inject.load(Ordering::Relaxed) && sequence % 44 == 0)
                    {
                        send(
                            &general,
                            dest_general,
                            sequence,
                            PTP_TIMESCALE,
                            Body::Announce(codec_announce(GM)),
                        );
                    }
                    let tx = stamp();
                    send(&event, dest_event, sequence, TWO_STEP, Body::Sync);
                    send(&general, dest_general, sequence, 0, Body::FollowUp(tx));
                    sequence = sequence.wrapping_add(1);
                    next += Duration::from_millis(45);
                }
                if let Ok((len, _)) = event.recv_from(&mut buf) {
                    let rx = stamp();
                    if let Ok(request) = codec::decode(&buf[..len])
                        && matches!(request.body, Body::DelayReq(_))
                    {
                        let body = Body::DelayResp {
                            received_ns: rx,
                            requester: request.source,
                        };
                        let impair = inject.load(Ordering::Relaxed);
                        if impair && request.seq % 12 == 0 {
                            // Interleaved Delay_Resp to a different follower must not satisfy our request.
                            send(
                                &general,
                                dest_general,
                                request.seq,
                                0,
                                Body::DelayResp {
                                    received_ns: rx,
                                    requester: [9; 10],
                                },
                            );
                        } else if impair && request.seq % 12 == 6 {
                            delayed = Some((
                                Instant::now() + Duration::from_millis(300),
                                request.seq,
                                body,
                            ));
                        } else {
                            send(&general, dest_general, request.seq, 0, body);
                        }
                    }
                }
                if delayed.is_some_and(|(deadline, _, _)| Instant::now() >= deadline) {
                    let (_, sequence, body) = delayed.take().unwrap();
                    send(&general, dest_general, sequence, 0, body);
                }
                thread::sleep(Duration::from_micros(70));
            }
        });
        Self {
            stop,
            impair,
            join: Some(join),
        }
    }
}
impl Drop for Mock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.join.take().unwrap().join().unwrap();
    }
}

fn loopback_timeout() -> u32 {
    std::env::var("NSP_AES67_TEST_LOCK_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(3200)
}

unsafe extern "C" fn release(token: *mut c_void) {
    unsafe { &*token.cast::<AtomicUsize>() }.fetch_add(1, Ordering::Relaxed);
}

fn start_locked(handle: &Handle, config: &ConfigV1) -> Mock {
    let event = bind();
    let general = bind();
    let local_event = bind();
    let local_general = bind();
    let mut config = config.clone();
    ptp_ports(
        &mut config,
        port(&event),
        port(&general),
        port(&local_event),
        port(&local_general),
    );
    config.lock_timeout_ms = loopback_timeout();
    drop((local_event, local_general));
    let gm = Mock::spawn(
        event,
        general,
        config.ptp_local_event_port,
        config.ptp_local_general_port,
        0x12,
    );
    assert_eq!(handle.configure(&config), 0);
    assert_eq!(unsafe { nsp_aes67_start(handle.0) }, 0);
    assert_eq!(handle.poll().unwrap().kind, 1);
    gm
}
#[test]
fn udp_mock_v20_gm_drives_native_start_rtp_lease_loss_and_stop() {
    check_udp_mock_gm(0x02);
}

#[test]
fn udp_mock_v21_gm_drives_native_start_rtp_lease_loss_and_stop() {
    check_udp_mock_gm(0x12);
}

fn check_udp_mock_gm(version: u8) {
    // Holdover is opt-in and off by default: without a media clock the sender
    // stops RTP immediately. This scenario drives the opt-in holdover window
    // explicitly, so the "RTP pauses only when the window expires" sequence is
    // still covered.
    unsafe { std::env::set_var("NSP_AES67_HOLDOVER_MS", "1500") };
    let event = bind();
    let general = bind();
    let local_event = bind();
    let local_general = bind();
    let audio = bind_even();
    audio
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let handle = Handle::new();
    let mut config = config_base();
    config.default_port = port(&audio);
    ptp_ports(
        &mut config,
        port(&event),
        port(&general),
        port(&local_event),
        port(&local_general),
    );
    config.lock_timeout_ms = loopback_timeout();
    config.loss_timeout_ms = 250;
    config.prebuffer_ms = 1;
    drop((local_event, local_general));
    let gm = Mock::spawn(
        event,
        general,
        config.ptp_local_event_port,
        config.ptp_local_general_port,
        version,
    );
    assert_eq!(unsafe { nsp_aes67_configure(handle.0, &config) }, 0);
    assert_eq!(unsafe { nsp_aes67_start(handle.0) }, 0);
    assert_eq!(handle.poll().unwrap().kind, 1);
    let mut counters = Counters::default();
    assert_eq!(unsafe { nsp_aes67_counters(handle.0, &mut counters) }, 0);
    assert_eq!((counters.locked, counters.timestamping), (1, 1));
    let status = handle.ptp_status();
    assert_eq!(status.mode, ptp::PtpMode::Slave.as_abi());
    assert_eq!(status.role, ptp::Role::Slave.as_abi());
    assert_eq!(status.source, ptp::Source::ExternalGm.as_abi());
    assert_eq!(status.gm_identity, GM);
    assert_eq!(status.domain, 19);
    assert_eq!(
        status.time_traceable, 0,
        "mock announce has no TIME_TRACEABLE"
    );
    assert_eq!(status.ptp_timescale, 1, "mock announce sets PTP_TIMESCALE");
    let size = unsafe { nsp_aes67_sdp(handle.0, 0, ptr::null_mut(), 0) };
    assert!(size > 0);
    let mut sdp = vec![0_u8; size as usize];
    assert_eq!(
        unsafe { nsp_aes67_sdp(handle.0, 0, sdp.as_mut_ptr().cast(), sdp.len()) },
        size
    );
    let text = CStr::from_bytes_with_nul(&sdp).unwrap().to_str().unwrap();
    assert!(text.contains("a=ts-refclk:ptp=IEEE1588-2008:12-12-12-12-12-12-12-12:19"));
    assert!(text.contains("a=ptime:1\r\n"));
    assert!(text.contains("a=framecount:48\r\n"));

    let releases = AtomicUsize::new(0);
    let token = ptr::from_ref(&releases).cast_mut().cast();
    let frames = 24 * 48;
    let samples = [0.25_f32, -0.5].repeat(frames);
    assert_eq!(
        unsafe {
            nsp_aes67_submit_leased(
                handle.0.cast(),
                123,
                samples.as_ptr(),
                frames as u32,
                2,
                0,
                token,
                Some(release),
            )
        },
        0
    );
    assert_eq!(releases.load(Ordering::Relaxed), 1);
    assert_eq!(
        unsafe {
            nsp_aes67_submit_leased(
                handle.0.cast(),
                123,
                samples.as_ptr(),
                48,
                1,
                0,
                token,
                Some(release),
            )
        },
        session::INVALID
    );
    assert_eq!(
        unsafe {
            nsp_aes67_submit_leased(
                handle.0.cast(),
                123,
                samples.as_ptr(),
                100_000,
                2,
                0,
                token,
                Some(release),
            )
        },
        session::QUEUE_FULL
    );
    assert_eq!(releases.load(Ordering::Relaxed), 1);
    let mut packet = [0_u8; 1500];
    let mut received_audio = false;
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        if let Ok((length, SocketAddr::V4(peer))) = audio.recv_from(&mut packet) {
            assert_eq!(*peer.ip(), IP);
            assert_eq!(length, 12 + 48 * 2 * 3);
            // The marker bit is never set (byte 1 is the literal PT).
            assert_eq!(packet[1], 96);
            let stamp = u32::from_be_bytes(packet[4..8].try_into().unwrap());
            assert!(stamp.wrapping_sub((EPOCH / 1_000_000 * 48) as u32) < 48_000 * 10);
            if packet[12..18] == [0x20, 0, 0, 0xc0, 0, 0] {
                received_audio = true;
                break;
            }
        }
    }
    assert!(received_audio);
    gm.impair.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_millis(3200);
    while Instant::now() < deadline {
        audio
            .recv_from(&mut packet)
            .expect("RTP paused under packet impairment");
        assert!(
            handle.poll().is_none(),
            "transient PTP impairment lost lock"
        );
    }
    gm.impair.store(false, Ordering::Release);

    drop(gm);
    // The configured announce timeout (6 s floor) is the master timeout now, so
    // losing the mock takes longer than the old five-cadence budget.
    let deadline = Instant::now() + Duration::from_secs(8);
    let loss = loop {
        if let Some(event) = handle.poll() {
            break event;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(loss.kind, 4);
    // SAP/SDP stay available while RTP is still flowing in holdover.
    assert!(unsafe { nsp_aes67_sdp(handle.0, 0, ptr::null_mut(), 0) } > 0);
    let holdover_ms = std::env::var("NSP_AES67_HOLDOVER_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| (1000..=3000).contains(ms))
        .unwrap_or(2000);
    let loss_seen = Instant::now();
    while loss_seen.elapsed() < Duration::from_millis(holdover_ms - 200) {
        audio
            .recv_from(&mut packet)
            .expect("RTP stopped before holdover expired");
    }
    while audio.recv_from(&mut packet).is_ok() {
        assert!(
            loss_seen.elapsed() < Duration::from_millis(holdover_ms + 500),
            "expired holdover still emits RTP"
        );
    }
    assert!(loss_seen.elapsed() >= Duration::from_millis(holdover_ms - 80));
    // Only after RTP stops is the SDP withdrawn.
    assert_eq!(
        unsafe { nsp_aes67_sdp(handle.0, 0, ptr::null_mut(), 0) },
        session::STATE
    );
    let event = UdpSocket::bind((IP, config.ptp_event_port)).unwrap();
    let general = UdpSocket::bind((IP, config.ptp_general_port)).unwrap();
    let gm = Mock::spawn(
        event,
        general,
        config.ptp_local_event_port,
        config.ptp_local_general_port,
        version,
    );
    let deadline = Instant::now() + Duration::from_millis(u64::from(config.lock_timeout_ms));
    while unsafe { nsp_aes67_sdp(handle.0, 0, ptr::null_mut(), 0) } <= 0 {
        assert!(Instant::now() < deadline, "PTP did not reacquire");
        thread::sleep(Duration::from_millis(1));
    }
    audio
        .recv_from(&mut packet)
        .expect("RTP did not resume after reacquisition");
    drop(gm);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(lost_again) = handle.poll() {
            assert_eq!(lost_again.kind, 4);
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    let deadline = Instant::now()
        + Duration::from_millis(u64::from(config.lock_timeout_ms) + holdover_ms + 1500);
    let exit = loop {
        if let Some(event) = handle.poll() {
            break event;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!((exit.kind, exit.code), (2, session::LOCK_TIMEOUT));
    assert_eq!(unsafe { nsp_aes67_stop(handle.0, 1000) }, 0);
    assert_eq!(handle.poll().unwrap().kind, 3);
    assert_eq!(unsafe { nsp_aes67_stop(handle.0, 0) }, 0);
    assert!(handle.poll().is_none());
    UdpSocket::bind((IP, config.ptp_local_event_port)).unwrap();
    UdpSocket::bind((IP, config.ptp_local_general_port)).unwrap();
}

#[test]
fn udp_pacing_30s_delivers_at_least_999_pps_without_timestamp_holes() {
    let audio = bind_even();
    audio
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let handle = Handle::new();
    let mut config = config_base();
    config.default_port = port(&audio);
    config.lock_timeout_ms = loopback_timeout();
    let _gm = start_locked(&handle, &config);
    let mut buf = [0; 1500];
    let first = audio.recv(&mut buf).unwrap();
    assert_eq!(first, 12 + 48 * 2 * 3);
    let start = Instant::now();
    let mut previous_seq = u16::from_be_bytes(buf[2..4].try_into().unwrap());
    let mut previous_ts = u32::from_be_bytes(buf[4..8].try_into().unwrap());
    let mut packets = 0;
    let mut irregular = 0;
    let mut missing = 0_u64;
    while start.elapsed() < Duration::from_secs(30) {
        let length = audio
            .recv(&mut buf)
            .expect("unexpected RTP pause during 30-second pacing test");
        assert_eq!(length, first);
        let seq = u16::from_be_bytes(buf[2..4].try_into().unwrap());
        let ts = u32::from_be_bytes(buf[4..8].try_into().unwrap());
        // A catch-up drop is allowed by design (the pacer skips old slots
        // instead of bursting), so the contract is not "no gaps": every gap
        // must be explained by sequence and timestamp advancing together by
        // the same number of samples. An unexplained step is a real defect.
        let seq_delta = seq.wrapping_sub(previous_seq);
        missing += u64::from(seq_delta.wrapping_sub(1));
        let step = ts.wrapping_sub(previous_ts);
        let expected = u32::from(seq_delta).wrapping_mul(48);
        if seq_delta == 0 || step != expected {
            irregular += 1;
            println!("irregular step {step} expected {expected} seq {seq} ts {ts}");
        }
        previous_seq = seq;
        previous_ts = ts;
        packets += 1;
    }
    let elapsed = start.elapsed().as_secs_f64();
    let pps = f64::from(packets) / elapsed;
    println!(
        "{packets} RTP packets over {elapsed:.3}s = {pps:.3}pps, sequence gaps={missing}, abnormal timestamp steps={irregular}"
    );
    // At most 30 dropped slots keeps the measured rate >= 999 pps over 30 s.
    assert!(missing <= 30, "{missing} sequence gaps exceeds the catch-up budget");
    assert_eq!(irregular, 0, "timestamp/sequence fell out of sync");
    assert!(pps >= 999.0, "{pps:.3}pps below minimum rate");
    if let Some(event) = handle.poll() {
        panic!(
            "unexpected lifecycle event kind={} code={}",
            event.kind, event.code
        );
    }
    assert_eq!(unsafe { nsp_aes67_stop(handle.0, 1000) }, 0);
}



fn start_locked_v2(handle: &Handle, config: &ConfigV2) -> Mock {
    let event = bind();
    let general = bind();
    let local_event = bind();
    let local_general = bind();
    let mut config = config.clone();
    config.base.ptp_event_port = port(&event);
    config.base.ptp_general_port = port(&general);
    config.base.ptp_local_event_port = port(&local_event);
    config.base.ptp_local_general_port = port(&local_general);
    config.base.lock_timeout_ms = loopback_timeout();
    drop((local_event, local_general));
    let gm = Mock::spawn(
        event,
        general,
        config.base.ptp_local_event_port,
        config.base.ptp_local_general_port,
        0x12,
    );
    assert_eq!(handle.configure_v2(&config), 0);
    assert_eq!(unsafe { nsp_aes67_start(handle.0) }, 0);
    assert_eq!(handle.poll().unwrap().kind, 1);
    gm
}
#[test]
fn hardware_partial_init_and_start_timeout_release_all_local_ports() {
    let handle = Handle::new();
    let first = bind();
    let held = bind();
    let sink = bind_even();
    let mut config = config_base();
    config.default_port = port(&sink);
    config.ptp_local_event_port = port(&first);
    config.ptp_local_general_port = port(&held);
    config.lock_timeout_ms = 100;
    drop(first);
    config.timestamping = TimestampMode::Hardware as u32;
    assert_eq!(unsafe { nsp_aes67_configure(handle.0, &config) }, 0);
    assert_eq!(unsafe { nsp_aes67_start(handle.0) }, session::UNAVAILABLE);
    config.timestamping = TimestampMode::Software as u32;
    assert_eq!(unsafe { nsp_aes67_configure(handle.0, &config) }, 0);
    assert_eq!(unsafe { nsp_aes67_start(handle.0) }, session::IO);
    UdpSocket::bind((IP, config.ptp_local_event_port)).unwrap();
    drop(held);
    assert_eq!(unsafe { nsp_aes67_start(handle.0) }, session::LOCK_TIMEOUT);
    assert!(handle.poll().is_none());
    UdpSocket::bind((IP, config.ptp_local_event_port)).unwrap();
    UdpSocket::bind((IP, config.ptp_local_general_port)).unwrap();
}

#[test]
fn abi_layout_and_default_flow_plan() {
    assert_eq!(mem::size_of::<FlowV1>(), 24);
    assert_eq!(mem::size_of::<ConfigV1>(), 120);
    assert_eq!(mem::size_of::<ConfigV2>(), 144);
    assert_eq!(mem::offset_of!(ConfigV1, flows), 80);
    assert_eq!(mem::size_of::<Counters>(), 80);
    assert_eq!(mem::size_of::<Event>(), 12);
    let mut raw = config_base();
    raw.channels = 10;
    raw.input_channels = 2;
    let map = [1, 0, 0, 1, 0, 1, 1, 0, 0, 0];
    raw.channel_map = map.as_ptr();
    raw.ssrc_base = u32::MAX;
    // Derived multi-flow plans need a multicast base group to allocate one
    // unique destination per flow.
    raw.default_dest_ip = [239, 69, 0, 1];
    let config = unsafe { super::config(&raw) }.unwrap();
    assert_eq!(config.map, map.map(|x| x as usize));
    // AES67 media profile caps a flow at 8 channels, so 10 channels split as
    // two balanced flows (5 + 5) even though the payload budget would allow 10.
    assert_eq!(config.flows.len(), 2);
    assert_eq!(
        (
            config.flows[0].offset,
            config.flows[0].channels,
            config.flows[0].ssrc
        ),
        (0, 5, u32::MAX)
    );
    assert_eq!(
        (
            config.flows[1].offset,
            config.flows[1].channels,
            config.flows[1].ssrc
        ),
        (5, 5, 0)
    );
    assert_eq!(config.encoding, Encoding::L24);
    assert_eq!(config.timing.samples_per_packet(), 48);
}

#[test]
fn sample_rate_whitelist_is_enforced() {
    for rate in SUPPORTED_SAMPLE_RATES {
        let mut raw = config_base();
        raw.sample_rate = rate;
        raw.channels = 2;
        let config =
            unsafe { super::config(&raw) }.unwrap_or_else(|| panic!("rate {rate} rejected"));
        assert_eq!(config.timing.sample_rate(), rate);
    }
    for rate in [32_000, 352_800, 384_000, 22_050] {
        let mut raw = config_base();
        raw.sample_rate = rate;
        assert!(unsafe { super::config(&raw) }.is_none(), "rate {rate}");
    }
}

#[test]
fn packet_time_and_bit_depth_validation() {
    for ptime in SUPPORTED_PACKET_TIMES_US {
        let mut v2 = auto_config(2, 48_000, ptime, 0);
        v2.base.default_dest_ip = IP.octets();
        let config = unsafe { super::config((&v2).cast()) }.unwrap();
        assert_eq!(config.timing.packet_time_us(), ptime);
    }
    // The 4 ms row is the only non-1 ms packet time left.
    let mut slow = auto_config(2, 48_000, 4_000, 0);
    slow.base.default_dest_ip = IP.octets();
    let config = unsafe { super::config((&slow).cast()) }.unwrap();
    assert_eq!(config.timing.samples_per_packet(), 192);
    // Unsupported packet times are rejected at the boundary.
    for ptime in [125u32, 250, 333, 500, 2_000] {
        let mut removed = auto_config(2, 48_000, ptime, 0);
        removed.base.default_dest_ip = IP.octets();
        assert!(unsafe { super::config((&removed).cast()) }.is_none(), "{ptime} us");
    }
    // Explicit frames-per-packet must agree with the Table 2 sample count.
    let mut frames = auto_config(2, 48_000, 1_000, 0);
    frames.base.default_dest_ip = IP.octets();
    frames.frames_per_packet = 48;
    assert!(unsafe { super::config((&frames).cast()) }.is_some());
    frames.frames_per_packet = 44;
    assert!(unsafe { super::config((&frames).cast()) }.is_none());
    let mut slow = auto_config(2, 48_000, 4_000, 0);
    slow.base.default_dest_ip = IP.octets();
    slow.frames_per_packet = 192;
    assert!(unsafe { super::config((&slow).cast()) }.is_some());
    let mut unsupported = auto_config(2, 48_000, 300, 0);
    unsupported.base.default_dest_ip = IP.octets();
    assert!(unsafe { super::config((&unsupported).cast()) }.is_none());
    let mut odd = auto_config(2, 48_000, 1_000, 0);
    odd.base.default_port = 5005;
    odd.base.default_dest_ip = IP.octets();
    assert!(unsafe { super::config((&odd).cast()) }.is_none());
    let mut l16 = auto_config(2, 48_000, 1_000, 1);
    l16.base.default_dest_ip = IP.octets();
    let config = unsafe { super::config((&l16).cast()) }.unwrap();
    assert_eq!(config.encoding, Encoding::L16);
    assert_eq!(config.pacing, Pacing::LowLatency);
    let mut bad_depth = auto_config(2, 48_000, 1_000, 2);
    bad_depth.base.default_dest_ip = IP.octets();
    assert!(unsafe { super::config((&bad_depth).cast()) }.is_none());
    // reserved[0] selects the pacing profile; 1 is the standard timer.
    let mut standard = auto_config(2, 48_000, 1_000, 0);
    standard.base.default_dest_ip = IP.octets();
    standard.reserved = [1, 0, 0, 0, 0, 0, 0];
    let config = unsafe { super::config((&standard).cast()) }.unwrap();
    assert_eq!(config.pacing, Pacing::Standard);
    // Every other reserved byte still has to be zero.
    let mut reserved = auto_config(2, 48_000, 1_000, 0);
    reserved.base.default_dest_ip = IP.octets();
    reserved.reserved = [0, 1, 0, 0, 0, 0, 0];
    assert!(unsafe { super::config((&reserved).cast()) }.is_none());
    // An unknown pacing byte is rejected instead of silently spinning.
    let mut unknown = auto_config(2, 48_000, 1_000, 0);
    unknown.base.default_dest_ip = IP.octets();
    unknown.reserved = [2, 0, 0, 0, 0, 0, 0];
    assert!(unsafe { super::config((&unknown).cast()) }.is_none());
    // The two trailing bytes of the original layout are reserved as well.
    let mut trailing = auto_config(2, 48_000, 1_000, 0);
    trailing.base.default_dest_ip = IP.octets();
    trailing.base.reserved = [1, 0];
    assert!(unsafe { super::config((&trailing).cast()) }.is_none());
}

fn auto_config(channels: u32, rate: u32, ptime: u32, depth: u8) -> ConfigV2 {
    let mut v2 = ConfigV2 {
        packet_time_us: ptime,
        bit_depth: depth,
        ..ConfigV2::default()
    };
    v2.base.struct_size = mem::size_of::<ConfigV2>() as u32;
    v2.base.channels = channels;
    v2.base.sample_rate = rate;
    v2.base.ptp_interface_ip = IP.octets();
    v2.base.ptp_master_ip = IP.octets();
    v2.base.ptp_domain = 19;
    v2.base.default_port = 5004;
    v2.base.default_ttl = 32;
    v2.base.default_dest_ip = [0; 4];
    v2.base.default_src_interface_ip = IP.octets();
    v2
}

fn mode_config(channels: u32, rate: u32, ptime: u32, depth: u8) -> ConfigV2 {
    auto_config(channels, rate, ptime, depth)
}

fn flows_of(config: &Config) -> Vec<u16> {
    config.flows.iter().map(|flow| flow.channels as u16).collect()
}

fn payload_per_flow(config: &Config) -> Vec<usize> {
    let samples = config.timing.samples_per_packet() as usize;
    let bytes = config.encoding.bytes();
    config
        .flows
        .iter()
        .map(|flow| samples * flow.channels * bytes)
        .collect()
}

#[test]
fn standard_mode_keeps_eight_channel_flows_and_mtu_checks() {
    // 48 kHz / 1 ms / 16ch / L24: 2 x 8ch (1152 B each), shared port 5004.
    let config = unsafe { super::config((&mode_config(16, 48_000, 1_000, 0)).cast()) }.unwrap();
    assert_eq!(flows_of(&config), [8, 8]);
    assert_eq!(payload_per_flow(&config), [1152, 1152]);
    assert!(config.flows.iter().all(|flow| flow.destination.port() == 5004));
    assert_eq!(
        config.flows.iter().map(|f| f.channels).collect::<Vec<_>>(),
        [8, 8]
    );
    assert!(
        config
            .flows
            .iter()
            .all(|flow| flow.destination.port() == 5004)
    );
    assert_eq!(
        config
            .flows
            .iter()
            .map(|f| *f.destination.ip())
            .collect::<Vec<_>>(),
        [Ipv4Addr::new(239, 69, 0, 1), Ipv4Addr::new(239, 69, 0, 2)]
    );

    // 48 kHz / 1 ms / 16ch / L16: 16 x 48 x 2 = 1536 B, still 2 x 8ch (768 B).
    let config = unsafe { super::config((&mode_config(16, 48_000, 1_000, 1)).cast()) }.unwrap();
    assert_eq!(flows_of(&config), [8, 8]);
    assert_eq!(payload_per_flow(&config), [768, 768]);

    // 48 kHz / 4 ms / 16ch / L24: 192-frame packets, fit=2, so 8 flows of 2ch.
    let config = unsafe { super::config((&mode_config(16, 48_000, 4_000, 0)).cast()) }.unwrap();
    assert_eq!(flows_of(&config), [2; 8]);
    assert_eq!(payload_per_flow(&config), [1152; 8]);
    // 48 kHz / 4 ms / 64ch / L24 would need 32 flows (> 8); reject.
    assert!(unsafe { super::config((&mode_config(64, 48_000, 4_000, 0)).cast()) }.is_none());

    // 64ch / 48k/1ms / L24: fit=10 but the AES67 profile caps 8 -> 8 x 8ch.
    let config = unsafe { super::config((&mode_config(64, 48_000, 1_000, 0)).cast()) }.unwrap();
    assert_eq!(flows_of(&config), [8; 8]);
    assert_eq!(payload_per_flow(&config), [1152; 8]);
}



#[test]
fn sixty_four_channels_map_to_eight_eight_channel_flows() {
    let mut v2 = auto_config(64, 48_000, 1_000, 0);
    v2.base.default_src_interface_ip = IP.octets();
    let config = unsafe { super::config((&v2).cast()) }.unwrap();
    assert_eq!(config.flows.len(), 8);
    assert!(config.flows.iter().all(|flow| flow.channels == 8));
    assert!(
        config
            .flows
            .iter()
            .all(|flow| flow.destination.port() == 5004)
    );
}

fn flow_row(dest: [u8; 4], port: u16, offset: u32) -> FlowV1 {
    FlowV1 {
        dest_ip: dest,
        src_interface_ip: IP.octets(),
        port,
        ttl: 32,
        channels: 4,
        channel_offset: offset,
        ..FlowV1::default()
    }
}

#[test]
fn explicit_flow_ports_must_be_even() {
    let rows = [
        flow_row([239, 1, 0, 1], 5004, 0),
        flow_row([239, 1, 0, 2], 5004, 4),
    ];
    let mut v2 = auto_config(8, 48_000, 1_000, 0);
    v2.base.flow_count = 2;
    v2.base.flows = rows.as_ptr();
    let config = unsafe { super::config((&v2).cast()) }.unwrap();
    assert_eq!(config.flows.len(), 2);
    assert!(
        config
            .flows
            .iter()
            .all(|flow| flow.destination.port() == 5004)
    );

    // Explicit rows may use another even port; only the RTP even/odd
    // convention is enforced.
    let divergent = [
        flow_row([239, 1, 0, 1], 5004, 0),
        flow_row([239, 1, 0, 2], 5006, 4),
    ];
    v2.base.flows = divergent.as_ptr();
    let config = unsafe { super::config((&v2).cast()) }.unwrap();
    assert_eq!(config.flows[1].destination.port(), 5006);

    let odd = [
        flow_row([239, 1, 0, 1], 5005, 0),
        flow_row([239, 1, 0, 2], 5004, 4),
    ];
    v2.base.flows = odd.as_ptr();
    assert!(unsafe { super::config((&v2).cast()) }.is_none());
}



#[test]
fn oversized_explicit_multi_flow_is_rejected() {
    // Multi mode caps each flow at 8 channels (AES67 media profile).
    let rows = [FlowV1 {
        dest_ip: [239, 1, 0, 1],
        src_interface_ip: IP.octets(),
        port: 5004,
        ttl: 32,
        channels: 9,
        channel_offset: 0,
        ..FlowV1::default()
    }];
    let mut v2 = auto_config(9, 48_000, 1_000, 0);
    v2.base.flow_count = 1;
    v2.base.flows = rows.as_ptr();
    assert!(unsafe { super::config((&v2).cast()) }.is_none());

    // Explicit 11ch L24 at 1 ms exceeds the 1440-byte payload budget too
    // (1440 / 144 = 10 channels maximum).
    let rows = [FlowV1 {
        dest_ip: [239, 1, 0, 1],
        src_interface_ip: IP.octets(),
        port: 5004,
        ttl: 32,
        channels: 11,
        channel_offset: 0,
        ..FlowV1::default()
    }];
    let mut v2 = auto_config(11, 48_000, 1_000, 0);
    v2.base.flow_count = 1;
    v2.base.flows = rows.as_ptr();
    assert!(unsafe { super::config((&v2).cast()) }.is_none());
}

#[cfg(windows)]
#[test]
fn windows_product_dll_exports_and_loads() {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(path: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    let Some(path) = std::env::var_os("NSP_AES67_TEST_DLL") else {
        eprintln!("Set NSP_AES67_TEST_DLL to run the product load smoke test");
        return;
    };
    let path = std::fs::canonicalize(path).unwrap();
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let module = LoadLibraryW(path.as_ptr());
        assert!(!module.is_null(), "{}", std::io::Error::last_os_error());
        let symbol = |name: &CStr| {
            let symbol = GetProcAddress(module, name.as_ptr());
            assert!(!symbol.is_null(), "missing {name:?}");
            symbol
        };
        let create: unsafe extern "C" fn(*mut *mut Session) -> i32 =
            mem::transmute(symbol(c"nsp_aes67_create"));
        let close: unsafe extern "C" fn(*mut Session, u32) -> i32 =
            mem::transmute(symbol(c"nsp_aes67_close"));
        for name in [
            c"nsp_aes67_configure",
            c"nsp_aes67_start",
            c"nsp_aes67_start_cancellable",
            c"nsp_aes67_stop",
            c"nsp_aes67_poll_lifecycle_event",
            c"nsp_aes67_counters",
            c"nsp_aes67_ptp_status",
            c"nsp_aes67_sdp",
            c"nsp_aes67_submit_leased",
        ] {
            symbol(name);
        }
        let mut handle = ptr::null_mut();
        assert_eq!(create(&mut handle), 0);
        assert_eq!(close(handle, 1000), 0);
        assert_ne!(FreeLibrary(module), 0);
    }
}

#[test]
fn appended_abi_revision_is_reserved_and_reports_slave_only() {
    assert_eq!(mem::size_of::<ConfigV3>(), 160);
    let mut v3 = ConfigV3 {
        ..ConfigV3::default()
    };
    v3.base = auto_config(2, 48_000, 1_000, 0);
    v3.base.base.struct_size = mem::size_of::<ConfigV3>() as u32;
    // Zeroed bytes mean the pre-existing slave behavior: accepted.
    let config = unsafe { super::config(v3.cast()) }.unwrap();
    assert_eq!(config.ptp.domain, 19);
    // Any non-zero reserved byte is an old GM/auto/local caller: rejected.
    v3.reserved = [1; 16];
    assert!(unsafe { super::config(v3.cast()) }.is_none());
}
