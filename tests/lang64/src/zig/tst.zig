const std = @import("std");
test "adds" { try std.testing.expectEqual(@as(u32, 4), 2 + 2); }
test "fails" { try std.testing.expect(false); }
