//! Windows' and OS/2's calls, locks, events, threads, memory at addresses.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering::*};

use crate::PTR;

/// WNDCLASSW.
#[repr(C)]
pub struct WndClass {
    pub style: u32,
    pub proc_: usize,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub hinst: usize,
    pub icon: usize,
    pub cursor: usize,
    pub background: usize,
    pub menu: usize,
    pub name: *const u16,
}

/// PAINTSTRUCT.
#[repr(C)]
#[derive(Default)]
pub struct PaintStruct {
    pub hdc: usize,
    pub erase: i32,
    pub rc: [i32; 4],
    pub restore: i32,
    pub update: i32,
    pub reserved: [u8; 32],
}

/// MSG.
#[repr(C)]
#[derive(Default)]
pub struct Msg {
    pub hwnd: usize,
    pub msg: u32,
    pub w: usize,
    pub l: usize,
    pub time: u32,
    pub pt: [i32; 2],
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.OutputDebugStringA"]
    fn OutputDebugStringA(s: *const u8);
    #[link_name = "W32KERN.CreateThread"]
    fn CreateThread(sa: usize, stack: usize, f: usize, arg: usize, flags: u32, tid: *mut u32) -> usize;
    #[link_name = "W32KERN.CloseHandle"]
    pub fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.GetCurrentThreadId"]
    pub fn GetCurrentThreadId() -> u32;
    #[link_name = "W32KERN.GetTickCount"]
    pub fn GetTickCount() -> u32;
    #[link_name = "W32KERN.CreateEventW"]
    pub fn CreateEventW(sa: usize, manual: i32, set: i32, name: usize) -> usize;
    #[link_name = "W32KERN.SetEvent"]
    pub fn SetEvent(h: u32) -> i32;
    #[link_name = "W32KERN.ResetEvent"]
    pub fn ResetEvent(h: u32) -> i32;
    #[link_name = "W32KERN.ReleaseSemaphore"]
    pub fn ReleaseSemaphore(h: u32, n: i32, was: *mut i32) -> i32;
    #[link_name = "W32KERN.WaitForSingleObject"]
    pub fn WaitForSingleObject(h: u32, ms: u32) -> u32;
    #[link_name = "W32KERN.CreateFileW"]
    pub fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, how: u32, attr: u32, template: u32) -> usize;
    #[link_name = "W32KERN.WriteFile"]
    pub fn WriteFile(h: u32, p: *const u8, n: u32, done: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.GlobalAlloc"]
    pub fn GlobalAlloc(flags: u32, n: usize) -> usize;
    #[link_name = "W32KERN.GlobalLock"]
    pub fn GlobalLock(h: usize) -> usize;
    #[link_name = "W32KERN.GlobalUnlock"]
    pub fn GlobalUnlock(h: usize) -> i32;
    #[link_name = "W32KERN.GlobalFree"]
    pub fn GlobalFree(h: usize) -> usize;
    #[link_name = "W32KERN.MultiByteToWideChar"]
    fn MultiByteToWideChar(cp: u32, fl: u32, s: *const u8, n: i32, w: *mut u16, cw: i32) -> i32;
    #[link_name = "W32KERN.WideCharToMultiByte"]
    fn WideCharToMultiByte(cp: u32, fl: u32, w: *const u16, cw: i32, s: *mut u8, n: i32, def: usize, used: usize) -> i32;

    #[link_name = "W32OLE.CoTaskMemAlloc"]
    pub fn CoTaskMemAlloc(n: usize) -> usize;
    #[link_name = "W32OLE.CoTaskMemFree"]
    pub fn CoTaskMemFree(p: usize);
    #[link_name = "W32OLE.SysAllocStringLen"]
    pub fn SysAllocStringLen(s: *const u16, n: u32) -> usize;
    #[link_name = "W32OLE.CoInitializeEx"]
    pub fn CoInitializeEx(p: usize, how: u32) -> u32;
    #[link_name = "W32OLE.CoUninitialize"]
    pub fn CoUninitialize();

    #[link_name = "W32USER.RegisterClassW"]
    pub fn RegisterClassW(wc: *const WndClass) -> u16;
    #[link_name = "W32USER.CreateWindowExW"]
    pub fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: u32, menu: u32, hinst: usize, param: usize) -> usize;
    #[link_name = "W32USER.DestroyWindow"]
    pub fn DestroyWindow(h: u32) -> i32;
    #[link_name = "W32USER.DefWindowProcW"]
    pub fn DefWindowProcW(h: u32, m: u32, w: usize, l: usize) -> usize;
    #[link_name = "W32USER.PostMessageW"]
    pub fn PostMessageW(h: u32, m: u32, w: usize, l: usize) -> i32;
    #[link_name = "W32USER.SendMessageW"]
    pub fn SendMessageW(h: u32, m: u32, w: usize, l: usize) -> usize;
    #[link_name = "W32USER.PostQuitMessage"]
    pub fn PostQuitMessage(code: i32);
    #[link_name = "W32USER.GetMessageW"]
    pub fn GetMessageW(m: *mut Msg, h: u32, lo: u32, hi: u32) -> i32;
    #[link_name = "W32USER.PeekMessageW"]
    pub fn PeekMessageW(m: *mut Msg, h: u32, lo: u32, hi: u32, fl: u32) -> i32;
    #[link_name = "W32USER.TranslateMessage"]
    pub fn TranslateMessage(m: *const Msg) -> i32;
    #[link_name = "W32USER.DispatchMessageW"]
    pub fn DispatchMessageW(m: *const Msg) -> usize;
    #[link_name = "W32USER.IsWindowVisible"]
    pub fn IsWindowVisible(h: u32) -> i32;
    #[link_name = "W32USER.ShowWindow"]
    pub fn ShowWindow(h: u32, cmd: i32) -> i32;
    #[link_name = "W32USER.SetWindowPos"]
    pub fn SetWindowPos(h: u32, after: u32, x: i32, y: i32, w: i32, hh: i32, fl: u32) -> i32;
    #[link_name = "W32USER.SetForegroundWindow"]
    pub fn SetForegroundWindow(h: u32) -> i32;
    #[link_name = "W32USER.SetParent"]
    pub fn SetParent(h: u32, p: u32) -> usize;
    #[link_name = "W32USER.GetParent"]
    pub fn GetParent(h: u32) -> usize;
    #[link_name = "W32USER.GetClientRect"]
    pub fn GetClientRect(h: u32, r: *mut [i32; 4]) -> i32;
    #[link_name = "W32USER.GetWindowRect"]
    pub fn GetWindowRect(h: u32, r: *mut [i32; 4]) -> i32;
    #[link_name = "W32USER.AdjustWindowRectEx"]
    pub fn AdjustWindowRectEx(r: *mut [i32; 4], style: u32, menu: i32, ex: u32) -> i32;
    #[link_name = "W32USER.ScreenToClient"]
    pub fn ScreenToClient(h: u32, p: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.InvalidateRect"]
    pub fn InvalidateRect(h: u32, r: usize, erase: i32) -> i32;
    #[link_name = "W32USER.SetWindowTextW"]
    pub fn SetWindowTextW(h: u32, t: *const u16) -> i32;
    #[link_name = "W32USER.GetWindowTextW"]
    pub fn GetWindowTextW(h: u32, t: *mut u16, n: i32) -> i32;
    #[link_name = "W32USER.GetAsyncKeyState"]
    pub fn GetAsyncKeyState(vk: i32) -> i16;
    #[link_name = "W32USER.LoadCursorW"]
    pub fn LoadCursorW(inst: usize, name: usize) -> usize;
    #[link_name = "W32USER.BeginPaint"]
    pub fn BeginPaint(h: u32, ps: *mut PaintStruct) -> usize;
    #[link_name = "W32USER.EndPaint"]
    pub fn EndPaint(h: u32, ps: *const PaintStruct) -> i32;
    #[link_name = "W32USER.GetDC"]
    pub fn GetDC(h: u32) -> usize;
    #[link_name = "W32USER.ReleaseDC"]
    pub fn ReleaseDC(h: u32, hdc: u32) -> i32;
    #[link_name = "W32USER.PatBlt"]
    pub fn PatBlt(hdc: u32, x: i32, y: i32, w: i32, h: i32, rop: u32) -> i32;
    #[link_name = "W32USER.SetStretchBltMode"]
    pub fn SetStretchBltMode(hdc: u32, m: u32) -> i32;
    #[link_name = "W32USER.StretchDIBits"]
    pub fn StretchDIBits(hdc: u32, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const u8, bmi: *const u8, usage: u32, rop: u32) -> i32;
    #[link_name = "W32USER.OpenClipboard"]
    pub fn OpenClipboard(h: u32) -> i32;
    #[link_name = "W32USER.EmptyClipboard"]
    pub fn EmptyClipboard() -> i32;
    #[link_name = "W32USER.SetClipboardData"]
    pub fn SetClipboardData(f: u32, h: usize) -> usize;
    #[link_name = "W32USER.CloseClipboard"]
    pub fn CloseClipboard() -> i32;
    #[link_name = "W32USER.DialogBoxIndirectParamW"]
    pub fn DialogBoxIndirectParamW(hi: usize, t: *const u8, owner: u32, p: usize, lp: usize) -> isize;
    #[link_name = "W32USER.EndDialog"]
    pub fn EndDialog(h: u32, r: isize) -> i32;
    #[link_name = "W32USER.GetDlgItem"]
    pub fn GetDlgItem(h: u32, id: i32) -> usize;
    #[link_name = "W32USER.EnableWindow"]
    pub fn EnableWindow(h: u32, on: i32) -> i32;
    #[link_name = "W32USER.SetScrollRange"]
    pub fn SetScrollRange(h: u32, bar: i32, lo: i32, hi: i32, draw: i32) -> i32;
    #[link_name = "W32USER.SetScrollPos"]
    pub fn SetScrollPos(h: u32, bar: i32, at: i32, draw: i32) -> i32;
}

