//! The parts of OS/2's API the samples use. A function is an extern whose
//! symbol is "DLL.name" (or "DLL.ordinal"): rs2's loader finds it, so any
//! other can be declared the same way. docs\ZIG.md has more.
const std = @import("std");

pub const HWND = u32;
pub const HAB = u32;
pub const HMQ = u32;
pub const HPS = u32;
pub const MPARAM = ?*anyopaque;
pub const MRESULT = ?*anyopaque;
pub const RECTL = extern struct { xLeft: i32, yBottom: i32, xRight: i32, yTop: i32 };
pub const QMSG = extern struct { hwnd: HWND, msg: u32, mp1: MPARAM, mp2: MPARAM, time: u32, x: i32, y: i32, reserved: u32 };
pub const FNWP = fn (HWND, u32, MPARAM, MPARAM) callconv(.c) MRESULT;

pub const QSV_VERSION_MAJOR = 11;
pub const QSV_VERSION_MINOR = 12;
pub const DosQuerySysInfo = @extern(*const fn (first: u32, last: u32, buffer: *anyopaque, size: u32) callconv(.c) u32, .{ .name = "DOSCALLS.348" });

/// An API's return code as an error.
pub fn check(rc: u32) error{Os2}!void {
    if (rc == 0) return;
    std.log.err("OS/2 error SYS{d:0>4}", .{rc});
    return error.Os2;
}

pub const HWND_DESKTOP: HWND = 1;
pub const WM_PAINT = 0x23;
pub const WM_TIMER = 0x24;
pub const WM_CLOSE = 0x29;
pub const WS_VISIBLE = 0x80000000;
pub const CS_SIZEREDRAW = 4;
pub const FCF_TITLEBAR = 0x1;
pub const FCF_SYSMENU = 0x2;
pub const FCF_SIZEBORDER = 0x8;
pub const FCF_MINMAX = 0x30;
pub const FCF_SHELLPOSITION = 0x400;
pub const FCF_TASKLIST = 0x800;
pub const CLR_WHITE = -2;
pub const CLR_DARKBLUE = 9;
pub const DT_CENTER = 0x100;
pub const DT_VCENTER = 0x400;

fn pmwin(comptime name: []const u8, comptime F: type) *const F {
    return @extern(*const F, .{ .name = "PMWIN." ++ name });
}
pub const WinInitialize = pmwin("WinInitialize", fn (options: u32) callconv(.c) HAB);
pub const WinTerminate = pmwin("WinTerminate", fn (HAB) callconv(.c) u32);
pub const WinCreateMsgQueue = pmwin("WinCreateMsgQueue", fn (HAB, size: i32) callconv(.c) HMQ);
pub const WinDestroyMsgQueue = pmwin("WinDestroyMsgQueue", fn (HMQ) callconv(.c) u32);
pub const WinRegisterClass = pmwin("WinRegisterClass", fn (HAB, class: [*:0]const u8, proc: *const FNWP, style: u32, extra: u32) callconv(.c) u32);
pub const WinCreateStdWindow = pmwin("WinCreateStdWindow", fn (parent: HWND, style: u32, flags: *u32, class: [*:0]const u8, title: [*:0]const u8, client_style: u32, module: u32, id: u32, client: *HWND) callconv(.c) HWND);
pub const WinDestroyWindow = pmwin("WinDestroyWindow", fn (HWND) callconv(.c) u32);
pub const WinGetMsg = pmwin("WinGetMsg", fn (HAB, *QMSG, HWND, first: u32, last: u32) callconv(.c) u32);
pub const WinDispatchMsg = pmwin("WinDispatchMsg", fn (HAB, *QMSG) callconv(.c) MRESULT);
pub const WinDefWindowProc = pmwin("WinDefWindowProc", fn (HWND, u32, MPARAM, MPARAM) callconv(.c) MRESULT);
pub const WinPostMsg = pmwin("WinPostMsg", fn (HWND, u32, MPARAM, MPARAM) callconv(.c) u32);
pub const WinBeginPaint = pmwin("WinBeginPaint", fn (HWND, HPS, ?*RECTL) callconv(.c) HPS);
pub const WinEndPaint = pmwin("WinEndPaint", fn (HPS) callconv(.c) u32);
pub const WinQueryWindowRect = pmwin("WinQueryWindowRect", fn (HWND, *RECTL) callconv(.c) u32);
pub const WinFillRect = pmwin("WinFillRect", fn (HPS, *const RECTL, color: i32) callconv(.c) u32);
pub const WinDrawText = pmwin("WinDrawText", fn (HPS, length: i32, text: [*]const u8, *RECTL, fore: i32, back: i32, flags: u32) callconv(.c) i32);
pub const WinStartTimer = pmwin("WinStartTimer", fn (HAB, HWND, id: u32, ms: u32) callconv(.c) u32);
