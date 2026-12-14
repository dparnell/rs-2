//! SETUPAPI's file queues: SetupOpenFileQueue, SetupQueueCopy,
//! SetupQueueDelete, SetupCommitFileQueue (with the caller's callback or
//! the default one), SetupCloseFileQueue. InterBase 6.5's installer
//! (ibinstall.dll, run by Delphi 7's) copies its shared files with them.
//! INF files are setupinf.rs's; the rest of SETUPAPI (devices) is
//! W32STUB's.

use alloc::boxed::Box;
use alloc::vec::Vec;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CopyFileA"]
    fn CopyFileA(from: *const u8, to: *const u8, fail_if_exists: i32) -> i32;
    #[link_name = "W32KERN.DeleteFileA"]
    fn DeleteFileA(name: *const u8) -> i32;
    #[link_name = "W32KERN.GetFileAttributesA"]
    fn GetFileAttributesA(name: *const u8) -> u32;
    #[link_name = "W32KERN.SetFileAttributesA"]
    fn SetFileAttributesA(name: *const u8, attr: u32) -> i32;
    #[link_name = "W32KERN.CreateDirectoryA"]
    fn CreateDirectoryA(name: *const u8, sa: usize) -> i32;
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32KERN.SetLastError"]
    fn SetLastError(e: u32);
}

const INVALID_HANDLE_VALUE: usize = usize::MAX;

// SPFILENOTIFY_*
const STARTQUEUE: u32 = 0x01;
const ENDQUEUE: u32 = 0x02;
const STARTSUBQUEUE: u32 = 0x03;
const ENDSUBQUEUE: u32 = 0x04;
const STARTDELETE: u32 = 0x05;
const ENDDELETE: u32 = 0x06;
const DELETEERROR: u32 = 0x07;
const STARTCOPY: u32 = 0x0b;
const ENDCOPY: u32 = 0x0c;
const COPYERROR: u32 = 0x0d;

// FILEOP_*: what an operation is, and what the callback says to do.
const FILEOP_COPY: u32 = 0;
const FILEOP_DELETE: u32 = 2;
const FILEOP_ABORT: u32 = 0;
const FILEOP_DOIT: u32 = 1;
const FILEOP_SKIP: u32 = 2;
const FILEOP_RETRY: u32 = 1;

// SP_COPY_*
const SP_COPY_DELETESOURCE: u32 = 0x1;
const SP_COPY_REPLACEONLY: u32 = 0x2;
const SP_COPY_NOOVERWRITE: u32 = 0x8;

const ERROR_CANCELLED: u32 = 1223;

pub(crate) type Callback = unsafe extern "stdcall" fn(*mut u8, u32, usize, usize) -> u32;

enum Op {
    Copy { source: Vec<u8>, target: Vec<u8>, style: u32 },
    Delete { target: Vec<u8> },
}

pub struct Queue {
    ops: Vec<Op>,
}

/// FILEPATHS_A: the target, the source, the error, flags.
#[repr(C)]
struct FilePaths {
    target: *const u8,
    source: *const u8,
    error: u32,
    flags: u32,
}

unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

/// Path parts joined with single backslashes.
fn join(parts: &[&[u8]]) -> Vec<u8> {
    let mut v: Vec<u8> = Vec::new();
    for p in parts.iter().filter(|p| !p.is_empty()) {
        if !v.is_empty() && !v.ends_with(b"\\") && !p.starts_with(b"\\") {
            v.push(b'\\');
        }
        if v.ends_with(b"\\") && p.starts_with(b"\\") {
            v.pop();
        }
        v.extend_from_slice(p);
    }
    v
}

