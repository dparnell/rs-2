//! The runtime's parts that differ on x64: setjmp and longjmp, and Visual
//! C++'s exceptions, which are table-based there.
//!
//! # C++ exceptions
//!
//! A throw is the SEH exception 0xE06D7363 with four parameters: the magic
//! number, the object, its `_ThrowInfo` and the image the offsets in that
//! are of (all of the compiler's tables have 32-bit offsets for pointers).
//! `__CxxFrameHandler3` is the language handler in `.xdata` of every
//! function with `try` blocks or objects to destroy; its data is the offset
//! of the `FuncInfo`: the unwind map, the try blocks with their catch
//! handlers, and a table from code address to state.
//!
//! Catch blocks and destructor calls are functions of their own
//! ("funclets", with `.pdata` and the same `FuncInfo`), called with the
//! frame of the function they belong to in RDX. A catch funclet returns the
//! address the function goes on at. It runs while the frames of the throw
//! are still on the stack (the object may be in one of them): the unwind to
//! the catching frame is a "consolidation" (STATUS_UNWIND_CONSOLIDATE),
//! which calls `call_catch` at its end.
//!
//! So while a catch block runs, the function's own frame is still there
//! with its old address, inside the `try`. `ACTIVE` knows the catch blocks
//! running in each thread: such a frame's state is the one around the try.

use crate::k;
use alloc::vec::Vec;
use core::arch::naked_asm;
use core::ffi::c_void;

const CXX_CODE: u32 = 0xE06D_7363;
const CXX_MAGIC: u32 = 0x1993_0520;
/// The magic from which a FuncInfo has flags.
const MAGIC_FLAGS: u32 = 0x1993_0522;
const NONCONTINUABLE: u32 = 1;
const UNWINDING: u32 = 0x66;
const TARGET_UNWIND: u32 = 0x20;
const CONTINUE_SEARCH: i32 = 1;
const STATUS_LONGJUMP: u32 = 0x8000_0026;
const STATUS_UNWIND_CONSOLIDATE: u32 = 0x8000_0029;

#[repr(C)]
#[derive(Clone, Copy)]
struct Record {
    code: u32,
    flags: u32,
    record: *mut Record,
    address: usize,
    nparams: u32,
    info: [usize; 15],
}

/// DISPATCHER_CONTEXT.
#[repr(C)]
struct Dispatcher {
    pc: usize,
    base: usize,
    /// RUNTIME_FUNCTION: begin, end, unwind data.
    function: *const [u32; 3],
    frame: usize,
    target_ip: usize,
    context: *mut c_void,
    handler: usize,
    data: *const u32,
    history: *mut c_void,
    scope: u32,
}

/// CONTEXT, of which only the size matters here.
#[repr(C, align(16))]
struct Context([u8; 0x4d0]);

unsafe extern "stdcall" {
    #[link_name = "W32NTDLL.RtlUnwindEx"]
    fn RtlUnwindEx(target: usize, ip: usize, rec: *mut Record, value: usize, cx: *mut Context, history: *mut c_void);
    #[link_name = "W32KERN.RaiseException"]
    fn RaiseException(code: u32, flags: u32, n: u32, args: *const usize);
}

// ---- setjmp ----
//
// _JUMP_BUFFER: Frame, Rbx, Rsp, Rbp, Rsi, Rdi, R12 to R15, Rip, MxCsr and
// FpCsr, then XMM6 to XMM15 (at 0x60). The compiler passes the frame in
// RDX; 0 in the buffer: longjmp does not unwind.

