//! Calls from scripts into DLLs, and back: what js/ffi.js is made of.
//!
//! A signature is a string with a letter for the result and one for each
//! argument: b B h H i I q Q for integers of 8 to 64 bits (capitals:
//! unsigned), f d for float and double, p for a pointer, s for a PSZ, v for
//! no result. Where a pointer is wanted a script can give a number, a string
//! (a PSZ for the time of the call, in the process's code page), an object
//! with an `address`, or a buffer: one from alloc() is passed as it is, any
//! other is copied to memory below 4 GB (what PM's functions can take) and
//! back.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_void};
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use mozjs::gc::{Handle, Traceable};
use mozjs::jsapi::{self, CallArgs, Heap, JSObject, JSTracer, Value};
use mozjs::jsval::{BigIntValue, DoubleValue, NullValue, ObjectValue, StringValue, UInt32Value, UndefinedValue};
use mozjs::rooted;
use rs2libc::malloc::{low_free, low_memalign};

use crate::codepage;
use crate::engine::*;
use crate::host::arg;
use crate::native;

// ---- Memory ----

/// The memory of alloc()'s buffers: start and length.
static LOW: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

/// True for an address in a buffer of alloc()'s, which does not move.
fn stays(p: *mut u8) -> bool {
    LOW.lock().unwrap().range(..=p as usize).next_back().is_some_and(|(s, n)| p as usize - s < (*n).max(1))
}

unsafe extern "C" fn free_low(p: *mut c_void, _: *mut c_void) {
    LOW.lock().unwrap().remove(&(p as usize));
    unsafe { low_free(p.cast()) };
}

unsafe extern "C" fn not_ours(_: *mut c_void, _: *mut c_void) {}

/// An ArrayBuffer with a copy of `b`.
pub fn new_buffer(cx: Cx, b: &[u8]) -> Result<*mut JSObject, String> {
    unsafe {
        let o = jsapi::NewArrayBuffer(cx, b.len());
        if o.is_null() {
            return Err(String::new());
        }
        if let Some((p, n)) = bytes_of(o) {
            ptr::copy_nonoverlapping(b.as_ptr(), p, n.min(b.len()));
        }
        Ok(o)
    }
}

/// The bytes of an ArrayBuffer or a view of one, good until the next GC.
pub fn bytes_of(o: *mut JSObject) -> Option<(*mut u8, usize)> {
    let mut shared = false;
    unsafe {
        let o = jsapi::CheckedUnwrapStatic(o);
        if o.is_null() {
            None
        } else if jsapi::IsArrayBufferObject(o) {
            Some((jsapi::GetArrayBufferData(o, &mut shared, ptr::null()), jsapi::GetArrayBufferByteLength(o)))
        } else if jsapi::JS_IsArrayBufferViewObject(o) {
            Some((jsapi::JS_GetArrayBufferViewData(o, &mut shared, ptr::null()).cast(), jsapi::JS_GetArrayBufferViewByteLength(o)))
        } else {
            None
        }
        .map(|(p, n)| if p.is_null() { (ptr::dangling_mut(), 0) } else { (p, n) })
    }
}

native!(alloc, cx, args, {
    let n = int(args.get(0).get(), b'p').map_err(|e| format!("alloc: {e}"))? as usize;
    if n > 0x4000_0000 {
        return Err(format!("alloc: {n} bytes are too many"));
    }
    let p = low_memalign(16, n.max(1));
    if p.is_null() {
        return Err("alloc: out of memory".into());
    }
    unsafe { ptr::write_bytes(p, 0, n.max(1)) };
    LOW.lock().unwrap().insert(p as usize, n);
    let o = unsafe { jsapi::NewExternalArrayBuffer(cx, n, p.cast(), Some(free_low), ptr::null_mut()) };
    if o.is_null() {
        unsafe { free_low(p.cast(), ptr::null_mut()) };
        return Err(String::new());
    }
    Ok(ObjectValue(o))
});

