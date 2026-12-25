"""OS/2's functions from Python (rs2's own module; docs/PYTHON.md).

    import os2
    info = (os2.ULONG * 1)()
    os2.DOSCALLS.DosQuerySysInfo(os2.QSV_BOOT_DRIVE, os2.QSV_BOOT_DRIVE, info, 4)
    os2.DOSCALLS.DosBeep(440, 100)

DOSCALLS, PMWIN and PMGPI are here; os2.Dll(name) gives another DLL's
functions. An argument may be

    int, bool, None     a number or handle (None: 0)
    str, bytes          a string, with its terminating zero (str: in the
                        process's code page)
    a ctypes object     its address: Structure, Union, array, c_uint32(), ...
    a function made with os2.wndproc, os2.CALLBACK(...) or ctypes.CFUNCTYPE

Most of OS/2's functions take no address above 4 GB, where Python's objects
are: strings and ctypes objects are copied to memory below for the time of
the call, and ctypes objects back after it. For memory that OS/2 keeps,
use os2.low(type), a ctypes object that stays there.

A function returns a ULONG; os2.signed(n) makes a LONG of it.
"""
import ctypes as _c
import sys as _sys
import threading as _threading
import traceback as _traceback
from ctypes import c_uint8, c_uint16, c_uint32, c_int16, c_int32, c_uint64, c_char, Structure, sizeof

BYTE, USHORT, SHORT, ULONG, LONG = c_uint8, c_uint16, c_int16, c_uint32, c_int32
HWND = HAB = HMQ = HPS = LHANDLE = BOOL = c_uint32
MPARAM = MRESULT = c_uint64


class POINTL(Structure):
    _fields_ = [("x", LONG), ("y", LONG)]


class SIZEL(Structure):
    _fields_ = [("cx", LONG), ("cy", LONG)]


class RECTL(Structure):
    _fields_ = [("xLeft", LONG), ("yBottom", LONG), ("xRight", LONG), ("yTop", LONG)]


class QMSG(Structure):
    _fields_ = [("hwnd", HWND), ("msg", ULONG), ("mp1", MPARAM), ("mp2", MPARAM),
                ("time", ULONG), ("ptl", POINTL), ("reserved", ULONG)]


class SWP(Structure):
    _fields_ = [("fl", ULONG), ("cy", LONG), ("cx", LONG), ("y", LONG), ("x", LONG),
                ("hwndInsertBehind", HWND), ("hwnd", HWND), ("ulReserved1", ULONG), ("ulReserved2", ULONG)]


# A few of the constants; the others are in the C headers (sdk\include).
QSV_BOOT_DRIVE, QSV_VERSION_MAJOR, QSV_VERSION_MINOR, QSV_MS_COUNT = 5, 11, 12, 14
HWND_DESKTOP, NULLHANDLE = 1, 0
FCF_TITLEBAR, FCF_SYSMENU, FCF_MENU, FCF_SIZEBORDER = 1, 2, 4, 8
FCF_MINMAX, FCF_VERTSCROLL, FCF_HORZSCROLL = 0x30, 0x40, 0x80
FCF_SHELLPOSITION, FCF_TASKLIST = 0x400, 0x800
CS_MOVENOTIFY, CS_SIZEREDRAW, CS_HITTEST, CS_SYNCPAINT = 1, 4, 8, 0x02000000
WS_VISIBLE = 0x80000000
WM_CREATE, WM_DESTROY, WM_SIZE, WM_PAINT, WM_TIMER = 1, 2, 7, 0x23, 0x24
WM_COMMAND, WM_CLOSE, WM_QUIT, WM_CHAR = 0x20, 0x29, 0x2A, 0x7A
WM_MOUSEMOVE, WM_BUTTON1DOWN, WM_BUTTON1UP, WM_BUTTON2DOWN = 0x70, 0x71, 0x72, 0x74
CLR_WHITE, CLR_BLACK, CLR_BACKGROUND, CLR_BLUE, CLR_RED, CLR_PINK, CLR_GREEN = -2, -1, 0, 1, 2, 3, 4
CLR_CYAN, CLR_YELLOW, CLR_NEUTRAL, CLR_DARKGRAY, CLR_DARKBLUE, CLR_DARKRED = 5, 6, 7, 8, 9, 10
DT_LEFT, DT_CENTER, DT_RIGHT, DT_VCENTER, DT_BOTTOM, DT_ERASERECT = 0, 0x100, 0x200, 0x400, 0x800, 0x8000
MB_OK, MB_OKCANCEL, MB_YESNO, MB_ERROR, MB_INFORMATION, MB_MOVEABLE = 0, 1, 4, 0x40, 0x30, 0x4000
MBID_OK, MBID_CANCEL, MBID_YES, MBID_NO = 1, 2, 6, 7

_PAG = 0x13         # PAG_READ | PAG_WRITE | PAG_COMMIT
_doscalls = _c.CDLL("DOSCALLS")


