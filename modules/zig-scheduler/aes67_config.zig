//! AES67 transport configuration. This module owns network/transport
//! validation only; channel count and channel order are derived by the caller
//! from outputLayout/routing, never from a fixed layout here.
//!
//! Standard shape (AES67-2023 sec 6.3 line 1332-1333): every multicast stream
//! uses RTP port 5004; flows are distinguished by unique administrative-scope
//! multicast groups (sec 6.1.3 line 1258-1260). Unicast flows use base + 2k.
const std = @import("std");

pub const max_channels: u16 = 16;
pub const max_flows: u8 = 8;
/// AES67 media profile: senders offer streams of 1-8 channels (sec 7.3 line
/// 1556-1558); the 1440-byte payload budget can lower this further.
pub const standard_flow_channels: u16 = 8;
/// AES67-2023 sec 6.3 line 1364-1366: maximum RTP payload is 1440 bytes.
pub const max_payload_bytes: usize = 1440;
pub const default_port: u16 = 5004;
pub const default_payload_type: u8 = 96;
/// Fixed safety ring, in milliseconds. Not user-tunable.
pub const fixed_ring_ms: u16 = 30;
/// Frames in one host block (output_stream.frames): 10 ms at 48 kHz. The
/// start gate opens on a whole block.
pub const block_frames: u32 = 480;
pub const default_ptp_domain: u16 = 0;
/// AES67 mandatory media rate; the renderer path does not resample.
pub const fixed_sample_rate: u32 = 48_000;
/// Fixed multicast hop limit (RFC 3550 default); not user-tunable.
pub const fixed_ttl: u8 = 32;
pub const default_sap_interval_ms: u32 = 30_000;
/// aes67.name: optional device/session name advertised in SDP and receiver
/// device lists. Trimmed length must fit 63 bytes of printable ASCII.
pub const max_name_len: usize = 63;

/// Only the AES67 mandatory rate; the renderer path does not resample.
pub const supported_sample_rates = [_]u32{fixed_sample_rate};
/// The 1 ms media profile plus the optional 4 ms row.
pub const supported_packet_times_us = [_]u16{ 1_000, 4_000 };

/// Wake strategy for the RTP send grid (playback.json `aes67.pacing`).
/// lowLatency spins on QPC through the whole packet interval: p99 wake
/// lateness stays far below one packet time at the cost of one pinned core per
/// output session - all of a session's flows are paced by the same thread.
/// standard waits on the high-resolution timer only: lowest CPU, wake
/// lateness follows the OS timer granularity (~0.5 ms typical, ~1.2 ms p99).
pub const Pacing = enum {
    lowLatency,
    standard,

    /// ABI reserved byte 0 of the revision-2 config block.
    pub fn toByte(self: Pacing) u8 {
        return switch (self) {
            .lowLatency => 0,
            .standard => 1,
        };
    }
};

/// Linear PCM encoding (AES67-2023 sec 7.1 line 1411-1414): L16 per RFC 3551
/// 4.5.11 and L24 per RFC 3190 clause 4.
pub const BitDepth = enum(u8) {
    L24 = 0,
    L16 = 1,

    pub fn bytes(self: BitDepth) u8 {
        return switch (self) {
            .L16 => 2,
            .L24 => 3,
        };
    }
    pub fn codec(self: BitDepth) []const u8 {
        return switch (self) {
            .L16 => "L16",
            .L24 => "L24",
        };
    }
};

fn familyBase(rate: u32) ?u32 {
    return if (rate == 48_000) 48_000 else null;
}