macro_rules! setjmp {
    ($name:ident) => {
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        pub unsafe extern "C" fn $name(_buf: *mut c_void, _frame: usize) -> i32 {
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
    };
}

setjmp!(_setjmp);
setjmp!(_setjmpex);
setjmp!(setjmp);
setjmp!(__intrinsic_setjmp);
setjmp!(__intrinsic_setjmpex);

/// Back to where the buffer was made, without unwinding.
#[unsafe(naked)]
unsafe extern "C" fn jump(_buf: *const c_void, _value: i32) -> ! {
    naked_asm!(
        "mov eax, edx",
        "mov rbx, [rcx + 0x08]",
        "mov rbp, [rcx + 0x18]",
        "mov rsi, [rcx + 0x20]",
        "mov rdi, [rcx + 0x28]",
        "mov r12, [rcx + 0x30]",
        "mov r13, [rcx + 0x38]",
        "mov r14, [rcx + 0x40]",
        "mov r15, [rcx + 0x48]",
        "ldmxcsr [rcx + 0x58]",
        "fnclex",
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

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn longjmp(buf: *const usize, value: i32) -> ! {
    let value = if value == 0 { 1 } else { value };
    unsafe {
        if *buf != 0 {
            let mut rec = Record { code: STATUS_LONGJUMP, flags: 0, record: core::ptr::null_mut(), address: 0, nparams: 1, info: [0; 15] };
            rec.info[0] = buf as usize;
            let mut cx = Context([0; 0x4d0]);
            RtlUnwindEx(*buf, *buf.add(10), &mut rec, value as usize, &mut cx, core::ptr::null_mut());
        }
        jump(buf as *const c_void, value)
    }
}

/// wcslen: in assembly, as the compiler makes a call to it of a loop that
/// does its work.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn wcslen(_s: *const u16) -> usize {
    naked_asm!("xor eax, eax", "2:", "cmp word ptr [rcx + 2*rax], 0", "je 3f", "inc rax", "jmp 2b", "3:", "ret")
}

// ---- The compiler's tables ----

unsafe fn rd(a: usize) -> u32 {
    unsafe { (a as *const u32).read_unaligned() }
}

unsafe fn rdi(a: usize) -> i32 {
    unsafe { rd(a) as i32 }
}

/// A function's FuncInfo in the image at `base`.
#[derive(Clone, Copy)]
struct Func {
    base: usize,
    at: usize,
}

/// A try block: the states inside it, and up to `catch_high` those of its
/// catch blocks.
#[derive(Clone, Copy)]
struct Try {
    low: i32,
    high: i32,
    catch_high: i32,
    n: u32,
    handlers: usize,
}

/// A catch handler.
#[derive(Clone, Copy)]
struct Handler {
    adjectives: u32,
    /// The type's descriptor (0: `catch (...)`).
    ty: usize,
    /// Where the caught object goes in the frame.
    object: i32,
    funclet: u32,
    /// Where the funclet's frame has its function's.
    frame: u32,
}

const BY_REFERENCE: u32 = 8;

impl Func {
    unsafe fn new(base: usize, data: *const u32) -> Option<Func> {
        let f = Func { base, at: base + unsafe { data.read() } as usize };
        let magic = unsafe { rd(f.at) } & 0x1fff_ffff;
        (CXX_MAGIC..=CXX_MAGIC + 2).contains(&magic).then_some(f)
    }

    fn field(&self, i: usize) -> u32 {
        unsafe { rd(self.at + i * 4) }
    }

    fn max_state(&self) -> i32 {
        self.field(1) as i32
    }

    /// Compiled with /EHs: `catch (...)` does not take SEH exceptions.
    fn only_cxx(&self) -> bool {
        self.field(0) & 0x1fff_ffff >= MAGIC_FLAGS && self.field(9) & 1 != 0
    }

    /// The state around `state`, and the funclet that undoes it.
    fn outer(&self, state: i32) -> (i32, u32) {
        let e = self.base + self.field(2) as usize + state as usize * 8;
        unsafe { (rdi(e), rd(e + 4)) }
    }

    fn tries(&self) -> impl Iterator<Item = Try> + '_ {
        let map = self.base + self.field(4) as usize;
        (0..self.field(3) as usize).map(move |i| {
            let t = map + i * 20;
            unsafe { Try { low: rdi(t), high: rdi(t + 4), catch_high: rdi(t + 8), n: rd(t + 12), handlers: self.base + rd(t + 16) as usize } }
        })
    }

    fn handlers(&self, t: &Try) -> impl Iterator<Item = Handler> + use<> {
        let (at, base) = (t.handlers, self.base);
        (0..t.n as usize).map(move |i| {
            let h = at + i * 20;
            unsafe {
                let ty = rd(h + 4) as usize;
                Handler { adjectives: rd(h), ty: if ty == 0 { 0 } else { base + ty }, object: rdi(h + 8), funclet: rd(h + 12), frame: rd(h + 16) }
            }
        })
    }

    /// The state the code at `pc` is in.
    fn state_at(&self, pc: usize) -> i32 {
        let map = self.base + self.field(6) as usize;
        let rva = (pc - self.base) as u32;
        let mut state = -1;
        for i in 0..self.field(5) as usize {
            if rd32(map + i * 8) > rva {
                break;
            }
            state = rd32(map + i * 8 + 4) as i32;
        }
        state
    }
}

fn rd32(a: usize) -> u32 {
    unsafe { rd(a) }
}

/// The types a thrown object is caught as.
fn catchables(info: usize, base: usize) -> impl Iterator<Item = usize> {
    let arr = if info == 0 { 0 } else { base + rd32(info + 12) as usize };
    let n = if arr == 0 { 0 } else { rd32(arr).min(64) as usize };
    (0..n).map(move |i| base + rd32(arr + 4 + 4 * i) as usize)
}

/// A type descriptor's name (".?AVfoo@@").
fn type_name(td: usize) -> &'static [u8] {
    unsafe { crate::cstr((td + 16) as *const u8) }
}

