//! KERNEL: the task (InitTask), global and local memory, modules,
//! strings; and KEYBOARD's few conversions.
//!
//! Global memory blocks are tiled OS/2 memory objects: the handle is the
//! block's selector (GlobalLock gives selector:0), and blocks over 64 KB
//! are consecutive tiles (selectors __AHINCR = 8 apart). A block keeps
//! its whole last 64 KB tile, so GlobalReAlloc grows it in place up to
//! that. Local heaps are kept here, per segment. A fixed local block's
//! handle is its offset; a moveable one's is a word in the segment with
//! the block's offset in it, as on Windows: programs read it themselves
//! (Visual Basic's run-time).

use alloc::collections::BTreeMap;
use thunk16::{far, flat, Pascal};

use crate::pm::{self, trace};
use crate::{cstr, far_str, Global};

pub struct Task {
    /// The instance: the program's DGROUP selector.
    pub hinst: u16,
    /// A DOS program segment prefix (command tail at 0x80) for the C
    /// runtime.
    pub psp: u16,
    pub cmdshow: u16,
    pub hab: u32,
    pub hmq: u32,
    pub error_mode: u16,
}

pub static TASK: Global<Task> = Global::new(Task { hinst: 0, psp: 0, cmdshow: 1, hab: 0, hmq: 0, error_mode: 0 });

struct Block {
    base: *mut u8,
    size: u32,
    /// Bytes reserved (whole tiles).
    room: u32,
    flags: u16,
    locks: u16,
}

static GLOBALS: Global<BTreeMap<u16, Block>> = Global::new(BTreeMap::new());

struct Heap {
    start: u16,
    end: u16,
    /// Offset -> block.
    blocks: BTreeMap<u16, Local>,
    /// A moveable block's handle -> its offset, and handles made before
    /// that are free.
    handles: BTreeMap<u16, u16>,
    free_handles: alloc::vec::Vec<u16>,
}

#[derive(Clone, Copy)]
struct Local {
    size: u16,
    flags: u16,
    locks: u8,
    /// A moveable block's handle (also in the word before the block, where
    /// Windows keeps it), 0 for a fixed one.
    handle: u16,
}

impl Local {
    /// Where what the block at `off` takes up begins.
    fn start(&self, off: u16) -> u32 {
        off as u32 - if self.handle != 0 { 2 } else { 0 }
    }

    /// Where it ends.
    fn end(&self, off: u16) -> u32 {
        (off as u32 + self.size as u32).next_multiple_of(4)
    }
}

impl Heap {
    /// The offset of a handle's block. A block's own offset is taken for
    /// it, too.
    fn offset(&self, h: u16) -> Option<u16> {
        self.handles.get(&h).copied().or_else(|| self.blocks.contains_key(&h).then_some(h))
    }
}

static HEAPS: Global<BTreeMap<u16, Heap>> = Global::new(BTreeMap::new());

const GMEM_ZEROINIT: u16 = 0x0040;
const GMEM_MODIFY: u16 = 0x0080;
const GMEM_MOVEABLE: u16 = 0x0002;
pub const GMEM_DDESHARE: u16 = 0x2000;
const LMEM_MOVEABLE: u16 = 0x0002;
const LMEM_ZEROINIT: u16 = 0x0040;
const LMEM_MODIFY: u16 = 0x0080;

/// Fake module handles of the system modules (GetModuleHandle).