/// Samples per packet from AES67-2023 Table 2 (lines 1486-1550): 6/12/16/48/
/// 192 samples at the family's 1FS rate; 24 (500 us) and 96 (2 ms) are
/// additional packet times permitted by sec 7.2.2 line 1484. The 1 ms row is
/// 48 samples at BOTH 48 kHz and 44.1 kHz (sec 7.2.1 line 1473-1476), so a
/// 44.1 kHz packet lasts 48/44100 s = 1.088 ms (ptime:1.09, 918.75 pps).
pub fn samplesPerPacket(rate: u32, packet_time_us: u16) ?u16 {
    if (std.mem.indexOfScalar(u32, &supported_sample_rates, rate) == null) return null;
    if (std.mem.indexOfScalar(u16, &supported_packet_times_us, packet_time_us) == null) return null;
    const base = familyBase(rate) orelse return null;
    const base_samples: u16 = switch (packet_time_us) {
        1_000 => 48,
        4_000 => 192,
        else => return null,
    };
    return base_samples * @as(u16, @intCast(rate / base));
}

pub fn maxChannelsPerFlow(samples: u16, bytes_per_sample: u8) u16 {
    return @intCast(max_payload_bytes / (@as(usize, samples) * bytes_per_sample));
}

/// 48 kHz defaults to L24, the production encoding; L16 stays selectable.
pub fn defaultBitDepth(rate: u32) BitDepth {
    _ = rate;
    return .L24;
}

/// One RTP flow in a multi-flow AES67 session.
pub const Flow = struct {
    /// The first row anchors automatic destinations on subsequent rows.
    destIp: []const u8 = "",
    /// Zero explicitly inherits basePort. Only an omitted port on an automatic
    /// unicast row follows the first effective port in steps of two.
    port: ?u16 = null,
    channels: u16 = 8,
    channelOffset: u16 = 0,
    payloadType: ?u8 = null,
    srcInterfaceIp: []const u8 = "",

    // Omission is valid in the file. An explicit JSON null is not a port.
    pub fn jsonFieldType(comptime field: std.builtin.Type.StructField) type {
        return if (std.mem.eql(u8, field.name, "port")) u16 else field.type;
    }

    // Preserve omitted ports in the scheduler's typed handoff to the host.
    pub fn jsonStringify(self: Flow, writer: anytype) !void {
        try writer.beginObject();
        inline for (std.meta.fields(Flow)) |field| {
            const value = @field(self, field.name);
            if (@typeInfo(field.type) != .Optional or value != null) {
                try writer.objectField(field.name);
                try writer.write(value);
            }
        }
        try writer.endObject();
    }
};

pub const Ptp = struct {
    domain: u16 = default_ptp_domain,
    // Allow three Announce messages at 2 s intervals plus clock fitting.
    lockTimeoutMs: u32 = 10_000,

    pub fn validate(self: Ptp) !void {
        if (self.domain > 127) return error.InvalidAes67PtpDomain;
        if (self.lockTimeoutMs < 100 or self.lockTimeoutMs > 120000) return error.InvalidAes67PtpLockTimeout;
    }
};

/// Parsed playback.json aes67 object. Slices borrow the parsed document.
pub const File = struct {
    /// Packet time in microseconds: 1000 or 4000.
    ptimeUs: u16 = 1_000,
    /// Wake strategy; omitted keeps the low-latency spin default.
    pacing: Pacing = .lowLatency,
    /// null selects L24, the production encoding; L16 stays selectable.
    codec: ?BitDepth = null,
    /// Session base port for derived flows; must be even and in 1024-65534.
    basePort: u16 = default_port,
    /// Base multicast group for auto/single derivation (e.g. 239.69.0.1);
    /// flow k uses base + k per AES67 sec 6.1.3.
    groupBase: []const u8 = "",
    /// SAP announcement group; empty selects RFC 2974 224.2.127.254.
    sapAddress: []const u8 = "",
    /// SAP repeat interval in milliseconds (1000-300000; daemon uses 30000).
    sapIntervalMs: u32 = default_sap_interval_ms,
    payloadType: u8 = default_payload_type,
    srcInterfaceIp: []const u8 = "",
    ptpDomain: u16 = default_ptp_domain,
    ptp: ?Ptp = null,
    /// aes67.name: optional device/session name advertised in SDP and in
    /// receiver device lists. Empty = unset (session open derives
    /// NSP-<COMPUTERNAME>); otherwise trimmed length <= 63 printable ASCII.
    name: []const u8 = "",
    /// Emit RFC 4570 source-filter for multicast flows. Default on: the daemon
    /// always emits it and SSM/IGMPv3 receivers need it (audit 2026-11-23 item 6).
    sourceFilter: bool = true,
    flows: ?[]const Flow = null,
    channelMap: ?[]const u16 = null,
};
fn parseIpv4(text: []const u8, out: *[4]u8) bool {
    var parts = std.mem.splitScalar(u8, text, '.');
    var count: usize = 0;
    while (parts.next()) |part| {
        if (count == 4 or part.len == 0 or part.len > 3) return false;
        var value: u32 = 0;
        for (part) |ch| {
            if (ch < '0' or ch > '9') return false;
            value = value * 10 + (ch - '0');
            if (value > 255) return false;
        }
        out[count] = @intCast(value);
        count += 1;
    }
    return count == 4;
}