/// The object as the base a catchable type names (its PMD).
unsafe fn adjust(obj: usize, ct: usize) -> usize {
    unsafe {
        let (mdisp, pdisp, vdisp) = (rdi(ct + 8) as isize, rdi(ct + 12) as isize, rdi(ct + 16) as isize);
        let mut p = obj;
        if pdisp >= 0 {
            let q = obj.wrapping_add_signed(pdisp);
            let vbtable = *(q as *const usize);
            p = q.wrapping_add_signed(rdi(vbtable.wrapping_add_signed(vdisp)) as isize);
        }
        p.wrapping_add_signed(mdisp)
    }
}

// ---- The exceptions being handled ----

/// A catch block that runs.
#[derive(Clone, Copy)]
struct Active {
    tid: u32,
    /// The frame that caught it: its address, and the state around the try.
    frame: usize,
    state: i32,
    /// The exception (obj 0: not a C++ one).
    obj: usize,
    info: usize,
    base: usize,
}

static ACTIVE: crate::Global<Vec<Active>> = crate::Global::new(Vec::new());

fn sp() -> usize {
    let v: usize;
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) v, options(nomem, nostack)) };
    v
}

/// This thread's innermost catch block for which `f` holds. (Those whose
/// frame is no longer on the stack are gone, however that came.)
fn active(f: impl Fn(&Active) -> bool) -> Option<Active> {
    let (tid, sp) = (unsafe { k::GetCurrentThreadId() }, sp());
    ACTIVE.with(|v| {
        v.retain(|a| a.tid != tid || a.frame >= sp);
        v.iter().rev().find(|a| a.tid == tid && f(a)).copied()
    })
}

/// The catch block `f` picks is left: its exception object goes, unless
/// `keep` is the same one or an outer catch block has it too.
unsafe fn leave(f: impl Fn(&Active) -> bool, keep: usize) -> bool {
    let tid = unsafe { k::GetCurrentThreadId() };
    let gone = ACTIVE.with(|v| {
        let i = v.iter().rposition(|a| a.tid == tid && f(a))?;
        let a = v.remove(i);
        Some((a, v.iter().any(|b| b.tid == tid && b.obj == a.obj)))
    });
    let Some((a, shared)) = gone else { return false };
    if a.obj != 0 && a.obj != keep && !shared && a.info != 0 {
        let del = rd32(a.info + 4);
        if del != 0 {
            crate::call(a.base + del as usize, a.obj, 0, 0, 0);
        }
    }
    true
}

/// `throw` and, with both null, `throw;`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn _CxxThrowException(obj: usize, info: usize) {
    unsafe extern "stdcall" {
        #[link_name = "W32NTDLL.Rs2W32ModuleOfAddress"]
        fn Rs2W32ModuleOfAddress(a: usize) -> u32;
    }
    let args = if obj == 0 && info == 0 {
        match active(|_| true) {
            Some(a) => [CXX_MAGIC as usize, a.obj, a.info, a.base],
            None => crate::start::abort(),
        }
    } else {
        [CXX_MAGIC as usize, obj, info, unsafe { Rs2W32ModuleOfAddress(info) } as usize]
    };
    unsafe { RaiseException(CXX_CODE, NONCONTINUABLE, 4, args.as_ptr()) };
}