#[cfg(target_arch = "x86")]
unsafe extern "stdcall" {
    #[link_name = "W32USER.SetWindowLongW"]
    pub fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize;
    #[link_name = "W32USER.GetWindowLongW"]
    pub fn GetWindowLongPtrW(h: u32, i: i32) -> usize;
}

#[cfg(target_arch = "x86_64")]
unsafe extern "stdcall" {
    #[link_name = "W32USER.SetWindowLongPtrW"]
    pub fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize;
    #[link_name = "W32USER.GetWindowLongPtrW"]
    pub fn GetWindowLongPtrW(h: u32, i: i32) -> usize;
}

pub const WM_DESTROY: u32 = 0x02;
pub const WM_CLOSE: u32 = 0x10;
pub const WM_PAINT: u32 = 0x0f;
pub const WM_ERASEBKGND: u32 = 0x14;
pub const WM_NCDESTROY: u32 = 0x82;
pub const GWL_STYLE: i32 = -16;
pub const GWL_EXSTYLE: i32 = -20;

/// Whether calls worth knowing of are traced (SET W32CAP=1).
pub fn tracing() -> bool {
    static ON: AtomicU32 = AtomicU32::new(2);
    if ON.load(Relaxed) == 2 {
        let mut p: *const u8 = core::ptr::null();
        let on = unsafe { os2::DosScanEnv(c"W32CAP".as_ptr() as _, &mut p) } == 0;
        ON.store(on as u32, Relaxed);
    }
    ON.load(Relaxed) == 1
}

