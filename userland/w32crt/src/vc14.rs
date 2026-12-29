//! What Visual C++ 2015's and later runtimes (VCRUNTIME140 and the UCRT)
//! have that programs import and the older ones lack: `std::exception`'s
//! and `type_info`'s functions as C functions, the start-up code's filters
//! and command lines, terminate handlers.

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::cstr;

/// `__std_exception_data`: the message, and whether the exception owns it.
#[repr(C)]
pub struct ExceptionData {
    pub what: *const u8,
    pub owned: bool,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __std_exception_copy(from: *const ExceptionData, to: *mut ExceptionData) {
    unsafe {
        let from = &*from;
        *to = if from.owned && !from.what.is_null() {
            ExceptionData { what: crate::c_alloc_str(cstr(from.what)), owned: true }
        } else {
            ExceptionData { what: from.what, owned: false }
        };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __std_exception_destroy(e: *mut ExceptionData) {
    unsafe {
        if (*e).owned {
            crate::mem::free((*e).what as *mut u8);
        }
        *e = ExceptionData { what: core::ptr::null(), owned: false };
    }
}

// `__std_type_info_data` is a type_info without its vtable: the
// undecorated name's place and the decorated name.

fn info(data: usize) -> usize {
    data - size_of::<usize>()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __std_type_info_compare(a: usize, b: usize) -> i32 {
    if a == b {
        return 0;
    }
    let name = |d: usize| unsafe { cstr((d + size_of::<usize>() + 1) as *const u8) };
    match name(a).cmp(name(b)) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __std_type_info_name(a: usize, _list: usize) -> usize {
    unsafe { crate::rtti::rs2_rtti_name(info(a)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn __std_type_info_destroy_list(_list: usize) {}

// ---- terminate ----

static TERMINATE: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn set_terminate(f: usize) -> usize {
    TERMINATE.swap(f, Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "C" fn _get_terminate() -> usize {
    TERMINATE.load(Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "C" fn terminate() -> ! {
    let f = TERMINATE.load(Ordering::Relaxed);
    if f != 0 {
        crate::call(f, 0, 0, 0, 0);
    }
    crate::start::abort()
}

#[unsafe(no_mangle)]
pub extern "C" fn __std_terminate() -> ! {
    terminate()
}

#[unsafe(no_mangle)]
pub extern "C" fn __uncaught_exceptions() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn __processing_throw() -> *mut i32 {
    static mut N: i32 = 0;
    &raw mut N
}

#[unsafe(no_mangle)]
pub extern "C" fn __current_exception_context() -> *mut usize {
    static mut P: usize = 0;
    &raw mut P
}

// ---- Start-up ----

#[unsafe(no_mangle)]
pub extern "C" fn _seh_filter_exe(code: u32, pointers: usize) -> i32 {
    crate::sys::_XcptFilter(code, pointers)
}

#[unsafe(no_mangle)]
pub extern "C" fn _seh_filter_dll(code: u32, pointers: usize) -> i32 {
    if code == 0xE06D_7363 { crate::sys::_XcptFilter(code, pointers) } else { 0 }
}

/// The destructors of the first thread's thread_local objects: rs2 leaves
/// them, as the process ends.
#[unsafe(no_mangle)]
pub extern "C" fn _register_thread_local_exe_atexit_callback(_f: usize) {}

#[unsafe(no_mangle)]
pub extern "C" fn _query_app_type() -> i32 {
    unsafe { crate::start::__app_type }
}

/// The command line after the program's name, for WinMain.
fn after_program<T: Copy + PartialEq + From<u8>>(p: *const T) -> *const T {
    let (mut p, mut quoted) = (p, false);
    let is = |c: T, b: u8| c == T::from(b);
    unsafe {
        while !is(*p, 0) && (quoted || !(is(*p, b' ') || is(*p, b'\t'))) {
            quoted ^= is(*p, b'"');
            p = p.add(1);
        }
        while is(*p, b' ') || is(*p, b'\t') {
            p = p.add(1);
        }
    }
    p
}

#[unsafe(no_mangle)]
pub extern "C" fn _get_narrow_winmain_command_line() -> *const u8 {
    unsafe { after_program(crate::start::_acmdln) }
}

#[unsafe(no_mangle)]
pub extern "C" fn _get_wide_winmain_command_line() -> *const u16 {
    unsafe { after_program(crate::start::_wcmdln) }
}

#[unsafe(no_mangle)]
pub extern "C" fn __vcrt_InitializeCriticalSectionEx(cs: usize, _spin: u32, _flags: u32) -> i32 {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.InitializeCriticalSection"]
        fn InitializeCriticalSection(cs: usize);
    }
    unsafe { InitializeCriticalSection(cs) };
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wmemcpy_s(d: *mut u16, size: usize, s: *const u16, n: usize) -> i32 {
    unsafe { crate::vc10::memcpy_s(d.cast(), size * 2, s.cast(), n * 2) }
}

// ---- The UCRT's variables, as functions that give their addresses ----

#[unsafe(no_mangle)]
pub extern "C" fn __timezone() -> *mut i32 {
    crate::time::__p__timezone()
}

#[unsafe(no_mangle)]
pub extern "C" fn __daylight() -> *mut i32 {
    crate::time::__p__daylight()
}

#[unsafe(no_mangle)]
pub extern "C" fn __tzname() -> *mut [*mut u8; 2] {
    crate::time::__p__tzname()
}

#[unsafe(no_mangle)]
pub extern "C" fn __sys_errlist() -> usize {
    &raw const crate::sys::_sys_errlist as usize
}

#[unsafe(no_mangle)]
pub extern "C" fn __sys_nerr() -> *mut i32 {
    &raw mut crate::sys::_sys_nerr
}

/// FLT_ROUNDS: to nearest.
#[unsafe(no_mangle)]
pub extern "C" fn __fpe_flt_rounds() -> i32 {
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcsxfrm(d: *mut u16, s: *const u16, n: usize) -> usize {
    let src = unsafe { crate::wstr(s) };
    if src.len() < n {
        unsafe { core::ptr::copy_nonoverlapping(s, d, src.len() + 1) };
    }
    src.len()
}