pub fn call(ord: u32, a: &mut Pascal) -> u32 {
    match ord {
        // FatalExit(code)
        1 => {
            let code = a.w();
            trace(format_args!("WIN16: FatalExit({code})"));
            unsafe { os2::DosExit(1, code as u32) };
            0
        }
        // GetVersion: Windows 3.10 in AX, DOS 5.0 in DX.
        3 => 0x0500_0a03,
        // LocalInit(seg, start, end)
        4 => {
            let (seg, start, end) = (a.w(), a.w(), a.w());
            local_init(if seg == 0 { crate::caller_ds() } else { seg }, start, end) as u32
        }
        // LocalAlloc(flags, bytes)
        5 => {
            let (fl, n) = (a.w(), a.w());
            local_alloc(crate::caller_ds(), fl, n) as u32
        }
        // LocalReAlloc(h, bytes, flags)
        6 => {
            let (h, n, fl) = (a.w(), a.w(), a.w());
            local_realloc(crate::caller_ds(), h, n, fl) as u32
        }
        // LocalFree(h): 0 when freed.
        7 => {
            let h = a.w();
            let ds = crate::caller_ds();
            if local_free(ds, h) { 0 } else { h as u32 }
        }
        // LocalLock(h): the block's offset.
        8 => {
            let h = a.w();
            local_block(crate::caller_ds(), h, |b| b.locks = b.locks.saturating_add(1)).map_or(0, |(off, _)| off as u32)
        }
        // LocalUnlock(h): still locked?
        9 => {
            let h = a.w();
            local_block(crate::caller_ds(), h, |b| b.locks = b.locks.saturating_sub(1)).map_or(0, |(_, b)| (b.locks > 0) as u32)
        }
        // LocalSize(h)
        10 => {
            let h = a.w();
            local_block(crate::caller_ds(), h, |_| ()).map_or(0, |(_, b)| b.size as u32)
        }
        // LocalHandle(ptr)
        11 => {
            let p = a.w();
            local_block(crate::caller_ds(), p, |_| ()).map_or(p, |(off, b)| if b.handle != 0 { b.handle } else { off }) as u32
        }
        // LocalFlags(h): lock count.
        12 => {
            let h = a.w();
            local_block(crate::caller_ds(), h, |_| ()).map_or(0, |(_, b)| b.locks as u32)
        }
        // LocalCompact(min): the largest free block.
        13 => largest_free(crate::caller_ds()) as u32,
        // AllocCStoDSAlias(sel), AllocDStoCSAlias(sel), AllocSelector(sel):
        // a new selector for the same memory (data, code, the same type).
        170 | 171 | 175 => {
            let sel = a.w() as u32;
            unsafe { crate::pm::Rs2Win16Selector(0, sel, match ord { 170 => 1, 171 => 2, _ => 0 }) }
        }
        // FreeSelector(sel): 0 when freed.
        176 => {
            let sel = a.w() as u32;
            (unsafe { crate::pm::Rs2Win16Selector(4, sel, 0) } == 0) as u32 * sel
        }
        // PrestoChangoSelector(src, dst): dst describes src's memory with
        // the other type (code for data, data for code).
        177 => {
            let (src, dst) = (a.w() as u32, a.w() as u32);
            match selector_copy(src, dst) {
                0 => crate::toolhelp::scratch_alias(src, dst),
                r => r,
            }
        }
        // GetSelectorBase(sel), GetSelectorLimit(sel)
        186 | 188 => {
            let sel = a.w() as u32;
            let v = unsafe { crate::pm::Rs2Win16Selector(if ord == 186 { 1 } else { 5 }, sel, 0) };
            if v == u32::MAX { 0 } else { v }
        }
        // SetSelectorBase(sel, base): sel; SetSelectorLimit(sel, limit): 0.
        187 | 189 => {
            let (sel, v) = (a.w() as u32, a.l());
            let ok = unsafe { crate::pm::Rs2Win16Selector(if ord == 187 { 2 } else { 3 }, sel, v) } != 0;
            if ord == 187 { ok as u32 * sel } else { 0 }
        }
        // GlobalAlloc(flags, bytes)
        15 => {
            let fl = a.w();
            let n = a.l();
            global_alloc(fl, n) as u32
        }
        // GlobalReAlloc(h, bytes, flags)
        16 => {
            let h = a.w();
            let n = a.l();
            let fl = a.w();
            global_realloc(h, n, fl) as u32
        }
        // GlobalFree(h): 0 when freed.
        17 => {
            let h = a.w();
            if global_free(h) { 0 } else { h as u32 }
        }
        // GlobalLock(h), GlobalWire(h): selector:0.
        18 | 111 => {
            let h = a.w() | 7;
            match GLOBALS.get().get_mut(&h) {
                Some(b) => {
                    b.locks = b.locks.saturating_add(1);
                    (h as u32) << 16
                }
                // Selectors not allocated here (DGROUP, code) lock too.
                None if h != 7 => (h as u32) << 16,
                None => 0,
            }
        }
        // GlobalFix(h), GlobalUnfix(h): no block moves here.
        197 | 198 => {
            a.w();
            0
        }
        // GlobalUnlock(h), GlobalUnwire(h): still locked?
        19 | 112 => {
            let h = a.w() | 7;
            GLOBALS.get().get_mut(&h).map_or(0, |b| {
                b.locks = b.locks.saturating_sub(1);
                (b.locks > 0) as u32
            })
        }
        // GlobalSize(h)
        20 => {
            whole_size(a.w())
        }
        // GlobalHandle(sel): handle in AX, selector in DX.
        21 => {
            let s = a.w() | 7;
            (s as u32) << 16 | s as u32
        }
        // GlobalFlags(h): lock count.
        22 => {
            let h = a.w() | 7;
            GLOBALS.get().get(&h).map_or(0, |b| b.locks as u32 & 0xff)
        }
        // LockSegment(seg) / UnlockSegment(seg): -1 is DS.
        23 | 24 => {
            let s = a.w();
            if s == 0xffff { crate::caller_ds() as u32 } else { s as u32 }
        }
        // GlobalCompact(min): the largest free block (the free memory).
        25 => {
            a.l();
            crate::stress::free_space()
        }
        // DirectedYield(hTask): as Yield; a debugged task let go runs to
        // its next stop first (toolhelp.rs).
        150 => {
            crate::toolhelp::directed_yield(a.w());
            0
        }
        // Yield: a debugged task the debugger let go runs (toolhelp.rs).
        29 => {
            crate::toolhelp::poll(true);
            crate::toolhelp::task_yields();
            crate::w16lock::yield_now();
            0
        }
        // WaitEvent(task): no events for a task here.
        30 => 0,
        // GetCurrentTask (and the first task, in DX)
        36 => {
            let t = crate::toolhelp::current_task() as u32;
            let first = crate::toolhelp::own_tdb() as u32;
            (if first != 0 { first } else { t }) << 16 | t
        }
        // GetCurrentPDB
        37 => TASK.get().psp as u32,
        // GetModuleHandle(name)
        47 => {
            let p = a.l();
            crate::module::handle(p) as u32
        }
        // Windows 2.x's AnsiNext, AnsiPrev, AnsiUpper, AnsiLower (USER's
        // now).
        77 => crate::misc::call(472, a),
        78 => crate::misc::call(473, a),
        79 => crate::misc::call(431, a),
        80 => crate::misc::call(432, a),
        // GetModuleUsage(h)
        48 => {
            let h = a.w();
            crate::module::usage(h)
        }
        // FreeModule(h): FreeLibrary.
        46 => {
            let h = a.w();
            let users = crate::module::usage(h);
            crate::module::free_library(h);
            (users > 1) as u32
        }
        // GetModuleFileName(h, buf, cb)
        49 => {
            let h = a.w();
            let buf = a.p();
            let cb = a.i();
            module_file_name(h, buf, cb) as u32
        }
        // GetProcAddress(h, name)
        50 => {
            let h = a.w();
            let name = a.l();
            proc_address(h, name)
        }
        // MakeProcInstance(proc, inst): a program's exported procedures
        // load its DS themselves (the loader made their prologues `mov
        // ax, DGROUP`, as a DLL's: each task is a process of its own).
        51 => {
            let p = a.l();
            a.w();
            p
        }
        // FreeProcInstance(proc)
        52 => 0,
        // GetInstanceData(inst, ptr, cb): no other instances.
        54 => 0,
        // GetProfileInt(app, key, default), GetPrivateProfileInt(+file)
        57 | 127 => {
            let (app, key, def) = (a.l(), a.l(), a.w());
            let file = if ord == 127 { far_str(a.l()).unwrap_or(b"").to_vec() } else { b"WIN.INI".to_vec() };
            trace_profile(&file, app, key);
            crate::profile::get_int(&file, app, key, def)
        }
        // GetProfileString(app, key, default, buf, max),
        // GetPrivateProfileString(+file)
        58 | 128 => {
            let (app, key, def, buf, max) = (a.l(), a.l(), a.l(), a.p(), a.i());
            if ord == 58 {
                // WIN.INI's printers are the spooler's queues (print.rs).
                let mut v = alloc::vec![0u8; 4096];
                let n = unsafe { crate::w32::Rs2W32PrinterProfile(crate::user::str32(app), crate::user::str32(key), v.as_mut_ptr() as u32, v.len() as u32) } as i32;
                if n >= 0 {
                    v.truncate(n as usize);
                    return profile_out(&v, buf, max);
                }
            }
            let file = if ord == 128 { far_str(a.l()).unwrap_or(b"").to_vec() } else { b"WIN.INI".to_vec() };
            trace_profile(&file, app, key);
            crate::profile::get_string(&file, app, key, def, buf, max)
        }
        // WriteProfileString(app, key, value), WritePrivateProfileString
        // (+file)
        59 | 129 => {
            let (app, key, value) = (a.l(), a.l(), a.l());
            let file = if ord == 129 { far_str(a.l()).unwrap_or(b"").to_vec() } else { b"WIN.INI".to_vec() };
            crate::profile::write_string(&file, app, key, value)
        }
        // FindResource .. SizeofResource
        60..=65 => crate::res::kernel(ord, a),
        // OpenFile(path, lpOfStruct, style)
        74 => {
            let (path, of, style) = (a.l(), a.p(), a.w());
            open_file(far_str(path).unwrap_or(b""), of, style)
        }
        // GetTempDrive(drive): C:
        92 => {
            a.w();
            b'C' as u32
        }
        // LoadLibrary(name)
        95 => {
            let n = a.l();
            crate::module::load_library(n) as u32
        }
        // FreeLibrary(h)
        96 => {
            let h = a.w();
            crate::module::free_library(h);
            0
        }
        // GetDriveType(drive): 2 removable (A:, B:), 3 fixed, 0 none.
        136 => {
            let d = a.w() as u32;
            let (mut cur, mut map) = (0u32, 0u32);
            unsafe { os2::DosQueryCurrentDisk(&mut cur, &mut map) };
            match d {
                _ if d >= 26 || map & (1 << d) == 0 => 0,
                0 | 1 => 2,
                _ => 3,
            }
        }
        // GetWindowsDirectory(buf, max), GetSystemDirectory(buf, max)
        134 | 135 => {
            let (buf, max) = (a.p(), a.i());
            crate::profile::make_dirs();
            crate::user::copy_out(if ord == 134 { crate::profile::WINDOWS_DIR } else { crate::profile::SYSTEM_DIR }, buf, max) as u32
        }
        // _lclose(hf)
        81 => {
            let h = a.w();
            if unsafe { os2::DosClose(h as u32) } == 0 { 0 } else { HFILE_ERROR }
        }
        // _lread(hf, buf, cb), _lwrite(hf, buf, cb)
        82 | 86 => {
            let (h, buf, cb) = (a.w(), a.l(), a.w());
            let p = huge(buf);
            let mut n = 0u32;
            let e = unsafe {
                if ord == 82 { os2::DosRead(h as u32, p, cb as u32, &mut n) } else { os2::DosWrite(h as u32, p, cb as u32, &mut n) }
            };
            if e == 0 { n } else { HFILE_ERROR }
        }
        // _hread(hf, buf, cb), _hwrite(hf, buf, cb): 32-bit counts, the
        // buffer huge (its tiles are contiguous).
        349 | 350 => {
            let (h, buf, cb) = (a.w(), a.l(), a.l());
            let p = huge(buf);
            let mut n = 0u32;
            let e = unsafe {
                if ord == 349 { os2::DosRead(h as u32, p, cb, &mut n) } else { os2::DosWrite(h as u32, p, cb, &mut n) }
            };
            if e == 0 { n } else { u32::MAX }
        }
        // _lcreat(path, attr), _lopen(path, mode)
        83 | 85 => {
            let (path, v) = (a.l(), a.w());
            let mut p = oem(far_str(path).unwrap_or(b""));
            p.push(0);
            let (flags, mode, attr) = if ord == 83 {
                (0x12, 0x42, v as u32 & 0x27)
            } else {
                // OF_READ/WRITE/READWRITE and the OF_SHARE_* modes
                // (compatibility mode: deny none).
                let share = match v as u32 & 0x70 {
                    0 => 0x40,
                    s => s,
                };
                (0x01, (v as u32 & 3) | share, 0)
            };
            let (mut hf, mut action) = (0u32, 0u32);
            match unsafe { os2::DosOpen(p.as_ptr(), &mut hf, &mut action, 0, attr, flags, mode, core::ptr::null_mut()) } {
                0 if crate::stress::jft_check(hf) => hf,
                _ => HFILE_ERROR,
            }
        }
        // _llseek(hf, offset, origin): the new position.
        84 => {
            let h = a.w();
            let off = a.l() as i32;
            let origin = a.w();
            let mut pos = 0u32;
            match unsafe { os2::DosSetFilePtr(h as u32, off, origin as u32, &mut pos) } {
                0 => pos,
                _ => u32::MAX,
            }
        }
        // lstrcpy(dst, src)
        88 => {
            let (d, s) = (a.l(), a.l());
            let src = unsafe { cstr(flat(s)) };
            let dst = flat(d);
            if !dst.is_null() {
                unsafe {
                    core::ptr::copy(src.as_ptr(), dst, src.len());
                    *dst.add(src.len()) = 0;
                }
            }
            d
        }
        // lstrcat(dst, src)
        89 => {
            let (d, s) = (a.l(), a.l());
            let src = unsafe { cstr(flat(s)) };
            let dst = flat(d);
            if !dst.is_null() {
                let n = unsafe { cstr(dst) }.len();
                unsafe {
                    core::ptr::copy(src.as_ptr(), dst.add(n), src.len());
                    *dst.add(n + src.len()) = 0;
                }
            }
            d
        }
        // lstrlen(s)
        90 => {
            let s = a.l();
            unsafe { cstr(flat(s)) }.len() as u32
        }
        // SetErrorMode(mode): the previous one.
        107 => {
            let m = a.w();
            core::mem::replace(&mut TASK.get().error_mode, m) as u32
        }
        // GetCodeHandle(lpfn): the handle of the code segment the
        // procedure is in.
        93 => {
            let f = a.l();
            let sel = (f >> 16) as u16;
            let ok = sel & 4 != 0 && unsafe { crate::pm::Rs2Win16Selector(5, sel as u32, 0) } != u32::MAX;
            if ok { (sel | 7) as u32 } else { 0 }
        }
        // OutputDebugString(s)
        115 => {
            let s = a.l();
            let t = far_str(s).unwrap_or(b"");
            trace(format_args!("W16 debug: {}", t.iter().map(|&c| c as char).collect::<alloc::string::String>()));
            crate::toolhelp::output_debug_string(t);
            0
        }
        // GetDOSEnvironment
        131 => {
            let mut tib = core::ptr::null_mut();
            let mut pib: *mut os2::Pib = core::ptr::null_mut();
            unsafe { os2::DosGetInfoBlocks(&mut tib, &mut pib) };
            if pib.is_null() { 0 } else { far(unsafe { (*pib).pchenv }) }
        }
        // GetWinFlags: protected mode, 386, enhanced mode, coprocessor, NT.
        132 => WINFLAGS,
        // FatalAppExit(action, msg)
        137 => {
            a.w();
            let m = a.l();
            let text = far_str(m).unwrap_or(b"");
            let mut t = text.to_vec();
            t.push(0);
            unsafe { pm::WinMessageBox(pm::HWND_DESKTOP, 0, t.as_ptr(), b"Application Error\0".as_ptr(), 0, 0x4000 | 0x40) };
            unsafe { os2::DosExit(1, 0xff) };
            0
        }
        // GlobalPageLock(h), GlobalPageUnlock(h): the page lock count
        // (rs2 never pages a block out: 1 while locked, as one lock).
        191 => {
            let h = a.w();
            GLOBALS.get().contains_key(&(h | 7)) as u32
        }
        192 => {
            a.w();
            0
        }
        // SetHandleCount(n)
        199 => crate::stress::set_handle_count(a.w()) as u32,
        // IsDBCSLeadByte(c): single-byte code pages.
        207 => 0,
        _ => 0,
    }
}

