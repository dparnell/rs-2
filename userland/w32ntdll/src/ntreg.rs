//! NTDLL's registry calls (Chromium's chrome_elf makes them itself), by
//! ADVAPI32's: keys go by the names of the object manager,
//! `\Registry\Machine\...` and `\Registry\User\SID\...`. And what else
//! Chromium takes from NTDLL: the loader's lock, objects' names, the last
//! status.

use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

use crate::ntfile::status;
use crate::rtl::Counted;
use crate::security::lookup;

const STATUS_SUCCESS: u32 = 0;
const STATUS_BUFFER_OVERFLOW: u32 = 0x8000_0005;
const STATUS_INVALID_INFO_CLASS: u32 = 0xc000_0003;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xc000_0004;
const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_ACCESS_DENIED: u32 = 0xc000_0022;
const STATUS_BUFFER_TOO_SMALL: u32 = 0xc000_0023;
const STATUS_OBJECT_NAME_NOT_FOUND: u32 = 0xc000_0034;
const STATUS_PROCEDURE_NOT_FOUND: u32 = 0xc000_007a;
const STATUS_NO_MEMORY: u32 = 0xc000_0017;

/// The user's SID as text (userland/w32adv/src/security.rs has the same).
const USER: &str = "S-1-5-21-1-1-1-1000";

/// An ADVAPI32 registry function: its error as a status.
macro_rules! reg {
    ($name:literal, ($($a:ident: $t:ty),*)) => {{
        static SLOT: AtomicUsize = AtomicUsize::new(0);
        let f = lookup(&SLOT, b"W32ADV\0", concat!($name, "\0").as_bytes());
        if f == 0 {
            STATUS_PROCEDURE_NOT_FOUND
        } else {
            let f: unsafe extern "stdcall" fn($($t),*) -> u32 = unsafe { core::mem::transmute(f) };
            match unsafe { f($($a),*) } {
                0 => STATUS_SUCCESS,
                2 | 3 => STATUS_OBJECT_NAME_NOT_FOUND,
                5 => STATUS_ACCESS_DENIED,
                6 => STATUS_INVALID_HANDLE,
                234 => STATUS_BUFFER_OVERFLOW,
                _ => STATUS_INVALID_PARAMETER,
            }
        }
    }};
}

/// Keys opened here: NtClose closes them as keys.
static KEYS: [AtomicU32; 64] = [const { AtomicU32::new(0) }; 64];

/// NtClose of a key.
pub fn close(h: u32) -> Option<u32> {
    let k = KEYS.iter().find(|k| h != 0 && k.load(Relaxed) == h)?;
    k.store(0, Relaxed);
    Some(reg!("RegCloseKey", (h: u32)))
}

/// The predefined key and the path under it (with its NUL) that an
/// OBJECT_ATTRIBUTES names.
unsafe fn place(attrs: *const usize) -> Option<(u32, alloc::vec::Vec<u16>)> {
    // Length, root, name.
    let (root, name) = unsafe { (attrs.add(1).read() as u32, attrs.add(2).read() as *const Counted) };
    if name.is_null() {
        return None;
    }
    let n = unsafe { (*name).wide() };
    if root != 0 {
        return Some((root, n));
    }
    let after = |p: &str| {
        let len = p.len();
        let same = n.len() > len && p.bytes().zip(&n).all(|(a, &b)| b < 128 && a.eq_ignore_ascii_case(&(b as u8)));
        match (same, n.get(len)) {
            (true, Some(0)) => Some(n[len..].to_vec()),
            (true, Some(&c)) if c == b'\\' as u16 => Some(n[len + 1..].to_vec()),
            _ => None,
        }
    };
    if let Some(p) = after("\\Registry\\Machine") {
        return Some((0x8000_0002, p));
    }
    if let Some(p) = after(&alloc::format!("\\Registry\\User\\{USER}")) {
        return Some((0x8000_0001, p));
    }
    after("\\Registry\\User").map(|p| (0x8000_0003, p))
}

