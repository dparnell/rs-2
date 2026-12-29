//! Visual C++'s run-time type information: `dynamic_cast`
//! (`__RTDynamicCast`), `typeid` (`__RTtypeid`), `dynamic_cast<void *>`
//! (`__RTCastToVoid`) and `type_info`'s members.
//!
//! The compiler's tables (on x64 their pointers are offsets in the image): an object's vtable has, just
//! before its first entry, its complete object locator (signature,
//! offset of this vtable in the complete object, constructor
//! displacement offset, the complete class's type descriptor, its class
//! hierarchy descriptor). The hierarchy descriptor (signature,
//! attributes, number of bases, the base array) lists the class itself
//! first, then every base class: type descriptor, number of contained
//! bases, where it is (PMD: member displacement, vbtable displacement,
//! displacement in the vbtable), attributes. A type descriptor is a
//! `type_info`: its vtable, a cache for its undecorated name, its
//! decorated name (`.?AVFoo@@`).
//!
//! A cast to a target the object does not have gives NULL; for a
//! reference (where C++ throws `bad_cast`) the program ends, as the C++
//! library's other throws do here.

use alloc::string::String;
use alloc::vec::Vec;

#[repr(C)]
struct Locator {
    signature: u32,
    offset: i32,
    cd_offset: i32,
    /// The tables' pointers are 32 bits: addresses, or on x64 offsets in
    /// the image (`at`).
    type_desc: u32,
    hierarchy: u32,
    /// x64: this locator's own offset in the image.
    #[cfg(target_arch = "x86_64")]
    own: u32,
}

impl Locator {
    /// The address a table's pointer means (null stays null).
    fn at(&self, p: u32) -> usize {
        #[cfg(target_arch = "x86_64")]
        let base = self as *const Locator as usize - self.own as usize;
        #[cfg(target_arch = "x86")]
        let base = 0;
        if p == 0 { 0 } else { base + p as usize }
    }
}

#[repr(C)]
struct Hierarchy {
    signature: u32,
    attributes: u32,
    count: u32,
    bases: u32,
}

#[repr(C)]
struct Base {
    type_desc: u32,
    contained: u32,
    mdisp: i32,
    pdisp: i32,
    vdisp: i32,
    attributes: u32,
}

/// BCD_NOTVISIBLE: a private or protected base.
const NOT_VISIBLE: u32 = 1;

/// The complete object and its locator, from a pointer to an object's
/// vtable pointer.
unsafe fn complete(p: *const u8) -> Option<(*const u8, &'static Locator)> {
    if p.is_null() {
        return None;
    }
    unsafe {
        let vtable = *(p as *const *const usize);
        if vtable.is_null() {
            return None;
        }
        let loc = *vtable.sub(1) as *const Locator;
        if loc.is_null() {
            return None;
        }
        let loc = &*loc;
        let mut obj = p.offset(-(loc.offset as isize));
        if loc.cd_offset != 0 {
            obj = obj.offset(-(*(p.offset(-(loc.cd_offset as isize)) as *const i32) as isize));
        }
        Some((obj, loc))
    }
}

/// Where a base is in the object (PMDtoOffset).
unsafe fn base_offset(obj: *const u8, b: &Base) -> isize {
    let mut off = 0isize;
    if b.pdisp >= 0 {
        unsafe {
            let vbtable = *(obj.offset(b.pdisp as isize) as *const *const u8);
            off = b.pdisp as isize + *(vbtable.offset(b.vdisp as isize) as *const i32) as isize;
        }
    }
    off + b.mdisp as isize
}

/// A type descriptor's decorated name.
unsafe fn raw(t: usize) -> &'static [u8] {
    if t == 0 {
        return b"";
    }
    let p = (t + 2 * size_of::<usize>()) as *const u8;
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

/// Two type descriptors for the same type (DLLs each have their own).
unsafe fn same(a: usize, b: usize) -> bool {
    a == b || (a != 0 && b != 0 && unsafe { raw(a) == raw(b) })
}

fn bad(what: &[u8]) -> ! {
    let z = crate::z(what);
    unsafe { crate::k::OutputDebugStringA(z.as_ptr()) };
    crate::start::abort()
}

/// `__RTDynamicCast(object, vfdelta, source type, target type, is
/// reference)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __RTDynamicCast(p: *const u8, _vfdelta: i32, _src: usize, dst: usize, is_ref: i32) -> *const u8 {
    let Some((obj, loc)) = (unsafe { complete(p) }) else {
        if !p.is_null() && is_ref != 0 {
            bad(b"w32crt: dynamic_cast: no RTTI data");
        }
        return core::ptr::null();
    };
    let h = loc.at(loc.hierarchy) as *const Hierarchy;
    if !h.is_null() {
        let h = unsafe { &*h };
        for i in 0..h.count as usize {
            let b = unsafe { &*(loc.at(*(loc.at(h.bases) as *const u32).add(i)) as *const Base) };
            if (i == 0 || b.attributes & NOT_VISIBLE == 0) && unsafe { same(loc.at(b.type_desc), dst) } {
                return unsafe { obj.offset(base_offset(obj, b)) };
            }
        }
    }
    if is_ref != 0 {
        bad(b"w32crt: dynamic_cast: bad cast");
    }
    core::ptr::null()
}