// view(address, bytes): memory that is someone else's, as a buffer.
native!(view, cx, args, {
    let p = int(args.get(0).get(), b'p')? as usize;
    let n = int(args.get(1).get(), b'p')? as usize;
    if p == 0 {
        return Err("view: the address is 0".into());
    }
    let o = unsafe { jsapi::NewExternalArrayBuffer(cx, n, p as *mut c_void, Some(not_ours), ptr::null_mut()) };
    if o.is_null() { Err(String::new()) } else { Ok(ObjectValue(o)) }
});

native!(address, _cx, args, {
    let v = args.get(0).get();
    match if v.is_object() { bytes_of(v.to_object()) } else { None } {
        Some((p, _)) if stays(p) => Ok(DoubleValue(p as usize as f64)),
        Some(_) => Err("this buffer has no fixed address: use alloc()".into()),
        None => Err("not a buffer".into()),
    }
});

/// The text at an address, up to a NUL (or `max` bytes).
unsafe fn read_text(p: usize, max: usize) -> String {
    let p = p as *const u8;
    let mut n = 0;
    while n < max && unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    codepage::decode(unsafe { std::slice::from_raw_parts(p, n) }, codepage::current())
}

native!(read_string, cx, args, {
    let p = int(args.get(0).get(), b'p')? as usize;
    if p == 0 {
        return Ok(NullValue());
    }
    let max = if args.argc_ > 1 { int(args.get(1).get(), b'p')? as usize } else { usize::MAX };
    Ok(unsafe { StringValue(&*string(cx, &read_text(p, max))) })
});

native!(encode, cx, args, {
    let s = arg(cx, &args, 0)?;
    Ok(ObjectValue(new_buffer(cx, &codepage::encode(&s, codepage::current()))?))
});

// ---- DLLs ----

unsafe extern "C" {
    #[link_name = "DOSCALLS.2040"]
    fn Dos64LoadModule32(fail: *mut u8, cbfail: u32, name: *const u8, phmod: *mut u32) -> u32;
}

/// load(name, only32): the module's handle, plus 2^32 for a 32-bit one.
native!(load, cx, args, {
    let name = arg(cx, &args, 0)?;
    let only32 = args.get(1).get().is_boolean() && args.get(1).get().to_boolean();
    let c = CString::new(codepage::encode(&name, codepage::current())).map_err(|_| "a NUL in a DLL's name")?;
    let mut fail = [0u8; 260];
    let (mut h, mut h32) = (0u32, 0u32);
    let find32 = |fail: &mut [u8; 260], h: &mut u32| unsafe { Dos64LoadModule32(fail.as_mut_ptr(), 260, c.as_ptr().cast(), h) };
    let rc = if only32 { find32(&mut fail, &mut h) } else { unsafe { os2::DosLoadModule(fail.as_mut_ptr(), 260, c.as_ptr().cast(), &mut h) } };
    if rc != 0 {
        let what = CStr::from_bytes_until_nul(&fail).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let what = if what.is_empty() || what.eq_ignore_ascii_case(&name) { String::new() } else { format!(" ({what})") };
        return Err(format!("{name}: the DLL cannot be loaded: error {rc}{what}"));
    }
    // DosLoadModule takes a 32-bit DLL where there is no 64-bit one.
    let is32 = only32 || {
        let found = find32(&mut [0; 260], &mut h32) == 0;
        if found {
            unsafe { os2::DosFreeModule(h32) };
        }
        found && h32 == h
    };
    Ok(DoubleValue(h as f64 + if is32 { 4294967296.0 } else { 0.0 }))
});

// find(handle, name or ordinal): an address, 0 if there is none.
native!(find, cx, args, {
    let h = int(args.get(0).get(), b'p')? as u32;
    let v = args.get(1).get();
    let mut p: *mut c_void = ptr::null_mut();
    let rc = if v.is_number() {
        unsafe { os2::DosQueryProcAddr(h, v.to_number() as u32, ptr::null(), (&raw mut p).cast()) }
    } else {
        let name = CString::new(arg(cx, &args, 1)?).unwrap_or_default();
        unsafe { os2::DosQueryProcAddr(h, 0, name.as_ptr().cast(), (&raw mut p).cast()) }
    };
    Ok(DoubleValue(if rc == 0 { p as u32 as f64 } else { 0.0 }))
});

// ---- Values ----

