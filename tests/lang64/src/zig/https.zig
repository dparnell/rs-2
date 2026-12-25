const std = @import("std");
pub fn main(init: std.process.Init) !void {
    var client: std.http.Client = .{ .allocator = init.gpa, .io = init.io };
    defer client.deinit();
    var body: std.Io.Writer.Allocating = .init(init.gpa);
    defer body.deinit();
    const r = try client.fetch(.{ .location = .{ .url = "https://example.com/" }, .response_writer = &body.writer });
    std.debug.print("https {d}, {d} bytes\n", .{ r.status, body.written().len });
}