// ---- The handler ----

/// What a frame with C++ tables is, when the handler is asked about it.
struct Frame {
    func: Func,
    /// The frame unwinding knows.
    own: usize,
    /// The function's, which its funclets work on: another than `own` for
    /// a catch block's.
    function: usize,
    state: i32,
    /// The try the catch block belongs to.
    catch_of: Option<Try>,
}

unsafe fn frame_of(func: Func, frame: usize, d: &Dispatcher) -> Frame {
    let begin = unsafe { (*d.function)[0] };
    let mut catch_of = None;
    let mut function = frame;
    for t in func.tries() {
        if let Some(h) = func.handlers(&t).find(|h| h.funclet == begin) {
            function = unsafe { *((frame + h.frame as usize) as *const usize) };
            catch_of = Some(t);
        }
    }
    let state = match active(|a| a.frame == frame) {
        Some(a) => a.state,
        None => func.state_at(d.pc),
    };
    Frame { func, own: frame, function, state, catch_of }
}

impl Frame {
    /// Whether `state` is one of this function's or catch block's own (not
    /// of the function around the catch block).
    fn inside(&self, state: i32) -> bool {
        state >= 0 && state < self.func.max_state() && self.catch_of.is_none_or(|t| state > t.high && state <= t.catch_high)
    }

    /// Undo states out to (not including) `to`.
    unsafe fn unwind(&self, to: i32) {
        let mut state = self.state;
        while self.inside(state) && state > to {
            let (next, action) = self.func.outer(state);
            if action != 0 {
                crate::call(self.func.base + action as usize, 0, self.function, 0, 0);
            }
            state = next;
        }
    }
}

/// The catchable type handler `h` takes; None: it does not. (Some(0) for
/// `catch (...)`.)
fn matches(h: &Handler, info: usize, base: usize) -> Option<usize> {
    if h.ty == 0 || type_name(h.ty).is_empty() {
        return Some(0);
    }
    catchables(info, base).find(|&ct| {
        let td = base + rd32(ct + 4) as usize;
        let props = rd32(ct);
        (td == h.ty || type_name(td) == type_name(h.ty))
            // Only by reference; const and volatile are not dropped.
            && (props & 2 == 0 || h.adjectives & BY_REFERENCE != 0)
            && (rd32(info) & 1 == 0 || h.adjectives & 1 != 0)
            && (rd32(info) & 2 == 0 || h.adjectives & 2 != 0)
    })
}

/// Put the thrown object where the catch block takes it.
unsafe fn copy_object(h: &Handler, ct: usize, obj: usize, base: usize, frame: usize) {
    if h.object == 0 || ct == 0 {
        return;
    }
    let to = frame.wrapping_add_signed(h.object as isize);
    unsafe {
        let (props, size, copy) = (rd(ct), rd(ct + 20) as usize, rd(ct + 24));
        if h.adjectives & BY_REFERENCE != 0 {
            *(to as *mut usize) = adjust(obj, ct);
        } else if props & 1 != 0 {
            core::ptr::copy_nonoverlapping(obj as *const u8, to as *mut u8, size);
            let p = to as *mut usize;
            if size == size_of::<usize>() && *p != 0 {
                *p = adjust(*p, ct);
            }
        } else if copy == 0 {
            core::ptr::copy_nonoverlapping(adjust(obj, ct) as *const u8, to as *mut u8, size);
        } else {
            // (A class with virtual bases takes a second argument, 1.)
            crate::call(base + copy as usize, to, adjust(obj, ct), (props & 4 != 0) as usize, 0);
        }
    }
}