const HFILE_ERROR: u32 = 0xffff;


/// A profile string (or, for `list`, NUL-separated keys and a final NUL)
/// into a buffer of `max` bytes: the bytes copied, without the last NUL.
fn profile_out(v: &[u8], buf: *mut u8, max: i32) -> u32 {
    if buf.is_null() || max <= 0 {
        return 0;
    }
    let max = max as usize;
    let n = v.len().min(max - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(v.as_ptr(), buf, n);
        *buf.add(n) = 0;
        if n + 1 < max {
            *buf.add(n + 1) = 0;
        }
    }
    n as u32
}

/// A huge (16:16) pointer as flat memory: tiled, the tiles of a block
/// are contiguous.
pub fn huge(far: u32) -> *mut u8 {
    flat(far)
}

/// WF_PMODE | WF_CPU386 | WF_ENHANCED | WF_80x87 | WF_WINNT: as Windows
/// NT's WOW, where Win32 programs run too (InstallShield 5's 16-bit
/// SETUP.EXE then starts its 32-bit engine, _INST32I.EX_, rather than
/// stopping with "Setup requires a different version of Windows").
pub const WINFLAGS: u32 = 0x0001 | 0x0004 | 0x0020 | 0x0400 | 0x4000;

pub fn keyboard(ord: u32, a: &mut Pascal) -> u32 {
    match ord {
        // AnsiToOem(src, dst), OemToAnsi(src, dst): Windows' ANSI (1252)
        // and the OEM code page (the process's, PM's).
        5 | 6 => {
            let (s, d) = (a.l(), a.l());
            let src = unsafe { cstr(flat(s)) };
            let n = src.len();
            let dst = flat(d);
            if !dst.is_null() {
                unsafe {
                    if dst as *const u8 != src.as_ptr() {
                        core::ptr::copy(src.as_ptr(), dst, n);
                    }
                    *dst.add(n) = 0;
                    crate::w32::Rs2W32AnsiPm(dst as u32, n as u32, (ord == 5) as u32);
                }
            }
            1
        }
        // ToAscii(vk, scan, state, out, flags), OemKeyScan(c),
        // VkKeyScan(c), MapVirtualKey(code, type), GetKeyNameText(lParam,
        // buf, size): W32USER's.
        4 => {
            let (vk, scan, state, out, fl) = (a.w(), a.w(), a.l(), a.l(), a.w());
            unsafe { crate::w32::ToAscii(vk as u32, scan as u32, flat(state) as u32, flat(out) as u32, fl as u32) }
        }
        128 => unsafe { crate::w32::OemKeyScan(a.w() as u32) },
        129 => unsafe { crate::w32::VkKeyScanA(a.w() as u32 & 0xff) & 0xffff },
        131 => {
            let (c, t) = (a.w(), a.w());
            unsafe { crate::w32::MapVirtualKeyA(c as u32, t as u32) }
        }
        133 => {
            let (lp, b, n) = (a.l(), a.l(), a.w());
            unsafe { crate::w32::GetKeyNameTextA(lp, flat(b) as u32, n as u32) }
        }
        // AnsiToOemBuff(src, dst, n), OemToAnsiBuff(src, dst, n)
        134 | 135 => {
            let (s, d, n) = (a.l(), a.l(), a.w());
            let (src, dst) = (flat(s), flat(d));
            if !src.is_null() && !dst.is_null() {
                unsafe {
                    if src != dst {
                        core::ptr::copy(src, dst, n as usize);
                    }
                    crate::w32::Rs2W32AnsiPm(dst as u32, n as u32, (ord == 134) as u32);
                }
            }
            0
        }
        // GetKBCodePage
        132 => 437,
        // GetKeyboardType(which): an enhanced 101/102-key keyboard.
        130 => match a.w() {
            0 => 4,
            1 => 0,
            _ => 12,
        },
        _ => 0,
    }
}

