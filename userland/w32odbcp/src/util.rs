//! What W32ODBC and W32ODBCP share: strings, locks, the registry.
//! (W32ODBC includes this file too.)

#![allow(dead_code)]

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.OutputDebugStringA"]
    fn OutputDebugStringA(s: *const u8);
    #[link_name = "W32KERN.MultiByteToWideChar"]
    fn MultiByteToWideChar(page: u32, flags: u32, src: *const u8, n: i32, dst: *mut u16, size: i32) -> i32;
    #[link_name = "W32KERN.WideCharToMultiByte"]
    fn WideCharToMultiByte(page: u32, flags: u32, src: *const u16, n: i32, dst: *mut u8, size: i32, default: *const u8, used: *mut i32) -> i32;
    #[link_name = "W32KERN.ExpandEnvironmentStringsW"]
    fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, size: u32) -> u32;
    #[link_name = "W32ADV.RegCreateKeyExW"]
    fn RegCreateKeyExW(root: u32, sub: *const u16, res: u32, class: usize, opts: u32, sam: u32, sa: usize, out: *mut usize, disp: *mut u32) -> u32;
    #[link_name = "W32ADV.RegOpenKeyExW"]
    fn RegOpenKeyExW(root: u32, sub: *const u16, opts: u32, sam: u32, out: *mut usize) -> u32;
    #[link_name = "W32ADV.RegSetValueExW"]
    fn RegSetValueExW(k: u32, name: *const u16, res: u32, ty: u32, data: *const u8, n: u32) -> u32;
    #[link_name = "W32ADV.RegQueryValueExW"]
    fn RegQueryValueExW(k: u32, name: *const u16, res: usize, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    #[link_name = "W32ADV.RegEnumKeyExW"]
    fn RegEnumKeyExW(k: u32, i: u32, name: *mut u16, n: *mut u32, res: usize, class: usize, cn: usize, ft: usize) -> u32;
    #[link_name = "W32ADV.RegEnumValueW"]
    fn RegEnumValueW(k: u32, i: u32, name: *mut u16, n: *mut u32, res: usize, ty: usize, data: usize, dn: usize) -> u32;
    #[link_name = "W32ADV.RegDeleteValueW"]
    fn RegDeleteValueW(k: u32, name: *const u16) -> u32;
    #[link_name = "W32ADV.RegDeleteKeyW"]
    fn RegDeleteKeyW(k: u32, name: *const u16) -> u32;
    #[link_name = "W32ADV.RegCloseKey"]
    fn RegCloseKey(k: u32) -> u32;
}

/// A line in the kernel's log.
pub fn log(a: core::fmt::Arguments) {
    let mut s = alloc::format!("{a}");
    s.push('\0');
    unsafe { OutputDebugStringA(s.as_ptr()) };
}

/// Whether the calls are traced (SET W32ODBC=1).
pub fn tracing() -> bool {
    use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static ON: AtomicU32 = AtomicU32::new(2);
    if ON.load(Relaxed) == 2 {
        let mut p: *const u8 = core::ptr::null();
        let on = unsafe { os2::DosScanEnv(b"W32ODBC\0".as_ptr(), &mut p) } == 0;
        ON.store(on as u32, Relaxed);
    }
    ON.load(Relaxed) == 1
}

// ---- Calls of any number of arguments, in Win64 ----

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".globl rs2_odbc_call64",
    ".def rs2_odbc_call64; .scl 2; .type 32; .endef",
    ".seh_proc rs2_odbc_call64",
    "rs2_odbc_call64:",
    "push rbp",
    ".seh_pushreg rbp",
    "push rsi",
    ".seh_pushreg rsi",
    "push rdi",
    ".seh_pushreg rdi",
    "mov rbp, rsp",
    ".seh_setframe rbp, 0",
    ".seh_endprologue",
    "mov r10, rcx",
    // Four slots at least, an even number of them.
    "mov eax, 4",
    "cmp r8, rax",
    "cmova rax, r8",
    "inc rax",
    "and rax, -2",
    "shl rax, 3",
    "sub rsp, rax",
    "mov rcx, r8",
    "mov rsi, rdx",
    "mov rdi, rsp",
    "cld",
    "rep movsq",
    "mov rcx, [rsp]",
    "mov rdx, [rsp + 8]",
    "mov r8, [rsp + 16]",
    "mov r9, [rsp + 24]",
    "call r10",
    "mov rsp, rbp",
    "pop rdi",
    "pop rsi",
    "pop rbp",
    "ret",
    ".seh_endproc",
);

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    /// Call `f` with the `n` arguments (none floating point) at `args`.
    pub fn rs2_odbc_call64(f: usize, args: *const usize, n: usize) -> usize;
}