def _allocate(size):
    """Zeroed memory below 4 GB."""
    p = _c.c_void_p()
    rc = _doscalls.DosAllocMem(_c.byref(p), _c.c_uint64(size), _c.c_uint64(_PAG))
    if rc:
        raise MemoryError(f"DosAllocMem: error {rc}")
    return p.value


class _Low:
    def __init__(self, size):
        self.address = _allocate(size)

    def __del__(self, free=_doscalls.DosFreeMem, p=_c.c_void_p):
        free(p(self.address))


def low(type, *values):
    """A ctypes object of a type, in memory below 4 GB as long as it is in use."""
    memory = _Low(max(sizeof(type), 1))
    o = type.from_address(memory.address)
    o._os2_memory = memory
    if values:
        _c.memmove(memory.address, _c.byref(type(*values)), sizeof(type))
    return o


def codepage():
    """The process's code page, as a codec's name."""
    v = (ULONG * 1)()
    n = ULONG()
    if DOSCALLS.DosQueryCp(4, v, n) or not v[0]:
        return "cp850"
    return "utf-8" if v[0] == 1208 else f"cp{v[0]}"


class _Stack(_threading.local):
    """Each thread's memory for arguments. Calls nest (a window procedure
    runs inside WinDispatchMsg), so it is a stack."""
    SIZE = 0x40000

    def __init__(self):
        self.memory = _Low(self.SIZE)
        self.used = 0


_stack = _Stack()
_data = (Structure, _c.Union, _c.Array, _c._SimpleCData)


class Function:
    def __init__(self, dll, name):
        self._f = dll[name]
        self._f.restype = ULONG
        self.__name__ = name

    def __call__(self, *args):
        start = _stack.used
        out, back, keep = [], [], []

        def place(size):
            at = (_stack.used + 15) & ~15
            if at + size > _stack.SIZE:
                m = _Low(size)
                keep.append(m)
                return m.address
            _stack.used = at + size
            return _stack.memory.address + at

        try:
            for a in args:
                if a is None:
                    a = 0
                if isinstance(a, int):
                    v = a & 0xFFFFFFFFFFFFFFFF
                elif isinstance(a, (str, bytes, bytearray)):
                    if isinstance(a, str):
                        a = a.encode(codepage(), "replace")
                    v = place(len(a) + 1)
                    _c.memmove(v, bytes(a) + b"\0", len(a) + 1)
                elif isinstance(a, _c._CFuncPtr):
                    v = _c.cast(a, _c.c_void_p).value or 0
                elif isinstance(a, _c._Pointer):
                    v = _c.cast(a, _c.c_void_p).value or 0
                elif isinstance(a, _data):
                    v = _c.addressof(a)
                    size = sizeof(a)
                    if v + size > 0xFFFFFFFF:
                        high, v = v, place(size)
                        _c.memmove(v, high, size)
                        back.append((high, v, size))
                else:
                    raise TypeError(f"{self.__name__}: {type(a).__name__} is no argument for OS/2")
                out.append(c_uint64(v))
            r = self._f(*out)
            for high, v, size in back:
                _c.memmove(high, v, size)
            return r
        finally:
            _stack.used = start

    def __repr__(self):
        return f"<os2 function {self.__name__}>"


class Dll:
    """A DLL's functions, as attributes (or [name])."""

    def __init__(self, name):
        self._dll = _c.CDLL(name)

    def __getattr__(self, name):
        if name.startswith("__"):
            raise AttributeError(name)
        f = Function(self._dll, name)
        setattr(self, name, f)
        return f

    __getitem__ = __getattr__


def CALLBACK(result, *args):
    """The type of a function that OS/2 calls."""
    return _c.CFUNCTYPE(result, *args)


_WNDPROC = _c.CFUNCTYPE(MRESULT, HWND, ULONG, MPARAM, MPARAM)


def wndproc(f):
    """Makes a window or dialog procedure of f(hwnd, msg, mp1, mp2)."""
    def call(hwnd, msg, mp1, mp2):
        try:
            return int(f(hwnd, msg, mp1, mp2) or 0) & 0xFFFFFFFF
        except Exception:
            if _sys.stderr:
                _traceback.print_exc()
            return 0
    return _WNDPROC(call)


def signed(n):
    """The LONG of a ULONG."""
    return LONG(n).value


def SHORT1FROMMP(mp):
    return mp & 0xFFFF


def SHORT2FROMMP(mp):
    return mp >> 16 & 0xFFFF


def MPFROM2SHORT(a, b):
    return a & 0xFFFF | (b & 0xFFFF) << 16


DOSCALLS = Dll("DOSCALLS")


def __getattr__(name):
    # (PM is loaded only by programs that use it.)
    if name in ("PMWIN", "PMGPI"):
        d = globals()[name] = Dll("PMWIN")
        return d
    raise AttributeError(f"module 'os2' has no attribute {name!r}")
