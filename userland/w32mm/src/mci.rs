//! MCI: mciSendCommand and mciSendString on rs2's MDM.DLL (docs/MMPM.md),
//! whose devices are OS/2's: the same commands with other numbers. Here
//! are Windows' names, aliases, time formats, items and notifications,
//! and the window an AVI file plays in.
//!
//! A string becomes a parameter block (crates/winmci), so that both ways
//! in are one from there on.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use winmci::{err as e, *};

use crate::handle;
use crate::host::{flat, host16, HOST_WINDOW};
use crate::sys::*;
use crate::trace;

const MM_MCINOTIFY: u32 = 0x3b9;
const ALL: u32 = 0xffff_ffff;

// ---- MDM ----

/// MDM's messages, flags and items (userland/mdm/src/req.rs).
mod os2 {
    pub const OPEN: u32 = 1;
    pub const CLOSE: u32 = 2;
    pub const PLAY: u32 = 4;
    pub const SEEK: u32 = 5;
    pub const STOP: u32 = 6;
    pub const PAUSE: u32 = 7;
    pub const INFO: u32 = 8;
    pub const STATUS: u32 = 10;
    pub const SET: u32 = 12;
    pub const RECORD: u32 = 14;
    pub const SAVE: u32 = 16;
    pub const CUE: u32 = 17;
    pub const LOAD: u32 = 22;
    pub const RESUME: u32 = 29;
    pub const PUT: u32 = 44;
    pub const WHERE: u32 = 51;
    pub const WINDOW: u32 = 52;
    pub const DELETE: u32 = 53;
    pub const SET_TIME_FORMAT: u32 = 0x1_0000;
    pub const SET_AUDIO: u32 = 0x1000;
    pub const SET_VOLUME: u32 = 0x8_0000;
    pub const VIDEO_HWND: u32 = 0x100;
}

#[cfg(target_arch = "x86")]
type SendCommand = extern "C" fn(dev: u32, msg: u32, flags: u32, p: u32, user: u32) -> u32;

/// MDM is a 32-bit DLL, and `p` a block of 32-bit fields, for a 64-bit
/// program too (w64build's compat.rs calls it).
#[cfg(target_arch = "x86_64")]
fn mdm(dev: u32, msg: u32, flags: u32, p: &mut [u32; 20], user: u32) -> Result<(), u32> {
    unsafe extern "C" {
        #[link_name = "MDM.mciSendCommand"]
        fn send(dev: u32, msg: u32, flags: u32, p: *mut u32, user: u32) -> u32;
    }
    match unsafe { send(dev, msg, flags, p.as_mut_ptr(), user) } & 0xffff {
        0 => Ok(()),
        // It could not be loaded.
        120 => Err(e::CANNOT_LOAD_DRIVER),
        r => Err(error_of(r)),
    }
}

/// A command to MDM; it is loaded with the first.
#[cfg(target_arch = "x86")]
fn mdm(dev: u32, msg: u32, flags: u32, p: &mut [u32; 20], user: u32) -> Result<(), u32> {
    static F: AtomicU32 = AtomicU32::new(0);
    let mut f = F.load(Ordering::Acquire);
    if f == 0 {
        let (mut h, mut b, mut a) = (0, [0u8; 64], 0usize);
        unsafe {
            if DosLoadModule(b.as_mut_ptr(), 64, c"MDM".as_ptr() as _, &mut h) != 0 || DosQueryProcAddr(h, 0, c"mciSendCommand".as_ptr() as _, &mut a) != 0 {
                return Err(e::CANNOT_LOAD_DRIVER);
            }
        }
        f = a as u32;
        F.store(f, Ordering::Release);
    }
    let f: SendCommand = unsafe { core::mem::transmute(f as usize) };
    let r = f(dev, msg, flags, p.as_mut_ptr() as u32, user) & 0xffff;
    if r == 0 { Ok(()) } else { Err(error_of(r)) }
}

/// Windows' number for an error of MDM's (5000 on).
fn error_of(r: u32) -> u32 {
    match r - 5000.min(r) {
        1 => e::INVALID_DEVICE_ID,
        3 => e::UNRECOGNIZED_KEYWORD,
        5 => e::UNRECOGNIZED_COMMAND,
        6 => e::HARDWARE,
        7 | 45 => e::INVALID_DEVICE_NAME,
        8 => e::OUT_OF_MEMORY,
        9 => e::DEVICE_OPEN,
        10 => e::CANNOT_LOAD_DRIVER,
        12 => e::PARAM_OVERFLOW,
        17 | 64 | 78 => e::MISSING_PARAMETER,
        18 | 65 | 54 | 68 => e::UNSUPPORTED_FUNCTION,
        19 => e::FILE_NOT_FOUND,
        20 => e::DEVICE_NOT_READY,
        25 => e::EXTENSION_NOT_FOUND,
        26 => e::OUTOFRANGE,
        28 => e::FLAGS_NOT_COMPATIBLE,
        30 => e::FILE_NOT_SAVED,
        32 => e::MUST_USE_SHAREABLE,
        33 => e::DUPLICATE_ALIAS,
        40 | 134 => e::WAVE_OUTPUTSUNSUITABLE,
        51 | 115 | 129..=133 | 135 => e::INVALID_FILE,
        69 => e::BAD_TIME_FORMAT,
        46 | 72 | 87 => e::DEVICE_NOT_INSTALLED,
        _ => e::DRIVER_INTERNAL,
    }
}

// ---- Devices ----

const WAVE: u32 = 522;
const SEQ: u32 = 523;
const CD: u32 = 516;
const VIDEO: u32 = 520;

/// The names a program may open a device by, and what Windows calls it.
const TYPES: [(&str, u32); 6] = [("waveaudio", WAVE), ("sequencer", SEQ), ("cdaudio", CD), ("avivideo", VIDEO), ("digitalvideo", VIDEO), ("mpegvideo", VIDEO)];

fn type_of(name: &str) -> Option<u32> {
    // "cdaudio1": the first of several.
    let n = name.trim_end_matches(|c: char| c.is_ascii_digit());
    TYPES.iter().find(|t| t.0.eq_ignore_ascii_case(name) || t.0.eq_ignore_ascii_case(n)).map(|t| t.1)
}

fn type_of_file(name: &str) -> Option<u32> {
    let x = name.rsplit_once('.')?.1;
    let is = |l: &[&str]| l.iter().any(|y| y.eq_ignore_ascii_case(x));
    if is(&["wav"]) {
        Some(WAVE)
    } else if is(&["mid", "midi", "rmi"]) {
        Some(SEQ)
    } else if is(&["avi", "mpg", "mpeg", "mov"]) {
        Some(VIDEO)
    } else if is(&["cda"]) {
        Some(CD)
    } else {
        None
    }
}