/// PrestoChangoSelector(src, dst): dst (a selector from AllocSelector)
/// now describes src's memory, with the other type (code for data, data
/// for code); dst is returned. With src == dst the selector changes type
/// in place (how programs make a data block they wrote code into
/// executable).
fn selector_copy(src: u32, dst: u32) -> u32 {
    use crate::pm::Rs2Win16Selector as sel;
    let code = is_code(src as u16);
    let kind = if code { 1 } else { 2 };
    if src != dst {
        let (base, limit) = unsafe { (sel(1, src, 0), sel(5, src, 0)) };
        if base == u32::MAX || unsafe { sel(2, dst, base) } == 0 || unsafe { sel(3, dst, limit) } == 0 {
            return 0;
        }
    }
    if unsafe { sel(7, dst, kind) } != 0 { dst } else { 0 }
}

/// Is `sel` a code selector (LAR's type bit 3)?
fn is_code(sel: u16) -> bool {
    let ar: u32;
    let ok: u8;
    unsafe { core::arch::asm!("lar {0:e}, {1:e}", "setz {2}", out(reg) ar, in(reg) sel as u32, out(reg_byte) ok, options(nostack)) };
    ok != 0 && ar & (1 << 11) != 0
}

/// InitTask (INT E0h from w16_inittask): the program's start registers
/// in, Windows' InitTask results out (AX 1, ES:BX the command line, CX
/// the stack limit, DX nCmdShow, SI the previous instance, DI the
/// instance).
pub fn init_task(r: &mut crate::dos::Regs) {
    use crate::dos::reg::*;
    let (stack, heap, inst) = (r[BX], r[CX], r[DI]);
    let ds = r[DS];
    crate::w16lock::init();
    let t = TASK.get();
    t.hinst = if inst != 0 { inst } else { ds };
    // The stack: SS:SP is where the program started (a far call and the
    // INT frame below); its bottom (highest address) is the initial SP.
    let bottom = r[SP].wrapping_add(4);
    let top = bottom.wrapping_sub(stack);
    let dgroup = flat((ds as u32) << 16) as *mut u16;
    unsafe {
        // The instance data header: pStackTop, pStackMin, pStackBot.
        dgroup.add(5).write_unaligned(top);
        dgroup.add(6).write_unaligned(bottom);
        dgroup.add(7).write_unaligned(bottom);
    }
    if heap != 0 {
        // The local heap: from the stack's bottom to the end of DGROUP.
        local_init(ds, bottom, 0xfff0);
    }
    t.psp = make_psp();
    crate::module::register_exe(t.hinst);
    // The task database and NFY_STARTTASK (the program's start: the
    // return address of its InitTask call).
    let st = flat((ds as u32) << 16 | r[SP] as u32) as *const u16;
    let start = unsafe { st.read_unaligned() as u32 | (st.add(1).read_unaligned() as u32) << 16 };
    crate::toolhelp::task_started(t.hinst, t.psp, t.cmdshow, (ds, r[SP], top, top, bottom), start);
    r[AX] = 1;
    // The command line: a NUL-terminated copy of the PSP's tail (startup
    // code takes it as a C string).
    r[BX] = 0x100;
    r[ES] = t.psp;
    r[CX] = top;
    r[DX] = t.cmdshow;
    r[SI] = 0;
    r[DI] = t.hinst;
    if crate::tracing() {
        trace(format_args!("W16 InitTask: inst {:#x} stack {:#x}-{:#x} heap {:#x} psp {:#x}", t.hinst, top, bottom, heap, t.psp));
        // The program's segments (to find a selector's segment).
        let hmod = crate::module::find(0).map_or(0, |m| m.hmod);
        let n = unsafe { crate::pm::Rs2Win16Selector(6, hmod, 0) };
        let mut s = alloc::string::String::new();
        for i in 1..=n {
            let _ = core::fmt::write(&mut s, format_args!(" {}={:x}", i, unsafe { crate::pm::Rs2Win16Selector(6, hmod, i) }));
        }
        trace(format_args!("W16 segments:{s}"));
    }
}

/// Catch(lpCatchBuf) (INT E2h from w16_catch): the caller's state after
/// Catch returns (its return address, SP past the return address and
/// the argument, BP, SI, DI, DS) into the CATCHBUF; 0.
pub fn catch(r: &mut crate::dos::Regs) {
    use crate::dos::reg::*;
    let ss = (thunk16::sp16() >> 16) as u32;
    let st = flat(ss << 16 | r[SP] as u32) as *const u16;
    let rd = |i: usize| unsafe { st.add(i).read_unaligned() };
    let (ip, cs, buf) = (rd(0), rd(1), rd(2) as u32 | (rd(3) as u32) << 16);
    let b = flat(buf) as *mut u16;
    if !b.is_null() {
        for (i, v) in [ip, cs, r[SP].wrapping_add(8), r[BP], r[SI], r[DI], r[DS], ss as u16, 0].iter().enumerate() {
            unsafe { b.add(i).write_unaligned(*v) };
        }
    }
    r[AX] = 0;
}

/// Throw(lpCatchBuf, nThrowBack) (INT E3h from w16_throw): back to where
/// Catch returned, which now returns nThrowBack.
pub fn throw(r: &mut crate::dos::Regs) {
    use crate::dos::reg::*;
    let ss = (thunk16::sp16() >> 16) as u32;
    let st = flat(ss << 16 | r[SP] as u32) as *const u16;
    let rd = |i: usize| unsafe { st.add(i).read_unaligned() };
    let (value, buf) = (rd(2), rd(3) as u32 | (rd(4) as u32) << 16);
    let b = flat(buf) as *const u16;
    if b.is_null() {
        return;
    }
    let v = |i: usize| unsafe { b.add(i).read_unaligned() };
    r[IP] = v(0);
    r[CS] = v(1);
    r[SP] = v(2);
    r[BP] = v(3);
    r[SI] = v(4);
    r[DI] = v(5);
    r[DS] = v(6);
    r[AX] = value;
}

/// A call to an import WIN16 does not have: Windows' fatal message, then
/// the end of the program.
pub fn undefined_dynalink(r: &crate::dos::Regs) {
    use crate::dos::reg::*;
    let ss = (thunk16::sp16() >> 16) as u32;
    let st = flat(ss << 16 | r[SP] as u32) as *const u16;
    let (ip, cs) = unsafe { (st.read_unaligned(), st.add(1).read_unaligned()) };
    trace(format_args!("WIN16: call to an undefined dynalink from {cs:04X}:{:04X}", ip.wrapping_sub(5)));
    unsafe {
        crate::pm::WinMessageBox(crate::pm::HWND_DESKTOP, 0, b"Call to Undefined Dynalink\0".as_ptr(), b"Application Error\0".as_ptr(), 0, 0x4000 | 0x0040);
        os2::DosExit(1, 0xff);
    }
}

