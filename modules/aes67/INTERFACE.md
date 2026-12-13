# AES67 module C ABI

The session-scoped Windows DLL is `nsp_aes67.dll`. The DLL owns PTP, RTP, optional SAP, the clocks, the PCM ring and its worker thread. The host supplies validated playback settings, submits PCM and handles lifecycle events. The public header is [nsp_aes67.h](nsp_aes67.h).

## Configuration

Create with `nsp_aes67_create(&session)` and configure before starting. `configure` copies the configuration, flows and labels, so the caller may release its buffers afterwards.

### Struct sizes

Pass `struct_size = sizeof(NspAes67Config)` (160 bytes). Two shorter prefixes are accepted for older callers:

- **160 bytes** (revision 3): current layout.
- **144 bytes** (revision 2): the missing packet-time field defaults to 1 ms.
- **120 bytes** (revision 1): defaults to 48 kHz, L24, 1 ms, port 5004, SAP group 224.2.127.254 and PTP follower.

Byte 0 of the revision-2 reserved block selects the pacing profile: `0` spins on QPC through the whole packet interval (low-latency default: p99 wake lateness stays far below one packet time, at the cost of one pinned core that the output session's flows share), `1` waits on the high-resolution timer only (standard profile: lowest CPU, wake lateness follows the OS timer granularity, about 0.5 ms typical and 1.2 ms p99 on Windows). An unknown value is rejected. Every other reserved byte in revisions 1-3 must be zero. A non-zero byte marks a caller that still expects a removed feature, so `configure` rejects the configuration.

### Stream settings

- **Sampling rate**: 48 kHz only. The renderer path does not resample; zero selects 48000 and any other rate is rejected.
- **Packet time**: 1000 or 4000 microseconds; zero selects 1000. 1 ms is 48 samples and 4 ms is 192 samples at 48 kHz. 1 ms is the low-latency default; 4 ms is for sinks that cannot hold a 1 ms packet, and the packet itself is 4 ms, so it cannot meet the ~1.7 ms average latency target. RTP timestamps advance by exactly samples-per-packet on every packet.
- **Encoding**: `bit_depth` 0 = L24, 1 = L16; both big-endian two's complement (RFC 3551 4.5.11, RFC 3190 clause 4). The default is L24. At 4 ms L24 a flow carries at most 2 channels (1440-byte budget), so 16 channels need 8 flows.
- **Payload budget**: every RTP datagram is checked against the 1440-byte AES67 payload maximum (AES67-2023 sec 6.3).
- **Flow layout**: at most 8 channels per flow (AES67 media profile), so 16ch = 2 x 8ch and 64ch = 8 x 8ch. A split that needs more than 8 flows or overflows a flow is rejected. With `flow_count=0` the plan and destinations are derived from `default_dest_ip` plus the flow index, one unique class-D group per flow; explicit rows are used verbatim.
- **Ports**: derived multicast flows share RTP port 5004 and differ by group; explicit rows may name another even port for migration or lab use, while the web editor requires the base port. Unicast flows derive an even port from the session base port: flow k uses base + 2k (the odd neighbour is RTCP), so base 5004 gives 5004, 5006, 5008... without a NIC requirement. Legacy FLP01 ports 5010/5012 must move to this rule.
- **Channels and labels**: `channels` is 1-256. Optional `channel_labels` points to `channels` NUL-terminated UTF-8 strings; NULL selects numbered labels. A NULL `session_name` selects "NativeSpatial Pipe AES67". Flow spans are zero-based and must cover the layout once. Every destination and effective SSRC must be unique; two multicast flows may never share a group (AES67 6.1.3).
- **SSRC**: a zero `ssrc_base` selects a random per-session base (RFC 3550 5.1); flow k uses base + k unless the row sets its own. RTP sequence numbers start at 0 per flow and stay continuous except for signalled pacing gaps.
- **Ring and prebuffer**: capacity is 8-1024 ms and prebuffer is at most 1000 ms or the capacity. A zero capacity selects 100 ms; a zero prebuffer selects 10 ms or the capacity, whichever is smaller. The prebuffer gates silence versus real audio, and the Windows scheduler passes one whole 10 ms host block (480 frames) so a block is never split. After the gate opens, consumption is held for four more slots: the pacer drains one packet per slot while the producer delivers a block every ten slots, so the working level is 192-672 frames and the send path carries a fixed 4 ms cushion. That hold is hard-coded, always on and not user-tunable. A steady 10 ms block fills at most one block and the pacer drains it; the ring never drops on block arrival. Capacity is the only bound: only a producer jump larger than the whole ring re-anchors, and a producer that outruns capacity is rejected (the caller sees a full queue) instead of silently discarding pending audio. Audio is interleaved float32. A non-null `channel_map` lists zero-based source indices and may repeat them. Set `input_channels` to the interleaved source width, or zero when it equals `channels`. The Windows scheduler passes a 30 ms ring and a 480-frame prebuffer regardless of ptime; direct ABI callers may set both.
- **Media clock**: the send grid is the PTP media clock, and the drain follows the host sample clock through a level servo: the ring level is sampled once per send slot, averaged over 500 slots (fifty whole 480-frame host blocks, which cancels the block sawtooth) and turned into a drain correction of at most +-200 ppm, held constant between windows and applied as a fractional read position. At zero correction the drain is byte-identical to the integer consume. The loop holds the working level on the 192-672 frame band; it is inert at 4 ms ptime, where a host block spans two and a half slots. Each packet also leaves up to 2 ms before its grid instant (one slot at 4 ms ptime): the RTP timestamp carries the sample position, so the lead costs no playout latency and only absorbs wake-up lateness.
- **Payload type and source filter**: explicit flows may set `payload_type` 96-127, or zero for the 96 default. `source_filter` emits an RFC 4570 filter for multicast using the actual egress address; `default_source_filter` applies to generated flows (the scheduler default is on, matching the reference daemon).
- **Timestamping**: 0/1/2 select auto/software/hardware. Software samples the Windows monotonic QPC timebase at UDP boundaries; hardware returns `TIMESTAMP_UNAVAILABLE`; auto selects software when hardware is unavailable.
- **PTP domain and sockets**: `ptp_domain` is 0-127. A non-zero eight-octet GM identity pins the grandmaster to follow. An all-zero multicast address selects 224.0.1.129 and zero event/general ports select 319/320. A non-zero master IP selects unicast slave mode; local event/general ports may stay zero (ephemeral) or name explicit loopback test ports.
- **PTP role**: follower only. The announce deadline is max(6 s, five times the qualified GM's advertised interval, clamped to 125 ms-8 s).
- **Lock timeouts**: a zero `lock_timeout_ms` selects 8000 ms. `loss_timeout_ms` remains accepted for compatibility.
- **SAP**: `sap=1` enables RFC 2974 announcements. The group defaults to 224.2.127.254:9875 (global scope) and is configurable (for example 239.255.255.255 on the N150 deployment). `sap_interval_ms` defaults to 30000 and accepts 1000-300000; each repeat adds the RFC 2974 random offset. The message-id hash is a CRC-16 of the announced SDP, so any description change yields a new identity. SAP uses IP TTL 255 and deletions are repeated three times. Announcements continue during PTP holdover while RTP flows, and stop only when RTP pauses or the session stops.
- **QoS**: RTP sockets are marked AF41 (DSCP 34) and PTP sockets EF (DSCP 46) per AES67-2023 sec 6.2 Table 1. Marking is best effort through IP_TOS.

### Reserved fields

The 16 bytes added by revision 3 are reserved: they held PTP topology, BMCA and GM dataset fields. A non-zero byte there means a caller that still expects a local grandmaster, which this DLL does not provide. The two trailing bytes of revision 1, which used to select the extension flow mode and ST 2022-7, are reserved in the same way.

## Lifecycle and diagnostics

Serialize management calls on each handle. `nsp_aes67_submit` may run concurrently with start, stop and event polling. Quiesce and unbind all callbacks before closing. A successful close destroys the handle; if close times out, the handle stays valid for a retry. All functions return zero on success except event polling and SDP retrieval.

| Interface result | Meaning |
| --- | --- |
| start returns 0 | Worker reached PTP lock. A STARTED event is available. |
| start returns negative | Startup failed. Codes distinguish invalid state, socket I/O, unavailable timestamp backend and lock timeout. |
| poll returns 1 | A lifecycle event was copied to the output. |
| poll returns 0 | No pending event. |
| PTP_LOST | PTP lock was lost. Without `NSP_AES67_HOLDOVER_MS` (the default) RTP stops and the SAP announcement is withdrawn in the same step, so nothing is transmitted without a media clock. With holdover enabled RTP continues on the last accepted fit for that window and the SAP announcement is left to age out instead of being refreshed; when the window expires RTP pauses and the announcement is withdrawn. The event is not by itself proof that RTP has already stopped. |
| SENDER_EXITED | An active worker stopped unexpectedly. Inspect its code and detail. |
| stop returns 0 | On a running or finished worker, stop joined it, released its resources and queued STOP_COMPLETE. |
| stop/close returns JOIN_TIMEOUT | Worker has not joined. Keep the handle alive and retry. |

Counters are diagnostic and scoped to the current or last start. `dropped` and `late` count frames; the other counters count RTP flow datagrams or their bytes. Counters include the actual timestamp mode, fit offset, rate and RMS, and stay 80 bytes for ABI stability. Two EXTENSION exports extend the snapshot without changing it:

- `nsp_aes67_ptp_status`: mode (always follower), role, source, domain, `time_traceable`, `ptp_timescale`, `gm_identity`, a stable reason tag and the role-transition count.
- `nsp_aes67_ring_stats`: re-anchors, queued frames and capacity (32 bytes).

The Windows scheduler reads these once at the end of a session and logs the summary, ring, blocks and PTP lines described in [docs/aes67-output.md](../../docs/aes67-output.md). Retrieve one SDP document per zero-based flow with `nsp_aes67_sdp` while a media clock exists (locked or holdover). A NULL buffer with capacity 0 queries the required size, including the terminating NUL.

Known limitation: the submit path serializes producer blocks on an audio mutex; the ring is not a lock-free SPSC queue. The critical section is one bounded copy and is released before `release_fn` runs. A lock-free ring is future work; the end-of-session `AES67 blocks` line reports late blocks and the gap range, which is where contention would show.

## Native pool callback

Register `nsp_aes67_submit_leased` directly as the pool-output callback and pass the handle as its context. Its parameter order and C calling convention match Zig `publishPool`. The source buffer must contain `frames * channels` floats and remain readable during the call. A return of 0 transfers ownership and the module calls `release_fn(token)` exactly once, synchronously after copying into its ring or accounting for dropped or late frames. A negative return leaves ownership with the producer. The module retains neither the PCM pointer nor the lease token. Use monotonic host frame indices within one start.

## Clocking

RTP timestamps are the absolute PTP-epoch media-clock sample position modulo 2^32 (`mediaclk:direct=0`). For 48 kHz / 1 ms, packet k carries timestamp `samples_per_packet * k`. A late wake sends the oldest retained slots first, one packet and one PCM slice per flow per slot. The catch-up budget is fixed at 2 ms of audio: divided by the ptime and clamped to at most 2 slots, so a wake sends at most two 1 ms slots (or one 4 ms slot). If more slots are due, the oldest excess is discarded and the RTP sequence/timestamp jump by the same number of slots. Before prebuffer completes and during underrun, each missing slice is zero-filled.

The RTP marker bit is always zero. AES67 assigns it no meaning for these payloads (RFC 3550 5.3), and the Merging RAVENNA LKM compares RTP byte 1 literally against the payload type, so an M=1 packet would be dropped as a payload-type error.

The Windows worker requests MMCSS Pro Audio priority. At 1 ms ptime it spins the whole packet period on QPC and never arms the waitable timer: a relative waitable timer is rounded up by the ~0.5 ms system tick, which is larger than the slot. The timer stays parked for the whole session, which costs roughly one core. At 4 ms it keeps the coarser path: a high-resolution waitable timer followed by a QPC spin whose budget is one eighth of the packet period (capped at 0.5 ms). The worker releases timer and MMCSS resources when it exits.

The Windows sender does not integrate a PHC. Software and auto timestamping use QPC at the socket boundaries; explicit hardware reports `TIMESTAMP_UNAVAILABLE` at start. Intel I225/I226 supports IEEE 1588 only with its Linux drivers (vendor statement), so a Windows hardware-timestamp path needs a different NIC or a vendor stack. Hardware timestamping for the follower remains NOT_RUN.

The follower uses two-step PTPv2 end-to-end Delay_Req exchanges over IPv4. It follows the master the runtime selects: a new master is accepted only after three consecutive Announces of its own, so two announcers cannot make the stream flap; the current master stays until its announces time out (max(6 s, five advertised intervals)) or the fit goes stale. It accepts `ptpTimescale=1` Announce messages only. A `ptpTimescale=0` (ARB) master is rejected (`arb_timescale_unsupported`): its epoch is an arbitrary anchor, which the AES67 SDP cannot express, so accepting it would make the sender advertise `ts-refclk` plus `mediaclk:direct=0` for a media clock it does not have. `time_traceable` comes from the TIME_TRACEABLE flag (0x0010) or a traceable clockClass, never from `ptpTimescale`. A clock fit needs eight exchanges spanning at least 750 ms and a rate up to +/-500 ppm; phase residual RMS is limited to 2 ms with software timestamps or 250 us with hardware. Explicit `lock_timeout_ms` values must be 100-120000 ms.

The sender never announces and has no grandmaster engine or BMCA. Multicast TTL 16 and DSCP EF match the validated board profile. TTL is a deployment choice: RFC 1112 sec 6.1 only defaults an unspecified multicast TTL to 1, and RFC 5771 sec 5 places 224.0.1.129 in the Internetwork Control Block.

Losing the media clock stops the stream: RTP pauses and the SAP announcement is withdrawn in the same step, so the sender never transmits without a PTP-locked clock. `NSP_AES67_HOLDOVER_MS` is the opt-in exception: `0` (default) disables holdover, `1000`-`3000` keeps RTP on the last accepted fit for that window to ride out a short reference hiccup. During an enabled holdover window the announcement is not refreshed (the stream is free-running, so renewing the clock reference would claim a lock the sender does not have) and it ages out per RFC 2974; when the window expires RTP pauses and the announcement is withdrawn. On recovery the sender re-anchors on the new fit and changes the content-derived SDP version; because the CRC-16 hash changes, the previous session is withdrawn through SAP once (RFC 2974 section 3.2) and the new one is announced.

Set `NSP_AES67_PTP_DIAGNOSTICS=1` to write opt-in stderr snapshots once a second and on lock, holdover and pause transitions. The pacing line reports rate, ptime, samples_per_packet, packetsSent, framesSent, due/caught-up/dropped slots, wake lateness, silent packets and PCM consumption, and appends `pacing=` (lowLatency/standard) at the end. Diagnostics are off unless the variable is set: with it unset the sender does no PCM accounting, formats nothing and writes nothing to stderr, and the only per-packet work left is the counters the status API already reports (a few increments, one division and one histogram bin per packet, about 0.002% of a core at 1000 packets per second).

One SDP document is available per active flow. The serialized order is `v=`, `o=`, `s=`, `c=`, `t=`, then `m=` with `a=rtpmap` (L16 or L24), `a=sendonly`, `a=ptime` (milliseconds), `a=source-filter`, `a=sync-time:0` and `a=framecount`. Once locked it adds `a=clock-domain:PTPv2 <domain>`, `a=ts-refclk:ptp=IEEE1588-2008:<uppercase GMID>:<domain>` and `a=mediaclk:direct=0`; before the first lock no clock reference is emitted. `a=sync-time` and `a=framecount` are RAVENNA conventions, `a=clock-domain` is an ST 2110 convention, and AES67 itself requires `ptime`, `ts-refclk` and `mediaclk`. Lock, holdover, unlock and grandmaster change all change the rendered SDP, so the content-derived version changes and the previous SAP session is withdrawn and the new one announced instead of leaving a stale sink until the implicit timeout. No SDP exists before the first media clock (no lock yet); during holdover the last valid SDP remains available.

## Windows build and artifact path

Build.ps1 uses Rust 1.97.1 x86_64-pc-windows-gnullvm and LLVM-MinGW. The default target is `build/nsp-product/runtime`; the DLL is at `release/nsp_aes67.dll` beneath that target. With repo-relative tooling, the script defaults to `work/rust/cargo`, `work/rust/rustup` and `work/rust-bootstrap/llvm-fast/llvm-mingw-20261006-ucrt-x86_64/bin`.

The pinned Windows cross toolchain is installed by `tools/ci/Prepare-Windows.ps1` under the checkout's `work/` directory (never a machine-specific path). The same layout is used for a local run:

~~~powershell
# Run from the repository root after tools/ci/Prepare-Windows.ps1 has provisioned work/.
$llvm = "$PWD/work/rust-bootstrap/llvm-fast/llvm-mingw-20261006-ucrt-x86_64/bin"
$env:CARGO_HOME = "$PWD/work/rust/cargo"
$env:RUSTUP_HOME = "$PWD/work/rust/rustup"
$env:PATH = "$env:CARGO_HOME/bin;$llvm;$env:PATH"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = 'x86_64-w64-mingw32-clang'
$env:TEMP = $PWD.Path
$env:TMP = $env:TEMP
$env:TMPDIR = $env:TEMP
cargo +1.97.1-x86_64-pc-windows-gnullvm test --offline --locked --manifest-path modules/aes67/Cargo.toml
powershell.exe -NoProfile -ExecutionPolicy Bypass -File modules/aes67/Build.ps1 -TargetDirectory modules/aes67/target/product -LlvmBin $llvm
~~~

The optional `NSP_AES67_TEST_LOCK_TIMEOUT_MS` environment variable sets the loopback fixture's acquire and reacquire deadlines. `NSP_AES67_TEST_DLL` selects the product DLL for the Windows DLL-loading smoke test. Without a DLL path, the remaining Rust tests run directly against the ABI implementation.