/// A script's number as an integer of type `code`: what is too large or no
/// integer is an error, not cut off.
fn int(v: Value, code: u8) -> Result<u64, String> {
    let (bits, signed, name) = match code {
        b'b' => (8, true, "an 8-bit integer"),
        b'B' => (8, false, "an unsigned 8-bit integer"),
        b'h' => (16, true, "a 16-bit integer"),
        b'H' => (16, false, "an unsigned 16-bit integer"),
        b'i' => (32, true, "a 32-bit integer"),
        b'I' => (32, false, "an unsigned 32-bit integer"),
        b'q' => (64, true, "a 64-bit integer"),
        b'Q' => (64, false, "an unsigned 64-bit integer"),
        _ => (64, false, "an address"),
    };
    let _ = signed;
    // Both ways of writing a bit pattern are fine: -1 and 0xffffffff.
    let (min, max) = (-(1i128 << (bits - 1)), (1i128 << bits) - 1);
    let n = if v.is_int32() {
        v.to_int32() as i128
    } else if v.is_boolean() {
        v.to_boolean() as i128
    } else if v.is_double() && v.to_double().fract() == 0.0 {
        v.to_double() as i128
    } else if v.is_bigint() {
        let (s, u) = unsafe { (jsapi::ToBigInt64(v.to_bigint()), jsapi::ToBigUint64(v.to_bigint())) };
        // (Only the low 64 bits: larger ones are not noticed.)
        if s < 0 && bits == 64 && !signed { u as i128 } else { s as i128 }
    } else if code == b'p' && v.is_null() {
        0
    } else {
        return Err(format!("is not {name}"));
    };
    if n < min || n > max {
        return Err(format!("{n} is not {name}"));
    }
    Ok(n as u64)
}

/// An integer, address... of C's as a script's value.
fn value(cx: Cx, code: u8, r: u64) -> Result<Value, String> {
    Ok(match code {
        b'v' => UndefinedValue(),
        b'b' => DoubleValue(r as i8 as f64),
        b'B' => DoubleValue(r as u8 as f64),
        b'h' => DoubleValue(r as i16 as f64),
        b'H' => DoubleValue(r as u16 as f64),
        b'i' => mozjs::jsval::Int32Value(r as i32),
        b'I' => UInt32Value(r as u32),
        b'f' => DoubleValue(canon(f32::from_bits(r as u32) as f64)),
        b'd' => DoubleValue(canon(f64::from_bits(r))),
        b's' if r == 0 => NullValue(),
        b's' => unsafe { StringValue(&*string(cx, &read_text(r as usize, usize::MAX))) },
        b'p' if r < 1 << 53 => DoubleValue(r as f64),
        _ => {
            let b = unsafe { if code == b'q' { jsapi::BigIntFromInt64(cx, r as i64) } else { jsapi::BigIntFromUint64(cx, r) } };
            if b.is_null() {
                return Err(String::new());
            }
            BigIntValue(unsafe { &*b })
        }
    })
}

fn canon(d: f64) -> f64 {
    if d.is_nan() { f64::NAN } else { d }
}

// ---- Calls ----

/// Memory for the time of a call.
struct Temp(Vec<*mut u8>);

