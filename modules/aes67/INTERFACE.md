# AES67 sender interface

The Rust module builds `build/nsp-product/runtime/release/nsp_aes67.dll`.
The Zig scheduler loads it for an AES67 playback session. The module owns the
ring, packet timing, PTPv2 follower, RTP sender, SAP/SDP and network cleanup.

See [playback settings](../../docs/aes67-output.md) and the
[C ABI](nsp_aes67.h) for configuration and structure layouts.

## Host contract

1. Create a handle with `nsp_aes67_create`. Configure it before startup.
   The DLL copies the flow definitions and labels during configuration.
2. Wait for `nsp_aes67_start` to succeed and check the `STARTED` event
   before binding the output pool. Startup requires PTP lock.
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