#[derive(Clone)]
struct Device {
    /// MDM's number for it, and Windows'.
    id: u32,
    typ: u32,
    /// The alias, or else the file's or the device's name.
    name: String,
    element: String,
    format: u32,
    creator: u32,
    yielder: (usize, u32),
    /// A video's window: the program's, or made here (`own`); where in it
    /// the picture goes.
    window: u32,
    own: bool,
    dest: Option<[i32; 4]>,
    size: (i32, i32),
    volume: u32,
    sound_on: bool,
}

static DEVICES: Global<Vec<Device>> = Global::new(Vec::new());

fn device(id: u32) -> Result<Device, u32> {
    DEVICES.with(|v| v.iter().find(|d| d.id == id).cloned()).ok_or(e::INVALID_DEVICE_ID)
}

fn change(id: u32, f: impl FnOnce(&mut Device)) {
    DEVICES.with(|v| {
        if let Some(d) = v.iter_mut().find(|d| d.id == id) {
            f(d)
        }
    });
}

fn by_name(n: &str) -> Option<u32> {
    DEVICES.with(|v| v.iter().find(|d| d.name.eq_ignore_ascii_case(n)).map(|d| d.id))
}

fn format_to_os2(f: u32) -> Option<u32> {
    Some(match f {
        FORMAT_MS => 1,
        FORMAT_MSF => 5,
        FORMAT_FRAMES => 8,
        FORMAT_BYTES => 11,
        FORMAT_SAMPLES => 12,
        FORMAT_TMSF => 6,
        _ => return Option::None,
    })
}

// ---- Notifications ----
//
// MDM posts to a PM window: one of this DLL's, on a thread of its own,
// which passes the news on to the program's.

struct Waiting {
    user: u32,
    hwnd: u32,
    win16: bool,
    /// Opened for this one command: close it after.
    close: bool,
}

static WAITING: Global<(u32, Vec<Waiting>)> = Global::new((0, Vec::new()));

mod pm {
    #[repr(C)]
    #[derive(Default)]
    pub struct QMsg(pub [u32; 8]);
    #[cfg(target_arch = "x86")]
    pub type Proc = extern "C" fn(u32, u32, u32, u32) -> u32;
    /// The gate into 64-bit code.
    #[cfg(target_arch = "x86_64")]
    pub type Proc = u32;
    unsafe extern "C" {
        #[link_name = "PMWIN.763"]
        pub fn WinInitialize(fl: u32) -> u32;
        #[link_name = "PMWIN.716"]
        pub fn WinCreateMsgQueue(hab: u32, n: i32) -> u32;
        #[link_name = "PMWIN.915"]
        pub fn WinGetMsg(hab: u32, q: *mut QMsg, h: u32, a: u32, b: u32) -> u32;
        #[link_name = "PMWIN.912"]
        pub fn WinDispatchMsg(hab: u32, q: *const QMsg) -> u32;
        #[link_name = "PMWIN.926"]
        pub fn WinRegisterClass(hab: u32, name: *const u8, f: Proc, style: u32, words: u32) -> u32;
        #[link_name = "PMWIN.909"]
        pub fn WinCreateWindow(parent: u32, class: *const u8, text: *const u8, style: u32, x: i32, y: i32, cx: i32, cy: i32, owner: u32, behind: u32, id: u32, ctl: *const u8, pres: *const u8) -> u32;
        #[link_name = "PMWIN.911"]
        pub fn WinDefWindowProc(h: u32, m: u32, a: u32, b: u32) -> u32;
        #[link_name = "PMWIN.728"]
        pub fn WinDestroyWindow(h: u32) -> u32;
    }
}

fn post(hwnd: u32, win16: bool, code: u32, id: u32) {
    trace!("MM_MCINOTIFY {code} device {id} to {hwnd:x}");
    if hwnd == 0 {
    } else if win16 {
        host16(HOST_WINDOW, hwnd, MM_MCINOTIFY, code, id, 0, 0);
    } else {
        unsafe { PostMessageA(hwnd, MM_MCINOTIFY, code as usize, id as usize) };
    }
}

extern "C" fn notify_proc(h: u32, m: u32, a: u32, b: u32) -> u32 {
    if m != 0x500 {
        return unsafe { pm::WinDefWindowProc(h, m, a, b) };
    }
    let w = WAITING.with(|(_, v)| v.iter().position(|w| w.user == a >> 16).map(|i| v.remove(i)));
    if let Some(w) = w {
        let id = b & 0xffff;
        // SUCCESSFUL, SUPERSEDED, ABORTED; else an error.
        let code = match a & 0xffff {
            c @ 0..=2 => 1 << c,
            _ => 8,
        };
        if w.close {
            let _ = close(id);
        }
        post(w.hwnd, w.win16, code, id);
    }
    0
}

static WINDOW_READY: AtomicU32 = AtomicU32::new(0);
static NOTIFY_WINDOW: AtomicU32 = AtomicU32::new(0);

extern "stdcall" fn notify_thread(_: usize) -> u32 {
    unsafe {
        let hab = pm::WinInitialize(0);
        let q = pm::WinCreateMsgQueue(hab, 0);
        let class = c"W32MmNotify".as_ptr() as *const u8;
        #[cfg(target_arch = "x86")]
        let f = notify_proc;
        #[cfg(target_arch = "x86_64")]
        let f = crate::callback::to32(notify_proc);
        pm::WinRegisterClass(hab, class, f, 0, 0);
        // HWND_OBJECT; HWND_TOP.
        let w = if q == 0 { 0 } else { pm::WinCreateWindow(2, class, c"".as_ptr() as _, 0, 0, 0, 0, 0, 0, 3, 0, core::ptr::null(), core::ptr::null()) };
        NOTIFY_WINDOW.store(w, Ordering::Release);
        Event(WINDOW_READY.load(Ordering::Acquire)).post();
        if w != 0 {
            let mut m = pm::QMsg::default();
            while pm::WinGetMsg(hab, &mut m, 0, 0, 0) != 0 {
                pm::WinDispatchMsg(hab, &m);
            }
            pm::WinDestroyWindow(w);
        }
    }
    0
}

/// The PM window MDM is to tell.
fn notify_window() -> u32 {
    static START: Global<bool> = Global::new(false);
    START.with(|on| {
        if !*on {
            *on = true;
            let ev = Event::new();
            WINDOW_READY.store(ev.0, Ordering::Release);
            if spawn(notify_thread, 0) {
                ev.wait(10_000);
            }
        }
    });
    NOTIFY_WINDOW.load(Ordering::Acquire)
}

