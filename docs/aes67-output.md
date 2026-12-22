# AES67 network audio output

AES67 is a session-scoped output backend. The module owns the PCM ring, PTP follower, media clock, RTP/L16/L24 packetization, sender thread and network resources. NSP supplies the validated playback configuration, connects the rendered audio pool and handles lifecycle results. Rendering, DSP and layout selection stay in the existing native pipeline.

## Standards baseline

| Tier | Item | Status |
| --- | --- | --- |
| Tier 0 | PTP follower + media clock + absolute RTP timestamps + ts-refclk/mediaclk | Supported |
| Tier 0 | 48 kHz, L16 + L24, 1 ms, 1-8 channels per flow, 1440-byte payload check | Supported |
| Tier 0 | Unique multicast group per flow, shared RTP port 5004, PTP gating | Supported |
| Tier 0 | SDP over the ABI, RFC 2974 SAP (CRC-16 id, TTL 255, 30 s interval, deletion x3) | Supported |
| Tier 0 | DSCP AF41 for media, EF for PTP, bounded catch-up | Supported |
| Tier 0 | 16-channel layout as 2 x 8ch | Supported; 16 channels is the product maximum |
| Tier 1 | 4 ms packet time | Supported; the 1440-byte budget lowers the channels per flow |
| Tier 1 | HTTP/RTSP SDP service, mDNS advertisement/browse | Not implemented |
| Tier 2 | 44.1-192 kHz, RTCP, ST 2022-7 | Not implemented |
| Receiver | IGMP join/leave, jitter buffer, L16/L24 receive, 16-channel aggregation | Outside this sender (TSPI / aoip-aes67) |

AES67 requires 48 kHz and the 1 ms packet profile; this sender also offers the optional 4 ms row.

## Configuration

Select AES67 in the playback configuration panel or set `outputBackend` to `"aes67"`. `sourcePolicy` selects the source: `"fixed"` uses `sourceStream`, `"unified"` uses the unified ROAR pipeline. The AES67 media rate is fixed at 48 kHz: the renderer feeds 48 kHz PCM and does not resample, so the scheduler rejects any other AES67 rate.

    {
      "outputBackend": "aes67",
      "bridgeDll": "C:/path/to/nsp_croksor.dll",
      "outputLayout": "7.1.4",
      "sampleRate": 48000,
      "aes67": {
        "name": "NSP-Studio",
        "ptimeUs": 1000,
        "pacing": "lowLatency",
        "codec": "L24",
        "groupBase": "239.69.0.1",
        "payloadType": 96,
        "srcInterfaceIp": "192.0.2.1",
        "ptp": {"domain": 0, "lockTimeoutMs": 5000},
        "sourceFilter": true,
        "sapAddress": "",
        "sapIntervalMs": 30000
      }
    }

The playback schema and the 12-channel and 16-channel examples under `modules/zig-scheduler` show every setting.

The web settings page separates deployment decisions from tuning. The basic panel keeps the device name, the source-interface binding and the start multicast group (flow 1 destination and port). The collapsible advanced panel holds packet time, payload type, SAP group/interval, the PTP block and a per-flow editor (destination, port, payload type). The protocol-fixed parameters (48 kHz, L24 default, multicast TTL 32, automatic SSRC, software timestamping) are shown as a read-only note and are not configurable. Changing the packet time re-plans flow widths and keeps explicit per-flow overrides. A save that fails validation opens the advanced section and focuses the first invalid field.

Fields:

