//! NTDLL's named objects and what programs do with them directly: object
//! directories, events, mutants, semaphores, timers, sections, waits. The
//! MSYS2 and Cygwin runtime (Git for Windows' sh.exe, ssh.exe) uses these
//! rather than KERNEL32's; here each is KERNEL32's, with an NTSTATUS.
//!
//! An object directory is only a name: a handle of its own (an event's)
//! and its path in [`DIRS`]. An object in one has the path as a part of
//! its name for W32KERN, which knows one namespace for all.

use alloc::vec::Vec;

use crate::ntfile::status;
use crate::rtl::Counted;

const STATUS_SUCCESS: u32 = 0;
const STATUS_OBJECT_NAME_EXISTS: u32 = 0x4000_0000;
const STATUS_TIMEOUT: u32 = 0x102;
const STATUS_INVALID_INFO_CLASS: u32 = 0xc000_0003;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xc000_0004;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_OBJECT_NAME_NOT_FOUND: u32 = 0xc000_0034;
const STATUS_NO_MORE_ENTRIES: u32 = 0x8000_001a;

unsafe extern "C" {
    #[link_name = "RS2API.743"]
    fn Rs2SharedNames(prefix: *const u8, i: u32, buf: *mut u8, cb: u32) -> u32;
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateEventW"]
    fn CreateEventW(sa: usize, manual: i32, initial: i32, name: *const u16) -> usize;
    #[link_name = "W32KERN.OpenEventW"]
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> usize;
    #[link_name = "W32KERN.SetEvent"]
    fn SetEvent(h: u32) -> i32;
    #[link_name = "W32KERN.ResetEvent"]
    fn ResetEvent(h: u32) -> i32;
    #[link_name = "W32KERN.Rs2W32QueryEvent"]
    fn Rs2W32QueryEvent(h: u32, out: *mut [u32; 2]) -> i32;
    #[link_name = "W32KERN.CreateMutexW"]
    fn CreateMutexW(sa: usize, owned: i32, name: *const u16) -> usize;
    #[link_name = "W32KERN.OpenMutexW"]
    fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> usize;
    #[link_name = "W32KERN.CreateSemaphoreW"]
    fn CreateSemaphoreW(sa: usize, initial: i32, max: i32, name: *const u16) -> usize;
    #[link_name = "W32KERN.OpenSemaphoreW"]
    fn OpenSemaphoreW(access: u32, inherit: i32, name: *const u16) -> usize;
    #[link_name = "W32KERN.CreateWaitableTimerW"]
    fn CreateWaitableTimerW(sa: usize, manual: i32, name: *const u16) -> usize;
    #[link_name = "W32KERN.SetWaitableTimer"]
    fn SetWaitableTimer(h: u32, due: *const i64, period: i32, routine: usize, arg: usize, resume: i32) -> i32;
    #[link_name = "W32KERN.CancelWaitableTimer"]
    fn CancelWaitableTimer(h: u32) -> i32;
    #[link_name = "W32KERN.CreateFileMappingW"]
    fn CreateFileMappingW(h: u32, sa: usize, prot: u32, hi: u32, lo: u32, name: *const u16) -> usize;
    #[link_name = "W32KERN.OpenFileMappingW"]
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> usize;
    #[link_name = "W32KERN.MapViewOfFileEx"]
    fn MapViewOfFileEx(h: u32, access: u32, hi: u32, lo: u32, n: usize, at: usize) -> usize;
    #[link_name = "W32KERN.UnmapViewOfFile"]
    fn UnmapViewOfFile(at: usize) -> i32;
    #[link_name = "W32KERN.VirtualQueryEx"]
    fn VirtualQueryEx(h: u32, addr: usize, info: *mut u8, len: usize) -> usize;
    #[link_name = "W32KERN.VirtualQuery"]
    fn VirtualQuery(addr: usize, info: *mut u8, len: usize) -> usize;
    #[link_name = "W32KERN.WaitForSingleObjectEx"]
    fn WaitForSingleObjectEx(h: u32, ms: u32, alertable: i32) -> u32;
    #[link_name = "W32KERN.SleepEx"]
    fn SleepEx(ms: u32, alertable: i32) -> u32;
    #[link_name = "W32KERN.GetSystemTimeAsFileTime"]
    fn GetSystemTimeAsFileTime(t: *mut i64);
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32KERN.SetLastError"]
    fn SetLastError(e: u32);
    #[link_name = "W32KERN.SetThreadPriority"]
    fn SetThreadPriority(h: u32, p: i32) -> i32;
}