// ---- A lock ----

/// Process-wide data behind a spin lock, held for a few instructions and
/// never while calling a driver.
pub struct Global<T> {
    lock: AtomicBool,
    v: UnsafeCell<T>,
}

unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub const fn new(v: T) -> Self {
        Global { lock: AtomicBool::new(false), v: UnsafeCell::new(v) }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut spins = 0;
        while self.lock.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            spins += 1;
            if spins > 64 {
                unsafe { os2::DosSleep(0) };
            }
            core::hint::spin_loop();
        }
        let r = f(unsafe { &mut *self.v.get() });
        self.lock.store(false, Ordering::Release);
        r
    }
}

// ---- Strings: UTF-16 without a NUL, unless said otherwise ----

pub type W = Vec<u16>;

pub fn w(s: &str) -> W {
    s.encode_utf16().collect()
}

/// With a NUL.
pub fn z(s: &[u16]) -> W {
    let mut v = s.to_vec();
    v.push(0);
    v
}

pub fn show(s: &[u16]) -> String {
    String::from_utf16_lossy(s)
}

/// The string at `p` (NULL: none).
pub fn from_w(p: *const u16) -> Option<W> {
    if p.is_null() {
        return None;
    }
    let mut n = 0;
    while unsafe { p.add(n).read_unaligned() } != 0 {
        n += 1;
    }
    Some((0..n).map(|i| unsafe { p.add(i).read_unaligned() }).collect())
}

/// The bytes of the string at `p`.
pub fn bytes<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

pub fn from_a(p: *const u8) -> Option<W> {
    (!p.is_null()).then(|| a2w(bytes(p)))
}

/// The code page's bytes as UTF-16.
pub fn a2w(s: &[u8]) -> W {
    if s.is_empty() {
        return Vec::new();
    }
    let mut v = alloc::vec![0u16; s.len() + 1];
    let n = unsafe { MultiByteToWideChar(0, 0, s.as_ptr(), s.len() as i32, v.as_mut_ptr(), v.len() as i32) };
    v.truncate(n.max(0) as usize);
    v
}

/// UTF-16 as the code page's bytes.
pub fn w2a(s: &[u16]) -> Vec<u8> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut v = alloc::vec![0u8; s.len() * 3 + 1];
    let n = unsafe { WideCharToMultiByte(0, 0, s.as_ptr(), s.len() as i32, v.as_mut_ptr(), v.len() as i32, core::ptr::null(), core::ptr::null_mut()) };
    v.truncate(n.max(0) as usize);
    v
}

fn upper(c: u16) -> u16 {
    if (0x61..=0x7a).contains(&c) || ((0xe0..=0xfe).contains(&c) && c != 0xf7) { c - 0x20 } else { c }
}

pub fn same(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| upper(*x) == upper(*y))
}

pub fn is(a: &[u16], b: &str) -> bool {
    same(a, &w(b))
}

pub fn trim(s: &[u16]) -> &[u16] {
    let sp = |c: &u16| *c == 0x20 || *c == 9;
    let a = s.iter().position(|c| !sp(c)).unwrap_or(s.len());
    let b = s.iter().rposition(|c| !sp(c)).map_or(a, |i| i + 1);
    &s[a..b]
}

/// "%SystemRoot%\x" with its variables' values.
pub fn expand(s: &[u16]) -> W {
    if !s.contains(&(b'%' as u16)) {
        return s.to_vec();
    }
    let mut b = [0u16; 1024];
    let n = unsafe { ExpandEnvironmentStringsW(z(s).as_ptr(), b.as_mut_ptr(), 1024) } as usize;
    if n == 0 || n > 1024 { s.to_vec() } else { b[..n - 1].to_vec() }
}

/// Write `v` and a NUL at `p`, of `cap` characters, cut to fit; false if
/// it was cut.
pub fn put_w(v: &[u16], p: *mut u16, cap: usize) -> bool {
    if p.is_null() || cap == 0 {
        return false;
    }
    let n = v.len().min(cap - 1);
    for (i, &c) in v[..n].iter().enumerate() {
        unsafe { p.add(i).write_unaligned(c) };
    }
    unsafe { p.add(n).write_unaligned(0) };
    n == v.len()
}