/// A fault nothing fixed: Windows 3.1's "Application Error" ("NAME caused
/// a General Protection Fault in module MOD at 0001:0234.", the segment's
/// number in its module), then the end of the program, rather than a
/// program that is gone with nothing on the screen. A page fault (a write
/// to a code segment's pages) is the protection fault Windows' segments
/// would have raised.
pub fn application_error(r: &crate::dos::Regs) {
    use crate::dos::reg::*;
    // The box is shown by a thread of its own while this one waits, so
    // that none of the program's window procedures runs meanwhile (they
    // may fault again; Windows' box is system modal). A fault while it is
    // shown ends the program.
    static SHOWN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if SHOWN.swap(true, core::sync::atomic::Ordering::Relaxed) {
        unsafe { os2::DosExit(1, 0xff) };
    }
    let (cs, ip) = (r[CS], r[IP]);
    let what = match r[INTNO] & 0xff {
        0 => "a Divide by Zero",
        6 => "an Invalid Instruction",
        12 => "a Stack Fault",
        _ => "a General Protection Fault",
    };
    let task = crate::module::find(0).map(|m| m.name.clone()).unwrap_or_default();
    let hmod = unsafe { pm::Rs2Win16Selector(8, cs as u32, 0) };
    let module = crate::module::path_of(hmod)
        .filter(|_| hmod != 0)
        .map(|p| p.rsplit(|&c| c == b'\\').next().unwrap_or(&p).to_ascii_uppercase())
        .unwrap_or_else(|| b"UNKNOWN".to_vec());
    let n = if hmod != 0 { unsafe { pm::Rs2Win16Selector(6, hmod, 0) } } else { 0 };
    let seg = (1..=n).find(|&i| unsafe { pm::Rs2Win16Selector(6, hmod, i) } as u16 | 7 == cs | 7).unwrap_or(0);
    let (task, module) = (alloc::string::String::from_utf8_lossy(&task), alloc::string::String::from_utf8_lossy(&module));
    let at = if seg != 0 { alloc::format!("{seg:04X}:{ip:04X}") } else { alloc::format!("{cs:04X}:{ip:04X}") };
    trace(format_args!(
        "WIN16: {task} caused {what} in module {module} at {at} (CS={cs:04X}, fault {:02X}h, error {:04X}; AX={:04X} BX={:04X} CX={:04X} DX={:04X} SI={:04X} DI={:04X} BP={:04X} SP={:04X} DS={:04X} ES={:04X})",
        r[INTNO] & 0xff, r[ERROR], r[AX], r[BX], r[CX], r[DX], r[SI], r[DI], r[BP], r[SP], r[DS], r[ES]
    ));
    if crate::tracing() {
        // The stack (the task's: SS is its DGROUP), for the callers.
        let ss = TASK.get().hinst as u32;
        let st = flat(ss << 16 | r[SP] as u32) as *const u16;
        let words: alloc::vec::Vec<u16> = (0..96).map(|i| unsafe { st.add(i).read_unaligned() }).collect();
        trace(format_args!("WIN16: stack at {ss:04X}:{:04X}: {words:04X?}", r[SP]));
    }
    let t = alloc::format!("{task} caused {what} in module {module} at {at}.\0");
    crate::stderr_line(&alloc::format!("WIN16: {}", &t[..t.len() - 1]));
    *ERROR_TEXT.get() = t.into_bytes();
    let mut tid = 0u32;
    if unsafe { os2::DosCreateThread(&mut tid, error_box, 0, 0, 0x1_0000) } == 0 {
        loop {
            unsafe { os2::DosSleep(1000) };
        }
    }
    unsafe { error_box(1) };
}

static ERROR_TEXT: Global<alloc::vec::Vec<u8>> = Global::new(alloc::vec::Vec::new());

/// The Application Error box (`own`: on the faulting thread, its queue
/// there already), then the program ends.
unsafe extern "C" fn error_box(own: u32) {
    if own == 0 {
        let hab = unsafe { pm::WinInitialize(0) };
        unsafe { pm::WinCreateMsgQueue(hab, 0) };
    }
    let t = ERROR_TEXT.get().as_ptr();
    unsafe {
        pm::WinMessageBox(pm::HWND_DESKTOP, 0, t, b"Application Error\0".as_ptr(), 0, 0x4000 | 0x0040);
        os2::DosExit(1, 0xff);
    }
}

/// WIN87EM's __FPMATH (INT E1h from w16_fpmath), the floating point
/// emulator's interface: BX the function. The coprocessor does the work,
/// so the programs' FPU instructions stay as they are (their OSFIXUPs
/// would turn them into the emulator's INTs) and this answers for it.
pub fn fpmath(r: &mut crate::dos::Regs) {
    use crate::dos::reg::*;
    match r[BX] {
        // 0 install, 1 initialise, 2 deinstall (programs' exit code),
        // 3 set the exception handler.
        0..=3 => r[AX] = 0,
        // Set the control word (AX).
        4 => {
            let cw = r[AX];
            unsafe { core::arch::asm!("fldcw [{0}]", in(reg) &cw, options(nostack)) };
        }
        // Get the control word.
        5 => {
            let mut cw = 0u16;
            unsafe { core::arch::asm!("fnstcw [{0}]", in(reg) &mut cw, options(nostack)) };
            r[AX] = cw;
        }
        // Round the top of the stack to an integer, by AX's rounding bits
        // (Visual Basic's Fix: 0C00h, Int: 0400h); the control word.
        6 => {
            let mut cw = 0u16;
            unsafe {
                core::arch::asm!("fnstcw [{0}]", in(reg) &mut cw, options(nostack));
                let how = cw & !0x0c00 | r[AX] & 0x0c00;
                core::arch::asm!("fldcw [{0}]", "frndint", "fldcw [{1}]", in(reg) &how, in(reg) &cw, options(nostack));
            }
            r[AX] = cw;
        }
        // Take the top of the stack as an integer: DX:AX.
        7 => {
            let mut v = 0i32;
            unsafe { core::arch::asm!("fistp dword ptr [{0}]", "fwait", in(reg) &mut v, options(nostack)) };
            r[AX] = v as u16;
            r[DX] = (v >> 16) as u16;
        }
        // Get and clear the status word.
        8 => {
            let sw: u16;
            unsafe { core::arch::asm!("fnstsw ax", "fnclex", out("ax") sw, options(nostack)) };
            r[AX] = sw;
        }
        // The stack depth: values are not kept on the emulator's stack.
        10 => r[AX] = 0,
        // A coprocessor is present.
        11 => r[AX] = 1,
        n => {
            if crate::tracing() {
                trace(format_args!("W16 __FPMATH {n} not supported"));
            }
        }
    }
}

/// A program segment prefix with the command tail at 0x80 (length
/// byte, text, CR, NUL) and the environment selector at 0x2C.
fn make_psp() -> u16 {
    let mut p: *mut u8 = core::ptr::null_mut();
    if unsafe { os2::DosAllocMem(&mut p, 0x1000, os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_TILE) } != 0 {
        return 0;
    }
    let mut tib = core::ptr::null_mut();
    let mut pib: *mut os2::Pib = core::ptr::null_mut();
    unsafe { os2::DosGetInfoBlocks(&mut tib, &mut pib) };
    let mut args: &[u8] = b"";
    let mut env = 0u16;
    if !pib.is_null() {
        // "program\0arguments\0"
        let prog = unsafe { (*pib).pchcmd };
        if !prog.is_null() {
            let n = unsafe { cstr(prog) }.len();
            args = unsafe { cstr(prog.add(n + 1)) };
        }
        env = (far(unsafe { (*pib).pchenv }) >> 16) as u16;
    }
    let args = args.strip_prefix(b" ").unwrap_or(args);
    let n = args.len().min(125);
    unsafe {
        *p = 0xcd;
        *p.add(1) = 0x20;
        (p.add(0x2c) as *mut u16).write_unaligned(env);
        *p.add(0x80) = (n + if n > 0 { 1 } else { 0 }) as u8;
        let mut o = 0x81;
        if n > 0 {
            *p.add(o) = b' ';
            o += 1;
            core::ptr::copy_nonoverlapping(args.as_ptr(), p.add(o), n);
            o += n;
        }
        *p.add(o) = 0x0d;
        *p.add(o + 1) = 0;
        core::ptr::copy_nonoverlapping(args.as_ptr(), p.add(0x100), n);
        *p.add(0x100 + n) = 0;
    }
    (far(p) >> 16) as u16
}

