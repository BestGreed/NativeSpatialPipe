const std = @import("std");
const cfg = @import("aes67_config.zig");
const playback = @import("desktop_playback.zig");

fn multicastFile() cfg.File {
    return .{
        .groupBase = "239.69.0.1",
        .srcInterfaceIp = "192.0.2.63",
    };
}

test "defaults are the AES67 baseline: 48 kHz, 1 ms, L24, 5004" {
    const prepared = try cfg.prepare(multicastFile(), 2);
    try std.testing.expectEqual(@as(u32, 48_000), prepared.sample_rate);
    try std.testing.expectEqual(@as(u16, 1_000), prepared.packet_time_us);
    try std.testing.expectEqual(@as(u16, 48), prepared.frames_per_packet);
    try std.testing.expectEqual(cfg.BitDepth.L24, prepared.bit_depth);
    try std.testing.expectEqual(@as(u8, 3), prepared.bytes_per_sample);
    try std.testing.expectEqual(@as(u16, 5004), prepared.port);
    try std.testing.expectEqual(@as(u16, 5004), prepared.flows[0].port);
    try std.testing.expectEqual(@as(u8, 1), prepared.flow_count);
    try std.testing.expectEqual(@as(u8, 96), prepared.payload_type);
    try std.testing.expect(prepared.source_filter);
    try std.testing.expect(prepared.multicast);
    // TTL is fixed at the AES67 default and exposed only on the prepared plan.
    try std.testing.expectEqual(cfg.fixed_ttl, prepared.ttl);
    try std.testing.expectEqual(cfg.fixed_ttl, prepared.flows[0].ttl);
    try std.testing.expectEqual(@as(f64, 1.0), prepared.ptimeMilliseconds());
    try std.testing.expectEqual(@as(f64, 1000.0), prepared.packetsPerSecond());
}

test "pacing defaults to the low-latency spin and maps to the ABI byte" {
    const defaults = try cfg.prepare(multicastFile(), 2);
    try std.testing.expectEqual(cfg.Pacing.lowLatency, defaults.pacing);
    var file = multicastFile();
    file.pacing = .standard;
    const standard = try cfg.prepare(file, 2);
    try std.testing.expectEqual(cfg.Pacing.standard, standard.pacing);
    // ABI reserved byte 0: 0 = spin, 1 = timer.
    try std.testing.expectEqual(@as(u8, 0), cfg.Pacing.lowLatency.toByte());
    try std.testing.expectEqual(@as(u8, 1), cfg.Pacing.standard.toByte());
}

test "latency is fixed: a whole block as the gate and a 30 ms safety ring" {
    // The gate opens on one 480-frame host block; the session then holds
    // consumption for four slots, which is the deliberate 4 ms on the wire.
    var file = multicastFile();
    const one_ms = try cfg.prepare(file, 16);
    try std.testing.expectEqual(cfg.block_frames, one_ms.prebuffer_frames);
    try std.testing.expectEqual(@as(u16, 30), one_ms.ring_ms);
    file.ptimeUs = 4_000;
    const four_ms = try cfg.prepare(file, 2);
    try std.testing.expectEqual(cfg.block_frames, four_ms.prebuffer_frames);
    try std.testing.expectEqual(@as(u16, 30), four_ms.ring_ms);
}

test "16ch at 48k/1ms splits into two 8ch flows on shared port 5004" {
    const prepared = try cfg.prepare(multicastFile(), 16);
    try std.testing.expectEqual(@as(u8, 2), prepared.flow_count);
    try std.testing.expectEqual(@as(u16, 8), prepared.flows[0].channels);
    try std.testing.expectEqual(@as(u16, 8), prepared.flows[1].channels);
    try std.testing.expectEqual(@as(u16, 5004), prepared.flows[0].port);
    try std.testing.expectEqual(@as(u16, 5004), prepared.flows[1].port);
    try std.testing.expectEqual([4]u8{ 239, 69, 0, 1 }, prepared.flows[0].dest_ip);
    try std.testing.expectEqual([4]u8{ 239, 69, 0, 2 }, prepared.flows[1].dest_ip);
}

