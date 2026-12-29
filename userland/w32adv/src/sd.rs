//! Security descriptors, kept and read back as programs give them
//! (absolute and self-relative ones, SDDL text), though nothing in rs2
//! enforces them.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::security::{SID_ADMINS, SID_USER};
use crate::{err, fail, LocalAlloc, FALSE, TRUE};

// SECURITY_DESCRIPTOR_CONTROL
const DACL_PRESENT: u16 = 0x0004;
const DACL_DEFAULTED: u16 = 0x0008;
const SACL_PRESENT: u16 = 0x0010;
const SACL_DEFAULTED: u16 = 0x0020;
const OWNER_DEFAULTED: u16 = 0x0001;
const GROUP_DEFAULTED: u16 = 0x0002;
const SELF_RELATIVE: u16 = 0x8000;

// The parts' places in a self-relative descriptor.
const OWNER: usize = 4;
const GROUP: usize = 8;
const SACL: usize = 12;
const DACL: usize = 16;

/// Where an absolute descriptor has the address of part `at`: a pointer
/// for each, in the same order.
fn place(at: usize) -> usize {
    const HEAD: usize = size_of::<usize>();
    HEAD + (at / 4 - 1) * size_of::<usize>()
}

/// An absolute descriptor's size.
const ABSOLUTE: usize = 5 * size_of::<usize>();

unsafe fn control(sd: usize) -> u16 {
    unsafe { ((sd + 2) as *const u16).read_unaligned() }
}

unsafe fn set_control(sd: usize, clear: u16, set: u16) {
    unsafe { ((sd + 2) as *mut u16).write_unaligned(control(sd) & !clear | set) }
}

/// The address of a part, 0 for none.
unsafe fn part(sd: usize, at: usize) -> usize {
    unsafe {
        if control(sd) & SELF_RELATIVE != 0 {
            let v = ((sd + at) as *const u32).read_unaligned() as usize;
            if v != 0 { sd + v } else { 0 }
        } else {
            ((sd + place(at)) as *const usize).read_unaligned()
        }
    }
}

unsafe fn sid_bytes<'a>(p: usize) -> &'a [u8] {
    if p == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p as *const u8, 8 + 4 * *((p + 1) as *const u8) as usize) } }
}

unsafe fn acl_bytes<'a>(p: usize) -> &'a [u8] {
    if p == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p as *const u8, ((p + 2) as *const u16).read_unaligned() as usize) } }
}

/// A self-relative descriptor of these parts (empty ones absent; `flags`
/// say which ACLs are present though NULL).
fn build(flags: u16, owner: &[u8], group: &[u8], sacl: &[u8], dacl: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8; 20];
    v[0] = 1;
    v[2..4].copy_from_slice(&(flags | SELF_RELATIVE).to_le_bytes());
    for (at, p) in [(OWNER, owner), (GROUP, group), (SACL, sacl), (DACL, dacl)] {
        if !p.is_empty() {
            let here = v.len() as u32;
            v[at as usize..at as usize + 4].copy_from_slice(&here.to_le_bytes());
            v.extend(p);
            v.resize(v.len().next_multiple_of(4), 0);
        }
    }
    v
}

/// `sd`'s self-relative form.
unsafe fn relative(sd: usize) -> Vec<u8> {
    unsafe {
        let c = control(sd);
        let sacl = if c & SACL_PRESENT != 0 { acl_bytes(part(sd, SACL)) } else { &[] };
        let dacl = if c & DACL_PRESENT != 0 { acl_bytes(part(sd, DACL)) } else { &[] };
        build(c & !SELF_RELATIVE, sid_bytes(part(sd, OWNER)), sid_bytes(part(sd, GROUP)), sacl, dacl)
    }
}

unsafe fn local(b: &[u8]) -> usize {
    let p = unsafe { LocalAlloc(0x40, (b.len() as u32) as usize) };
    if p != 0 {
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len()) };
    }
    p
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeSecurityDescriptor(sd: *mut u8, _rev: u32) -> i32 {
    if sd.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe {
        core::ptr::write_bytes(sd, 0, ABSOLUTE);
        *sd = 1;
    }
    TRUE
}

