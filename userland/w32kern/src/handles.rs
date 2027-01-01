//! The handle table: Windows HANDLEs are `(index + 1) * 4` into it. The
//! standard handles start as the process's OS/2 handles 0, 1 and 2.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::sync::Waitable;
use crate::{err, fail, Global, FALSE, TRUE};

pub const INVALID_HANDLE_VALUE: u32 = 0xffff_ffff;
/// GetCurrentProcess() and GetCurrentThread().
pub const CURRENT_PROCESS: u32 = 0xffff_ffff;
pub const CURRENT_THREAD: u32 = 0xffff_fffe;

#[derive(Clone)]
pub enum Obj {
    /// An OS/2 file handle (files, devices, pipes).
    File { hf: u32 },
    /// A directory, by its full path (CreateFile with
    /// FILE_FLAG_BACKUP_SEMANTICS).
    Dir(Arc<Vec<u8>>),
    /// A directory search (FindFirstFile).
    Find { hdir: u32 },
    /// Events, mutexes, semaphores, threads, processes.
    Wait(Arc<Waitable>),
    /// A file mapping (mapping.rs).
    Mapping(Arc<crate::mapping::Mapping>),
    /// A Toolhelp32 snapshot (toolhelp.rs).
    Snapshot(Arc<crate::toolhelp::Snapshot>),
    /// An I/O completion port (pool.rs).
    Port(Arc<crate::pool::Port>),
}

pub static TABLE: Global<Vec<Option<Obj>>> = Global::new(Vec::new());
/// Handles another process made for this one (dup.rs), by value.
pub static GIVEN: Global<Vec<(u32, Obj)>> = Global::new(Vec::new());
/// The standard handles (STD_INPUT, STD_OUTPUT, STD_ERROR).
static STD: Global<[u32; 3]> = Global::new([0; 3]);
/// The handles child processes inherit.
static INHERIT: Global<Vec<u32>> = Global::new(Vec::new());

/// Whether child processes inherit a handle; a file's is OS/2's own
/// flag (OPEN_FLAGS_NOINHERIT).
pub fn set_inherit(h: u32, on: bool) {
    INHERIT.with(|v| {
        v.retain(|&x| x != h);
        if on {
            v.push(h);
        }
    });
    if let Some(hf) = file(h).filter(|&hf| hf > 2) {
        let mut st = 0;
        unsafe {
            if os2::DosQueryFHState(hf, &mut st) == 0 {
                // (OPEN_FLAGS_WRITE_THROUGH, _FAIL_ON_ERROR, _NO_CACHE and
                // _NOINHERIT are what may be set.)
                os2::DosSetFHState(hf, st & 0xf000 | if on { 0 } else { 0x80 });
            }
        }
    }
}

/// A new handle, with SECURITY_ATTRIBUTES' bInheritHandle (after the size
/// and a pointer).
pub fn with_sa(h: usize, sa: usize) -> usize {
    if h != 0 && h as u32 != INVALID_HANDLE_VALUE {
        set_inherit(h as u32, sa != 0 && unsafe { (sa as *const usize).add(2).read() as u32 } != 0);
    }
    h
}

/// A handle just opened, with its function's bInheritHandle.
pub fn inheritable(h: usize, on: i32) -> usize {
    if h != 0 && on != 0 {
        set_inherit(h as u32, true);
    }
    h
}

/// What W32KERN knows of an OS/2 file handle beyond what OS/2 does, to go
/// with it to a duplicate or another process: 1 for overlapped I/O, 2 only
/// to append, 4 the console's input.
pub fn file_marks(hf: u32) -> u32 {
    crate::overlapped::is(hf) as u32 | (crate::file::is_append_only(hf) as u32) << 1 | ((crate::console::is_input(hf) && crate::console::is_console(hf)) as u32) << 2
}

pub fn mark_file(hf: u32, marks: u32) {
    if marks & 1 != 0 {
        crate::overlapped::register(hf);
    }
    if marks & 2 != 0 {
        crate::file::append_only(hf);
    }
    if marks & 4 != 0 {
        crate::console::input(hf);
    }
}

/// The variable that tells a child process which handles it inherits (it
/// does not see it): "value kind argument" each, separated by commas.
/// Chromium's crash reporter gives its handles to its server so.
pub const VAR: &[u8] = b"RS2_HANDLES";

