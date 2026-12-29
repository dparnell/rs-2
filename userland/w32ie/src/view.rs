//! The control's window and the page in it: WebRS2 (`WEB.EXE -embed`,
//! userland-std/web/src/embed.rs) runs as a process of its own, with its
//! page view a PM child of the control's window, and talks to the control
//! over a duplex named pipe in lines of UTF-8 text.
//!
//! A thread reads the pipe and posts each line to the control's window;
//! the window's thread, the container's, turns them into events.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::browser::{self, Browser, Rect, READYSTATE_COMPLETE, READYSTATE_LOADING};
use crate::com::*;
use crate::{log, PTR};

#[derive(Default)]
pub struct View {
    /// The control's window ("Shell Embedding").
    pub hwnd: u32,
    /// The pipe to WebRS2 (an OS/2 handle; 0: none).
    pipe: u32,
    /// WebRS2's window, once it has said `ready`.
    page: u32,
    /// Lines for WebRS2 until it is ready.
    queue: Vec<String>,
    /// Where the window is in its parent: left, top, right, bottom.
    pos: [i32; 4],
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.RegisterClassW"]
    fn RegisterClassW(wc: *const WndClass) -> u16;
    #[link_name = "W32USER.CreateWindowExW"]
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: u32, menu: u32, hinst: usize, param: usize) -> usize;
    #[link_name = "W32USER.DestroyWindow"]
    fn DestroyWindow(h: u32) -> i32;
    #[link_name = "W32USER.DefWindowProcW"]
    fn DefWindowProcW(h: u32, m: u32, w: usize, l: usize) -> usize;
    #[link_name = "W32USER.PostMessageW"]
    fn PostMessageW(h: u32, m: u32, w: usize, l: usize) -> i32;
    #[link_name = "W32USER.MoveWindow"]
    fn MoveWindow(h: u32, x: i32, y: i32, w: i32, h2: i32, repaint: i32) -> i32;
    #[link_name = "W32USER.ShowWindow"]
    fn ShowWindow(h: u32, cmd: i32) -> i32;
    #[link_name = "W32USER.SetFocus"]
    fn SetFocus(h: u32) -> usize;
    #[link_name = "W32USER.BeginPaint"]
    fn BeginPaint(h: u32, ps: *mut PaintStruct) -> usize;
    #[link_name = "W32USER.EndPaint"]
    fn EndPaint(h: u32, ps: *const PaintStruct) -> i32;
    #[link_name = "W32USER.FillRect"]
    fn FillRect(hdc: u32, r: *const Rect, br: u32) -> i32;
    #[link_name = "W32USER.GetStockObject"]
    fn GetStockObject(i: i32) -> usize;
    #[link_name = "W32USER.Rs2W32PmWindow"]
    fn Rs2W32PmWindow(h: u32, frame: u32) -> u32;
    #[link_name = "W32KERN.CreateThread"]
    fn CreateThread(sa: usize, stack: usize, f: usize, arg: usize, flags: u32, tid: *mut u32) -> usize;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.GetCurrentProcessId"]
    fn GetCurrentProcessId() -> u32;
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

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2IeProc")]
    fn __w32t_Rs2IeProc();
}

#[repr(C)]
struct WndClass {
    style: u32,
    proc_: usize,
    cls_extra: i32,
    wnd_extra: i32,
    hinst: usize,
    icon: usize,
    cursor: usize,
    background: usize,
    menu: usize,
    name: usize,
}

/// PAINTSTRUCT.
#[repr(C)]
#[derive(Default)]
struct PaintStruct {
    hdc: usize,
    erase: i32,
    rc: Rect,
    restore: i32,
    update: i32,
    reserved: [u8; 32],
}

/// OLEINPLACEFRAMEINFO.
#[repr(C)]
#[derive(Default)]
struct FrameInfo {
    cb: u32,
    mdi: i32,
    frame: usize,
    accel: usize,
    n_accel: u32,
}

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WM_DESTROY: u32 = 0x0002;
const WM_SIZE: u32 = 0x0005;
const WM_SETFOCUS: u32 = 0x0007;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
/// A line from WebRS2: wParam the pipe it came on, lParam a boxed
/// Vec<u8> (0: the pipe ended).
pub const WM_LINE: u32 = 0x8000 + 0x1E1;
/// What the program wrote into the document goes to the page.
const WM_FLUSH: u32 = 0x8000 + 0x1E2;

