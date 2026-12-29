//! What Visual C++ 2010's runtime (MSVCR100) adds that programs import:
//! the SEH4 handler's common part, the CRT's internal locks, the "secure"
//! string functions, x87 intrinsics (_CIexp...), and small hooks. The
//! JDK 8 (java.exe, the JVM and its DLLs) needs them.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::k;

const EINVAL: i32 = 22;
const ERANGE: i32 = 34;
const STRUNCATE: i32 = 80;
const TRUNCATE: usize = usize::MAX;

// ---- SEH4 ----

const EXCEPTION_UNWIND: u32 = 0x6;
const CONTINUE_EXECUTION: u32 = 0;
const CONTINUE_SEARCH: u32 = 1;
const TOPMOST: i32 = -2;

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn rs2_crt_call_ebp(code: u32, ebp: u32) -> i32;
    fn rs2_crt_jump_except(code: u32, ebp: u32) -> !;
}

#[cfg(target_arch = "x86")]
unsafe extern "stdcall" {
    #[link_name = "W32NTDLL.RtlUnwind"]
    fn RtlUnwind(target: usize, ip: usize, rec: usize, ret: usize) -> u32;
}

/// The scope table of an SEH4 registration: its pointer is kept XORed
/// with the module's security cookie. Records (12 bytes) follow four
/// cookie offsets.
#[cfg(target_arch = "x86")]
unsafe fn scope4(frame: *mut u32, cookie: *const u32) -> *const u32 {
    unsafe { ((frame.add(2).read() ^ cookie.read()) as *const u32).add(4) }
}

#[cfg(target_arch = "x86")]
unsafe fn local_unwind4(frame: *mut u32, cookie: *const u32, stop: i32) {
    unsafe {
        let scope = scope4(frame, cookie);
        let ebp = frame as u32 + 0x10;
        let mut n = 0;
        loop {
            let level = frame.add(3).read() as i32;
            if level == TOPMOST || level == -1 || level == stop || n > 64 {
                break;
            }
            n += 1;
            let e = scope.add(level as usize * 3);
            frame.add(3).write(e.read());
            if e.add(1).read() == 0 {
                rs2_crt_call_ebp(e.add(2).read(), ebp);
            }
        }
    }
}

/// `_except_handler4_common(cookie, check, record, frame, context,
/// dispatcher)`: Visual C++ 2005+'s `__try` handler (the program's own
/// `_except_handler4` passes its security cookie). The cookies of the
/// frame are not checked.
#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _except_handler4_common(cookie: *const u32, _check: u32, rec: *mut u32, frame: *mut u32, ctx: u32, _dc: u32) -> u32 {
    unsafe {
        if rec.add(1).read() & EXCEPTION_UNWIND != 0 {
            local_unwind4(frame, cookie, TOPMOST);
            return CONTINUE_SEARCH;
        }
        let pointers = [rec as u32, ctx];
        frame.sub(1).write(pointers.as_ptr() as u32);
        let scope = scope4(frame, cookie);
        let ebp = frame as u32 + 0x10;
        let mut level = frame.add(3).read() as i32;
        let mut n = 0;
        while level != TOPMOST && level != -1 && n < 64 {
            n += 1;
            let e = scope.add(level as usize * 3);
            let filter = e.add(1).read();
            if filter != 0 {
                let r = rs2_crt_call_ebp(filter, ebp);
                if r < 0 {
                    return CONTINUE_EXECUTION;
                }
                if r > 0 {
                    RtlUnwind((frame as u32) as usize, 0, (rec as u32) as usize, 0);
                    local_unwind4(frame, cookie, level);
                    frame.add(3).write(e.read());
                    rs2_crt_jump_except(e.add(2).read(), ebp);
                }
            }
            level = e.read() as i32;
        }
        CONTINUE_SEARCH
    }
}

/// The filter of C++ code's startup: as `_XcptFilter`.
#[unsafe(no_mangle)]
pub extern "C" fn __CppXcptFilter(code: u32, pointers: usize) -> i32 {
    crate::sys::_XcptFilter(code, pointers)
}

// ---- The CRT's locks (_lock(n), _unlock(n)): recursive ----

const NLOCKS: usize = 64;
static OWNER: [AtomicU32; NLOCKS] = [const { AtomicU32::new(0) }; NLOCKS];
static DEPTH: [AtomicU32; NLOCKS] = [const { AtomicU32::new(0) }; NLOCKS];

