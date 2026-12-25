const std = @import("std");
extern fn twice(c_int) c_int;
extern fn printf([*:0]const u8, ...) c_int;
pub fn main() void {
    _ = printf("Zig: %d %.2f\n", twice(21), @as(f64, 1.25));
    std.debug.print("done\n", .{});
}