// ---- Names ----

static LOCK: crate::Lock = crate::Lock::new();
/// The open object directories: handle and path (`\` before each part, in
/// capitals).
static mut DIRS: Vec<(u32, Vec<u16>)> = Vec::new();

/// What an OBJECT_ATTRIBUTES says: the handle attributes, and the whole
/// path of its name (None without one).
pub unsafe fn attributes(attrs: *const usize) -> Result<(u32, Option<Vec<u16>>), u32> {
    if attrs.is_null() {
        return Ok((0, None));
    }
    let (root, name, flags) = unsafe { (attrs.add(1).read() as u32, attrs.add(2).read() as *const Counted, attrs.add(3).read() as u32) };
    if name.is_null() {
        return Ok((flags, None));
    }
    let mut n = unsafe { (*name).wide() };
    n.pop();
    if n.is_empty() && root == 0 {
        return Ok((flags, None));
    }
    let mut v = Vec::new();
    if root != 0 {
        let _g = LOCK.lock();
        let dirs = unsafe { &*(&raw const DIRS) };
        let Some(d) = dirs.iter().find(|d| d.0 == root) else { return Err(0xc000_0008) };
        v = d.1.clone();
        v.push(b'\\' as u16);
    }
    v.extend(n);
    Ok((flags, Some(v)))
}

/// A path as W32KERN's name of an object, with a NUL: the directories of
/// KERNEL32's own names (`\BaseNamedObjects`, `\Sessions\1\
/// BaseNamedObjects`, with `Global\` and `Local\`) are left out.
fn kernel_name(path: &[u16]) -> Vec<u16> {
    let s = alloc::string::String::from_utf16_lossy(path);
    let up = s.to_ascii_uppercase();
    let at = up.find("\\BASENAMEDOBJECTS\\").map_or(0, |i| i + 18);
    s[at..].trim_start_matches('\\').encode_utf16().map(|c| if c == b'\\' as u16 { b'/' as u16 } else { c }).chain([0]).collect()
}

/// SECURITY_ATTRIBUTES for OBJ_INHERIT.
struct Sa([usize; 3]);
impl Sa {
    fn new(flags: u32) -> Self {
        Sa([3 * size_of::<usize>(), 0, (flags >> 1 & 1) as usize])
    }
    fn at(&self) -> usize {
        self.0.as_ptr() as usize
    }
}

/// Make (or, `open`, find) an object: its handle.
unsafe fn object(h: *mut usize, attrs: *const usize, open: bool, make: impl FnOnce(usize, i32, *const u16) -> usize) -> u32 {
    if h.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (flags, path) = match unsafe { attributes(attrs) } {
        Ok(v) => v,
        Err(e) => return e,
    };
    let name = path.map(|p| kernel_name(&p));
    if open && name.is_none() {
        return STATUS_INVALID_PARAMETER;
    }
    let sa = Sa::new(flags);
    unsafe { SetLastError(0) };
    let r = make(sa.at(), (flags >> 1 & 1) as i32, name.as_ref().map_or(core::ptr::null(), |n| n.as_ptr()));
    if r == 0 {
        return match unsafe { GetLastError() } {
            6 => 0xc000_0024, // STATUS_OBJECT_TYPE_MISMATCH
            _ => status(),
        };
    }
    let existed = !open && unsafe { GetLastError() } == 183;
    // OBJ_OPENIF: the one there is will do.
    if existed && flags & 0x80 == 0 {
        crate::security::NtClose(r as u32);
        return 0xc000_0035; // STATUS_OBJECT_NAME_COLLISION
    }
    unsafe { *h = r };
    if existed { STATUS_OBJECT_NAME_EXISTS } else { STATUS_SUCCESS }
}

/// Whether a handle is a directory's.
pub fn is_directory(h: u32) -> bool {
    let _g = LOCK.lock();
    unsafe { (*(&raw const DIRS)).iter().any(|d| d.0 == h) }
}

/// A handle of the directory `path`.
pub fn directory_at(path: Vec<u16>) -> Option<usize> {
    let r = unsafe { CreateEventW(0, 1, 0, core::ptr::null()) };
    if r == 0 {
        return None;
    }
    let _g = LOCK.lock();
    unsafe { (*(&raw mut DIRS)).push((r as u32, path)) };
    Some(r)
}