pub fn parseIpv4Address(text: []const u8) ?[4]u8 {
    var out: [4]u8 = undefined;
    if (!parseIpv4(text, &out)) return null;
    return out;
}

pub fn formatIpv4(address: [4]u8) [15]u8 {
    var out: [15]u8 = [_]u8{0} ** 15;
    const text = std.fmt.bufPrint(&out, "{d}.{d}.{d}.{d}", .{ address[0], address[1], address[2], address[3] }) catch return out;
    _ = text;
    return out;
}

fn isUnicastIpv4(address: [4]u8) bool {
    if (address[0] == 0 or address[0] == 255) return false;
    if (address[0] >= 224) return false;
    return true;
}

pub fn isMulticastIpv4(address: [4]u8) bool {
    return address[0] >= 224 and address[0] <= 239;
}

/// 224.0.0.0/24 is the local-network control block (RFC 5771 sec 4): all-hosts
/// 224.0.0.1, all-routers, PTP 224.0.1.129's neighbours and similar control
/// traffic. It is never forwarded, so an explicit media/SAP destination in it
/// would produce an unusable stream instead of an administrative-scope group.
pub fn isLinkLocalControlIpv4(address: [4]u8) bool {
    return address[0] == 224 and address[1] == 0 and address[2] == 0;
}

pub const Destination = struct {
    address: [4]u8,
    multicast: bool,
};

fn resolveDestination(text: []const u8) !Destination {
    var dest: [4]u8 = undefined;
    if (!parseIpv4(text, &dest)) return error.InvalidAes67Destination;
    if (isLinkLocalControlIpv4(dest)) return error.InvalidAes67Destination;
    if (isMulticastIpv4(dest)) return .{ .address = dest, .multicast = true };
    if (!isUnicastIpv4(dest)) return error.InvalidAes67Destination;
    return .{ .address = dest, .multicast = false };
}

/// Deterministic one-group-per-flow allocation (AES67 sec 6.1.3 line
/// 1258-1260: one sender per stream, unique destination address).
pub fn allocateFlowGroup(base: [4]u8, index: u8) ?[4]u8 {
    if (!isMulticastIpv4(base)) return null;
    const value: u32 = (@as(u32, base[0]) << 24) | (@as(u32, base[1]) << 16) | (@as(u32, base[2]) << 8) | @as(u32, base[3]);
    const sum = @addWithOverflow(value, @as(u32, index));
    if (sum[1] != 0) return null;
    const next = sum[0];
    const out = [4]u8{
        @intCast((next >> 24) & 0xff),
        @intCast((next >> 16) & 0xff),
        @intCast((next >> 8) & 0xff),
        @intCast(next & 0xff),
    };
    if (!isMulticastIpv4(out)) return null;
    return out;
}

pub const PreparedFlow = struct {
    dest_ip: [4]u8,
    dest_text: [15]u8,
    port: u16,
    payload_type: u8,
    channels: u16,
    channel_offset: u16,
    multicast: bool = false,
    ttl: u8 = 0,
    source_ip: ?[4]u8 = null,
};