impl Temp {
    fn new(&mut self, n: usize) -> Result<*mut u8, String> {
        let p = low_memalign(16, n.max(1));
        if p.is_null() {
            return Err("out of memory".into());
        }
        self.0.push(p);
        Ok(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        self.0.iter().for_each(|&p| unsafe { low_free(p) });
    }
}

/// A buffer that was copied for a call: (argument, the copy, length).
type Copied = (u32, *mut u8, usize);

/// What to pass for a pointer argument.
fn pointer(cx: Cx, args: &CallArgs, i: u32, temp: &mut Temp, back: &mut Vec<Copied>) -> Result<u64, String> {
    let v = args.get(i).get();
    if v.is_string() {
        let s = text(cx, unsafe { Handle::from_raw(args.get(i)) }).ok_or_else(String::new)?;
        if s.contains('\0') {
            return Err("a string with a NUL in it".into());
        }
        let b = codepage::encode(&s, codepage::current());
        let p = temp.new(b.len() + 1)?;
        unsafe {
            ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
            *p.add(b.len()) = 0;
        }
        return Ok(p as u64);
    }
    if !v.is_object() {
        return int(v, b'p');
    }
    if let Some((p, n)) = bytes_of(v.to_object()) {
        if stays(p) {
            return Ok(p as u64);
        }
        let low = temp.new(n)?;
        unsafe { ptr::copy_nonoverlapping(p, low, n) };
        back.push((i, low, n));
        return Ok(low as u64);
    }
    rooted!(in(cx) let o = v.to_object());
    rooted!(in(cx) let mut a = UndefinedValue());
    if !unsafe { jsapi::JS_GetProperty(cx, o.handle().into(), c"address".as_ptr(), a.handle_mut().into()) } {
        return Err(String::new());
    }
    if a.get().is_undefined() {
        return Err("is an object without an address".into());
    }
    int(a.get(), b'p')
}

fn float(v: Value) -> Result<f64, String> {
    if v.is_number() { Ok(v.to_number()) } else { Err("is not a number".into()) }
}

/// `address` of a function, its signature, then its arguments.
fn do_call(cx: Cx, args: &CallArgs, bits32: bool) -> Result<Value, String> {
    let target = int(args.get(0).get(), b'p')?;
    if target == 0 {
        return Err("a call to address 0".into());
    }
    let sig = arg(cx, args, 1)?.into_bytes();
    let (ret, params) = sig.split_first().ok_or("no signature")?;
    let given = args.argc_.saturating_sub(2) as usize;
    if given != params.len() {
        return Err(format!("{} arguments expected, not {given}", params.len()));
    }
    let mut temp = Temp(Vec::new());
    let mut back = Vec::new();
    let (mut ints, mut floats, mut stack) = (Vec::new(), Vec::new(), Vec::new());
    let mut words: Vec<u32> = Vec::new();
    for (n, &code) in params.iter().enumerate() {
        let i = n as u32 + 2;
        let v = args.get(i).get();
        let r = match code {
            b'p' | b's' => pointer(cx, args, i, &mut temp, &mut back),
            b'f' => float(v).map(|d| (d as f32).to_bits() as u64),
            b'd' => float(v).map(f64::to_bits),
            _ => int(v, code),
        };
        let r = r.map_err(|e| if e.is_empty() { e } else { format!("argument {}: {e}", n + 1) })?;
        if bits32 {
            if matches!(code, b'p' | b's') && r >> 32 != 0 && r as i64 as i32 as i64 != r as i64 {
                return Err(format!("argument {}: an address above 4 GB for a 32-bit function", n + 1));
            }
            words.push(r as u32);
            if matches!(code, b'q' | b'Q' | b'd') {
                words.push((r >> 32) as u32);
            }
        } else if matches!(code, b'f' | b'd') {
            if floats.len() < 8 { floats.push(r) } else { stack.push(r) }
        } else if ints.len() < 6 {
            ints.push(r);
        } else {
            stack.push(r);
        }
    }
    let r = if bits32 {
        if matches!(ret, b'f' | b'd' | b'q' | b'Q') {
            return Err("a 32-bit function's result can only be of 32 bits".into());
        }
        call32(target as u32, &words) as u64
    } else {
        ints.resize(6, 0);
        floats.resize(8, 0);
        let mut xmm = 0u64;
        let rax = unsafe { js_call64(target, ints.as_ptr(), floats.as_ptr(), stack.as_ptr(), stack.len(), &mut xmm) };
        if matches!(ret, b'f' | b'd') { xmm } else { rax }
    };
    for (i, low, n) in back {
        let v = args.get(i).get();
        if let Some((p, now)) = if v.is_object() { bytes_of(v.to_object()) } else { None } {
            unsafe { ptr::copy_nonoverlapping(low, p, n.min(now)) };
        }
    }
    // (An error without an exception ends the script.)
    if Engine::current().is_none_or(|e| e.stopping()) {
        return Err(String::new());
    }
    if let Some(e) = Engine::current()
        && e.has_late.replace(false)
    {
        rooted!(in(cx) let late = e.late.get());
        e.late.set(UndefinedValue());
        unsafe { jsapi::JS_SetPendingException(cx, late.handle().into(), jsapi::ExceptionStackBehavior::Capture) };
        return Err(String::new());
    }
    value(cx, *ret, r)
}

native!(call64, cx, args, { do_call(cx, &args, false) });
native!(call_32, cx, args, { do_call(cx, &args, true) });

// js_call64(target, ints[6], floats[8], stack, n, &xmm0): a call in the System
// V convention, as rs2's 64-bit DLLs have it.
//
// js_call32(target, args, n): the same as the 64-bit PMWIN's rs2_call32
// (userland64/pmwin, which explains it): a 32-bit function, _System.
//
// js_entry64, js_entry32: where the stubs of scripts' functions go, with the
// function's number in EAX, from 64-bit and 32-bit code.
std::arch::global_asm!(
    ".globl js_call64",
    "js_call64:",
    "    push rbp",
    "    mov rbp, rsp",
    "    push rbx",
    "    push r12",
    "    mov r11, rdi",
    "    mov rbx, r9",
    "    mov rax, rsi",
    "    mov r10, rcx",
    "    lea rcx, [r8 * 8 + 15]",
    "    and rcx, -16",
    "    sub rsp, rcx",
    "    xor ecx, ecx",
    "1:  cmp rcx, r8",
    "    jae 2f",
    "    mov r12, [r10 + rcx * 8]",
    "    mov [rsp + rcx * 8], r12",
    "    inc rcx",
    "    jmp 1b",
    "2:  movsd xmm0, [rdx]",
    "    movsd xmm1, [rdx + 8]",
    "    movsd xmm2, [rdx + 16]",
    "    movsd xmm3, [rdx + 24]",
    "    movsd xmm4, [rdx + 32]",
    "    movsd xmm5, [rdx + 40]",
    "    movsd xmm6, [rdx + 48]",
    "    movsd xmm7, [rdx + 56]",
    "    mov rdi, [rax]",
    "    mov rsi, [rax + 8]",
    "    mov rdx, [rax + 16]",
    "    mov rcx, [rax + 24]",
    "    mov r8, [rax + 32]",
    "    mov r9, [rax + 40]",
    "    mov eax, 8",
    "    call r11",
    "    movsd [rbx], xmm0",
    "    lea rsp, [rbp - 16]",
    "    pop r12",
    "    pop rbx",
    "    pop rbp",
    "    ret",
    "",
    ".globl js_call32",
    "js_call32:",
    "    mov eax, fs",
    "    push rax",
    "    push rax",
    "    cmp ax, 0x150b",
    "    je 5f",
    "    mov rcx, [rip + {fs64}]",
    "    test rcx, rcx",
    "    jz 8f",
    "    mov [rcx], eax",
    "8:  mov eax, 0x150b",
    "    mov fs, eax",
    "5:",
    "    push rbp",
    "    push rbx",
    "    push r12",
    "    push r13",
    "    push r14",
    "    push r15",
    "    mov rbp, rsp",
    "    lea rax, [rip + 3f]",
    "    mov [rbp - 8], eax",
    "    mov word ptr [rbp - 4], 0x6b",
    "    lea rbx, [rbp - 8]",
    "    lea rax, [rdx * 4]",
    "    mov rcx, rbp",
    "    sub rcx, rax",
    "    sub rcx, 32",
    "    and rcx, -16",
    "    xor eax, eax",
    "1:  cmp rax, rdx",
    "    jae 2f",
    "    mov r8d, [rsi + rax * 4]",
    "    mov [rcx + rax * 4], r8d",
    "    inc rax",
    "    jmp 1b",
    "2:  lea rax, [rip + 4f]",
    "    mov [rcx - 4], eax",
    "    mov qword ptr [rcx - 12], 0x5b",
    "    mov eax, edi",
    "    mov [rcx - 20], rax",
    "    lea rsp, [rcx - 20]",
    "    cld",
    "    retfq",
    "4:  .byte 0xff, 0x2b",
    "3:  mov ebp, ebp",
    "    mov rsp, rbp",
    "    mov eax, eax",
    "    pop r15",
    "    pop r14",
    "    pop r13",
    "    pop r12",
    "    pop rbx",
    "    pop rbp",
    "    pop rcx",
    "    pop rcx",
    "    cmp cx, 0x150b",
    "    je 6f",
    "    mov fs, ecx",
    "6:  ret",
    "",
    ".globl js_entry64",
    "js_entry64:",
    "    push rbp",
    "    mov rbp, rsp",
    "    sub rsp, 112",
    "    mov [rsp], rdi",
    "    mov [rsp + 8], rsi",
    "    mov [rsp + 16], rdx",
    "    mov [rsp + 24], rcx",
    "    mov [rsp + 32], r8",
    "    mov [rsp + 40], r9",
    "    movsd [rsp + 48], xmm0",
    "    movsd [rsp + 56], xmm1",
    "    movsd [rsp + 64], xmm2",
    "    movsd [rsp + 72], xmm3",
    "    movsd [rsp + 80], xmm4",
    "    movsd [rsp + 88], xmm5",
    "    movsd [rsp + 96], xmm6",
    "    movsd [rsp + 104], xmm7",
    "    mov edi, eax",
    "    mov rsi, rsp",
    "    lea rdx, [rsp + 48]",
    "    lea rcx, [rbp + 16]",
    "    cld",
    "    call {callback}",
    "    movq xmm0, rax",
    "    leave",
    "    ret",
    "",
    ".globl js_entry32",
    "js_entry32:",
    "    mov esp, esp",
    "    push rbx",
    "    push rbp",
    "    push rsi",
    "    push rdi",
    "    mov rbp, rsp",
    "    and rsp, -16",
    "    mov edi, eax",
    "    lea rsi, [rbp + 36]",
    "    mov r10, [rip + {fs64}]",
    "    test r10, r10",
    "    jz 7f",
    "    mov r10d, [r10]",
    "    test r10d, r10d",
    "    jz 7f",
    "    mov fs, r10d",
    "7:  cld",
    "    call {callback32}",
    "    mov rsp, rbp",
    "    mov ecx, 0x150b",
    "    mov fs, ecx",
    "    pop rdi",
    "    pop rsi",
    "    pop rbp",
    "    pop rbx",
    "    sub rsp, 16",
    "    lea rcx, [rip + js_ret32]",
    "    mov [rsp], rcx",
    "    mov qword ptr [rsp + 8], 0x5b",
    "    retfq",
    ".globl js_ret32",
    "js_ret32:",
    "    .byte 0xc3",
    fs64 = sym FS64,
    callback = sym callback64,
    callback32 = sym callback32,
);

unsafe extern "C" {
    fn js_call64(target: u64, ints: *const u64, floats: *const u64, stack: *const u64, n: usize, xmm0: *mut u64) -> u64;
    fn js_call32(target: u32, args: *const u32, n: usize) -> u32;
    static js_entry64: u8;
    static js_entry32: u8;
}

/// Where each thread keeps its FS selector while 32-bit code runs.
static FS64: AtomicU64 = AtomicU64::new(0);

fn call32(target: u32, args: &[u32]) -> u32 {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut p: *mut u32 = ptr::null_mut();
        unsafe { os2::DosAllocThreadLocalMemory(1, (&raw mut p).cast()) };
        FS64.store(p as u64, Ordering::Release);
    });
    unsafe { js_call32(target, args.as_ptr(), args.len()) }
}

