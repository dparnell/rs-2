//! Serial port settings as text: BuildCommDCB's two notations, and a
//! port's default configuration.

use alloc::vec::Vec;

use crate::{cstr, err, fail, FALSE, TRUE};

/// The DCB's fields this file sets (offsets in the 28-byte DCB).
struct Dcb(*mut u8);

impl Dcb {
    fn flags(&self) -> u32 {
        unsafe { (self.0.add(8) as *const u32).read_unaligned() }
    }
    fn set_flags(&self, f: u32) {
        unsafe { (self.0.add(8) as *mut u32).write_unaligned(f) }
    }
    fn bit(&self, shift: u32, width: u32, v: u32) {
        let mask = ((1 << width) - 1) << shift;
        self.set_flags(self.flags() & !mask | (v << shift) & mask);
    }
    fn baud(&self, b: u32) {
        unsafe { (self.0.add(4) as *mut u32).write_unaligned(b) }
    }
    fn byte(&self, off: usize, v: u8) {
        unsafe { *self.0.add(off) = v }
    }
}

// Flag bit positions.
const F_BINARY: u32 = 0;
const F_PARITY: u32 = 1;
const F_OUTX_CTS: u32 = 2;
const F_OUTX_DSR: u32 = 3;
const F_DTR: u32 = 4; // 2 bits
const F_DSR_SENSITIVITY: u32 = 6;
const F_OUTX: u32 = 8;
const F_INX: u32 = 9;
const F_RTS: u32 = 12; // 2 bits

fn parity(c: u8) -> Option<u8> {
    match c.to_ascii_uppercase() {
        b'N' => Some(0),
        b'O' => Some(1),
        b'E' => Some(2),
        b'M' => Some(3),
        b'S' => Some(4),
        _ => None,
    }
}

/// "1", "1.5", "2": ONESTOPBIT 0, ONE5STOPBITS 1, TWOSTOPBITS 2.
fn stop(s: &[u8]) -> Option<u8> {
    match s {
        b"1" => Some(0),
        b"1.5" => Some(1),
        b"2" => Some(2),
        _ => None,
    }
}

fn num(s: &[u8]) -> Option<u32> {
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    s.iter().try_fold(0u32, |n, &c| n.checked_mul(10)?.checked_add((c - b'0') as u32))
}

fn on_off(v: &[u8]) -> Option<bool> {
    if v.eq_ignore_ascii_case(b"on") {
        Some(true)
    } else if v.eq_ignore_ascii_case(b"off") {
        Some(false)
    } else {
        None
    }
}

