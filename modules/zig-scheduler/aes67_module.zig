//! Session control and lease handoff for the standalone AES67 DLL.
//! The adapter never reads PCM or manages network resources.
const std = @import("std");
const u = @import("common.zig");
const settings = @import("aes67_config.zig");
const Playback = @import("desktop_playback.zig").Config;

// Mirror modules/aes67/nsp_aes67.h so the scheduler builds and tests without
// the optional DLL. The product build checks the actual library's exports.
const Flow = extern struct {
    dest_ip: [4]u8,
    src_interface_ip: [4]u8,
    port: u16,
    ttl: u8,
    channels: u8,
    ssrc: u32,
    channel_offset: u32,
    payload_type: u8,
    source_filter: u8,
    reserved: [2]u8 = .{ 0, 0 },
};
const Config = extern struct {
    struct_size: u32 = @sizeOf(Config),
    channels: u32,
    sample_rate: u32 = 48000,
    buffer_ms: u32,
    prebuffer_ms: u32,
    timestamping: u32,
    lock_timeout_ms: u32,
    loss_timeout_ms: u32 = 0,
    ptp_domain: u32,
    ptp_interface_ip: [4]u8,
    ptp_multicast_ip: [4]u8 = .{ 0, 0, 0, 0 },
    ptp_master_ip: [4]u8 = .{ 0, 0, 0, 0 },
    ptp_event_port: u16 = 0,
    ptp_general_port: u16 = 0,
    ptp_local_event_port: u16 = 0,
    ptp_local_general_port: u16 = 0,
    sap: u8 = 1,
    default_ttl: u8,
    default_port: u16 = 0,
    default_dest_ip: [4]u8 = .{ 0, 0, 0, 0 },
    default_src_interface_ip: [4]u8,
    ssrc_base: u32,
    flow_count: u32,
    flows: [*]const Flow,
    channel_labels: [*]const [*:0]const u8,
    session_name: ?[*:0]const u8 = null,
    channel_map: [*]const u32,
    input_channels: u32 = 0,
    default_payload_type: u8,
    default_source_filter: u8 = 0,
    reserved_flow: [2]u8 = .{ 0, 0 },
    packet_time_us: u32 = 1000,
    sap_interval_ms: u32 = 30000,
    frames_per_packet: u32 = 0,
    sap_address: [4]u8 = .{ 224, 2, 127, 254 },
    bit_depth: u8 = 0,
    reserved: [7]u8 = .{0} ** 7,
    /// Reserved (PTP topology, BMCA and GM datasets used to live here).
    reserved3: [16]u8 = .{0} ** 16,
};
comptime {
    if (@sizeOf(Config) != 160) @compileError("AES67 ABI Config mirror must stay 160 bytes");
}

const Event = extern struct { kind: u32, code: i32, detail: i32 };
/// modules/aes67 abi::Timestamping::Software.
const abi_timestamping_software: u32 = 1;
const started_event = 1;
const sender_exited_event = 2;
const stop_complete_event = 3;
const ptp_lost_event = 4;
const join_timeout = -6;
const unspecified_ip = [4]u8{ 0, 0, 0, 0 };

const queue_full = -7;
const cancelled = -11;
const ShouldCancel = *const fn (*anyopaque) callconv(.C) c_int;

/// Only the control thread reads the stop file. The optional deadline is the
/// orchestrator's absolute Stopwatch timestamp (Windows QPC), including time
/// already spent loading the host, pipelines and telemetry service.
pub const Startup = struct {
    stop_file: ?[]const u8 = null,
    cutoff: ?u64 = null,
    failure: ?anyerror = null,

    pub fn init(args: []const []const u8, stop_file: []const u8, entered: u64) !Startup {
        const frequency = std.os.windows.QueryPerformanceFrequency();
        // A legacy managed caller may supply only a ready event. In that case
        // start the same budget at host entry. Direct diagnostic launches keep
        // the configured PTP timeout. Never extend an earlier caller deadline.
        const managed = u.flag(args, "--ready-event") and !u.flag(args, "--fixture");
        var deadline: ?u64 = if (managed) entered +| (50 * frequency) else null;
        if (u.flag(args, "--startup-deadline-qpc")) {
            const raw = u.option(args, "--startup-deadline-qpc") orelse return error.InvalidStartupDeadline;
            const explicit = try std.fmt.parseInt(u64, raw, 10);
            deadline = @min(explicit, deadline orelse explicit);
        }
        return .{
            .stop_file = stop_file,
            .cutoff = if (deadline) |end| end -| (5 * frequency) else null,
        };
    }

    pub fn check(self: *const Startup) !void {
        if (self.failure) |err| return err;
        const path = self.stop_file orelse return;
        if (std.fs.cwd().access(path, .{})) |_| {
            return error.SessionCancelled;
        } else |err| if (err != error.FileNotFound) return err;
        if (self.cutoff) |limit| {
            if (std.os.windows.QueryPerformanceCounter() >= limit) return error.SessionStartupTimeout;
        }
    }

    fn shouldCancel(context: *anyopaque) callconv(.C) c_int {
        const self: *Startup = @ptrCast(@alignCast(context));
        self.check() catch |err| {
            self.failure = err;
            return 1;
        };
        return 0;
    }
};

