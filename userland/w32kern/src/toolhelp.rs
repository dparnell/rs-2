//! Toolhelp32 (CreateToolhelp32Snapshot and the Process32, Thread32 and
//! Module32 walks) over OS/2's DosQuerySysState: the processes, their
//! threads and the modules they use, as they are when the snapshot is
//! taken (docs/WIN32.md, "Debugging"). Thread IDs are OS/2's, numbered
//! per process.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::handles::{self, Obj};
use crate::{err, fail, FALSE, TRUE};

const TH32CS_SNAPPROCESS: u32 = 0x2;
const TH32CS_SNAPTHREAD: u32 = 0x4;
const TH32CS_SNAPMODULE: u32 = 0x8;
const ERROR_NO_MORE_FILES: u32 = 18;
const ERROR_BAD_LENGTH: u32 = 24;

/// DosQuerySysState's lists: processes, modules (with their objects).
const QS_PROCESS: u32 = 0x1;
const QS_MTE: u32 = 0x4;
const QS_THREAD_SIZE: usize = 28;

unsafe extern "C" {
    #[link_name = "DOSCALLS.368"]
    fn DosQuerySysState(list: u32, level: u32, pid: u32, tid: u32, buf: *mut u8, cb: u32) -> u32;
}

pub struct Proc {
    pid: u32,
    ppid: u32,
    /// The kind of session (3: PM, 4: none, detached) and its number.
    kind: u32,
    session: u32,
    threads: Vec<u32>,
    exe: u16,
    libs: Vec<u16>,
}

pub struct Module {
    hmte: u16,
    deps: Vec<u16>,
    path: Vec<u8>,
    /// The first object's base and the span of all of them.
    base: u32,
    size: u32,
}

pub struct Snapshot {
    flags: u32,
    pid: u32,
    procs: Vec<Proc>,
    mods: Vec<Module>,
    /// The cursors of the three walks.
    at: [AtomicUsize; 3],
}

/// The system's state now, parsed.
fn query() -> Option<(Vec<Proc>, Vec<Module>)> {
    let mut size = 64 * 1024;
    let buf = loop {
        let mut b = alloc::vec![0u8; size];
        match unsafe { DosQuerySysState(QS_PROCESS | QS_MTE, QS_MTE, 0, 0, b.as_mut_ptr(), size as u32) } {
            0 => break b,
            111 if size < 4 * 1024 * 1024 => size *= 2,
            _ => return None,
        }
    };
    let base = buf.as_ptr() as usize;
    let end = base + buf.len();
    let ok = |a: usize, n: usize| a >= base && a + n <= end;
    let u16_at = |a: usize| if ok(a, 2) { unsafe { (a as *const u16).read_unaligned() } } else { 0 };
    let u32_at = |a: usize| if ok(a, 4) { unsafe { (a as *const u32).read_unaligned() } } else { 0 };
    let mut procs = Vec::new();
    let mut p = u32_at(base + 4) as usize;
    while ok(p, 60) && u32_at(p) == QS_PROCESS && procs.len() < 4096 {
        let thr = u32_at(p + 4) as usize;
        let n = u16_at(p + 26) as usize;
        let threads = (0..n).map(|i| u16_at(thr + i * QS_THREAD_SIZE + 4) as u32).collect();
        let nlib = u16_at(p + 38) as usize;
        let lib = u32_at(p + 48) as usize;
        let libs = (0..nlib).map(|i| u16_at(lib + i * 2)).collect();
        procs.push(Proc { pid: u16_at(p + 8) as u32, ppid: u16_at(p + 10) as u32, kind: u32_at(p + 12), session: u32_at(p + 20), threads, exe: u16_at(p + 24), libs });
        p = thr + n * QS_THREAD_SIZE;
    }
    let mut mods = Vec::new();
    let mut m = u32_at(base + 20) as usize;
    while m != 0 && ok(m, 24) && mods.len() < 8192 {
        let ndeps = u32_at(m + 8) as usize;
        let deps = (0..ndeps.min(256)).map(|i| u16_at(m + 24 + i * 2)).collect();
        let mut path = Vec::new();
        let mut a = u32_at(m + 20) as usize;
        while ok(a, 1) && path.len() < 259 {
            let c = unsafe { *(a as *const u8) };
            if c == 0 {
                break;
            }
            path.push(c);
            a += 1;
        }
        let nobj = u32_at(m + 12) as usize;
        let objs = u32_at(m + 16) as usize;
        let (mut lo, mut hi) = (u32::MAX, 0u32);
        for i in 0..nobj.min(64) {
            let (b, s) = (u32_at(objs + i * 12), u32_at(objs + i * 12 + 4));
            if objs != 0 && s != 0 {
                lo = lo.min(b);
                hi = hi.max(b.wrapping_add(s));
            }
        }
        let first = if objs != 0 && nobj != 0 { u32_at(objs) } else { 0 };
        mods.push(Module { hmte: u16_at(m + 4), deps, path, base: first, size: if lo < hi { hi - lo } else { 0 } });
        m = u32_at(m) as usize;
    }
    Some((procs, mods))
}