/// Set a part of an absolute descriptor.
unsafe fn put(sd: usize, at: usize, v: usize, clear: u16, set: u16) -> i32 {
    unsafe {
        if sd == 0 || control(sd) & SELF_RELATIVE != 0 {
            // ERROR_INVALID_SECURITY_DESCR
            return fail(1338, FALSE);
        }
        ((sd + place(at)) as *mut usize).write_unaligned(v);
        set_control(sd, clear, set);
    }
    TRUE
}

fn on(flag: i32, bit: u16) -> u16 {
    if flag != 0 { bit } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetSecurityDescriptorDacl(sd: usize, present: i32, acl: usize, defaulted: i32) -> i32 {
    unsafe { put(sd, DACL, if present != 0 { acl } else { 0 }, DACL_PRESENT | DACL_DEFAULTED, on(present, DACL_PRESENT) | on(defaulted, DACL_DEFAULTED)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetSecurityDescriptorSacl(sd: usize, present: i32, acl: usize, defaulted: i32) -> i32 {
    unsafe { put(sd, SACL, if present != 0 { acl } else { 0 }, SACL_PRESENT | SACL_DEFAULTED, on(present, SACL_PRESENT) | on(defaulted, SACL_DEFAULTED)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetSecurityDescriptorOwner(sd: usize, sid: usize, defaulted: i32) -> i32 {
    unsafe { put(sd, OWNER, sid, OWNER_DEFAULTED, on(defaulted, OWNER_DEFAULTED)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetSecurityDescriptorGroup(sd: usize, sid: usize, defaulted: i32) -> i32 {
    unsafe { put(sd, GROUP, sid, GROUP_DEFAULTED, on(defaulted, GROUP_DEFAULTED)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetSecurityDescriptorControl(sd: usize, mask: u16, bits: u16) -> i32 {
    unsafe { set_control(sd, mask, bits & mask) };
    TRUE
}

unsafe fn get_acl(sd: usize, at: usize, flags: (u16, u16), present: *mut i32, acl: *mut usize, defaulted: *mut i32) -> i32 {
    if sd == 0 {
        return fail(1338, FALSE);
    }
    unsafe {
        let c = control(sd);
        let there = c & flags.0 != 0;
        if !present.is_null() {
            *present = there as i32;
        }
        if !acl.is_null() {
            *acl = if there { part(sd, at) } else { 0 };
        }
        if !defaulted.is_null() {
            *defaulted = (c & flags.1 != 0) as i32;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSecurityDescriptorDacl(sd: usize, present: *mut i32, acl: *mut usize, defaulted: *mut i32) -> i32 {
    unsafe { get_acl(sd, DACL, (DACL_PRESENT, DACL_DEFAULTED), present, acl, defaulted) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSecurityDescriptorSacl(sd: usize, present: *mut i32, acl: *mut usize, defaulted: *mut i32) -> i32 {
    unsafe { get_acl(sd, SACL, (SACL_PRESENT, SACL_DEFAULTED), present, acl, defaulted) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSecurityDescriptorOwner(sd: usize, sid: *mut usize, defaulted: *mut i32) -> i32 {
    unsafe { get_acl(sd, OWNER, (0xffff, OWNER_DEFAULTED), core::ptr::null_mut(), core::ptr::null_mut(), defaulted) };
    unsafe { *sid = part(sd, OWNER) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSecurityDescriptorGroup(sd: usize, sid: *mut usize, defaulted: *mut i32) -> i32 {
    unsafe { get_acl(sd, GROUP, (0xffff, GROUP_DEFAULTED), core::ptr::null_mut(), core::ptr::null_mut(), defaulted) };
    unsafe { *sid = part(sd, GROUP) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSecurityDescriptorControl(sd: usize, bits: *mut u16, revision: *mut u32) -> i32 {
    unsafe {
        *bits = control(sd);
        *revision = 1;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsValidSecurityDescriptor(sd: usize) -> i32 {
    (sd != 0 && unsafe { *(sd as *const u8) } == 1) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSecurityDescriptorLength(sd: usize) -> u32 {
    if sd == 0 { 0 } else { unsafe { relative(sd) }.len() as u32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MakeSelfRelativeSD(sd: usize, out: *mut u8, len: *mut u32) -> i32 {
    let v = unsafe { relative(sd) };
    let room = unsafe { len.replace(v.len() as u32) } as usize;
    if room < v.len() || out.is_null() {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), out, v.len()) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MakeAbsoluteSD(sd: usize, out: *mut u8, len: *mut u32, dacl: *mut u8, dacl_len: *mut u32, sacl: *mut u8, sacl_len: *mut u32, owner: *mut u8, owner_len: *mut u32, group: *mut u8, group_len: *mut u32) -> i32 {
    unsafe {
        let parts = [
            (DACL, acl_bytes(part(sd, DACL)), dacl, dacl_len),
            (SACL, acl_bytes(part(sd, SACL)), sacl, sacl_len),
            (OWNER, sid_bytes(part(sd, OWNER)), owner, owner_len),
            (GROUP, sid_bytes(part(sd, GROUP)), group, group_len),
        ];
        let mut fits = len.replace(ABSOLUTE as u32) as usize >= ABSOLUTE && !out.is_null();
        for (_, b, to, n) in &parts {
            fits &= n.replace(b.len() as u32) as usize >= b.len() && (b.is_empty() || !to.is_null());
        }
        if !fits {
            return fail(err::INSUFFICIENT_BUFFER, FALSE);
        }
        core::ptr::write_bytes(out, 0, ABSOLUTE);
        *out = 1;
        (out.add(2) as *mut u16).write_unaligned(control(sd) & !SELF_RELATIVE);
        for (at, b, to, _) in parts {
            if !b.is_empty() {
                core::ptr::copy_nonoverlapping(b.as_ptr(), to, b.len());
                (out.add(place(at)) as *mut usize).write_unaligned(to as usize);
            }
        }
    }
    TRUE
}

// ---- SDDL: "O:BAG:SYD:PAI(A;OICI;FA;;;BA)" ----

/// Names of SIDs: authority and sub-authorities.
const ALIASES: [(&str, u8, &[u32]); 28] = [
    ("WD", 1, &[0]),
    ("CO", 3, &[0]),
    ("CG", 3, &[1]),
    ("OW", 3, &[4]),
    ("NU", 5, &[2]),
    ("IU", 5, &[4]),
    ("SU", 5, &[6]),
    ("AN", 5, &[7]),
    ("ED", 5, &[9]),
    ("PS", 5, &[10]),
    ("AU", 5, &[11]),
    ("RC", 5, &[12]),
    ("SY", 5, &[18]),
    ("LS", 5, &[19]),
    ("NS", 5, &[20]),
    ("BA", 5, &[32, 544]),
    ("BU", 5, &[32, 545]),
    ("BG", 5, &[32, 546]),
    ("PU", 5, &[32, 547]),
    ("AO", 5, &[32, 548]),
    ("SO", 5, &[32, 549]),
    ("PO", 5, &[32, 550]),
    ("BO", 5, &[32, 551]),
    ("RE", 5, &[32, 552]),
    ("RU", 5, &[32, 554]),
    ("RD", 5, &[32, 555]),
    ("NO", 5, &[32, 556]),
    ("LA", 5, &[21, 1, 1, 1, 500]),
];

const ACE_TYPES: [(&str, u8); 4] = [("A", 0), ("D", 1), ("AU", 2), ("AL", 3)];
const ACE_FLAGS: [(&str, u8); 7] = [("OI", 1), ("CI", 2), ("NP", 4), ("IO", 8), ("ID", 0x10), ("SA", 0x40), ("FA", 0x80)];
const RIGHTS: [(&str, u32); 24] = [
    ("GA", 0x1000_0000),
    ("GX", 0x2000_0000),
    ("GW", 0x4000_0000),
    ("GR", 0x8000_0000),
    ("FA", 0x1f_01ff),
    ("FR", 0x12_0089),
    ("FW", 0x12_0116),
    ("FX", 0x12_00a0),
    ("KA", 0xf_003f),
    ("KR", 0x2_0019),
    ("KW", 0x2_0006),
    ("SD", 0x1_0000),
    ("RC", 0x2_0000),
    ("WD", 0x4_0000),
    ("WO", 0x8_0000),
    ("CC", 1),
    ("DC", 2),
    ("LC", 4),
    ("SW", 8),
    ("RP", 0x10),
    ("WP", 0x20),
    ("DT", 0x40),
    ("LO", 0x80),
    ("CR", 0x100),
];

fn sid(authority: u8, subs: &[u32]) -> Vec<u8> {
    let mut v = vec![1, subs.len() as u8, 0, 0, 0, 0, 0, authority];
    subs.iter().for_each(|s| v.extend(s.to_le_bytes()));
    v
}

fn parse_sid(s: &str) -> Option<Vec<u8>> {
    if let Some(a) = ALIASES.iter().find(|a| a.0.eq_ignore_ascii_case(s)) {
        return Some(sid(a.1, a.2));
    }
    let rest = s.strip_prefix("S-1-").or_else(|| s.strip_prefix("s-1-"))?;
    let mut it = rest.split('-').map(|n| match n.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(h, 16).ok(),
        None => n.parse::<u32>().ok(),
    });
    let authority = it.next()??;
    let subs: Option<Vec<u32>> = it.collect();
    Some(sid(authority as u8, &subs?))
}

fn parse_rights(s: &str) -> Option<u32> {
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        return u32::from_str_radix(h, 16).ok();
    }
    if let Ok(n) = s.parse() {
        return Some(n);
    }
    pairs(s)?.iter().try_fold(0, |m, p| Some(m | RIGHTS.iter().find(|r| r.0 == *p)?.1))
}

fn pairs(s: &str) -> Option<Vec<&str>> {
    (0..s.len().div_ceil(2)).map(|i| s.get(2 * i..2 * i + 2)).collect()
}

/// "FLAGS(ace)(ace)...": the control's bits (DACL's) and the ACL.
fn parse_acl(s: &str) -> Option<(u16, Vec<u8>)> {
    let (flags, list) = s.split_at(s.find('(').unwrap_or(s.len()));
    let mut bits = 0;
    let mut f = flags.trim();
    while !f.is_empty() {
        let (b, n) = if f.starts_with("AR") {
            (0x100, 2)
        } else if f.starts_with("AI") {
            (0x400, 2)
        } else if f.starts_with('P') {
            (0x1000, 1)
        } else {
            return None;
        };
        bits |= b;
        f = f[n..].trim_start();
    }
    let (mut body, mut n) = (Vec::new(), 0u16);
    for ace in list.split('(').skip(1) {
        let ace = ace.split(')').next()?;
        let p: Vec<&str> = ace.split(';').map(|x| x.trim()).collect();
        if p.len() < 6 {
            return None;
        }
        let ty = ACE_TYPES.iter().find(|t| t.0 == p[0])?.1;
        let fl = pairs(p[1])?.iter().try_fold(0u8, |m, x| Some(m | ACE_FLAGS.iter().find(|r| r.0 == *x)?.1))?;
        let who = parse_sid(p[5])?;
        body.extend([ty, fl]);
        body.extend((8 + who.len() as u16).to_le_bytes());
        body.extend(parse_rights(p[2])?.to_le_bytes());
        body.extend(who);
        n += 1;
    }
    let mut v = vec![2u8, 0];
    v.extend((8 + body.len() as u16).to_le_bytes());
    v.extend(n.to_le_bytes());
    v.extend([0, 0]);
    v.extend(body);
    Some((bits, v))
}

fn parse(s: &str) -> Option<Vec<u8>> {
    // The parts start with a letter and a colon (not in an ACE).
    let mut starts = Vec::new();
    let b = s.as_bytes();
    let mut depth = 0;
    for i in 0..b.len() {
        match b[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b':' if depth == 0 && i > 0 => starts.push(i - 1),
            _ => {}
        }
    }
    let (mut owner, mut group, mut sacl, mut dacl, mut flags) = (vec![], vec![], vec![], vec![], 0);
    for (k, &at) in starts.iter().enumerate() {
        let text = s.get(at + 2..starts.get(k + 1).copied().unwrap_or(s.len()))?.trim();
        match b[at].to_ascii_uppercase() {
            b'O' => owner = parse_sid(text)?,
            b'G' => group = parse_sid(text)?,
            b'D' => {
                let (f, a) = if text.starts_with("NO_ACCESS_CONTROL") { (0, vec![]) } else { parse_acl(text)? };
                flags |= f | DACL_PRESENT;
                dacl = a;
            }
            b'S' => {
                let (f, a) = parse_acl(text)?;
                flags |= f << 1 | SACL_PRESENT;
                sacl = a;
            }
            _ => return None,
        }
    }
    if starts.is_empty() && !s.trim().is_empty() {
        return None;
    }
    Some(build(flags, &owner, &group, &sacl, &dacl))
}

fn show_sid(s: &[u8]) -> String {
    let subs: Vec<u32> = s[8..].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    match ALIASES.iter().find(|a| a.1 == s[7] && a.2 == subs) {
        Some(a) => a.0.into(),
        None => subs.iter().fold(alloc::format!("S-1-{}", s[7]), |t, n| alloc::format!("{t}-{n}")),
    }
}

fn show_acl(a: &[u8], flags: u16) -> String {
    let mut t = String::new();
    for (bit, n) in [(0x1000, "P"), (0x100, "AR"), (0x400, "AI")] {
        if flags & bit != 0 {
            t.push_str(n);
        }
    }
    if a.is_empty() {
        t.push_str("NO_ACCESS_CONTROL");
    }
    let mut at = 8;
    while at + 8 < a.len() {
        let n = u16::from_le_bytes([a[at + 2], a[at + 3]]) as usize;
        let Some(ace) = a.get(at..at + n.max(16)) else { break };
        let Some(ty) = ACE_TYPES.iter().find(|x| x.1 == ace[0]) else { break };
        let mask = u32::from_le_bytes(ace[4..8].try_into().unwrap());
        t.push('(');
        t.push_str(ty.0);
        t.push(';');
        ACE_FLAGS.iter().filter(|f| ace[1] & f.1 != 0).for_each(|f| t.push_str(f.0));
        t.push(';');
        match RIGHTS.iter().find(|r| r.1 == mask) {
            Some(r) => t.push_str(r.0),
            None => t.push_str(&alloc::format!("{mask:#x}")),
        }
        t.push_str(";;;");
        t.push_str(&show_sid(&ace[8..8 + 8 + 4 * ace[9] as usize]));
        t.push(')');
        at += n;
    }
    t
}

unsafe fn show(sd: usize, info: u32) -> String {
    let mut t = String::new();
    unsafe {
        let c = control(sd);
        for (bit, at, n) in [(1, OWNER, "O:"), (2, GROUP, "G:")] {
            if info & bit != 0 && part(sd, at) != 0 {
                t.push_str(n);
                t.push_str(&show_sid(sid_bytes(part(sd, at))));
            }
        }
        if info & 4 != 0 && c & DACL_PRESENT != 0 {
            t.push_str("D:");
            t.push_str(&show_acl(acl_bytes(part(sd, DACL)), c));
        }
        if info & 8 != 0 && c & SACL_PRESENT != 0 {
            t.push_str("S:");
            t.push_str(&show_acl(acl_bytes(part(sd, SACL)), c >> 1));
        }
    }
    t
}

unsafe fn from_sddl(s: &str, out: *mut usize, len: *mut u32) -> i32 {
    // ERROR_INVALID_ACL
    let Some(v) = parse(s) else { return fail(1336, FALSE) };
    unsafe {
        *out = local(&v);
        if !len.is_null() {
            *len = v.len() as u32;
        }
        if *out == 0 { fail(err::NOT_ENOUGH_MEMORY, FALSE) } else { TRUE }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertStringSecurityDescriptorToSecurityDescriptorA(s: *const u8, _rev: u32, out: *mut usize, len: *mut u32) -> i32 {
    if s.is_null() || out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { from_sddl(&String::from_utf8_lossy(crate::cstr(s)), out, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertStringSecurityDescriptorToSecurityDescriptorW(s: *const u16, _rev: u32, out: *mut usize, len: *mut u32) -> i32 {
    if s.is_null() || out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { from_sddl(&String::from_utf16_lossy(crate::wstr(s)), out, len) }
}

unsafe fn to_sddl(sd: usize, info: u32, out: *mut usize, len: *mut u32, wide: bool) -> i32 {
    if sd == 0 || out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let mut t = unsafe { show(sd, info) };
    t.push('\0');
    let b: Vec<u8> = if wide { t.encode_utf16().flat_map(|c| c.to_le_bytes()).collect() } else { t.clone().into_bytes() };
    unsafe {
        *out = local(&b);
        if !len.is_null() {
            *len = t.len() as u32;
        }
        if *out == 0 { fail(err::NOT_ENOUGH_MEMORY, FALSE) } else { TRUE }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertSecurityDescriptorToStringSecurityDescriptorA(sd: usize, _rev: u32, info: u32, out: *mut usize, len: *mut u32) -> i32 {
    unsafe { to_sddl(sd, info, out, len, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertSecurityDescriptorToStringSecurityDescriptorW(sd: usize, _rev: u32, info: u32, out: *mut usize, len: *mut u32) -> i32 {
    unsafe { to_sddl(sd, info, out, len, true) }
}

unsafe fn string_sid(s: &str, out: *mut usize) -> i32 {
    // ERROR_INVALID_SID
    let Some(v) = parse_sid(s) else { return fail(1337, FALSE) };
    unsafe { *out = local(&v) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertStringSidToSidA(s: *const u8, out: *mut usize) -> i32 {
    unsafe { string_sid(&String::from_utf8_lossy(crate::cstr(s)), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConvertStringSidToSidW(s: *const u16, out: *mut usize) -> i32 {
    unsafe { string_sid(&String::from_utf16_lossy(crate::wstr(s)), out) }
}

// ---- Objects' descriptors ----

/// What every object's descriptor is: owned by Administrators, everyone
/// having all access.
fn object(info: u32) -> Vec<u8> {
    let owner = if info & 1 != 0 { &SID_ADMINS[..] } else { &[] };
    let group = if info & 2 != 0 { &SID_USER[..] } else { &[] };
    let (flags, dacl) = if info & 4 != 0 { (DACL_PRESENT, parse_acl("(A;OICI;GA;;;WD)").unwrap().1) } else { (0, Vec::new()) };
    build(flags, owner, group, &[], &dacl)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetKernelObjectSecurity(_h: u32, info: u32, sd: *mut u8, len: u32, needed: *mut u32) -> i32 {
    let v = object(info);
    if !needed.is_null() {
        unsafe { *needed = v.len() as u32 };
    }
    if sd.is_null() || (len as usize) < v.len() {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), sd, v.len()) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSecurityInfo(_h: u32, _ty: u32, info: u32, owner: *mut usize, group: *mut usize, dacl: *mut usize, sacl: *mut usize, sd: *mut usize) -> u32 {
    let p = unsafe { local(&object(info)) };
    if p == 0 {
        return err::NOT_ENOUGH_MEMORY;
    }
    for (q, at) in [(owner, OWNER), (group, GROUP), (dacl, DACL), (sacl, SACL)] {
        if !q.is_null() {
            unsafe { *q = part(p, at) };
        }
    }
    if !sd.is_null() {
        unsafe { *sd = p };
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetSecurityInfo(_h: u32, _ty: u32, _info: u32, _owner: usize, _group: usize, _dacl: usize, _sacl: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceObjectSecurity(h: u32, info: u32, sd: *mut u8, len: u32, needed: *mut u32) -> i32 {
    unsafe { GetKernelObjectSecurity(h, info, sd, len, needed) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetServiceObjectSecurity(_h: u32, _info: u32, _sd: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MapGenericMask(mask: *mut u32, map: *const u32) {
    unsafe {
        let m = *mask;
        let add = (0..4).filter(|i| m & 0x8000_0000 >> i != 0).fold(0, |a, i| a | *map.add(i));
        *mask = m & 0x0fff_ffff | add;
    }
}

#[repr(C)]
pub struct Trustee {
    multiple: usize,
    operation: u32,
    form: u32,
    ty: u32,
    name: usize,
}

/// BuildTrusteeWithSid: a TRUSTEE (TRUSTEE_IS_SID) of a SID.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildTrusteeWithSidW(t: *mut Trustee, who: usize) {
    unsafe { t.write(Trustee { multiple: 0, operation: 0, form: 0, ty: 0, name: who }) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildTrusteeWithSidA(t: *mut Trustee, who: usize) {
    unsafe { BuildTrusteeWithSidW(t, who) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildTrusteeWithNameW(t: *mut Trustee, name: usize) {
    unsafe { t.write(Trustee { multiple: 0, operation: 0, form: 1, ty: 0, name }) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildTrusteeWithNameA(t: *mut Trustee, name: usize) {
    unsafe { BuildTrusteeWithNameW(t, name) };
}

/// EXPLICIT_ACCESS: the permissions, the mode, the inheritance, the
/// trustee's name.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildExplicitAccessWithNameW(e: *mut u32, name: usize, access: u32, mode: u32, inherit: u32) {
    unsafe {
        (e as *mut [u32; 3]).write([access, mode, inherit]);
        BuildTrusteeWithNameW((e as *mut u8).add(12usize.next_multiple_of(size_of::<usize>())) as *mut Trustee, name);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildExplicitAccessWithNameA(e: *mut u32, name: usize, access: u32, mode: u32, inherit: u32) {
    unsafe { BuildExplicitAccessWithNameW(e, name, access, mode, inherit) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegGetKeySecurity(h: u32, info: u32, sd: *mut u8, len: *mut u32) -> u32 {
    let room = unsafe { *len };
    if unsafe { GetKernelObjectSecurity(h, info, sd, room, len) } == TRUE { 0 } else { err::INSUFFICIENT_BUFFER }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegSetKeySecurity(_h: u32, _info: u32, _sd: usize) -> u32 {
    0
}

// ---- Tokens ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImpersonateLoggedOnUser(token: u32) -> i32 {
    if token == 0 {
        return fail(6, FALSE); // ERROR_INVALID_HANDLE
    }
    crate::security::impersonate(true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsTokenRestricted(_token: u32) -> i32 {
    FALSE
}

/// A restricted token is the token: rs2 has the one user.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateRestrictedToken(token: u32, _flags: u32, _nsid: u32, _sids: usize, _npriv: u32, _privs: usize, _nrsid: u32, _rsids: usize, out: *mut usize) -> i32 {
    unsafe { crate::security::DuplicateToken(token, 2, out) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitiateSystemShutdownExW(machine: usize, msg: usize, timeout: u32, force: i32, reboot: i32, _reason: u32) -> i32 {
    crate::security::InitiateSystemShutdownW(machine, msg, timeout, force, reboot)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitiateSystemShutdownExA(machine: usize, msg: usize, timeout: u32, force: i32, reboot: i32, _reason: u32) -> i32 {
    crate::security::InitiateSystemShutdownA(machine, msg, timeout, force, reboot)
}