/// A handle was closed.
pub fn closed(h: u32) {
    let _g = LOCK.lock();
    unsafe { (*(&raw mut DIRS)).retain(|d| d.0 != h) };
}

// ---- Object directories and symbolic links ----

unsafe fn directory(h: *mut usize, attrs: *const usize) -> u32 {
    if h.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let path = match unsafe { attributes(attrs) } {
        Ok((_, Some(p))) => p,
        Ok((_, None)) => Vec::new(),
        Err(e) => return e,
    };
    let Some(r) = directory_at(path) else { return status() };
    unsafe { *h = r };
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateDirectoryObject(h: *mut usize, _access: u32, attrs: *const usize) -> u32 {
    unsafe { directory(h, attrs) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenDirectoryObject(h: *mut usize, _access: u32, attrs: *const usize) -> u32 {
    unsafe { directory(h, attrs) }
}

/// What a symbolic link's object (shared memory) is called after its name.
const LINK: &str = "~link";

/// NtQueryDirectoryObject: the sections and symbolic links in a directory,
/// in small letters (their names are kept in capitals; Cygwin looks for its
/// processes' links so). Events and their kind are not listed.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryDirectoryObject(h: u32, buf: *mut u8, len: u32, single: u32, restart: u32, cx: *mut u32, need: *mut u32) -> u32 {
    let path = {
        let _g = LOCK.lock();
        match unsafe { (*(&raw const DIRS)).iter().find(|d| d.0 == h) } {
            Some(d) => d.1.clone(),
            None => return 0xc000_0008,
        }
    };
    // As W32KERN's mapping.rs names them.
    let prefix: Vec<u8> = b"\\SHAREMEM\\W32\\".iter().copied().chain(kernel_name(&path).iter().take_while(|&&c| c != 0).map(|&c| if c < 128 && !b"/:*?\"<>| ".contains(&(c as u8)) { (c as u8).to_ascii_uppercase() } else { b'_' })).chain(*b"_\0").collect();
    let word = size_of::<Counted>();
    let (mut at, mut text, mut n) = (0usize, len as usize, 0);
    let first = if restart & 0xff != 0 || cx.is_null() { 0 } else { unsafe { *cx } };
    loop {
        let mut name = [0u8; 300];
        if unsafe { Rs2SharedNames(prefix.as_ptr(), first + n, name.as_mut_ptr(), name.len() as u32) } != 0 {
            break;
        }
        let name = alloc::string::String::from_utf8_lossy(&name[prefix.len() - 1..]).to_ascii_lowercase();
        let name = name.split('\0').next().unwrap_or("");
        let (name, ty) = name.strip_suffix(LINK).map_or((name, "Section"), |n| (n, "SymbolicLink"));
        // (An entry of zeros ends the list.)
        let all = (name.len() + ty.len() + 2) * 2;
        if at + 4 * word + all > text {
            if n == 0 {
                if !need.is_null() {
                    unsafe { *need = (4 * word + all) as u32 };
                }
                return 0xc000_0023; // STATUS_BUFFER_TOO_SMALL
            }
            break;
        }
        for (i, s) in [name, ty].into_iter().enumerate() {
            let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
            text -= w.len() * 2;
            unsafe {
                core::ptr::copy_nonoverlapping(w.as_ptr().cast::<u8>(), buf.add(text), w.len() * 2);
                buf.add(at + i * word).cast::<Counted>().write_unaligned(Counted::new(w.len() * 2 - 2, w.len() * 2, buf as usize + text));
            }
        }
        at += 2 * word;
        n += 1;
        if single & 0xff != 0 {
            break;
        }
    }
    if n == 0 {
        return STATUS_NO_MORE_ENTRIES;
    }
    unsafe {
        core::ptr::write_bytes(buf.add(at), 0, 2 * word);
        if !cx.is_null() {
            *cx = first + n;
        }
        if !need.is_null() {
            *need = len;
        }
    }
    STATUS_SUCCESS
}

fn link_name(n: *const u16) -> Vec<u16> {
    let mut v = Vec::new();
    for i in 0.. {
        match unsafe { *n.add(i) } {
            0 => break,
            c => v.push(c),
        }
    }
    v.extend(LINK.encode_utf16().chain([0]));
    v
}

/// NtCreateSymbolicLinkObject: where it leads is in shared memory of its
/// name, its length first. (Cygwin's processes tell each other so which of
/// its process IDs a Windows one has: fork's return value.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateSymbolicLinkObject(h: *mut usize, _access: u32, attrs: *const usize, target: *const Counted) -> u32 {
    if target.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut w = unsafe { (*target).wide() };
    w.pop();
    let bytes = w.len() * 2;
    unsafe {
        object(h, attrs, false, |sa, _, n| {
            if n.is_null() {
                return 0;
            }
            let r = CreateFileMappingW(u32::MAX, sa, 4, 0, bytes as u32 + 4, link_name(n).as_ptr());
            if r != 0 && GetLastError() != 183 {
                let p = MapViewOfFileEx(r as u32, 2, 0, 0, 0, 0) as *mut u8;
                if !p.is_null() {
                    core::ptr::copy_nonoverlapping(w.as_ptr().cast(), p.add(4), bytes);
                    p.cast::<u32>().write(bytes as u32);
                    UnmapViewOfFile(p as usize);
                }
                SetLastError(0);
            }
            r
        })
    }
}

/// NtOpenSymbolicLinkObject. Programs (Cygwin) ask with it too whether a
/// device is there: the answer is that it is no link.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenSymbolicLinkObject(h: *mut usize, _access: u32, attrs: *const usize) -> u32 {
    if let Ok((_, Some(n))) = unsafe { attributes(attrs) } {
        if alloc::string::String::from_utf16_lossy(&n).eq_ignore_ascii_case("\\Device\\Null") {
            return 0xc000_0024;
        }
    }
    unsafe { object(h, attrs, true, |_, inherit, n| OpenFileMappingW(4, inherit, link_name(n).as_ptr())) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQuerySymbolicLinkObject(h: u32, target: *mut Counted, need: *mut u32) -> u32 {
    if target.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe {
        let p = MapViewOfFileEx(h, 4, 0, 0, 0, 0) as *const u8;
        if p.is_null() {
            return 0xc000_0008;
        }
        let n = p.cast::<u32>().read() as usize;
        let t = target.read_unaligned();
        let r = if t.room() < n {
            0xc000_0023 // STATUS_BUFFER_TOO_SMALL
        } else {
            core::ptr::copy_nonoverlapping(p.add(4), t.pointer() as *mut u8, n);
            target.write_unaligned(Counted::new(n, t.room(), t.pointer()));
            STATUS_SUCCESS
        };
        if !need.is_null() {
            *need = n as u32;
        }
        UnmapViewOfFile(p as usize);
        r
    }
}

/// NtTestAlert: run the calling thread's queued calls.
#[unsafe(no_mangle)]
pub extern "stdcall" fn NtTestAlert() -> u32 {
    unsafe { SleepEx(0, 1) };
    0
}

// ---- Events, mutants, semaphores ----

/// NtCreateEvent(handle, access, attributes, type, state): type 0 is a
/// notification event (reset by hand), 1 a synchronization event.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateEvent(h: *mut usize, _access: u32, attrs: *const usize, ty: u32, state: u32) -> u32 {
    unsafe { object(h, attrs, false, |sa, _, n| CreateEventW(sa, (ty == 0) as i32, (state & 0xff != 0) as i32, n)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenEvent(h: *mut usize, access: u32, attrs: *const usize) -> u32 {
    unsafe { object(h, attrs, true, |_, inherit, n| OpenEventW(access, inherit, n)) }
}

fn event_state(h: u32) -> Option<[u32; 2]> {
    let mut v = [0; 2];
    (unsafe { Rs2W32QueryEvent(h, &mut v) } != 0).then_some(v)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetEvent(h: u32, was: *mut u32) -> u32 {
    if !was.is_null() {
        unsafe { *was = event_state(h).map_or(0, |v| v[1]) };
    }
    if unsafe { SetEvent(h) } == 0 { status() } else { STATUS_SUCCESS }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtResetEvent(h: u32, was: *mut u32) -> u32 {
    if !was.is_null() {
        unsafe { *was = event_state(h).map_or(0, |v| v[1]) };
    }
    if unsafe { ResetEvent(h) } == 0 { status() } else { STATUS_SUCCESS }
}

/// NtQueryEvent: EVENT_BASIC_INFORMATION, the type and the state.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryEvent(h: u32, class: u32, buf: *mut [u32; 2], len: u32, need: *mut u32) -> u32 {
    if class != 0 {
        return STATUS_INVALID_INFO_CLASS;
    }
    if len < 8 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let Some([manual, on]) = event_state(h) else { return status() };
    unsafe {
        *buf = [1 - manual, on];
        if !need.is_null() {
            *need = 8;
        }
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateMutant(h: *mut usize, _access: u32, attrs: *const usize, owned: u32) -> u32 {
    unsafe { object(h, attrs, false, |sa, _, n| CreateMutexW(sa, (owned & 0xff != 0) as i32, n)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenMutant(h: *mut usize, access: u32, attrs: *const usize) -> u32 {
    unsafe { object(h, attrs, true, |_, inherit, n| OpenMutexW(access, inherit, n)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateSemaphore(h: *mut usize, _access: u32, attrs: *const usize, count: i32, max: i32) -> u32 {
    unsafe { object(h, attrs, false, |sa, _, n| CreateSemaphoreW(sa, count, max, n)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenSemaphore(h: *mut usize, access: u32, attrs: *const usize) -> u32 {
    unsafe { object(h, attrs, true, |_, inherit, n| OpenSemaphoreW(access, inherit, n)) }
}

// ---- Timers ----

/// When the timers this process set are due, for NtQueryTimer.
static mut DUE: Vec<(u32, i64)> = Vec::new();

fn time() -> i64 {
    let mut t = 0;
    unsafe { GetSystemTimeAsFileTime(&mut t) };
    t
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateTimer(h: *mut usize, _access: u32, attrs: *const usize, ty: u32) -> u32 {
    unsafe { object(h, attrs, false, |sa, _, n| CreateWaitableTimerW(sa, (ty == 0) as i32, n)) }
}

/// NtSetTimer(timer, due, routine, argument, resume, period, state before).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetTimer(h: u32, due: *const i64, routine: usize, arg: usize, resume: u32, period: i32, was: *mut u8) -> u32 {
    if !was.is_null() {
        unsafe { *was = event_state(h).map_or(0, |v| v[1]) as u8 };
    }
    let d = unsafe { due.read_unaligned() };
    {
        let at = if d < 0 { time() - d } else { d };
        let _g = LOCK.lock();
        let v = unsafe { &mut *(&raw mut DUE) };
        v.retain(|x| x.0 != h);
        v.push((h, at));
    }
    if unsafe { SetWaitableTimer(h, &d, period, routine, arg, (resume & 0xff) as i32) } == 0 { status() } else { STATUS_SUCCESS }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCancelTimer(h: u32, was: *mut u8) -> u32 {
    if !was.is_null() {
        unsafe { *was = event_state(h).map_or(0, |v| v[1]) as u8 };
    }
    if unsafe { CancelWaitableTimer(h) } == 0 { status() } else { STATUS_SUCCESS }
}

/// NtQueryTimer: TIMER_BASIC_INFORMATION, the time that is left (100 ns)
/// and whether it is signalled.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryTimer(h: u32, class: u32, buf: *mut i64, len: u32, need: *mut u32) -> u32 {
    if class != 0 {
        return STATUS_INVALID_INFO_CLASS;
    }
    if len < 16 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let Some([_, on]) = event_state(h) else { return status() };
    let _g = LOCK.lock();
    let due = unsafe { (*(&raw const DUE)).iter().find(|x| x.0 == h).map_or(0, |x| x.1) };
    unsafe {
        *buf = due - time();
        *buf.add(1) = on as i64;
        if !need.is_null() {
            *need = 16;
        }
    }
    STATUS_SUCCESS
}

// ---- Waits ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtWaitForSingleObject(h: u32, alertable: u32, timeout: *const i64) -> u32 {
    let ms = if timeout.is_null() {
        u32::MAX
    } else {
        let t = unsafe { timeout.read_unaligned() };
        let left = if t > 0 { (t - time()).max(0) } else { -t };
        (left as u64).div_ceil(10_000).min(u32::MAX as u64 - 1) as u32
    };
    match unsafe { WaitForSingleObjectEx(h, ms, (alertable & 0xff != 0) as i32) } {
        u32::MAX => status(),
        0x102 => STATUS_TIMEOUT,
        r => r,
    }
}

/// NtSetInformationThread: a thread's priority (3, or against the process's,
/// 4); the others are taken and mean nothing.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetInformationThread(h: u32, class: u32, buf: *const i32, len: u32) -> u32 {
    if class == 4 && len == 4 {
        unsafe { SetThreadPriority(h, *buf) };
    }
    STATUS_SUCCESS
}

// ---- Sections ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateSection(h: *mut usize, _access: u32, attrs: *const usize, size: *const u64, prot: u32, kind: u32, file: u32) -> u32 {
    let n = if size.is_null() { 0 } else { unsafe { size.read_unaligned() } };
    let file = if file == 0 { u32::MAX } else { file };
    unsafe { object(h, attrs, false, |sa, _, name| CreateFileMappingW(file, sa, prot | kind, (n >> 32) as u32, n as u32, name)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenSection(h: *mut usize, access: u32, attrs: *const usize) -> u32 {
    unsafe { object(h, attrs, true, |_, inherit, n| OpenFileMappingW(access, inherit, n)) }
}

/// NtMapViewOfSection(section, process, base, zero bits, commit, offset,
/// size, inherit, type, protection), of this process.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtMapViewOfSection(h: u32, process: u32, base: *mut usize, _zero_bits: usize, _commit: usize, offset: *mut i64, size: *mut usize, _inherit: u32, _ty: u32, prot: u32) -> u32 {
    if process != u32::MAX || base.is_null() || size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    // PAGE_WRITECOPY: FILE_MAP_COPY; to be written: FILE_MAP_WRITE.
    let access = match prot & 0xff {
        8 | 0x80 => 1,
        4 | 0x40 => 6,
        _ => 4,
    };
    let off = if offset.is_null() { 0 } else { unsafe { offset.read_unaligned() } };
    let (want, n) = unsafe { (*base, *size) };
    let p = unsafe { MapViewOfFileEx(h, access, (off >> 32) as u32, off as u32, n, want) };
    if p == 0 {
        return status();
    }
    if want != 0 && p != want {
        unsafe { UnmapViewOfFile(p) };
        return 0xc000_0018; // STATUS_CONFLICTING_ADDRESSES
    }
    unsafe {
        *base = p;
        if n == 0 {
            // MEMORY_BASIC_INFORMATION's RegionSize.
            let mut m = [0usize; 8];
            VirtualQuery(p, m.as_mut_ptr().cast(), size_of::<usize>() * if size_of::<usize>() == 8 { 6 } else { 7 });
            *size = m[3];
        } else {
            *size = n.next_multiple_of(4096);
        }
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtUnmapViewOfSection(_process: u32, at: usize) -> u32 {
    if unsafe { UnmapViewOfFile(at) } == 0 { 0xc000_0019 } else { STATUS_SUCCESS } // STATUS_NOT_MAPPED_VIEW
}

/// NtQueryVirtualMemory: MemoryBasicInformation. (Not the names of mapped
/// files.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryVirtualMemory(process: u32, addr: usize, class: u32, buf: *mut u8, len: usize, need: *mut usize) -> u32 {
    if class != 0 {
        return STATUS_INVALID_INFO_CLASS;
    }
    let n = unsafe { if process == u32::MAX { VirtualQuery(addr, buf, len) } else { VirtualQueryEx(process, addr, buf, len) } };
    if n == 0 {
        return if unsafe { GetLastError() } == 122 { STATUS_INFO_LENGTH_MISMATCH } else { STATUS_INVALID_PARAMETER };
    }
    if !need.is_null() {
        unsafe { *need = n };
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtLockVirtualMemory(_process: u32, _addr: usize, _size: usize, _how: u32) -> u32 {
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtUnlockVirtualMemory(_process: u32, _addr: usize, _size: usize, _how: u32) -> u32 {
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQuerySystemTime(t: *mut i64) -> u32 {
    unsafe { *t = time() };
    STATUS_SUCCESS
}

// ---- Transactions: none ----

const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtCreateTransaction(_h: usize, _access: u32, _attrs: usize, _uow: usize, _tm: u32, _options: u32, _level: u32, _flags: u32, _timeout: usize, _text: usize) -> u32 {
    STATUS_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtCommitTransaction(_h: u32, _wait: u32) -> u32 {
    STATUS_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtRollbackTransaction(_h: u32, _wait: u32) -> u32 {
    STATUS_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlGetCurrentTransaction() -> usize {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlSetCurrentTransaction(_h: usize) -> u32 {
    1
}