pub fn put_a(v: &[u8], p: *mut u8, cap: usize) -> bool {
    if p.is_null() || cap == 0 {
        return false;
    }
    let n = v.len().min(cap - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(v.as_ptr(), p, n);
        *p.add(n) = 0;
    }
    n == v.len()
}

// ---- The registry: ODBC.INI and ODBCINST.INI ----

pub const HKCU: u32 = 0x8000_0001;
pub const HKLM: u32 = 0x8000_0002;

/// SQLSetConfigMode's values.
pub const BOTH: u32 = 0;
pub const USER: u32 = 1;
pub const SYSTEM: u32 = 2;

/// Where to look, first the user's.
pub fn roots(scope: u32) -> &'static [u32] {
    match scope {
        USER => &[HKCU],
        SYSTEM => &[HKLM],
        _ => &[HKCU, HKLM],
    }
}

struct Key(u32);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

/// Software\ODBC\FILE[\SECTION]
fn path(file: &[u16], section: Option<&[u16]>) -> W {
    let mut p = w("Software\\ODBC\\");
    p.extend(file.iter().map(|&c| upper(c)));
    if let Some(s) = section {
        p.push(b'\\' as u16);
        p.extend_from_slice(s);
    }
    p.push(0);
    p
}

fn open(root: u32, p: &[u16], write: bool) -> Option<Key> {
    let mut k = 0;
    // KEY_READ, KEY_ALL_ACCESS
    let sam = if write { 0xF003F } else { 0x20019 };
    (unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, sam, &mut k) } == 0).then_some(Key(k as u32))
}

/// The names under a key: its values, or its subkeys.
fn names(k: &Key, keys: bool) -> Vec<W> {
    let mut out = Vec::new();
    for i in 0.. {
        let mut b = [0u16; 300];
        let mut n = 300u32;
        let r = unsafe {
            if keys { RegEnumKeyExW(k.0, i, b.as_mut_ptr(), &mut n, 0, 0, 0, 0) } else { RegEnumValueW(k.0, i, b.as_mut_ptr(), &mut n, 0, 0, 0, 0) }
        };
        if r != 0 {
            break;
        }
        if n > 0 {
            out.push(b[..n as usize].to_vec());
        }
    }
    out
}

/// The sections of a file, the first root's first, each name once.
pub fn sections(scope: u32, file: &[u16]) -> Vec<W> {
    merge(scope, &path(file, None), true)
}

/// The entries of a section.
pub fn entries(scope: u32, file: &[u16], section: &[u16]) -> Vec<W> {
    merge(scope, &path(file, Some(section)), false)
}

fn merge(scope: u32, p: &[u16], keys: bool) -> Vec<W> {
    let mut out: Vec<W> = Vec::new();
    for &r in roots(scope) {
        for n in open(r, p, false).map_or(Vec::new(), |k| names(&k, keys)) {
            if !out.iter().any(|o| same(o, &n)) {
                out.push(n);
            }
        }
    }
    out
}

/// An entry's text: the first root's that has it.
pub fn get(scope: u32, file: &[u16], section: &[u16], entry: &[u16]) -> Option<W> {
    let p = path(file, Some(section));
    let e = z(entry);
    roots(scope).iter().find_map(|&r| {
        let k = open(r, &p, false)?;
        let (mut ty, mut n) = (0u32, 0u32);
        if unsafe { RegQueryValueExW(k.0, e.as_ptr(), 0, &mut ty, core::ptr::null_mut(), &mut n) } != 0 {
            return None;
        }
        let mut b = alloc::vec![0u16; n as usize / 2 + 2];
        if unsafe { RegQueryValueExW(k.0, e.as_ptr(), 0, &mut ty, b.as_mut_ptr() as *mut u8, &mut n) } != 0 {
            return None;
        }
        // REG_DWORD: its decimal digits. (REG_SZ, REG_EXPAND_SZ)
        if ty == 4 {
            return Some(w(&alloc::format!("{}", b[0] as u32 | (b[1] as u32) << 16)));
        }
        b.truncate(b.iter().position(|&c| c == 0).unwrap_or(b.len()));
        Some(b)
    })
}