fn opened(h: *mut usize, key: usize, s: u32) -> u32 {
    if s == STATUS_SUCCESS {
        if let Some(k) = KEYS.iter().find(|k| k.compare_exchange(0, key as u32, Relaxed, Relaxed).is_ok()) {
            k.store(key as u32, Relaxed);
        }
        unsafe { *h = key };
    }
    s
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenKeyEx(h: *mut usize, access: u32, attrs: *const usize, _options: u32) -> u32 {
    let Some((root, path)) = (unsafe { place(attrs) }) else { return STATUS_OBJECT_NAME_NOT_FOUND };
    let (mut key, zero) = (0usize, 0u32);
    let (path, out) = (path.as_ptr() as usize, &raw mut key as usize);
    let s = reg!("RegOpenKeyExW", (root: u32, path: usize, zero: u32, access: u32, out: usize));
    opened(h, key, s)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenKey(h: *mut usize, access: u32, attrs: *const usize) -> u32 {
    unsafe { NtOpenKeyEx(h, access, attrs, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateKey(h: *mut usize, access: u32, attrs: *const usize, _title: u32, _class: usize, options: u32, disposition: usize) -> u32 {
    let Some((root, path)) = (unsafe { place(attrs) }) else { return STATUS_OBJECT_NAME_NOT_FOUND };
    let (mut key, zero, none, sa) = (0usize, 0u32, 0usize, 0usize);
    let (path, out) = (path.as_ptr() as usize, &raw mut key as usize);
    let s = reg!("RegCreateKeyExW", (root: u32, path: usize, zero: u32, none: usize, options: u32, access: u32, sa: usize, out: usize, disposition: usize));
    opened(h, key, s)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtDeleteKey(h: u32) -> u32 {
    let empty = 0u16;
    let name = &raw const empty as usize;
    reg!("RegDeleteKeyW", (h: u32, name: usize))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetValueKey(h: u32, name: *const Counted, _title: u32, ty: u32, data: usize, n: u32) -> u32 {
    let name = if name.is_null() { alloc::vec![0] } else { unsafe { (*name).wide() } };
    let (name, zero) = (name.as_ptr() as usize, 0u32);
    reg!("RegSetValueExW", (h: u32, name: usize, zero: u32, ty: u32, data: usize, n: u32))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtDeleteValueKey(h: u32, name: *const Counted) -> u32 {
    let name = if name.is_null() { alloc::vec![0] } else { unsafe { (*name).wide() } };
    let name = name.as_ptr() as usize;
    reg!("RegDeleteValueW", (h: u32, name: usize))
}

/// NtQueryValueKey: KeyValueBasicInformation (0), KeyValueFullInformation
/// (1) and KeyValuePartialInformation (2).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryValueKey(h: u32, name: *const Counted, class: u32, buf: *mut u8, len: u32, need: *mut u32) -> u32 {
    let mut w = if name.is_null() { alloc::vec![0] } else { unsafe { (*name).wide() } };
    let (mut ty, mut n) = (0u32, 0u32);
    let (nm, zero, null) = (w.as_ptr() as usize, 0usize, 0usize);
    let (t, c) = (&raw mut ty as usize, &raw mut n as usize);
    let s = reg!("RegQueryValueExW", (h: u32, nm: usize, zero: usize, t: usize, null: usize, c: usize));
    if s != STATUS_SUCCESS && s != STATUS_BUFFER_OVERFLOW {
        return s;
    }
    let mut data = alloc::vec![0u8; n as usize];
    let d = data.as_mut_ptr() as usize;
    let s = reg!("RegQueryValueExW", (h: u32, nm: usize, zero: usize, t: usize, d: usize, c: usize));
    if s != STATUS_SUCCESS {
        return s;
    }
    data.truncate(n as usize);
    w.pop();
    let text: alloc::vec::Vec<u8> = w.iter().flat_map(|c| c.to_le_bytes()).collect();
    let mut o: alloc::vec::Vec<u8> = alloc::vec![0; 4]; // the title index
    let mut put = |v: usize| o.extend_from_slice(&(v as u32).to_le_bytes());
    put(ty as usize);
    let head = match class {
        0 => {
            put(text.len());
            o.extend_from_slice(&text);
            12
        }
        1 => {
            let at = (20 + text.len()).next_multiple_of(4);
            put(at);
            put(data.len());
            put(text.len());
            o.extend_from_slice(&text);
            o.resize(at, 0);
            o.extend_from_slice(&data);
            20
        }
        2 => {
            put(data.len());
            o.extend_from_slice(&data);
            12
        }
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    unsafe {
        if !need.is_null() {
            *need = o.len() as u32;
        }
        let k = o.len().min(len as usize);
        if k < head {
            return STATUS_BUFFER_TOO_SMALL;
        }
        core::ptr::copy_nonoverlapping(o.as_ptr(), buf, k);
        if k < o.len() { STATUS_BUFFER_OVERFLOW } else { STATUS_SUCCESS }
    }
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.HeapAlloc"]
    fn HeapAlloc(heap: usize, flags: u32, n: usize) -> usize;
    #[link_name = "W32KERN.HeapFree"]
    fn HeapFree(heap: usize, flags: u32, p: usize) -> i32;
    #[link_name = "W32KERN.GetProcessHeap"]
    fn GetProcessHeap() -> usize;
}

/// The name of the user's key, for RtlFreeUnicodeString to free.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlFormatCurrentUserKeyPath(s: *mut Counted) -> u32 {
    let v: alloc::vec::Vec<u16> = alloc::format!("\\REGISTRY\\USER\\{USER}\0").encode_utf16().collect();
    let p = unsafe { HeapAlloc(GetProcessHeap(), 0, v.len() * 2) };
    if p == 0 {
        return STATUS_NO_MEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(v.as_ptr(), p as *mut u16, v.len());
        crate::rtl::RtlInitUnicodeString(s, p as *const u16);
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlFreeUnicodeString(s: *mut Counted) {
    unsafe {
        let p = (*s).pointer();
        if p != 0 {
            HeapFree(GetProcessHeap(), 0, p);
        }
        crate::rtl::RtlInitUnicodeString(s, core::ptr::null());
    }
}

/// LdrLockLoaderLock: rs2's loader has no lock that a program could hold;
/// the cookie is what the caller hands back.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LdrLockLoaderLock(_flags: u32, state: *mut u32, cookie: *mut usize) -> u32 {
    unsafe {
        if !state.is_null() {
            *state = 1; // LDR_LOCK_LOADER_LOCK_DISPOSITION_LOCK_ACQUIRED
        }
        if !cookie.is_null() {
            *cookie = 1;
        }
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LdrUnlockLoaderLock(_flags: u32, cookie: usize) -> u32 {
    if cookie == 1 { STATUS_SUCCESS } else { STATUS_INVALID_PARAMETER }
}

/// The status of the last call that failed: from the last error.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlGetLastNtStatus() -> u32 {
    status()
}

/// NtQueryObject: the basic information (0) and the type's name (2).
/// Objects' names (1) are not known: none.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryObject(h: u32, class: u32, buf: *mut u8, len: u32, need: *mut u32) -> u32 {
    const HEAD: usize = 2 * size_of::<usize>();
    static SLOT: AtomicUsize = AtomicUsize::new(0);
    if class > 2 {
        return STATUS_INVALID_INFO_CLASS;
    }
    let f = lookup(&SLOT, b"W32KERN\0", b"Rs2W32HandleType\0");
    if f == 0 {
        return STATUS_PROCEDURE_NOT_FOUND;
    }
    let f: unsafe extern "stdcall" fn(u32) -> u32 = unsafe { core::mem::transmute(f) };
    let ty = match unsafe { f(h) } as usize {
        0 if KEYS.iter().any(|k| h != 0 && k.load(Relaxed) == h) => "Key",
        0 => return STATUS_INVALID_HANDLE,
        n => ["", "File", "Section", "Event", "Mutant", "Semaphore", "Process", "Thread", "IoCompletion"][n],
    };
    let name: &str = if class == 2 { ty } else { "" };
    let w: alloc::vec::Vec<u16> = name.encode_utf16().chain([0]).collect();
    // OBJECT_TYPE_INFORMATION is the name and 22 words of counts.
    let head = match class {
        0 => 56,
        1 => HEAD,
        _ => HEAD + 88,
    };
    let all = if class == 2 { head + w.len() * 2 } else { head };
    unsafe {
        if !need.is_null() {
            *need = all as u32;
        }
        if (len as usize) < all {
            return STATUS_INFO_LENGTH_MISMATCH;
        }
        core::ptr::write_bytes(buf, 0, all);
        if class == 0 {
            // The access granted, the handles and pointers to it. (A file's
            // must be right: Chromium stops itself rather than pass one it
            // may write to as one only to read.)
            static ACCESS: AtomicUsize = AtomicUsize::new(0);
            let f = lookup(&ACCESS, b"W32KERN\0", b"Rs2W32FileAccess\0");
            let file = match f {
                0 => 0,
                f => core::mem::transmute::<usize, unsafe extern "stdcall" fn(u32) -> u32>(f)(h),
            };
            let access = match ty {
                "File" if file != 0 => file,
                "Section" => 0x000f_001f,
                "Event" | "Semaphore" | "IoCompletion" => 0x001f_0003,
                "Mutant" => 0x001f_0001,
                "Process" | "Thread" => 0x001f_ffff,
                "Key" => 0x000f_003f,
                _ => 0x001f_01ff,
            };
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let n = match lookup(&COUNT, b"W32KERN\0", b"Rs2W32HandleCount\0") {
                0 => 1,
                f => core::mem::transmute::<usize, unsafe extern "stdcall" fn(u32) -> u32>(f)(h),
            };
            (buf as *mut [u32; 4]).write_unaligned([0, access, n, n]);
        } else if class == 2 {
            let at = buf.add(head) as *mut u16;
            core::ptr::copy_nonoverlapping(w.as_ptr(), at, w.len());
            crate::rtl::RtlInitUnicodeString(buf as *mut Counted, at);
        }
    }
    STATUS_SUCCESS
}

/// NtQuerySection: SectionBasicInformation (0) is the base (none), SEC_*
/// and the size.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQuerySection(h: u32, class: u32, buf: *mut u8, len: usize, need: *mut usize) -> u32 {
    const W: usize = size_of::<usize>();
    static SLOT: AtomicUsize = AtomicUsize::new(0);
    match class {
        0 => {}
        1 => return 0xc000_0049, // STATUS_SECTION_NOT_IMAGE
        _ => return STATUS_INVALID_INFO_CLASS,
    }
    let all = 2 * W + 8;
    if len < all {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let f = lookup(&SLOT, b"W32KERN\0", b"Rs2W32QuerySection\0");
    if f == 0 {
        return STATUS_PROCEDURE_NOT_FOUND;
    }
    let f: unsafe extern "stdcall" fn(u32, *mut [u32; 2]) -> i32 = unsafe { core::mem::transmute(f) };
    let mut v = [0u32; 2];
    unsafe {
        if f(h, &mut v) == 0 {
            return STATUS_INVALID_HANDLE;
        }
        core::ptr::write_bytes(buf, 0, all);
        *buf.add(W).cast::<u32>() = v[1];
        *buf.add(2 * W).cast::<u32>() = v[0];
        if !need.is_null() {
            *need = all;
        }
    }
    STATUS_SUCCESS
}

/// NtQuerySemaphore: SemaphoreBasicInformation (0) is the count and the
/// most there can be (boost::interprocess asks before each wait).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQuerySemaphore(h: u32, class: u32, buf: *mut [i32; 2], len: u32, need: *mut u32) -> u32 {
    static SLOT: AtomicUsize = AtomicUsize::new(0);
    if class != 0 {
        return STATUS_INVALID_INFO_CLASS;
    }
    if len != 8 {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let f = lookup(&SLOT, b"W32KERN\0", b"Rs2W32QuerySemaphore\0");
    if f == 0 {
        return STATUS_PROCEDURE_NOT_FOUND;
    }
    let f: unsafe extern "stdcall" fn(u32, *mut [i32; 2]) -> i32 = unsafe { core::mem::transmute(f) };
    let mut v = [0i32; 2];
    unsafe {
        if f(h, &mut v) == 0 {
            return STATUS_INVALID_HANDLE;
        }
        buf.write_unaligned(v);
        if !need.is_null() {
            *need = 8;
        }
    }
    STATUS_SUCCESS
}

/// The timer's resolution in 100 ns: the coarsest, the finest and what it
/// is (1 ms, always).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryTimerResolution(min: *mut u32, max: *mut u32, cur: *mut u32) -> u32 {
    unsafe {
        *min = 156_250;
        *max = 10_000;
        *cur = 10_000;
    }
    STATUS_SUCCESS
}
