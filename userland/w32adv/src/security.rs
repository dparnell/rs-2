//! Security: rs2 has one user, an administrator, and no access control.
//! A process's token is a pseudo handle whose user is S-1-5-21-1-1-1-1000
//! in the group Administrators (S-1-5-32-544); privileges are granted,
//! security descriptors and ACLs are accepted and do nothing.

use alloc::vec::Vec;

use crate::{err, fail, from_wide, out_string, to_wide, FALSE, TRUE};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LocalFree"]
    fn LocalFree(h: u32) -> u32;
}

/// The token every OpenProcessToken returns (CloseHandle of it fails
/// quietly, as nobody checks).
const TOKEN: u32 = 0x7ead_0001;

const SID_USER: [u8; 28] = [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0xe8, 3, 0, 0];
const SID_ADMINS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0];
const SID_EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];

/// The user's name: USERNAME, else USER, else "User".
fn user_name() -> Vec<u8> {
    for v in [b"USERNAME\0".as_ptr(), b"USER\0".as_ptr()] {
        let mut p = core::ptr::null();
        if unsafe { os2::DosScanEnv(v, &mut p) } == 0 && !p.is_null() {
            let s = unsafe { crate::cstr(p) };
            if !s.is_empty() {
                return s.to_vec();
            }
        }
    }
    b"User".to_vec()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetUserNameA(buf: *mut u8, size: *mut u32) -> i32 {
    unsafe { out_string(&user_name(), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetUserNameW(buf: *mut u16, size: *mut u32) -> i32 {
    unsafe { out_string(&to_wide(&user_name()), buf, size) }
}

// ---- Tokens ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OpenProcessToken(_process: u32, _access: u32, h: *mut u32) -> i32 {
    if h.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { *h = TOKEN };
    TRUE
}

/// A thread has no token of its own (it is not impersonating).
#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenThreadToken(_thread: u32, _access: u32, _self: i32, _h: *mut u32) -> i32 {
    fail(err::NO_TOKEN, FALSE)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DuplicateToken(_token: u32, _level: u32, h: *mut u32) -> i32 {
    unsafe { OpenProcessToken(0, 0, h) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DuplicateTokenEx(_token: u32, _access: u32, _attrs: u32, _level: u32, _ty: u32, h: *mut u32) -> i32 {
    unsafe { OpenProcessToken(0, 0, h) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImpersonateSelf(_level: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RevertToSelf() -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetTokenInformation(_token: u32, _class: u32, _buf: u32, _len: u32) -> i32 {
    TRUE
}

/// Write a token information structure, the words `head` (SID0 - i
/// stands for the address of SID i), with `sids` after it.
unsafe fn with_sids(buf: *mut u8, len: u32, ret: *mut u32, head: &[u32], sids: &[&[u8]]) -> i32 {
    let need = head.len() as u32 * 4 + sids.iter().map(|s| s.len() as u32).sum::<u32>();
    if !ret.is_null() {
        unsafe { *ret = need };
    }
    if buf.is_null() || len < need {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    let mut at = head.len() * 4;
    let mut ptrs = Vec::new();
    for s in sids {
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), buf.add(at), s.len()) };
        ptrs.push(buf as u32 + at as u32);
        at += s.len();
    }
    for (i, &v) in head.iter().enumerate() {
        let v = if v >= u32::MAX - 7 { ptrs[(u32::MAX - v) as usize] } else { v };
        unsafe { (buf as *mut u32).add(i).write_unaligned(v) };
    }
    TRUE
}

const SID0: u32 = u32::MAX;
const SE_GROUP_DEFAULT: u32 = 7; // mandatory, enabled by default, enabled

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTokenInformation(_token: u32, class: u32, buf: *mut u8, len: u32, ret: *mut u32) -> i32 {
    unsafe {
        match class {
            // TokenUser: SID_AND_ATTRIBUTES.
            1 => with_sids(buf, len, ret, &[SID0, 0], &[&SID_USER]),
            // TokenGroups: one group, Administrators.
            2 => with_sids(buf, len, ret, &[1, SID0, SE_GROUP_DEFAULT], &[&SID_ADMINS]),
            // TokenPrivileges: none listed (they are all granted).
            3 => with_sids(buf, len, ret, &[0], &[]),
            // TokenOwner, TokenPrimaryGroup.
            4 => with_sids(buf, len, ret, &[SID0], &[&SID_USER]),
            5 => with_sids(buf, len, ret, &[SID0], &[&SID_ADMINS]),
            // TokenType: TokenPrimary.
            8 => with_sids(buf, len, ret, &[1], &[]),
            // TokenElevationType: TokenElevationTypeDefault; TokenElevation: yes.
            18 => with_sids(buf, len, ret, &[1], &[]),
            20 => with_sids(buf, len, ret, &[1], &[]),
            _ => fail(err::INVALID_PARAMETER, FALSE),
        }
    }
}

/// Privileges: a LUID per name (its place in this list + 1).
const PRIVILEGES: &[&[u8]] = &[
    b"SeCreateTokenPrivilege", b"SeAssignPrimaryTokenPrivilege", b"SeLockMemoryPrivilege",
    b"SeIncreaseQuotaPrivilege", b"SeMachineAccountPrivilege", b"SeTcbPrivilege", b"SeSecurityPrivilege",
    b"SeTakeOwnershipPrivilege", b"SeLoadDriverPrivilege", b"SeSystemProfilePrivilege", b"SeSystemtimePrivilege",
    b"SeProfileSingleProcessPrivilege", b"SeIncreaseBasePriorityPrivilege", b"SeCreatePagefilePrivilege",
    b"SeCreatePermanentPrivilege", b"SeBackupPrivilege", b"SeRestorePrivilege", b"SeShutdownPrivilege",
    b"SeDebugPrivilege", b"SeAuditPrivilege", b"SeSystemEnvironmentPrivilege", b"SeChangeNotifyPrivilege",
    b"SeRemoteShutdownPrivilege", b"SeUndockPrivilege", b"SeSyncAgentPrivilege", b"SeEnableDelegationPrivilege",
    b"SeManageVolumePrivilege", b"SeImpersonatePrivilege", b"SeCreateGlobalPrivilege",
];

fn privilege(name: &[u8]) -> Option<u32> {
    PRIVILEGES.iter().position(|p| p.eq_ignore_ascii_case(name)).map(|i| i as u32 + 2)
}

unsafe fn lookup_privilege(name: &[u8], luid: *mut u32) -> i32 {
    match privilege(name) {
        Some(v) if !luid.is_null() => {
            unsafe {
                *luid = v;
                *luid.add(1) = 0;
            }
            TRUE
        }
        // ERROR_NO_SUCH_PRIVILEGE
        _ => fail(1313, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupPrivilegeValueA(_system: *const u8, name: *const u8, luid: *mut u32) -> i32 {
    unsafe { lookup_privilege(crate::cstr(name), luid) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupPrivilegeValueW(_system: *const u16, name: *const u16, luid: *mut u32) -> i32 {
    unsafe { lookup_privilege(&from_wide(crate::wstr(name)), luid) }
}

/// AdjustTokenPrivileges: every privilege is held already.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AdjustTokenPrivileges(_token: u32, _disable: i32, _new: u32, len: u32, prev: *mut u32, ret: *mut u32) -> i32 {
    if !prev.is_null() && len >= 4 {
        unsafe { *prev = 0 };
    }
    if !ret.is_null() {
        unsafe { *ret = 4 };
    }
    crate::set_error(err::SUCCESS);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PrivilegeCheck(_token: u32, _set: u32, result: *mut i32) -> i32 {
    if !result.is_null() {
        unsafe { *result = TRUE };
    }
    TRUE
}

// ---- SIDs ----

fn sid_len(count: u8) -> u32 {
    8 + 4 * count as u32
}

unsafe fn sid<'a>(p: *const u8) -> &'a [u8] {
    unsafe { core::slice::from_raw_parts(p, sid_len(*p.add(1)) as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AllocateAndInitializeSid(auth: *const u8, count: u32, s0: u32, s1: u32, s2: u32, s3: u32, s4: u32, s5: u32, s6: u32, s7: u32, out: *mut u32) -> i32 {
    let count = count as u8;
    if count > 8 || auth.is_null() || out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let p = unsafe { crate::LocalAlloc(0x40, sid_len(count)) } as *mut u8;
    if p.is_null() {
        return fail(err::NOT_ENOUGH_MEMORY, FALSE);
    }
    unsafe {
        *p = 1;
        *p.add(1) = count;
        core::ptr::copy_nonoverlapping(auth, p.add(2), 6);
        for (i, s) in [s0, s1, s2, s3, s4, s5, s6, s7].iter().take(count as usize).enumerate() {
            (p.add(8 + 4 * i) as *mut u32).write_unaligned(*s);
        }
        *out = p as u32;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FreeSid(sid: u32) -> u32 {
    unsafe { LocalFree(sid) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeSid(sid: *mut u8, auth: *const u8, count: u32) -> i32 {
    let count = count as u8;
    if sid.is_null() || auth.is_null() || count > 15 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe {
        *sid = 1;
        *sid.add(1) = count;
        core::ptr::copy_nonoverlapping(auth, sid.add(2), 6);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSidLengthRequired(count: u32) -> u32 {
    sid_len(count as u8)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLengthSid(sid: *const u8) -> u32 {
    if sid.is_null() { 0 } else { sid_len(unsafe { *sid.add(1) }) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsValidSid(sid: *const u8) -> i32 {
    (!sid.is_null() && unsafe { *sid == 1 && *sid.add(1) <= 15 }) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EqualSid(a: *const u8, b: *const u8) -> i32 {
    if unsafe { IsValidSid(a) == 0 || IsValidSid(b) == 0 } {
        return FALSE;
    }
    crate::set_error(err::SUCCESS);
    (unsafe { sid(a) == sid(b) }) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EqualPrefixSid(a: *const u8, b: *const u8) -> i32 {
    if unsafe { IsValidSid(a) == 0 || IsValidSid(b) == 0 } {
        return FALSE;
    }
    let (a, b) = unsafe { (sid(a), sid(b)) };
    (a[1] == b[1] && a[..a.len().saturating_sub(4)] == b[..b.len().saturating_sub(4)]) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CopySid(len: u32, dst: *mut u8, src: *const u8) -> i32 {
    let n = unsafe { GetLengthSid(src) };
    if dst.is_null() || len < n {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { core::ptr::copy_nonoverlapping(src, dst, n as usize) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSidSubAuthority(sid: *mut u8, n: u32) -> *mut u32 {
    unsafe { sid.add(8 + 4 * n as usize) as *mut u32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSidSubAuthorityCount(sid: *mut u8) -> *mut u8 {
    unsafe { sid.add(1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSidIdentifierAuthority(sid: *mut u8) -> *mut u8 {
    unsafe { sid.add(2) }
}

/// The user is a member of everything that names them, Administrators
/// and Everyone.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CheckTokenMembership(_token: u32, sid: *const u8, is: *mut i32) -> i32 {
    if is.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let s = unsafe { self::sid(sid) };
    unsafe { *is = (s == SID_USER || s == SID_ADMINS || s == SID_EVERYONE) as i32 };
    TRUE
}

/// "S-1-5-21-..." of a SID.
fn sid_string(s: &[u8]) -> Vec<u8> {
    let mut auth = 0u64;
    for &b in &s[2..8] {
        auth = auth << 8 | b as u64;
    }
    let mut out = alloc::format!("S-{}-{}", s[0], auth).into_bytes();
    for c in s[8..].chunks(4) {
        out.extend_from_slice(alloc::format!("-{}", u32::from_le_bytes([c[0], c[1], c[2], c[3]])).as_bytes());
    }
    out
}

/// A LocalAlloc'd copy of `s` with a NUL (the caller LocalFrees it).
unsafe fn local_copy<T: Copy + Default>(s: &[T]) -> *mut T {
    let p = unsafe { crate::LocalAlloc(0x40, ((s.len() + 1) * core::mem::size_of::<T>()) as u32) } as *mut T;
    if !p.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len()) };
    }
    p
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertSidToStringSidA(sid: *const u8, out: *mut *mut u8) -> i32 {
    if out.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { *out = local_copy(&sid_string(self::sid(sid))) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertSidToStringSidW(sid: *const u8, out: *mut *mut u16) -> i32 {
    if out.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { *out = local_copy(&to_wide(&sid_string(self::sid(sid)))) };
    TRUE
}

/// The account of a SID: (name, domain, SID_NAME_USE).
fn account(s: &[u8]) -> Option<(Vec<u8>, &'static [u8], u32)> {
    if s == SID_USER {
        Some((user_name(), b"RS2", 1))
    } else if s == SID_ADMINS {
        Some((b"Administrators".to_vec(), b"BUILTIN", 4))
    } else if s == SID_EVERYONE {
        Some((b"Everyone".to_vec(), b"", 5))
    } else {
        None
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupAccountSidA(_system: *const u8, sid: *const u8, name: *mut u8, cch: *mut u32, dom: *mut u8, cchdom: *mut u32, use_: *mut u32) -> i32 {
    if unsafe { IsValidSid(sid) } == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    // ERROR_NONE_MAPPED
    let Some((n, d, u)) = account(unsafe { self::sid(sid) }) else { return fail(1332, FALSE) };
    let a = unsafe { out_string(&n, name, cch) };
    let b = unsafe { out_string(d, dom, cchdom) };
    if a == FALSE || b == FALSE {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        // The lengths without the NUL on success.
        *cch -= 1;
        *cchdom -= 1;
        if !use_.is_null() {
            *use_ = u;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupAccountSidW(_system: *const u16, sid: *const u8, name: *mut u16, cch: *mut u32, dom: *mut u16, cchdom: *mut u32, use_: *mut u32) -> i32 {
    if unsafe { IsValidSid(sid) } == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let Some((n, d, u)) = account(unsafe { self::sid(sid) }) else { return fail(1332, FALSE) };
    let a = unsafe { out_string(&to_wide(&n), name, cch) };
    let b = unsafe { out_string(&to_wide(d), dom, cchdom) };
    if a == FALSE || b == FALSE {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        *cch -= 1;
        *cchdom -= 1;
        if !use_.is_null() {
            *use_ = u;
        }
    }
    TRUE
}

// ---- Security descriptors and ACLs (accepted, not enforced) ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeSecurityDescriptor(sd: *mut u8, _rev: u32) -> i32 {
    if sd.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe {
        core::ptr::write_bytes(sd, 0, 20);
        *sd = 1;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetSecurityDescriptorDacl(_sd: u32, _present: i32, _acl: u32, _defaulted: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetSecurityDescriptorSacl(_sd: u32, _present: i32, _acl: u32, _defaulted: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetSecurityDescriptorOwner(_sd: u32, _sid: u32, _defaulted: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetSecurityDescriptorGroup(_sd: u32, _sid: u32, _defaulted: i32) -> i32 {
    TRUE
}

/// No DACL: everyone has access.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSecurityDescriptorDacl(_sd: u32, present: *mut i32, acl: *mut u32, defaulted: *mut i32) -> i32 {
    unsafe {
        if !present.is_null() {
            *present = FALSE;
        }
        if !acl.is_null() {
            *acl = 0;
        }
        if !defaulted.is_null() {
            *defaulted = FALSE;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsValidSecurityDescriptor(sd: u32) -> i32 {
    (sd != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSecurityDescriptorLength(_sd: u32) -> u32 {
    20
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeAcl(acl: *mut u8, len: u32, rev: u32) -> i32 {
    if acl.is_null() || len < 8 {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        core::ptr::write_bytes(acl, 0, 8);
        *acl = rev as u8;
        (acl.add(2) as *mut u16).write_unaligned(len as u16);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddAccessAllowedAce(_acl: u32, _rev: u32, _mask: u32, _sid: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddAccessAllowedAceEx(_acl: u32, _rev: u32, _flags: u32, _mask: u32, _sid: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddAccessDeniedAce(_acl: u32, _rev: u32, _mask: u32, _sid: u32) -> i32 {
    TRUE
}

/// SetEntriesInAcl: an empty ACL (LocalAlloc'd; the caller frees it).
unsafe fn entries_in_acl(new: *mut u32) -> u32 {
    if new.is_null() {
        return err::INVALID_PARAMETER;
    }
    let p = unsafe { crate::LocalAlloc(0x40, 8) } as *mut u8;
    if p.is_null() {
        return err::NOT_ENOUGH_MEMORY;
    }
    unsafe {
        InitializeAcl(p, 8, 2);
        *new = p as u32;
    }
    err::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetEntriesInAclA(_n: u32, _entries: u32, _old: u32, new: *mut u32) -> u32 {
    unsafe { entries_in_acl(new) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetEntriesInAclW(_n: u32, _entries: u32, _old: u32, new: *mut u32) -> u32 {
    unsafe { entries_in_acl(new) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFileSecurityA(_file: u32, _info: u32, _sd: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFileSecurityW(_file: u32, _info: u32, _sd: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetKernelObjectSecurity(_h: u32, _info: u32, _sd: u32) -> i32 {
    TRUE
}

/// An SDDL string as a security descriptor: rs2 enforces none, so any
/// string gives an empty self-relative one (revision 1, SE_SELF_RELATIVE,
/// no owner, group or ACLs) in LocalAlloc memory.
unsafe fn sddl_sd(s: *const u8, out: *mut u32, len: *mut u32) -> i32 {
    if s.is_null() || out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let p = unsafe { crate::LocalAlloc(0x40, 20) } as *mut u8;
    if p.is_null() {
        return fail(8, FALSE);
    }
    unsafe {
        *p = 1;
        *(p.add(2) as *mut u16) = 0x8000;
        *out = p as u32;
        if !len.is_null() {
            *len = 20;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertStringSecurityDescriptorToSecurityDescriptorA(s: *const u8, _rev: u32, out: *mut u32, len: *mut u32) -> i32 {
    unsafe { sddl_sd(s, out, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertStringSecurityDescriptorToSecurityDescriptorW(s: *const u16, _rev: u32, out: *mut u32, len: *mut u32) -> i32 {
    unsafe { sddl_sd(s as *const u8, out, len) }
}