#[unsafe(no_mangle)]
pub extern "C" fn _lock(n: i32) {
    let i = (n as usize) % NLOCKS;
    let me = unsafe { k::GetCurrentThreadId() };
    if OWNER[i].load(Ordering::Acquire) == me {
        DEPTH[i].fetch_add(1, Ordering::Relaxed);
        return;
    }
    while OWNER[i].compare_exchange(0, me, Ordering::Acquire, Ordering::Relaxed).is_err() {
        unsafe { k::Sleep(0) };
    }
    DEPTH[i].store(1, Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "C" fn _unlock(n: i32) {
    let i = (n as usize) % NLOCKS;
    let me = unsafe { k::GetCurrentThreadId() };
    if OWNER[i].load(Ordering::Acquire) != me {
        return;
    }
    if DEPTH[i].fetch_sub(1, Ordering::Relaxed) <= 1 {
        OWNER[i].store(0, Ordering::Release);
    }
}

// ---- Hooks and allocation ----

#[unsafe(no_mangle)]
pub extern "C" fn _crt_debugger_hook(_n: i32) {}

#[unsafe(no_mangle)]
pub extern "C" fn __clean_type_info_names_internal(_p: usize) {}

#[unsafe(no_mangle)]
pub extern "C" fn _encoded_null() -> usize {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn _invoke_watson(_e: usize, _f: usize, _file: usize, _line: u32, _r: usize) -> ! {
    crate::start::abort()
}

#[unsafe(no_mangle)]
pub extern "C" fn _invalid_parameter_noinfo() {
    crate::set_errno(EINVAL);
}

#[unsafe(no_mangle)]
pub extern "C" fn _malloc_crt(n: usize) -> *mut u8 {
    crate::mem::malloc(n)
}

#[unsafe(no_mangle)]
pub extern "C" fn _calloc_crt(n: usize, size: usize) -> *mut u8 {
    crate::mem::calloc(n, size)
}

#[unsafe(no_mangle)]
pub extern "C" fn _realloc_crt(p: *mut u8, n: usize) -> *mut u8 {
    crate::mem::realloc(p, n)
}

static NEW_HANDLER: AtomicUsize = AtomicUsize::new(0);

/// `_set_new_handler` (also as C++ `?_set_new_handler@@...`): kept, not
/// called (allocation failures return null).
#[unsafe(no_mangle)]
pub extern "C" fn _set_new_handler(h: usize) -> usize {
    NEW_HANDLER.swap(h, Ordering::Relaxed)
}

// ---- Strings ----

unsafe fn len_a(s: *const u8) -> usize {
    let mut n = 0;
    while unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    n
}

unsafe fn len_w(s: *const u16) -> usize {
    let mut n = 0;
    while unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    n
}

/// Copy `n` units of `src` to `dst` of `size` with the "_s" rules: an
/// error empties `dst`; `trunc` (count _TRUNCATE) truncates instead.
unsafe fn copy_s<T: Copy + Default + PartialEq>(dst: *mut T, size: usize, at: usize, src: *const T, n: usize, trunc: bool) -> i32 {
    if dst.is_null() || size == 0 {
        crate::set_errno(EINVAL);
        return EINVAL;
    }
    if src.is_null() {
        unsafe { *dst = T::default() };
        crate::set_errno(EINVAL);
        return EINVAL;
    }
    let room = size - at;
    if n >= room {
        if trunc {
            unsafe {
                core::ptr::copy(src, dst.add(at), room - 1);
                *dst.add(size - 1) = T::default();
            }
            return STRUNCATE;
        }
        unsafe { *dst = T::default() };
        crate::set_errno(ERANGE);
        return ERANGE;
    }
    unsafe {
        core::ptr::copy(src, dst.add(at), n);
        *dst.add(at + n) = T::default();
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcpy_s(d: *mut u8, size: usize, s: *const u8) -> i32 {
    let n = if s.is_null() { 0 } else { unsafe { len_a(s) } };
    unsafe { copy_s(d, size, 0, s, n, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strcat_s(d: *mut u8, size: usize, s: *const u8) -> i32 {
    if d.is_null() {
        return EINVAL;
    }
    let at = unsafe { len_a(d) };
    if at >= size {
        return EINVAL;
    }
    let n = if s.is_null() { 0 } else { unsafe { len_a(s) } };
    unsafe { copy_s(d, size, at, s, n, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strncpy_s(d: *mut u8, size: usize, s: *const u8, count: usize) -> i32 {
    let n = if s.is_null() { 0 } else { (0..).take_while(|&i| i < count && unsafe { *s.add(i) } != 0).count() };
    unsafe { copy_s(d, size, 0, s, n, count == TRUNCATE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strncat_s(d: *mut u8, size: usize, s: *const u8, count: usize) -> i32 {
    if d.is_null() {
        return EINVAL;
    }
    let at = unsafe { len_a(d) };
    let n = if s.is_null() { 0 } else { (0..).take_while(|&i| i < count && unsafe { *s.add(i) } != 0).count() };
    unsafe { copy_s(d, size, at, s, n, count == TRUNCATE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcscpy_s(d: *mut u16, size: usize, s: *const u16) -> i32 {
    let n = if s.is_null() { 0 } else { unsafe { len_w(s) } };
    unsafe { copy_s(d, size, 0, s, n, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcscat_s(d: *mut u16, size: usize, s: *const u16) -> i32 {
    if d.is_null() {
        return EINVAL;
    }
    let at = unsafe { len_w(d) };
    if at >= size {
        return EINVAL;
    }
    let n = if s.is_null() { 0 } else { unsafe { len_w(s) } };
    unsafe { copy_s(d, size, at, s, n, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsncpy_s(d: *mut u16, size: usize, s: *const u16, count: usize) -> i32 {
    let n = if s.is_null() { 0 } else { (0..).take_while(|&i| i < count && unsafe { *s.add(i) } != 0).count() };
    unsafe { copy_s(d, size, 0, s, n, count == TRUNCATE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsncat_s(d: *mut u16, size: usize, s: *const u16, count: usize) -> i32 {
    if d.is_null() {
        return EINVAL;
    }
    let at = unsafe { len_w(d) };
    let n = if s.is_null() { 0 } else { (0..).take_while(|&i| i < count && unsafe { *s.add(i) } != 0).count() };
    unsafe { copy_s(d, size, at, s, n, count == TRUNCATE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy_s(d: *mut u8, size: usize, s: *const u8, n: usize) -> i32 {
    if n == 0 {
        return 0;
    }
    if d.is_null() {
        return EINVAL;
    }
    if s.is_null() || n > size {
        unsafe { core::ptr::write_bytes(d, 0, size) };
        crate::set_errno(if s.is_null() { EINVAL } else { ERANGE });
        return if s.is_null() { EINVAL } else { ERANGE };
    }
    unsafe { core::ptr::copy_nonoverlapping(s, d, n) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove_s(d: *mut u8, size: usize, s: *const u8, n: usize) -> i32 {
    if n == 0 {
        return 0;
    }
    if d.is_null() || s.is_null() {
        return EINVAL;
    }
    if n > size {
        return ERANGE;
    }
    unsafe { core::ptr::copy(s, d, n) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _strupr_s(s: *mut u8, size: usize) -> i32 {
    if s.is_null() || unsafe { len_a(s) } >= size {
        return EINVAL;
    }
    unsafe { crate::string::_strupr(s) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _strlwr_s(s: *mut u8, size: usize) -> i32 {
    if s.is_null() || unsafe { len_a(s) } >= size {
        return EINVAL;
    }
    unsafe { crate::string::_strlwr(s) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _i64tow(v: i64, buf: *mut u16, radix: i32) -> *mut u16 {
    let mut a = [0u8; 72];
    unsafe { crate::string::_i64toa(v, a.as_mut_ptr(), radix) };
    let n = unsafe { len_a(a.as_ptr()) };
    for i in 0..n {
        unsafe { *buf.add(i) = a[i] as u16 };
    }
    unsafe { *buf.add(n) = 0 };
    buf
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ui64tow(v: u64, buf: *mut u16, radix: i32) -> *mut u16 {
    let mut a = [0u8; 72];
    unsafe { crate::string::_ui64toa(v, a.as_mut_ptr(), radix) };
    let n = unsafe { len_a(a.as_ptr()) };
    for i in 0..n {
        unsafe { *buf.add(i) = a[i] as u16 };
    }
    unsafe { *buf.add(n) = 0 };
    buf
}

static mut WERR: [u16; 128] = [0; 128];

/// `_wcserror`: strerror's text, wide (one buffer, as MSVCRT's per
/// thread one).
#[unsafe(no_mangle)]
pub extern "C" fn _wcserror(e: i32) -> *mut u16 {
    let s = crate::string::strerror(e);
    let n = unsafe { len_a(s) }.min(127);
    let p = &raw mut WERR as *mut u16;
    for i in 0..n {
        unsafe { *p.add(i) = *s.add(i) as u16 };
    }
    unsafe { *p.add(n) = 0 };
    p
}

fn narrow(w: *const u16) -> Vec<u8> {
    let n = unsafe { len_w(w) };
    let mut out = alloc::vec![0u8; n * 2 + 1];
    let m = unsafe { k::WideCharToMultiByte(0, 0, w, n as i32, out.as_mut_ptr(), out.len() as i32, core::ptr::null(), core::ptr::null_mut()) };
    out.truncate(m.max(0) as usize);
    out.push(0);
    out
}

unsafe fn widen_into(a: &[u8], buf: *mut u16, n: usize) -> bool {
    let w = unsafe { k::MultiByteToWideChar(0, 0, a.as_ptr(), a.len() as i32, core::ptr::null_mut(), 0) };
    if w as usize + 1 > n {
        return false;
    }
    unsafe {
        k::MultiByteToWideChar(0, 0, a.as_ptr(), a.len() as i32, buf, n as i32);
        *buf.add(w as usize) = 0;
    }
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wfullpath(buf: *mut u16, rel: *const u16, n: usize) -> *mut u16 {
    let r = narrow(rel);
    let mut a = [0u8; 520];
    if unsafe { crate::fs::_fullpath(a.as_mut_ptr(), r.as_ptr(), 520) }.is_null() {
        return core::ptr::null_mut();
    }
    let s = &a[..unsafe { len_a(a.as_ptr()) }];
    let (out, cap) = if buf.is_null() { (crate::mem::malloc(520 * 2) as *mut u16, 520) } else { (buf, n) };
    if out.is_null() || !unsafe { widen_into(s, out, cap) } {
        crate::set_errno(ERANGE);
        return core::ptr::null_mut();
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wgetdcwd(drive: i32, buf: *mut u16, n: i32) -> *mut u16 {
    if drive == 0 {
        return unsafe { crate::fs::_wgetcwd(buf, n) };
    }
    let d: [u16; 3] = [b'@' as u16 + drive as u16, b':' as u16, 0];
    let mut dot = [d[0], d[1], b'.' as u16, 0];
    let _ = &mut dot;
    unsafe { _wfullpath(buf, dot.as_ptr(), if n <= 0 { 260 } else { n as usize }) }
}

// ---- Formatting ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _vsnprintf_s(buf: *mut u8, size: usize, count: usize, fmt: *const u8, va: *const u32) -> i32 {
    if buf.is_null() || size == 0 {
        return -1;
    }
    let out = crate::fmt::format_a(fmt, va, &crate::fmt::MSVCRT);
    let max = if count == TRUNCATE { size - 1 } else { count.min(size - 1) };
    if out.len() > max {
        if count == TRUNCATE || count < size {
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr(), buf, max);
                *buf.add(max) = 0;
            }
            return -1;
        }
        unsafe { *buf = 0 };
        crate::set_errno(ERANGE);
        return -1;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(out.as_ptr(), buf, out.len());
        *buf.add(out.len()) = 0;
    }
    out.len() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsprintf_s(buf: *mut u8, size: usize, fmt: *const u8, va: *const u32) -> i32 {
    unsafe { _vsnprintf_s(buf, size, size.saturating_sub(1), fmt, va) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _vsnwprintf_s(buf: *mut u16, size: usize, count: usize, fmt: *const u16, va: *const u32) -> i32 {
    if buf.is_null() || size == 0 {
        return -1;
    }
    let out = crate::fmt::format_w(fmt, va, &crate::fmt::MSVCRT_W);
    let max = if count == TRUNCATE { size - 1 } else { count.min(size - 1) };
    if out.len() > max {
        unsafe {
            core::ptr::copy_nonoverlapping(out.as_ptr(), buf, max);
            *buf.add(max) = 0;
        }
        return -1;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(out.as_ptr(), buf, out.len());
        *buf.add(out.len()) = 0;
    }
    out.len() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vswprintf_s(buf: *mut u16, size: usize, fmt: *const u16, va: *const u32) -> i32 {
    unsafe { _vsnwprintf_s(buf, size, size.saturating_sub(1), fmt, va) }
}

/// `_vswprintf_c_l(buf, count, fmt, locale, va)`: the C locale's
/// `_vsnwprintf` (count units at most).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _vswprintf_c_l(buf: *mut u16, count: usize, fmt: *const u16, _locale: usize, va: *const u32) -> i32 {
    unsafe { crate::fmt::_vsnwprintf(buf, count, fmt, va) }
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    // exception::exception(const char *const &): the message kept (not
    // copied: MSVCR100 copies it, but programs pass literals).
    ".globl rs2_cxx_exception_new_str",
    "rs2_cxx_exception_new_str:",
    "mov eax, [esp+4]",
    "mov eax, [eax]",
    "mov dword ptr [ecx], offset rs2_cxx_exception_vtable",
    "mov [ecx+4], eax",
    "mov dword ptr [ecx+8], 0",
    "mov eax, ecx",
    "ret 4",
    ".globl rs2_cxx_exception_what_g",
    "rs2_cxx_exception_what_g:",
    "jmp rs2_cxx_exception_what",
    // _CIxxx: the x87 intrinsics, the argument in ST(0) (two: ST(1) and
    // ST(0)), the result in ST(0): through the C functions' thunks.
    ".globl rs2_ci_exp", "rs2_ci_exp:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_exp", "add esp, 8", "ret",
    ".globl rs2_ci_log", "rs2_ci_log:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_log", "add esp, 8", "ret",
    ".globl rs2_ci_log10", "rs2_ci_log10:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_log10", "add esp, 8", "ret",
    ".globl rs2_ci_sqrt", "rs2_ci_sqrt:", "fsqrt", "ret",
    ".globl rs2_ci_sin", "rs2_ci_sin:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_sin", "add esp, 8", "ret",
    ".globl rs2_ci_cos", "rs2_ci_cos:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_cos", "add esp, 8", "ret",
    ".globl rs2_ci_tan", "rs2_ci_tan:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_tan", "add esp, 8", "ret",
    ".globl rs2_ci_atan", "rs2_ci_atan:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_atan", "add esp, 8", "ret",
    ".globl rs2_ci_asin", "rs2_ci_asin:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_asin", "add esp, 8", "ret",
    ".globl rs2_ci_acos", "rs2_ci_acos:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_acos", "add esp, 8", "ret",
    ".globl rs2_ci_sinh", "rs2_ci_sinh:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_sinh", "add esp, 8", "ret",
    ".globl rs2_ci_cosh", "rs2_ci_cosh:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_cosh", "add esp, 8", "ret",
    ".globl rs2_ci_tanh", "rs2_ci_tanh:", "sub esp, 8", "fstp qword ptr [esp]", "call __w32t_tanh", "add esp, 8", "ret",
    // Two arguments: x in ST(1), y in ST(0) -> f(x, y).
    ".globl rs2_ci_pow", "rs2_ci_pow:", "sub esp, 16", "fstp qword ptr [esp+8]", "fstp qword ptr [esp]", "call __w32t_pow", "add esp, 16", "ret",
    ".globl rs2_ci_atan2", "rs2_ci_atan2:", "sub esp, 16", "fstp qword ptr [esp+8]", "fstp qword ptr [esp]", "call __w32t_atan2", "add esp, 16", "ret",
    ".globl rs2_ci_fmod", "rs2_ci_fmod:", "sub esp, 16", "fstp qword ptr [esp+8]", "fstp qword ptr [esp]", "call __w32t_fmod", "add esp, 16", "ret",
);

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    // Exports that are other exports' functions under a second name: each
    // its own entry (one symbol, one export).
    ".globl rs2_vc10_alias0", "rs2_vc10_alias0:", "jmp rs2_cxx_frame_handler_entry",
    ".globl rs2_vc10_alias1", "rs2_vc10_alias1:", "jmp rs2_cxx_frame_handler_entry",
    ".globl rs2_vc10_alias2", "rs2_vc10_alias2:", "jmp rs2_cxx_exception_new_str",
    ".globl rs2_vc10_alias3", "rs2_vc10_alias3:", "jmp rs2_cxx_exception_new",
    ".globl rs2_vc10_alias4", "rs2_vc10_alias4:", "jmp rs2_cxx_exception_copy",
    ".globl rs2_vc10_alias5", "rs2_vc10_alias5:", "jmp rs2_cxx_exception_del",
    ".globl rs2_vc10_alias6", "rs2_vc10_alias6:", "jmp rs2_cxx_exception_what_g",
    ".globl rs2_vc10_alias7", "rs2_vc10_alias7:", "jmp rs2_cxx_type_info_del",
    ".globl rs2_vc10_alias8", "rs2_vc10_alias8:", "jmp __w32t_malloc",
    ".globl rs2_vc10_alias9", "rs2_vc10_alias9:", "jmp __w32t_malloc",
    ".globl rs2_vc10_alias10", "rs2_vc10_alias10:", "jmp __w32t_free",
    ".globl rs2_vc10_alias11", "rs2_vc10_alias11:", "jmp __w32t_free",
    ".globl rs2_vc10_alias12", "rs2_vc10_alias12:", "jmp __w32t__open",
    ".globl rs2_vc10_alias13", "rs2_vc10_alias13:", "jmp __w32t__set_new_handler",
    ".globl rs2_vc10_alias14", "rs2_vc10_alias14:", "jmp __w32t__set_new_mode",
);
