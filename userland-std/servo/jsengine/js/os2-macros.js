// The module os2: what are macros in <os2.h>, and a message loop. All but
// this file is generated (tools/scripts/gen_api64.py).

import * as api from "os2";
import * as ffi from "ffi";

export const NULLHANDLE = 0, TRUE = 1, FALSE = 0;

// MPARAM and MRESULT. Where one is wanted, a number, a string or a structure
// can be given as it is.
const u16 = v => v & 0xffff, u32 = v => v >>> 0;
const low = v => typeof v === "bigint" ? Number(v & 0xffffffffn) : v % 0x100000000 >>> 0;
export const MPVOID = 0;
export const MPFROMP = p => p, MRFROMP = p => p;
export const MPFROMHWND = u32, MPFROMLONG = u32, MRFROMLONG = u32;
export const MPFROMSHORT = u16, MPFROMCHAR = u16, MRFROMSHORT = u16;
export const MPFROM2SHORT = (a, b) => (u16(a) | b << 16) >>> 0, MRFROM2SHORT = MPFROM2SHORT;
export const MPFROMSH2CH = (s, a, b) => (u16(s) | (a & 0xff) << 16 | b << 24) >>> 0;
export const PVOIDFROMMP = p => p, PVOIDFROMMR = p => p;
export const HWNDFROMMP = low, LONGFROMMP = low, LONGFROMMR = low;
export const SHORT1FROMMP = v => low(v) & 0xffff, SHORT2FROMMP = v => low(v) >>> 16;
export const SHORT1FROMMR = SHORT1FROMMP, SHORT2FROMMR = SHORT2FROMMP;
export const CHAR1FROMMP = v => low(v) & 0xff, CHAR2FROMMP = v => low(v) >>> 8 & 0xff;
export const CHAR3FROMMP = v => low(v) >>> 16 & 0xff, CHAR4FROMMP = v => low(v) >>> 24;
export const MAKEULONG = MPFROM2SHORT, MAKELONG = (l, h) => u16(l) | h << 16, MAKEFIXED = (i, f) => MAKELONG(f, i);
export const MAKEUSHORT = (l, h) => l & 0xff | (h & 0xff) << 8;
export const LOUCHAR = v => v & 0xff, HIUCHAR = v => v >>> 8 & 0xff, LOUSHORT = u16, HIUSHORT = v => v >>> 16;

// Controls.
const LONG = v => low(v) | 0;
export const WinCheckButton = (dlg, id, state) => low(api.WinSendDlgItemMsg(dlg, id, api.BM_SETCHECK, u16(state), 0));
export const WinQueryButtonCheckstate = (dlg, id) => low(api.WinSendDlgItemMsg(dlg, id, api.BM_QUERYCHECK, 0, 0));
export const WinEnableControl = (dlg, id, on) => api.WinEnableWindow(api.WinWindowFromID(dlg, id), on);
export const WinIsControlEnabled = (dlg, id) => api.WinIsWindowEnabled(api.WinWindowFromID(dlg, id));
export const WinInsertLboxItem = (box, index, text) => LONG(api.WinSendMsg(box, api.LM_INSERTITEM, u32(index), text));
export const WinQueryLboxCount = box => LONG(api.WinSendMsg(box, api.LM_QUERYITEMCOUNT, 0, 0));
export const WinQueryLboxSelectedItem = box => LONG(api.WinSendMsg(box, api.LM_QUERYSELECTION, u32(api.LIT_FIRST), 0));
export const WinDeleteLboxItem = (box, index) => LONG(api.WinSendMsg(box, api.LM_DELETEITEM, u32(index), 0));
const item = (menu, id, attribute, on) => low(api.WinSendMsg(menu, api.MM_SETITEMATTR, MPFROM2SHORT(id, 1), MPFROM2SHORT(attribute, on ? attribute : 0)));
export const WinCheckMenuItem = (menu, id, on) => item(menu, id, api.MIA_CHECKED, on);
export const WinEnableMenuItem = (menu, id, on) => item(menu, id, api.MIA_DISABLED, !on);
export const WinIsMenuItemChecked = (menu, id) => low(api.WinSendMsg(menu, api.MM_QUERYITEMATTR, MPFROM2SHORT(id, 1), api.MIA_CHECKED));

/**
 * The message loop of a PM program, until WM_QUIT. Promises and timers
 * (setTimeout...) go on in it, as they do not while a script waits in
 * WinGetMsg itself.
 */
export function messageLoop(hab) {
    const msg = new api.QMSG();
    let timer = 0;
    for (;;) {
        const next = ffi.turn();
        if (timer) api.WinStopTimer(hab, 0, timer);
        timer = next < 0 ? 0 : api.WinStartTimer(hab, 0, 0, Math.max(next, 1));
        if (!api.WinGetMsg(hab, msg, 0, 0, 0)) break;
        if (!(timer && msg.hwnd === 0 && msg.msg === api.WM_TIMER)) api.WinDispatchMsg(hab, msg);
    }
    if (timer) api.WinStopTimer(hab, 0, timer);
    return 0;
}