pub fn trace(a: core::fmt::Arguments) {
    let s = alloc::format!("w32cap: {a}\0");
    unsafe { OutputDebugStringA(s.as_ptr()) };
}

#[macro_export]
macro_rules! log {
    ($($a:tt)*) => { if $crate::sys::tracing() { $crate::sys::trace(format_args!($($a)*)) } };
}

// ---- Locks, events, threads ----

/// Data behind a mutex semaphore, made on first use. No other object is
/// called while one is held.
pub struct Lock<T> {
    h: AtomicU32,
    v: UnsafeCell<T>,
}

unsafe impl<T> Sync for Lock<T> {}
unsafe impl<T> Send for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(v: T) -> Self {
        Lock { h: AtomicU32::new(0), v: UnsafeCell::new(v) }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut h = self.h.load(Acquire);
        if h == 0 {
            unsafe { os2::DosCreateMutexSem(core::ptr::null(), &mut h, 0, 0) };
            if let Err(other) = self.h.compare_exchange(0, h, AcqRel, Acquire) {
                unsafe { os2::DosCloseMutexSem(h) };
                h = other;
            }
        }
        unsafe { os2::DosRequestMutexSem(h, u32::MAX) };
        let r = f(unsafe { &mut *self.v.get() });
        unsafe { os2::DosReleaseMutexSem(h) };
        r
    }
}

