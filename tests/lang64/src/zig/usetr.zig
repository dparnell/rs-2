const std = @import("std");
const os2 = @import("os2all.zig");
pub fn main() void {
    var v: [2]os2.ULONG = undefined;
    const rc = os2.DosQuerySysInfo(os2.QSV_VERSION_MAJOR, os2.QSV_VERSION_MINOR, &v, 8);
    std.debug.print("translated: {d} {d}.{d}\n", .{ rc, v[0], v[1] });
}