fn expect(hwnd: u32, win16: bool, close: bool) -> u32 {
    WAITING.with(|(n, v)| {
        *n = *n % 0xffff + 1;
        v.push(Waiting { user: *n, hwnd, win16, close });
        *n
    })
}

// ---- Commands ----

/// How the program's parameter block is to be read.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    A,
    W,
    /// A 16-bit program's: the pointers in it are far.
    Win16,
    /// Made here from a string: double words, and ANSI texts.
    Own,
}

struct Call {
    mode: Mode,
    msg: u32,
    flags: u32,
    p: usize,
}

/// The slots of a command's block that are 8 bytes in Win64 (pointers,
/// handles, DWORD_PTRs); dwCallback is in all of them.
fn wide_slots(msg: u32) -> u32 {
    1 | match msg {
        OPEN => 1 << 2 | 1 << 3 | 1 << 4 | 1 << 6,
        STATUS | INFO | SYSINFO | SAVE | LOAD => 1 << 1,
        WINDOW => 1 << 1 | 1 << 3,
        _ => 0,
    }
}

impl Call {
    /// Where a slot is in the block, and whether it is 8 bytes. (The
    /// blocks are packed.)
    fn slot(&self, n: u32) -> (usize, bool) {
        if crate::PTR == 4 || self.mode == Mode::Own {
            return (n as usize * 4, false);
        }
        let w = wide_slots(self.msg);
        ((n + (w & ((1 << n) - 1)).count_ones()) as usize * 4, w >> n & 1 != 0)
    }

    fn get(&self, slot: u32) -> u32 {
        if self.p == 0 { 0 } else { rd(self.p, self.slot(slot).0) }
    }

    fn set(&self, slot: u32, v: usize) {
        if self.p != 0 {
            match self.slot(slot) {
                (at, true) => wrp(self.p, at, v),
                (at, false) => wr(self.p, at, v as u32),
            }
        }
    }

    fn pointer(&self, slot: u32) -> usize {
        match self.slot(slot) {
            (at, true) if self.p != 0 => rdp(self.p, at),
            _ if self.mode == Mode::Win16 => flat(self.get(slot)) as usize,
            _ => self.get(slot) as usize,
        }
    }

    fn text(&self, slot: u32) -> String {
        text(self.pointer(slot), self.mode == Mode::W)
    }

    fn has(&self, f: u32) -> bool {
        self.flags & f != 0
    }

    /// A handle or UINT: a word in a 16-bit program's block.
    fn word(&self, slot: u32) -> u32 {
        let v = self.get(slot);
        if self.mode == Mode::Win16 { v & 0xffff } else { v }
    }

    /// RECT at double word 1: left, top, then width and height (as MCI
    /// has it), from longs or words.
    fn rect(&self) -> [i32; 4] {
        core::array::from_fn(|i| if self.mode == Mode::Win16 { rd16(self.p, 4 + 2 * i) as i16 as i32 } else { self.get(1 + i as u32) as i32 })
    }

    fn set_rect(&self, r: [i32; 4]) {
        for (i, v) in r.into_iter().enumerate() {
            if self.mode == Mode::Win16 {
                wr16(self.p, 4 + 2 * i, v as u32);
            } else {
                self.set(1 + i as u32, v as u32 as usize);
            }
        }
    }
}

/// Send one simple command to the device.
fn simple(id: u32, msg: u32) -> Result<(), u32> {
    mdm(id, msg, WAIT, &mut [0; 20], 0)
}

fn status(id: u32, item: u32, flags: u32, track: u32) -> Result<u32, u32> {
    let mut b = [0u32; 20];
    (b[2], b[3]) = (item, track);
    mdm(id, os2::STATUS, 0x100 | flags | WAIT, &mut b, 0)?;
    Ok(b[1])
}

fn open(c: &Call) -> Result<(), u32> {
    if c.p == 0 {
        return Err(e::NULL_PARAMETER_BLOCK);
    }
    let mut element = if c.has(0x200) { c.text(3) } else { String::new() };
    let mut named = None;
    let typ = if c.has(0x1000) {
        // MCI_OPEN_TYPE_ID.
        named = Some(String::from(type_name(c.get(2) & 0xffff)));
        c.get(2) & 0xffff
    } else if c.has(0x2000) || !c.has(0x200) {
        let t = c.text(2);
        if t.is_empty() {
            return Err(e::MISSING_DEVICE_NAME);
        }
        // "waveaudio!x.wav"; or a file where the type should be.
        let (n, f) = t.split_once('!').map_or((&t[..], None), |(a, b)| (a, Some(b)));
        if let Some(f) = f {
            element = String::from(f);
        }
        match type_of(n) {
            Some(v) => {
                named = Some(String::from(n));
                v
            }
            None if !c.has(0x200) => match type_of_file(&t) {
                Some(v) => {
                    element = t.clone();
                    v
                }
                None => return Err(e::INVALID_DEVICE_NAME),
            },
            None => return Err(e::INVALID_DEVICE_NAME),
        }
    } else {
        type_of_file(&element).ok_or(e::EXTENSION_NOT_FOUND)?
    };
    // MPEGVIDEO plays sound files as well.
    let typ = if typ == VIDEO { type_of_file(&element).unwrap_or(VIDEO) } else { typ };
    let name = if c.has(0x400) {
        c.text(4)
    } else if !element.is_empty() {
        element.clone()
    } else {
        named.unwrap_or_default()
    };
    if by_name(&name).is_some() {
        return Err(if c.has(0x400) { e::DUPLICATE_ALIAS } else { e::DEVICE_OPEN });
    }
    let mdm_type: &core::ffi::CStr = match typ {
        WAVE => c"waveaudio",
        SEQ => c"sequencer",
        CD => c"cdaudio",
        VIDEO => c"digitalvideo",
        _ => return Err(e::DEVICE_NOT_INSTALLED),
    };
    if typ == CD {
        // A drive ("d:") or a track of one.
        element.clear();
    }
    let zel = file_name(&element);
    let mut b = [0u32; 20];
    b[2] = mdm_type.as_ptr() as u32;
    b[3] = zel.as_ptr() as u32;
    let fl = if element.is_empty() { 0 } else { 0x100 };
    // MDM takes a file that is not there for a new one, Windows does not.
    if typ == WAVE && !element.is_empty() && read_file(&element).is_none() {
        return Err(e::FILE_NOT_FOUND);
    }
    mdm(0, os2::OPEN, fl | WAIT, &mut b, 0)?;
    let id = b[1] & 0xffff;
    let format = match typ {
        CD => FORMAT_MSF,
        VIDEO => FORMAT_FRAMES,
        _ => FORMAT_MS,
    };
    DEVICES.with(|v| {
        v.push(Device {
            id,
            typ,
            name,
            element,
            format,
            creator: unsafe { GetCurrentThreadId() },
            yielder: (0, 0),
            window: 0,
            own: false,
            dest: None,
            size: (0, 0),
            volume: 1000,
            sound_on: true,
        })
    });
    let _ = set_format(id, format);
    if typ == VIDEO {
        // MCI_DGV_OPEN_WS, _PARENT.
        let style = if c.has(0x1_0000) { c.get(5) } else { 0x00cf_0000 };
        make_window(id, style, if c.has(0x2_0000) { c.word(6) } else { 0 });
    }
    if c.mode == Mode::Win16 { wr16(c.p, 4, id) } else { c.set(1, id as usize) }
    Ok(())
}