/// The modules a process uses: its program, then what it imports and
/// loaded, each once.
fn modules_of<'a>(p: &Proc, mods: &'a [Module]) -> Vec<&'a Module> {
    let mut out: Vec<&Module> = Vec::new();
    // A stack: the program comes off first, then what it imports (in
    // order, depth first), then the DLLs it loaded.
    let mut todo: Vec<u16> = p.libs.iter().rev().copied().collect();
    todo.push(p.exe);
    while let Some(h) = todo.pop() {
        if out.iter().any(|m| m.hmte == h) {
            continue;
        }
        let Some(m) = mods.iter().find(|m| m.hmte == h) else { continue };
        out.push(m);
        todo.extend(m.deps.iter().rev());
    }
    // The kernel's own (DOSCALLS...) have no image to show.
    out.retain(|m| m.base != 0);
    out
}

fn file_name(path: &[u8]) -> &[u8] {
    let i = path.iter().rposition(|&c| c == b'\\' || c == b'/' || c == b':').map_or(0, |i| i + 1);
    &path[i..]
}

/// Of every process: its number, its parent's, its session's, and whether
/// that has a console (it is not PM's and not detached).
pub fn sessions() -> Vec<(u32, u32, u32, bool)> {
    query().map(|(p, _)| p.iter().map(|p| (p.pid, p.ppid, p.session, p.kind != 3 && p.kind != 4)).collect()).unwrap_or_default()
}

/// The process that started `pid`; 0 if there is no such process.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32ParentProcess(pid: u32) -> u32 {
    query().and_then(|(p, _)| p.iter().find(|p| p.pid == pid).map(|p| p.ppid)).unwrap_or(0)
}

/// NtQuerySystemInformation's SystemProcessInformation (W32NTDLL): for each
/// process a SYSTEM_PROCESS_INFORMATION, its threads'
/// SYSTEM_THREAD_INFORMATIONs and its name. Times and memory are 0.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2W32SystemProcesses(buf: *mut u8, n: u32, ret: *mut u32) -> u32 {
    const W: usize = size_of::<usize>();
    // The two structures' sizes, and where the process's id and the
    // thread's ids are.
    const PROC: usize = if W == 8 { 256 } else { 184 };
    const THREAD: usize = if W == 8 { 80 } else { 64 };
    const PID: usize = if W == 8 { 80 } else { 68 };
    const TID: usize = if W == 8 { 40 } else { 32 };
    let Some((procs, mods)) = query() else { return 0xC000_0017 };
    let mut out: Vec<u8> = Vec::new();
    // The names' places, whose addresses depend on the buffer.
    let mut last = 0;
    for (i, p) in procs.iter().enumerate() {
        let at = out.len();
        if i != 0 {
            out[last..last + 4].copy_from_slice(&((at - last) as u32).to_le_bytes());
        }
        last = at;
        let path = mods.iter().find(|m| m.hmte == p.exe).map_or(&[][..], |m| &m.path);
        let name = file_name(path);
        let text = at + PROC + p.threads.len() * THREAD;
        out.resize((text + (name.len() + 1) * 2 + 7) & !7, 0);
        let mut put = |o: usize, v: usize, size: usize| out[at + o..at + o + size].copy_from_slice(&v.to_le_bytes()[..size]);
        put(4, p.threads.len(), 4);
        if !name.is_empty() {
            put(56, name.len() * 2, 2);
            put(58, name.len() * 2 + 2, 2);
            put(56 + W, buf as usize + text, W);
        }
        put(56 + 2 * W, 8, 4);
        put(PID, p.pid as usize, W);
        put(PID + W, p.ppid as usize, W);
        for (k, &t) in p.threads.iter().enumerate() {
            let o = PROC + k * THREAD;
            put(o + TID, p.pid as usize, W);
            put(o + TID + W, t as usize, W);
            put(o + TID + 2 * W, 8, 4);
            put(o + TID + 2 * W + 4, 8, 4);
        }
        for (k, &c) in name.iter().enumerate() {
            put(text - at + k * 2, c as usize, 2);
        }
    }
    if !ret.is_null() {
        unsafe { *ret = out.len() as u32 };
    }
    if (n as usize) < out.len() {
        return 0xC000_0004; // STATUS_INFO_LENGTH_MISMATCH
    }
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), buf, out.len()) };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> usize {
    let Some((procs, mods)) = query() else { return fail(err::NOT_ENOUGH_MEMORY, crate::handle(handles::INVALID_HANDLE_VALUE)) };
    let pid = if pid == 0 { crate::process::GetCurrentProcessId() } else { pid };
    if flags & TH32CS_SNAPMODULE != 0 && !procs.iter().any(|p| p.pid == pid) {
        return fail(err::INVALID_PARAMETER, crate::handle(handles::INVALID_HANDLE_VALUE));
    }
    let s = Snapshot { flags, pid, procs, mods, at: Default::default() };
    crate::handle(handles::add(Obj::Snapshot(Arc::new(s))))
}