/// `__RTtypeid(object)`: its complete class's `type_info`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __RTtypeid(p: *const u8) -> usize {
    match unsafe { complete(p) } {
        Some((_, loc)) => loc.at(loc.type_desc),
        None => bad(b"w32crt: typeid: no object or no RTTI data"),
    }
}

/// `__RTCastToVoid(object)`: the complete object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __RTCastToVoid(p: *const u8) -> *const u8 {
    match unsafe { complete(p) } {
        Some((obj, _)) => obj,
        None if p.is_null() => core::ptr::null(),
        None => bad(b"w32crt: dynamic_cast<void *>: no RTTI data"),
    }
}

// ---- type_info's members (thiscall: the type_info in ECX) ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rs2_rtti_eq(a: usize, b: usize) -> i32 {
    unsafe { same(a, b) as i32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rs2_rtti_before(a: usize, b: usize) -> i32 {
    unsafe { (raw(a) < raw(b)) as i32 }
}

/// `type_info::name`: the undecorated name ("class Foo",
/// "struct ns::Bar"), made once and kept in the descriptor's spare word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rs2_rtti_name(a: usize) -> usize {
    let cache = (a + size_of::<usize>()) as *mut usize;
    unsafe {
        if *cache == 0 {
            let mut s = undecorate(raw(a)).into_bytes();
            s.push(0);
            *cache = s.leak().as_ptr() as usize;
        }
        *cache
    }
}

/// `.?AVFoo@ns@@` -> `class ns::Foo`; anything else as it is.
fn undecorate(d: &[u8]) -> String {
    let plain = || String::from_utf8_lossy(d).into_owned();
    let Some(rest) = d.strip_prefix(b".?A") else { return plain() };
    let (kind, rest) = match rest.first() {
        Some(b'V') => ("class ", &rest[1..]),
        Some(b'U') => ("struct ", &rest[1..]),
        Some(b'T') => ("union ", &rest[1..]),
        Some(b'W') if rest.len() > 1 => ("enum ", &rest[2..]),
        _ => return plain(),
    };
    let Some(body) = rest.strip_suffix(b"@@") else { return plain() };
    if body.iter().any(|&c| matches!(c, b'?' | b'$')) {
        return plain(); // templates, anonymous namespaces
    }
    let parts: Vec<&[u8]> = body.split(|&c| c == b'@').collect();
    let mut s = String::from(kind);
    for (i, p) in parts.iter().rev().enumerate() {
        if i > 0 {
            s.push_str("::");
        }
        s.push_str(&String::from_utf8_lossy(p));
    }
    s
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    // int type_info::operator==(const type_info &) const
    ".globl rs2_rtti_ti_eq",
    "rs2_rtti_ti_eq:",
    "push ebp",
    "mov ebp, esp",
    "and esp, -16",
    "sub esp, 16",
    "mov [esp], ecx",
    "mov eax, [ebp+8]",
    "mov [esp+4], eax",
    "call rs2_rtti_eq",
    "mov esp, ebp",
    "pop ebp",
    "ret 4",
    // int type_info::operator!=(const type_info &) const
    ".globl rs2_rtti_ti_ne",
    "rs2_rtti_ti_ne:",
    "push ebp",
    "mov ebp, esp",
    "and esp, -16",
    "sub esp, 16",
    "mov [esp], ecx",
    "mov eax, [ebp+8]",
    "mov [esp+4], eax",
    "call rs2_rtti_eq",
    "xor eax, 1",
    "mov esp, ebp",
    "pop ebp",
    "ret 4",
    // int type_info::before(const type_info &) const
    ".globl rs2_rtti_ti_before",
    "rs2_rtti_ti_before:",
    "push ebp",
    "mov ebp, esp",
    "and esp, -16",
    "sub esp, 16",
    "mov [esp], ecx",
    "mov eax, [ebp+8]",
    "mov [esp+4], eax",
    "call rs2_rtti_before",
    "mov esp, ebp",
    "pop ebp",
    "ret 4",
    // const char *type_info::raw_name() const
    ".globl rs2_rtti_ti_raw_name",
    "rs2_rtti_ti_raw_name:",
    "lea eax, [ecx+8]",
    "ret",
    // const char *type_info::name() const
    ".globl rs2_rtti_ti_name",
    "rs2_rtti_ti_name:",
    "push ebp",
    "mov ebp, esp",
    "and esp, -16",
    "sub esp, 16",
    "mov [esp], ecx",
    "call rs2_rtti_name",
    "mov esp, ebp",
    "pop ebp",
    "ret",
);

#[cfg(test)]
mod tests {
    use super::undecorate;

    #[test]
    fn names() {
        assert_eq!(undecorate(b".?AVFoo@@"), "class Foo");
        assert_eq!(undecorate(b".?AUBar@ns@@"), "struct ns::Bar");
        assert_eq!(undecorate(b".H"), ".H");
    }
}
