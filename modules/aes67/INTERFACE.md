# AES67 sender interface

The Rust module builds `build/nsp-product/runtime/release/nsp_aes67.dll`.
The Zig scheduler loads it for an AES67 playback session. The module owns the
ring, packet timing, PTPv2 follower, RTP sender, SAP/SDP and network cleanup.

See [playback settings](../../docs/aes67-output.md) and the
[C ABI](nsp_aes67.h) for configuration and structure layouts.

## Host contract

1. Create a handle with `nsp_aes67_create`. Configure it before startup.
   The DLL copies the flow definitions and labels during configuration.
2. Call `nsp_aes67_start_cancellable` and check the `STARTED` event before
   binding the output pool. Startup requires PTP lock. The callback runs on
   the starting thread and returns nonzero to cancel. Never call back into
   the session from it. The original `nsp_aes67_start` remains available
   for older callers.
3. Submit interleaved float32 PCM through `nsp_aes67_submit_leased`.
   On success the DLL releases the lease once before returning. A negative
   result leaves the lease with the caller. On `QUEUE_FULL`, the sender
   counts dropped frames and the Zig adapter returns the lease once so the
   writer can deliver the next block. Other errors propagate to the writer.
4. Poll `nsp_aes67_poll_lifecycle_event` for operational events.
   Treat `SENDER_EXITED` as a failed session. The module handles clock loss.
5. Finish the bound writer before stopping the sender. Check `STOP_COMPLETE`
   and unload the DLL only after `nsp_aes67_close` succeeds. A join timeout
   leaves the handle live for a retry.

## Cancellation and shutdown

The managed launcher passes the host a 50-second ready deadline. The host
reserves the last five seconds for cleanup and checks for cancellation while
waiting for PTP and before activating capture. This margin does not bound
how long a native join can take. On `NSP_AES67_CANCELLED`, follow the same
stop and close sequence as for a startup timeout. Keep the writer, callback
context and DLL alive until the writer has retired.
