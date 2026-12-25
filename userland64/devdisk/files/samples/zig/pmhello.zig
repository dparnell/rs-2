//! A Presentation Manager program:  zig build-exe -OReleaseSmall pmhello.zig
//! PMHELLO /T closes its window after a second.
const std = @import("std");
const os2 = @import("os2.zig");

/// The program's type, which rs2 reads from its file: 3 is a PM program.
export const RS2_APPTYPE: c_int = 3;

fn windowProc(hwnd: os2.HWND, msg: u32, mp1: os2.MPARAM, mp2: os2.MPARAM) callconv(.c) os2.MRESULT {
    switch (msg) {
        os2.WM_PAINT => {
            var rect: os2.RECTL = undefined;
            const hps = os2.WinBeginPaint(hwnd, 0, null);
            defer _ = os2.WinEndPaint(hps);
            _ = os2.WinQueryWindowRect(hwnd, &rect);
            _ = os2.WinFillRect(hps, &rect, os2.CLR_WHITE);
            _ = os2.WinDrawText(hps, -1, "Hello from Zig!", &rect, os2.CLR_DARKBLUE, os2.CLR_WHITE, os2.DT_CENTER | os2.DT_VCENTER);
        },
        os2.WM_TIMER => _ = os2.WinPostMsg(hwnd, os2.WM_CLOSE, null, null),
        else => return os2.WinDefWindowProc(hwnd, msg, mp1, mp2),
    }
    return null;
}

pub fn main(init: std.process.Init.Minimal) !void {
    const hab = os2.WinInitialize(0);
    defer _ = os2.WinTerminate(hab);
    const hmq = os2.WinCreateMsgQueue(hab, 0);
    if (hmq == 0) return error.NoPresentationManager;
    defer _ = os2.WinDestroyMsgQueue(hmq);

    _ = os2.WinRegisterClass(hab, "ZigHello", windowProc, os2.CS_SIZEREDRAW, 0);
    var flags: u32 = os2.FCF_TITLEBAR | os2.FCF_SYSMENU | os2.FCF_SIZEBORDER | os2.FCF_MINMAX |
        os2.FCF_SHELLPOSITION | os2.FCF_TASKLIST;
    var client: os2.HWND = 0;
    const frame = os2.WinCreateStdWindow(os2.HWND_DESKTOP, os2.WS_VISIBLE, &flags, "ZigHello", "Zig", 0, 0, 0, &client);
    if (frame == 0) return error.NoWindow;
    defer _ = os2.WinDestroyWindow(frame);

    var args = init.args.iterate();
    while (args.next()) |arg| {
        if (std.ascii.eqlIgnoreCase(arg, "/T")) _ = os2.WinStartTimer(hab, client, 1, 1000);
    }
    var msg: os2.QMSG = undefined;
    while (os2.WinGetMsg(hab, &msg, 0, 0, 0) != 0) _ = os2.WinDispatchMsg(hab, &msg);
}