/// MODE's notation, "COM1: baud=9600 parity=N data=8 stop=1 xon=on ...",
/// or the old one, "COM1:9600,n,8,1[,x|p]". `to` is set by "to=on|off".
fn build(def: &[u8], d: &Dcb, to: &mut Option<bool>) -> bool {
    let mut s = def;
    // A leading device name ("COM1:").
    if let Some(i) = s.iter().position(|&c| c == b':') {
        if s[..i].iter().all(|c| c.is_ascii_alphanumeric()) {
            s = &s[i + 1..];
        }
    }
    let s: Vec<u8> = s.iter().copied().skip_while(|c| *c == b' ').collect();
    d.bit(F_BINARY, 1, 1);
    if s.contains(&b'=') {
        for item in s.split(|&c| c == b' ' || c == b'\t').filter(|x| !x.is_empty()) {
            let Some(eq) = item.iter().position(|&c| c == b'=') else { return false };
            let (k, v) = (&item[..eq], &item[eq + 1..]);
            let k = k.to_ascii_lowercase();
            let ok = match &k[..] {
                b"baud" => num(v).map(|b| d.baud(old_baud(b))).is_some(),
                b"parity" => v.len() == 1 && parity(v[0]).map(|p| {
                    d.byte(19, p);
                    d.bit(F_PARITY, 1, (p != 0) as u32);
                }).is_some(),
                b"data" => num(v).filter(|n| (5..=8).contains(n)).map(|n| d.byte(18, n as u8)).is_some(),
                b"stop" => stop(v).map(|n| d.byte(20, n)).is_some(),
                b"to" => on_off(v).map(|b| *to = Some(b)).is_some(),
                b"xon" => on_off(v).map(|b| {
                    d.bit(F_OUTX, 1, b as u32);
                    d.bit(F_INX, 1, b as u32);
                }).is_some(),
                b"odsr" => on_off(v).map(|b| d.bit(F_OUTX_DSR, 1, b as u32)).is_some(),
                b"octs" => on_off(v).map(|b| d.bit(F_OUTX_CTS, 1, b as u32)).is_some(),
                b"idsr" => on_off(v).map(|b| d.bit(F_DSR_SENSITIVITY, 1, b as u32)).is_some(),
                // DTR_CONTROL_DISABLE 0, ENABLE 1, HANDSHAKE 2.
                b"dtr" => match &v.to_ascii_lowercase()[..] {
                    b"off" => Some(0),
                    b"on" => Some(1),
                    b"hs" => Some(2),
                    _ => None,
                }
                .map(|x| d.bit(F_DTR, 2, x))
                .is_some(),
                // RTS_CONTROL_DISABLE 0, ENABLE 1, HANDSHAKE 2, TOGGLE 3.
                b"rts" => match &v.to_ascii_lowercase()[..] {
                    b"off" => Some(0),
                    b"on" => Some(1),
                    b"hs" => Some(2),
                    b"tg" => Some(3),
                    _ => None,
                }
                .map(|x| d.bit(F_RTS, 2, x))
                .is_some(),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        return true;
    }
    let parts: Vec<&[u8]> = s.split(|&c| c == b',').map(|p| trim(p)).collect();
    if parts.is_empty() || parts.len() > 5 {
        return false;
    }
    let Some(b) = num(parts[0]) else { return false };
    d.baud(old_baud(b));
    if let Some(p) = parts.get(1).filter(|p| !p.is_empty()) {
        let Some(p) = (p.len() == 1).then(|| parity(p[0])).flatten() else { return false };
        d.byte(19, p);
        d.bit(F_PARITY, 1, (p != 0) as u32);
    }
    if let Some(n) = parts.get(2).filter(|p| !p.is_empty()) {
        let Some(n) = num(n).filter(|n| (5..=8).contains(n)) else { return false };
        d.byte(18, n as u8);
    }
    if let Some(n) = parts.get(3).filter(|p| !p.is_empty()) {
        let Some(n) = stop(n) else { return false };
        d.byte(20, n);
    }
    // The flow control: none, x (XON/XOFF) or p (hardware).
    let f = parts.get(4).map(|p| p.to_ascii_lowercase()).unwrap_or_default();
    let (x, p) = match &f[..] {
        b"" => (false, false),
        b"x" => (true, false),
        b"p" => (false, true),
        _ => return false,
    };
    d.bit(F_OUTX, 1, x as u32);
    d.bit(F_INX, 1, x as u32);
    d.bit(F_OUTX_CTS, 1, p as u32);
    d.bit(F_OUTX_DSR, 1, p as u32);
    d.bit(F_DTR, 2, if p { 2 } else { 1 });
    d.bit(F_RTS, 2, if p { 2 } else { 1 });
    true
}

/// The old notation's two-digit rates (11 is 110, 96 is 9600, ...).
fn old_baud(b: u32) -> u32 {
    match b {
        11 => 110,
        15 => 150,
        30 => 300,
        60 => 600,
        12 => 1200,
        24 => 2400,
        48 => 4800,
        96 => 9600,
        19 => 19200,
        b => b,
    }
}

fn trim(s: &[u8]) -> &[u8] {
    let a = s.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(s.len());
    let b = s.iter().rposition(|c| !c.is_ascii_whitespace()).map_or(a, |i| i + 1);
    &s[a..b]
}

unsafe fn build_dcb(def: &[u8], dcb: *mut u8, timeouts: *mut u32) -> i32 {
    if dcb.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let mut to = None;
    if !build(def, &Dcb(dcb), &mut to) {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    // to=on: a minute's write timeout (COMMTIMEOUTS: 5 DWORDs, the last
    // WriteTotalTimeoutConstant).
    if let (Some(t), false) = (to, timeouts.is_null()) {
        unsafe {
            core::ptr::write_bytes(timeouts, 0, 5);
            if t {
                *timeouts.add(4) = 60_000;
            }
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildCommDCBA(def: *const u8, dcb: *mut u8) -> i32 {
    if def.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { build_dcb(cstr(def), dcb, core::ptr::null_mut()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildCommDCBW(def: *const u16, dcb: *mut u8) -> i32 {
    if def.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { build_dcb(&crate::text::from_wide(crate::wstr(def)), dcb, core::ptr::null_mut()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildCommDCBAndTimeoutsA(def: *const u8, dcb: *mut u8, timeouts: *mut u32) -> i32 {
    if def.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { build_dcb(cstr(def), dcb, timeouts) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BuildCommDCBAndTimeoutsW(def: *const u16, dcb: *mut u8, timeouts: *mut u32) -> i32 {
    if def.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { build_dcb(&crate::text::from_wide(crate::wstr(def)), dcb, timeouts) }
}

/// COMMCONFIG: dwSize, wVersion, wReserved, the DCB, dwProviderSubType
/// (PST_RS232), the provider data's offset and size (none).
const COMMCONFIG_SIZE: u32 = 52;

fn is_com(name: &[u8]) -> bool {
    let n = trim(name);
    let n = n.strip_suffix(b":").unwrap_or(n);
    n.len() > 3 && n[..3].eq_ignore_ascii_case(b"COM") && num(&n[3..]).is_some_and(|i| (1..=256).contains(&i))
}

unsafe fn default_config(name: &[u8], cc: *mut u8, size: *mut u32) -> i32 {
    if size.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    if !is_com(name) {
        return fail(err::FILE_NOT_FOUND, FALSE);
    }
    if cc.is_null() || unsafe { *size } < COMMCONFIG_SIZE {
        unsafe { *size = COMMCONFIG_SIZE };
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        core::ptr::write_bytes(cc, 0, COMMCONFIG_SIZE as usize);
        (cc as *mut u32).write_unaligned(COMMCONFIG_SIZE);
        (cc.add(4) as *mut u16).write_unaligned(1);
        let d = cc.add(8);
        (d as *mut u32).write_unaligned(28);
        let dcb = Dcb(d);
        // 9600 baud, 8 data bits, no parity, 1 stop bit, DTR and RTS on.
        dcb.baud(9600);
        dcb.bit(F_BINARY, 1, 1);
        dcb.bit(F_DTR, 2, 1);
        dcb.bit(F_RTS, 2, 1);
        (d.add(14) as *mut u16).write_unaligned(2048);
        (d.add(16) as *mut u16).write_unaligned(512);
        dcb.byte(18, 8);
        dcb.byte(21, 0x11);
        dcb.byte(22, 0x13);
        (cc.add(36) as *mut u32).write_unaligned(1);
        *size = COMMCONFIG_SIZE;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDefaultCommConfigA(name: *const u8, cc: *mut u8, size: *mut u32) -> i32 {
    if name.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { default_config(cstr(name), cc, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDefaultCommConfigW(name: *const u16, cc: *mut u8, size: *mut u32) -> i32 {
    if name.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { default_config(&crate::text::from_wide(crate::wstr(name)), cc, size) }
}

/// SetDefaultCommConfig: accepted for a COM port; rs2 keeps no defaults
/// (a program sets the port's state when it opens it).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetDefaultCommConfigA(name: *const u8, cc: *const u8, _size: u32) -> i32 {
    if name.is_null() || cc.is_null() || !is_com(unsafe { cstr(name) }) {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetDefaultCommConfigW(name: *const u16, cc: *const u8, _size: u32) -> i32 {
    if name.is_null() || cc.is_null() || !is_com(&crate::text::from_wide(unsafe { crate::wstr(name) })) {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    TRUE
}

/// CommConfigDialog: rs2 has no port settings dialog (the provider's,
/// on Windows); the caller keeps its settings.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CommConfigDialogA(_name: *const u8, _wnd: u32, _cc: *mut u8) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CommConfigDialogW(_name: *const u16, _wnd: u32, _cc: *mut u8) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}
