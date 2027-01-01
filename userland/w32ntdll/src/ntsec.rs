//! NTDLL's tokens, SIDs, ACLs, security descriptors, jobs, locks and
//! counted strings that the MSYS2 and Cygwin runtime uses. What needs the
//! system is ADVAPI32's or KERNEL32's, with an NTSTATUS.

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::ntfile::{done, status};
use crate::rtl::{Counted, RtlInitUnicodeString};
use crate::security::lookup;

const STATUS_SUCCESS: u32 = 0;
const STATUS_BUFFER_TOO_SMALL: u32 = 0xc000_0023;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_NO_MEMORY: u32 = 0xc000_0017;
const STATUS_OBJECT_NAME_NOT_FOUND: u32 = 0xc000_0034;
const STATUS_PROCEDURE_NOT_FOUND: u32 = 0xc000_007a;
const STATUS_NOT_SUPPORTED: u32 = 0xc000_00bb;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32KERN.GetProcessHeap"]
    fn GetProcessHeap() -> usize;
    #[link_name = "W32KERN.HeapAlloc"]
    fn HeapAlloc(h: usize, flags: u32, n: usize) -> usize;
}

/// Call `module`.`name`: STATUS_SUCCESS for TRUE, else the last error's.
macro_rules! win {
    ($module:literal, $name:literal, ($($a:expr => $t:ty),*)) => {{
        static SLOT: AtomicUsize = AtomicUsize::new(0);
        match lookup(&SLOT, concat!($module, "\0").as_bytes(), concat!($name, "\0").as_bytes()) {
            0 => STATUS_PROCEDURE_NOT_FOUND,
            f => {
                let f: unsafe extern "stdcall" fn($($t),*) -> i32 = unsafe { core::mem::transmute(f) };
                match unsafe { f($($a),*) } {
                    0 if unsafe { GetLastError() } == 122 => STATUS_BUFFER_TOO_SMALL,
                    0 => status(),
                    _ => STATUS_SUCCESS,
                }
            }
        }
    }};
}

// ---- Tokens ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtQueryInformationToken(token: u32, class: u32, buf: usize, len: u32, need: usize) -> u32 {
    win!("W32ADV", "GetTokenInformation", (token => u32, class => u32, buf => usize, len => u32, need => usize))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtSetInformationToken(token: u32, class: u32, buf: usize, len: u32) -> u32 {
    win!("W32ADV", "SetTokenInformation", (token => u32, class => u32, buf => usize, len => u32))
}

/// NtDuplicateToken(token, access, attributes, effective only, type, new).
#[unsafe(no_mangle)]
pub extern "stdcall" fn NtDuplicateToken(token: u32, access: u32, _attrs: usize, _only: u32, ty: u32, h: usize) -> u32 {
    win!("W32ADV", "DuplicateTokenEx", (token => u32, access => u32, 0 => usize, 2 => u32, ty => u32, h => usize))
}

