const std = @import("std");
const triple = @extern(*const fn (c_int) callconv(.c) c_int, .{ .name = "triple" });
const count = @extern(*const fn () callconv(.c) c_int, .{ .name = "count" });
pub fn main() void { _ = count(); std.debug.print("dll: {d} {d}\n", .{ triple(14), count() }); }