fn class_name() -> Wide {
    wz(&w("Shell Embedding"))
}

fn register() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let name = class_name();
    let wc = WndClass {
        style: 0,
        proc_: __w32t_Rs2IeProc as *const () as usize,
        cls_extra: 0,
        wnd_extra: PTR as i32,
        hinst: crate::hmod(),
        icon: 0,
        cursor: 0,
        background: 0,
        menu: 0,
        name: name.as_ptr() as usize,
    };
    unsafe { RegisterClassW(&wc) };
}

/// In-place activation: the window, in the site's window, and WebRS2 in it.
pub fn activate(b: &Browser, parent_hint: u32, pos_hint: Option<Rect>) -> u32 {
    if b.st().view.hwnd != 0 {
        show(b, true);
        return S_OK;
    }
    let site = b.st().site.clone();
    let ipsite = b.st().ipsite.clone().or_else(|| site.as_ref().and_then(|s| query(s.get(), &IID_IOLEINPLACESITE)));
    let mut parent = 0usize;
    let mut pos = pos_hint.unwrap_or_default();
    if let Some(ip) = &ipsite {
        if call(ip.get(), 5, &[]) != S_OK {
            log!("CanInPlaceActivate: no");
            return E_FAIL;
        }
        call(ip.get(), 6, &[]);
        call(ip.get(), 3, &[&mut parent as *mut usize as usize]);
        let (mut frame, mut doc) = (0usize, 0usize);
        let (mut p, mut clip) = (Rect::default(), Rect::default());
        let mut fi = FrameInfo { cb: size_of::<FrameInfo>() as u32, ..Default::default() };
        let r = call(ip.get(), 8, &[&mut frame as *mut usize as usize, &mut doc as *mut usize as usize, &mut p as *mut Rect as usize, &mut clip as *mut Rect as usize, &mut fi as *mut FrameInfo as usize]);
        if !failed(r) && p.r > p.l {
            pos = p;
        }
        release(frame);
        release(doc);
    }
    let mut parent = parent as u32;
    if parent == 0 {
        parent = parent_hint;
    }
    if parent == 0 {
        log!("activate: no window to be in");
        return E_FAIL;
    }
    register();
    let visible = b.st().props.iter().find(|p| p.0 == 402).is_none_or(|p| p.1 != 0);
    let style = WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | if visible { WS_VISIBLE } else { 0 };
    let h = unsafe { CreateWindowExW(0, class_name().as_ptr(), core::ptr::null(), style, pos.l, pos.t, pos.r - pos.l, pos.b - pos.t, parent, 0, crate::hmod(), 0) } as u32;
    log!("activate: window {h:#x} in {parent:#x} at {},{} {}x{}", pos.l, pos.t, pos.r - pos.l, pos.b - pos.t);
    if h == 0 {
        return E_FAIL;
    }
    unsafe { SetWindowLongPtrW(h, 0, b as *const Browser as usize) };
    let st = b.st();
    st.ipsite = ipsite;
    st.view.hwnd = h;
    st.view.pos = [pos.l, pos.t, pos.r, pos.b];
    start(b);
    S_OK
}

pub fn ui_activate(b: &Browser) {
    let st = b.st();
    if st.view.hwnd == 0 {
        return;
    }
    if !st.ui_active {
        st.ui_active = true;
        if let Some(ip) = st.ipsite.clone() {
            call(ip.get(), 7, &[]);
            let (mut frame, mut doc) = (0usize, 0usize);
            let (mut p, mut clip) = (Rect::default(), Rect::default());
            let mut fi = FrameInfo { cb: size_of::<FrameInfo>() as u32, ..Default::default() };
            call(ip.get(), 8, &[&mut frame as *mut usize as usize, &mut doc as *mut usize as usize, &mut p as *mut Rect as usize, &mut clip as *mut Rect as usize, &mut fi as *mut FrameInfo as usize]);
            let frame = Ref::take(frame);
            release(doc);
            if let Some(f) = &frame {
                // IOleInPlaceUIWindow::SetActiveObject
                call(f.get(), 8, &[b.unk() + browser::OFF_IPAO, 0]);
            }
            b.st().frame = frame;
        }
    }
    unsafe { SetFocus(b.st().view.hwnd) };
}