test "4 ms keeps 16ch L24 as eight 2ch flows inside the 1440 B budget" {
    var file = multicastFile();
    file.ptimeUs = 4_000;
    const prepared = try cfg.prepare(file, 16);
    try std.testing.expectEqual(@as(u16, 192), prepared.frames_per_packet);
    try std.testing.expectEqual(@as(u8, 8), prepared.flow_count);
    for (prepared.flows[0..prepared.flow_count]) |flow| {
        try std.testing.expectEqual(@as(u16, 2), flow.channels);
        try std.testing.expectEqual(@as(usize, 192 * 2 * 3), 1152);
        try std.testing.expect(@as(usize, flow.channels) * 192 * 3 <= cfg.max_payload_bytes);
        try std.testing.expectEqual(@as(u16, 5004), flow.port);
    }
    try std.testing.expectEqual([4]u8{ 239, 69, 0, 8 }, prepared.flows[7].dest_ip);
    // 4 ms L16 fits 3 channels per flow: 6 flows of 3/3/3/3/2/2.
    file.codec = .L16;
    const l16 = try cfg.prepare(file, 16);
    try std.testing.expectEqual(@as(u8, 6), l16.flow_count);
    try std.testing.expectEqual(@as(u16, 3), l16.flows[0].channels);
    try std.testing.expectEqual(@as(u16, 2), l16.flows[5].channels);
}

test "only 1/4 ms packet times are accepted at the fixed 48 kHz rate" {
    for ([_]u16{ 125, 250, 333, 500, 2_000, 300 }) |ptime| {
        var file = multicastFile();
        file.ptimeUs = ptime;
        try std.testing.expectError(error.InvalidAes67Ptime, cfg.prepare(file, 2));
    }
    var file = multicastFile();
    file.ptimeUs = 4_000;
    const prepared = try cfg.prepare(file, 2);
    try std.testing.expectEqual(@as(f64, 4.0), prepared.ptimeMilliseconds());
    try std.testing.expectEqual(@as(f64, 250.0), prepared.packetsPerSecond());
}

test "multicast requires an egress interface and unique groups" {
    var file = cfg.File{ .groupBase = "239.1.0.1" };
    try std.testing.expectError(error.Aes67MulticastRequiresSourceInterface, cfg.prepare(file, 8));
    file.srcInterfaceIp = "192.0.2.63";
    _ = try cfg.prepare(file, 8);
    // 224.0.0.0/24 is the link-local control block, never a media group.
    file.groupBase = "224.0.0.1";
    try std.testing.expectError(error.InvalidAes67Destination, cfg.prepare(file, 8));
    file.groupBase = "239.1.0.1";
}

test "unicast needs no source interface and derives base + 2k ports" {
    const file = cfg.File{ .groupBase = "192.0.2.20" };
    const prepared = try cfg.prepare(file, 16);
    try std.testing.expectEqual(@as(u8, 2), prepared.flow_count);
    try std.testing.expectEqual(@as(u16, 5004), prepared.flows[0].port);
    try std.testing.expectEqual(@as(u16, 5006), prepared.flows[1].port);
    try std.testing.expect(!prepared.multicast);
    try std.testing.expectEqual(@as(?[4]u8, null), prepared.flows[0].source_ip);
}

test "explicit flows keep even per-flow ports and reject odd ones" {
    var file = multicastFile();
    var rows = [_]cfg.Flow{
        .{ .destIp = "239.1.0.10", .channels = 8, .channelOffset = 0 },
        .{ .destIp = "239.1.0.11", .port = 5006, .channels = 8, .channelOffset = 8 },
    };
    file.flows = &rows;
    const prepared = try cfg.prepare(file, 16);
    try std.testing.expectEqual(@as(u16, 5004), prepared.flows[0].port);
    try std.testing.expectEqual(@as(u16, 5006), prepared.flows[1].port);
    rows[1].port = 5005;
    try std.testing.expectError(error.InvalidAes67Port, cfg.prepare(file, 16));
}

test "explicit 10ch L24 at 1 ms exceeds the eight-channel profile" {
    var file = multicastFile();
    file.flows = &.{.{ .destIp = "239.1.0.1", .channels = 10, .channelOffset = 0 }};
    try std.testing.expectError(error.InvalidAes67FlowChannels, cfg.prepare(file, 10));
}

test "SAP address defaults to 224.2.127.254 and is configurable" {
    const defaults = try cfg.prepare(multicastFile(), 2);
    try std.testing.expectEqual([4]u8{ 224, 2, 127, 254 }, defaults.sap_address);
    try std.testing.expectEqual(@as(u32, 30_000), defaults.sap_interval_ms);
    var file = multicastFile();
    file.sapAddress = "239.255.255.255";
    const configured = try cfg.prepare(file, 2);
    try std.testing.expectEqual([4]u8{ 239, 255, 255, 255 }, configured.sap_address);
    file.sapAddress = "192.0.2.1";
    try std.testing.expectError(error.InvalidAes67SapAddress, cfg.prepare(file, 2));
    file.sapAddress = "224.0.0.1";
    try std.testing.expectError(error.InvalidAes67SapAddress, cfg.prepare(file, 2));
    file.sapAddress = "";
    file.sapIntervalMs = 500;
    try std.testing.expectError(error.InvalidAes67SapInterval, cfg.prepare(file, 2));
}

