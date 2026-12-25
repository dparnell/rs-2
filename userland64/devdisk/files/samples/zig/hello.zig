//! A text program:  zig build-exe hello.zig
//! Or start it at once:  zig run hello.zig -- some arguments
const std = @import("std");
const os2 = @import("os2.zig");

pub fn main(init: std.process.Init) !void {
    var buffer: [1024]u8 = undefined;
    var stdout = std.Io.File.stdout().writer(init.io, &buffer);
    const out = &stdout.interface;

    var version: [2]u32 = undefined;
    try os2.check(os2.DosQuerySysInfo(os2.QSV_VERSION_MAJOR, os2.QSV_VERSION_MINOR, &version, @sizeOf(@TypeOf(version))));
    try out.print("Hello from Zig {s} on OS/2 {d}.{d}: {d}\n", .{
        @import("builtin").zig_version_string, version[0], version[1], sum(100),
    });
    var args = init.minimal.args.iterate();
    _ = args.next();
    while (args.next()) |arg| try out.print("Argument: {s}\n", .{arg});
    try out.flush();
}

fn sum(n: u32) u32 {
    var total: u32 = 0;
    for (1..n + 1) |i| total += @intCast(i);
    return total;
}

// zig test hello.zig
test sum {
    try std.testing.expectEqual(5050, sum(100));
}