pub fn ui_deactivate(b: &Browser) {
    let st = b.st();
    if !st.ui_active {
        return;
    }
    st.ui_active = false;
    if let Some(f) = st.frame.take() {
        call(f.get(), 8, &[0, 0]);
    }
    if let Some(ip) = st.ipsite.clone() {
        call(ip.get(), 10, &[0]);
    }
}

/// Out of the container's window: WebRS2 ends.
pub fn deactivate(b: &Browser) {
    ui_deactivate(b);
    let h = b.st().view.hwnd;
    stop(b);
    if h != 0 {
        unsafe {
            SetWindowLongPtrW(h, 0, 0);
            DestroyWindow(h);
        }
        b.st().view.hwnd = 0;
    }
    // (Also when the container's window went first.)
    if let Some(ip) = b.st().ipsite.take() {
        call(ip.get(), 11, &[]);
    }
}

/// The object goes: WebRS2 and the window with it.
pub fn close(b: &Browser) {
    deactivate(b);
}

pub fn show(b: &Browser, on: bool) {
    let h = b.st().view.hwnd;
    if h != 0 {
        unsafe { ShowWindow(h, if on { 5 } else { 0 }) };
    }
}

pub fn place(b: &Browser, r: [i32; 4]) {
    let st = b.st();
    st.view.pos = r;
    if st.view.hwnd != 0 {
        unsafe { MoveWindow(st.view.hwnd, r[0], r[1], r[2] - r[0], r[3] - r[1], 1) };
    }
}

pub fn rect(b: &Browser) -> [i32; 4] {
    b.st().view.pos
}

pub fn fill_white(hdc: u32, r: Rect) {
    unsafe { FillRect(hdc, &r, GetStockObject(0) as u32) };
}

// ---- WebRS2 ----

#[repr(C)]
#[derive(Default)]
struct ResultCodes {
    code: u32,
    result: u32,
}

/// WebRS2's program: W32IEVIEW names another (tests), else the boot
/// drive's OS2\APPS\WEB.EXE.
fn program() -> Vec<u8> {
    let mut p: *const u8 = core::ptr::null();
    if unsafe { os2::DosScanEnv(b"W32IEVIEW\0".as_ptr(), &mut p) } == 0 && !p.is_null() {
        let mut v = Vec::new();
        let mut i = 0;
        while unsafe { *p.add(i) } != 0 {
            v.push(unsafe { *p.add(i) });
            i += 1;
        }
        return v;
    }
    let mut drive = 3u32;
    unsafe { os2::DosQuerySysInfo(5, 5, &mut drive, 4) };
    let mut v = alloc::vec![b'@' + drive as u8];
    v.extend_from_slice(b":\\OS2\\APPS\\WEB.EXE");
    v
}

/// The pipe, WebRS2, and the thread that reads what it says.
fn start(b: &Browser) {
    static N: AtomicU32 = AtomicU32::new(0);
    let st = b.st();
    let name = alloc::format!("\\PIPE\\RS2IE\\{:X}.{}\0", unsafe { GetCurrentProcessId() }, N.fetch_add(1, Ordering::SeqCst));
    let mut pipe = 0u32;
    // NP_ACCESS_DUPLEX | NP_NOINHERIT; NP_WAIT | byte mode | 1 instance.
    let r = unsafe { os2::DosCreateNPipe(name.as_ptr(), &mut pipe, 0x0082, 0x0001, 8192, 8192, 0) };
    if r != 0 {
        log!("DosCreateNPipe {}: {r}", name.trim_end_matches('\0'));
        return;
    }
    let pm = unsafe { Rs2W32PmWindow(st.view.hwnd, 0) };
    let prog = program();
    let mut args = Vec::new();
    args.extend_from_slice(b"WEB.EXE\0");
    args.extend_from_slice(alloc::format!("-embed {pm} {}", name.trim_end_matches('\0')).as_bytes());
    args.extend_from_slice(b"\0\0");
    let mut path = prog.clone();
    path.push(0);
    let mut fail = [0u8; 260];
    let mut res = ResultCodes::default();
    // EXEC_ASYNC
    let r = unsafe { os2::DosExecPgm(fail.as_mut_ptr(), fail.len() as u32, 1, args.as_ptr(), core::ptr::null(), &mut res as *mut ResultCodes as *mut _, path.as_ptr()) };
    log!("{} -embed {pm}: {r}", String::from_utf8_lossy(&prog));
    if r != 0 {
        unsafe { os2::DosClose(pipe) };
        return;
    }
    st.view.pipe = pipe;
    st.view.page = 0;
    let arg = Box::into_raw(Box::new((pipe, st.view.hwnd))) as usize;
    let t = unsafe { CreateThread(0, 0x10000, __iev_reader as *const () as usize, arg, 0, core::ptr::null_mut()) };
    if t != 0 {
        unsafe { CloseHandle(t as u32) };
    }
}