/// The size of a segment not allocated here (its OS/2 memory object).
fn segment_size(sel: u16) -> u32 {
    unsafe extern "C" {
        #[link_name = "DOSCALLS.306"]
        fn DosQueryMem(p: *const u8, cb: *mut u32, fl: *mut u32) -> u32;
    }
    let p = flat((sel as u32) << 16);
    let (mut cb, mut fl) = (0x10000u32, 0u32);
    if unsafe { DosQueryMem(p, &mut cb, &mut fl) } != 0 {
        return 0;
    }
    cb.min(0x10000)
}

/// The lock count of a global block (TOOLHELP).
pub fn lock_count(h: u16) -> u16 {
    GLOBALS.get().get(&(h | 7)).map_or(0, |b| b.locks)
}

/// The GlobalAlloc blocks (TOOLHELP's GlobalFirst/GlobalNext).
pub fn global_handles() -> alloc::vec::Vec<u16> {
    GLOBALS.get().keys().copied().collect()
}

/// The bytes this task's GlobalAlloc blocks take (stress.rs: its part of
/// the global heap all tasks share on Windows).
pub fn global_used() -> u32 {
    GLOBALS.get().values().fold(0u32, |t, b| t.saturating_add(b.size))
}

pub fn global_alloc(fl: u16, n: u32) -> u16 {
    let size = n.max(1);
    // More than the global heap has left fails, as on Windows (STRESS's
    // AllocMem makes programs meet that).
    if size > crate::stress::free_space() {
        return 0;
    }
    let shared = fl & GMEM_DDESHARE != 0;
    let room = (size + if shared { SHARE_TAIL } else { 0 }).next_multiple_of(0x10000);
    let mut p: *mut u8 = core::ptr::null_mut();
    let rw = os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_TILE;
    // GMEM_DDESHARE blocks are giveable shared memory: the same address
    // and selector in every process they are given to (DDE, dde.rs).
    let rc = if fl & GMEM_DDESHARE != 0 {
        unsafe { os2::DosAllocSharedMem(&mut p, core::ptr::null(), room, rw | os2::OBJ_GIVEABLE) }
    } else {
        unsafe { os2::DosAllocMem(&mut p, room, rw) }
    };
    if rc != 0 {
        return 0;
    }
    // Committed memory is zero already (GMEM_ZEROINIT).
    let _ = GMEM_ZEROINIT;
    let h = (far(p) >> 16) as u16;
    huge_limits(h, room);
    GLOBALS.get().insert(h, Block { base: p, size, room, flags: fl, locks: 0 });
    if shared {
        share_tail(p, room, size);
    }
    crate::stress::global_changed();
    h
}

/// A GMEM_DDESHARE block's size travels with it to the processes it is
/// given to (dde.rs), in its last 8 bytes, which its own size never
/// reaches: "W16S" and the size. Without it the receiver had only the
/// memory object's size (64 KB) for GlobalSize and DdeGetData.
const SHARE_TAIL: u32 = 8;
const SHARE_MAGIC: u32 = 0x5336_3157;

fn share_tail(base: *mut u8, room: u32, size: u32) {
    if size + SHARE_TAIL <= room {
        let t = unsafe { base.add((room - SHARE_TAIL) as usize) } as *mut u32;
        unsafe {
            t.write_unaligned(SHARE_MAGIC);
            t.add(1).write_unaligned(size);
        }
    }
}

/// The size a GMEM_DDESHARE block of `room` bytes (its memory object's)
/// was given by its owner.
pub fn shared_size(base: *const u8, room: u32) -> u32 {
    if room < SHARE_TAIL {
        return room;
    }
    let t = unsafe { base.add((room - SHARE_TAIL) as usize) } as *const u32;
    match unsafe { (t.read_unaligned(), t.add(1).read_unaligned()) } {
        (SHARE_MAGIC, n) if n + SHARE_TAIL <= room => n,
        _ => room,
    }
}

/// A block over 64 KB: as on Windows, its first selector reaches the
/// whole block (and each next one the rest), which 386 code addresses
/// with 32-bit offsets (Borland's installer's Quantum decompressor).
/// rs2's tiles otherwise have 64 KB limits, which only a real processor
/// enforces.
fn huge_limits(h: u16, room: u32) {
    if room > 0x1_0000 {
        unsafe { crate::pm::Rs2Win16Selector(10, h as u32, 0) };
    }
}

/// A GMEM_DDESHARE block another process gave this one (dde.rs): a
/// global block here from now on.
pub fn adopt(h: u16, size: u32, room: u32) {
    let h = h | 7;
    if GLOBALS.get().contains_key(&h) {
        return;
    }
    let base = flat((h as u32) << 16);
    let room = room.max(size).next_multiple_of(0x10000).max(0x10000);
    huge_limits(h, room);
    GLOBALS.get().insert(h, Block { base, size: size.max(1), room, flags: GMEM_DDESHARE, locks: 0 });
    crate::stress::global_changed();
}

/// Is `h` a GMEM_DDESHARE block of this process?
pub fn is_shared(h: u16) -> bool {
    GLOBALS.get().get(&(h | 7)).is_some_and(|b| b.flags & GMEM_DDESHARE != 0)
}


pub fn global_free(h: u16) -> bool {
    match GLOBALS.get().remove(&(h | 7)) {
        Some(b) => {
            unsafe { os2::DosFreeMem(b.base) };
            forget_selector(h | 7);
            crate::stress::global_changed();
            true
        }
        None => false,
    }
}

/// A selector is gone: the 16-bit caller's DS and ES (saved by the entry
/// stub, below which `sp16` points 32 bytes down) no longer hold it, as
/// Windows' GlobalFree does, so that the return does not fault.
fn forget_selector(sel: u16) {
    let v = thunk16::sp16();
    if v == 0 {
        return;
    }
    // The stub's frame: fs, bx, di, si, es, ds, bp.
    let frame = flat(v.wrapping_add(32)) as *mut u16;
    for i in [4, 5] {
        let p = unsafe { frame.add(i) };
        if unsafe { p.read_unaligned() } | 7 == sel {
            unsafe { p.write_unaligned(0) };
        }
    }
}

/// A file name a program gives KERNEL (Windows' ANSI code page) as the
/// file system has it (the OEM code page, PM's), as Windows' KERNEL
/// converts it for DOS. DOS calls (INT 21h) take OEM names as they are.
pub fn oem(p: &[u8]) -> alloc::vec::Vec<u8> {
    let mut v = p.to_vec();
    if v.iter().any(|&c| c >= 0x80) {
        unsafe { crate::w32::Rs2W32AnsiPm(v.as_mut_ptr() as u32, v.len() as u32, 1) };
    }
    v
}