/// NtPrivilegeCheck: every privilege is held.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtPrivilegeCheck(_token: u32, _set: usize, held: *mut u8) -> u32 {
    if !held.is_null() {
        unsafe { *held = 1 };
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtAllocateLocallyUniqueId(luid: usize) -> u32 {
    win!("W32ADV", "AllocateLocallyUniqueId", (luid => usize))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtQuerySecurityObject(h: u32, info: u32, sd: usize, len: u32, need: usize) -> u32 {
    win!("W32ADV", "GetKernelObjectSecurity", (h => u32, info => u32, sd => usize, len => u32, need => usize))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtSetSecurityObject(h: u32, info: u32, sd: usize) -> u32 {
    win!("W32ADV", "SetKernelObjectSecurity", (h => u32, info => u32, sd => usize))
}

// ---- Jobs ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateJobObject(h: *mut usize, _access: u32, _attrs: usize) -> u32 {
    static SLOT: AtomicUsize = AtomicUsize::new(0);
    let f = lookup(&SLOT, b"W32KERN\0", b"CreateJobObjectW\0");
    if f == 0 {
        return STATUS_PROCEDURE_NOT_FOUND;
    }
    let r = unsafe { core::mem::transmute::<usize, unsafe extern "stdcall" fn(usize, usize) -> usize>(f)(0, 0) };
    if r == 0 {
        return status();
    }
    unsafe { *h = r };
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtOpenJobObject(_h: usize, _access: u32, _attrs: usize) -> u32 {
    STATUS_OBJECT_NAME_NOT_FOUND
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtAssignProcessToJobObject(job: usize, process: usize) -> u32 {
    win!("W32KERN", "AssignProcessToJobObject", (job => usize, process => usize))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtQueryInformationJobObject(job: usize, class: u32, buf: usize, len: u32, need: usize) -> u32 {
    win!("W32KERN", "QueryInformationJobObject", (job => usize, class => u32, buf => usize, len => u32, need => usize))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtSetInformationJobObject(job: usize, class: u32, buf: usize, len: u32) -> u32 {
    win!("W32KERN", "SetInformationJobObject", (job => usize, class => u32, buf => usize, len => u32))
}

// ---- Files: locks, flushing, what there is not ----

/// An OVERLAPPED with only an offset.
fn at(offset: *const u64) -> [usize; 5] {
    let mut ov = [0usize; 5];
    if !offset.is_null() {
        unsafe { ov.as_mut_ptr().add(2).cast::<u64>().write_unaligned(offset.read_unaligned()) };
    }
    ov
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtLockFile(h: u32, _event: u32, _apc: usize, _cx: usize, iosb: *mut usize, offset: *const u64, length: *const u64, _key: u32, now: u32, alone: u32) -> u32 {
    let ov = at(offset);
    let n = unsafe { length.read_unaligned() };
    let flags = (now & 0xff != 0) as u32 | ((alone & 0xff != 0) as u32) << 1;
    let r = win!("W32KERN", "LockFileEx", (h => u32, flags => u32, 0 => u32, n as u32 => u32, (n >> 32) as u32 => u32, ov.as_ptr() => *const usize));
    // STATUS_LOCK_NOT_GRANTED
    unsafe { done(iosb, if r == 0xc000_0043 { 0xc000_0055 } else { r }, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtUnlockFile(h: u32, iosb: *mut usize, offset: *const u64, length: *const u64, _key: u32) -> u32 {
    let ov = at(offset);
    let n = unsafe { length.read_unaligned() };
    let r = win!("W32KERN", "UnlockFileEx", (h => u32, 0 => u32, n as u32 => u32, (n >> 32) as u32 => u32, ov.as_ptr() => *const usize));
    unsafe { done(iosb, r, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtFlushBuffersFile(h: u32, iosb: *mut usize) -> u32 {
    let r = win!("W32KERN", "FlushFileBuffers", (h => u32));
    unsafe { done(iosb, r, 0) }
}

/// No extended attributes (see NtSetEaFile), no quotas, no labels set.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryEaFile(_h: u32, iosb: *mut usize, _buf: usize, _len: u32, _one: u32, _list: usize, _list_len: u32, _index: usize, _restart: u32) -> u32 {
    unsafe { done(iosb, 0xc000_004f, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryQuotaInformationFile(_h: u32, iosb: *mut usize, _buf: usize, _len: u32, _one: u32, _list: usize, _list_len: u32, _start: usize, _restart: u32) -> u32 {
    unsafe { done(iosb, STATUS_NOT_SUPPORTED, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetQuotaInformationFile(_h: u32, iosb: *mut usize, _buf: usize, _len: u32) -> u32 {
    unsafe { done(iosb, STATUS_NOT_SUPPORTED, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetVolumeInformationFile(_h: u32, iosb: *mut usize, _buf: usize, _len: u32, _class: u32) -> u32 {
    unsafe { done(iosb, STATUS_NOT_SUPPORTED, 0) }
}

// ---- SIDs: revision, how many subauthorities, 6 bytes, those ----

unsafe fn sid_bytes<'a>(sid: *const u8) -> &'a [u8] {
    unsafe { core::slice::from_raw_parts(sid, 8 + 4 * *sid.add(1) as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInitializeSid(sid: *mut u8, authority: *const u8, count: u32) -> u32 {
    let count = count as u8;
    if count > 15 {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe {
        *sid = 1;
        *sid.add(1) = count;
        core::ptr::copy_nonoverlapping(authority, sid.add(2), 6);
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlIdentifierAuthoritySid(sid: usize) -> usize {
    sid + 2
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlSubAuthorityCountSid(sid: usize) -> usize {
    sid + 1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlSubAuthoritySid(sid: usize, i: u32) -> usize {
    sid + 8 + 4 * i as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlEqualSid(a: *const u8, b: *const u8) -> u8 {
    (unsafe { sid_bytes(a) == sid_bytes(b) }) as u8
}

/// All but the last subauthority.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlEqualPrefixSid(a: *const u8, b: *const u8) -> u8 {
    let (a, b) = unsafe { (sid_bytes(a), sid_bytes(b)) };
    let n = a.len().saturating_sub(4).max(8);
    (a.len() == b.len() && a[..n] == b[..n]) as u8
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlCopySid(room: u32, to: *mut u8, from: *const u8) -> u32 {
    let s = unsafe { sid_bytes(from) };
    if (room as usize) < s.len() {
        return STATUS_BUFFER_TOO_SMALL;
    }
    unsafe { core::ptr::copy(s.as_ptr(), to, s.len()) };
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlConvertSidToUnicodeString(out: *mut Counted, sid: *const u8, alloc: u32) -> u32 {
    let s = unsafe { sid_bytes(sid) };
    let auth = s[2..8].iter().fold(0u64, |n, &b| n << 8 | b as u64);
    let mut t = alloc::format!("S-{}-{auth}", s[0]);
    for x in s[8..].chunks(4) {
        t += &alloc::format!("-{}", u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    }
    unsafe { give(out, &t.encode_utf16().collect::<alloc::vec::Vec<_>>(), alloc) }
}

// ---- ACLs: revision, 0, size, count, 0; then ACEs: type, flags, size,
// access mask, SID ----

/// Where the ACL's entries end, if they are all inside it.
unsafe fn acl_end(acl: *const u8) -> Option<usize> {
    let half = |o: usize| unsafe { acl.add(o).cast::<u16>().read_unaligned() } as usize;
    let (size, count) = (half(2), half(4));
    let mut o = 8;
    for _ in 0..count {
        if o + 8 > size {
            return None;
        }
        o += half(o + 2).max(4);
    }
    (o <= size).then_some(o)
}

unsafe fn add_ace(acl: *mut u8, rev: u32, ty: u8, flags: u32, mask: u32, sid: *const u8) -> u32 {
    let s = unsafe { sid_bytes(sid) };
    let Some(o) = (unsafe { acl_end(acl) }) else { return 0xc000_0077 }; // STATUS_INVALID_ACL
    let n = 8 + s.len();
    unsafe {
        if o + n > acl.add(2).cast::<u16>().read_unaligned() as usize {
            return 0xc000_0099; // STATUS_ALLOTTED_SPACE_EXCEEDED
        }
        let p = acl.add(o);
        *p = ty;
        *p.add(1) = flags as u8;
        p.add(2).cast::<u16>().write_unaligned(n as u16);
        p.add(4).cast::<u32>().write_unaligned(mask);
        core::ptr::copy_nonoverlapping(s.as_ptr(), p.add(8), s.len());
        let c = acl.add(4).cast::<u16>();
        c.write_unaligned(c.read_unaligned() + 1);
        *acl = (*acl).max(rev as u8);
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlAddAccessAllowedAceEx(acl: *mut u8, rev: u32, flags: u32, mask: u32, sid: *const u8) -> u32 {
    unsafe { add_ace(acl, rev, 0, flags, mask, sid) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlAddAccessDeniedAceEx(acl: *mut u8, rev: u32, flags: u32, mask: u32, sid: *const u8) -> u32 {
    unsafe { add_ace(acl, rev, 1, flags, mask, sid) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlGetAce(acl: *const u8, i: u32, out: *mut usize) -> u32 {
    let half = |o: usize| unsafe { acl.add(o).cast::<u16>().read_unaligned() } as usize;
    if i as usize >= half(4) || unsafe { acl_end(acl) }.is_none() {
        return STATUS_INVALID_PARAMETER;
    }
    let o = (0..i).fold(8, |o, _| o + half(o + 2).max(4));
    unsafe { *out = acl as usize + o };
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlFirstFreeAce(acl: *const u8, out: *mut usize) -> u8 {
    let end = unsafe { acl_end(acl) };
    unsafe { *out = end.map_or(0, |o| acl as usize + o) };
    end.is_some() as u8
}

// ---- Security descriptors: revision, 0, control, then owner, group, SACL
// and DACL, as pointers or (SE_SELF_RELATIVE) as offsets ----

unsafe fn control(sd: *const u8) -> u16 {
    unsafe { sd.add(2).cast::<u16>().read_unaligned() }
}

unsafe fn part(sd: *const u8, i: usize) -> usize {
    unsafe {
        if control(sd) & 0x8000 != 0 {
            match sd.add(4 + 4 * i).cast::<u32>().read_unaligned() {
                0 => 0,
                o => sd as usize + o as usize,
            }
        } else {
            sd.add(size_of::<usize>() * (1 + i)).cast::<usize>().read_unaligned()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlGetControlSecurityDescriptor(sd: *const u8, ctl: *mut u16, rev: *mut u32) -> u32 {
    unsafe {
        *ctl = control(sd);
        *rev = *sd as u32;
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlSetControlSecurityDescriptor(sd: *mut u8, which: u32, bits: u32) -> u32 {
    unsafe {
        let c = control(sd);
        sd.add(2).cast::<u16>().write_unaligned(c & !(which as u16) | bits as u16 & which as u16);
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlGetOwnerSecurityDescriptor(sd: *const u8, sid: *mut usize, defaulted: *mut u8) -> u32 {
    unsafe {
        *sid = part(sd, 0);
        *defaulted = (control(sd) & 1) as u8;
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlGetGroupSecurityDescriptor(sd: *const u8, sid: *mut usize, defaulted: *mut u8) -> u32 {
    unsafe {
        *sid = part(sd, 1);
        *defaulted = (control(sd) >> 1 & 1) as u8;
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlGetDaclSecurityDescriptor(sd: *const u8, present: *mut u8, acl: *mut usize, defaulted: *mut u8) -> u32 {
    unsafe {
        let c = control(sd);
        *present = (c >> 2 & 1) as u8;
        if c & 4 != 0 {
            *acl = part(sd, 3);
            *defaulted = (c >> 3 & 1) as u8;
        }
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlAbsoluteToSelfRelativeSD(sd: usize, out: usize, len: usize) -> u32 {
    win!("W32ADV", "MakeSelfRelativeSD", (sd => usize, out => usize, len => usize))
}

// ---- Counted strings ----

/// Put `s` in a string: into memory of its own (`alloc`, to be freed with
/// RtlFreeUnicodeString), or what there is.
unsafe fn give(out: *mut Counted, s: &[u16], alloc: u32) -> u32 {
    let n = s.len() * 2;
    unsafe {
        if alloc & 0xff != 0 {
            let p = HeapAlloc(GetProcessHeap(), 0, n + 2) as *mut u16;
            if p.is_null() {
                return STATUS_NO_MEMORY;
            }
            core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
            p.add(s.len()).write(0);
            out.write(Counted::new(n, n + 2, p as usize));
            return STATUS_SUCCESS;
        }
        let o = &mut *out;
        if n > o.room() {
            return 0x8000_0005; // STATUS_BUFFER_OVERFLOW
        }
        let p = o.pointer() as *mut u16;
        core::ptr::copy(s.as_ptr(), p, s.len());
        if n + 2 <= o.room() {
            p.add(s.len()).write_unaligned(0);
        }
        out.write(Counted::new(n, o.room(), p as usize));
    }
    STATUS_SUCCESS
}

unsafe fn text(s: *const Counted) -> alloc::vec::Vec<u16> {
    if s.is_null() {
        return alloc::vec::Vec::new();
    }
    let mut v = unsafe { (*s).wide() };
    v.pop();
    v
}

fn one(c: u16, to: impl Fn(char) -> Option<char>) -> u16 {
    char::from_u32(c as u32).and_then(to).map_or(c, |u| if (u as u32) < 0x1_0000 { u as u16 } else { c })
}

fn up(c: u16) -> u16 {
    one(c, |c| {
        let mut u = c.to_uppercase();
        if u.len() == 1 { u.next() } else { None }
    })
}

fn low(c: u16) -> u16 {
    one(c, |c| {
        let mut u = c.to_lowercase();
        if u.len() == 1 { u.next() } else { None }
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlUpcaseUnicodeChar(c: u32) -> u16 {
    up(c as u16)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlUpcaseUnicodeString(to: *mut Counted, from: *const Counted, alloc: u32) -> u32 {
    unsafe { give(to, &text(from).into_iter().map(up).collect::<alloc::vec::Vec<_>>(), alloc) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlDowncaseUnicodeString(to: *mut Counted, from: *const Counted, alloc: u32) -> u32 {
    unsafe { give(to, &text(from).into_iter().map(low).collect::<alloc::vec::Vec<_>>(), alloc) }
}

/// RtlCopyUnicodeString: as much as there is room for.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlCopyUnicodeString(to: *mut Counted, from: *const Counted) {
    let t = unsafe { text(from) };
    let n = t.len().min(unsafe { (*to).room() } / 2);
    unsafe { give(to, &t[..n], 0) };
}

unsafe fn append(to: *mut Counted, more: &[u16]) -> u32 {
    let mut t = unsafe { text(to) };
    t.extend_from_slice(more);
    if t.len() * 2 > unsafe { (*to).room() } {
        return STATUS_BUFFER_TOO_SMALL;
    }
    unsafe { give(to, &t, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlAppendUnicodeStringToString(to: *mut Counted, from: *const Counted) -> u32 {
    unsafe { append(to, &text(from)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlAppendUnicodeToString(to: *mut Counted, from: *const u16) -> u32 {
    if from.is_null() {
        return STATUS_SUCCESS;
    }
    let mut s = Counted::new(0, 0, 0);
    unsafe {
        RtlInitUnicodeString(&mut s, from);
        append(to, &text(&s))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlCompareUnicodeString(a: *const Counted, b: *const Counted, any_case: u32) -> i32 {
    let (a, b) = unsafe { (text(a), text(b)) };
    let f = |c: u16| if any_case & 0xff != 0 { up(c) } else { c };
    match a.iter().zip(&b).map(|(&x, &y)| f(x) as i32 - f(y) as i32).find(|&d| d != 0) {
        Some(d) => d,
        None => a.len() as i32 - b.len() as i32,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlPrefixUnicodeString(a: *const Counted, b: *const Counted, any_case: u32) -> u8 {
    let (a, b) = unsafe { (text(a), text(b)) };
    let f = |c: u16| if any_case & 0xff != 0 { up(c) } else { c };
    (a.len() <= b.len() && a.iter().zip(&b).all(|(&x, &y)| f(x) == f(y))) as u8
}

/// RtlUnicodeStringToAnsiString: with KERNEL32's code page.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlUnicodeStringToAnsiString(to: *mut Counted, from: *const Counted, alloc: u32) -> u32 {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.WideCharToMultiByte"]
        fn WideCharToMultiByte(cp: u32, flags: u32, s: *const u16, n: i32, out: *mut u8, room: i32, def: usize, used: usize) -> i32;
    }
    let mut t = unsafe { text(from) };
    t.push(0);
    unsafe {
        let n = WideCharToMultiByte(0, 0, t.as_ptr(), t.len() as i32, core::ptr::null_mut(), 0, 0, 0) as usize;
        let (p, room) = if alloc & 0xff != 0 {
            (HeapAlloc(GetProcessHeap(), 0, n), n)
        } else {
            ((*to).pointer(), (*to).room())
        };
        if p == 0 {
            return STATUS_NO_MEMORY;
        }
        if room < n {
            return 0x8000_0005;
        }
        WideCharToMultiByte(0, 0, t.as_ptr(), t.len() as i32, p as *mut u8, n as i32, 0, 0);
        to.write(Counted::new(n - 1, room, p));
    }
    STATUS_SUCCESS
}

/// RtlAnsiStringToUnicodeString, the other way.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlAnsiStringToUnicodeString(to: *mut Counted, from: *const Counted, alloc: u32) -> u32 {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.MultiByteToWideChar"]
        fn MultiByteToWideChar(cp: u32, flags: u32, s: *const u8, n: i32, out: *mut u16, room: i32) -> i32;
    }
    unsafe {
        let t = (*from).bytes(); // with a NUL
        let n = MultiByteToWideChar(0, 0, t.as_ptr(), t.len() as i32, core::ptr::null_mut(), 0) as usize;
        let (p, room) = if alloc & 0xff != 0 {
            (HeapAlloc(GetProcessHeap(), 0, n * 2), n * 2)
        } else {
            ((*to).pointer(), (*to).room())
        };
        if p == 0 {
            return STATUS_NO_MEMORY;
        }
        if n * 2 > 0xffff {
            return 0xc000_00f0; // STATUS_INVALID_PARAMETER_2
        }
        if room < n * 2 {
            return 0x8000_0005;
        }
        MultiByteToWideChar(0, 0, t.as_ptr(), t.len() as i32, p as *mut u16, n as i32);
        to.write(Counted::new(n * 2 - 2, room, p));
    }
    STATUS_SUCCESS
}

/// RtlUnicodeStringToAnsiSize: the bytes of the text as an ANSI one, with
/// its NUL.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlUnicodeStringToAnsiSize(s: *const Counted) -> u32 {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.WideCharToMultiByte"]
        fn WideCharToMultiByte(cp: u32, flags: u32, s: *const u16, n: i32, out: *mut u8, room: i32, def: usize, used: usize) -> i32;
    }
    let mut t = unsafe { text(s) };
    t.push(0);
    unsafe { WideCharToMultiByte(0, 0, t.as_ptr(), t.len() as i32, core::ptr::null_mut(), 0, 0, 0) as u32 }
}

// ---- The rest ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlGetNtVersionNumbers(major: *mut u32, minor: *mut u32, build: *mut u32) {
    let mut v = [0u32; 80];
    v[0] = 276;
    unsafe {
        crate::RtlGetVersion(v.as_mut_ptr());
        for (p, x) in [(major, v[1]), (minor, v[2]), (build, 0xf000_0000 | v[3])] {
            if !p.is_null() {
                *p = x;
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlEnterCriticalSection(cs: usize) -> u32 {
    win!("W32KERN", "EnterCriticalSection", (cs => usize));
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlLeaveCriticalSection(cs: usize) -> u32 {
    let peb = unsafe { crate::teb_ptr(crate::teb::PEB) } as usize;
    crate::curdir::changed(cs, unsafe { ((peb + 4 * size_of::<usize>()) as *const usize).read() });
    win!("W32KERN", "LeaveCriticalSection", (cs => usize));
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlSetCurrentDirectory_U(dir: *const Counted) -> u32 {
    let d = crate::security::dos_name(unsafe { (*dir).wide() });
    win!("W32KERN", "SetCurrentDirectoryW", (d.as_ptr() => *const u16))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlCheckRegistryKey(_from: u32, _path: usize) -> u32 {
    STATUS_OBJECT_NAME_NOT_FOUND
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlQueryRegistryValues(_from: u32, _path: usize, _table: usize, _cx: usize, _env: usize) -> u32 {
    STATUS_OBJECT_NAME_NOT_FOUND
}

/// Other processes' heaps and modules are not to be had so.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlCreateQueryDebugBuffer(_size: u32, _event: u32) -> usize {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlQueryProcessDebugInformation(_pid: u32, _what: u32, _buf: usize) -> u32 {
    STATUS_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlDestroyQueryDebugBuffer(_buf: usize) -> u32 {
    STATUS_SUCCESS
}
