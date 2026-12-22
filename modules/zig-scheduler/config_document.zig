//! Unique keys and lossless number tokens for configuration documents.
//! std.json.Value alone replaces duplicate keys and rounds decimals to f64.
const std = @import("std");
const Document = @This();
const Value = std.json.Value;

root: Value,

pub fn parse(allocator: std.mem.Allocator, bytes: []const u8) !std.json.Parsed(Document) {
    const json = if (std.mem.startsWith(u8, bytes, "\xef\xbb\xbf")) bytes[3..] else bytes;
    return std.json.parseFromSlice(Document, allocator, json, .{ .allocate = .alloc_always });
}

pub fn jsonParse(allocator: std.mem.Allocator, source: anytype, options: std.json.ParseOptions) std.json.ParseError(@TypeOf(source.*))!Document {
    return .{ .root = try read(true, allocator, source, options, 0) };
}

/// Consume a dormant draft without typing its settings or retaining its
/// numbers, strings or arrays. Keys still belong to the complete document.
pub fn discardValue(arena: std.mem.Allocator, scan: *std.json.Scanner) !void {
    _ = try read(false, arena, scan, .{ .max_value_len = scan.input.len }, scan.stackHeight());
}

fn read(comptime retain: bool, allocator: std.mem.Allocator, source: anytype, options: std.json.ParseOptions, depth: usize) std.json.ParseError(@TypeOf(source.*))!Value {
    // Keep the nesting within the standard stringify writer's capacity,
    // including the Web response envelope.
    if (depth >= 128) return error.UnexpectedToken;
    const token = try source.peekNextTokenType();
    if (!retain and token != .object_begin and token != .array_begin) {
        try source.skipValue();
        return .null;
    }
    switch (token) {
        .object_begin => {
            _ = try source.next();
            var fields = std.StringArrayHashMap(if (retain) Value else void).init(allocator);
            while (true) {
                const name = switch (try source.nextAllocMax(allocator, .alloc_always, options.max_value_len.?)) {
                    .object_end => break,
                    .allocated_string => |name| name,
                    else => return error.UnexpectedToken,
                };
                const field = try fields.getOrPut(name);
                if (field.found_existing) return error.DuplicateField;
                const child = try read(retain, allocator, source, options, depth + 1);
                if (retain) field.value_ptr.* = child;
            }
            return if (retain) .{ .object = fields } else .null;
        },
        .array_begin => {
            _ = try source.next();
            var items = std.json.Array.init(allocator);
            while (try source.peekNextTokenType() != .array_end) {
                const item = try read(retain, allocator, source, options, depth + 1);
                if (retain) try items.append(item);
            }
            _ = try source.next();
            return .{ .array = items };
        },
        .number => {
            const number = switch (try source.nextAllocMax(allocator, .alloc_always, options.max_value_len.?)) {
                .allocated_number => |text| text,
                else => return error.UnexpectedToken,
            };
            const int = std.fmt.parseInt(i64, number, 10) catch return .{ .number_string = number };
            return .{ .integer = int };
        },
        else => return std.json.innerParse(Value, allocator, source, options),
    }
}

test "documents compare decoded keys within each object and keep number precision" {
    const input =
        \\{"items":[{"port":0},{"port":1.00000000000000001}],"key":"value"}
    ;
    var parsed = try Document.parse(std.testing.allocator, input);
    defer parsed.deinit();
    const bytes = try std.json.stringifyAlloc(std.testing.allocator, parsed.value.root, .{});
    defer std.testing.allocator.free(bytes);
    try std.testing.expectEqualStrings(input, bytes);
    try std.testing.expectError(error.DuplicateField, Document.parse(std.testing.allocator,
        \\{"items":[{"port":0,"p\u006frt":5006}]}
    ));
}