fn snapshot(h: u32) -> Option<Arc<Snapshot>> {
    match handles::get(h) {
        Some(Obj::Snapshot(s)) => Some(s),
        _ => None,
    }
}

/// 64-bit programs' structures have wider pointers.
const WIDE: bool = size_of::<usize>() == 8;

unsafe fn put(p: *mut u8, o: usize, v: u32) {
    unsafe { (p.add(o) as *mut u32).write_unaligned(v) };
}

/// Put `s` as a NUL-terminated string of `max` characters at `o`.
unsafe fn put_str(p: *mut u8, o: usize, s: &[u8], max: usize, wide: bool) {
    let n = s.len().min(max - 1);
    unsafe {
        for (i, &c) in s[..n].iter().enumerate() {
            if wide {
                (p.add(o + i * 2) as *mut u16).write_unaligned(c as u16);
            } else {
                *p.add(o + i) = c;
            }
        }
        if wide {
            (p.add(o + n * 2) as *mut u16).write_unaligned(0);
        } else {
            *p.add(o + n) = 0;
        }
    }
}

/// One step of a walk: the cursor `which` reset (`first`) or moved on;
/// `fill` writes entry `i` and says whether there is one.
fn walk(h: u32, which: usize, first: bool, fill: impl FnOnce(&Snapshot, usize) -> bool) -> i32 {
    let Some(s) = snapshot(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let i = if first {
        s.at[which].store(1, Ordering::SeqCst);
        0
    } else {
        s.at[which].fetch_add(1, Ordering::SeqCst)
    };
    if fill(&s, i) { TRUE } else { fail(ERROR_NO_MORE_FILES, FALSE) }
}

/// PROCESSENTRY32 (A: 296 bytes, W: 556; in 64-bit programs 304 and 568,
/// its heap ID being 8 bytes).
fn process_entry(h: u32, e: *mut u8, first: bool, wide: bool) -> i32 {
    let need = match (WIDE, wide) {
        (false, false) => 296,
        (false, true) => 556,
        (true, false) => 304,
        (true, true) => 568,
    };
    let k = if WIDE { 8 } else { 0 };
    if e.is_null() || unsafe { (e as *const u32).read_unaligned() } < need {
        return fail(ERROR_BAD_LENGTH, FALSE);
    }
    walk(h, 0, first, |s, i| {
        if s.flags & TH32CS_SNAPPROCESS == 0 {
            return false;
        }
        let Some(p) = s.procs.get(i) else { return false };
        let path = s.mods.iter().find(|m| m.hmte == p.exe).map_or(&[][..], |m| &m.path[..]);
        unsafe {
            core::ptr::write_bytes(e.add(4), 0, need as usize - 4);
            put(e, 8, p.pid);
            put(e, 20 + k, p.threads.len() as u32);
            put(e, 24 + k, p.ppid);
            put(e, 28 + k, 8);
            put_str(e, 36 + k, file_name(path), 260, wide);
        }
        true
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Process32First(h: u32, e: *mut u8) -> i32 {
    process_entry(h, e, true, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Process32Next(h: u32, e: *mut u8) -> i32 {
    process_entry(h, e, false, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Process32FirstW(h: u32, e: *mut u8) -> i32 {
    process_entry(h, e, true, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Process32NextW(h: u32, e: *mut u8) -> i32 {
    process_entry(h, e, false, true)
}

/// THREADENTRY32 (28 bytes): every process's threads.
fn thread_entry(h: u32, e: *mut u8, first: bool) -> i32 {
    if e.is_null() || unsafe { (e as *const u32).read_unaligned() } < 28 {
        return fail(ERROR_BAD_LENGTH, FALSE);
    }
    walk(h, 1, first, |s, i| {
        if s.flags & TH32CS_SNAPTHREAD == 0 {
            return false;
        }
        let Some((pid, tid)) = s.procs.iter().flat_map(|p| p.threads.iter().map(move |&t| (p.pid, t))).nth(i) else { return false };
        unsafe {
            core::ptr::write_bytes(e.add(4), 0, 24);
            put(e, 8, tid);
            put(e, 12, pid);
            put(e, 16, 8);
        }
        true
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Thread32First(h: u32, e: *mut u8) -> i32 {
    thread_entry(h, e, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Thread32Next(h: u32, e: *mut u8) -> i32 {
    thread_entry(h, e, false)
}

/// MODULEENTRY32 (A: 548 bytes, W: 1064; in 64-bit programs 568 and 1080): the snapshot's process's
/// modules.
fn module_entry(h: u32, e: *mut u8, first: bool, wide: bool) -> i32 {
    let need = match (WIDE, wide) {
        (false, false) => 548,
        (false, true) => 1064,
        (true, false) => 568,
        (true, true) => 1080,
    };
    let (base, size, hmod, name) = if WIDE { (24, 32, 40, 48) } else { (20, 24, 28, 32) };
    if e.is_null() || unsafe { (e as *const u32).read_unaligned() } < need {
        return fail(ERROR_BAD_LENGTH, FALSE);
    }
    walk(h, 2, first, |s, i| {
        if s.flags & TH32CS_SNAPMODULE == 0 {
            return false;
        }
        let Some(p) = s.procs.iter().find(|p| p.pid == s.pid) else { return false };
        let Some(m) = modules_of(p, &s.mods).get(i).copied() else { return false };
        let k = if wide { 2 } else { 1 };
        unsafe {
            core::ptr::write_bytes(e.add(4), 0, need as usize - 4);
            put(e, 4, 1);
            put(e, 8, s.pid);
            put(e, 12, 0xffff);
            put(e, 16, 0xffff);
            put(e, base, m.base);
            put(e, size, m.size);
            put(e, hmod, m.base);
            put_str(e, name, file_name(&m.path), 256, wide);
            put_str(e, name + 256 * k, &m.path, 260, wide);
        }
        true
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Module32First(h: u32, e: *mut u8) -> i32 {
    module_entry(h, e, true, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Module32Next(h: u32, e: *mut u8) -> i32 {
    module_entry(h, e, false, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Module32FirstW(h: u32, e: *mut u8) -> i32 {
    module_entry(h, e, true, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Module32NextW(h: u32, e: *mut u8) -> i32 {
    module_entry(h, e, false, true)
}

/// Toolhelp32ReadProcessMemory: ReadProcessMemory on a process ID.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Toolhelp32ReadProcessMemory(pid: u32, addr: usize, buf: *mut u8, n: usize, done: *mut usize) -> i32 {
    let h = if pid == 0 || pid == crate::process::GetCurrentProcessId() {
        handles::CURRENT_PROCESS
    } else {
        crate::process::OpenProcess(0, 0, pid) as u32
    };
    let r = unsafe { crate::debug::ReadProcessMemory(h, addr, buf, n, done) };
    if h != handles::CURRENT_PROCESS {
        handles::CloseHandle(h);
    }
    r
}

// ---- PSAPI (PSAPI.DLL is W32KERN; KERNEL32's K32 names too) ----

/// The process a handle is of: its ID (ours for the pseudo handle).
fn pid_of(h: u32) -> Option<u32> {
    match crate::debug::process_of(h)? {
        0 => Some(crate::process::GetCurrentProcessId()),
        p => Some(p),
    }
}

/// The modules of the process `h` is of: (base, size, entry, path).
fn modules_by_handle(h: u32) -> Option<Vec<(u32, u32, u32, Vec<u8>)>> {
    let pid = pid_of(h)?;
    let (procs, mods) = query()?;
    let p = procs.iter().find(|p| p.pid == pid)?;
    Some(modules_of(p, &mods).into_iter().map(|m| (m.base, m.size, 0, m.path.clone())).collect())
}

unsafe fn put_n(out: *mut u32, i: usize, v: u32) {
    unsafe { out.add(i).write_unaligned(v) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumProcesses(out: *mut u32, cb: u32, needed: *mut u32) -> i32 {
    let Some((procs, _)) = query() else { return fail(err::NOT_ENOUGH_MEMORY, FALSE) };
    let n = procs.len().min(cb as usize / 4);
    for (i, p) in procs.iter().take(n).enumerate() {
        unsafe { put_n(out, i, p.pid) };
    }
    if !needed.is_null() {
        unsafe { *needed = n as u32 * 4 };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumProcessModules(h: u32, out: *mut usize, cb: u32, needed: *mut u32) -> i32 {
    let Some(ms) = modules_by_handle(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    for (i, m) in ms.iter().take(cb as usize / size_of::<usize>()).enumerate() {
        unsafe { out.add(i).write_unaligned(m.0 as usize) };
    }
    if !needed.is_null() {
        unsafe { *needed = (ms.len() * size_of::<usize>()) as u32 };
    }
    TRUE
}

/// The module `hm` (0: the program) of the process `h` is of.
fn module_by_handle(h: u32, hm: u32) -> Option<(u32, u32, u32, Vec<u8>)> {
    let ms = modules_by_handle(h)?;
    if hm == 0 {
        return ms.into_iter().next();
    }
    ms.into_iter().find(|m| m.0 == hm)
}

/// Copy a name into a caller's buffer of `n` characters: its length.
unsafe fn copy_name(s: &[u8], buf: *mut u8, n: u32, wide: bool) -> u32 {
    if buf.is_null() || n == 0 {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let len = s.len().min(n as usize - 1);
    unsafe { put_str(buf, 0, &s[..len], len + 1, wide) };
    len as u32
}

fn base_name(h: u32, hm: u32, buf: *mut u8, n: u32, wide: bool) -> u32 {
    match module_by_handle(h, hm) {
        Some(m) => unsafe { copy_name(file_name(&m.3), buf, n, wide) },
        None => fail(err::INVALID_HANDLE, 0),
    }
}

fn file_name_ex(h: u32, hm: u32, buf: *mut u8, n: u32, wide: bool) -> u32 {
    match module_by_handle(h, hm) {
        Some(m) => unsafe { copy_name(&m.3, buf, n, wide) },
        None => fail(err::INVALID_HANDLE, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetModuleBaseNameA(h: u32, hm: u32, buf: *mut u8, n: u32) -> u32 {
    base_name(h, hm, buf, n, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetModuleBaseNameW(h: u32, hm: u32, buf: *mut u8, n: u32) -> u32 {
    base_name(h, hm, buf, n, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetModuleFileNameExA(h: u32, hm: u32, buf: *mut u8, n: u32) -> u32 {
    file_name_ex(h, hm, buf, n, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetModuleFileNameExW(h: u32, hm: u32, buf: *mut u8, n: u32) -> u32 {
    file_name_ex(h, hm, buf, n, true)
}

/// GetProcessImageFileName: the program's path.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetProcessImageFileNameA(h: u32, buf: *mut u8, n: u32) -> u32 {
    file_name_ex(h, 0, buf, n, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetProcessImageFileNameW(h: u32, buf: *mut u8, n: u32) -> u32 {
    file_name_ex(h, 0, buf, n, true)
}

/// MODULEINFO: base, size, entry point (0: not known here).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetModuleInformation(h: u32, hm: u32, info: *mut usize, cb: u32) -> i32 {
    if info.is_null() || (cb as usize) < 3 * size_of::<usize>() {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    let Some(m) = module_by_handle(h, hm) else { return fail(err::INVALID_HANDLE, FALSE) };
    unsafe {
        info.write_unaligned(m.0 as usize);
        info.add(1).write_unaligned(m.1 as usize);
        info.add(2).write_unaligned(m.2 as usize);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn K32EnumProcesses(out: *mut u32, cb: u32, needed: *mut u32) -> i32 {
    unsafe { EnumProcesses(out, cb, needed) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn K32EnumProcessModules(h: u32, out: *mut usize, cb: u32, needed: *mut u32) -> i32 {
    unsafe { EnumProcessModules(h, out, cb, needed) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn K32GetModuleBaseNameA(h: u32, hm: usize, buf: *mut u8, n: u32) -> u32 {
    base_name(h, hm as u32, buf, n, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn K32GetModuleBaseNameW(h: u32, hm: usize, buf: *mut u8, n: u32) -> u32 {
    base_name(h, hm as u32, buf, n, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn K32GetModuleFileNameExA(h: u32, hm: usize, buf: *mut u8, n: u32) -> u32 {
    file_name_ex(h, hm as u32, buf, n, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn K32GetModuleFileNameExW(h: u32, hm: usize, buf: *mut u8, n: u32) -> u32 {
    file_name_ex(h, hm as u32, buf, n, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn K32GetModuleInformation(h: u32, hm: usize, info: *mut usize, cb: u32) -> i32 {
    unsafe { GetModuleInformation(h, hm as u32, info, cb) }
}
