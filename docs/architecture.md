# Product architecture

FSA owns the user session and spatial-mode arbitration. The Zig scheduler
coordinates startup, capture, rendering and shutdown. The web management
panel reads and saves versioned playback JSON through the independent Zig
web host. FSA controls when a session starts or stops.

Each output has its own draft in the editor. Session startup uses shared
settings and the selected output. The AES67 adapter resolves inherited flow
settings when validating and starting that session.

Native spatial capture forwards object PCM and metadata through the Rust
receiver. Optional MFT decoding provides an additional spatial source.
Optional PCM capture and upmix feed the product pipeline. Croksor coordinates
input handoff, rendering, DSP and output. ROAR 1.1 with the NSP patch provides
OLR. LIRA is a candidate renderer. ASIO, stereo WASAPI for LSAC and
[AES67](aes67-output.md) run for the playback session. Inferno AoIP uses
a resident host.

The Python telemetry service and Zig web host run separately from audio
processing. See the [runtime validation notes](runtime-details.md) and
[performance measurements](../README.md#performance-reference).


Session startup first initializes a temporary shared audio client for the target
endpoint, then checks its audio host. Capture layout refresh and native Hook
validation precede activation. The existing HT format-stability wait and active
format readback remain part of startup.

Recovery verifies the old session under the current controller's owner lease.
A replacement manager is not treated as an old process that must exit. An
orphan may be retired without claiming that the original endpoint snapshot was
restored. Locked tray interaction requests stop/verification and allows a later
start after cleanup. See the [user guide](user-guide.md) and
[developer contracts](development.md).