/// `__CxxFrameHandler3`: the handler of functions Visual C++ compiled.
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn __CxxFrameHandler3(rec: *mut Record, frame: usize, _cx: *mut c_void, d: *mut Dispatcher) -> i32 {
    unsafe {
        let (r, d) = (&*rec, &*d);
        let Some(func) = Func::new(d.base, d.data) else { return CONTINUE_SEARCH };
        let f = frame_of(func, frame, d);
        if r.flags & UNWINDING != 0 {
            let caught = r.code == STATUS_UNWIND_CONSOLIDATE && r.nparams == 15 && r.info[0] == call_catch as *const () as usize;
            // The catch block this function was in is left for good.
            while leave(|a| a.frame == frame, if caught { r.info[4] } else { 0 }) {}
            let to = if r.flags & TARGET_UNWIND == 0 {
                -1
            } else if caught {
                r.info[3] as i32
            } else if r.code == STATUS_LONGJUMP {
                func.state_at(d.target_ip)
            } else {
                -1
            };
            f.unwind(to);
            return CONTINUE_SEARCH;
        }
        let cxx = r.code == CXX_CODE && r.nparams == 4 && (CXX_MAGIC as usize..=CXX_MAGIC as usize + 2).contains(&r.info[0]);
        if !cxx && func.only_cxx() {
            return CONTINUE_SEARCH;
        }
        let (obj, info, base) = if cxx { (r.info[1], r.info[2], r.info[3]) } else { (0, 0, 0) };
        // (Inner try blocks come first.)
        for t in func.tries() {
            if f.state < t.low || f.state > t.high || !f.inside(t.low) {
                continue;
            }
            for h in func.handlers(&t) {
                let Some(ct) = matches(&h, info, base) else { continue };
                copy_object(&h, ct, obj, base, f.function);
                let mut rec = Record { code: STATUS_UNWIND_CONSOLIDATE, flags: NONCONTINUABLE, record: rec, address: d.pc, nparams: 15, info: [0; 15] };
                let (outside, _) = func.outer(t.low);
                rec.info[..9].copy_from_slice(&[
                    call_catch as *const () as usize,
                    f.function,
                    func.base + h.funclet as usize,
                    t.low as usize,
                    obj,
                    info,
                    base,
                    f.own,
                    outside as usize,
                ]);
                let mut cx = Context([0; 0x4d0]);
                RtlUnwindEx(frame, d.pc, &mut rec, 0, &mut cx, core::ptr::null_mut());
            }
        }
        CONTINUE_SEARCH
    }
}

/// The end of the unwind to a catching frame: the catch block runs, then
/// the exception's object goes. Where the function goes on.
unsafe extern "C-unwind" fn call_catch(rec: *const Record) -> usize {
    unsafe {
        let i = (*rec).info;
        let a = Active { tid: k::GetCurrentThreadId(), frame: i[7], state: i[8] as i32, obj: i[4], info: i[5], base: i[6] };
        ACTIVE.with(|v| v.push(a));
        let funclet: unsafe extern "C-unwind" fn(usize, usize) -> usize = core::mem::transmute(i[2]);
        let on = funclet(i[2], i[1]);
        leave(|b| b.frame == a.frame, 0);
        on
    }
}

/// Older names of the same handler.
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn __CxxFrameHandler(rec: *mut Record, frame: usize, cx: *mut c_void, d: *mut Dispatcher) -> i32 {
    unsafe { __CxxFrameHandler3(rec, frame, cx, d) }
}

#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn __CxxFrameHandler2(rec: *mut Record, frame: usize, cx: *mut c_void, d: *mut Dispatcher) -> i32 {
    unsafe { __CxxFrameHandler3(rec, frame, cx, d) }
}

/// The handler of Visual C++ 2019's own, compressed tables (/d2FH4): they
/// are not read, so such a function catches nothing and its objects are
/// not destroyed when an exception passes. (Python's DLL has one.)
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn __CxxFrameHandler4(_rec: *mut Record, _frame: usize, _cx: *mut c_void, _d: *mut Dispatcher) -> i32 {
    CONTINUE_SEARCH
}

/// `__current_exception()`: where the address of the exception's record
/// would be; here the object's place, null without one.
#[unsafe(no_mangle)]
pub extern "C" fn __current_exception() -> *mut usize {
    static NONE: crate::Global<[usize; 1]> = crate::Global::new([0]);
    NONE.with(|n| n.as_mut_ptr())
}

// ---- exception, bad_cast, bad_alloc, type_info (exports64.extra) ----
//
// An exception: its vtable, the message, whether it owns that.