/// WebRS2 is told to end, and the pipe closed.
fn stop(b: &Browser) {
    let st = b.st();
    if st.view.pipe != 0 {
        if st.view.page != 0 {
            write(st.view.pipe, "quit\n");
        }
        unsafe { os2::DosClose(st.view.pipe) };
    }
    st.view.pipe = 0;
    st.view.page = 0;
    st.view.queue.clear();
}

fn write(pipe: u32, s: &str) -> bool {
    let mut n = 0u32;
    unsafe { os2::DosWrite(pipe, s.as_ptr(), s.len() as u32, &mut n) == 0 }
}

/// Tell WebRS2 something (when it is ready; until then the lines wait).
/// A field of a line: backslash, tab, line feed and carriage return as
/// `\\`, `\t`, `\n`, `\r` (WebRS2's embed.rs).
fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\t' => o.push_str("\\t"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    o
}

fn unescape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('t') => o.push('\t'),
            Some('n') => o.push('\n'),
            Some('r') => o.push('\r'),
            Some(c) => o.push(c),
            None => {}
        }
    }
    o
}

/// Whether WebRS2 is there to ask.
pub fn connected(b: &Browser) -> bool {
    b.st().view.pipe != 0
}

/// Have the window send what was written to the page once the program's
/// writes of this moment are done; false without a window.
pub fn post_flush(b: &Browser) -> bool {
    let h = b.st().view.hwnd;
    h != 0 && unsafe { PostMessageW(h, WM_FLUSH, 0, 0) } != 0
}

pub fn send(b: &Browser, fields: &[&str]) {
    let mut line: String = fields.iter().map(|f| escape(f)).collect::<Vec<_>>().join("\t");
    line.push('\n');
    let st = b.st();
    if st.view.page != 0 && st.view.pipe != 0 {
        write(st.view.pipe, &line);
    } else {
        st.view.queue.push(line);
    }
}

unsafe extern "C" fn reader(arg: usize) -> u32 {
    let (pipe, hwnd) = *unsafe { Box::from_raw(arg as *mut (u32, u32)) };
    if unsafe { os2::DosConnectNPipe(pipe) } == 0 {
        let mut pending: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut n = 0u32;
            if unsafe { os2::DosRead(pipe, buf.as_mut_ptr(), buf.len() as u32, &mut n) } != 0 || n == 0 {
                break;
            }
            pending.extend_from_slice(&buf[..n as usize]);
            while let Some(i) = pending.iter().position(|&c| c == b'\n') {
                let line: Vec<u8> = pending.drain(..=i).take(i).collect();
                let p = Box::into_raw(Box::new(line));
                if unsafe { PostMessageW(hwnd, WM_LINE, pipe as usize, p as usize) } == 0 {
                    drop(unsafe { Box::from_raw(p) });
                    return 0;
                }
            }
        }
    }
    unsafe { PostMessageW(hwnd, WM_LINE, pipe as usize, 0) };
    0
}

crate::com_thunks! {
    __iev_reader => reader, 4;
}