/// What VAR says for a child started now, and the slots of the shared
/// objects' table to hold for it.
pub fn for_child() -> (Vec<u8>, Vec<usize>) {
    let (mut s, mut slots) = (Vec::new(), Vec::new());
    for h in INHERIT.with(|v| v.clone()) {
        let what = match get(h) {
            Some(Obj::File { hf }) if hf > 2 => alloc::format!("{h} 0 {hf} {},", file_marks(hf)),
            Some(Obj::Mapping(m)) => match crate::dup::mapping(&m) {
                Some((kind, arg, size)) => alloc::format!("{h} {kind} {arg} {size},"),
                None => continue,
            },
            Some(o) => match crate::dup::portable(&o) {
                Some((kind, arg, _)) => {
                    if kind == crate::dup::SYNC {
                        slots.push(arg as usize);
                    }
                    alloc::format!("{h} {kind} {arg},")
                }
                None => continue,
            },
            None => continue,
        };
        s.extend_from_slice(what.as_bytes());
    }
    (s, slots)
}

/// Whether the process got handles from its parent.
static FAMILY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn has_family() -> bool {
    FAMILY.load(core::sync::atomic::Ordering::Relaxed)
}

/// Take the handles the parent's VAR says, at their values.
pub fn inherited(var: &[u8]) {
    FAMILY.store(true, core::sync::atomic::Ordering::Relaxed);
    for e in var.split(|&c| c == b',') {
        let mut n = e.split(|&c| c == b' ').map(|d| d.iter().fold(0u32, |n, &c| n.wrapping_mul(10).wrapping_add((c - b'0') as u32)));
        let (Some(h), Some(kind), Some(arg)) = (n.next(), n.next(), n.next()) else { continue };
        let o = match kind {
            0 => {
                mark_file(arg, n.next().unwrap_or(0));
                Some(Obj::File { hf: arg })
            }
            _ => crate::dup::object(kind, arg, n.next().unwrap_or(0)),
        };
        let Some(o) = o else { continue };
        if h >= crate::dup::BASE {
            GIVEN.with(|g| g.push((h, o)));
        } else {
            let i = (h / 4).wrapping_sub(1) as usize;
            let free = TABLE.with(|t| {
                if i < 0x1_0000 && t.len() <= i {
                    t.resize(i + 1, None);
                }
                t.get_mut(i).filter(|x| x.is_none()).map(|x| *x = Some(o))
            });
            if free.is_none() {
                continue;
            }
        }
        INHERIT.with(|v| v.push(h));
    }
}

pub fn init() {
    let hs: [u32; 3] = core::array::from_fn(|i| add(Obj::File { hf: i as u32 }));
    STD.with(|s| *s = hs);
}

pub fn add(o: Obj) -> u32 {
    crate::dup::close_asked();
    TABLE.with(|t| {
        let i = match t.iter().position(|x| x.is_none()) {
            Some(i) => {
                t[i] = Some(o);
                i
            }
            None => {
                t.push(Some(o));
                t.len() - 1
            }
        };
        (i as u32 + 1) * 4
    })
}

pub fn get(h: u32) -> Option<Obj> {
    if h == 0 || h % 4 != 0 {
        return None;
    }
    if h >= crate::dup::BASE {
        return given(h);
    }
    TABLE.with(|t| t.get((h / 4 - 1) as usize).cloned().flatten())
}

pub fn remove(h: u32) -> Option<Obj> {
    if h == 0 || h % 4 != 0 {
        return None;
    }
    INHERIT.with(|v| v.retain(|&x| x != h));
    if h >= crate::dup::BASE {
        given(h)?;
        return GIVEN.with(|g| g.iter().position(|x| x.0 == h).map(|i| g.remove(i).1));
    }
    TABLE.with(|t| t.get_mut((h / 4 - 1) as usize).and_then(|x| x.take()))
}

/// A handle another process made for this one: taken into GIVEN when
/// first used.
fn given(h: u32) -> Option<Obj> {
    if let Some(o) = GIVEN.with(|g| g.iter().find(|x| x.0 == h).map(|x| x.1.clone())) {
        return Some(o);
    }
    let o = crate::dup::take(h)?;
    GIVEN.with(|g| g.push((h, o.clone())));
    Some(o)
}

/// The OS/2 file handle behind a handle.
pub fn file(h: u32) -> Option<u32> {
    match get(h) {
        Some(Obj::File { hf }) => Some(hf),
        _ => None,
    }
}

/// The handles of open files.
pub fn open_files() -> Vec<u32> {
    let n = TABLE.with(|t| t.len()) as u32;
    (1..=n).map(|i| i * 4).filter(|&h| file(h).is_some_and(|hf| hf > 2)).collect()
}