// ---- Callbacks ----

struct Callback {
    engine: *const Engine,
    function: Box<Heap<Value>>,
    sig: Vec<u8>,
    bits32: bool,
}

struct Table {
    list: Vec<Option<Box<Callback>>>,
    /// Pages of stubs: PER_PAGE of them each, after an address for the
    /// jumps of the 32-bit ones.
    pages: Vec<usize>,
}

unsafe impl Send for Table {}

static CALLBACKS: Mutex<Table> = Mutex::new(Table { list: Vec::new(), pages: Vec::new() });
const STUB: usize = 16;
const PER_PAGE: usize = 4096 / STUB - 1;

/// The stub of function `i`.
fn stub(t: &mut Table, i: usize, bits32: bool) -> Result<usize, String> {
    while t.pages.len() <= i / PER_PAGE {
        let mut p: *mut u8 = ptr::null_mut();
        let rc = unsafe { os2::DosAllocMem((&raw mut p).cast(), 4096, os2::PAG_READ | os2::PAG_WRITE | os2::PAG_EXECUTE | os2::PAG_COMMIT) };
        if rc != 0 {
            return Err(format!("no memory for functions: error {rc}"));
        }
        unsafe {
            (p as *mut u64).write_unaligned(&raw const js_entry64 as u64);
            (p.add(8) as *mut u32).write_unaligned(&raw const js_entry32 as u32);
            (p.add(12) as *mut u16).write_unaligned(0x6b);
        }
        t.pages.push(p as usize);
    }
    let page = t.pages[i / PER_PAGE];
    let at = page + (i % PER_PAGE + 1) * STUB;
    // mov eax, i; then jmp far dword ptr [page + 8] in 32-bit code,
    // jmp qword ptr [rip + to the page] in 64-bit code.
    let mut code = [0xccu8; STUB];
    code[0] = 0xb8;
    code[1..5].copy_from_slice(&(i as u32).to_le_bytes());
    code[5] = 0xff;
    code[6] = if bits32 { 0x2d } else { 0x25 };
    let to = if bits32 { (page + 8) as u32 } else { (page as i64 - (at + 11) as i64) as i32 as u32 };
    code[7..11].copy_from_slice(&to.to_le_bytes());
    unsafe { ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, STUB) };
    Ok(at)
}