/// The control's window procedure.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2IeProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    let p = unsafe { GetWindowLongPtrW(h, 0) };
    if p == 0 {
        if m == WM_LINE && lp != 0 {
            drop(unsafe { Box::from_raw(lp as *mut Vec<u8>) });
        }
        return unsafe { DefWindowProcW(h, m, wp, lp) };
    }
    let b = unsafe { &*(p as *const Browser) };
    match m {
        WM_LINE => {
            let line = (lp != 0).then(|| *unsafe { Box::from_raw(lp as *mut Vec<u8>) });
            if wp as u32 == b.st().view.pipe {
                match line {
                    Some(l) => {
                        let text = String::from_utf8_lossy(&l);
                        log!("< {}", text.chars().take(200).collect::<String>());
                        let f: Vec<String> = text.split('\t').map(unescape).collect();
                        on_line(b, &f);
                    }
                    None => {
                        log!("WebRS2 ended");
                        stop(b);
                    }
                }
            }
            0
        }
        WM_FLUSH => {
            crate::document::flush(b);
            0
        }
        WM_SIZE => {
            send(b, &["size", &alloc::format!("{}", lp & 0xFFFF), &alloc::format!("{}", lp as u32 >> 16)]);
            0
        }
        WM_SETFOCUS => {
            send(b, &["focus"]);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PaintStruct::default();
            let hdc = unsafe { BeginPaint(h, &mut ps) } as u32;
            fill_white(hdc, ps.rc);
            unsafe { EndPaint(h, &ps) };
            0
        }
        WM_DESTROY => {
            // The container's window went first.
            stop(b);
            b.st().view.hwnd = 0;
            unsafe { SetWindowLongPtrW(h, 0, 0) };
            0
        }
        _ => unsafe { DefWindowProcW(h, m, wp, lp) },
    }
}

/// What WebRS2 said (embed.rs lists it).
fn on_line(b: &Browser, f: &[String]) {
    let verb = f.first().map_or("", |s| s.as_str());
    let a1 = f.get(1).map_or("", |s| s.as_str());
    let a2 = f.get(2).map_or("", |s| s.as_str());
    match verb {
        "q" => {
            let answer = crate::host::answer(b, &f[2.min(f.len())..]);
            let mut line = alloc::vec![String::from("a"), String::from(a1)];
            line.extend(answer);
            let refs: Vec<&str> = line.iter().map(String::as_str).collect();
            send(b, &refs);
        }
        "r" => crate::dom::answered(b, f),
        "ready" => {
            let st = b.st();
            st.view.page = a1.parse().unwrap_or(0);
            let p = st.view.pos;
            let queue = core::mem::take(&mut st.view.queue);
            let pipe = st.view.pipe;
            write(pipe, &alloc::format!("size\t{}\t{}\n", p[2] - p[0], p[3] - p[1]));
            for l in queue {
                write(pipe, &l);
            }
        }
        "begin" => {
            crate::dom::new_page(b);
            let st = b.st();
            if st.quiet > 0 {
                // HTML from the program: no events.
                st.busy = true;
                st.ready = READYSTATE_LOADING;
                return;
            }
            crate::document::reset(b);
            let st = b.st();
            if st.fired > 0 {
                st.fired -= 1;
            } else if !browser::before_navigate(b, &w(a1)) {
                send(b, &["stop"]);
                return;
            }
            let st = b.st();
            st.busy = true;
            st.ready = READYSTATE_LOADING;
            browser::fire(b, 106, &[]);
        }
        "ask" => {
            if browser::before_navigate(b, &w(a1)) {
                let st = b.st();
                st.fired += 1;
                st.busy = true;
                st.ready = READYSTATE_LOADING;
                send(b, &["go", a1]);
            }
        }
        "status" => {
            b.st().status = w(a1);
            browser::fire_text(b, 102, &w(a1));
        }
        "title" => {
            b.st().title = w(a1);
            browser::fire_text(b, 113, &w(a1));
        }
        "done" => {
            let st = b.st();
            st.url = w(a1);
            st.title = w(a2);
            st.busy = false;
            st.ready = READYSTATE_COMPLETE;
            if st.quiet > 0 {
                st.quiet -= 1;
                return;
            }
            let url = st.url.clone();
            browser::fire_url(b, 252, &url);
            browser::fire(b, 104, &[]);
            browser::fire_url(b, 259, &url);
        }
        "cmds" => {
            let (back, fwd) = (a1 == "1", a2 == "1");
            let st = b.st();
            st.back = back;
            st.forward = fwd;
            // CommandStateChange(CSC_NAVIGATEBACK, CSC_NAVIGATEFORWARD).
            browser::fire(b, 105, &[Variant::i4(2), Variant::bool(back)]);
            browser::fire(b, 105, &[Variant::i4(1), Variant::bool(fwd)]);
        }
        _ => {}
    }
}