/// Whether a section is there, and in which root.
pub fn find(scope: u32, file: &[u16], section: &[u16]) -> Option<u32> {
    let p = path(file, Some(section));
    roots(scope).iter().copied().find(|&r| open(r, &p, false).is_some())
}

pub fn set(root: u32, file: &[u16], section: &[u16], entry: &[u16], value: &[u16]) -> bool {
    let (mut k, mut d) = (0, 0);
    if unsafe { RegCreateKeyExW(root, path(file, Some(section)).as_ptr(), 0, 0, 0, 0xF003F, 0, &mut k, &mut d) } != 0 {
        return false;
    }
    let k = Key(k as u32);
    let v = z(value);
    (unsafe { RegSetValueExW(k.0, z(entry).as_ptr(), 0, 1, v.as_ptr() as *const u8, v.len() as u32 * 2) }) == 0
}

/// As [`set`], a number.
pub fn set_num(root: u32, file: &[u16], section: &[u16], entry: &str, value: u32) -> bool {
    set(root, file, section, &[], &[]);
    let Some(k) = open(root, &path(file, Some(section)), true) else { return false };
    (unsafe { RegSetValueExW(k.0, z(&w(entry)).as_ptr(), 0, 4, &value as *const u32 as *const u8, 4) }) == 0
}

/// Remove an entry (None: the section).
pub fn remove(root: u32, file: &[u16], section: &[u16], entry: Option<&[u16]>) -> bool {
    match entry {
        Some(e) => open(root, &path(file, Some(section)), true).is_some_and(|k| unsafe { RegDeleteValueW(k.0, z(e).as_ptr()) } == 0),
        None => delete_tree(root, &path(file, Some(section))),
    }
}

fn delete_tree(root: u32, p: &[u16]) -> bool {
    let subs = match open(root, p, false) {
        Some(k) => names(&k, true),
        None => return false,
    };
    for s in subs {
        let mut q = p[..p.len() - 1].to_vec();
        q.push(b'\\' as u16);
        q.extend_from_slice(&z(&s));
        delete_tree(root, &q);
    }
    (unsafe { RegDeleteKeyW(root, p.as_ptr()) }) == 0
}

pub fn odbc_ini() -> W {
    w("ODBC.INI")
}

pub fn odbcinst_ini() -> W {
    w("ODBCINST.INI")
}

/// The data sources in `scope`: (name, its driver's description).
pub fn data_sources(scope: u32) -> Vec<(W, W)> {
    let (f, s) = (odbc_ini(), w("ODBC Data Sources"));
    entries(scope, &f, &s).into_iter().map(|n| { let d = get(scope, &f, &s, &n).unwrap_or_default(); (n, d) }).collect()
}

/// The installed drivers' descriptions.
pub fn drivers() -> Vec<W> {
    let (f, s) = (odbcinst_ini(), w("ODBC Drivers"));
    entries(BOTH, &f, &s).into_iter().filter(|n| get(BOTH, &f, &s, n).is_some_and(|v| is(&v, "Installed"))).collect()
}

// ---- Connection strings ----

/// "KEY=value;KEY={va;lue}" as its pairs, in order.
pub fn pairs(s: &[u16]) -> Vec<(W, W)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let Some(e) = s[i..].iter().position(|&c| c == b'=' as u16 || c == b';' as u16) else { break };
        if s[i + e] == b';' as u16 {
            i += e + 1;
            continue;
        }
        let key = trim(&s[i..i + e]).to_vec();
        i += e + 1;
        while i < s.len() && s[i] == 0x20 {
            i += 1;
        }
        let mut val = Vec::new();
        if s.get(i) == Some(&(b'{' as u16)) {
            i += 1;
            while i < s.len() {
                if s[i] == b'}' as u16 {
                    // "}}" is a brace in the value.
                    if s.get(i + 1) != Some(&(b'}' as u16)) {
                        break;
                    }
                    i += 1;
                }
                val.push(s[i]);
                i += 1;
            }
            while i < s.len() && s[i] != b';' as u16 {
                i += 1;
            }
        } else {
            while i < s.len() && s[i] != b';' as u16 {
                val.push(s[i]);
                i += 1;
            }
            val = trim(&val).to_vec();
        }
        i += 1;
        out.push((key, val));
    }
    out
}

pub fn value<'a>(p: &'a [(W, W)], key: &str) -> Option<&'a W> {
    p.iter().find(|(k, _)| is(k, key)).map(|(_, v)| v)
}