pub const Prepared = struct {
    dest_ip: [4]u8,
    dest_text: [15]u8,
    port: u16,
    frames_per_packet: u16,
    sample_rate: u32,
    packet_time_us: u16,
    bit_depth: BitDepth,
    bytes_per_sample: u8,
    payload_type: u8,
    src_interface_ip: ?[4]u8,
    ptp_domain: u16,
    ring_ms: u16,
    prebuffer_frames: u32,
    channels: u16,
    flow_count: u8,
    flows: [max_flows]PreparedFlow,
    channel_map: [max_channels]u16,
    multicast: bool = false,
    ttl: u8 = 0,
    source_filter: bool = false,
    sap_interval_ms: u32 = default_sap_interval_ms,
    sap_address: [4]u8 = .{ 224, 2, 127, 254 },
    pacing: Pacing = .lowLatency,

    pub fn ptimeMilliseconds(self: Prepared) f64 {
        return @as(f64, @floatFromInt(self.frames_per_packet)) * 1000.0 / @as(f64, @floatFromInt(self.sample_rate));
    }
    pub fn packetsPerSecond(self: Prepared) f64 {
        return @as(f64, @floatFromInt(self.sample_rate)) / @as(f64, @floatFromInt(self.frames_per_packet));
    }
};
fn balancedCounts(channels: u16, flow_count: u8, counts: *[max_flows]u16) void {
    const n: u16 = flow_count;
    const quotient = channels / n;
    const remainder = channels % n;
    for (0..flow_count) |index| {
        counts[index] = quotient + @as(u16, @intFromBool(index < remainder));
    }
}

fn continuation(base: Destination, index: usize) !Destination {
    if (!base.multicast) return base;
    const address = allocateFlowGroup(base.address, @intCast(index)) orelse return error.InvalidAes67Destination;
    return .{ .address = address, .multicast = true };
}

fn unicastPort(first: u16, index: usize) !u16 {
    return std.math.add(u16, first, @intCast(2 * index)) catch return error.InvalidAes67Port;
}

fn appendFlow(
    prepared: *Prepared,
    index: usize,
    dest: Destination,
    port: u16,
    channels: u16,
    offset: u16,
    payload_type: u8,
    source: ?[4]u8,
) !void {
    for (prepared.flows[0..index]) |previous| {
        if (previous.port == port and std.mem.eql(u8, &previous.dest_ip, &dest.address))
            return error.Aes67DuplicateFlowDestination;
        if (dest.multicast and previous.multicast and std.mem.eql(u8, &previous.dest_ip, &dest.address))
            return error.Aes67DuplicateFlowGroup;
    }
    prepared.flows[index] = .{
        .dest_ip = dest.address,
        .dest_text = formatIpv4(dest.address),
        .port = port,
        .payload_type = payload_type,
        .channels = channels,
        .channel_offset = offset,
        .multicast = dest.multicast,
        .ttl = fixed_ttl,
        .source_ip = source,
    };
}

/// aes67.name is optional; an all-space value is accepted and treated as
/// unset by the session opener. Everything else must be printable ASCII and
/// fit 63 bytes after trimming.
fn validateName(name: []const u8) !void {
    if (name.len == 0) return;
    const trimmed = std.mem.trim(u8, name, " \t\r\n");
    if (trimmed.len > max_name_len) return error.InvalidAes67Name;
    for (name) |ch| {
        if (ch < 0x20 or ch > 0x7e) return error.InvalidAes67Name;
    }
}