pub const Interop = struct {
    handle: *anyopaque,
    submit_fn: *const @TypeOf(@import("output_stream.zig").publishPool),

    pub fn submit(context: ?*anyopaque, first_frame: u64, pcm: [*]const f32, frames: u32, channels: u32, tail: u32, token: ?*anyopaque, release_fn: @import("output_stream.zig").Stream.Release) callconv(.C) c_int {
        const self: *Interop = @ptrCast(@alignCast(context orelse return -22));
        const result = self.submit_fn(self.handle, first_frame, pcm, frames, channels, tail, token, release_fn);
        if (result != queue_full) return result;
        // The DLL counted the dropped frames but rejected the lease. Return
        // it once here and let the writer submit the next live block.
        release_fn(token);
        return 0;
    }
};
pub const Session = struct {
    const Create = *const fn (*?*anyopaque) callconv(.C) c_int;
    const Configure = *const fn (*anyopaque, *const Config) callconv(.C) c_int;
    const Start = *const fn (*anyopaque, ShouldCancel, *anyopaque) callconv(.C) c_int;
    const Retire = *const fn (*anyopaque, u32) callconv(.C) c_int;
    const Poll = *const fn (*anyopaque, *Event) callconv(.C) c_int;
    const Submit = *const @TypeOf(@import("output_stream.zig").publishPool);
    lib: std.DynLib,
    handle: *anyopaque,
    start_fn: Start,
    stop_fn: Retire,
    close_fn: Retire,
    poll_fn: Poll,
    stop_timeout_ms: u32,
    interop: *Interop,
    started: bool = false,
    failed: bool = false,
    stopped: bool = false,

    pub fn open(root: []const u8, playback: Playback) !Session {
        const net = playback.aes67 orelse return error.Aes67ConfigRequired;
        const preset = try playback.preset();
        const channels = playback.channelCount();
        const prepared = try settings.prepare(net, channels);
        const ptp = net.ptp orelse settings.Ptp{ .domain = net.ptpDomain };
        var flows: [settings.max_flows]Flow = undefined;
        for (prepared.flows[0..prepared.flow_count], flows[0..prepared.flow_count]) |flow, *dest| {
            dest.* = .{
                .dest_ip = flow.dest_ip,
                .src_interface_ip = flow.source_ip orelse unspecified_ip,
                .port = flow.port,
                // Fixed transport parameters: TTL never varies and SSRC 0
                // tells the module to pick a random per-session base.
                .ttl = settings.fixed_ttl,
                .channels = @intCast(flow.channels),
                .ssrc = 0,
                .channel_offset = flow.channel_offset,
                .payload_type = flow.payload_type,
                .source_filter = @intFromBool(net.sourceFilter and flow.multicast),
            };
        }
        const sources = try playback.sources();
        var channel_map: [settings.max_channels]u32 = undefined;
        var labels: [settings.max_channels][*:0]const u8 = undefined;
        var arena = std.heap.ArenaAllocator.init(u.a);
        defer arena.deinit();
        // aes67.name wins; otherwise the device name is NSP-<COMPUTERNAME>
        // (COMPUTERNAME missing or unreadable falls back to "AES67"). The ABI
        // copies the name during configure, so the arena only keeps it valid
        // for this open() call.
        const configured_name = std.mem.trim(u8, net.name, " \t\r\n");
        const session_name: [:0]const u8 = if (configured_name.len != 0)
            try arena.allocator().dupeZ(u8, configured_name)
        else blk: {
            const computer_name = std.process.getEnvVarOwned(arena.allocator(), "COMPUTERNAME") catch |err| switch (err) {
                error.OutOfMemory => return err,
                else => "AES67",
            };
            const host = if (computer_name.len != 0) computer_name else "AES67";
            break :blk try std.fmt.allocPrintZ(arena.allocator(), "NSP-{s}", .{host});
        };
        for (0..channels) |index| {
            const source = if (net.channelMap) |map| map[index] else sources[index];
            channel_map[index] = source;
            labels[index] = try arena.allocator().dupeZ(u8, preset.labels[source]);
        }
        // The ABI field is milliseconds, while the config stores source frames.
        // prepare() fixes both values.
        const prebuffer_ms = prebufferMilliseconds(prepared.prebuffer_frames, prepared.sample_rate);
        if (prebuffer_ms == 0 or prebuffer_ms > @min(prepared.ring_ms, 1000)) {
            std.log.err("AES67 prebuffer {d} frames needs {d} ms; ring holds {d} ms", .{ prepared.prebuffer_frames, prebuffer_ms, prepared.ring_ms });
            return error.Aes67PrebufferExceedsRing;
        }
        const config = Config{
            .channels = @intCast(channels),
            .sample_rate = prepared.sample_rate,
            .buffer_ms = prepared.ring_ms,
            .prebuffer_ms = prebuffer_ms,
            // abi::Timestamping::Software; the sender never runs hardware
            // timestamping and the preference is not configurable.
            .timestamping = abi_timestamping_software,
            .lock_timeout_ms = ptp.lockTimeoutMs,
            .ptp_domain = ptp.domain,
            .ptp_interface_ip = prepared.src_interface_ip orelse prepared.flows[0].source_ip orelse unspecified_ip,
            .default_ttl = settings.fixed_ttl,
            .default_port = prepared.port,
            .default_src_interface_ip = prepared.src_interface_ip orelse unspecified_ip,
            .ssrc_base = 0,
            .flow_count = prepared.flow_count,
            .flows = &flows,
            .channel_labels = &labels,
            .session_name = session_name.ptr,
            .channel_map = &channel_map,
            .default_payload_type = net.payloadType,
            .packet_time_us = prepared.packet_time_us,
            .sap_interval_ms = prepared.sap_interval_ms,
            .frames_per_packet = prepared.frames_per_packet,
            .sap_address = prepared.sap_address,
            .bit_depth = @intFromEnum(prepared.bit_depth),
            // reserved[0] carries the pacing profile; the rest stays zero.
            .reserved = .{ prepared.pacing.toByte(), 0, 0, 0, 0, 0, 0 },
        };
        const path = try u.join(&.{ root, @import("native.zig").default_aes67_module });
        defer u.a.free(path);
        var lib = try u.library(path);
        errdefer lib.close();
        const create = try u.symbol(Create, &lib, "nsp_aes67_create");
        const configure = try u.symbol(Configure, &lib, "nsp_aes67_configure");
        // Fail before creating a session if an older DLL cannot be cancelled.
        const start_fn = try u.symbol(Start, &lib, "nsp_aes67_start_cancellable");
        const stop_fn = try u.symbol(Retire, &lib, "nsp_aes67_stop");
        const close_fn = try u.symbol(Retire, &lib, "nsp_aes67_close");
        const poll_fn = try u.symbol(Poll, &lib, "nsp_aes67_poll_lifecycle_event");
        const submit_leased = try u.symbol(Submit, &lib, "nsp_aes67_submit_leased");
        var handle: ?*anyopaque = null;
        try check("create", create(&handle));
        const session = handle orelse return error.Aes67MissingHandle;
        // No worker starts until after configure succeeds. close is immediate
        // here, and the original error remains the startup result.
        errdefer _ = close_fn(session, playback.drainTimeoutMs);
        try check("configure", configure(session, &config));
        // A writer that has not joined can outlive the stack frame in host.run.
        // Keep the callback context alive with the DLL until close succeeds.
        const interop = try u.a.create(Interop);
        interop.* = .{ .handle = session, .submit_fn = submit_leased };
        return .{ .lib = lib, .handle = session, .start_fn = start_fn, .stop_fn = stop_fn, .close_fn = close_fn,
            .poll_fn = poll_fn, .stop_timeout_ms = playback.drainTimeoutMs,
            .interop = interop };
    }

    pub fn start(self: *Session, startup: *Startup) !void {
        try startup.check();
        const result = self.start_fn(self.handle, Startup.shouldCancel, startup);
        try startup.check();
        try check("start", result);
        try self.checkRunning();
    }

    pub fn interopContext(self: *Session) *anyopaque {
        return @ptrCast(self.interop);
    }

    pub fn checkRunning(self: *Session) !void {
        try self.poll();
        if (!self.started) return error.Aes67MissingStartedEvent;
        if (self.failed) return error.Aes67OutputFailed;
    }

    pub fn poll(self: *Session) !void {
        while (true) {
            var event: Event = undefined;
            const result = self.poll_fn(self.handle, &event);
            if (result == 0) return;
            if (result != 1) return error.Aes67LifecyclePoll;
            switch (event.kind) {
                started_event => self.started = true,
                sender_exited_event => {
                    self.failed = true;
                    std.log.err("AES67 sender exited (code {d}, detail {d})", .{ event.code, event.detail });
                },
                stop_complete_event => self.stopped = true,
                ptp_lost_event => std.log.warn("AES67 PTP lock lost", .{}),
                else => {},
            }
        }
    }

    pub fn stop(self: *Session) !void {
        try check("stop", self.stop_fn(self.handle, self.stop_timeout_ms));
        try self.poll();
        if (!self.stopped) return error.Aes67MissingStopCompleteEvent;
    }

    pub fn close(self: *Session) bool {
        // A timed-out join leaves the handle valid. Retry until the module
        // confirms that it can be unloaded, but never sleep forever: the host
        // process may exit and an unloadable module must stay loaded instead of
        // hanging shutdown. Unloading the library while the handle is live
        // would leave a dangling callback, so the timeout leaves it loaded.
        const budget = @as(u64, self.stop_timeout_ms) + 5_000;
        const deadline = u.c.GetTickCount64() + budget;
        while (true) {
            const remaining = deadline -| u.c.GetTickCount64();
            const result = self.close_fn(self.handle, @intCast(@min(remaining, self.stop_timeout_ms)));
            if (result == 0) {
                u.a.destroy(self.interop);
                self.lib.close();
                return true;
            }
            std.log.err("AES67 close could not retire the backend (code {d})", .{result});
            if (u.c.GetTickCount64() >= deadline) {
                std.log.err("AES67 close exceeded its {d} ms budget; keeping the module loaded", .{budget});
                return false;
            }
            u.c.Sleep(@intCast(@min(200, deadline -| u.c.GetTickCount64())));
        }
    }
};