fn set_format(id: u32, f: u32) -> Result<(), u32> {
    let mut b = [0u32; 20];
    b[1] = format_to_os2(f).ok_or(e::BAD_TIME_FORMAT)?;
    mdm(id, os2::SET, os2::SET_TIME_FORMAT | WAIT, &mut b, 0)?;
    change(id, |d| d.format = f);
    Ok(())
}

fn close(id: u32) -> Result<(), u32> {
    let d = device(id)?;
    DEVICES.with(|v| v.retain(|x| x.id != id));
    let r = simple(id, os2::CLOSE);
    if d.own {
        unsafe { win::DestroyWindow(d.window) };
    }
    r
}

// ---- A video's window ----

mod win {
    unsafe extern "stdcall" {
        #[link_name = "W32USER.CreateWindowExA"]
        pub fn CreateWindowExA(ex: u32, class: *const u8, name: *const u8, style: u32, x: i32, y: i32, cx: i32, cy: i32, parent: u32, menu: u32, inst: usize, p: usize) -> u32;
        #[link_name = "W32USER.DestroyWindow"]
        pub fn DestroyWindow(h: u32) -> u32;
        #[link_name = "W32USER.ShowWindow"]
        pub fn ShowWindow(h: u32, n: u32) -> u32;
        #[link_name = "W32USER.IsWindowVisible"]
        pub fn IsWindowVisible(h: u32) -> u32;
        #[link_name = "W32USER.SetWindowTextA"]
        pub fn SetWindowTextA(h: u32, s: *const u8) -> u32;
        #[link_name = "W32USER.GetClientRect"]
        pub fn GetClientRect(h: u32, r: *mut [i32; 4]) -> u32;
        #[link_name = "W32USER.GetWindowRect"]
        pub fn GetWindowRect(h: u32, r: *mut [i32; 4]) -> u32;
        #[link_name = "W32USER.SetWindowPos"]
        pub fn SetWindowPos(h: u32, after: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> u32;
        #[link_name = "W32USER.AdjustWindowRect"]
        pub fn AdjustWindowRect(r: *mut [i32; 4], style: u32, menu: u32) -> u32;
        #[link_name = "W32USER.UpdateWindow"]
        pub fn UpdateWindow(h: u32) -> u32;
    }
}

/// A window of the picture's size, not shown yet.
fn make_window(id: u32, style: u32, parent: u32) {
    let mut b = [0u32; 20];
    // MCI_VID_WHERE_SOURCE.
    let _ = mdm(id, os2::WHERE, 0x200 | WAIT, &mut b, 0);
    let (w, h) = (b[3] as i32, b[4] as i32);
    let Ok(d) = device(id) else { return };
    let mut r = [0, 0, w, h];
    let child = style & 0x4000_0000 != 0;
    let hwnd = unsafe {
        win::AdjustWindowRect(&mut r, style, 0);
        // CW_USEDEFAULT, for one of its own.
        let at = if child { 0 } else { i32::MIN };
        let title = z(d.element.rsplit('\\').next().unwrap_or(""));
        win::CreateWindowExA(0, c"STATIC".as_ptr() as _, title.as_ptr(), style | 0x0600_0000, at, at, r[2] - r[0], r[3] - r[1], parent, 0, 0, 0)
    };
    change(id, |d| {
        d.window = hwnd;
        d.own = hwnd != 0;
        d.size = (w, h);
    });
    use_window(id, hwnd);
}

fn use_window(id: u32, hwnd: u32) {
    let mut b = [0u32; 20];
    b[1] = if hwnd == 0 { 0 } else { unsafe { Rs2W32PmWindow(hwnd, 0) } };
    let _ = mdm(id, os2::WINDOW, os2::VIDEO_HWND | WAIT, &mut b, 0);
}

fn client(hwnd: u32) -> [i32; 4] {
    let mut r = [0; 4];
    unsafe { win::GetClientRect(hwnd, &mut r) };
    r
}

/// Tell MDM where the picture goes: PM's rectangle, from the bottom up.
fn place(id: u32, d: &Device) {
    let mut b = [0u32; 20];
    let mut fl = 0x200 | WAIT;
    if let Some([x, y, cx, cy]) = d.dest {
        let h = client(d.window)[3];
        fl |= 0x100;
        for (i, v) in [x, h - y - cy, cx, cy].into_iter().enumerate() {
            b[1 + i] = v as u32;
        }
    }
    let _ = mdm(id, os2::PUT, fl, &mut b, 0);
}

fn window_command(id: u32, d: &Device, msg: u32, c: &Call) -> Result<(), u32> {
    if d.typ != VIDEO {
        return Err(e::UNSUPPORTED_FUNCTION);
    }
    match msg {
        WINDOW => {
            if c.has(0x1_0000) {
                let h = c.word(1);
                if h != 0 && unsafe { IsWindow(h) } == 0 {
                    return Err(e::NO_WINDOW);
                }
                if d.own {
                    unsafe { win::DestroyWindow(d.window) };
                }
                change(id, |d| (d.window, d.own, d.dest) = (h, false, None));
                if h == 0 {
                    make_window(id, 0x00cf_0000, 0);
                } else {
                    use_window(id, h);
                }
                place(id, &device(id)?);
            }
            let w = device(id)?.window;
            if c.has(0x4_0000) {
                unsafe { win::ShowWindow(w, c.word(2)) };
            }
            if c.has(0x8_0000) {
                unsafe { win::SetWindowTextA(w, z(&c.text(3)).as_ptr()) };
            }
        }
        PUT => {
            let r = c.rect();
            // MCI_DGV_PUT_WINDOW: the window itself.
            if c.has(0x20_0000) {
                if c.has(0x1_0000) {
                    // SWP_NOZORDER | SWP_NOACTIVATE.
                    unsafe { win::SetWindowPos(d.window, 0, r[0], r[1], r[2], r[3], 0x14) };
                }
            } else if c.has(0x4_0000) {
                change(id, |d| d.dest = c.has(0x1_0000).then_some(r));
            }
            place(id, &device(id)?);
        }
        _ => {
            // WHERE.
            if c.p == 0 {
                return Err(e::NULL_PARAMETER_BLOCK);
            }
            c.set_rect(if c.has(0x2_0000) {
                [0, 0, d.size.0, d.size.1]
            } else if c.has(0x20_0000) {
                let mut r = [0; 4];
                unsafe { win::GetWindowRect(d.window, &mut r) };
                [r[0], r[1], r[2] - r[0], r[3] - r[1]]
            } else {
                d.dest.unwrap_or_else(|| client(d.window))
            });
        }
    }
    Ok(())
}

/// The volume MDM is to use: 0-1000, or 0 when the sound is off.
fn put_volume(id: u32) -> Result<(), u32> {
    let d = device(id)?;
    let mut b = [0u32; 20];
    b[4] = if d.sound_on { d.volume / 10 } else { 0 };
    mdm(id, os2::SET, os2::SET_AUDIO | os2::SET_VOLUME | WAIT, &mut b, 0)
}

fn set(id: u32, d: &Device, c: &Call) -> Result<(), u32> {
    if c.p == 0 && c.flags & !0x303 != 0 {
        return Err(e::NULL_PARAMETER_BLOCK);
    }
    if c.has(0x400) {
        set_format(id, c.get(1))?;
    }
    if c.flags & 0x300 != 0 {
        if d.typ != CD {
            return Err(e::UNSUPPORTED_FUNCTION);
        }
        // MCI_SET_DOOR_OPEN, _CLOSED.
        mdm(id, os2::SET, if c.has(0x100) { 0x2000 } else { 0x4000 } | WAIT, &mut [0; 20], 0)?;
    }
    if c.has(0x800) {
        // One side only cannot be had: it stays on.
        if c.get(2) == 0 {
            change(id, |d| d.sound_on = !c.has(0x4000));
            let _ = put_volume(id);
        }
    }
    if d.typ == WAVE && c.flags & 0x3f_0000 != 0 {
        let mut b = [0u32; 20];
        let mut fl = WAIT;
        // (Windows' flag, its double word, MDM's flag, its double word.)
        const MAP: [(u32, u32, u32, usize); 6] = [
            (0x1_0000, 5, 0x0800_0000, 10),
            (0x2_0000, 6, 0x1000_0000, 11),
            (0x4_0000, 7, 0x0100_0000, 12),
            (0x8_0000, 8, 0x0200_0000, 13),
            (0x10_0000, 9, 0x0400_0000, 14),
            (0x20_0000, 10, 0x8000_0000, 15),
        ];
        for (f, slot, to, at) in MAP {
            if c.has(f) {
                fl |= to;
                b[at] = if slot == 7 || slot == 8 { c.get(slot) } else { c.get(slot) & 0xffff };
            }
        }
        mdm(id, os2::SET, fl, &mut b, 0)?;
    }
    Ok(())
}

fn ask(id: u32, d: &Device, c: &Call) -> Result<(), u32> {
    if c.p == 0 {
        return Err(e::NULL_PARAMETER_BLOCK);
    }
    if !c.has(0x100) {
        return Err(e::MISSING_PARAMETER);
    }
    // MCI_TRACK, MCI_STATUS_START.
    let fl = if c.has(0x10) { 0x20 } else { 0 } | c.flags & 0x200;
    let mode = |m: u32| match m {
        1 => 524,
        2 => 529,
        3 => 526,
        5 => 527,
        6 => 528,
        _ => 525,
    };
    // Only a CD has more than the one track.
    if d.typ != CD && c.has(0x10) && matches!(c.get(2), 1 | 2) && c.get(3) != 1 {
        return Err(e::OUTOFRANGE);
    }
    let v = match (c.get(2), d.typ) {
        (1, _) if d.typ == CD || !c.has(0x10) => status(id, 2, fl, c.get(3))?,
        (1, _) => status(id, 2, 0, 0)?,
        (2, _) if d.typ != CD && c.flags & 0x210 != 0 => 0,
        (2, _) => status(id, 5, fl, c.get(3))?,
        (3, _) => status(id, 4, 0, 0)?,
        (4, _) => mode(status(id, 3, 0, 0)?),
        (5, _) => status(id, 7, 0, 0)?,
        (6, _) => d.format,
        (7, _) => status(id, 9, 0, 0)?,
        (8, CD) => status(id, 1, 0, 0)?,
        (8, _) => 1,
        (0x4001, CD) => 1088 + (status(id, 0x2000, fl, c.get(3))? != 1) as u32,
        (i @ 0x4001..=0x4007, WAVE) => status(id, [0x6004, 0x6005, 0x6001, 0x6002, 0x6003, 0x6006, 0x6000][i as usize - 0x4001], 0, 0)?,
        // The sequencer: beats a minute (as its time format has them),
        // the mapper's port, no synchronization, PPQN.
        (0x4002, SEQ) => 120,
        (0x4003, SEQ) => 0xffff,
        (0x4007, SEQ) => 0x4002,
        (0x4008, SEQ) => 0xfffd,
        (0x4009, SEQ) => 0,
        (0x400a, SEQ) => 1216,
        (0x4001, VIDEO) => d.window,
        (0x4003, VIDEO) => 1000,
        (0x4004 | 0x4011, VIDEO) => 0,
        // Frames a second, times 1000.
        (0x400e, VIDEO) => status(id, 0x7000 + 10, 0, 0)? * 1000,
        (0x4014, VIDEO) => d.sound_on as u32,
        (0x4018 | 0x402c, VIDEO) => 1,
        (0x4019, _) => d.volume,
        (0x4021, VIDEO) => unsafe { win::IsWindowVisible(d.window) },
        (0x4022 | 0x4023, VIDEO) => 0,
        _ => return Err(e::UNSUPPORTED_FUNCTION),
    };
    // The window is a handle.
    c.set(1, if (c.get(2), d.typ) == (0x4001, VIDEO) { handle(v) } else { v as usize });
    Ok(())
}

fn capability(typ: u32, c: &Call) -> Result<(), u32> {
    if c.p == 0 {
        return Err(e::NULL_PARAMETER_BLOCK);
    }
    if !c.has(0x100) {
        return Err(e::MISSING_PARAMETER);
    }
    let v = match (c.get(2), typ) {
        (1, _) => typ == WAVE && crate::wavein::waveInGetNumDevs() != 0,
        (2, _) | (8, _) => true,
        (3, _) => typ == VIDEO,
        (4, _) => {
            c.set(1, typ as usize);
            return Ok(());
        }
        (5 | 6, _) => typ != CD,
        (7, _) => typ == CD,
        (9, _) => typ == WAVE,
        (0x4001, WAVE) => crate::wavein::waveInGetNumDevs() != 0,
        (0x4002, WAVE) | (0x4001 | 0x4003, VIDEO) => true,
        (0x4002 | 0x4004..=0x4009, VIDEO) => false,
        _ => return Err(e::UNSUPPORTED_FUNCTION),
    };
    c.set(1, v as usize);
    Ok(())
}

fn info(id: u32, d: &Device, c: &Call) -> Result<(), u32> {
    if c.p == 0 {
        return Err(e::NULL_PARAMETER_BLOCK);
    }
    let t = if c.has(0x100) {
        String::from(match d.typ {
            WAVE => "rs2 Wave Audio",
            SEQ => "rs2 MIDI Sequencer",
            CD => "rs2 CD Audio",
            _ => "rs2 Video for Windows",
        })
    } else if c.has(0x200) {
        d.element.clone()
    } else if c.flags & 0xc00 != 0 && d.typ == CD {
        // MCI_INFO_MEDIA_UPC, _IDENTITY.
        let mut b = [0u32; 20];
        let buf = [0u8; 256];
        (b[1], b[2]) = (buf.as_ptr() as u32, 256);
        mdm(id, os2::INFO, if c.has(0x400) { 0x2_0000 } else { 0x1_0000 } | WAIT, &mut b, 0)?;
        text_a(buf.as_ptr() as usize)
    } else if c.flags & 0x1_0000 != 0 && d.typ == VIDEO {
        String::from(d.element.rsplit('\\').next().unwrap_or(""))
    } else if c.flags & 0x4_0000 != 0 {
        String::from("5.0")
    } else {
        return Err(e::MISSING_PARAMETER);
    };
    if !give(c.pointer(1), c.get(2), &t, c.mode == Mode::W) {
        return Err(e::PARAM_OVERFLOW);
    }
    Ok(())
}

/// A command to an open device. `auto`: it was opened for this one and
/// goes when that is done.
fn command(id: u32, msg: u32, c: &Call, auto: bool) -> Result<(), u32> {
    let d = device(id)?;
    let hwnd = if c.has(NOTIFY) { c.word(0) } else { 0 };
    let win16 = c.mode == Mode::Win16;
    let mut b = [0u32; 20];
    let ranged = |b: &mut [u32; 20]| {
        (b[1], b[2]) = (c.get(1), c.get(2));
        c.flags & (4 | 8)
    };
    match msg {
        PLAY | RECORD => {
            if msg == RECORD && d.typ != WAVE {
                return Err(e::UNSUPPORTED_FUNCTION);
            }
            let mut fl = ranged(&mut b);
            if msg == RECORD {
                fl |= c.flags & 0x300;
            } else if d.typ == VIDEO {
                // MCI_DGV_PLAY_REPEAT.
                fl |= if c.has(0x1_0000) { 0x2_0000 } else { 0 };
                unsafe {
                    if d.own && win::IsWindowVisible(d.window) == 0 {
                        win::ShowWindow(d.window, 5);
                    }
                    win::UpdateWindow(d.window);
                }
            }
            if c.has(WAIT) || !(c.has(NOTIFY) || auto) {
                let wait = c.flags & WAIT;
                let r = mdm(id, if msg == PLAY { os2::PLAY } else { os2::RECORD }, fl | wait, &mut b, 0);
                if r.is_ok() && c.has(NOTIFY) {
                    post(hwnd, win16, 1, id);
                }
                return r;
            }
            b[0] = notify_window();
            let user = expect(hwnd, win16, auto);
            let r = mdm(id, if msg == PLAY { os2::PLAY } else { os2::RECORD }, fl | NOTIFY, &mut b, user);
            if r.is_err() {
                WAITING.with(|(_, v)| v.retain(|w| w.user != user));
            }
            // (Told when it ends.)
            return r;
        }
        SEEK => {
            b[1] = c.get(1);
            if c.flags & 0x308 == 0 {
                return Err(e::MISSING_PARAMETER);
            }
            mdm(id, os2::SEEK, c.flags & 0x308 | WAIT, &mut b, 0)?;
        }
        STOP => simple(id, os2::STOP)?,
        PAUSE => simple(id, os2::PAUSE)?,
        RESUME => simple(id, os2::RESUME)?,
        CLOSE => close(id)?,
        SET => set(id, &d, c)?,
        STATUS => ask(id, &d, c)?,
        GETDEVCAPS => capability(d.typ, c)?,
        INFO => info(id, &d, c)?,
        SETAUDIO => {
            // MCI_DGV_SETAUDIO_ITEM: the volume; then on and off.
            if c.has(0x80_0000) {
                if c.get(1) != 0x4002 {
                    return Err(e::UNSUPPORTED_FUNCTION);
                }
                if c.has(0x0100_0000) {
                    change(id, |d| d.volume = c.get(2).min(1000));
                }
            }
            if c.flags & 0x6000 != 0 {
                change(id, |d| d.sound_on = c.has(0x2000));
            }
            put_volume(id)?;
        }
        SAVE | LOAD => {
            if c.p == 0 {
                return Err(e::NULL_PARAMETER_BLOCK);
            }
            let named = c.has(0x100);
            let f = if named { c.text(1) } else { d.element.clone() };
            if f.is_empty() {
                return Err(e::FILENAME_REQUIRED);
            }
            let zf = file_name(&f);
            b[1] = zf.as_ptr() as u32;
            mdm(id, if msg == SAVE { os2::SAVE } else { os2::LOAD }, 0x100 | WAIT, &mut b, 0)?;
            change(id, |d| d.element = f);
        }
        DELETE => {
            let fl = ranged(&mut b);
            (b[2], b[3]) = (b[1], b[2]);
            mdm(id, os2::DELETE, fl | WAIT, &mut b, 0)?;
        }
        CUE => mdm(id, os2::CUE, if c.has(0x40_0000) { 0x100 } else { 0x200 } | WAIT, &mut b, 0)?,
        STEP if d.typ == VIDEO => {
            let n = if c.has(0x2_0000) { c.get(1) as i32 } else { 1 };
            let format = d.format;
            set_format(id, FORMAT_FRAMES)?;
            let at = status(id, 5, 0, 0)? as i32 + if c.has(0x1_0000) { -n } else { n };
            b[1] = at.max(0) as u32;
            let r = mdm(id, os2::SEEK, 8 | WAIT, &mut b, 0);
            let _ = set_format(id, format);
            r?;
        }
        WINDOW | PUT | WHERE => window_command(id, &d, msg, c)?,
        // Nothing to do for these: a true-color screen, a picture kept.
        REALIZE | UPDATE | SETVIDEO if d.typ == VIDEO => {}
        BREAK => {}
        _ => return Err(e::UNSUPPORTED_FUNCTION),
    }
    if c.has(NOTIFY) {
        post(hwnd, win16, 1, id);
    }
    Ok(())
}

/// MCI_SYSINFO: `typ` 0 for all kinds of devices.
fn sysinfo(typ: u32, name: Option<&str>, c: &Call) -> Result<Result<u32, String>, u32> {
    const KINDS: [(&str, u32); 4] = [("waveaudio", WAVE), ("sequencer", SEQ), ("cdaudio", CD), ("avivideo", VIDEO)];
    let kinds: Vec<_> = KINDS.iter().filter(|k| typ == 0 || k.1 == typ).collect();
    let open: Vec<String> = DEVICES.with(|v| v.iter().filter(|d| typ == 0 || d.typ == typ).map(|d| d.name.clone()).collect());
    if c.has(0x100) {
        return Ok(Ok(if c.has(0x200) { open.len() } else { kinds.len() } as u32));
    }
    let n = c.get(3) as usize;
    if c.has(0x400) && n > 0 {
        let t = if c.has(0x200) { open.get(n - 1).cloned() } else { kinds.get(n - 1).map(|k| String::from(k.0)) };
        return t.map(Err).ok_or(e::OUTOFRANGE);
    }
    if c.has(0x800) {
        // The name it is installed by: SYSTEM.INI's.
        let t = name.and_then(by_name).and_then(|i| device(i).ok()).map(|d| d.typ).or(name.and_then(type_of)).unwrap_or(typ);
        return KINDS.iter().find(|k| k.1 == t).map(|k| Err(String::from(k.0))).ok_or(e::INVALID_DEVICE_NAME);
    }
    Err(e::MISSING_PARAMETER)
}

fn send_command(id: u32, msg: u32, flags: u32, p: usize, mode: Mode) -> u32 {
    let c = Call { mode, msg, flags, p };
    let r = match msg {
        OPEN => open(&c).map(|_| {
            if c.has(NOTIFY) {
                post(c.word(0), mode == Mode::Win16, 1, if mode == Mode::Win16 { rd16(p, 4) } else { c.get(1) });
            }
        }),
        SYSINFO if p == 0 => Err(e::NULL_PARAMETER_BLOCK),
        SYSINFO => match sysinfo(if c.has(0x800) { device(id).map_or(c.word(4), |d| d.typ) } else { c.word(4) }, None, &c) {
            Ok(Ok(n)) => {
                wr(c.pointer(1), 0, n);
                Ok(())
            }
            Ok(Err(t)) => {
                if give(c.pointer(1), c.get(2), &t, mode == Mode::W) { Ok(()) } else { Err(e::PARAM_OVERFLOW) }
            }
            Err(x) => Err(x),
        },
        _ if id == ALL || mode == Mode::Win16 && id == 0xffff => {
            let ids: Vec<u32> = DEVICES.with(|v| v.iter().map(|d| d.id).collect());
            if matches!(msg, CLOSE | STOP | PAUSE | RESUME | PLAY) {
                ids.into_iter().fold(Ok(()), |r, i| command(i, msg, &c, false).and(r))
            } else {
                Err(e::CANNOT_USE_ALL)
            }
        }
        _ => command(id, msg, &c, false),
    };
    trace!("mciSendCommand({id}, {msg:x}, {flags:x}) -> {r:?} {:x?}", [1, 2, 3].map(|i| if p == 0 || msg == CLOSE { 0 } else { c.get(i) }));
    match r {
        Ok(()) => 0,
        // The device's number, above the error.
        Err(x) => x | if msg == OPEN { 0 } else { (id & 0xffff) << 16 },
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciSendCommandA(id: u32, msg: u32, flags: usize, p: usize) -> u32 {
    send_command(id, msg, flags as u32, p, Mode::A)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciSendCommandW(id: u32, msg: u32, flags: usize, p: usize) -> u32 {
    send_command(id, msg, flags as u32, p, Mode::W)
}

/// A 16-bit program's: `p` is flat, what it points at not.
#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmMciCommand16(id: u32, msg: u32, flags: u32, p: u32) -> u32 {
    send_command(id, msg, flags, p as usize, Mode::Win16)
}

/// A string: its text (all of it) and error.
fn send_string(s: &str, hwnd: u32, win16: bool) -> Result<String, u32> {
    let mut c = parse(s)?;
    let item = c.block[2];
    if matches!(c.msg, STATUS | GETDEVCAPS) {
        c.block[2] &= 0xffff;
    }
    c.block[0] = hwnd;
    if c.msg == OPEN {
        let has_type = c.flags & 0x2000 != 0;
        if has_type {
            if c.device.eq_ignore_ascii_case("new") {
                if c.flags & 0x400 == 0 {
                    return Err(e::NEW_REQUIRES_ALIAS);
                }
            } else {
                c.strings.push((3, c.device.clone()));
                c.flags |= 0x200;
            }
        } else {
            // A device ("cdaudio", "waveaudio!x.wav") or a file.
            c.strings.push((2, c.device.clone()));
            c.flags |= 0x2000;
        }
    }
    let texts: Vec<(usize, Vec<u8>)> = c.strings.iter().map(|(i, t)| (*i, z(t))).collect();
    for (i, t) in &texts {
        c.block[*i] = t.as_ptr() as u32;
    }
    let buf = alloc::vec![0u8; 512];
    if c.msg == INFO {
        (c.block[1], c.block[2]) = (buf.as_ptr() as u32, 512);
    }
    let call = Call { mode: Mode::Own, msg: c.msg, flags: c.flags & !NOTIFY, p: c.block.as_mut_ptr() as usize };
    let with_notify = Call { flags: c.flags, ..call };
    let notify = c.flags & NOTIFY != 0;
    // (The block is always `Own`; the window's kind is not.)
    let tell = |id: u32| {
        if notify {
            post(hwnd, win16, 1, id);
        }
    };
    if c.msg == OPEN {
        open(&call)?;
        let id = call.get(1);
        tell(id);
        return Ok(alloc::format!("{id}"));
    }
    if c.msg == SYSINFO {
        let all = c.device.eq_ignore_ascii_case("all");
        let t = if all { 0 } else { type_of(&c.device).or(by_name(&c.device).map(|_| 0)).ok_or(e::INVALID_DEVICE_NAME)? };
        return Ok(sysinfo(t, Some(&c.device), &call)?.map_or_else(|t| t, |n| alloc::format!("{n}")));
    }
    if c.device.eq_ignore_ascii_case("all") {
        let r = send_command(ALL, c.msg, c.flags & !NOTIFY, call.p, Mode::Own) & 0xffff;
        return if r == 0 { Ok(String::new()) } else { Err(r) };
    }
    if c.msg == GETDEVCAPS && by_name(&c.device).is_none() {
        // Of a kind of device, none of them open.
        let t = type_of(&c.device).or(type_of_file(&c.device)).ok_or(e::INVALID_DEVICE_NAME)?;
        capability(t, &call)?;
        return Ok(reply_text(c.msg, item, call.get(1), 0));
    }
    let (id, auto) = match by_name(&c.device) {
        Some(id) => (id, false),
        None => {
            // Opened for this command.
            if type_of(&c.device).is_none() && type_of_file(&c.device).is_none() {
                return Err(e::INVALID_DEVICE_NAME);
            }
            if notify {
                // MCIERR_NOTIFY_ON_AUTO_OPEN
                return Err(300);
            }
            if !matches!(c.msg, PLAY | STATUS | INFO | SEEK | STOP | SET | RESUME | PAUSE) {
                return Err(if c.msg == CLOSE { e::INVALID_DEVICE_NAME } else { e::ILLEGAL_FOR_AUTO_OPEN });
            }
            let n = z(&c.device);
            let mut b = [0u32; 16];
            b[2] = n.as_ptr() as u32;
            open(&Call { mode: Mode::Own, msg: OPEN, flags: 0x2000, p: b.as_mut_ptr() as usize })?;
            (b[1], true)
        }
    };
    let format = device(id)?.format;
    let plays = matches!(c.msg, PLAY | RECORD);
    let r = if plays && notify && win16 {
        // The window is a 16-bit program's, the block is not.
        play_notify16(id, c.msg, &with_notify, hwnd)
    } else {
        command(id, c.msg, if plays { &with_notify } else { &call }, auto)
    };
    let playing = plays && c.flags & WAIT == 0 && r.is_ok();
    if auto && !playing {
        let _ = close(id);
    }
    r?;
    if !plays {
        tell(id);
    }
    Ok(match c.msg {
        STATUS | GETDEVCAPS => reply_text(c.msg, item, call.get(1), format),
        INFO => text_a(buf.as_ptr() as usize),
        WHERE => alloc::format!("{} {} {} {}", call.get(1), call.get(2), call.get(3), call.get(4)),
        _ => String::new(),
    })
}

/// PLAY or RECORD ... NOTIFY of a 16-bit program's string.
fn play_notify16(id: u32, msg: u32, c: &Call, hwnd: u32) -> Result<(), u32> {
    let mut b = [0u32; 16];
    for (i, v) in b.iter_mut().enumerate().take(8) {
        *v = c.get(i as u32);
    }
    b[0] = hwnd & 0xffff;
    command(id, msg, &Call { mode: Mode::Win16, msg, flags: c.flags, p: b.as_mut_ptr() as usize }, false)
}

fn string(s: &str, ret: usize, cc: u32, hwnd: u32, wide: bool, win16: bool) -> u32 {
    let r = send_string(s, hwnd, win16);
    trace!("mciSendString({s:?}) -> {r:?}");
    let (t, r) = match r {
        Ok(t) => (t, 0),
        Err(x) => (String::new(), x),
    };
    if ret != 0 && cc != 0 && !give(ret, cc, &t, wide) && r == 0 {
        return e::PARAM_OVERFLOW;
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciSendStringA(s: usize, ret: usize, cc: u32, hwnd: u32) -> u32 {
    string(&text_a(s), ret, cc, hwnd, false, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciSendStringW(s: usize, ret: usize, cc: u32, hwnd: u32) -> u32 {
    string(&text_w(s), ret, cc, hwnd, true, false)
}

#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmMciString16(s: u32, ret: u32, cc: u32, hwnd: u32) -> u32 {
    string(&text_a(s as usize), ret as usize, cc, hwnd, false, true)
}

/// mciExecute: a string, and a beep if it fails (Windows shows a message
/// box).
#[unsafe(no_mangle)]
pub extern "stdcall" fn mciExecute(s: usize) -> u32 {
    let ok = string(&text_a(s), 0, 0, 0, false, false) == 0;
    if !ok {
        unsafe { MessageBeep(0x10) };
    }
    ok as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciGetErrorStringA(err: u32, p: usize, cc: u32) -> u32 {
    let t = error_text(err & 0xffff);
    if let Some(t) = t {
        give(p, cc, t, false);
    }
    t.is_some() as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciGetErrorStringW(err: u32, p: usize, cc: u32) -> u32 {
    let t = error_text(err & 0xffff);
    if let Some(t) = t {
        give(p, cc, t, true);
    }
    t.is_some() as u32
}

fn find(n: &str) -> u32 {
    if n.eq_ignore_ascii_case("all") { ALL } else { by_name(n).unwrap_or(0) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciGetDeviceIDA(name: usize) -> u32 {
    find(&text_a(name))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciGetDeviceIDW(name: usize) -> u32 {
    find(&text_w(name))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciGetDeviceIDFromElementIDA(_element: u32, _typ: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciGetDeviceIDFromElementIDW(_element: u32, _typ: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciGetCreatorTask(id: u32) -> usize {
    device(id).map_or(0, |d| handle(d.creator))
}

/// Kept, but not called: a command that waits lets the other threads
/// run.
#[unsafe(no_mangle)]
pub extern "stdcall" fn mciSetYieldProc(id: u32, f: usize, data: u32) -> u32 {
    change(id, |d| d.yielder = (f, data));
    device(id).is_ok() as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciGetYieldProc(id: u32, data: *mut u32) -> usize {
    let y = device(id).map_or((0, 0), |d| d.yielder);
    if !data.is_null() {
        unsafe { data.write_unaligned(y.1) };
    }
    y.0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciDriverYield(_id: u32) -> u32 {
    unsafe { DosSleep(1) };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mciDriverNotify(hwnd: u32, id: u32, code: u32) -> u32 {
    post(hwnd, false, code, id);
    1
}
