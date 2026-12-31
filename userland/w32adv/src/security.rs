//! Security: rs2 has one user, an administrator, and no access control.
//! A process's token is a pseudo handle whose user is S-1-5-21-1-1-1-1000
//! in the group Administrators (S-1-5-32-544); privileges are granted,
//! security descriptors and ACLs are accepted and do nothing.

use alloc::vec::Vec;

use crate::{err, fail, from_wide, out_string, to_wide, FALSE, TRUE};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateEventA"]
    fn CreateEventA(attrs: usize, manual: i32, initial: i32, name: usize) -> usize;
    #[link_name = "W32KERN.LocalFree"]
    fn LocalFree(h: usize) -> usize;
}

/// The token every OpenProcessToken returns (CloseHandle of it fails
/// quietly, as nobody checks).
const TOKEN: u32 = 0x7ead_0001;

pub const SID_USER: [u8; 28] = [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0xe8, 3, 0, 0];
pub const SID_ADMINS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0];
pub const SID_EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
// NT AUTHORITY\INTERACTIVE (S-1-5-4) and Authenticated Users (S-1-5-11):
// the user logged on at the screen.
const SID_INTERACTIVE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 4, 0, 0, 0];
const SID_AUTH_USERS: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 11, 0, 0, 0];

/// The user's name: USERNAME, else USER, else "User".
pub fn user_name() -> Vec<u8> {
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
pub unsafe extern "stdcall" fn OpenProcessToken(_process: u32, _access: u32, h: *mut usize) -> i32 {
    if h.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    // Each a handle of its own, which CloseHandle takes (Chromium's code
    // checks that): an event nobody waits for. What it says is the same
    // for all of them, so nothing looks at it.
    let t = unsafe { CreateEventA(0, 1, 0, 0) };
    if t == 0 {
        return FALSE;
    }
    unsafe { *h = t };
    // (The handle's value may have been another token's.)
    LEVELS.with(|v| v.retain(|e| e.0 != t as u32));
    TRUE
}

/// The tokens whose integrity level was set (SetTokenInformation), and it:
/// all that tokens differ in. A process made with one has the level.
static LEVELS: crate::Global<Vec<(u32, u32)>> = crate::Global::new(Vec::new());

fn level(token: u32) -> u32 {
    LEVELS.with(|v| v.iter().find(|e| e.0 == token).map(|e| e.1)).unwrap_or_else(|| unsafe { Rs2W32Integrity() })
}

unsafe fn duplicate(token: u32, h: *mut usize) -> i32 {
    let had = LEVELS.with(|v| v.iter().find(|e| e.0 == token).map(|e| e.1));
    let r = unsafe { OpenProcessToken(0, 0, h) };
    if let (TRUE, Some(l)) = (r, had) {
        LEVELS.with(|v| v.push((unsafe { *h } as u32, l)));
    }
    r
}

/// Whether the thread impersonates (the TEB's IsImpersonating; RPCRT4's
/// RpcImpersonateClient in W32OLE sets it too): it is all there is to
/// it, with one user.
pub fn impersonate(on: bool) -> i32 {
    unsafe { crate::impersonating().write_volatile(on as u32) };
    TRUE
}

/// A thread has a token of its own while it impersonates.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OpenThreadToken(_thread: u32, _access: u32, _self: i32, h: *mut usize) -> i32 {
    let on = unsafe { crate::impersonating().read_volatile() };
    if on == 0 {
        return fail(err::NO_TOKEN, FALSE);
    }
    unsafe { OpenProcessToken(0, 0, h) }
}