/// Source frames to ABI milliseconds (the ABI prebuffer field is time, not
/// packets; the old ceil(frames / frames_per_packet) only worked for 1 ms).
fn prebufferMilliseconds(frames: u32, sample_rate: u32) u32 {
    return (frames * 1000 + sample_rate - 1) / sample_rate;
}

test "prebuffer is expressed in milliseconds for every packet time" {
    try std.testing.expectEqual(@as(u32, 10), prebufferMilliseconds(480, 48_000));
    try std.testing.expectEqual(@as(u32, 1), prebufferMilliseconds(48, 48_000));
    try std.testing.expectEqual(@as(u32, 10), prebufferMilliseconds(960, 96_000));
}

test "AES67 startup honours stop file before the managed deadline and latches cancellation" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const alloc = std.testing.allocator;
    const dir = try tmp.dir.realpathAlloc(alloc, ".");
    defer alloc.free(dir);
    const path = try std.fs.path.join(alloc, &.{ dir, "stop" });
    defer alloc.free(path);
    const entered = std.os.windows.QueryPerformanceCounter();
    var direct = try Startup.init(&.{}, path, entered);
    try std.testing.expectEqual(@as(c_int, 0), Startup.shouldCancel(&direct));
    const legacy = try Startup.init(&.{ "--ready-event", "test" }, path, entered);
    try std.testing.expectEqual(entered + 45 * std.os.windows.QueryPerformanceFrequency(), legacy.cutoff.?);
    const capped = try Startup.init(&.{ "--ready-event", "test", "--startup-deadline-qpc", "18446744073709551615" }, path, entered);
    try std.testing.expectEqual(legacy.cutoff, capped.cutoff);
    try std.testing.expectError(error.InvalidStartupDeadline, Startup.init(&.{"--startup-deadline-qpc"}, path, entered));
    var fixture = try Startup.init(&.{ "--fixture", "--ready-event", "test" }, path, entered);
    try std.testing.expect(fixture.cutoff == null);
    try fixture.check();
    const deadline = std.os.windows.QueryPerformanceCounter() + 5 * std.os.windows.QueryPerformanceFrequency();
    var buffer: [32]u8 = undefined;
    const text = try std.fmt.bufPrint(&buffer, "{d}", .{deadline});
    const expired = try Startup.init(&.{ "--startup-deadline-qpc", text }, path, entered);
    try std.testing.expectError(error.SessionStartupTimeout, expired.check());
    (try tmp.dir.createFile("stop", .{})).close();
    try std.testing.expectError(error.SessionCancelled, expired.check());
    try std.testing.expectEqual(@as(c_int, 1), Startup.shouldCancel(&direct));
    try tmp.dir.deleteFile("stop");
    try std.testing.expectError(error.SessionCancelled, direct.check());
    try fixture.check();
}

fn check(operation: []const u8, code: c_int) !void {
    if (code == 0) return;
    std.log.err("AES67 {s} failed (code {d})", .{ operation, code });
    return switch (code) {
        -3 => error.Aes67NetworkIo,
        -4 => error.Aes67TimestampUnavailable,
        -5 => error.Aes67LockTimeout,
        cancelled => error.SessionCancelled,
        // EXTENSION: gm mode requested without a readable interface MAC.
        -10 => error.Aes67PtpIdentityUnavailable,
        join_timeout => error.Aes67JoinTimeout,
        else => error.Aes67ModuleFailure,
    };
}