/// Validates the JSON object and resolves defaults. Fail-closed: every value
/// used by the transport is checked here before a socket or session exists.
///
/// channels is the renderer output width (outputLayout channel count).
pub fn prepare(file: File, channels: usize) !Prepared {
    if (channels == 0 or channels > max_channels) return error.Aes67ChannelCount;
    try validateName(file.name);
    if (std.mem.indexOfScalar(u16, &supported_packet_times_us, file.ptimeUs) == null)
        return error.InvalidAes67Ptime;
    // The renderer path (output_processing.zig) feeds 48 kHz PCM and the
    // pipeline-creation ABI has no sample-rate parameter: the media rate is
    // fixed at 48 kHz and any other rate would timestamp frames wrong.
    const samples = samplesPerPacket(fixed_sample_rate, file.ptimeUs) orelse return error.InvalidAes67Ptime;
    const bit_depth = file.codec orelse defaultBitDepth(fixed_sample_rate);
    const bytes_per_sample = bit_depth.bytes();
    const fit = maxChannelsPerFlow(samples, bytes_per_sample);
    // AES67 1-8 channels per flow, lowered by the 1440-byte payload budget.
    const flow_cap = @min(standard_flow_channels, fit);
    if (flow_cap == 0) return error.Aes67PayloadTooLarge;

    if (file.basePort == 0 or file.basePort < 1024 or file.basePort % 2 != 0)
        return error.InvalidAes67Port;
    if (file.ptpDomain > 127) return error.InvalidAes67PtpDomain;
    if (file.payloadType < 96 or file.payloadType > 127) return error.InvalidAes67PayloadType;
    if (file.sapIntervalMs < 1000 or file.sapIntervalMs > 300000) return error.InvalidAes67SapInterval;

    var sap_address: [4]u8 = .{ 224, 2, 127, 254 };
    if (file.sapAddress.len != 0) {
        var value: [4]u8 = undefined;
        if (!parseIpv4(file.sapAddress, &value) or !isMulticastIpv4(value) or isLinkLocalControlIpv4(value))
            return error.InvalidAes67SapAddress;
        sap_address = value;
    }
    var base_group: ?Destination = null;
    if (file.groupBase.len != 0) base_group = try resolveDestination(file.groupBase);

    var source: ?[4]u8 = null;
    if (file.srcInterfaceIp.len != 0) {
        var value: [4]u8 = undefined;
        if (!parseIpv4(file.srcInterfaceIp, &value)) return error.InvalidAes67SourceInterface;
        if (!isUnicastIpv4(value)) return error.InvalidAes67SourceInterface;
        source = value;
    }
    const total: u16 = @intCast(channels);
    var prepared = Prepared{
        .dest_ip = .{ 0, 0, 0, 0 },
        .dest_text = [_]u8{0} ** 15,
        .port = file.basePort,
        .frames_per_packet = samples,
        .sample_rate = fixed_sample_rate,
        .packet_time_us = file.ptimeUs,
        .bit_depth = bit_depth,
        .bytes_per_sample = bytes_per_sample,
        .payload_type = file.payloadType,
        .src_interface_ip = source,
        .ptp_domain = file.ptpDomain,
        // Latency is fixed, not user-tunable: the gate opens on one host block
        // (output_stream.frames = 480, 10 ms) and the session then holds
        // consumption for four slots, which leaves 192 frames (4 ms) in the
        // ring at every block boundary: a deliberate 4 ms on top of the block.
        // The ring keeps 30 ms as the safety bound.
        .ring_ms = fixed_ring_ms,
        .prebuffer_frames = block_frames,
        .channels = total,
        .flow_count = 1,
        .flows = [_]PreparedFlow{std.mem.zeroes(PreparedFlow)} ** max_flows,
        .channel_map = [_]u16{0} ** max_channels,
        .source_filter = file.sourceFilter,
        .sap_interval_ms = file.sapIntervalMs,
        .sap_address = sap_address,
        .pacing = file.pacing,
    };
    for (0..channels) |index| prepared.channel_map[index] = @intCast(index);

    var offset: u16 = 0;
    var count: usize = 0;
    if (file.flows) |flows| {
        if (flows.len == 0 or flows.len > max_flows) return error.InvalidAes67FlowCount;
        for (flows) |flow| {
            if (flow.channels == 0 or flow.channels > flow_cap) return error.InvalidAes67FlowChannels;
            if (flow.channels > total -| offset) return error.InvalidAes67FlowChannels;
            if (flow.channelOffset != offset) return error.InvalidAes67FlowOffset;
            const automatic = flow.destIp.len == 0;
            if (automatic and count == 0) return error.Aes67RequiresFlowDestination;
            const first = &prepared.flows[0];
            const dest = if (automatic)
                try continuation(.{ .address = first.dest_ip, .multicast = first.multicast }, count)
            else
                try resolveDestination(flow.destIp);
            const port = if (flow.port) |explicit|
                (if (explicit == 0) file.basePort else explicit)
            else if (automatic and !dest.multicast)
                try unicastPort(first.port, count)
            else
                file.basePort;
            if (port < 1024 or port % 2 != 0) return error.InvalidAes67Port;
            if (@as(usize, flow.channels) * samples * bytes_per_sample > max_payload_bytes)
                return error.Aes67PayloadTooLarge;
            const flow_payload_type = flow.payloadType orelse file.payloadType;
            if (flow_payload_type < 96 or flow_payload_type > 127) return error.InvalidAes67PayloadType;
            var flow_source: ?[4]u8 = source;
            if (flow.srcInterfaceIp.len != 0) {
                var value: [4]u8 = undefined;
                if (!parseIpv4(flow.srcInterfaceIp, &value)) return error.InvalidAes67SourceInterface;
                if (!isUnicastIpv4(value)) return error.InvalidAes67SourceInterface;
                flow_source = value;
            }
            try appendFlow(&prepared, count, dest, port, flow.channels, flow.channelOffset, flow_payload_type, flow_source);
            offset += flow.channels;
            count += 1;
        }
    } else {
        // Derive the plan when flows are omitted; explicit rows stay optional.
        var counts = [_]u16{0} ** max_flows;
        var flow_count: u8 = 1;
        if (total <= flow_cap) {
            counts[0] = total;
        } else {
            const target = flow_cap;
            flow_count = @intCast((@as(u32, total) + target - 1) / target);
            if (flow_count > max_flows) return error.Aes67PayloadTooLarge;
            balancedCounts(total, flow_count, &counts);
        }
        const base = base_group orelse return error.Aes67BaseGroupRequired;
        var index: usize = 0;
        var derived_offset: u16 = 0;
        while (index < flow_count) : (index += 1) {
            const dest = try continuation(base, index);
            const port = if (base.multicast) file.basePort else try unicastPort(file.basePort, index);
            try appendFlow(&prepared, index, dest, port, counts[index], derived_offset, file.payloadType, source);
            derived_offset += counts[index];
        }
        count = flow_count;
        offset = total;
    }
    if (offset != total or count == 0) return error.InvalidAes67FlowChannels;
    prepared.flow_count = @intCast(count);
    prepared.dest_ip = prepared.flows[0].dest_ip;
    prepared.dest_text = prepared.flows[0].dest_text;
    prepared.port = prepared.flows[0].port;
    prepared.payload_type = prepared.flows[0].payload_type;
    for (prepared.flows[0..prepared.flow_count]) |flow| {
        // Multicast needs an egress interface. Unicast does not: the module
        // connects the socket and derives the real source from local_addr(),
        // which is what SDP o= and the SAP origin use.
        if (flow.multicast and flow.source_ip == null)
            return error.Aes67MulticastRequiresSourceInterface;
    }
    prepared.multicast = prepared.flows[0].multicast;
    prepared.ttl = prepared.flows[0].ttl;

    if (file.channelMap) |map| {
        if (map.len != channels) return error.InvalidAes67ChannelMap;
        var seen: u16 = 0;
        for (map) |value| {
            if (value >= total) return error.InvalidAes67ChannelMap;
            const bit = @as(u16, 1) << @intCast(value);
            if (seen & bit != 0) return error.InvalidAes67ChannelMap;
            seen |= bit;
        }
        for (map, 0..) |value, index| prepared.channel_map[index] = value;
    }
    return prepared;
}