test "codec selection" {
    var file = multicastFile();
    file.codec = .L16;
    const prepared = try cfg.prepare(file, 8);
    try std.testing.expectEqual(cfg.BitDepth.L16, prepared.bit_depth);
    try std.testing.expectEqual(@as(u16, 48), prepared.frames_per_packet);
}

test "channel map must be a permutation" {
    var file = multicastFile();
    const map = [_]u16{ 6, 7, 2, 3, 8, 9, 4, 5, 0, 1, 10, 11, 14, 15, 12, 13 };
    file.channelMap = &map;
    const prepared = try cfg.prepare(file, 16);
    try std.testing.expectEqual(@as(u16, 6), prepared.channel_map[0]);
    try std.testing.expectEqual(@as(u16, 0), prepared.channel_map[8]);
    var bad = map;
    bad[1] = 6;
    file.channelMap = &bad;
    try std.testing.expectError(error.InvalidAes67ChannelMap, cfg.prepare(file, 16));
}

test "allocation helpers stay inside class D" {
    const base = [4]u8{ 239, 1, 0, 1 };
    try std.testing.expectEqual([4]u8{ 239, 1, 0, 1 }, cfg.allocateFlowGroup(base, 0).?);
    try std.testing.expectEqual([4]u8{ 239, 1, 0, 2 }, cfg.allocateFlowGroup(base, 1).?);
    try std.testing.expect(cfg.allocateFlowGroup([4]u8{ 239, 255, 255, 255 }, 1) == null);
    try std.testing.expectEqual([4]u8{ 239, 1, 0, 1 }, cfg.parseIpv4Address("239.1.0.1").?);
    try std.testing.expect(cfg.parseIpv4Address("239.1.0") == null);
}

test "playback JSON accepts the surviving transport fields" {
    const allocator = std.testing.allocator;
    const text =
        "{\"bridgeDll\":\"C:/fixture/bridge.dll\",\"outputBackend\":\"aes67\",\"outputLayout\":\"9.1.6\"," ++
        "\"sampleRate\":48000,\"aes67\":{\"ptimeUs\":4000,\"codec\":\"L24\"," ++
        "\"basePort\":5004,\"groupBase\":\"239.69.0.1\"," ++
        "\"sapAddress\":\"224.2.127.254\",\"sapIntervalMs\":30000,\"srcInterfaceIp\":\"192.0.2.63\"}}";
    var parsed = try playback.parse(allocator, text);
    defer parsed.deinit();
    try parsed.value.validate();
    const prepared = try cfg.prepare(parsed.value.aes67.?, 16);
    try std.testing.expectEqual(@as(u32, 48_000), prepared.sample_rate);
    try std.testing.expectEqual(@as(u16, 4_000), prepared.packet_time_us);
    try std.testing.expectEqual(@as(u8, 8), prepared.flow_count);
}

test "removed AES67 knobs are rejected instead of accepted" {
    // The PR never shipped, so there is no compatibility contract: the typed
    // parser fails closed on every field that is now fixed or auto-generated.
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const base = "{\"bridgeDll\":\"C:/fixture/bridge.dll\",\"outputBackend\":\"aes67\",\"aes67\":";
    const removed = [_][]const u8{
        "{\"ttl\":32}",
        "{\"ssrc\":1314082870}",
        "{\"sampleRate\":48000}",
        "{\"ptpGmid\":\"\"}",
        "{\"ptp\":{\"timestamping\":\"software\"}}",
        "{\"ptpDomain\":0,\"flows\":[{\"destIp\":\"192.0.2.20\",\"channels\":8,\"ttl\":32}]}",
        "{\"ptpDomain\":0,\"flows\":[{\"destIp\":\"192.0.2.20\",\"channels\":8,\"ssrc\":1}]}",
    };
    for (removed) |fragment| {
        const text = try std.fmt.allocPrint(arena.allocator(), "{s}{s}}}", .{ base, fragment });
        try std.testing.expectError(error.UnknownField, playback.parse(arena.allocator(), text));
    }
}