- `name`: optional device/session name (printable ASCII, trimmed length at most 63). Omitted or blank derives `NSP-<COMPUTERNAME>` when the session opens. The name appears in the SDP `o=` username, `s=` and `i=` lines; spaces survive in `s=`/`i=` and fold to `-` in the `o=` token. CR/LF and other control characters are rejected.
- `ptimeUs`: 1000 or 4000. Default 1000. At 48 kHz that is 48 or 192 samples per packet. 4 ms is for sinks that cannot hold a 1 ms packet. The 1440-byte RTP payload budget bounds each flow: at 4 ms with L24 (192 samples x 3 bytes) a flow carries at most two channels, so a wider layout must be split into several flows or left to automatic planning from `groupBase`; an explicit flow over the budget is rejected with `InvalidAes67FlowChannels`.
- `pacing`: `"lowLatency"` (default) or `"standard"`. The pacer always sends on the packet grid; this setting only decides how the thread waits for the next deadline. `lowLatency` spins through the whole packet interval: wake lateness stays far below one packet time, at the cost of one pinned core per output session (all of the session's flows are sent from that one thread). `standard` waits on the high-resolution timer and spends no CPU spinning, but its wake lateness follows the OS timer granularity, so the receiver needs a larger playout buffer. The choice is applied at session start; the web settings page exposes it as a two-option picker in the advanced panel.
- `codec`: `"L16"` (2 bytes/sample) or `"L24"` (3 bytes/sample), both big-endian. Omitted selects L24.
- `flows`: each flow carries 1-8 channels (AES67 media profile). The 1440-byte RTP budget can lower that: at 4 ms, L24 fits only two channels per flow, so a 16-channel layout becomes eight flows.
- `groupBase` or explicit `flows`: derived multicast flows all use the base port and differ by group (flow k = base + k). Explicit file/ABI rows may name another even port for migration or lab use; the web editor keeps them on the base port. Unicast flows keep one destination and walk the port by two (base + 2k), because the odd neighbour is RTCP.
- `sapAddress`: empty selects RFC 2974 global scope 224.2.127.254:9875. `sapIntervalMs` is 1000-300000, default 30000.

Protocol-fixed values are not part of the configuration surface: 48 kHz media rate, multicast TTL 32, SSRC selected automatically (random per-session base + flow index) and software timestamping. The advertised grandmaster identity and the `a=ts-refclk` value always come from the locked PTP source.

### Latency

The ring is a safety buffer, not a latency target. The start gate opens on one whole host block (480 frames, 10 ms), never on a partial block, and consumption is then held for four slots. That hold is a deliberate, fixed 4 ms cushion: a steady 10 ms host block fills at most one block and the 1 ms pacer drains it, so starting 4 ms after the block lands leaves 192 frames in the ring at every block boundary. The working level is therefore 192-672 frames and the send path carries a constant 4 ms that jitter cannot eat, instead of running down to zero and depending on the next block arriving on time. The cushion is fixed, on for every session and not user-tunable; the ring never treats a block's arrival as backlog. Capacity (30 ms) is the only bound: only a producer jump larger than the whole ring re-anchors, late blocks are trimmed, and missing slices are zero-filled. A producer that outruns the capacity is rejected instead of silently discarding audio the pacer was about to send. There are no user-tunable latency knobs; `aes67.pacing` trades sender CPU against wake jitter, not the grid itself.

The send grid is the PTP media clock: every packet is timestamped and paced from the locked PTP fit, and each packet leaves up to 2 ms before its own grid instant. The RTP timestamp, not the send instant, carries the sample position, so the lead spends no playout latency; it only moves arrival earlier, which is the headroom a late wake-up would otherwise eat. The grid itself is untouched.

The host delivers PCM in 480-frame (10 ms) blocks. That block is not an extra queue: it is the capture/render unit. Its duration sets the age of the oldest sample in a completed block, so an acoustic end-to-end number that counts sample age includes up to 10 ms. The time from block completion to RTP wire is separate and is the figure comparable to a backend's transmit latency; with the four-slot cushion the packet for a slot leaves 4 ms after that slot's audio entered the ring, not another 10 ms. Always state which definition a latency number uses.

### Sample clock

The host's 48 kHz sample clock and the PTP reference are independent, so consuming a fixed packet per slot would let the ring level drift by the clock difference (tens of ppm). A slow servo closes that loop: it measures the ring level once per slot, averages it over 500 slots (fifty whole host blocks, so the block sawtooth cancels exactly), and moves the drain rate by up to +-200 ppm so the long-term consumption follows the host. The correction is held constant between windows and turns into a fractional read position on the ring, so the drain follows the clock without skipping or repeating a frame; at zero correction the drain is byte-identical to the plain integer consume. The loop holds the working level on the 192-672 frame band, i.e. the 4 ms cushion stays the operating point instead of drifting into under-runs (a 20 ppm offset fills the ring in about 13 minutes or drains the trough to zero in about 200 s without it).

The level can only be sampled once per send slot, so the window mean moves in steps of one packet rather than smoothly; the band is held within about one slot of the operating point. At 4 ms ptime a host block is two and a half slots, which is a different band: the servo is inert there and the ring behaves exactly as before.

### Compatibility

This schema is the first released definition of the AES67 block; there is no earlier published form to stay compatible with. The parser is strict: any key that is not listed above rejects the document. The top-level `sampleRate` is still a valid key, shared with the other output backends, and must be 48000 whenever the backend is AES67; the media rate itself is not configurable per AES67 block.

The old `aes67-diagnostics.json` and `aes67-sdp.txt` files are not written. Use the end-of-session log lines and the SDP carried by SAP.

## PTP behavior

The sender is a **PTP follower only**. AES67 permits a slave-only sender; ST 2110-30 conformance, which requires BMCA, is out of scope. The sender never announces and cannot become the master.

| Setting | Accepted values | Default | Meaning |
| --- | --- | --- | --- |
| `aes67.ptp.domain` | 0-127 | 0 | PTP domain to follow (AES67 Annex A Table A.1 default 0). |
| `aes67.ptp.lockTimeoutMs` | 100-120000 ms | 5000 ms | Startup/lock deadline. The session fails if no master locks within it. |

Timestamping is always software: QPC at the socket boundaries. No PHC is integrated and hardware timestamping is not offered; a configuration that requests it is rejected.

The follower keeps the current grandmaster while its announces arrive. A different grandmaster is followed only after three consecutive announces of its own; the current master is released after max(6 s, five of its advertised announce intervals) without an announce, or when the clock fit goes stale.

The SDP emits `a=clock-domain:PTPv2 <domain>`, `a=ts-refclk:ptp=IEEE1588-2008:<GMID>:<domain>` and `a=mediaclk:direct=0` once locked, and omits the clock reference before the first lock. A changed description changes the content-derived SDP version; the previous SAP session is withdrawn first (RFC 2974 section 3.2).

## Status and diagnostics

Counters and PTP status are exported through `nsp_aes67_counters`, `nsp_aes67_ptp_status` and `nsp_aes67_ring_stats`. The scheduler logs up to four lines at the end of a session (or on failure):

- `AES67 summary`: sent/silent/dropped/late packets, RTP bytes and lock state.
- `AES67 ring`: re-anchors (producer jumps larger than the ring), queued frames and ring capacity.
- `AES67 blocks`: producer blocks, blocks that arrived more than 1 ms late, and the minimum/maximum gap between blocks. `late=0` and a maximum gap near the 10 ms block period mean the one-packet cushion has headroom.
- `AES67 ptp`: role, source, domain, transitions and reason.

Packet captures remain the way to inspect individual announcements. The module does not run an HTTP/RTSP server; static SDP is available through the ABI.

## Pacing, QoS and packet format

RTP timestamps are absolute media-clock sample positions (`mediaclk:direct=0`) and advance by exactly the packet's sample count. A late wake sends the oldest retained slots first, one packet and one PCM slice per flow per slot. Catch-up is bounded to 2 ms of audio, so a wake sends at most two 1 ms slots (or one 4 ms slot); further excess is discarded and the sequence/timestamp jump by the same number of slots. Before prebuffer completes and during underrun, missing slices are zero-filled.

The Windows pacer sends at the exact grid deadline and only chooses how it waits for it. The `lowLatency` profile spins on QPC through the whole packet interval at 1 ms ptime (at 4 ms it arms the waitable timer and spins only the last eighth of the slot): a relative waitable timer rounds up and the spin absorbs that rounding. The `standard` profile arms the timer for the whole remaining interval and never spins. Either way the sender never waits for late audio; it sends silence and re-anchors instead.

Measured on the FLP01 sender (Windows 11, i5-14500HX, 1 ms ptime, 16 channels): `lowLatency` costs about 1.1 core with 50 us p99 wake lateness; `standard` costs about 0.22 core with 1.17 ms p99 lateness, and a step between them (timer plus a fixed 500 us bias) measured 0.42 core with 650 us p99. The ABI carries the choice in reserved byte 0 of the revision-2 configuration block (0 = lowLatency, 1 = standard); `nsp_aes67.h` and INTERFACE.md document it.

Diagnostics are opt-in: `NSP_AES67_PTP_DIAGNOSTICS=1` writes one `nsp_aes67 pacing` and one `nsp_aes67 ptp` line per second (plus transitions) to stderr. With the variable unset the sender does no PCM accounting and writes nothing to stderr; the only per-packet work that remains is the counters the status API reports anyway (a few increments, one division and one histogram bin per packet, about 0.002% of a core at 1000 packets per second). New diagnostic fields are always appended at the end of a line, so an existing parser keeps its field positions. Enabling diagnostics costs nothing measurable: 1.08 vs 1.10 core at 1 ms ptime and 16 channels.

The receiver side sees the difference as buffer requirement: a clean 2 ms playout buffer needs a deadline miss rate below one packet period, which the 1.25 ms p99 of `standard` cannot promise at 1 ms ptime. Keep `lowLatency` for 1 ms links and use `standard` when the receiver can hold 4 ms or when the sender CPU must stay low.

RTP sockets are marked AF41 (DSCP 34) and PTP sockets EF (DSCP 46) per AES67-2023 sec 6.2. The RTP marker bit is always zero: AES67 assigns it no meaning here, and the Merging RAVENNA LKM would read the byte as a wrong payload type. Payloads are L16/L24 big-endian; the 1440-byte RTP payload limit is checked before every send.

## Device identity and channel metadata in SDP

Every SDP carries the session name in three places:

```
o=NSP-Studio 15008987692570773568 1 IN IP4 192.0.2.1
s=NSP-Studio flow0
m=audio 5004 RTP/AVP 97
i=NSP-Studio flow0 IN/8
a=rtpmap:97 L24/48000/8
a=fmtp:97 channel-order=SMPTE2110.(71)
```

- `o=` username is a single ASCII token: printable characters are kept, spaces, non-ASCII and control characters become `-`, the token is capped at 64 characters and never empty.
- `i=` repeats the device name plus the flow index and channel count after the media line. It is free text (spaces allowed); control characters are dropped so a configured name cannot inject a new SDP line. RAVENNA tooling reads the media information line and the origin name, which is why both are emitted rather than only the private `a=comment` lines.
- `a=comment:channel-labels`, `a=comment:flow` and `a=comment:channel-offset` remain for diagnosis; they are private extensions and are not part of AES67.

`a=fmtp:<payload type> channel-order=SMPTE2110.(<groups>)` is emitted per media section when the flow's exact label sequence identifies a SMPTE ST 2110-30 grouping symbol:

| Flow labels (exact order) | channel-order |
| --- | --- |
| M or C | SMPTE2110.(M) |
| L,R or FL,FR | SMPTE2110.(ST) |
| L,R,C,LFE,Ls,Rs | SMPTE2110.(51) |
| L,R,C,LFE,Ls,Rs,Lrs,Rrs | SMPTE2110.(71) |
| standard group followed by 1-8 user channels | `<group>,U<nn>` (e.g. 5.1.2 -> 51,U02) |
| 1-8 channels without a standard group | `U<nn>` (e.g. 7.1.4 height flow -> U04) |
| anything else (no standard prefix, or more than eight channels) | omitted |

A wrong channel-order makes a receiver decode the wrong speakers, so the sender omits the attribute rather than guessing. NSP labels use `Ls/Rs` where ST 2110-30 says `Lss/Rss`; the sequences above match the project's label names.

## Host lifecycle and lease ownership

The native binding registers the DLL submit function directly with the existing native output pool. On acceptance the DLL copies PCM into its ring and synchronously releases the token once. If submit rejects the block, the pool writer releases it. The module retains neither the PCM pointer nor the lease.

The host waits for module startup to reach PTP lock before publishing session readiness. It polls lifecycle events and surfaces a sender exit as a session failure. Shutdown joins the writer before stopping or closing the backend. The module ABI is documented in modules/aes67/INTERFACE.md.

## Receiver and interop notes

This module is the sender side. The AES67 receiver (IGMP join/leave, jitter buffer, L16/L24 receive, 16-channel aggregation) is implemented outside this worktree. The reference daemon (bondagit aes67-linux-daemon + Merging LKM) accepts 48 kHz L16/L24 1 ms streams; its codec field maps to the same L16/L24 names, and a daemon sink is created from the sender SDP, not by hand. Interop with the N150 daemon must be verified with the T1-T13 matrix (real SDP sink creation, SAP discovery, marker isolation, 1 ms and 4 ms packet times, 16-channel split, multi-flow) before claiming native AES67 operation.