fn z(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    v.push(0);
    v
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetupOpenFileQueue() -> usize {
    Box::into_raw(Box::new(Queue { ops: Vec::new() })) as usize
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetupCloseFileQueue(q: usize) -> i32 {
    if q == 0 || q == INVALID_HANDLE_VALUE {
        return 0;
    }
    drop(unsafe { Box::from_raw(q as *mut Queue) });
    1
}

/// SetupQueueCopyA: copy SourceRootPath\SourcePath\SourceFilename to
/// TargetDirectory\TargetFilename (the source's name when NULL).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupQueueCopyA(
    q: usize,
    root: *const u8,
    path: *const u8,
    file: *const u8,
    _desc: *const u8,
    _tag: *const u8,
    dir: *const u8,
    target: *const u8,
    style: u32,
) -> i32 {
    let Some(q) = (unsafe { (q as *mut Queue).as_mut() }) else { return 0 };
    let (root, path, file, dir, target) = unsafe { (cstr(root), cstr(path), cstr(file), cstr(dir), cstr(target)) };
    let name = if target.is_empty() { file } else { target };
    q.ops.push(Op::Copy { source: join(&[root, path, file]), target: join(&[dir, name]), style });
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupQueueDeleteA(q: usize, part1: *const u8, part2: *const u8) -> i32 {
    let Some(q) = (unsafe { (q as *mut Queue).as_mut() }) else { return 0 };
    let (a, b) = unsafe { (cstr(part1), cstr(part2)) };
    let target = join(&[a, b]);
    q.ops.push(Op::Delete { target });
    1
}

/// The default callback's context (SetupInitDefaultQueueCallback): none
/// is needed.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetupInitDefaultQueueCallback(_owner: usize) -> usize {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetupInitDefaultQueueCallbackEx(_owner: usize, _alt: usize, _msg: u32, _r1: u32, _r2: usize) -> usize {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetupTermDefaultQueueCallback(_ctx: usize) {}

/// The default callback: do every operation; skip a file that fails (its
/// dialog asks the user; nobody is asked here).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetupDefaultQueueCallbackA(_ctx: *mut u8, note: u32, _p1: usize, _p2: usize) -> u32 {
    match note {
        STARTQUEUE | STARTSUBQUEUE => 1,
        STARTCOPY | STARTDELETE => FILEOP_DOIT,
        COPYERROR | DELETEERROR => FILEOP_SKIP,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetupDefaultQueueCallbackW(ctx: *mut u8, note: u32, p1: usize, p2: usize) -> u32 {
    SetupDefaultQueueCallbackA(ctx, note, p1, p2)
}

fn exists(p: &[u8]) -> bool {
    (unsafe { GetFileAttributesA(z(p).as_ptr()) }) != u32::MAX
}

/// The folders above `path`, made where missing (as Windows' queue
/// makes a copy's target directory).
fn make_dirs(path: &[u8]) {
    for (i, &c) in path.iter().enumerate() {
        // Not "X:\" itself, nor the "\\server\share" of a UNC path.
        if c == b'\\' && i > 2 && !path[..i].starts_with(b"\\\\") && !exists(&path[..i]) {
            unsafe { CreateDirectoryA(z(&path[..i]).as_ptr(), 0) };
        }
    }
}

/// One copy; Ok(false) when its style says to leave the target.
fn copy(source: &[u8], target: &[u8], style: u32) -> Result<bool, u32> {
    let there = exists(target);
    if !there {
        make_dirs(target);
    }
    if (style & SP_COPY_NOOVERWRITE != 0 && there) || (style & SP_COPY_REPLACEONLY != 0 && !there) {
        return Ok(false);
    }
    let (s, t) = (z(source), z(target));
    if there {
        // FILE_ATTRIBUTE_NORMAL: a read-only target is replaced too.
        unsafe { SetFileAttributesA(t.as_ptr(), 0x80) };
    }
    if unsafe { CopyFileA(s.as_ptr(), t.as_ptr(), 0) } == 0 {
        return Err(unsafe { GetLastError() });
    }
    // A copy from a CD would stay read-only.
    let a = unsafe { GetFileAttributesA(t.as_ptr()) };
    if a != u32::MAX && a & 1 != 0 {
        unsafe { SetFileAttributesA(t.as_ptr(), a & !1) };
    }
    if style & SP_COPY_DELETESOURCE != 0 {
        unsafe { DeleteFileA(s.as_ptr()) };
    }
    Ok(true)
}

/// SetupCommitFileQueueA: the deletes, then the copies, each announced to
/// `cb` (SPFILENOTIFY_*), which may skip it, retry it or stop the queue.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetupCommitFileQueueA(owner: usize, q: usize, cb: Option<Callback>, ctx: *mut u8) -> i32 {
    let Some(q) = (unsafe { (q as *mut Queue).as_ref() }) else { return 0 };
    let cb = cb.unwrap_or(SetupDefaultQueueCallbackA);
    let call = |note: u32, p1: usize, p2: usize| unsafe { cb(ctx, note, p1, p2) };
    if call(STARTQUEUE, owner, 0) == 0 {
        unsafe { SetLastError(ERROR_CANCELLED) };
        return 0;
    }
    let mut ok = true;
    for kind in [FILEOP_DELETE, FILEOP_COPY] {
        let ops: Vec<&Op> = q.ops.iter().filter(|o| matches!((o, kind), (Op::Delete { .. }, FILEOP_DELETE) | (Op::Copy { .. }, FILEOP_COPY))).collect();
        if ops.is_empty() {
            continue;
        }
        if call(STARTSUBQUEUE, kind as usize, ops.len()) == 0 {
            ok = false;
            break;
        }
        for op in ops {
            let (source, target, style) = match op {
                Op::Copy { source, target, style } => (z(source), z(target), *style),
                Op::Delete { target } => (alloc::vec![0], z(target), 0),
            };
            let mut fp = FilePaths { target: target.as_ptr(), source: source.as_ptr(), error: 0, flags: 0 };
            let (start, end, err) = if kind == FILEOP_COPY { (STARTCOPY, ENDCOPY, COPYERROR) } else { (STARTDELETE, ENDDELETE, DELETEERROR) };
            match call(start, &mut fp as *mut FilePaths as usize, kind as usize) {
                FILEOP_ABORT => {
                    ok = false;
                    break;
                }
                FILEOP_SKIP => continue,
                _ => {}
            }
            loop {
                let r = if kind == FILEOP_COPY {
                    copy(&source[..source.len() - 1], &target[..target.len() - 1], style).map(|_| ())
                } else if unsafe { DeleteFileA(target.as_ptr()) } != 0 || !exists(&target[..target.len() - 1]) {
                    Ok(())
                } else {
                    Err(unsafe { GetLastError() })
                };
                fp.error = match r {
                    Ok(()) => 0,
                    Err(e) => e,
                };
                if fp.error == 0 {
                    break;
                }
                // A copy error's second parameter is where the caller may
                // name another source; nothing is read back from it.
                let mut other = [0u8; 260];
                match call(err, &mut fp as *mut FilePaths as usize, if kind == FILEOP_COPY { other.as_mut_ptr() as usize } else { 0 }) {
                    FILEOP_RETRY => continue,
                    FILEOP_SKIP => break,
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                break;
            }
            call(end, &mut fp as *mut FilePaths as usize, 0);
        }
        if !ok {
            break;
        }
        call(ENDSUBQUEUE, kind as usize, 0);
    }
    call(ENDQUEUE, ok as usize, 0);
    if !ok {
        unsafe { SetLastError(ERROR_CANCELLED) };
    }
    ok as i32
}