/// OpenFile: OF_READ/WRITE/READWRITE, OF_CREATE, OF_EXIST, OF_DELETE,
/// OF_PARSE; the OFSTRUCT (cBytes, fFixedDisk, nErrCode, reserved,
/// szPathName) gets the full path.
pub fn open_file(path: &[u8], of: *mut u8, style: u16) -> u32 {
    const OF_PARSE: u16 = 0x0100;
    const OF_DELETE: u16 = 0x0200;
    const OF_CREATE: u16 = 0x1000;
    const OF_EXIST: u16 = 0x4000;
    let path = &oem(path)[..];
    let mut full = [0u8; 260];
    let mut z = path.to_vec();
    z.push(0);
    unsafe extern "C" {
        #[link_name = "DOSCALLS.223"]
        fn DosQueryPathInfo(p: *const u8, level: u32, buf: *mut u8, cb: u32) -> u32;
    }
    // FIL_QUERYFULLNAME
    if unsafe { DosQueryPathInfo(z.as_ptr(), 5, full.as_mut_ptr(), 260) } != 0 {
        full[..path.len().min(259)].copy_from_slice(&path[..path.len().min(259)]);
    }
    let name = unsafe { cstr(full.as_ptr()) }.to_ascii_uppercase();
    let set = |err: u16| {
        if of.is_null() {
            return;
        }
        let mut b = [0u8; 136];
        b[0] = 136;
        b[1] = 1;
        b[2..4].copy_from_slice(&err.to_le_bytes());
        let n = name.len().min(127);
        b[8..8 + n].copy_from_slice(&name[..n]);
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), of, 136) };
    };
    if style & OF_PARSE != 0 {
        set(0);
        return 0;
    }
    if style & OF_DELETE != 0 {
        let ok = unsafe { os2::DosDelete(z.as_ptr()) } == 0;
        set(if ok { 0 } else { 2 });
        return if ok { 1 } else { HFILE_ERROR };
    }
    let (flags, mode) = if style & OF_CREATE != 0 { (0x12, 0x42 | (style as u32 & 3)) } else { (0x01, (style as u32 & 3) | 0x40) };
    let (mut hf, mut action) = (0u32, 0u32);
    let r = unsafe { os2::DosOpen(z.as_ptr(), &mut hf, &mut action, 0, 0, flags, mode, core::ptr::null_mut()) };
    if r != 0 {
        set(if r == 110 { 2 } else { r as u16 });
        return HFILE_ERROR;
    }
    // Beyond the task's handle table: too many open files.
    if !crate::stress::jft_check(hf) {
        set(4);
        return HFILE_ERROR;
    }
    set(0);
    if style & OF_EXIST != 0 {
        unsafe { os2::DosClose(hf) };
        return 1;
    }
    hf
}

/// GlobalSize: a block's size.
pub fn global_size(h: u16) -> u32 {
    let h = h | 7;
    match GLOBALS.get().get(&h) {
        Some(b) => b.size,
        None => segment_size(h),
    }
}

/// Is it a block GlobalAlloc gave (and not freed)?
pub fn is_global(h: u16) -> bool {
    GLOBALS.get().contains_key(&(h | 7))
}

/// GlobalSize: Windows (386) gives blocks of whole 32 bytes. Visual
/// Basic's run-time makes heaps up to a block's end, which has to be even.
/// (`global_size` is what was asked for.)
fn whole_size(h: u16) -> u32 {
    let n = global_size(h);
    if is_global(h) { n.next_multiple_of(32) } else { n }
}

pub fn global_realloc(h: u16, n: u32, fl: u16) -> u16 {
    let h = h | 7;
    let g = GLOBALS.get();
    let Some(b) = g.get_mut(&h) else {
        // A segment of a module: Visual Basic's run-time grows its data
        // segment, which has its whole tile here already.
        return if fl & GMEM_MODIFY != 0 || n <= segment_size(h) { h } else { 0 };
    };
    if fl & GMEM_MODIFY != 0 {
        b.flags = (b.flags & !GMEM_MOVEABLE) | (fl & GMEM_MOVEABLE);
        return h;
    }
    let size = n.max(1);
    let tail = if b.flags & GMEM_DDESHARE != 0 { SHARE_TAIL } else { 0 };
    if size + tail <= b.room {
        // (What is left of the last 32 bytes is the program's already.)
        let had = b.size.next_multiple_of(32);
        if size > had && fl & GMEM_ZEROINIT != 0 {
            unsafe { core::ptr::write_bytes(b.base.add(had as usize), 0, (size - had) as usize) };
        }
        b.size = size;
        if tail != 0 {
            share_tail(b.base, b.room, size);
        }
        crate::stress::global_changed();
        return h;
    }
    // Beyond the reserved tiles: a new block (a new handle).
    let (old, old_size, flags) = (b.base, b.size, b.flags);
    let nh = global_alloc(flags, size);
    if nh == 0 {
        return 0;
    }
    let nb = GLOBALS.get().get(&nh).map(|b| b.base).unwrap();
    unsafe { core::ptr::copy_nonoverlapping(old, nb, old_size as usize) };
    GLOBALS.get().remove(&h);
    unsafe { os2::DosFreeMem(old) };
    forget_selector(h);
    crate::stress::global_changed();
    nh
}

pub fn local_init(seg: u16, start: u16, end: u16) -> bool {
    // A start of 0: the heap is at the end of the segment, after its
    // static data (Windows' DGROUP is the static data and the heap's
    // `end` bytes), and grows as Windows grows DGROUP. Resource
    // Workshop's WORKLIB1 has LocalInit(DS, 0, 1000h); a heap over its
    // static data zeroed them.
    let (start, end) = if start == 0 {
        match crate::res::static_data_size(seg) {
            Some(n) if n < 0xfff0 => (n as u16, 0xfff0),
            _ => {
                let top = (segment_size(seg).min(0xffff) as u16).saturating_sub(1);
                let n = end.min(0xfffe);
                (top.saturating_sub(n), top)
            }
        }
    } else {
        (start, end)
    };
    let start = start.max(0x10).next_multiple_of(4);
    if end <= start {
        return false;
    }
    HEAPS.get().insert(seg, Heap { start, end, blocks: BTreeMap::new(), handles: BTreeMap::new(), free_handles: alloc::vec::Vec::new() });
    // pLocalHeap in the instance data header.
    let p = flat((seg as u32) << 16) as *mut u16;
    unsafe { p.add(3).write_unaligned(start) };
    true
}

/// A handle's block, changed by `f`, and its offset.
fn local_block(seg: u16, h: u16, f: impl FnOnce(&mut Local)) -> Option<(u16, Local)> {
    let hp = HEAPS.get().get_mut(&seg)?;
    let off = hp.offset(h)?;
    let b = hp.blocks.get_mut(&off)?;
    f(b);
    let b = *b;
    set_handle(seg, &b, off);
    Some((off, b))
}

/// The offset of a local handle's block (EM_SETHANDLE's).
pub fn local_offset(seg: u16, h: u16) -> u16 {
    HEAPS.get().iter().find(|(k, _)| **k | 7 == seg | 7).and_then(|(_, hp)| hp.offset(h)).unwrap_or(h)
}

/// Write a moveable block's entry in the handle table (its offset, flags,
/// lock count) and the handle before the block.
fn set_handle(seg: u16, b: &Local, off: u16) {
    if b.handle != 0 {
        let base = flat((seg as u32) << 16);
        unsafe {
            (base.add(b.handle as usize) as *mut u16).write_unaligned(off);
            (base.add(b.handle as usize + 2) as *mut u16).write_unaligned((b.locks as u16) << 8);
            (base.add(off as usize - 2) as *mut u16).write_unaligned(b.handle);
        }
    }
}

/// A free handle: 4 bytes at an odd multiple of 2, from a fixed block of
/// 32 of them (fewer in a small heap).
fn new_handle(seg: u16) -> Option<u16> {
    if let Some(h) = HEAPS.get().get_mut(&seg)?.free_handles.pop() {
        return Some(h);
    }
    let (n, t) = [32u16, 8, 1].into_iter().map(|n| (n, local_alloc(seg, 0, 4 * n + 4))).find(|x| x.1 != 0)?;
    let hp = HEAPS.get().get_mut(&seg)?;
    hp.free_handles.extend((0..n).rev().map(|i| t + 2 + 4 * i));
    hp.free_handles.pop()
}

fn local_free(seg: u16, h: u16) -> bool {
    let Some(hp) = HEAPS.get().get_mut(&seg) else { return false };
    let Some(b) = hp.offset(h).and_then(|off| hp.blocks.remove(&off)) else { return false };
    if b.handle != 0 {
        hp.handles.remove(&b.handle);
        hp.free_handles.push(b.handle);
        let p = flat((seg as u32) << 16 | b.handle as u32) as *mut u32;
        unsafe { p.write_unaligned(0xffff_0000) };
    }
    true
}

/// Offset of a free run of `n` bytes in a heap.
fn find_free(hp: &Heap, n: u32) -> Option<u16> {
    let mut at = hp.start as u32;
    for (&off, b) in &hp.blocks {
        if b.start(off) >= at + n {
            return Some(at as u16);
        }
        at = b.end(off);
    }
    (at + n <= hp.end as u32).then_some(at as u16)
}

