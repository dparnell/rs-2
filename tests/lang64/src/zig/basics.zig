const std = @import("std");
const Io = std.Io;
threadlocal var counter: u32 = 7;
threadlocal var zeroed: [100]u8 = @splat(0);
var total: std.atomic.Value(u32) = .init(0);
var lock: Io.Mutex = .init;
var guarded: u64 = 0;

fn worker(io: Io, n: u32) void {
    std.debug.assert(counter == 7 and zeroed[50] == 0);
    counter += n;
    zeroed[50] = 1;
    for (0..1000) |_| {
        lock.lockUncancelable(io);
        guarded += 1;
        lock.unlock(io);
    }
    _ = total.fetchAdd(counter, .monotonic);
}
fn slow(io: Io, n: u32) !u32 {
    try io.sleep(.fromMilliseconds(50), .awake);
    return n * 2;
}

pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const gpa = init.gpa;
    var buf: [512]u8 = undefined;
    var file_out = Io.File.stdout().writer(io, &buf);
    const out = &file_out.interface;
    defer out.flush() catch {};
    var threads: [8]std.Thread = undefined;
    for (&threads, 0..) |*t, i| t.* = try std.Thread.spawn(.{}, worker, .{ io, @as(u32, @intCast(i)) });
    for (threads) |t| t.join();
    try out.print("threads {d} {d} {d}\n", .{ total.load(.monotonic), guarded, counter });
    var a = io.async(slow, .{ io, 1 });
    var b = io.async(slow, .{ io, 2 });
    const start = Io.Clock.awake.now(io);
    try out.print("async {d}\n", .{try a.await(io) + try b.await(io)});
    const took = start.durationTo(Io.Clock.awake.now(io)).toMilliseconds();
    try out.print("slept {}\n", .{took >= 40 and took < 2000});
    const cwd = Io.Dir.cwd();
    try cwd.createDirPath(io, "d1/d2");
    try cwd.writeFile(io, .{ .sub_path = "d1/d2/x.txt", .data = "some text" });
    const text = try cwd.readFileAlloc(io, "d1/d2/x.txt", gpa, .limited(100));
    defer gpa.free(text);
    try out.print("file [{s}]\n", .{text});
    var d = try cwd.openDir(io, "d1/d2", .{ .iterate = true });
    var it = d.iterate();
    while (try it.next(io)) |e| try out.print("entry {s} {t}\n", .{ e.name, e.kind });
    var path_buf: [300]u8 = undefined;
    const n = try d.realPathFile(io, "x.txt", &path_buf);
    try out.print("path {s}\n", .{path_buf[0..n]});
    try d.rename("x.txt", d, "y.txt", io);
    d.close(io);
    try cwd.deleteTree(io, "d1");
    try out.print("gone {any}\n", .{cwd.access(io, "d1", .{})});
    const r = try std.process.run(gpa, io, .{ .argv = &.{ "cmd.exe", "/c", "echo", "from cmd" } });
    try out.print("child [{s}] {any}\n", .{ std.mem.trim(u8, r.stdout, "\r\n"), r.term });
    gpa.free(r.stdout);
    gpa.free(r.stderr);
    var args = init.minimal.args.iterate();
    while (args.next()) |arg| try out.print("arg <{s}>\n", .{arg});
    try out.print("float {d} {e}\n", .{ @sin(@as(f64, 1.0)), std.math.pow(f64, 2, 0.5) });
    try out.flush();
    if (init.environ_map.get("BOOM") != null) {
        var i: usize = 5;
        _ = &i;
        const arr = [_]u8{ 1, 2, 3 };
        try out.print("{d}\n", .{arr[i]});
    }
}
