//! KERNEL32 functions the JDK (its installer, java.exe, the JVM and its
//! DLLs) needs that had no place elsewhere yet: W forms of file calls,
//! anonymous pipes, pointer encoding, version checks, and polite answers
//! for what rs2 lacks (I/O completion ports, change notification, hard
//! links, backup streams).

use alloc::vec::Vec;

use crate::file::*;
use crate::handles::{self, Obj};
use crate::text::{from_wide, to_wide};
use crate::{cstr, err, fail, put_wstr, wstr, z, FALSE, TRUE};

fn a(p: *const u16) -> Vec<u8> {
    z(&from_wide(unsafe { wstr(p) }))
}

/// A W argument as an A one (NULL stays NULL).
fn a_opt(p: *const u16) -> Option<Vec<u8>> {
    if p.is_null() { None } else { Some(a(p)) }
}

fn ptr(v: &Option<Vec<u8>>) -> *const u8 {
    v.as_ref().map(|v| v.as_ptr()).unwrap_or(core::ptr::null())
}

// ---- Files, W forms ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RemoveDirectoryW(name: *const u16) -> i32 {
    RemoveDirectoryA(a(name).as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetFileAttributesW(name: *const u16, attr: u32) -> i32 {
    unsafe { SetFileAttributesA(a(name).as_ptr(), attr) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileAttributesExW(name: *const u16, level: u32, info: *mut u32) -> i32 {
    unsafe { GetFileAttributesExA(a(name).as_ptr(), level, info) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CopyFileW(from: *const u16, to: *const u16, fail_if_exists: i32) -> i32 {
    unsafe { CopyFileA(a(from).as_ptr(), a(to).as_ptr(), fail_if_exists) }
}

/// CopyFileEx: no progress callbacks; COPY_FILE_FAIL_IF_EXISTS kept.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CopyFileExW(from: *const u16, to: *const u16, _progress: usize, _data: usize, _cancel: *const i32, flags: u32) -> i32 {
    unsafe { CopyFileW(from, to, (flags & 1) as i32) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CopyFileExA(from: *const u8, to: *const u8, _progress: usize, _data: usize, _cancel: *const i32, flags: u32) -> i32 {
    unsafe { CopyFileA(from, to, (flags & 1) as i32) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MoveFileW(from: *const u16, to: *const u16) -> i32 {
    unsafe { MoveFileA(a(from).as_ptr(), a(to).as_ptr()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32 {
    let t = a_opt(to);
    unsafe { MoveFileExA(a(from).as_ptr(), ptr(&t), flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDriveTypeW(root: *const u16) -> u32 {
    let r = a_opt(root);
    GetDriveTypeA(ptr(&r))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDiskFreeSpaceExW(root: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32 {
    let r = a_opt(root);
    unsafe { GetDiskFreeSpaceExA(ptr(&r), avail, total, free) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDiskFreeSpaceW(root: *const u16, spc: *mut u32, bps: *mut u32, free: *mut u32, total: *mut u32) -> i32 {
    let r = a_opt(root);
    unsafe { GetDiskFreeSpaceA(ptr(&r), spc, bps, free, total) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVolumeInformationW(root: *const u16, name: *mut u16, nsize: u32, serial: *mut u32, maxlen: *mut u32, flags: *mut u32, fsname: *mut u16, fssize: u32) -> i32 {
    let r = a_opt(root);
    let mut n = [0u8; 64];
    let mut f = [0u8; 64];
    if unsafe { GetVolumeInformationA(ptr(&r), n.as_mut_ptr(), 64, serial, maxlen, flags, f.as_mut_ptr(), 64) } == FALSE {
        return FALSE;
    }
    unsafe {
        if !name.is_null() {
            put_wstr(&to_wide(cstr(n.as_ptr())), name, nsize);
        }
        if !fsname.is_null() {
            put_wstr(&to_wide(cstr(f.as_ptr())), fsname, fssize);
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTempFileNameW(dir: *const u16, prefix: *const u16, unique: u32, out: *mut u16) -> u32 {
    let mut b = [0u8; 260];
    let r = unsafe { GetTempFileNameA(a(dir).as_ptr(), a(prefix).as_ptr(), unique, b.as_mut_ptr()) };
    if r != 0 {
        unsafe { put_wstr(&to_wide(cstr(b.as_ptr())), out, 260) };
    }
    r
}

/// The volume's root ("X:\") of a path.
fn volume_root(p: &[u8]) -> Vec<u8> {
    if p.len() >= 2 && p[1] == b':' {
        alloc::vec![p[0], b':', b'\\']
    } else {
        let mut cur = [0u8; 260];
        let n = unsafe { GetCurrentDirectoryA(260, cur.as_mut_ptr()) } as usize;
        if n >= 2 { alloc::vec![cur[0], b':', b'\\'] } else { b"C:\\".to_vec() }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVolumePathNameA(file: *const u8, buf: *mut u8, size: u32) -> i32 {
    let r = volume_root(unsafe { cstr(file) });
    if (size as usize) < r.len() + 1 {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { crate::put_str(&r, buf, size) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVolumePathNameW(file: *const u16, buf: *mut u16, size: u32) -> i32 {
    let r = volume_root(&from_wide(unsafe { wstr(file) }));
    if (size as usize) < r.len() + 1 {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { put_wstr(&to_wide(&r), buf, size) };
    TRUE
}

/// FindFirstFileEx: the standard information level, no filters.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindFirstFileExA(name: *const u8, _level: u32, data: *mut u8, _op: u32, _filter: usize, _flags: u32) -> usize {
    unsafe { FindFirstFileA(name, data) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindFirstFileExW(name: *const u16, _level: u32, data: *mut u8, _op: u32, _filter: usize, _flags: u32) -> usize {
    unsafe { FindFirstFileW(name, data) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateHardLinkW(_new: *const u16, _old: *const u16, _sa: usize) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateHardLinkA(_new: *const u8, _old: *const u8, _sa: usize) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReadDirectoryChangesW(_h: u32, _buf: usize, _n: u32, _sub: i32, _filter: u32, _ret: usize, _ov: usize, _done: usize) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CancelIo(_h: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BackupRead(_h: u32, _buf: usize, _n: u32, _read: *mut u32, _abort: i32, _sec: i32, _ctx: usize) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BackupSeek(_h: u32, _lo: u32, _hi: u32, _slo: *mut u32, _shi: *mut u32, _ctx: usize) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeviceIoControl(_h: u32, _code: u32, _inb: usize, _inn: u32, _outb: usize, _outn: u32, _ret: *mut u32, _ov: usize) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

// ---- Pipes ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreatePipe(read: *mut usize, write: *mut usize, _sa: usize, size: u32) -> i32 {
    let (mut r, mut w) = (0u32, 0u32);
    let rc = unsafe { os2::DosCreatePipe(&mut r, &mut w, if size == 0 { 4096 } else { size }) };
    if rc != 0 {
        return fail(crate::win_error(rc), FALSE);
    }
    unsafe {
        *read = crate::handle(handles::add(Obj::File { hf: r }));
        *write = crate::handle(handles::add(Obj::File { hf: w }));
    }
    TRUE
}

unsafe extern "C" {
    #[link_name = "RS2API.439"]
    fn Rs2W32PeekPipe(hf: u32, buf: *mut u8, cb: u32, read: *mut u32, avail: *mut u32) -> u32;
}

/// Whether a pipe's other end is closed and nothing is left in it.
pub fn pipe_broken(hf: u32) -> bool {
    let (mut got, mut total) = (0u32, 0u32);
    unsafe { Rs2W32PeekPipe(hf, core::ptr::null_mut(), 0, &mut got, &mut total) == 109 }
}

/// PeekNamedPipe: how much a pipe, anonymous or named, holds, and a copy
/// of it. ERROR_BROKEN_PIPE ends the loop of a program that polls the
/// output of one it started (Oracle's RemoteExecService).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PeekNamedPipe(h: u32, buf: *mut u8, size: u32, read: *mut u32, avail: *mut u32, left: *mut u32) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let (mut got, mut total) = (0u32, 0u32);
    let rc = unsafe { Rs2W32PeekPipe(hf, buf, if buf.is_null() { 0 } else { size }, &mut got, &mut total) };
    if rc != 0 {
        // ERROR_BAD_PIPE (a file, the console): ERROR_INVALID_FUNCTION.
        return fail(if rc == 230 { 1 } else { crate::win_error(rc) }, FALSE);
    }
    unsafe {
        if !read.is_null() {
            *read = got;
        }
        if !avail.is_null() {
            *avail = total;
        }
        if !left.is_null() {
            *left = 0;
        }
    }
    TRUE
}

// ---- Modules ----

/// GetModuleHandleEx: by name, or (GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS)
/// the module holding an address.
fn module_ex(flags: u32, name: *const u8, out: *mut usize) -> i32 {
    if out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let h = if flags & 4 != 0 {
        let addr = name as u32;
        let mut best = 0u32;
        for (base, _) in crate::process::pe_modules() {
            if base <= addr && base > best {
                best = base;
            }
        }
        // Within that module's image (its SizeOfImage), else none of them.
        if best != 0 {
            let pe = best + unsafe { ((best + 0x3c) as *const u32).read() };
            if addr - best >= unsafe { ((pe + 0x50) as *const u32).read() } {
                best = 0;
            }
        }
        if best == 0 {
            // An OS/2 module's code (W32 DLLs): its handle.
            let (mut hmod, mut obj, mut off) = (0u32, 0u32, 0u32);
            let mut nm = [0u8; 260];
            if unsafe { DosQueryModFromEIP(&mut hmod, &mut obj, 260, nm.as_mut_ptr(), &mut off, addr) } == 0 {
                best = hmod;
            }
        }
        best
    } else {
        unsafe { crate::process::GetModuleHandleA(name) as u32 }
    };
    unsafe { *out = h as usize };
    if h == 0 { fail(err::MOD_NOT_FOUND, FALSE) } else { TRUE }
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.360"]
    fn DosQueryModFromEIP(hmod: *mut u32, obj: *mut u32, n: u32, name: *mut u8, off: *mut u32, eip: u32) -> u32;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetModuleHandleExA(flags: u32, name: *const u8, out: *mut usize) -> i32 {
    module_ex(flags, name, out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetModuleHandleExW(flags: u32, name: *const u16, out: *mut usize) -> i32 {
    if flags & 4 != 0 || name.is_null() {
        return module_ex(flags, name as *const u8, out);
    }
    let n = a(name);
    module_ex(flags, n.as_ptr(), out)
}

// ---- Threads ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenThread(_access: u32, _inherit: i32, id: u32) -> usize {
    match crate::sync::thread_object(id) {
        Some(o) => crate::handle(handles::add(Obj::Wait(o))),
        None => fail(err::INVALID_PARAMETER, 0),
    }
}

// ---- Pointers, heaps, memory ----

/// EncodePointer and DecodePointer: the same pointer (they need only be
/// each other's inverse).
#[unsafe(no_mangle)]
pub extern "stdcall" fn EncodePointer(p: usize) -> usize {
    p
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn DecodePointer(p: usize) -> usize {
    p
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn EncodeSystemPointer(p: usize) -> usize {
    p
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn DecodeSystemPointer(p: usize) -> usize {
    p
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapSetInformation(_h: u32, _class: u32, _info: usize, _n: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapWalk(_h: u32, _entry: usize) -> i32 {
    fail(err::NO_MORE_ITEMS, FALSE)
}

/// MEMORYSTATUSEX, from GlobalMemoryStatus.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalMemoryStatusEx(m: *mut u32) -> i32 {
    if m.is_null() || unsafe { *m } < 64 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let s = crate::mem::memory_status();
    unsafe {
        *m.add(1) = s[1];
        let q = m.add(2) as *mut u64;
        for (i, v) in [s[2], s[3], s[4], s[5], s[6], s[7], 0].iter().enumerate() {
            q.add(i).write_unaligned(*v as u64);
        }
    }
    TRUE
}

// ---- Versions, languages, the console ----

fn compare(have: u32, want: u32, cond: u64) -> bool {
    match cond {
        1 => have == want,
        2 => have > want,
        3 => have >= want,
        4 => have < want,
        5 => have <= want,
        _ => true,
    }
}

/// VerifyVersionInfo: against the Windows rs2 reports (misc::winver:
/// Windows XP SP3, 5.1.2600, workstation, unless a compatibility layer
/// says otherwise).
fn verify(major: u32, minor: u32, build: u32, platform: u32, spmaj: u32, spmin: u32, suite: u32, product: u32, ty: u32, mask: u64) -> i32 {
    let cond = |bit: u32| (mask >> (bit * 3)) & 7;
    let v = crate::misc::winver();
    let have = [v.major, v.minor, v.sp.0, v.sp.1];
    let want = [major, minor, spmaj, spmin];
    let bits = [1u32, 0, 5, 4]; // MAJOR (2), MINOR (1), SPMAJOR (0x20), SPMINOR (0x10)
    let mut ok = true;
    // The version parts given compare as one number, most significant
    // first, with the condition of the first.
    let given: Vec<usize> = (0..4).filter(|&i| ty & (1 << bits[i]) != 0).collect();
    if let Some(&first) = given.first() {
        let c = cond(bits[first]);
        let mut ord = core::cmp::Ordering::Equal;
        for &i in &given {
            ord = have[i].cmp(&want[i]);
            if ord != core::cmp::Ordering::Equal {
                break;
            }
        }
        ok &= match c {
            1 => ord.is_eq(),
            2 => ord.is_gt(),
            3 => ord.is_ge(),
            4 => ord.is_lt(),
            5 => ord.is_le(),
            _ => true,
        };
    }
    if ty & 4 != 0 {
        ok &= compare(v.build, build, cond(2));
    }
    if ty & 8 != 0 {
        ok &= compare(v.platform, platform, cond(3));
    }
    if ty & 0x40 != 0 {
        // VER_SUITENAME: rs2 has no suites (no Terminal Server: IE 5's
        // setup asks to switch one to install mode). VER_AND wants all
        // the bits, VER_OR one of them.
        let have = 0u32;
        ok &= match cond(6) {
            6 => have & suite == suite,
            7 => have & suite != 0,
            _ => true,
        };
    }
    if ty & 0x80 != 0 {
        ok &= compare(1, product, cond(7));
    }
    if ok { TRUE } else { fail(1150, FALSE) } // ERROR_OLD_WIN_VERSION
}

unsafe fn verify_info(info: *const u8, csd: usize, ty: u32, mask: u64) -> i32 {
    if info.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let u = |o: usize| unsafe { (info.add(o) as *const u32).read_unaligned() };
    let h = |o: usize| unsafe { (info.add(o) as *const u16).read_unaligned() } as u32;
    let sp = 20 + csd;
    verify(u(4), u(8), u(12), u(16), h(sp), h(sp + 2), h(sp + 4), unsafe { *info.add(sp + 6) } as u32, ty, mask)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerifyVersionInfoW(info: *const u8, ty: u32, mask: u64) -> i32 {
    unsafe { verify_info(info, 256, ty, mask) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VerifyVersionInfoA(info: *const u8, ty: u32, mask: u64) -> i32 {
    unsafe { verify_info(info, 128, ty, mask) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUserDefaultUILanguage() -> u16 {
    0x0409
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSystemDefaultUILanguage() -> u16 {
    0x0409
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetConsoleWindow() -> usize {
    0
}

/// GetSystemWow64Directory: the 32-bit programs' system directory, for a
/// 64-bit program; for a 32-bit one rs2 is a 32-bit Windows, without one.
fn wow64_dir() -> Option<alloc::vec::Vec<u8>> {
    let mut v = crate::misc::windows_dir();
    v.extend_from_slice(b"\\SYSTEM32");
    cfg!(target_arch = "x86_64").then_some(v)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemWow64DirectoryA(buf: *mut u8, n: u32) -> u32 {
    match wow64_dir() {
        Some(d) => unsafe { crate::put_str(&d, buf, n) },
        None => fail(err::CALL_NOT_IMPLEMENTED, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemWow64DirectoryW(buf: *mut u16, n: u32) -> u32 {
    match wow64_dir() {
        Some(d) => unsafe { crate::put_wstr(&crate::text::to_wide(&d), buf, n) },
        None => fail(err::CALL_NOT_IMPLEMENTED, 0),
    }
}

/// EnumSystemLocales: US English, the one locale rs2's Win32 layer has.
#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumSystemLocalesA(proc_: usize, _flags: u32) -> i32 {
    if proc_ == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let f: unsafe extern "stdcall" fn(*const u8) -> i32 = unsafe { core::mem::transmute(proc_ as usize) };
    unsafe { f(b"00000409\0".as_ptr()) };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumSystemLocalesW(proc_: usize, _flags: u32) -> i32 {
    if proc_ == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let w: Vec<u16> = "00000409\0".encode_utf16().collect();
    let f: unsafe extern "stdcall" fn(*const u16) -> i32 = unsafe { core::mem::transmute(proc_ as usize) };
    unsafe { f(w.as_ptr()) };
    TRUE
}

/// FormatMessageW: the A text (system messages, or the template made
/// narrow) with %n inserts filled from wide strings (or numbers for
/// !d! !u! !x!).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FormatMessageW(flags: u32, src: *const u16, id: u32, lang: u32, buf: *mut u16, size: u32, args: *const usize) -> u32 {
    const ALLOCATE: u32 = 0x100;
    const IGNORE_INSERTS: u32 = 0x200;
    const FROM_STRING: u32 = 0x400;
    let tmpl: Vec<u16> = if flags & FROM_STRING != 0 {
        unsafe { wstr(src) }.to_vec()
    } else {
        let mut b = alloc::vec![0u8; 1024];
        let n = unsafe { crate::misc::FormatMessageA((flags & !(ALLOCATE | FROM_STRING)) | IGNORE_INSERTS, src as *const u8, id, lang, b.as_mut_ptr(), 1024, core::ptr::null()) };
        if n == 0 {
            return 0;
        }
        to_wide(&b[..n as usize])
    };
    let args = if flags & IGNORE_INSERTS != 0 { args } else { unsafe { crate::misc::insert_args(flags, args) } };
    let mut out: Vec<u16> = Vec::new();
    let mut i = 0;
    let pct = b'%' as u16;
    while i < tmpl.len() {
        let c = tmpl[i];
        if c == pct && i + 1 < tmpl.len() && flags & IGNORE_INSERTS == 0 {
            let d = tmpl[i + 1];
            if (b'1' as u16..=b'9' as u16).contains(&d) && !args.is_null() {
                let mut k = (d - b'0' as u16) as usize;
                i += 2;
                if i < tmpl.len() && (b'0' as u16..=b'9' as u16).contains(&tmpl[i]) {
                    k = k * 10 + (tmpl[i] - b'0' as u16) as usize;
                    i += 1;
                }
                let mut fmt: Vec<u16> = Vec::new();
                if tmpl.get(i) == Some(&(b'!' as u16)) {
                    if let Some(j) = tmpl[i + 1..].iter().position(|&x| x == b'!' as u16) {
                        fmt = tmpl[i + 1..i + 1 + j].to_vec();
                        i += j + 2;
                    }
                }
                let f: Vec<u8> = fmt.iter().map(|&c| c as u8).collect();
                let sp = crate::misc::Spec::parse(if f.is_empty() { b"s" } else { &f });
                let v = unsafe { *args.add(k - 1) };
                if !sp.is_string() {
                    out.extend(sp.number(v).iter().map(|&c| c as u16));
                } else if v == 0 {
                    out.extend(sp.pad(to_wide(b"(null)"), b' ' as u16));
                } else if sp.conv == b'S' || sp.size == b'h' {
                    out.extend(sp.pad(to_wide(unsafe { cstr(v as *const u8) }), b' ' as u16));
                } else {
                    out.extend(sp.pad(unsafe { wstr(v as *const u16) }.to_vec(), b' ' as u16));
                }
                continue;
            }
            match d {
                0x30 => break,                            // %0
                0x6e => out.extend_from_slice(&[13, 10]), // %n
                0x72 => out.push(13),                     // %r
                0x74 => out.push(9),                      // %t
                0x62 => out.push(0x20),                   // %b
                _ => out.push(d),
            }
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    if flags & ALLOCATE != 0 {
        let p = crate::mem::LocalAlloc(0x40, ((out.len() as u32 + 1) * 2) as usize) as *mut u16;
        if p.is_null() {
            return fail(err::NOT_ENOUGH_MEMORY, 0);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(out.as_ptr(), p, out.len());
            *(buf as *mut *mut u16) = p;
        }
        return out.len() as u32;
    }
    if (size as usize) < out.len() + 1 {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    unsafe { put_wstr(&out, buf, size) }
}


// Volume names: rs2's volumes have no GUIDs, so a drive's is made of its
// letter, the same at each boot.
const VOLUME_HEAD: &[u8] = b"\\\\?\\Volume{72733276-6f6c-11d0-8000-0000000000";

fn volume_name(drive: u8) -> Vec<u8> {
    let mut v = VOLUME_HEAD.to_vec();
    v.extend_from_slice(alloc::format!("{:02x}}}\\", drive.to_ascii_uppercase()).as_bytes());
    v
}

/// The drive letter of a path that starts with a volume's name, and the
/// rest of the path after the name.
pub fn volume_drive(p: &[u8]) -> Option<(u8, &[u8])> {
    if p.len() < VOLUME_HEAD.len() + 3 || !p[..VOLUME_HEAD.len()].eq_ignore_ascii_case(VOLUME_HEAD) {
        return None;
    }
    let rest = &p[VOLUME_HEAD.len()..];
    let d = u8::from_str_radix(core::str::from_utf8(&rest[..2]).ok()?, 16).ok()?;
    (rest[2] == b'}' && d.is_ascii_uppercase()).then(|| (d, &rest[3..]))
}

fn volume_of_mount(p: &[u8]) -> Result<Vec<u8>, u32> {
    match p {
        [d, b':', b'\\' | b'/'] if d.is_ascii_alphabetic() => {
            let i = d.to_ascii_uppercase() - b'A';
            if GetLogicalDrives() & (1 << i) == 0 { Err(err::PATH_NOT_FOUND) } else { Ok(volume_name(*d)) }
        }
        // ERROR_INVALID_NAME: no trailing backslash
        _ if !p.ends_with(b"\\") => Err(123),
        _ => match volume_drive(p) {
            Some((d, b"\\")) => Ok(volume_name(d)),
            // ERROR_NOT_A_REPARSE_POINT
            _ => Err(4390),
        },
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVolumeNameForVolumeMountPointA(mount: *const u8, buf: *mut u8, size: u32) -> i32 {
    match volume_of_mount(unsafe { cstr(mount) }) {
        Ok(v) if (size as usize) > v.len() => {
            unsafe { crate::put_str(&v, buf, size) };
            TRUE
        }
        // ERROR_FILENAME_EXCED_RANGE
        Ok(_) => fail(206, FALSE),
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVolumeNameForVolumeMountPointW(mount: *const u16, buf: *mut u16, size: u32) -> i32 {
    match volume_of_mount(&from_wide(unsafe { wstr(mount) })) {
        Ok(v) if (size as usize) > v.len() => {
            unsafe { put_wstr(&to_wide(&v), buf, size) };
            TRUE
        }
        Ok(_) => fail(206, FALSE),
        Err(e) => fail(e, FALSE),
    }
}

/// A volume search's state: the drives still to come, a bit each.
fn next_volume(left: &mut u32) -> Option<Vec<u8>> {
    if *left == 0 {
        return None;
    }
    let i = left.trailing_zeros();
    *left &= *left - 1;
    Some(volume_name(b'A' + i as u8))
}

fn first_volume(put: impl FnOnce(&[u8]) -> bool) -> usize {
    // The diskette drives only if they are all there is.
    let all = GetLogicalDrives();
    let mut left = if all & !3 != 0 { all & !3 } else { all };
    let Some(v) = next_volume(&mut left) else { return fail(18, usize::MAX) };
    if !put(&v) {
        return fail(206, usize::MAX);
    }
    alloc::boxed::Box::into_raw(alloc::boxed::Box::new(left)) as usize
}

fn another_volume(h: usize, put: impl FnOnce(&[u8]) -> bool) -> i32 {
    if h == 0 || h == usize::MAX {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    match next_volume(unsafe { &mut *(h as *mut u32) }) {
        Some(v) if put(&v) => TRUE,
        Some(_) => fail(206, FALSE),
        // ERROR_NO_MORE_FILES
        None => fail(18, FALSE),
    }
}

fn put_a(buf: *mut u8, size: u32) -> impl FnOnce(&[u8]) -> bool {
    move |v| {
        let fits = (size as usize) > v.len();
        if fits {
            unsafe { crate::put_str(v, buf, size) };
        }
        fits
    }
}

fn put_w(buf: *mut u16, size: u32) -> impl FnOnce(&[u8]) -> bool {
    move |v| {
        let fits = (size as usize) > v.len();
        if fits {
            unsafe { put_wstr(&to_wide(v), buf, size) };
        }
        fits
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindFirstVolumeA(buf: *mut u8, size: u32) -> usize {
    first_volume(put_a(buf, size))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindFirstVolumeW(buf: *mut u16, size: u32) -> usize {
    first_volume(put_w(buf, size))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindNextVolumeA(h: usize, buf: *mut u8, size: u32) -> i32 {
    another_volume(h, put_a(buf, size))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindNextVolumeW(h: usize, buf: *mut u16, size: u32) -> i32 {
    another_volume(h, put_w(buf, size))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindVolumeClose(h: usize) -> i32 {
    if h == 0 || h == usize::MAX {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    drop(unsafe { alloc::boxed::Box::from_raw(h as *mut u32) });
    TRUE
}

// ---- Odds and ends Visual Studio 2010 and .NET ask for ----

/// EnumUILanguages(callback, flags, parameter): the one there is, as a
/// number ("0409") or its name ("en-US", MUI_LANGUAGE_NAME 8).
#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumUILanguagesW(f: usize, flags: u32, param: usize) -> i32 {
    if f == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let f: unsafe extern "stdcall" fn(*const u16, usize) -> i32 = unsafe { core::mem::transmute(f) };
    let mut s = to_wide(if flags & 8 != 0 { b"en-US" } else { b"0409" });
    s.push(0);
    unsafe { f(s.as_ptr(), param) };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumUILanguagesA(f: usize, flags: u32, param: usize) -> i32 {
    if f == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let f: unsafe extern "stdcall" fn(*const u8, usize) -> i32 = unsafe { core::mem::transmute(f) };
    unsafe { f(if flags & 8 != 0 { b"en-US\0".as_ptr() } else { b"0409\0".as_ptr() }, param) };
    TRUE
}

/// SetThreadUILanguage: the one there is stays.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadUILanguage(_lang: u32) -> u16 {
    GetUserDefaultUILanguage()
}

/// Every process is in the one session, 0.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ProcessIdToSessionId(_pid: u32, session: *mut u32) -> i32 {
    if session.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { *session = 0 };
    TRUE
}

unsafe extern "C" {
    #[link_name = "RS2API.444"]
    fn Rs2W32AllocMemEx(pid: u32, addr: u32, size: u32, flags: u32, base: *mut u32) -> u32;
}

/// VirtualAllocEx: in another process reservations only (a commit of
/// pages already reserved there, with its protection, does nothing: they
/// are committed from the start).
#[unsafe(no_mangle)]
pub extern "stdcall" fn VirtualAllocEx(h: u32, addr: usize, size: usize, ty: u32, prot: u32) -> usize {
    match crate::debug::process_of(h) {
        Some(0) => crate::mem::VirtualAlloc(addr, size, ty, prot),
        Some(_) if ty & 0x2000 == 0 && addr != 0 => addr,
        Some(pid) => {
            let mut base = 0;
            let size = (addr % 0x10000 + size).next_multiple_of(0x1000);
            match unsafe { Rs2W32AllocMemEx(pid, (addr & !0xffff) as u32, size as u32, crate::mem::os2_prot(prot) | os2::PAG_COMMIT, &mut base) } {
                0 => base as usize,
                _ => fail(err::INVALID_ADDRESS, 0),
            }
        }
        None => fail(err::INVALID_HANDLE, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VirtualFreeEx(h: u32, addr: usize, size: usize, ty: u32) -> i32 {
    match crate::debug::process_of(h) {
        Some(0) => crate::mem::VirtualFree(addr, size, ty),
        Some(_) if ty & 0x8000 == 0 => TRUE,
        Some(pid) => match unsafe { Rs2W32AllocMemEx(pid, addr as u32, 0, 0, core::ptr::null_mut()) } {
            0 => TRUE,
            _ => fail(err::INVALID_ADDRESS, FALSE),
        },
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

/// ReplaceFile(replaced, replacement, backup or NULL, flags...): the
/// replacement takes the other's name, which is kept as the backup.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReplaceFileA(to: *const u8, from: *const u8, backup: *const u8, _flags: u32, _a: usize, _b: usize) -> i32 {
    if to.is_null() || from.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    const REPLACE: u32 = 1;
    unsafe {
        if crate::file::GetFileAttributesA(from) == u32::MAX || crate::file::GetFileAttributesA(to) == u32::MAX {
            return fail(err::FILE_NOT_FOUND, FALSE);
        }
        if !backup.is_null() && crate::file::MoveFileExA(to, backup, REPLACE) == 0 {
            return FALSE;
        }
        crate::file::MoveFileExA(from, to, REPLACE)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReplaceFileW(to: *const u16, from: *const u16, backup: *const u16, flags: u32, a: usize, b: usize) -> i32 {
    let n = |p: *const u16| (!p.is_null()).then(|| crate::z(&from_wide(unsafe { crate::wstr(p) })));
    let (to, from, backup) = (n(to), n(from), n(backup));
    let p = |v: &Option<Vec<u8>>| v.as_ref().map_or(core::ptr::null(), |v| v.as_ptr());
    unsafe { ReplaceFileA(p(&to), p(&from), p(&backup), flags, a, b) }
}

/// GetSystemTimeAdjustment: the clock is not adjusted by a program; its
/// step is 31.25 ms (32 ticks a second, in 100 ns).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemTimeAdjustment(adjust: *mut u32, step: *mut u32, off: *mut i32) -> i32 {
    unsafe {
        *adjust = 312_500;
        *step = 312_500;
        *off = TRUE;
    }
    TRUE
}

/// SetProcessDEPPolicy: rs2's data pages stay as they are.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessDEPPolicy(_flags: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVolumePathNamesForVolumeNameW(_volume: *const u16, buf: *mut u16, n: u32, need: *mut u32) -> i32 {
    unsafe {
        if !need.is_null() {
            *need = 1;
        }
        if !buf.is_null() && n > 0 {
            *buf = 0;
        }
    }
    TRUE
}