/// Room for `n` bytes, the segment made larger when its heap has none, as
/// Windows does: a heap in a block of the program's own (Visual Basic's
/// run-time starts with 2 KB for a form) that reaches to the block's end.
fn make_room(seg: u16, n: u32) -> Option<u16> {
    let hp = HEAPS.get().get_mut(&seg)?;
    if let Some(at) = find_free(hp, n) {
        return Some(at);
    }
    let size = GLOBALS.get().get(&(seg | 7))?.size;
    let after = size.saturating_sub(hp.end as u32);
    let last = hp.blocks.iter().next_back().map_or(hp.start as u32, |(&off, b)| b.end(off));
    let end = (last + n).next_multiple_of(0x100).min(0xfff0);
    if after > 0x40 || last + n > end || end + after > 0x10000 || global_realloc(seg, end + after, GMEM_ZEROINIT) != seg | 7 {
        return None;
    }
    hp.end = end as u16;
    find_free(hp, n)
}

/// A local heap's blocks in order, the free ones too (TOOLHELP's
/// LocalFirst/LocalNext): (offset, size, flags (LMEM_), lock count,
/// free, handle).
pub fn local_walk(seg: u16) -> Option<alloc::vec::Vec<(u16, u16, u16, u8, bool, u16)>> {
    let hp = HEAPS.get().iter().find(|(k, _)| **k | 7 == seg | 7)?.1;
    let mut v = alloc::vec::Vec::new();
    let mut at = hp.start as u32;
    for (&off, b) in &hp.blocks {
        if b.start(off) > at {
            v.push((at as u16, (b.start(off) - at) as u16, 0, 0, true, 0));
        }
        v.push((off, b.size, b.flags, b.locks, false, if b.handle != 0 { b.handle } else { off }));
        at = b.end(off);
    }
    if (hp.end as u32) > at {
        v.push((at as u16, (hp.end as u32 - at) as u16, 0, 0, true, 0));
    }
    Some(v)
}

fn largest_free(seg: u16) -> u16 {
    let Some(hp) = HEAPS.get().get(&seg) else { return 0 };
    let mut at = hp.start as u32;
    let mut best = 0;
    for (&off, b) in &hp.blocks {
        best = best.max(b.start(off).saturating_sub(at));
        at = b.end(off);
    }
    best.max((hp.end as u32).saturating_sub(at)) as u16
}

/// A block in a DGROUP's local heap for WIN16 itself (DDEML's monitor
/// data): its offset, 0 if there is no room.
pub fn local_alloc_in(seg: u16, n: u16) -> u16 {
    local_alloc(seg, 0, n)
}

pub fn local_free_in(seg: u16, off: u16) {
    local_free(seg, off);
}

fn local_alloc(seg: u16, fl: u16, n: u16) -> u16 {
    if n > 0xfff0 {
        return 0;
    }
    let n = n.max(1).next_multiple_of(4);
    let handle = if fl & LMEM_MOVEABLE != 0 {
        match new_handle(seg) {
            Some(h) => h,
            None => return 0,
        }
    } else {
        0
    };
    let before = if handle != 0 { 2 } else { 0 };
    let at = make_room(seg, n as u32 + before as u32);
    let Some(hp) = HEAPS.get().get_mut(&seg) else { return 0 };
    let Some(at) = at else {
        if handle != 0 {
            hp.free_handles.push(handle);
        }
        return 0;
    };
    let (off, b) = (at + before, Local { size: n, flags: fl, locks: 0, handle });
    hp.blocks.insert(off, b);
    // Blocks start zeroed (LMEM_ZEROINIT or not).
    let p = flat((seg as u32) << 16 | off as u32);
    unsafe { core::ptr::write_bytes(p, 0, n as usize) };
    if handle != 0 {
        hp.handles.insert(handle, off);
        set_handle(seg, &b, off);
        return handle;
    }
    off
}

fn local_realloc(seg: u16, h: u16, n: u16, fl: u16) -> u16 {
    let Some(hp) = HEAPS.get().get_mut(&seg) else { return 0 };
    let Some(at) = hp.offset(h) else { return 0 };
    let b = hp.blocks[&at];
    if fl & LMEM_MODIFY != 0 {
        // Fixed or moveable it stays.
        let fl = fl & !(LMEM_MODIFY | LMEM_MOVEABLE) | b.flags & LMEM_MOVEABLE;
        hp.blocks.insert(at, Local { flags: fl, ..b });
        return h;
    }
    if n > 0xfff0 {
        return 0;
    }
    let n = n.max(1).next_multiple_of(4);
    let new = Local { size: n, ..b };
    // In place when the space after the block is free.
    let next = hp.blocks.range(at + 1..).next().map_or(hp.end as u32, |(&o, b)| b.start(o));
    let base = flat((seg as u32) << 16);
    if new.end(at) <= next {
        hp.blocks.insert(at, new);
        if n > b.size && fl & LMEM_ZEROINIT != 0 {
            unsafe { core::ptr::write_bytes(base.add((at + b.size) as usize), 0, (n - b.size) as usize) };
        }
        return h;
    }
    if (fl | b.flags) & LMEM_MOVEABLE == 0 {
        return 0;
    }
    let before = if b.handle != 0 { 2 } else { 0 };
    hp.blocks.remove(&at);
    let Some(off) = make_room(seg, n as u32 + before as u32) else {
        hp.blocks.insert(at, b);
        return 0;
    };
    let off = off + before;
    hp.blocks.insert(off, new);
    unsafe {
        core::ptr::copy(base.add(at as usize), base.add(off as usize), b.size.min(n) as usize);
        if n > b.size {
            core::ptr::write_bytes(base.add((off + b.size) as usize), 0, (n - b.size) as usize);
        }
    }
    if b.handle != 0 {
        hp.handles.insert(b.handle, off);
        set_handle(seg, &new, off);
        return b.handle;
    }
    off
}

fn module_file_name(h: u16, buf: *mut u8, cb: i32) -> i32 {
    if buf.is_null() || cb <= 0 {
        return 0;
    }
    let hmod = if crate::module::system(h).is_some() {
        let mut hmod = 0;
        if unsafe { os2::DosQueryModuleHandle(b"WIN16\0".as_ptr(), &mut hmod) } != 0 {
            return 0;
        }
        hmod
    } else {
        match crate::module::find(h) {
            Some(m) => m.hmod,
            None => return 0,
        }
    };
    let Some(p) = crate::module::path_of(hmod) else { return 0 };
    let n = p.len().min(cb as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(p.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n as i32
}

/// GetProcAddress: the system modules' entries (by name or ordinal) are
/// WIN16's, a DLL's its own.
fn proc_address(h: u16, name: u32) -> u32 {
    let Some(&(_, _, base)) = crate::module::system(h) else { return crate::module::proc_address(h, name) };
    let mut hmod = 0;
    if unsafe { os2::DosQueryModuleHandle(b"WIN16\0".as_ptr(), &mut hmod) } != 0 {
        return 0;
    }
    let mut f = 0usize;
    let r = match far_str(name) {
        Some(n) => {
            let mut z = n.to_ascii_uppercase();
            z.push(0);
            unsafe { os2::DosQueryProcAddr(hmod, 0, z.as_ptr(), &mut f) }
        }
        None => unsafe { os2::DosQueryProcAddr(hmod, base + (name & 0xffff), core::ptr::null(), &mut f) },
    };
    if r != 0 || f == 0 { 0 } else { far(f as *const u8) }
}

/// W16TRACE: the profile entries a program reads.
fn trace_profile(file: &[u8], app: u32, key: u32) {
    if crate::tracing() {
        let st = |b: &[u8]| -> alloc::string::String { b.iter().map(|&c| c as char).collect() };
        let k = if key >> 16 == 0 { alloc::string::String::from("(all)") } else { st(far_str(key).unwrap_or(b"")) };
        crate::trace(format_args!("W16 profile {} [{}] {}", st(file), st(far_str(app).unwrap_or(b"")), k));
    }
}
