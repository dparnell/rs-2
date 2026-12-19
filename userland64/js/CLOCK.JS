// A Presentation Manager program in JavaScript:  PMJS64 CLOCK.JS
// A window with a procedure of its own, which draws a clock with GPI. The
// button changes the colours; a click in the clock shows or hides the date.
// PMJS64 CLOCK.JS /SELFTEST tries it out, prints PASS or FAIL and ends.

import { ref } from "ffi";
import * as os2 from "os2";
import {
    GpiCharStringAt, GpiFullArc, GpiLine, GpiMove, GpiSetArcParams, GpiSetColor, POINTL, RECTL,
    WinBeginPaint, WinCreateMsgQueue, WinCreateStdWindow, WinCreateWindow, WinDefWindowProc, WinDestroyMsgQueue, WinDestroyWindow, WinEndPaint,
    WinFillRect, WinInitialize, WinInvalidateRect, WinPostMsg, WinQueryWindowRect, WinRegisterClass, WinSetWindowPos, WinTerminate, messageLoop,
} from "os2";

const selftest = args[0]?.toUpperCase() === "/SELFTEST";
const check = (what, ok) => { if (selftest) print(`${ok ? "PASS" : "FAIL"} ${what}`); };
const ID_COLOURS = 100;
const palettes = [[os2.CLR_WHITE, os2.CLR_DARKBLUE, os2.CLR_RED], [os2.CLR_DARKBLUE, os2.CLR_WHITE, os2.CLR_YELLOW], [os2.CLR_PALEGRAY, os2.CLR_BLACK, os2.CLR_DARKGREEN]];
let palette = 0, date = true, painted = 0, ticks = 0;

function line(hps, x1, y1, x2, y2) {
    GpiMove(hps, new POINTL({ x: x1, y: y1 }));
    GpiLine(hps, new POINTL({ x: x2, y: y2 }));
}

function paint(hwnd) {
    const r = new RECTL(), hps = WinBeginPaint(hwnd, 0, null), now = new Date();
    const [back, ink, hand] = palettes[palette];
    WinQueryWindowRect(hwnd, r);
    WinFillRect(hps, r, back);
    const cx = r.xRight >> 1, cy = (r.yTop + 30) >> 1, size = Math.max(Math.min(cx, cy - 30) - 12, 10);
    GpiSetColor(hps, ink);
    GpiMove(hps, new POINTL({ x: cx, y: cy }));
    GpiSetArcParams(hps, new os2.ARCPARAMS({ lP: size, lQ: size, lR: 0, lS: 0 }));
    GpiFullArc(hps, os2.DRO_OUTLINE, 65536);
    const at = (angle, part) => [Math.round(cx + Math.sin(angle) * size * part), Math.round(cy + Math.cos(angle) * size * part)];
    for (let i = 0; i < 60; i++) line(hps, ...at(i * Math.PI / 30, i % 5 ? 0.95 : 0.86), ...at(i * Math.PI / 30, 0.99));
    const seconds = now.getSeconds(), minutes = now.getMinutes() + seconds / 60, hours = now.getHours() % 12 + minutes / 60;
    for (const [angle, part, width] of [[hours * Math.PI / 6, 0.55, 3], [minutes * Math.PI / 30, 0.82, 1]])
        for (let i = -width; i <= width; i++) line(hps, cx + i, cy, ...at(angle, part)), line(hps, cx, cy + i, ...at(angle, part));
    GpiSetColor(hps, hand);
    line(hps, cx, cy, ...at(seconds * Math.PI / 30, 0.9));
    if (date) {
        const text = now.toLocaleDateString("en", { weekday: "long", day: "numeric", month: "long", year: "numeric" });
        GpiSetColor(hps, ink);
        GpiCharStringAt(hps, new POINTL({ x: 130, y: 16 }), text.length, text);
    }
    WinEndPaint(hps);
    painted++;
}

function client(hwnd, msg, mp1, mp2) {
    switch (msg) {
    case os2.WM_CREATE:
        WinCreateWindow(hwnd, os2.WC_BUTTON, "Colours", os2.WS_VISIBLE | os2.BS_PUSHBUTTON, 10, 8, 100, 28, hwnd, os2.HWND_TOP, ID_COLOURS, null, null);
        return 0;
    case os2.WM_PAINT:
        paint(hwnd);
        return 0;
    case os2.WM_COMMAND:
        if (os2.SHORT1FROMMP(mp1) === ID_COLOURS) palette = (palette + 1) % palettes.length;
        WinInvalidateRect(hwnd, null, false);
        return 0;
    case os2.WM_BUTTON1DOWN:
        date = !date;
        WinInvalidateRect(hwnd, null, false);
        break;
    }
    return WinDefWindowProc(hwnd, msg, mp1, mp2);
}

const hab = WinInitialize(0), hmq = WinCreateMsgQueue(hab, 0);
check("WinInitialize, WinCreateMsgQueue", hab && hmq);
check("WinRegisterClass", WinRegisterClass(hab, "JsClock", client, os2.CS_SIZEREDRAW | os2.CS_CLIPCHILDREN, 0));
const style = ref("ULONG", os2.FCF_TITLEBAR | os2.FCF_SYSMENU | os2.FCF_SIZEBORDER | os2.FCF_MINMAX | os2.FCF_TASKLIST), inner = ref("HWND");
const frame = WinCreateStdWindow(os2.HWND_DESKTOP, 0, style, "JsClock", "Clock in JavaScript", 0, 0, 1, inner);
check("WinCreateStdWindow", frame && inner.value);
WinSetWindowPos(frame, os2.HWND_TOP, 320, 180, 360, 420, os2.SWP_SIZE | os2.SWP_MOVE | os2.SWP_SHOW | os2.SWP_ACTIVATE | os2.SWP_ZORDER);

setInterval(() => { ticks++; WinInvalidateRect(inner.value, null, false); }, selftest ? 50 : 1000);
let awaited = false;
if (selftest) setTimeout(async () => {
    WinPostMsg(inner.value, os2.WM_COMMAND, ID_COLOURS, 0);
    await new Promise(done => setTimeout(done, 200));
    awaited = true;
    WinPostMsg(inner.value, os2.WM_CLOSE, 0, 0);
}, 200);

messageLoop(hab);
check("WM_PAINT reaches the script", painted > 1);
check("WM_COMMAND reaches the script", palette === (selftest ? 1 : palette));
check("timers and promises go on in the message loop", ticks > 2 && awaited);
WinDestroyWindow(frame);
WinDestroyMsgQueue(hmq);
WinTerminate(hab);
if (selftest) print("clock selftest done");
quit();