test "automatic multicast rows inherit the session, explicit rows keep their overrides" {
    var rows = [_]cfg.Flow{
        .{ .destIp = "239.1.0.255", .port = 6000, .channels = 4, .srcInterfaceIp = "192.0.2.11" },
        .{ .port = 0, .channels = 4, .channelOffset = 4 },
        .{ .destIp = "", .channels = 4, .channelOffset = 8 },
        .{ .destIp = "239.8.0.1", .port = 6012, .channels = 4, .channelOffset = 12 },
    };
    var file = cfg.File{ .flows = &rows, .srcInterfaceIp = "192.0.2.20" };
    const plan = try cfg.prepare(file, 16);
    try std.testing.expectEqual([4]u8{ 239, 1, 1, 0 }, plan.flows[1].dest_ip);
    try std.testing.expectEqual([4]u8{ 239, 1, 1, 1 }, plan.flows[2].dest_ip);
    try std.testing.expectEqual(@as(u16, 5004), plan.flows[1].port);
    try std.testing.expectEqual(@as(u16, 5004), plan.flows[2].port);
    try std.testing.expectEqual(@as(u16, 6012), plan.flows[3].port);
    file.srcInterfaceIp = "192.0.2.30";
    const changed = try cfg.prepare(file, 16);
    try std.testing.expectEqual([4]u8{ 192, 0, 2, 11 }, changed.flows[0].source_ip.?);
    try std.testing.expectEqual([4]u8{ 192, 0, 2, 30 }, changed.flows[1].source_ip.?);
    rows[0].destIp = "239.255.255.255";
    try std.testing.expectError(error.InvalidAes67Destination, cfg.prepare(file, 16));
    rows[0].destIp = "";
    try std.testing.expectError(error.Aes67RequiresFlowDestination, cfg.prepare(file, 16));
}

test "scheduler handoff keeps missing unicast port distinct from zero and explicit destinations" {
    const a = std.testing.allocator;
    const text =
        \\{"bridgeDll":"C:/b","outputBackend":"aes67","aes67":{"basePort":5010,"flows":[
        \\ {"destIp":"192.0.2.10","port":6000,"channels":3},
        \\ {"channelOffset":3,"channels":3},
        \\ {"destIp":"","port":0,"channelOffset":6,"channels":3},
        \\ {"destIp":"192.0.2.11","channelOffset":9,"channels":3}]}}
    ;
    var parsed = try playback.parse(a, text);
    defer parsed.deinit();
    const snapshot = try std.json.stringifyAlloc(a, parsed.value, .{});
    defer a.free(snapshot);
    var restored = try playback.parse(a, snapshot);
    defer restored.deinit();
    const file = restored.value.aes67.?;
    try std.testing.expect(file.flows.?[1].port == null);
    try std.testing.expect(file.flows.?[2].port.? == 0);
    const plan = try cfg.prepare(file, 12);
    try std.testing.expectEqual(@as(u16, 6002), plan.flows[1].port);
    try std.testing.expectEqual(@as(u16, 5010), plan.flows[2].port);
    try std.testing.expectEqual(@as(u16, 5010), plan.flows[3].port);
    try std.testing.expectEqual([4]u8{ 192, 0, 2, 10 }, plan.flows[1].dest_ip);
}

test "invalid explicit ports never degrade to automatic selection" {
    const a = std.testing.allocator;
    const prefix =
        \\{"bridgeDll":"C:/b","outputBackend":"aes67","aes67":{"flows":[{"destIp":"192.0.2.10","port":
    ;
    const suffix = "},{\"channels\":4,\"channelOffset\":8}]}}";
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, prefix ++ "\"6000\"" ++ suffix));
    try std.testing.expectError(error.UnexpectedToken, playback.parse(a, prefix ++ "null" ++ suffix));
    var integral = try playback.parse(a, prefix ++ "6e3" ++ suffix);
    defer integral.deinit();
    try std.testing.expectEqual(@as(u16, 6000), integral.value.aes67.?.flows.?[0].port.?);
    try std.testing.expectError(error.InvalidNumber, playback.parse(a, prefix ++ "6000.00000000000001" ++ suffix));
    try std.testing.expectError(error.InvalidNumber, playback.parse(a, prefix ++ "6000.5" ++ suffix));
    try std.testing.expectError(error.Overflow, playback.parse(a, prefix ++ "65536" ++ suffix));
    try std.testing.expectError(error.InvalidAes67Port, playback.parse(a, prefix ++ "65534" ++ suffix));
    try std.testing.expectError(error.InvalidAes67Port, playback.parse(a, prefix ++ "6001" ++ suffix));
}
