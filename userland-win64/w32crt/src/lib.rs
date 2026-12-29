//! The 64-bit W32CRT.DLL (the UCRT's `api-ms-win-crt-*` DLLs) of stage 0
//! (docs/WIN64.md): what a small MinGW-w64 program calls. Stage 1 replaces
//! it with userland/w32crt built for x86-64.

#![no_std]
#![allow(non_snake_case, non_upper_case_globals, clippy::missing_safety_doc)]

extern crate alloc;

use alloc::vec::Vec;
use core::arch::naked_asm;
use core::ffi::{CStr, c_void};
use core::ptr::{null, null_mut};

use w64rt::{Lock, dos};

mod sys {
    unsafe extern "system" {
        #[link_name = "W32NTDLL.__C_specific_handler"]
        pub fn __C_specific_handler();
        #[link_name = "W32NTDLL.Rs2W64Exit"]
        pub fn Rs2W64Exit(code: u32) -> !;
    }
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn __C_specific_handler() {
    naked_asm!("jmp {}", sym sys::__C_specific_handler)
}

macro_rules! missing {
    ($($name:ident)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "system" fn $name() -> usize {
            const NAME: &str = concat!("64-bit W32CRT: ", stringify!($name), " is not implemented yet\0");
            w64rt::trace(unsafe { CStr::from_bytes_with_nul_unchecked(NAME.as_bytes()) });
            0
        }
    )*};
}
missing!(mbrtowc mbsrtowcs wcrtomb strtoul _beginthreadex _endthreadex rand_s _read localeconv);

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_: usize, _: u32, _: usize) -> i32 {
    1
}

// ---- The program's arguments and environment ----

struct Start {
    argc: i32,
    argv: *mut *mut u8,
    environ: *mut *mut u8,
}
unsafe impl Send for Start {}
static mut START: Start = Start { argc: 0, argv: null_mut(), environ: null_mut() };

unsafe fn len(s: *const u8) -> usize {
    let mut n = 0;
    while unsafe { s.add(n).read_volatile() } != 0 {
        n += 1;
    }
    n
}

unsafe fn dup(s: &[u8]) -> *mut u8 {
    let p = w64rt::alloc(s.len() + 1);
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
        *p.add(s.len()) = 0;
    }
    p
}

fn list(mut v: Vec<*mut u8>) -> *mut *mut u8 {
    v.push(null_mut());
    v.leak().as_mut_ptr()
}

