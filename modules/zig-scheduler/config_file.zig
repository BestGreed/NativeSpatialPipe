//! Cross-process publication of configuration files, independent of active sessions.
const std = @import("std");
const u = @import("common.zig");
const c = u.c;

// Keep the existing lock name so older editors still coordinate with us.
pub const WriteLock = struct {
    handle: c.HANDLE,

    pub fn acquire(path: []const u8) !WriteLock {
        try std.fs.cwd().makePath(std.fs.path.dirname(path) orelse return error.InvalidConfigPath);
        const name = try u.fmt("{s}.web.lock", .{path});
        defer u.a.free(name);
        const wide = try u.wide(name);
        defer u.a.free(wide);
        const handle = c.CreateFileW(wide.ptr, c.GENERIC_WRITE, 0, null, c.OPEN_ALWAYS, c.FILE_ATTRIBUTE_NORMAL, null);
        if (handle == c.INVALID_HANDLE_VALUE) return error.ConfigurationBusy;
        return .{ .handle = handle };
    }

    pub fn release(self: WriteLock) void {
        _ = c.CloseHandle(self.handle);
    }
};

/// A concurrent save wins even if it arrives after the initial existence check.
pub fn publishIfMissing(path: []const u8, bytes: []const u8) !void {
    var nonce: [8]u8 = undefined;
    std.crypto.random.bytes(&nonce);
    const temp = try u.fmt("{s}.init-{s}", .{ path, std.fmt.fmtSliceHexLower(&nonce) });
    defer u.a.free(temp);
    defer u.remove(temp);
    try u.write(temp, bytes);
    const from = try u.wide(temp);
    defer u.a.free(from);
    const to = try u.wide(path);
    defer u.a.free(to);
    if (c.MoveFileExW(from.ptr, to.ptr, c.MOVEFILE_WRITE_THROUGH) == 0) {
        const code = c.GetLastError();
        if (code != c.ERROR_FILE_EXISTS and code != c.ERROR_ALREADY_EXISTS) return error.ConfigInitializationFailed;
    }
}