// callback(function, signature, for 32-bit code): its address.
native!(callback, cx, args, {
    let e = Engine::current().ok_or("no engine")?;
    let f = args.get(0).get();
    if !f.is_object() || !unsafe { jsapi::IsCallable(f.to_object()) } {
        return Err("not a function".into());
    }
    let sig = arg(cx, &args, 1)?.into_bytes();
    let bits32 = args.get(2).get().is_boolean() && args.get(2).get().to_boolean();
    let mut t = CALLBACKS.lock().unwrap();
    let i = t.list.iter().position(Option::is_none).unwrap_or(t.list.len());
    let at = stub(&mut t, i, bits32)?;
    let c = Some(Box::new(Callback { engine: e, function: Heap::boxed(f), sig, bits32 }));
    if i == t.list.len() { t.list.push(c) } else { t.list[i] = c }
    Ok(DoubleValue(at as f64))
});

// release(address): the function is not called any more.
native!(release, _cx, args, {
    let at = int(args.get(0).get(), b'p')? as usize;
    let mut t = CALLBACKS.lock().unwrap();
    let i = t.pages.iter().position(|&p| (p + STUB..p + 4096).contains(&at)).map(|n| n * PER_PAGE + (at % 4096) / STUB - 1);
    if let Some(c) = i.and_then(|i| t.list.get_mut(i)) {
        *c = None;
    }
    Ok(UndefinedValue())
});