/// SetThreadToken: one user, so every token is the thread's already.
/// (Of another thread nothing is kept.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadToken(thread: usize, token: u32) -> i32 {
    if thread == 0 { impersonate(token != 0) } else { TRUE }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DuplicateToken(token: u32, _level: u32, h: *mut usize) -> i32 {
    unsafe { duplicate(token, h) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DuplicateTokenEx(token: u32, _access: u32, _attrs: usize, _level: u32, _ty: u32, h: *mut usize) -> i32 {
    unsafe { duplicate(token, h) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImpersonateSelf(_level: u32) -> i32 {
    impersonate(true)
}

/// ImpersonateAnonymousToken(thread): there is one user, so nothing to
/// lose by it (Rust's clipboard crate, arboard, empties the clipboard
/// as nobody).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImpersonateAnonymousToken(thread: usize) -> i32 {
    if thread == 0 {
        return fail(6, FALSE); // ERROR_INVALID_HANDLE
    }
    impersonate(true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RevertToSelf() -> i32 {
    impersonate(false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetTokenInformation(token: u32, class: u32, buf: usize, len: u32) -> i32 {
    // TokenIntegrityLevel: a TOKEN_MANDATORY_LABEL with S-1-16-n. One can
    // only be lowered.
    if class == 25 {
        if buf == 0 || (len as usize) < size_of::<usize>() {
            return fail(err::INVALID_PARAMETER, FALSE);
        }
        let sid = unsafe { (buf as *const *const u8).read_unaligned() };
        if sid.is_null() || unsafe { *sid.add(7) != 16 || *sid.add(1) != 1 } {
            return fail(1337, FALSE); // ERROR_INVALID_SID
        }
        let to = unsafe { (sid.add(8) as *const u32).read_unaligned() };
        if to > level(token) {
            return fail(1314, FALSE); // ERROR_PRIVILEGE_NOT_HELD
        }
        LEVELS.with(|v| {
            v.retain(|e| e.0 != token);
            v.push((token, to));
        });
    }
    TRUE
}

/// Write a token information structure, the words `head` (SID0 - i
/// stands for the address of SID i), with `sids` after it.
unsafe fn with_sids(buf: *mut u8, len: u32, ret: *mut u32, head: &[u32], sids: &[&[u8]]) -> i32 {
    // Where each word goes: pointers are aligned.
    const PTR: usize = size_of::<usize>();
    let mut end = 0usize;
    let places: Vec<usize> = head
        .iter()
        .map(|&v| {
            let size = if is_sid(v) { PTR } else { 4 };
            let at = end.next_multiple_of(size);
            end = at + size;
            at
        })
        .collect();
    if !sids.is_empty() {
        end = end.next_multiple_of(PTR);
    }
    let need = end as u32 + sids.iter().map(|s| s.len() as u32).sum::<u32>();
    if !ret.is_null() {
        unsafe { *ret = need };
    }
    if buf.is_null() || len < need {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    let mut at = end;
    let mut ptrs = Vec::new();
    for s in sids {
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), buf.add(at), s.len()) };
        ptrs.push(buf as usize + at);
        at += s.len();
    }
    for (&v, &at) in head.iter().zip(&places) {
        unsafe {
            if is_sid(v) {
                (buf.add(at) as *mut usize).write_unaligned(ptrs[(SID0 - v) as usize]);
            } else {
                (buf.add(at) as *mut u32).write_unaligned(v);
            }
        }
    }
    TRUE
}

fn is_sid(v: u32) -> bool {
    v >= SID0 - 7
}

const SID0: u32 = u32::MAX;
const SE_GROUP_DEFAULT: u32 = 7; // mandatory, enabled by default, enabled

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTokenInformation(token: u32, class: u32, buf: *mut u8, len: u32, ret: *mut u32) -> i32 {
    unsafe {
        match class {
            // TokenUser: SID_AND_ATTRIBUTES.
            1 => with_sids(buf, len, ret, &[SID0, 0], &[&SID_USER]),
            // TokenGroups: those of a user logged on at the screen, an
            // administrator. (MAPI looks for INTERACTIVE: without it, it
            // takes itself for a service and refuses logons with UI.)
            2 => with_sids(
                buf,
                len,
                ret,
                &[4, SID0, SE_GROUP_DEFAULT, SID0 - 1, SE_GROUP_DEFAULT, SID0 - 2, SE_GROUP_DEFAULT, SID0 - 3, SE_GROUP_DEFAULT],
                &[&SID_ADMINS, &SID_EVERYONE, &SID_INTERACTIVE, &SID_AUTH_USERS],
            ),
            // TokenPrivileges: none listed (they are all granted).
            3 => with_sids(buf, len, ret, &[0], &[]),
            // TokenOwner, TokenPrimaryGroup.
            4 => with_sids(buf, len, ret, &[SID0], &[&SID_USER]),
            5 => with_sids(buf, len, ret, &[SID0], &[&SID_ADMINS]),
            // TokenType: TokenPrimary.
            8 => with_sids(buf, len, ret, &[1], &[]),
            // TokenStatistics: its id, the logon's (the interactive
            // user's), no expiration, TokenPrimary, the charges, the
            // groups and privileges, when last changed.
            10 => with_sids(buf, len, ret, &[1, 0, 0x1_0000, 0, u32::MAX - 100, 0x7fff_ffff, 1, 0, 0, 0, 4, 0, 1, 0], &[]),
            // TokenRestrictedSids: none; TokenSessionId.
            11 | 12 => with_sids(buf, len, ret, &[0], &[]),
            // TokenElevationType: TokenElevationTypeDefault (there is no
            // other token to go to: TokenLinkedToken,
            // ERROR_NO_SUCH_LOGON_SESSION); TokenElevation: unless lowered.
            18 => with_sids(buf, len, ret, &[1], &[]),
            19 => fail(1312, FALSE),
            20 => with_sids(buf, len, ret, &[(level(token) >= 0x3000) as u32], &[]),
            // TokenVirtualizationEnabled, TokenUIAccess, TokenIsAppContainer.
            24 | 26 | 29 => with_sids(buf, len, ret, &[0], &[]),
            // TokenIntegrityLevel: S-1-16-n, SE_GROUP_INTEGRITY.
            25 => {
                let mut sid = [1u8, 1, 0, 0, 0, 0, 0, 16, 0, 0, 0, 0];
                sid[8..].copy_from_slice(&level(token).to_le_bytes());
                with_sids(buf, len, ret, &[SID0, 0x20], &[&sid])
            }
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
pub unsafe extern "stdcall" fn AdjustTokenPrivileges(_token: u32, _disable: i32, _new: usize, len: u32, prev: *mut u32, ret: *mut u32) -> i32 {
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
pub unsafe extern "stdcall" fn PrivilegeCheck(_token: u32, _set: usize, result: *mut i32) -> i32 {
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
pub unsafe extern "stdcall" fn AllocateAndInitializeSid(auth: *const u8, count: u32, s0: u32, s1: u32, s2: u32, s3: u32, s4: u32, s5: u32, s6: u32, s7: u32, out: *mut usize) -> i32 {
    let count = count as u8;
    if count > 8 || auth.is_null() || out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let p = unsafe { crate::LocalAlloc(0x40, sid_len(count) as usize) } as *mut u8;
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
        *out = p as usize;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FreeSid(sid: usize) -> usize {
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
    let p = unsafe { crate::LocalAlloc(0x40, (((s.len() + 1) * core::mem::size_of::<T>()) as u32) as usize) } as *mut T;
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

// ACLs keep their ACEs (an ACL header of 8 bytes: revision, size, ACE
// count; each ACE: type, flags, size, then its body), so a program that
// builds one and reads it back sees what it put in. Nothing enforces them.

/// The ACEs of an ACL: (offset, size) each, and the bytes they use.
unsafe fn aces(acl: *const u8) -> (alloc::vec::Vec<(usize, usize)>, usize) {
    let (size, count) = unsafe { ((acl.add(2) as *const u16).read_unaligned() as usize, (acl.add(4) as *const u16).read_unaligned() as usize) };
    let mut v = alloc::vec::Vec::new();
    let mut at = 8;
    for _ in 0..count {
        if at + 4 > size {
            break;
        }
        let n = unsafe { (acl.add(at + 2) as *const u16).read_unaligned() } as usize;
        if n < 4 || at + n > size {
            break;
        }
        v.push((at, n));
        at += n;
    }
    (v, at)
}

/// Put `ace` (a whole ACE) in an ACL before ACE `index` (u32::MAX: at the
/// end).
unsafe fn insert_aces(acl: *mut u8, index: u32, list: &[u8]) -> i32 {
    if acl.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let size = unsafe { (acl.add(2) as *const u16).read_unaligned() } as usize;
    let (have, used) = unsafe { aces(acl) };
    if used + list.len() > size {
        return fail(1344, FALSE); // ERROR_ALLOTTED_SPACE_EXCEEDED
    }
    // How many ACEs the list holds.
    let mut n = 0u16;
    let mut at = 0;
    while at + 4 <= list.len() {
        let k = u16::from_le_bytes([list[at + 2], list[at + 3]]) as usize;
        if k < 4 {
            break;
        }
        at += k;
        n += 1;
    }
    let pos = have.get(index as usize).map_or(used, |&(o, _)| o);
    unsafe {
        core::ptr::copy(acl.add(pos), acl.add(pos + list.len()), used - pos);
        core::ptr::copy_nonoverlapping(list.as_ptr(), acl.add(pos), list.len());
        let c = (acl.add(4) as *mut u16).read_unaligned();
        (acl.add(4) as *mut u16).write_unaligned(c + n);
    }
    TRUE
}

/// An ACE of `ty` granting/denying `mask` to `sid`, at the ACL's end.
unsafe fn add_ace(acl: *mut u8, ty: u8, flags: u8, mask: u32, sid: *const u8) -> i32 {
    if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let sl = unsafe { GetLengthSid(sid) } as usize;
    let n = 8 + sl;
    let mut ace = alloc::vec![0u8; n];
    ace[0] = ty;
    ace[1] = flags;
    ace[2..4].copy_from_slice(&(n as u16).to_le_bytes());
    ace[4..8].copy_from_slice(&mask.to_le_bytes());
    ace[8..].copy_from_slice(unsafe { core::slice::from_raw_parts(sid, sl) });
    unsafe { insert_aces(acl, u32::MAX, &ace) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AddAccessAllowedAce(acl: *mut u8, _rev: u32, mask: u32, sid: *const u8) -> i32 {
    unsafe { add_ace(acl, 0, 0, mask, sid) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AddAccessAllowedAceEx(acl: *mut u8, _rev: u32, flags: u32, mask: u32, sid: *const u8) -> i32 {
    unsafe { add_ace(acl, 0, flags as u8, mask, sid) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AddAccessDeniedAce(acl: *mut u8, _rev: u32, mask: u32, sid: *const u8) -> i32 {
    unsafe { add_ace(acl, 1, 0, mask, sid) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AddAccessDeniedAceEx(acl: *mut u8, _rev: u32, flags: u32, mask: u32, sid: *const u8) -> i32 {
    unsafe { add_ace(acl, 1, flags as u8, mask, sid) }
}

/// AddAce(acl, revision, start index, ACE list, its length).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AddAce(acl: *mut u8, _rev: u32, start: u32, list: *const u8, len: u32) -> i32 {
    if list.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let l = unsafe { core::slice::from_raw_parts(list, len as usize) }.to_vec();
    unsafe { insert_aces(acl, start, &l) }
}

/// GetAce(acl, index, &ace): where ACE `index` is.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetAce(acl: *const u8, index: u32, out: *mut usize) -> i32 {
    if acl.is_null() || out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let (v, _) = unsafe { aces(acl) };
    match v.get(index as usize) {
        Some(&(o, _)) => {
            unsafe { *out = acl.add(o) as usize };
            TRUE
        }
        None => fail(err::INVALID_PARAMETER, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DeleteAce(acl: *mut u8, index: u32) -> i32 {
    if acl.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let (v, used) = unsafe { aces(acl) };
    let Some(&(o, n)) = v.get(index as usize) else { return fail(err::INVALID_PARAMETER, FALSE) };
    unsafe {
        core::ptr::copy(acl.add(o + n), acl.add(o), used - o - n);
        let c = (acl.add(4) as *mut u16).read_unaligned();
        (acl.add(4) as *mut u16).write_unaligned(c - 1);
    }
    TRUE
}

/// GetAclInformation: class 1 the revision (4 bytes), class 2 the sizes
/// (ACE count, bytes in use, bytes free).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetAclInformation(acl: *const u8, info: *mut u32, len: u32, class: u32) -> i32 {
    if acl.is_null() || info.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe {
        match class {
            1 if len >= 4 => *info = *acl as u32,
            2 if len >= 12 => {
                let (v, used) = aces(acl);
                let size = (acl.add(2) as *const u16).read_unaligned() as u32;
                *info = v.len() as u32;
                *info.add(1) = used as u32;
                *info.add(2) = size.saturating_sub(used as u32);
            }
            1 | 2 => return fail(err::INSUFFICIENT_BUFFER, FALSE),
            _ => return fail(err::INVALID_PARAMETER, FALSE),
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsValidAcl(acl: *const u8) -> i32 {
    (!acl.is_null() && unsafe { *acl } >= 2 && unsafe { *acl } <= 4) as i32
}

/// SetEntriesInAcl: an empty ACL (LocalAlloc'd; the caller frees it).
unsafe fn entries_in_acl(new: *mut usize) -> u32 {
    if new.is_null() {
        return err::INVALID_PARAMETER;
    }
    let p = unsafe { crate::LocalAlloc(0x40, 8) } as *mut u8;
    if p.is_null() {
        return err::NOT_ENOUGH_MEMORY;
    }
    unsafe {
        InitializeAcl(p, 8, 2);
        *new = p as usize;
    }
    err::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetEntriesInAclA(_n: u32, _entries: usize, _old: usize, new: *mut usize) -> u32 {
    unsafe { entries_in_acl(new) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetEntriesInAclW(_n: u32, _entries: usize, _old: usize, new: *mut usize) -> u32 {
    unsafe { entries_in_acl(new) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFileSecurityA(_file: usize, _info: u32, _sd: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFileSecurityW(_file: usize, _info: u32, _sd: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetKernelObjectSecurity(_h: u32, _info: u32, _sd: usize) -> i32 {
    TRUE
}

// ---- Account names, privilege names, file security (SQLSTR.DLL, Office
// 2000's Unicode layer, looks every W form up and stops without one) ----

/// The SID of an account name ("Administrators", "Everyone", the user's
/// name, with or without a domain).
fn account_sid(name: &[u8]) -> Option<(&'static [u8], &'static [u8], u32)> {
    let n = match name.iter().rposition(|&c| c == b'\\') {
        Some(i) => &name[i + 1..],
        None => name,
    };
    if n.eq_ignore_ascii_case(b"Administrators") {
        Some((&SID_ADMINS, b"BUILTIN", 4))
    } else if n.eq_ignore_ascii_case(b"Everyone") {
        Some((&SID_EVERYONE, b"", 5))
    } else if n.eq_ignore_ascii_case(&user_name()) {
        Some((&SID_USER, b"RS2", 1))
    } else {
        None
    }
}

unsafe fn lookup_account_name(name: &[u8], sid_out: *mut u8, cb: *mut u32, dom: &mut dyn FnMut(&[u8]) -> i32, use_: *mut u32) -> i32 {
    // ERROR_NONE_MAPPED
    let Some((s, d, u)) = account_sid(name) else { return fail(1332, FALSE) };
    if cb.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let fits = !sid_out.is_null() && unsafe { *cb } as usize >= s.len();
    let dom_ok = dom(d);
    unsafe { *cb = s.len() as u32 };
    if !fits || dom_ok == FALSE {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), sid_out, s.len());
        if !use_.is_null() {
            *use_ = u;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupAccountNameA(_system: *const u8, name: *const u8, sid: *mut u8, cb: *mut u32, dom: *mut u8, cchdom: *mut u32, use_: *mut u32) -> i32 {
    let n = unsafe { crate::cstr(name) }.to_vec();
    unsafe {
        lookup_account_name(
            &n,
            sid,
            cb,
            &mut |d| {
                let r = out_string(d, dom, cchdom);
                if r != FALSE {
                    *cchdom -= 1;
                }
                r
            },
            use_,
        )
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupAccountNameW(_system: *const u16, name: *const u16, sid: *mut u8, cb: *mut u32, dom: *mut u16, cchdom: *mut u32, use_: *mut u32) -> i32 {
    let n = from_wide(unsafe { crate::wstr(name) });
    unsafe {
        lookup_account_name(
            &n,
            sid,
            cb,
            &mut |d| {
                let r = out_string(&to_wide(d), dom, cchdom);
                if r != FALSE {
                    *cchdom -= 1;
                }
                r
            },
            use_,
        )
    }
}

/// The name of a privilege's LUID.
fn privilege_name(luid: *const u32) -> Option<&'static [u8]> {
    if luid.is_null() || unsafe { *luid.add(1) } != 0 {
        return None;
    }
    let v = unsafe { *luid } as usize;
    v.checked_sub(2).and_then(|i| PRIVILEGES.get(i)).copied()
}

/// LookupPrivilegeName: `*cch` is the length without the NUL on success.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupPrivilegeNameA(_system: *const u8, luid: *const u32, name: *mut u8, cch: *mut u32) -> i32 {
    let Some(n) = privilege_name(luid) else { return fail(1313, FALSE) };
    let r = unsafe { out_string(n, name, cch) };
    if r != FALSE {
        unsafe { *cch -= 1 };
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupPrivilegeNameW(_system: *const u16, luid: *const u32, name: *mut u16, cch: *mut u32) -> i32 {
    let Some(n) = privilege_name(luid) else { return fail(1313, FALSE) };
    let r = unsafe { out_string(&to_wide(n), name, cch) };
    if r != FALSE {
        unsafe { *cch -= 1 };
    }
    r
}

/// A privilege's display name: its name less "Se" and "Privilege".
fn display_of(name: &[u8]) -> Option<Vec<u8>> {
    let p = PRIVILEGES.iter().find(|p| p.eq_ignore_ascii_case(name))?;
    let core = p.strip_prefix(b"Se").unwrap_or(p);
    Some(core.strip_suffix(b"Privilege").unwrap_or(core).to_vec())
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupPrivilegeDisplayNameA(_system: *const u8, name: *const u8, buf: *mut u8, cch: *mut u32, lang: *mut u32) -> i32 {
    let Some(d) = display_of(unsafe { crate::cstr(name) }) else { return fail(1313, FALSE) };
    let r = unsafe { out_string(&d, buf, cch) };
    if r != FALSE {
        unsafe {
            *cch -= 1;
            if !lang.is_null() {
                *lang = 0x0409;
            }
        }
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LookupPrivilegeDisplayNameW(_system: *const u16, name: *const u16, buf: *mut u16, cch: *mut u32, lang: *mut u32) -> i32 {
    let Some(d) = display_of(&from_wide(unsafe { crate::wstr(name) })) else { return fail(1313, FALSE) };
    let r = unsafe { out_string(&to_wide(&d), buf, cch) };
    if r != FALSE {
        unsafe {
            *cch -= 1;
            if !lang.is_null() {
                *lang = 0x0409;
            }
        }
    }
    r
}

// Files' descriptors are every object's (sd.rs).

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileSecurityA(_file: *const u8, info: u32, sd: *mut u8, len: u32, needed: *mut u32) -> i32 {
    unsafe { crate::sd::GetKernelObjectSecurity(0, info, sd, len, needed) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileSecurityW(_file: *const u16, info: u32, sd: *mut u8, len: u32, needed: *mut u32) -> i32 {
    unsafe { crate::sd::GetKernelObjectSecurity(0, info, sd, len, needed) }
}

// ---- Audit alarms: access is granted, nothing is audited ----

unsafe fn grant(desired: u32, granted: *mut u32, status: *mut i32, on_close: *mut i32) -> i32 {
    unsafe {
        if !granted.is_null() {
            *granted = desired;
        }
        if !status.is_null() {
            *status = TRUE;
        }
        if !on_close.is_null() {
            *on_close = FALSE;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AccessCheckAndAuditAlarmA(_sub: usize, _id: usize, _ty: usize, _name: usize, _sd: usize, desired: u32, _map: usize, _create: i32, granted: *mut u32, status: *mut i32, on_close: *mut i32) -> i32 {
    unsafe { grant(desired, granted, status, on_close) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AccessCheckAndAuditAlarmW(_sub: usize, _id: usize, _ty: usize, _name: usize, _sd: usize, desired: u32, _map: usize, _create: i32, granted: *mut u32, status: *mut i32, on_close: *mut i32) -> i32 {
    unsafe { grant(desired, granted, status, on_close) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ObjectOpenAuditAlarmA(_sub: usize, _id: usize, _ty: usize, _name: usize, _sd: usize, _token: u32, _desired: u32, _granted: u32, _privs: usize, _create: i32, _access: i32, on_close: *mut i32) -> i32 {
    unsafe { grant(0, core::ptr::null_mut(), core::ptr::null_mut(), on_close) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ObjectOpenAuditAlarmW(_sub: usize, _id: usize, _ty: usize, _name: usize, _sd: usize, _token: u32, _desired: u32, _granted: u32, _privs: usize, _create: i32, _access: i32, on_close: *mut i32) -> i32 {
    unsafe { grant(0, core::ptr::null_mut(), core::ptr::null_mut(), on_close) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ObjectCloseAuditAlarmA(_sub: usize, _id: usize, _on_close: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ObjectCloseAuditAlarmW(_sub: usize, _id: usize, _on_close: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ObjectDeleteAuditAlarmA(_sub: usize, _id: usize, _on_close: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ObjectDeleteAuditAlarmW(_sub: usize, _id: usize, _on_close: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ObjectPrivilegeAuditAlarmA(_sub: usize, _id: usize, _token: u32, _desired: u32, _privs: usize, _granted: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ObjectPrivilegeAuditAlarmW(_sub: usize, _id: usize, _token: u32, _desired: u32, _privs: usize, _granted: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PrivilegedServiceAuditAlarmA(_sub: usize, _service: usize, _token: u32, _privs: usize, _granted: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PrivilegedServiceAuditAlarmW(_sub: usize, _service: usize, _token: u32, _privs: usize, _granted: i32) -> i32 {
    TRUE
}

// ---- Logging on, shutting down ----

/// LogonUser: rs2 has one user and no passwords to check them against;
/// another logon is refused (ERROR_LOGON_FAILURE).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LogonUserA(_user: usize, _domain: usize, _password: usize, _ty: u32, _provider: u32, token: *mut usize) -> i32 {
    if !token.is_null() {
        unsafe { *token = 0 };
    }
    fail(1326, FALSE)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LogonUserW(user: usize, domain: usize, password: usize, ty: u32, provider: u32, token: *mut usize) -> i32 {
    unsafe { LogonUserA(user, domain, password, ty, provider, token) }
}

/// InitiateSystemShutdown: programs do not shut rs2 down
/// (ERROR_PRIVILEGE_NOT_HELD).
#[unsafe(no_mangle)]
pub extern "stdcall" fn InitiateSystemShutdownA(_machine: usize, _msg: usize, _timeout: u32, _force: i32, reboot: i32) -> i32 {
    shutdown(reboot)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitiateSystemShutdownW(_machine: usize, _msg: usize, _timeout: u32, _force: i32, reboot: i32) -> i32 {
    shutdown(reboot)
}

/// InitiateSystemShutdown: rs2 is not turned off or restarted for a
/// Windows program; a restart does what the next logon would (logon.rs).
fn shutdown(reboot: i32) -> i32 {
    if reboot == 0 {
        return fail(1314, FALSE);
    }
    crate::logon::Rs2RunLogon();
    TRUE
}

/// AbortSystemShutdown: none is in progress (ERROR_NO_SHUTDOWN_IN_PROGRESS).
#[unsafe(no_mangle)]
pub extern "stdcall" fn AbortSystemShutdownA(_machine: usize) -> i32 {
    fail(1116, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AbortSystemShutdownW(_machine: usize) -> i32 {
    fail(1116, FALSE)
}

// ---- CreateProcessAsUser: rs2 has one user, so the token's user is the
// caller's and this is CreateProcess ----

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateProcessA"]
    fn k_CreateProcessA(app: usize, cmd: usize, pa: usize, ta: usize, inherit: i32, flags: u32, env: usize, dir: usize, si: usize, pi: usize) -> i32;
    #[link_name = "W32KERN.Rs2W32Integrity"]
    fn Rs2W32Integrity() -> u32;
    #[link_name = "W32KERN.Rs2W32NextIntegrity"]
    fn Rs2W32NextIntegrity(level: u32);
    #[link_name = "W32KERN.CreateProcessW"]
    fn k_CreateProcessW(app: usize, cmd: usize, pa: usize, ta: usize, inherit: i32, flags: u32, env: usize, dir: usize, si: usize, pi: usize) -> i32;
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateProcessAsUserA(token: u32, app: usize, cmd: usize, pa: usize, ta: usize, inherit: i32, flags: u32, env: usize, dir: usize, si: usize, pi: usize) -> i32 {
    unsafe {
        Rs2W32NextIntegrity(level(token));
        k_CreateProcessA(app, cmd, pa, ta, inherit, flags, env, dir, si, pi)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateProcessAsUserW(token: u32, app: usize, cmd: usize, pa: usize, ta: usize, inherit: i32, flags: u32, env: usize, dir: usize, si: usize, pi: usize) -> i32 {
    unsafe {
        Rs2W32NextIntegrity(level(token));
        k_CreateProcessW(app, cmd, pa, ta, inherit, flags, env, dir, si, pi)
    }
}

/// CreateProcessWithTokenW(token, logon flags, program, command line,
/// flags, environment, directory, startup, process): there is one user.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateProcessWithTokenW(token: u32, _logon: u32, app: usize, cmd: usize, flags: u32, env: usize, dir: usize, si: usize, pi: usize) -> i32 {
    unsafe {
        Rs2W32NextIntegrity(level(token));
        k_CreateProcessW(app, cmd, 0, 0, 0, flags, env, dir, si, pi)
    }
}

/// CreateWellKnownSid: the well-known SIDs that need no domain (Everyone,
/// the NT AUTHORITY ones, BUILTIN's groups). A domain's (WinAccount*)
/// are refused (ERROR_INVALID_PARAMETER): rs2 has no domain.
fn well_known(ty: u32) -> Option<(u8, &'static [u32])> {
    Some(match ty {
        0 => (0, &[0]),
        1 => (1, &[0]),
        2 => (2, &[0]),
        3 => (3, &[0]),
        4 => (3, &[1]),
        5 => (3, &[2]),
        6 => (3, &[3]),
        7 => (5, &[]),
        8 => (5, &[1]),
        9 => (5, &[2]),
        10 => (5, &[3]),
        11 => (5, &[4]),
        12 => (5, &[6]),
        13 => (5, &[7]),
        14 => (5, &[8]),
        15 => (5, &[9]),
        16 => (5, &[10]),
        17 => (5, &[11]),
        18 => (5, &[12]),
        19 => (5, &[13]),
        20 => (5, &[14]),
        21 => (5, &[1000]),
        22 => (5, &[18]),
        23 => (5, &[19]),
        24 => (5, &[20]),
        25 => (5, &[32]),
        26 => (5, &[32, 544]),
        27 => (5, &[32, 545]),
        28 => (5, &[32, 546]),
        29 => (5, &[32, 547]),
        30 => (5, &[32, 548]),
        31 => (5, &[32, 549]),
        32 => (5, &[32, 550]),
        33 => (5, &[32, 551]),
        34 => (5, &[32, 552]),
        _ => return None,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateWellKnownSid(ty: u32, _domain: *const u8, sid_out: *mut u8, cb: *mut u32) -> i32 {
    let Some((auth, subs)) = well_known(ty) else { return fail(err::INVALID_PARAMETER, FALSE) };
    if cb.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let size = 8 + 4 * subs.len();
    if sid_out.is_null() || (unsafe { *cb } as usize) < size {
        unsafe { *cb = size as u32 };
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    let mut b = alloc::vec![1u8, subs.len() as u8, 0, 0, 0, 0, 0, auth];
    for s in subs {
        b.extend_from_slice(&s.to_le_bytes());
    }
    unsafe {
        core::ptr::copy_nonoverlapping(b.as_ptr(), sid_out, size);
        *cb = size as u32;
    }
    TRUE
}

/// IsWellKnownSid: is it WELL_KNOWN_SID_TYPE `ty`?
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsWellKnownSid(p: *const u8, ty: u32) -> i32 {
    if p.is_null() || unsafe { IsValidSid(p) } == 0 {
        return FALSE;
    }
    let mut b = [0u8; 68];
    let mut n = 68;
    (unsafe { CreateWellKnownSid(ty, core::ptr::null(), b.as_mut_ptr(), &mut n) } != 0 && unsafe { sid(p) == sid(b.as_ptr()) }) as i32
}

/// GetCurrentHwProfile: one hardware profile, undocked
/// (DOCKINFO_UNDOCKED), with a fixed GUID. HW_PROFILE_INFO: dwDockInfo,
/// szHwProfileGuid[39], szHwProfileName[80].
const HW_GUID: &[u8] = b"{8c0e2b4a-6f3d-4b1e-9a7c-52a5f1e0b2d6}";
const HW_NAME: &[u8] = b"Profile 1";

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentHwProfileA(info: *mut u8) -> i32 {
    if info.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe {
        core::ptr::write_bytes(info, 0, 4 + 39 + 80);
        (info as *mut u32).write_unaligned(1);
        core::ptr::copy_nonoverlapping(HW_GUID.as_ptr(), info.add(4), HW_GUID.len());
        core::ptr::copy_nonoverlapping(HW_NAME.as_ptr(), info.add(43), HW_NAME.len());
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentHwProfileW(info: *mut u8) -> i32 {
    if info.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe {
        core::ptr::write_bytes(info, 0, 4 + 2 * (39 + 80));
        (info as *mut u32).write_unaligned(1);
        let g = info.add(4) as *mut u16;
        for (i, &c) in HW_GUID.iter().enumerate() {
            g.add(i).write_unaligned(c as u16);
        }
        let n = info.add(4 + 78) as *mut u16;
        for (i, &c) in HW_NAME.iter().enumerate() {
            n.add(i).write_unaligned(c as u16);
        }
    }
    TRUE
}

/// AccessCheck: granted, as everything is; MAXIMUM_ALLOWED is all the
/// object's rights (its GENERIC_MAPPING's last).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AccessCheck(_sd: usize, _token: u32, desired: u32, map: *const u32, _privs: usize, _privs_len: usize, granted: *mut u32, status: *mut i32) -> i32 {
    let d = if desired & 0x0200_0000 != 0 && !map.is_null() { unsafe { *map.add(3) } } else { desired };
    unsafe { grant(d, granted, status, core::ptr::null_mut()) }
}

/// The client of a pipe is the one user there is.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImpersonateNamedPipeClient(_pipe: u32) -> i32 {
    impersonate(true)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNamedSecurityInfoA(_name: usize, _ty: u32, info: u32, owner: *mut usize, group: *mut usize, dacl: *mut usize, sacl: *mut usize, sd: *mut usize) -> u32 {
    unsafe { crate::sd::GetSecurityInfo(0, 0, info, owner, group, dacl, sacl, sd) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNamedSecurityInfoW(_name: usize, _ty: u32, info: u32, owner: *mut usize, group: *mut usize, dacl: *mut usize, sacl: *mut usize, sd: *mut usize) -> u32 {
    unsafe { crate::sd::GetSecurityInfo(0, 0, info, owner, group, dacl, sacl, sd) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetNamedSecurityInfoA(_name: usize, _ty: u32, _info: u32, _owner: usize, _group: usize, _dacl: usize, _sacl: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetNamedSecurityInfoW(_name: usize, _ty: u32, _info: u32, _owner: usize, _group: usize, _dacl: usize, _sacl: usize) -> u32 {
    0
}

// ---- The local security authority ----

const LSA_POLICY: u32 = 0x7ead_0002;
const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_NO_MEMORY: u32 = 0xc000_0017;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LsaOpenPolicy(_system: usize, _attrs: usize, _access: u32, h: *mut usize) -> u32 {
    if h.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe { *h = LSA_POLICY as usize };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LsaClose(h: u32) -> u32 {
    if h == LSA_POLICY { 0 } else { STATUS_INVALID_HANDLE }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LsaFreeMemory(p: usize) -> u32 {
    unsafe { LocalFree(p) };
    0
}

/// The computer is in no domain: PolicyPrimaryDomainInformation (3) is
/// its workgroup, with no SID, PolicyDnsDomainInformation (12) the same
/// with no DNS names, PolicyAccountDomainInformation (5) the computer's
/// own accounts. The strings are in the same block.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LsaQueryInformationPolicy(h: u32, class: u32, out: *mut usize) -> u32 {
    if h != LSA_POLICY {
        return STATUS_INVALID_HANDLE;
    }
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    const PTR: u32 = size_of::<usize>() as u32;
    const UNICODE_STRING: u32 = 2 * PTR;
    let (name, head, sid): (Vec<u8>, u32, &[u8]) = match class {
        3 => (b"WORKGROUP".to_vec(), UNICODE_STRING + PTR, &[]),
        12 => (b"WORKGROUP".to_vec(), 3 * UNICODE_STRING + 16 + PTR, &[]),
        // The user's SID less the user: S-1-5-21-1-1-1.
        5 => (computer_name(), UNICODE_STRING + PTR, &SID_USER[..24]),
        _ => return STATUS_INVALID_PARAMETER,
    };
    let w = to_wide(&name);
    let n = w.len() as u32 * 2;
    let p = unsafe { crate::LocalAlloc(0x40, (head + sid.len() as u32 + n + 2) as usize) };
    if p == 0 {
        return STATUS_NO_MEMORY;
    }
    let at = p + head as usize + (sid.len() as u32) as usize;
    unsafe {
        (p as *mut u16).write(n as u16);
        (p as *mut u16).add(1).write(n as u16 + 2);
        (p as *mut usize).add(1).write(at);
        core::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, at as *mut u8, n as usize);
        if !sid.is_empty() {
            let s = (p + head as usize) as *mut u8;
            core::ptr::copy_nonoverlapping(sid.as_ptr(), s, sid.len());
            s.add(1).write(4);
            (p as *mut usize).add(2).write(s as usize);
        }
        *out = p as usize;
    }
    0
}

fn computer_name() -> Vec<u8> {
    let mut p = core::ptr::null();
    if unsafe { os2::DosScanEnv(b"HOSTNAME\0".as_ptr(), &mut p) } == 0 && !p.is_null() {
        return unsafe { crate::cstr(p) }.iter().take(15).map(|c| c.to_ascii_uppercase()).collect();
    }
    b"RS2".to_vec()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LsaNtStatusToWinError(s: u32) -> u32 {
    match s {
        0 => 0,
        0xc000_0022 => 5,
        STATUS_INVALID_HANDLE => 6,
        STATUS_INVALID_PARAMETER => 87,
        STATUS_NO_MEMORY => 1455,
        0xc000_0034 => 2,
        // ERROR_MR_MID_NOT_FOUND
        _ => 317,
    }
}
