#ifndef NSP_AES67_H
#define NSP_AES67_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct NspAes67 NspAes67;
typedef void (*NspAes67Release)(void *token);
/* Called synchronously on the start caller's thread only. Return nonzero
 * to cancel. Do not re-enter the session. Neither argument is retained. */
typedef int (*NspAes67ShouldCancel)(void *context);

enum {
    NSP_AES67_OK = 0, NSP_AES67_INVALID = -22, NSP_AES67_STATE = -2,
    NSP_AES67_IO = -3, NSP_AES67_TIMESTAMP_UNAVAILABLE = -4,
    NSP_AES67_LOCK_TIMEOUT = -5, NSP_AES67_JOIN_TIMEOUT = -6,
    NSP_AES67_QUEUE_FULL = -7, NSP_AES67_WORKER_FAILURE = -8,
    NSP_AES67_BUFFER_TOO_SMALL = -9, NSP_AES67_CANCELLED = -11
};
enum { NSP_AES67_AUTO = 0, NSP_AES67_SOFTWARE = 1, NSP_AES67_HARDWARE = 2 };
enum { NSP_AES67_STARTED = 1, NSP_AES67_SENDER_EXITED = 2,
    NSP_AES67_STOP_COMPLETE = 3, NSP_AES67_PTP_LOST = 4 };
/* bit_depth: 0 = L24 (default), 1 = L16. */
enum { NSP_AES67_L24 = 0, NSP_AES67_L16 = 1 };
/* PTP role: follower only. 0 is the only accepted value; other values are
 * rejected through the reserved configuration bytes. */
enum { NSP_AES67_PTP_MODE_SLAVE = 0 };
/* Reported role: 0 init, 1 listening, 2 following a master. */
enum { NSP_AES67_ROLE_INIT = 0, NSP_AES67_ROLE_LISTENING = 1, NSP_AES67_ROLE_SLAVE = 2 };
/* Reported source: 0 none, 1 external GM, 4 holdover. */
enum { NSP_AES67_SOURCE_NONE = 0, NSP_AES67_SOURCE_EXTERNAL_GM = 1,
    NSP_AES67_SOURCE_HOLDOVER = 4 };

typedef struct NspAes67Flow {
    uint8_t dest_ip[4], src_interface_ip[4];
    uint16_t port;
    uint8_t ttl, channels;
    uint32_t ssrc, channel_offset;
    uint8_t payload_type, source_filter, reserved[2];
} NspAes67Flow;

/*
 * Extended configuration, 160 bytes (revision 3). Callers pass
 * struct_size = sizeof(NspAes67Config). The 120- and 144-byte prefixes are
 * accepted for older callers: 120 defaults to 48 kHz / L24 / 1 ms / port 5004
 * / SAP 224.2.127.254 / PTP follower, 144 additionally defaults to the 1 ms
 * packet time. Byte 0 of the revision-2 reserved block selects the pacing
 * profile; every other reserved byte must be zero and a non-zero value there
 * rejects the configuration.
 */
typedef struct NspAes67Config {
    uint32_t struct_size, channels, sample_rate, buffer_ms, prebuffer_ms;
    uint32_t timestamping, lock_timeout_ms, loss_timeout_ms, ptp_domain;
    uint8_t ptp_interface_ip[4], ptp_multicast_ip[4], ptp_master_ip[4];
    uint16_t ptp_event_port, ptp_general_port, ptp_local_event_port, ptp_local_general_port;
    uint8_t sap, default_ttl;
    uint16_t default_port;
    uint8_t default_dest_ip[4], default_src_interface_ip[4];
    uint32_t ssrc_base, flow_count;
    const NspAes67Flow *flows;
    const char *const *channel_labels;
    const char *session_name;
    const uint32_t *channel_map;
    uint32_t input_channels;
    uint8_t default_payload_type, default_source_filter;
    /* Reserved; must be zero. */
    uint8_t reserved_flow[2];
    /* Packet time: 1000 or 4000 us; 0 selects 1000. */
    uint32_t packet_time_us;
    /* SAP repeat interval; 0 selects 30000 ms. */
    uint32_t sap_interval_ms;
    /* Samples per packet; 0 derives the AES67 Table 2 count, nonzero must match. */
    uint32_t frames_per_packet;
    /* SAP group; all zero selects 224.2.127.254. */
    uint8_t sap_address[4];
    /* 0 = L24, 1 = L16. */
    uint8_t bit_depth;
    /* reserved[0] = pacing profile: 0 spins on QPC through the whole packet
     * interval (lowest jitter; it pins one core, which the whole output session
     * shares - every flow of the session is sent from that one thread), 1 waits
     * on the high-resolution timer only (lowest CPU, jitter follows the OS
     * timer). reserved[1..7] must be zero. */
    uint8_t reserved[7];
    /* Revision 3 reserved bytes (PTP topology, BMCA and GM datasets used to
     * live here). The sender is a follower only, so these bytes must be zero;
     * a non-zero byte rejects the configuration. */
    uint8_t reserved_v3[16];
} NspAes67Config;
typedef struct NspAes67Event { uint32_t kind; int32_t code, detail; } NspAes67Event;
/* EXTENSION PTP snapshot. The counters struct stays 80 bytes for ABI
 * stability, so the role lives here. reason is a NUL-terminated stable tag. */