/// The engine ends: its functions go.
pub fn forget(e: &Engine) {
    for c in CALLBACKS.lock().unwrap().list.iter_mut() {
        if c.as_ref().is_some_and(|c| ptr::eq(c.engine, e)) {
            *c = None;
        }
    }
}

pub unsafe fn trace(e: &Engine, trc: *mut JSTracer) {
    for c in CALLBACKS.lock().unwrap().list.iter().flatten() {
        if ptr::eq(c.engine, e) {
            unsafe { c.function.trace(trc) };
        }
    }
}

unsafe extern "C" fn callback64(i: u32, ints: *const u64, floats: *const u64, stack: *const u64) -> u64 {
    let (mut ni, mut nf, mut ns) = (0, 0, 0);
    enter(i, |code| unsafe {
        if matches!(code, b'f' | b'd') && nf < 8 {
            nf += 1;
            *floats.add(nf - 1)
        } else if !matches!(code, b'f' | b'd') && ni < 6 {
            ni += 1;
            *ints.add(ni - 1)
        } else {
            ns += 1;
            *stack.add(ns - 1)
        }
    })
}

unsafe extern "C" fn callback32(i: u32, mut args: *const u32) -> u64 {
    enter(i, |code| unsafe {
        let mut v = *args as u64;
        args = args.add(1);
        if matches!(code, b'd' | b'q' | b'Q') {
            v |= (*args as u64) << 32;
            args = args.add(1);
        }
        v
    })
}