#[repr(C)]
pub struct Exception {
    vtable: *const [usize; 2],
    data: crate::vc14::ExceptionData,
}

#[repr(transparent)]
struct Vtable([*const (); 2]);
unsafe impl Sync for Vtable {}

macro_rules! class {
    ($vtable:ident, $what:ident, $text:literal, $new:ident, $new_str:ident, $copy:ident) => {
        #[unsafe(no_mangle)]
        static $vtable: Vtable = Vtable([rs2_exception_sdd as *const (), $what as *const ()]);

        unsafe extern "C" fn $what(e: *const Exception) -> *const u8 {
            let p = unsafe { (*e).data.what };
            if p.is_null() { concat!($text, "\0").as_ptr() } else { p }
        }

        #[unsafe(no_mangle)]
        unsafe extern "C" fn $new(e: *mut Exception) -> *mut Exception {
            unsafe { e.write(Exception { vtable: (&raw const $vtable).cast(), data: crate::vc14::ExceptionData { what: core::ptr::null(), owned: false } }) };
            e
        }

        /// (const char *const &)
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $new_str(e: *mut Exception, s: *const *const u8) -> *mut Exception {
            unsafe {
                $new(e);
                crate::vc14::__std_exception_copy(&crate::vc14::ExceptionData { what: *s, owned: true }, &mut (*e).data);
            }
            e
        }

        #[unsafe(no_mangle)]
        unsafe extern "C" fn $copy(e: *mut Exception, from: *const Exception) -> *mut Exception {
            unsafe {
                $new(e);
                crate::vc14::__std_exception_copy(&(*from).data, &mut (*e).data);
            }
            e
        }
    };
}

class!(rs2_exception_vtable, exception_what, "Unknown exception", rs2_exception_new, rs2_exception_new_str, rs2_exception_copy);
class!(rs2_bad_cast_vtable, bad_cast_what, "bad cast", rs2_bad_cast_new0, rs2_bad_cast_new_ref, rs2_bad_cast_copy);
class!(rs2_bad_alloc_vtable, bad_alloc_what, "bad allocation", rs2_bad_alloc_new0, rs2_bad_alloc_new_ref, rs2_bad_alloc_copy);

/// (const char *)
#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_bad_cast_new(e: *mut Exception, s: *const u8) -> *mut Exception {
    unsafe { rs2_bad_cast_new_ref(e, &s) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_bad_alloc_new(e: *mut Exception, s: *const u8) -> *mut Exception {
    unsafe { rs2_bad_alloc_new_ref(e, &s) }
}

/// (const char *const &, int): the message is not copied.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_exception_new_noalloc(e: *mut Exception, s: *const *const u8, _: i32) -> *mut Exception {
    unsafe {
        rs2_exception_new(e);
        (*e).data.what = *s;
    }
    e
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_exception_del(e: *mut Exception) {
    unsafe { crate::vc14::__std_exception_destroy(&mut (*e).data) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_exception_what(e: *const Exception) -> *const u8 {
    unsafe { exception_what(e) }
}

/// The scalar deleting destructor.
unsafe extern "C" fn rs2_exception_sdd(e: *mut Exception, flags: u32) -> *mut Exception {
    unsafe { rs2_exception_del(e) };
    if flags & 1 != 0 {
        crate::mem::free(e.cast());
    }
    e
}

#[unsafe(no_mangle)]
extern "C" fn rs2_type_info_del(_t: usize) {}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs2_type_info_ne(a: usize, b: usize) -> i32 {
    unsafe { (crate::rtti::rs2_rtti_eq(a, b) == 0) as i32 }
}

#[unsafe(no_mangle)]
extern "C" fn rs2_type_info_raw(t: usize) -> usize {
    t + 16
}

#[unsafe(no_mangle)]
extern "C" fn rs2_terminate() -> ! {
    crate::start::abort()
}

#[unsafe(no_mangle)]
extern "C" fn rs2_lockit_new(l: usize) -> usize {
    crate::vc8::rs2_lockit_enter();
    l
}

#[unsafe(no_mangle)]
extern "C" fn rs2_lockit_del(_l: usize) {
    crate::vc8::rs2_lockit_leave();
}