pub fn waitable(h: u32) -> Option<Arc<Waitable>> {
    if h == CURRENT_PROCESS || h == CURRENT_THREAD {
        return None;
    }
    match get(h) {
        Some(Obj::Wait(w)) => Some(w),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseHandle(h: u32) -> i32 {
    if h == CURRENT_PROCESS || h == CURRENT_THREAD {
        return TRUE;
    }
    let doomed = crate::file::doomed(h);
    let r = close(h);
    if let Some(p) = doomed {
        crate::file::closed_doomed(&p);
    }
    r
}

fn close(h: u32) -> i32 {
    crate::dirwatch::closed(h);
    crate::win8::job_closed(h as usize);
    crate::dirwatch::closed(h);
    match remove(h) {
        Some(Obj::File { hf }) => {
            // The standard handles stay open (programs close them at
            // their end; their OS/2 handles belong to the session).
            if hf > 2 {
                crate::overlapped::closed(hf);
                crate::console::input_closed(hf);
                crate::file::append_closed(hf);
                crate::pool::file_closed(hf);
                unsafe { os2::DosClose(hf) };
            }
            TRUE
        }
        Some(Obj::Find { hdir }) => {
            unsafe { os2::DosFindClose(hdir) };
            TRUE
        }
        Some(Obj::Dir(_)) | Some(Obj::Wait(_)) | Some(Obj::Mapping(_)) | Some(Obj::Snapshot(_)) | Some(Obj::Port(_)) => TRUE,
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

fn with_inherit(o: Obj, inherit: i32) -> u32 {
    let h = add(o);
    set_inherit(h, inherit != 0);
    h
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DuplicateHandle(sp: u32, h: u32, tp: u32, out: *mut usize, access: u32, inherit: i32, options: u32) -> i32 {
    // The rights asked for (DUPLICATE_SAME_ACCESS 2: the same): a mapping
    // for reading only stays so, and one may be made of any.
    let with_access = |o: Obj| match &o {
        Obj::Mapping(m) if options & 2 == 0 => {
            let write = access & 0x5000_0002 != 0;
            match (m.read_only, write) {
                (true, true) => Err(err::ACCESS_DENIED),
                (false, false) => m.for_reading().map(|m| Obj::Mapping(Arc::new(m))).ok_or(err::INVALID_HANDLE),
                _ => Ok(o),
            }
        }
        _ => Ok(o),
    };
    // For another process: its handle, by way of dup.rs.
    let me = crate::shared::pid();
    let other = |p: u32| match waitable(p).and_then(|w| w.read(|k| if let crate::sync::Kind::Process { pid, .. } = k { Some(*pid) } else { None })) {
        Some(p) if p != 0 && p != me => p,
        _ => 0,
    };
    let (source, target) = (other(sp), other(tp));
    if source != 0 {
        // Another process's handle (a debugger takes the CLR's events so).
        let o = crate::dup::from_other(source, h);
        if crate::debug::tracing() {
            crate::trace(alloc::format!("DuplicateHandle {h:#x} of process {source}: {}", if o.is_some() { "ok" } else { "failed" }).as_bytes());
        }
        let Some(o) = o else { return fail(err::INVALID_HANDLE, FALSE) };
        let o = match with_access(o) {
            Ok(o) => o,
            Err(e) => return fail(e, FALSE),
        };
        if options & 1 != 0 {
            crate::dup::ask_close(source, h);
        }
        let v = if target == 0 { Some(with_inherit(o, inherit)) } else { crate::dup::give(&o, target) };
        let Some(v) = v else { return fail(err::NOT_SUPPORTED, FALSE) };
        if !out.is_null() {
            unsafe { *out = v as usize };
        }
        return TRUE;
    }
    if target != 0 {
        let o = match h {
            CURRENT_PROCESS => Some(Obj::Wait(crate::process::current_process_object())),
            _ => get(h),
        };
        let o = match o.map(with_access) {
            Some(Ok(o)) => o,
            Some(Err(e)) => return fail(e, FALSE),
            None => return fail(err::INVALID_HANDLE, FALSE),
        };
        let Some(v) = crate::dup::give(&o, target) else { return fail(err::NOT_SUPPORTED, FALSE) };
        if !out.is_null() {
            unsafe { *out = v as usize };
        }
        if options & 1 != 0 {
            CloseHandle(h);
        }
        return TRUE;
    }
    let o = match h {
        CURRENT_PROCESS => Some(Obj::Wait(crate::process::current_process_object())),
        CURRENT_THREAD => crate::sync::current_thread_object().map(Obj::Wait),
        _ => get(h),
    };
    let Some(o) = o else { return fail(err::INVALID_HANDLE, FALSE) };
    let o = match with_access(o) {
        Ok(o) => o,
        Err(e) => return fail(e, FALSE),
    };
    let o = match o {
        Obj::File { hf } => {
            let mut new = 0xffff_ffffu32;
            if unsafe { os2::DosDupHandle(hf, &mut new) } != 0 {
                return fail(err::INVALID_HANDLE, FALSE);
            }
            mark_file(new, file_marks(hf));
            Obj::File { hf: new }
        }
        x => x,
    };
    if !out.is_null() {
        unsafe { *out = with_inherit(o, inherit) as usize };
    }
    // DUPLICATE_CLOSE_SOURCE
    if options & 1 != 0 {
        CloseHandle(h);
    }
    TRUE
}

pub const STD_INPUT_HANDLE: u32 = 0xffff_fff6;
pub const STD_OUTPUT_HANDLE: u32 = 0xffff_fff5;
pub const STD_ERROR_HANDLE: u32 = 0xffff_fff4;

fn std_index(n: u32) -> Option<usize> {
    match n {
        STD_INPUT_HANDLE => Some(0),
        STD_OUTPUT_HANDLE => Some(1),
        STD_ERROR_HANDLE => Some(2),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetStdHandle(n: u32) -> usize {
    match std_index(n) {
        Some(i) => crate::handle(STD.with(|s| s[i])),
        None => fail(err::INVALID_HANDLE, crate::handle(INVALID_HANDLE_VALUE)),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetStdHandle(n: u32, h: u32) -> i32 {
    match std_index(n) {
        Some(i) => {
            STD.with(|s| s[i] = h);
            TRUE
        }
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

/// The OS/2 handle of a standard handle (for the console and for child
/// processes).
pub fn std_file(i: usize) -> Option<u32> {
    file(STD.with(|s| s[i]))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetHandleCount(n: u32) -> u32 {
    n
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetHandleInformation(h: u32, flags: *mut u32) -> i32 {
    if get(h).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    if !flags.is_null() {
        // HANDLE_FLAG_INHERIT
        unsafe { *flags = INHERIT.with(|v| v.contains(&h)) as u32 };
    }
    TRUE
}

/// Whether `h` may be a socket: W32SOCK's, and no multiple of 4.
pub fn is_socket(h: u32) -> bool {
    let mut m = 0;
    h % 4 != 0 && h < 0x1_0000 && unsafe { os2::DosQueryModuleHandle(b"W32SOCK\0".as_ptr(), &mut m) } == 0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetHandleInformation(h: u32, mask: u32, flags: u32) -> i32 {
    if get(h).is_none() {
        // (No child inherits a socket.)
        if is_socket(h) {
            return TRUE;
        }
        return fail(err::INVALID_HANDLE, FALSE);
    }
    if mask & 1 != 0 {
        set_inherit(h, flags & 1 != 0);
    }
    TRUE
}

/// Rs2W32FileAccess(h), for NTDLL's NtQueryObject: the access a file was
/// opened with (FILE_GENERIC_READ and WRITE, as OS/2's open mode has it);
/// 0: not an open file.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32FileAccess(h: u32) -> u32 {
    let mut mode = 0;
    match file(h) {
        Some(hf) if unsafe { os2::DosQueryFHState(hf, &mut mode) } == 0 => match mode & 7 {
            0 => 0x0012_0089,
            1 => 0x0012_0116,
            _ => 0x0012_019f,
        },
        _ => 0,
    }
}

/// Rs2W32HandleType(h), for NTDLL's NtQueryObject: the object's type as a
/// number (ntreg.rs has the names); 0: no such handle.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32HandleType(h: u32) -> u32 {
    use crate::sync::Kind;
    match h {
        CURRENT_PROCESS => return 6,
        CURRENT_THREAD => return 7,
        _ => {}
    }
    match get(h) {
        None => 0,
        Some(Obj::File { .. } | Obj::Dir(_) | Obj::Find { .. }) => 1,
        Some(Obj::Mapping(_) | Obj::Snapshot(_)) => 2,
        Some(Obj::Port(_)) => 8,
        Some(Obj::Wait(w)) => w.read(|k| match k {
            Kind::Event { .. } => 3,
            Kind::Input { .. } => 1,
            Kind::Mutex { .. } => 4,
            Kind::Semaphore { .. } => 5,
            Kind::Process { .. } => 6,
            Kind::Thread { .. } => 7,
            Kind::Shared(s) => s.type_number(),
        }),
    }
}