/// A DLL calls a script's function; `next` gets the arguments. What it
/// throws is thrown on when the DLL's own function returns.
fn enter(i: u32, next: impl FnMut(u8) -> u64) -> u64 {
    let mut next = next;
    let (engine, sig, f) = {
        let t = CALLBACKS.lock().unwrap();
        let Some(Some(c)) = t.list.get(i as usize) else { return 0 };
        let _ = c.bits32;
        (c.engine, c.sig.clone(), c.function.get())
    };
    let Some(e) = Engine::current().filter(|e| ptr::eq(*e, engine)) else {
        eprintln!("JSENGINE: a DLL called a script's function from another thread");
        return 0;
    };
    if e.stopping() {
        return 0;
    }
    let mut result = 0;
    let mut depth = 0;
    e.run(|cx| {
        depth = e.callbacks.get();
        e.callbacks.set(depth + 1);
        rooted!(in(cx) let f = f);
        let r = (|| -> Result<u64, String> {
            rooted!(in(cx) let mut list = Vec::<Value>::new());
            for &code in &sig[1..] {
                let v = value(cx, code, next(code))?;
                list.push(v);
            }
            rooted!(in(cx) let mut v = UndefinedValue());
            call(cx, ptr::null_mut(), f.handle(), &list, v.handle_mut()).map_err(|_| String::new())?;
            let v = v.get();
            Ok(match sig[0] {
                _ if v.is_undefined() => 0,
                b'v' => 0,
                b'f' => (float(v)? as f32).to_bits() as u64,
                b'd' => float(v)?.to_bits(),
                b'p' | b's' if v.is_object() => {
                    rooted!(in(cx) let o = v.to_object());
                    rooted!(in(cx) let mut a = UndefinedValue());
                    let ok = unsafe { jsapi::JS_GetProperty(cx, o.handle().into(), c"address".as_ptr(), a.handle_mut().into()) };
                    if !ok {
                        return Err(String::new());
                    }
                    int(a.get(), b'p').map_err(|e| format!("the result {e}"))?
                }
                b's' => int(v, b'p').map_err(|e| format!("the result {e}"))?,
                code => int(v, code).map_err(|e| format!("the result {e}"))?,
            })
        })();
        match r {
            Ok(r) => result = r,
            Err(text) => {
                if !text.is_empty() {
                    throw(cx, &text);
                }
            }
        }
        // Promises go on when the outermost function is done.
        if depth == 0 && !unsafe { jsapi::JS_IsExceptionPending(cx) } {
            let _ = e.jobs(cx);
        }
        if unsafe { jsapi::JS_IsExceptionPending(cx) } {
            rooted!(in(cx) let mut v = UndefinedValue());
            unsafe {
                jsapi::JS_GetPendingException(cx, v.handle_mut().into());
                jsapi::JS_ClearPendingException(cx);
            }
            if !e.has_late.replace(true) {
                e.late.set(v.get());
            }
        }
        Ok(())
    });
    e.callbacks.set(depth);
    result
}

// turn(): jobs and due timers; milliseconds to the next timer, or -1.
native!(turn, cx, _args, {
    let e = Engine::current().ok_or("no engine")?;
    Ok(mozjs::jsval::Int32Value(e.turn(cx).map_err(|_| String::new())?))
});

pub fn natives(cx: Cx) -> *mut JSObject {
    rooted!(in(cx) let o = unsafe { jsapi::JS_NewPlainObject(cx) });
    if o.is_null()
        || !functions(cx, o.handle().into(), &[
            (c"alloc", Some(alloc)),
            (c"view", Some(view)),
            (c"address", Some(address)),
            (c"string", Some(read_string)),
            (c"encode", Some(encode)),
            (c"load", Some(load)),
            (c"find", Some(find)),
            (c"call", Some(call64)),
            (c"call32", Some(call_32)),
            (c"callback", Some(callback)),
            (c"release", Some(release)),
            (c"turn", Some(turn)),
        ])
    {
        return ptr::null_mut();
    }
    o.get()
}
