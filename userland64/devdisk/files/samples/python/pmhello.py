# A Presentation Manager program in Python: pythonw pmhello.py
# (PYTHONW.EXE is Python as a PM program.) With /T it closes its window
# after a second.
import sys
import os2
from os2 import PMWIN as win


@os2.wndproc
def client(hwnd, msg, mp1, mp2):
    if msg == os2.WM_PAINT:
        rect = os2.RECTL()
        hps = win.WinBeginPaint(hwnd, 0, None)
        win.WinQueryWindowRect(hwnd, rect)
        win.WinFillRect(hps, rect, os2.CLR_WHITE)
        win.WinDrawText(hps, -1, "Hello from Python!", rect, os2.CLR_DARKBLUE, os2.CLR_WHITE,
                        os2.DT_CENTER | os2.DT_VCENTER)
        win.WinEndPaint(hps)
        return 0
    if msg == os2.WM_TIMER:
        win.WinPostMsg(hwnd, os2.WM_CLOSE, 0, 0)
        return 0
    return win.WinDefWindowProc(hwnd, msg, mp1, mp2)


hab = win.WinInitialize(0)
hmq = win.WinCreateMsgQueue(hab, 0)
if not hmq:
    sys.exit("No Presentation Manager here: start this with pythonw")
win.WinRegisterClass(hab, "PyHello", client, os2.CS_SIZEREDRAW, 0)
flags = os2.ULONG(os2.FCF_TITLEBAR | os2.FCF_SYSMENU | os2.FCF_SIZEBORDER | os2.FCF_MINMAX
                  | os2.FCF_SHELLPOSITION | os2.FCF_TASKLIST)
hwnd = os2.HWND()
frame = win.WinCreateStdWindow(os2.HWND_DESKTOP, os2.WS_VISIBLE, flags, "PyHello", "Python", 0, 0, 0, hwnd)
if "/T" in sys.argv:
    win.WinStartTimer(hab, hwnd.value, 1, 1000)
msg = os2.QMSG()
while win.WinGetMsg(hab, msg, 0, 0, 0):
    win.WinDispatchMsg(hab, msg)
win.WinDestroyWindow(frame)
win.WinDestroyMsgQueue(hmq)
win.WinTerminate(hab)
sys.exit(0 if frame else 1)