impl<T> Drop for Lock<T> {
    fn drop(&mut self) {
        let h = *self.h.get_mut();
        if h != 0 {
            unsafe { os2::DosCloseMutexSem(h) };
        }
    }
}

/// An event semaphore that lets one wait through for the posts before it.
pub struct Event(u32);

impl Event {
    pub fn new() -> Event {
        let mut h = 0;
        unsafe { os2::DosCreateEventSem(core::ptr::null(), &mut h, 0, 0) };
        Event(h)
    }

    pub fn post(&self) {
        unsafe { os2::DosPostEventSem(self.0) };
    }

    /// Wait up to `ms`; whether it was posted.
    pub fn wait(&self, ms: u32) -> bool {
        let mut n = 0;
        let ok = unsafe { os2::DosWaitEventSem(self.0, ms) } == 0;
        if ok {
            unsafe { os2::DosResetEventSem(self.0, &mut n) };
        }
        ok
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe { os2::DosCloseEventSem(self.0) };
    }
}

// A Win32 thread's stack is 4-byte aligned, as Windows'; Rust wants 16.
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl rs2_cap_thread",
    "rs2_cap_thread:",
    "push ebp",
    "mov ebp, esp",
    "and esp, -16",
    "sub esp, 16",
    "mov eax, [ebp+8]",
    "mov [esp], eax",
    "call {f}",
    "mov esp, ebp",
    "pop ebp",
    "ret 4",
    f = sym thread_start,
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn rs2_cap_thread();
}

type Job = Box<dyn FnOnce()>;

unsafe extern "C" fn thread_start(p: *mut Job) -> u32 {
    (unsafe { *Box::from_raw(p) })();
    0
}

/// Run `f` on a Win32 thread of its own (the program's functions may be
/// called on it).
pub fn spawn(f: impl FnOnce() + 'static) -> bool {
    let p = Box::into_raw(Box::new(Box::new(f) as Job));
    #[cfg(target_arch = "x86")]
    let entry = rs2_cap_thread as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let entry = thread_start as *const () as usize;
    let mut tid = 0;
    let h = unsafe { CreateThread(0, 0, entry, p as usize, 0, &mut tid) };
    if h == 0 {
        drop(unsafe { Box::from_raw(p) });
        return false;
    }
    unsafe { CloseHandle(h as u32) };
    true
}

/// The time in units of 100 ns.
pub fn now() -> i64 {
    static HZ: AtomicU32 = AtomicU32::new(0);
    let mut t = 0u64;
    let mut hz = HZ.load(Relaxed);
    unsafe {
        if hz == 0 {
            os2::DosTmrQueryFreq(&mut hz);
            HZ.store(hz, Relaxed);
        }
        os2::DosTmrQueryTime(&mut t);
    }
    let hz = hz.max(1) as u64;
    (t / hz * 10_000_000 + t % hz * 10_000_000 / hz) as i64
}

// ---- Memory at addresses ----

pub fn rd(p: usize, off: usize) -> u32 {
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

pub fn wr(p: usize, off: usize, v: u32) {
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

/// An address or a handle.
pub fn rdp(p: usize, off: usize) -> usize {
    unsafe { ((p + off) as *const usize).read_unaligned() }
}

pub fn wrp(p: usize, off: usize, v: usize) {
    unsafe { ((p + off) as *mut usize).write_unaligned(v) }
}

pub fn bytes<'a>(p: usize, n: usize) -> &'a [u8] {
    if p == 0 || n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p as *const u8, n) } }
}