typedef struct NspAes67PtpStatus {
    uint32_t mode, role, source, domain;
    uint32_t time_traceable, ptp_timescale;
    uint8_t gm_identity[8];
    char reason[32];
    uint64_t transitions;
    uint32_t reserved;
} NspAes67PtpStatus;
typedef struct NspAes67Counters {
    uint64_t packets, silent, dropped, late, errors, bytes;
    uint32_t locked, timestamping;
    double offset_ns, rate_ppm, fit_rms_ns;
} NspAes67Counters;
/* EXTENSION ring health: re-anchors, queued frames and capacity. */
typedef struct NspAes67RingStats {
    uint64_t resyncs, queued_frames, capacity_frames;
    uint64_t reserved;
} NspAes67RingStats;

int nsp_aes67_create(NspAes67 **out);
int nsp_aes67_configure(NspAes67 *session, const NspAes67Config *config);
int nsp_aes67_start(NspAes67 *session);
/* Additive entry point. After cancellation call stop/close as for a startup
 * timeout. A pending worker remains owned by the session until joined. */
int nsp_aes67_start_cancellable(NspAes67 *session,
    NspAes67ShouldCancel should_cancel, void *context);
int nsp_aes67_stop(NspAes67 *session, uint32_t join_timeout_ms);
int nsp_aes67_poll_lifecycle_event(NspAes67 *session, NspAes67Event *out);
int nsp_aes67_counters(NspAes67 *session, NspAes67Counters *out);
int nsp_aes67_ptp_status(NspAes67 *session, NspAes67PtpStatus *out);
int nsp_aes67_ring_stats(NspAes67 *session, NspAes67RingStats *out);
int nsp_aes67_sdp(NspAes67 *session, uint32_t flow_index, char *out, size_t capacity);
int nsp_aes67_close(NspAes67 *session, uint32_t join_timeout_ms);
/*
 * Submit one interleaved float block and transfer the lease token.
 * - pcm holds frames * channels floats valid for the call; the module never
 *   retains the pointer.
 * - first_frame is the host frame index on the session's continuous timeline;
 *   it must not regress. tail is a 0/1 end-of-stream marker. The ring
 *   uses first_frame to identify late audio.
 * - token == NULL returns NSP_AES67_INVALID (-22).
 * - Return 0 transfers ownership: the module calls release_fn(token) exactly
 *   once, synchronously, after copying or accounting for the frames. A negative
 *   return (QUEUE_FULL, INVALID, STATE) leaves ownership with the caller.
 */
int nsp_aes67_submit_leased(void *context, uint64_t first_frame, const float *pcm,
    uint32_t frames, uint32_t channels, uint32_t tail, void *token, NspAes67Release release_fn);

/* Layout guards: the Rust DLL, the Zig scheduler mirror and this header must
 * agree byte for byte. Comment the next block out only for a non-C11 toolchain. */
#if defined(__cplusplus)
#define NSP_AES67_STATIC_ASSERT static_assert
#else
#define NSP_AES67_STATIC_ASSERT _Static_assert
#endif
NSP_AES67_STATIC_ASSERT(sizeof(NspAes67Flow) == 24, "NspAes67Flow layout");
NSP_AES67_STATIC_ASSERT(sizeof(NspAes67Config) == 160, "NspAes67Config layout");
NSP_AES67_STATIC_ASSERT(offsetof(NspAes67Config, flows) == 80, "flows offset");
NSP_AES67_STATIC_ASSERT(offsetof(NspAes67Config, packet_time_us) == 120, "packet_time_us offset");
NSP_AES67_STATIC_ASSERT(offsetof(NspAes67Config, reserved_v3) == 144, "reserved_v3 offset");
NSP_AES67_STATIC_ASSERT(sizeof(NspAes67Event) == 12, "NspAes67Event layout");
NSP_AES67_STATIC_ASSERT(sizeof(NspAes67PtpStatus) == 80, "NspAes67PtpStatus layout");
NSP_AES67_STATIC_ASSERT(sizeof(NspAes67RingStats) == 32, "NspAes67RingStats layout");
NSP_AES67_STATIC_ASSERT(sizeof(NspAes67Counters) == 80, "NspAes67Counters layout");

#ifdef __cplusplus
}
#endif
#endif