/// Split the arguments as Windows' C runtimes do: at blanks outside
/// quotes; a backslash quotes a quote.
fn split(s: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while matches!(s.get(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        if i >= s.len() {
            return out;
        }
        let (mut arg, mut quoted) = (Vec::new(), false);
        while let Some(&c) = s.get(i) {
            let slashes = s[i..].iter().take_while(|&&c| c == b'\\').count();
            if slashes > 0 {
                i += slashes;
                if s.get(i) == Some(&b'"') {
                    arg.extend(core::iter::repeat_n(b'\\', slashes / 2));
                    if slashes % 2 == 1 {
                        arg.push(b'"');
                        i += 1;
                    }
                } else {
                    arg.extend(core::iter::repeat_n(b'\\', slashes));
                }
                continue;
            }
            match c {
                b'"' => quoted = !quoted,
                b' ' | b'\t' if !quoted => break,
                _ => arg.push(c),
            }
            i += 1;
        }
        out.push(arg);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn _configure_narrow_argv(_mode: i32) -> i32 {
    unsafe {
        let mut pib = null_mut();
        dos::DosGetInfoBlocks(null_mut(), &mut pib);
        let cmd = (*pib).cmd;
        let program = core::slice::from_raw_parts(cmd, len(cmd));
        let rest = cmd.add(program.len() + 1);
        let args = split(core::slice::from_raw_parts(rest, len(rest)));
        let mut v = alloc::vec![dup(program)];
        v.extend(args.iter().map(|a| dup(a)));
        START.argc = v.len() as i32;
        START.argv = list(v);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn _initialize_narrow_environment() -> i32 {
    unsafe {
        let mut pib = null_mut();
        dos::DosGetInfoBlocks(null_mut(), &mut pib);
        let mut e = (*pib).env;
        let mut v = Vec::new();
        while *e != 0 {
            v.push(e.cast_mut());
            e = e.add(len(e) + 1);
        }
        START.environ = list(v);
    }
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn __p___argc() -> *mut i32 {
    unsafe { &raw mut START.argc }
}
#[unsafe(no_mangle)]
pub extern "system" fn __p___argv() -> *mut *mut *mut u8 {
    unsafe { &raw mut START.argv }
}
#[unsafe(no_mangle)]
pub extern "system" fn __p__environ() -> *mut *mut *mut u8 {
    unsafe { &raw mut START.environ }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn getenv(name: *const u8) -> *const u8 {
    unsafe {
        let name = core::slice::from_raw_parts(name, len(name));
        let mut e = START.environ;
        while !e.is_null() && !(*e).is_null() {
            let v = core::slice::from_raw_parts(*e, len(*e));
            if v.len() > name.len() && v[name.len()] == b'=' && v[..name.len()].eq_ignore_ascii_case(name) {
                return (*e).add(name.len() + 1);
            }
            e = e.add(1);
        }
    }
    null()
}

// ---- Start and end ----

static AT_EXIT: Lock<Vec<usize>> = Lock::new(Vec::new());

#[unsafe(no_mangle)]
pub extern "system" fn _crt_atexit(f: usize) -> i32 {
    AT_EXIT.with(|v| v.push(f));
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn _cexit() {
    while let Some(f) = AT_EXIT.with(Vec::pop) {
        let f: extern "system" fn() = unsafe { core::mem::transmute(f) };
        f();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn exit(code: i32) -> ! {
    _cexit();
    _exit(code)
}
#[unsafe(no_mangle)]
pub extern "system" fn _exit(code: i32) -> ! {
    unsafe { sys::Rs2W64Exit(code as u32) }
}
#[unsafe(no_mangle)]
pub extern "system" fn abort() -> ! {
    w64rt::write(2, b"abort() called\r\n");
    _exit(3)
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn _assert(what: *const u8, file: *const u8, _line: u32) -> ! {
    for s in [what, file] {
        w64rt::write(2, unsafe { core::slice::from_raw_parts(s, len(s)) });
        w64rt::write(2, b"\r\n");
    }
    abort()
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn _initterm(mut at: *const usize, end: *const usize) {
    while at < end {
        unsafe {
            if *at != 0 {
                let f: extern "system" fn() = core::mem::transmute(*at);
                f();
            }
            at = at.add(1);
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn _initterm_e(mut at: *const usize, end: *const usize) -> i32 {
    while at < end {
        unsafe {
            if *at != 0 {
                let f: extern "system" fn() -> i32 = core::mem::transmute(*at);
                let r = f();
                if r != 0 {
                    return r;
                }
            }
            at = at.add(1);
        }
    }
    0
}

// Settings that change nothing here.
#[unsafe(no_mangle)]
pub extern "system" fn _set_app_type(_: i32) {}
#[unsafe(no_mangle)]
pub extern "system" fn _set_invalid_parameter_handler(_: usize) -> usize {
    0
}
#[unsafe(no_mangle)]
pub extern "system" fn _set_new_mode(_: i32) -> i32 {
    0
}
#[unsafe(no_mangle)]
pub extern "system" fn _configthreadlocale(_: i32) -> i32 {
    2
}
#[unsafe(no_mangle)]
pub extern "system" fn __setusermatherr(_: usize) {}
#[unsafe(no_mangle)]
pub extern "system" fn signal(_: i32, _: usize) -> usize {
    0
}
static mut FMODE: i32 = 0x4000;
static mut COMMODE: i32 = 0;
#[unsafe(no_mangle)]
pub extern "system" fn __p__fmode() -> *mut i32 {
    &raw mut FMODE
}
#[unsafe(no_mangle)]
pub extern "system" fn __p__commode() -> *mut i32 {
    &raw mut COMMODE
}
// (One for all threads, until stage 1.)
static mut ERRNO: i32 = 0;
#[unsafe(no_mangle)]
pub extern "system" fn _errno() -> *mut i32 {
    &raw mut ERRNO
}
#[unsafe(no_mangle)]
pub extern "system" fn strerror(_: i32) -> *const u8 {
    c"error".as_ptr().cast()
}

// ---- Memory and strings ----

#[unsafe(no_mangle)]
pub extern "system" fn malloc(n: usize) -> *mut u8 {
    w64rt::alloc(n)
}
#[unsafe(no_mangle)]
pub extern "system" fn calloc(n: usize, size: usize) -> *mut u8 {
    let Some(n) = n.checked_mul(size) else { return null_mut() };
    let p = w64rt::alloc(n);
    if !p.is_null() {
        unsafe { core::ptr::write_bytes(p, 0, n) };
    }
    p
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn free(p: *mut u8) {
    unsafe { w64rt::free(p) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn realloc(p: *mut u8, n: usize) -> *mut u8 {
    let q = w64rt::alloc(n);
    if !p.is_null() && !q.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(p, q, n.min(w64rt::size(p)));
            w64rt::free(p);
        }
    }
    q
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn memchr(p: *const u8, c: i32, n: usize) -> *const u8 {
    unsafe { (0..n).map(|i| p.add(i)).find(|&q| *q == c as u8).unwrap_or(null()) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(s: *const core::ffi::c_char) -> usize {
    unsafe { len(s.cast()) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn strnlen(s: *const u8, max: usize) -> usize {
    unsafe { (0..max).find(|&i| *s.add(i) == 0).unwrap_or(max) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn wcsnlen(s: *const u16, max: usize) -> usize {
    unsafe { (0..max).find(|&i| *s.add(i) == 0).unwrap_or(max) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn wcslen(s: *const u16) -> usize {
    unsafe { wcsnlen(s, usize::MAX) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn strncmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y || x == 0 {
            return x as i32 - y as i32;
        }
    }
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn strcmp(a: *const u8, b: *const u8) -> i32 {
    unsafe { strncmp(a, b, usize::MAX) }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn strchr(mut s: *const u8, c: i32) -> *const u8 {
    unsafe {
        loop {
            if *s == c as u8 {
                return s;
            }
            if *s == 0 {
                return null();
            }
            s = s.add(1);
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn _strdup(s: *const u8) -> *mut u8 {
    unsafe { dup(core::slice::from_raw_parts(s, len(s))) }
}

// ---- setjmp ----

/// `_setjmp(buf, frame)`: _JUMP_BUFFER.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn __intrinsic_setjmp(buf: *mut c_void, frame: usize) -> i32 {
    naked_asm!(
        "mov [rcx], rdx",
        "mov [rcx + 0x08], rbx",
        "lea rax, [rsp + 8]",
        "mov [rcx + 0x10], rax",
        "mov [rcx + 0x18], rbp",
        "mov [rcx + 0x20], rsi",
        "mov [rcx + 0x28], rdi",
        "mov [rcx + 0x30], r12",
        "mov [rcx + 0x38], r13",
        "mov [rcx + 0x40], r14",
        "mov [rcx + 0x48], r15",
        "mov rax, [rsp]",
        "mov [rcx + 0x50], rax",
        "stmxcsr [rcx + 0x58]",
        "fnstcw [rcx + 0x5c]",
        "movups [rcx + 0x60], xmm6",
        "movups [rcx + 0x70], xmm7",
        "movups [rcx + 0x80], xmm8",
        "movups [rcx + 0x90], xmm9",
        "movups [rcx + 0xa0], xmm10",
        "movups [rcx + 0xb0], xmm11",
        "movups [rcx + 0xc0], xmm12",
        "movups [rcx + 0xd0], xmm13",
        "movups [rcx + 0xe0], xmm14",
        "movups [rcx + 0xf0], xmm15",
        "xor eax, eax",
        "ret",
    )
}

/// longjmp, without running the cleanups of the frames it leaves (that is
/// stage 1's).
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn longjmp(buf: *mut c_void, value: i32) -> ! {
    naked_asm!(
        "mov eax, edx",
        "test eax, eax",
        "jnz 2f",
        "inc eax",
        "2:",
        "mov rbx, [rcx + 0x08]",
        "mov rbp, [rcx + 0x18]",
        "mov rsi, [rcx + 0x20]",
        "mov rdi, [rcx + 0x28]",
        "mov r12, [rcx + 0x30]",
        "mov r13, [rcx + 0x38]",
        "mov r14, [rcx + 0x40]",
        "mov r15, [rcx + 0x48]",
        "ldmxcsr [rcx + 0x58]",
        "fldcw [rcx + 0x5c]",
        "movups xmm6, [rcx + 0x60]",
        "movups xmm7, [rcx + 0x70]",
        "movups xmm8, [rcx + 0x80]",
        "movups xmm9, [rcx + 0x90]",
        "movups xmm10, [rcx + 0xa0]",
        "movups xmm11, [rcx + 0xb0]",
        "movups xmm12, [rcx + 0xc0]",
        "movups xmm13, [rcx + 0xd0]",
        "movups xmm14, [rcx + 0xe0]",
        "movups xmm15, [rcx + 0xf0]",
        "mov rdx, [rcx + 0x50]",
        "mov rsp, [rcx + 0x10]",
        "jmp rdx",
    )
}

// ---- Output: stdin, stdout and stderr only, not buffered ----

static mut FILES: [[usize; 6]; 3] = [[0; 6]; 3];

#[unsafe(no_mangle)]
pub extern "system" fn __acrt_iob_func(i: u32) -> *mut [usize; 6] {
    (&raw mut FILES).cast::<[usize; 6]>().wrapping_add(i.min(2) as usize)
}
#[unsafe(no_mangle)]
pub extern "system" fn _fileno(f: *mut [usize; 6]) -> i32 {
    (0..3).find(|&i| __acrt_iob_func(i) == f).map_or(-1, |i| i as i32)
}

/// Text: a line's end is CR LF.
fn put(f: *mut [usize; 6], b: &[u8]) -> bool {
    let h = _fileno(f);
    if h < 0 {
        return false;
    }
    let mut out = Vec::with_capacity(b.len() + 8);
    for &c in b {
        if c == b'\n' {
            out.push(b'\r');
        }
        out.push(c);
    }
    w64rt::write(h as u32, &out)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn fwrite(p: *const u8, size: usize, n: usize, f: *mut [usize; 6]) -> usize {
    if put(f, unsafe { core::slice::from_raw_parts(p, size * n) }) { n } else { 0 }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn fputs(s: *const u8, f: *mut [usize; 6]) -> i32 {
    if put(f, unsafe { core::slice::from_raw_parts(s, len(s)) }) { 0 } else { -1 }
}
#[unsafe(no_mangle)]
pub extern "system" fn fputc(c: i32, f: *mut [usize; 6]) -> i32 {
    if put(f, &[c as u8]) { c & 0xff } else { -1 }
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn puts(s: *const u8) -> i32 {
    unsafe { fputs(s, __acrt_iob_func(1)) };
    fputc(10, __acrt_iob_func(1))
}
#[unsafe(no_mangle)]
pub extern "system" fn fflush(_: *mut [usize; 6]) -> i32 {
    0
}
#[unsafe(no_mangle)]
pub extern "system" fn setvbuf(_: *mut [usize; 6], _: *mut u8, _: i32, _: usize) -> i32 {
    0
}
#[unsafe(no_mangle)]
pub extern "system" fn _setmode(_: i32, _: i32) -> i32 {
    0x4000
}
#[unsafe(no_mangle)]
pub extern "system" fn _lock_file(_: *mut [usize; 6]) {}
#[unsafe(no_mangle)]
pub extern "system" fn _unlock_file(_: *mut [usize; 6]) {}

/// printf's integers, characters, strings and pointers (no floating
/// point): `va` is the arguments, 8 bytes each.
unsafe fn format(fmt: *const u8, mut va: *const u64) -> Vec<u8> {
    let f = unsafe { core::slice::from_raw_parts(fmt, len(fmt)) };
    let mut out = Vec::new();
    let mut i = 0;
    let mut arg = || unsafe {
        let v = *va;
        va = va.add(1);
        v
    };
    while i < f.len() {
        if f[i] != b'%' {
            out.push(f[i]);
            i += 1;
            continue;
        }
        i += 1;
        let (mut left, mut zero, mut plus) = (false, false, false);
        while let Some(c @ (b'-' | b'0' | b'+' | b'#' | b' ')) = f.get(i) {
            left |= *c == b'-';
            zero |= *c == b'0';
            plus |= *c == b'+';
            i += 1;
        }
        let mut number = |i: &mut usize| {
            if f.get(*i) == Some(&b'*') {
                *i += 1;
                return arg() as i32 as usize;
            }
            let mut n = 0;
            while let Some(d @ b'0'..=b'9') = f.get(*i) {
                n = n * 10 + (d - b'0') as usize;
                *i += 1;
            }
            n
        };
        let width = number(&mut i);
        let precision = (f.get(i) == Some(&b'.')).then(|| {
            i += 1;
            number(&mut i)
        });
        let mut long = false;
        while let Some(c @ (b'l' | b'h' | b'z' | b'j' | b't' | b'I' | b'6' | b'4')) = f.get(i) {
            // (Windows' long is 32 bits: only `ll`, `z`, `j`, `t`, `I64`.)
            long |= matches!(c, b'z' | b'j' | b't' | b'I') || (*c == b'l' && f.get(i + 1) == Some(&b'l'));
            i += 1;
        }
        let Some(&c) = f.get(i) else { break };
        i += 1;
        let digits = |mut v: u64, base: u64, upper: bool| {
            let mut d = Vec::new();
            loop {
                let x = (v % base) as u8;
                d.push(if x < 10 { b'0' + x } else if upper { b'A' + x - 10 } else { b'a' + x - 10 });
                v /= base;
                if v == 0 {
                    break;
                }
            }
            d.reverse();
            d
        };
        let mut sign: &[u8] = b"";
        let body = match c {
            b'%' => alloc::vec![b'%'],
            b'c' => alloc::vec![arg() as u8],
            b's' => {
                let p = arg() as *const u8;
                let p = if p.is_null() { c"(null)".as_ptr().cast() } else { p };
                let n = unsafe { strnlen(p, precision.unwrap_or(usize::MAX)) };
                unsafe { core::slice::from_raw_parts(p, n) }.to_vec()
            }
            b'd' | b'i' => {
                let v = arg();
                let v = if long { v as i64 } else { v as i32 as i64 };
                sign = if v < 0 { b"-" } else if plus { b"+" } else { b"" };
                digits(v.unsigned_abs(), 10, false)
            }
            b'u' | b'x' | b'X' | b'o' => {
                let v = arg();
                let v = if long { v } else { v as u32 as u64 };
                digits(v, match c { b'u' => 10, b'o' => 8, _ => 16 }, c == b'X')
            }
            b'p' => {
                let d = digits(arg(), 16, true);
                let mut v = alloc::vec![b'0'; 16 - d.len().min(16)];
                v.extend(d);
                v
            }
            c => {
                w64rt::trace(c"64-bit W32CRT: a printf format that is not implemented yet");
                alloc::vec![b'%', c]
            }
        };
        let pad = width.saturating_sub(body.len() + sign.len());
        if zero && !left {
            out.extend(sign);
            out.resize(out.len() + pad, b'0');
            out.extend(body);
        } else {
            if !left {
                out.resize(out.len() + pad, b' ');
            }
            out.extend(sign);
            out.extend(body);
            if left {
                out.resize(out.len() + pad, b' ');
            }
        }
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn __stdio_common_vfprintf(_options: u64, f: *mut [usize; 6], fmt: *const u8, _locale: usize, va: *const u64) -> i32 {
    let s = unsafe { format(fmt, va) };
    if put(f, &s) { s.len() as i32 } else { -1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn __stdio_common_vsprintf(options: u64, buf: *mut u8, n: usize, fmt: *const u8, _locale: usize, va: *const u64) -> i32 {
    let s = unsafe { format(fmt, va) };
    if n > 0 && !buf.is_null() {
        let k = s.len().min(n - 1);
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), buf, k);
            *buf.add(k) = 0;
        }
    }
    // The C99 forms (option 2) return the whole length, others -1 when it
    // does not fit.
    if s.len() < n || options & 2 != 0 || buf.is_null() { s.len() as i32 } else { -1 }
}