pub fn put_bytes(p: usize, v: &[u8]) {
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), p as *mut u8, v.len()) };
}

/// Write an out parameter, if there is one.
pub fn put<T>(p: *mut T, v: T) {
    if !p.is_null() {
        unsafe { p.write_unaligned(v) };
    }
}

// ---- Strings ----

pub fn wz(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The UTF-16 string at `p`, without its 0.
pub fn wide_at(p: *const u16) -> Vec<u16> {
    let mut v = Vec::new();
    let mut i = p;
    while !p.is_null() {
        let c = unsafe { i.read_unaligned() };
        if c == 0 {
            break;
        }
        v.push(c);
        i = unsafe { i.add(1) };
    }
    v
}

/// The string at `p`, in the ANSI code page or UTF-16, as UTF-16 with its 0.
pub fn text_at(p: usize, wide: bool) -> Vec<u16> {
    let mut v = Vec::new();
    if p != 0 && wide {
        v = wide_at(p as *const u16);
    } else if p != 0 {
        let n = unsafe { MultiByteToWideChar(0, 0, p as *const u8, -1, core::ptr::null_mut(), 0) }.max(1);
        v.resize(n as usize, 0);
        unsafe { MultiByteToWideChar(0, 0, p as *const u8, -1, v.as_mut_ptr(), n) };
        v.pop();
    }
    v.push(0);
    v
}

/// A string for a program: in the ANSI code page or UTF-16, with its 0.
pub fn to_text(s: &str, wide: bool) -> Vec<u8> {
    let w = wz(s);
    if wide {
        return w.iter().flat_map(|c| c.to_le_bytes()).collect();
    }
    let n = unsafe { WideCharToMultiByte(0, 0, w.as_ptr(), -1, core::ptr::null_mut(), 0, 0, 0) }.max(1);
    let mut b = alloc::vec![0u8; n as usize];
    unsafe { WideCharToMultiByte(0, 0, w.as_ptr(), -1, b.as_mut_ptr(), n, 0, 0) };
    b
}

/// Put a string in a buffer of `n` characters, cut short to fit.
pub fn give_text(p: usize, n: usize, s: &str, wide: bool) -> bool {
    if p == 0 || n == 0 {
        return false;
    }
    let unit = 1 + wide as usize;
    let b = to_text(s, wide);
    let k = b.len().min(n * unit);
    put_bytes(p, &b[..k]);
    put_bytes(p + k - unit, &[0, 0][..unit]);
    true
}

/// A copy of UTF-16 text in CoTaskMemAlloc's memory.
pub fn task_text(s: &[u16]) -> usize {
    let p = unsafe { CoTaskMemAlloc((s.len() + 1) * 2) };
    if p != 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), p as *mut u16, s.len());
            *(p as *mut u16).add(s.len()) = 0;
        }
    }
    p
}

pub fn lossy(s: &[u16]) -> String {
    String::from_utf16_lossy(s.split(|&c| c == 0).next().unwrap_or(&[]))
}

/// The window structure's address kept with a window (its first extra
/// bytes).
pub fn kept(h: u32) -> usize {
    unsafe { GetWindowLongPtrW(h, 0) }
}

pub fn keep(h: u32, v: usize) {
    unsafe { SetWindowLongPtrW(h, 0, v) };
}

/// A class of windows, registered once.
pub fn register(name: &str, proc_: usize) {
    let n = wz(name);
    let wc = WndClass {
        // CS_GLOBALCLASS, CS_DBLCLKS.
        style: 0x4008,
        proc_,
        cls_extra: 0,
        wnd_extra: PTR as i32,
        hinst: crate::hmod(),
        icon: 0,
        cursor: unsafe { LoadCursorW(0, 32512) },
        background: 0,
        menu: 0,
        name: n.as_ptr(),
    };
    unsafe { RegisterClassW(&wc) };
}
