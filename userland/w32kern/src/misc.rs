//! Versions, system information, errors, debugging and the rest.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::text::to_wide;
use crate::{cstr, err, fail, put_str, put_wstr, set_error, wstr, FALSE, TRUE};

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLastError() -> u32 {
    crate::last_error()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetLastError(e: u32) {
    set_error(e);
}

/// The Windows rs2 reports: Windows XP (5.1, build 2600, Service Pack 3), unless the
/// environment's `__COMPAT_LAYER` (Windows' own compatibility modes,
/// which child processes inherit) names another: WIN95, WIN98, NT4SP5,
/// WIN2000, WINXPSP2, VISTASP2, WIN7RTM, WIN8RTM, WIN81RTM or WIN10RTM. IE 5's setup, for one, offers
/// nothing above NT 4. Without one, a program of `APPS` gets its layer.
pub struct WinVer {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
    /// VER_PLATFORM_WIN32_WINDOWS (1) or VER_PLATFORM_WIN32_NT (2).
    pub platform: u32,
    pub csd: &'static str,
    /// The service pack (.NET 4's setup takes GetVersionEx and
    /// VerifyVersionInfo saying different ones for a compatibility mode).
    pub sp: (u32, u32),
}

const LAYERS: &[(&str, WinVer)] = &[
    ("WIN95", WinVer { major: 4, minor: 0, build: 950, platform: 1, csd: "", sp: (0, 0) }),
    ("WIN98", WinVer { major: 4, minor: 10, build: 1998, platform: 1, csd: "", sp: (0, 0) }),
    ("NT4SP5", WinVer { major: 4, minor: 0, build: 1381, platform: 2, csd: "Service Pack 5", sp: (5, 0) }),
    ("WIN2000", WinVer { major: 5, minor: 0, build: 2195, platform: 2, csd: "Service Pack 3", sp: (3, 0) }),
    ("WINXPSP2", WinVer { major: 5, minor: 1, build: 2600, platform: 2, csd: "Service Pack 2", sp: (2, 0) }),
    ("VISTASP2", WinVer { major: 6, minor: 0, build: 6002, platform: 2, csd: "Service Pack 2", sp: (2, 0) }),
    ("WIN7RTM", WinVer { major: 6, minor: 1, build: 7600, platform: 2, csd: "", sp: (0, 0) }),
    ("WIN8RTM", WinVer { major: 6, minor: 2, build: 9200, platform: 2, csd: "", sp: (0, 0) }),
    ("WIN81RTM", WinVer { major: 6, minor: 3, build: 9600, platform: 2, csd: "", sp: (0, 0) }),
    ("WIN10RTM", WinVer { major: 10, minor: 0, build: 19045, platform: 2, csd: "", sp: (0, 0) }),
];

/// Programs that get a layer by themselves, as Windows' application
/// compatibility database gives them one: CompanyName and InternalName (or,
/// without one, FileDescription) of their version resource, and the layer.
/// Java 8's installers warn that Java "requires a newer version of Windows"
/// on XP, where it works, and Git's refuses Windows 7.
const APPS: &[(&str, &str, &str)] = &[("Oracle Corporation", "Setup Launcher", "WIN7RTM"), ("The Git Development Community", "Git Setup", "WIN81RTM")];

/// The layer `APPS` has for this process's program.
fn app_layer() -> Option<&'static str> {
    // (Inno Setup pads them with spaces.)
    let company = crate::version::program_string("CompanyName")?;
    let name = crate::version::program_string("InternalName").or_else(|| crate::version::program_string("FileDescription"))?;
    APPS.iter().find(|a| a.0.as_bytes() == company.trim_ascii_end() && a.1.as_bytes() == name.trim_ascii_end()).map(|a| a.2)
}

/// Arguments a program gets besides its own `args` (the other half of an
/// application compatibility database). The JDK 8 setup starts the public
/// JRE's installer, whose window is a page in an Internet Explorer control,
/// and goes on without a word when that fails: `/s` installs the JRE
/// without the window. One started by hand is left as it is.
pub fn app_arguments(args: &[u8]) -> Option<&'static [u8]> {
    let mut words = args.split(|c| c.is_ascii_whitespace());
    if !words.clone().any(|w| w == b"LAUNCHEDFROMJDK=1") || words.any(|w| w.eq_ignore_ascii_case(b"/s")) {
        return None;
    }
    let oracle = crate::version::program_string("CompanyName")? == b"Oracle Corporation";
    (oracle && crate::version::program_string("InternalName")? == b"Setup Launcher").then_some(b" /s")
}

/// What a program is told when no layer says otherwise: Windows XP, and a
/// 64-bit one Windows 7 (there was hardly a 64-bit XP).
#[cfg(target_arch = "x86")]
const DEFAULT: WinVer = WinVer { major: 5, minor: 1, build: 2600, platform: 2, csd: "Service Pack 3", sp: (3, 0) };
#[cfg(target_arch = "x86_64")]
const DEFAULT: WinVer = WinVer { major: 6, minor: 1, build: 7601, platform: 2, csd: "Service Pack 1", sp: (1, 0) };

/// The layer chosen (LAYERS' index + 1; 0 none), read once.
static LAYER: AtomicU32 = AtomicU32::new(u32::MAX);

pub fn winver() -> &'static WinVer {
    let mut l = LAYER.load(Ordering::Relaxed);
    if l == u32::MAX {
        let v = crate::process::env_get(b"__COMPAT_LAYER").unwrap_or_else(|| {
            let Some(a) = app_layer() else { return Vec::new() };
            // The programs it starts run under the same one.
            crate::process::env_set(b"__COMPAT_LAYER", Some(a.as_bytes()));
            a.into()
        });
        l = v
            .split(|&c| c == b' ')
            .find_map(|w| LAYERS.iter().position(|(n, _)| w.eq_ignore_ascii_case(n.as_bytes())))
            .map_or(0, |i| i as u32 + 1);
        LAYER.store(l, Ordering::Relaxed);
    }
    if l == 0 { &DEFAULT } else { &LAYERS[l as usize - 1].1 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetVersion() -> u32 {
    let v = winver();
    if v.platform == 1 {
        // Windows 95/98: the high bit set, no build.
        0xc000_0000 | v.minor << 8 | v.major
    } else {
        v.build << 16 | v.minor << 8 | v.major
    }
}

/// Fill an OSVERSIONINFO(EX)A or W (`wide`) of `size` bytes.
unsafe fn put_version(info: *mut u32, size: u32, wide: bool) {
    let v = winver();
    let csd_len = if wide { 256 } else { 128 };
    unsafe {
        core::ptr::write_bytes(info.add(1) as *mut u8, 0, size as usize - 4);
        *info.add(1) = v.major;
        *info.add(2) = v.minor;
        // Windows 9x's build number has the version in its high word.
        *info.add(3) = if v.platform == 1 { v.major << 24 | v.minor << 16 | v.build } else { v.build };
        *info.add(4) = v.platform;
        let csd = (info as *mut u8).add(20);
        for (i, c) in v.csd.bytes().enumerate() {
            if wide {
                (csd.add(i * 2) as *mut u16).write_unaligned(c as u16);
            } else {
                *csd.add(i) = c;
            }
        }
        if size as usize >= 20 + csd_len + 8 {
            let ex = csd.add(csd_len);
            (ex as *mut u16).write_unaligned(v.sp.0 as u16);
            (ex.add(2) as *mut u16).write_unaligned(v.sp.1 as u16);
            // wProductType: VER_NT_WORKSTATION.
            *ex.add(6) = 1;
        }
    }
}

/// OSVERSIONINFOA (148 bytes) or OSVERSIONINFOEXA (156).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVersionExA(info: *mut u32) -> i32 {
    let size = unsafe { *info };
    if size != 148 && size != 156 {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { put_version(info, size, false) };
    TRUE
}

/// OSVERSIONINFOW (276 bytes) or OSVERSIONINFOEXW (284).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVersionExW(info: *mut u32) -> i32 {
    let size = unsafe { *info };
    if size != 276 && size != 284 {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { put_version(info, size, true) };
    TRUE
}

/// The highest address a program can use.
#[cfg(target_arch = "x86")]
pub const MAX_ADDRESS: usize = 0x7ffe_ffff;
#[cfg(target_arch = "x86_64")]
pub const MAX_ADDRESS: usize = 0x7ff_fffe_ffff;

/// SYSTEM_INFO.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemInfo(si: *mut u32) {
    let mut cpus = 1u32;
    // QSV_NUMPROCESSORS
    unsafe { os2::DosQuerySysInfo(26, 26, &mut cpus, 4) };
    let cpus = cpus.max(1);
    unsafe {
        // PROCESSOR_ARCHITECTURE_AMD64 or _INTEL.
        *si = if cfg!(target_arch = "x86_64") { 9 } else { 0 };
        *si.add(1) = 4096;
        // The lowest and highest addresses and the processor mask are as
        // wide as pointers.
        let p = si.add(2) as *mut usize;
        *p = 0x1_0000;
        *p.add(1) = MAX_ADDRESS;
        *p.add(2) = if cpus >= 32 { u32::MAX as usize } else { (1 << cpus) - 1 };
        let q = p.add(3) as *mut u32;
        *q = cpus;
        // PROCESSOR_AMD_X8664 or PROCESSOR_INTEL_PENTIUM.
        *q.add(1) = if cfg!(target_arch = "x86_64") { 8664 } else { 586 };
        *q.add(2) = 0x1_0000;
        *q.add(3) = 6; // wProcessorLevel 6, wProcessorRevision 0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNativeSystemInfo(si: *mut u32) {
    unsafe { GetSystemInfo(si) };
}

/// The Windows directory (and system directory): the one the WINDIR or
/// SystemRoot variable names (as Windows sets them), otherwise \WIN32 on
/// the boot drive; made when first asked for. Programs keep INI files
/// there, and installers put DLLs with long names there: a boot volume
/// on FAT keeps 8.3 names (OS/2's rule), so set WINDIR to a directory on
/// an HPFS or JFS drive there.
pub fn windows_dir() -> Vec<u8> {
    let named = crate::process::env_get(b"WINDIR").or_else(|| crate::process::env_get(b"SystemRoot"));
    let v = windows_path(named);
    static MADE: AtomicU32 = AtomicU32::new(0);
    if MADE.swap(1, Ordering::Relaxed) == 0 {
        let p = crate::z(&v);
        unsafe { os2::DosCreateDir(p.as_ptr(), core::ptr::null_mut()) };
    }
    v
}

/// Its path, for the value of WINDIR or SystemRoot; nothing is made.
pub fn windows_path(named: Option<Vec<u8>>) -> Vec<u8> {
    let mut v = match named.filter(|n| n.len() > 2 && n[1] == b':') {
        Some(mut n) => {
            while n.len() > 3 && (n.ends_with(b"\\") || n.ends_with(b"/")) {
                n.pop();
            }
            n
        }
        None => {
            let d = crate::file::boot_drive();
            let mut v = alloc::vec![b'A' + d as u8 - 1];
            v.extend_from_slice(b":\\WIN32");
            v
        }
    };
    v.iter_mut().for_each(|c| {
        if *c == b'/' {
            *c = b'\\'
        }
    });
    v
}

pub const SYSTEM: &[u8] = if cfg!(target_arch = "x86_64") { b"\\SYSTEM64" } else { b"\\SYSTEM32" };

/// The system directory: SYSTEM32 in the Windows directory, as on
/// Windows NT (programs find the Windows directory as its parent:
/// Microsoft Agent's server its msagent\intl). Made on first use. DLLs
/// are looked for there, then in the Windows directory (where rs2 put
/// SystemFolder's files before). 64-bit programs' is SYSTEM64: 32-bit
/// ones had SYSTEM32 first, and a DLL's two builds have one name.
pub fn system_dir() -> Vec<u8> {
    let mut v = windows_dir();
    v.extend_from_slice(SYSTEM);
    static MADE: AtomicU32 = AtomicU32::new(0);
    if MADE.swap(1, Ordering::Relaxed) == 0 {
        let p = crate::z(&v);
        unsafe { os2::DosCreateDir(p.as_ptr(), core::ptr::null_mut()) };
        // (Programs write System32 themselves, too.)
        let mut q = windows_dir();
        q.extend_from_slice(b"\\SYSTEM32\0");
        unsafe { os2::DosCreateDir(q.as_ptr(), core::ptr::null_mut()) };
    }
    v
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetWindowsDirectoryA(buf: *mut u8, size: u32) -> u32 {
    unsafe { put_str(&windows_dir(), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetWindowsDirectoryW(buf: *mut u16, size: u32) -> u32 {
    unsafe { put_wstr(&to_wide(&windows_dir()), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemWindowsDirectoryA(buf: *mut u8, size: u32) -> u32 {
    unsafe { GetWindowsDirectoryA(buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemDirectoryA(buf: *mut u8, size: u32) -> u32 {
    unsafe { put_str(&system_dir(), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemDirectoryW(buf: *mut u16, size: u32) -> u32 {
    unsafe { put_wstr(&to_wide(&system_dir()), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetComputerNameA(buf: *mut u8, size: *mut u32) -> i32 {
    let n = crate::process::env_get(b"HOSTNAME").unwrap_or_else(|| b"RS2".to_vec());
    let n: Vec<u8> = n.iter().take(15).map(|c| c.to_ascii_uppercase()).collect();
    let r = unsafe { put_str(&n, buf, *size) };
    if r as usize != n.len() {
        unsafe { *size = r };
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { *size = r };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetComputerNameW(buf: *mut u16, size: *mut u32) -> i32 {
    let mut a = [0u8; 32];
    let mut n = 32u32;
    unsafe { GetComputerNameA(a.as_mut_ptr(), &mut n) };
    let w = to_wide(&a[..n as usize]);
    let r = unsafe { put_wstr(&w, buf, *size) };
    unsafe { *size = r };
    (r as usize == w.len()) as i32
}

/// GetComputerNameEx's names: 0 and 4 NetBIOS, 1 and 5 the DNS host
/// name, 2 and 6 the DNS domain (none), 3 and 7 the whole DNS name.
fn computer_name_ex(kind: u32) -> Option<Vec<u8>> {
    let n = crate::process::env_get(b"HOSTNAME").unwrap_or_else(|| b"RS2".to_vec());
    match kind {
        0 | 4 => Some(n.iter().take(15).map(|c| c.to_ascii_uppercase()).collect()),
        1 | 3 | 5 | 7 => Some(n),
        2 | 6 => Some(Vec::new()),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetComputerNameExA(kind: u32, buf: *mut u8, size: *mut u32) -> i32 {
    let Some(n) = computer_name_ex(kind).filter(|_| !size.is_null()) else { return fail(err::INVALID_PARAMETER, FALSE) };
    let r = unsafe { put_str(&n, buf, *size) };
    unsafe { *size = r };
    if r as usize == n.len() { TRUE } else { fail(234, FALSE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetComputerNameExW(kind: u32, buf: *mut u16, size: *mut u32) -> i32 {
    let Some(n) = computer_name_ex(kind).filter(|_| !size.is_null()) else { return fail(err::INVALID_PARAMETER, FALSE) };
    let n = to_wide(&n);
    let r = unsafe { put_wstr(&n, buf, *size) };
    unsafe { *size = r };
    if r as usize == n.len() { TRUE } else { fail(234, FALSE) }
}

/// The working set is not limited: Windows' default figures.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessWorkingSetSize(_process: u32, min: *mut usize, max: *mut usize) -> i32 {
    if min.is_null() || max.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe {
        *min = 50 * 4096;
        *max = 345 * 4096;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessWorkingSetSize(_process: u32, _min: usize, _max: usize) -> i32 {
    TRUE
}

/// The neutral and default locales as the one they stand for.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertDefaultLocale(l: u32) -> u32 {
    match l {
        0 | 0x400 => crate::text::GetUserDefaultLCID(),
        0x800 => crate::text::GetSystemDefaultLCID(),
        l if l < 0x400 => l | 0x400,
        l => l,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsDebuggerPresent() -> i32 {
    // The PEB's BeingDebugged, which the kernel keeps.
    let peb = crate::teb_ptr(crate::TEB_PEB);
    unsafe { ((peb + 2) as *const u8).read_volatile() as i32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OutputDebugStringA(s: *const u8) {
    // A debugger's OUTPUT_DEBUG_STRING_EVENT, else the kernel's log.
    let t = unsafe { cstr(s) };
    if !crate::debug::output_string(s, t.len() as u32) {
        crate::trace(t);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OutputDebugStringW(s: *const u16) {
    let a = crate::z(&crate::text::from_wide(unsafe { wstr(s) }));
    unsafe { OutputDebugStringA(a.as_ptr()) };
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DebugBreak() {
    unsafe { core::arch::asm!("int3") };
}

static ERROR_MODE: AtomicU32 = AtomicU32::new(0);

/// SEM_FAILCRITICALERRORS (1): no "drive not ready" pop-ups (Java's VM and
/// most others: they look at every drive).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetErrorMode(m: u32) -> u32 {
    let was = ERROR_MODE.swap(m, Ordering::Relaxed);
    if (was ^ m) & 1 != 0 {
        unsafe { os2::DosError(!m & 1) };
    }
    was
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetErrorMode() -> u32 {
    ERROR_MODE.load(Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetUnhandledExceptionFilter(f: usize) -> usize {
    unsafe { crate::Rs2W32SetUnhandledFilter(f) }
}

/// UnhandledExceptionFilter(EXCEPTION_POINTERS): the program's filter if
/// it set one and it decides; else, as Windows, EXCEPTION_CONTINUE_SEARCH
/// under a debugger (it gets the last chance) and otherwise
/// EXCEPTION_EXECUTE_HANDLER: the caller's handler ends the program (a
/// Delphi program's outermost handler shows the exception and ends with
/// runtime error 217).
#[unsafe(no_mangle)]
pub extern "stdcall" fn UnhandledExceptionFilter(ep: usize) -> i32 {
    const EXECUTE_HANDLER: i32 = 1;
    let f = unsafe { crate::Rs2W32QueryUnhandledFilter() };
    if f != 0 && f != UnhandledExceptionFilter as *const () as usize {
        let r = crate::call(f, ep, 0, 0, 0) as i32;
        if r != 0 {
            return r;
        }
    }
    if IsDebuggerPresent() != 0 { 0 } else { EXECUTE_HANDLER }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Beep(_freq: u32, _ms: u32) -> i32 {
    TRUE
}

/// A message from a module's message table (RT_MESSAGETABLE 1): the
/// MESSAGE_RESOURCE_DATA blocks of IDs, each entry a length, a flag
/// (1: UTF-16) and the text.
pub fn module_message(h: u32, id: u32, lang: u32) -> Option<Vec<u8>> {
    use crate::res::{data, find, Name};
    let lang = (lang != 0).then_some(lang as u16);
    let r = find(h, &Name::Id(11), &Name::Id(1), lang)?;
    let (p, size) = data(h, r)?;
    let rd32 = |a: u32| unsafe { (a as *const u32).read_unaligned() };
    let rd16 = |a: u32| unsafe { (a as *const u16).read_unaligned() };
    let blocks = rd32(p).min(4096);
    for k in 0..blocks {
        let b = p + 4 + k * 12;
        let (lo, hi, off) = (rd32(b), rd32(b + 4), rd32(b + 8));
        if id < lo || id > hi {
            continue;
        }
        let mut e = p + off;
        for _ in lo..id {
            let len = rd16(e) as u32;
            if len == 0 || e + len > p + size {
                return None;
            }
            e += len;
        }
        let (len, flags) = (rd16(e) as u32, rd16(e + 2));
        if len < 4 || e + len > p + size {
            return None;
        }
        let n = (len - 4) as usize;
        let text = if flags & 1 != 0 {
            let w: Vec<u16> = (0..n / 2).map(|i| rd16(e + 4 + 2 * i as u32)).take_while(|&c| c != 0).collect();
            crate::text::from_wide(&w)
        } else {
            let b = unsafe { core::slice::from_raw_parts((e + 4) as *const u8, n) };
            b.iter().copied().take_while(|&c| c != 0).collect()
        };
        return Some(text);
    }
    None
}

/// FormatMessage's arguments: an array of words with
/// FORMAT_MESSAGE_ARGUMENT_ARRAY, else the address of a `va_list` (on
/// i386 the address of the arguments, so an array too).
pub unsafe fn insert_args(flags: u32, args: *const usize) -> *const usize {
    const ARGUMENT_ARRAY: u32 = 0x2000;
    if args.is_null() || flags & ARGUMENT_ARRAY != 0 {
        args
    } else {
        unsafe { *(args as *const *const usize) }
    }
}

/// An insert's `!printf format!`: flags, width, precision, size and
/// conversion (`*` widths are not taken from the arguments).
pub struct Spec {
    left: bool,
    zero: bool,
    plus: bool,
    space: bool,
    alt: bool,
    width: usize,
    prec: Option<usize>,
    /// h (narrow) or l/w (wide) before a string conversion.
    pub size: u8,
    /// I64, ll, or I: as wide as a pointer (64-bit programs).
    pub long: bool,
    pub conv: u8,
}

impl Spec {
    pub fn parse(f: &[u8]) -> Spec {
        let mut sp = Spec { left: false, zero: false, plus: false, space: false, alt: false, width: 0, prec: None, size: 0, long: false, conv: b's' };
        let mut i = 0;
        while let Some(&c) = f.get(i) {
            match c {
                b'-' => sp.left = true,
                b'0' => sp.zero = true,
                b'+' => sp.plus = true,
                b' ' => sp.space = true,
                b'#' => sp.alt = true,
                _ => break,
            }
            i += 1;
        }
        while let Some(&c) = f.get(i).filter(|c| c.is_ascii_digit()) {
            sp.width = sp.width * 10 + (c - b'0') as usize;
            i += 1;
        }
        if f.get(i) == Some(&b'.') {
            i += 1;
            let mut p = 0;
            while let Some(&c) = f.get(i).filter(|c| c.is_ascii_digit()) {
                p = p * 10 + (c - b'0') as usize;
                i += 1;
            }
            sp.prec = Some(p);
        }
        while let Some(&c) = f.get(i).filter(|c| matches!(c, b'h' | b'l' | b'w' | b'I' | b'L')) {
            if matches!(c, b'h' | b'l' | b'w') {
                sp.long |= c == b'l' && sp.size == b'l';
                sp.size = c;
            }
            i += 1;
            // I64 and I32.
            if c == b'I' {
                sp.long = !f[i..].starts_with(b"32");
                if f[i..].starts_with(b"32") || f[i..].starts_with(b"64") {
                    i += 2;
                }
            }
        }
        if let Some(&c) = f.get(i) {
            sp.conv = c;
        }
        sp
    }

    pub fn is_string(&self) -> bool {
        matches!(self.conv, b's' | b'S')
    }

    /// A number's text, padded (ASCII).
    pub fn number(&self, v: usize) -> Vec<u8> {
        // 32 bits unless it is a pointer or has the I64 (or ll) prefix.
        let v = if self.long || self.conv == b'p' { v } else { v as u32 as usize };
        let (sign, digits) = match self.conv {
            b'd' | b'i' if self.long => {
                let n = v as isize;
                let sign = if n < 0 { "-" } else if self.plus { "+" } else if self.space { " " } else { "" };
                (sign, alloc::format!("{}", (n as i64).unsigned_abs()))
            }
            b'd' | b'i' => {
                let n = v as u32 as i32;
                let sign = if n < 0 { "-" } else if self.plus { "+" } else if self.space { " " } else { "" };
                (sign, alloc::format!("{}", (n as i64).unsigned_abs()))
            }
            b'x' => (if self.alt && v != 0 { "0x" } else { "" }, alloc::format!("{v:x}")),
            b'X' => (if self.alt && v != 0 { "0X" } else { "" }, alloc::format!("{v:X}")),
            b'o' => (if self.alt && v != 0 { "0" } else { "" }, alloc::format!("{v:o}")),
            b'p' => ("", alloc::format!("{v:0w$X}", w = 2 * size_of::<usize>())),
            b'c' => return self.pad(alloc::vec![v as u8], b' '),
            _ => ("", alloc::format!("{v}")),
        };
        let mut digits = digits.into_bytes();
        if let Some(p) = self.prec {
            while digits.len() < p {
                digits.insert(0, b'0');
            }
        }
        let mut body: Vec<u8> = sign.bytes().collect();
        if self.zero && !self.left && self.prec.is_none() {
            while body.len() + digits.len() < self.width {
                body.push(b'0');
            }
        }
        body.extend(digits);
        self.pad(body, b' ')
    }

    /// A string cut to the precision and padded to the width.
    pub fn pad<T: Copy>(&self, mut body: Vec<T>, fill: T) -> Vec<T> {
        if self.is_string() {
            if let Some(p) = self.prec {
                body.truncate(p);
            }
        }
        while body.len() < self.width {
            if self.left {
                body.push(fill);
            } else {
                body.insert(0, fill);
            }
        }
        body
    }
}

/// A message template with its inserts: %1..%99 (with an optional
/// !printf format!: strings unless it names a number), %n a line
/// break, %0 the end without one, %% %. %! the character. `args` is an
/// array of words (insert_args).
pub unsafe fn format_inserts(s: &[u8], args: *const usize, ignore: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' && i + 1 < s.len() && !ignore {
            let c = s[i + 1];
            if (b'1'..=b'9').contains(&c) && !args.is_null() {
                let mut k = (c - b'0') as usize;
                i += 2;
                if i < s.len() && s[i].is_ascii_digit() {
                    k = k * 10 + (s[i] - b'0') as usize;
                    i += 1;
                }
                let mut fmt: &[u8] = b"s";
                if s.get(i) == Some(&b'!') {
                    if let Some(j) = s[i + 1..].iter().position(|&x| x == b'!') {
                        fmt = &s[i + 1..i + 1 + j];
                        i += j + 2;
                    }
                }
                let sp = Spec::parse(fmt);
                let v = unsafe { *args.add(k - 1) };
                if !sp.is_string() {
                    out.extend(sp.number(v));
                } else if v == 0 {
                    out.extend(sp.pad(b"(null)".to_vec(), b' '));
                } else if sp.conv == b'S' || matches!(sp.size, b'l' | b'w') {
                    let w = unsafe { crate::wstr(v as *const u16) };
                    out.extend(sp.pad(w.iter().map(|&c| if c < 0x100 { c as u8 } else { b'?' }).collect(), b' '));
                } else {
                    out.extend(sp.pad(unsafe { cstr(v as *const u8) }.to_vec(), b' '));
                }
                continue;
            }
            match c {
                b'0' => break,
                b'n' => out.extend_from_slice(b"\r\n"),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'b' => out.push(b' '),
                _ => out.push(c),
            }
            i += 2;
            continue;
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

/// FormatMessageA: from a string; from a module's message table
/// (FORMAT_MESSAGE_FROM_HMODULE; no such message is
/// ERROR_MR_MID_NOT_FOUND unless FROM_SYSTEM is given too); or
/// FORMAT_MESSAGE_FROM_SYSTEM: Windows' text for the common codes,
/// "Error n." for the rest.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FormatMessageA(flags: u32, src: *const u8, id: u32, lang: u32, buf: *mut u8, size: u32, args: *const usize) -> u32 {
    const ALLOCATE: u32 = 0x100;
    const IGNORE_INSERTS: u32 = 0x200;
    const FROM_STRING: u32 = 0x400;
    const FROM_HMODULE: u32 = 0x800;
    const FROM_SYSTEM: u32 = 0x1000;
    let ignore = flags & IGNORE_INSERTS != 0;
    let args = if ignore { args } else { unsafe { insert_args(flags, args) } };
    let text: Vec<u8> = if flags & FROM_STRING != 0 {
        unsafe { format_inserts(cstr(src), args, ignore) }
    } else if let Some(t) = (flags & FROM_HMODULE != 0).then(|| module_message(src as u32, id, lang)).flatten() {
        let mut m = unsafe { format_inserts(&t, args, ignore) };
        // FORMAT_MESSAGE_MAX_WIDTH_MASK: no line breaks.
        if flags & 0xff == 0xff {
            m.retain(|&c| c != b'\r' && c != b'\n');
        }
        m
    } else if flags & FROM_HMODULE != 0 && flags & FROM_SYSTEM == 0 {
        return fail(err::MR_MID_NOT_FOUND, 0);
    } else {
        // FORMAT_MESSAGE_FROM_SYSTEM: Windows' text for the common codes.
        let mut m = match system_message(id) {
            Some(s) => alloc::format!("{s}\r\n").into_bytes(),
            None => alloc::format!("Error {id}.\r\n").into_bytes(),
        };
        // FORMAT_MESSAGE_MAX_WIDTH_MASK: no line breaks.
        if flags & 0xff == 0xff {
            m.truncate(m.len() - 2);
        }
        m
    };
    if flags & ALLOCATE != 0 {
        let p = crate::mem::LocalAlloc(0x40, (text.len() as u32 + 1) as usize) as *mut u8;
        if p.is_null() {
            return fail(err::NOT_ENOUGH_MEMORY, 0);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), p, text.len());
            *(buf as *mut *mut u8) = p;
        }
        return text.len() as u32;
    }
    if (size as usize) < text.len() + 1 {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    unsafe { put_str(&text, buf, size) }
}

/// Windows' message for a system error code (FormatMessage).
fn system_message(id: u32) -> Option<&'static str> {
    Some(match id {
        0 => "The operation completed successfully.",
        1 => "Incorrect function.",
        2 => "The system cannot find the file specified.",
        3 => "The system cannot find the path specified.",
        4 => "The system cannot open the file.",
        5 => "Access is denied.",
        6 => "The handle is invalid.",
        8 => "Not enough storage is available to process this command.",
        14 => "Not enough storage is available to complete this operation.",
        15 => "The system cannot find the drive specified.",
        18 => "There are no more files.",
        19 => "The media is write protected.",
        21 => "The device is not ready.",
        32 => "The process cannot access the file because it is being used by another process.",
        33 => "The process cannot access the file because another process has locked a portion of the file.",
        38 => "Reached the end of the file.",
        39 => "The disk is full.",
        50 => "The request is not supported.",
        53 => "The network path was not found.",
        80 => "The file exists.",
        87 => "The parameter is incorrect.",
        109 => "The pipe has been ended.",
        112 => "There is not enough space on the disk.",
        122 => "The data area passed to a system call is too small.",
        123 => "The filename, directory name, or volume label syntax is incorrect.",
        126 => "The specified module could not be found.",
        127 => "The specified procedure could not be found.",
        145 => "The directory is not empty.",
        183 => "Cannot create a file when that file already exists.",
        206 => "The filename or extension is too long.",
        258 => "The wait operation timed out.",
        267 => "The directory name is invalid.",
        1400 => "Invalid window handle.",
        10048 => "Only one usage of each socket address (protocol/network address/port) is normally permitted.",
        10054 => "An existing connection was forcibly closed by the remote host.",
        10060 => "A connection attempt failed because the connected party did not properly respond after a period of time, or established connection failed because connected host has failed to respond.",
        10061 => "No connection could be made because the target machine actively refused it.",
        _ => return None,
    })
}

/// The 8.3 name programs ask about, as given.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetProcessVersion(_pid: u32) -> u32 {
    5 << 16 | 1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPriorityClass(_h: u32) -> u32 {
    0x20 // NORMAL_PRIORITY_CLASS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPriorityClass(_h: u32, _c: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessTimes(h: u32, created: *mut u32, exited: *mut u32, kernel: *mut u32, user: *mut u32) -> i32 {
    let pid = crate::process::GetProcessId(h);
    if pid == 0 {
        return FALSE;
    }
    // An ended process is not in the kernel's list any more.
    let (start, end, used) = match crate::win8::times_of(pid) {
        Some((start, used)) => (start, 0, used),
        None => (crate::time::now_ft(), crate::time::now_ft(), 0),
    };
    unsafe {
        crate::time::put_ft(created, start);
        crate::time::put_ft(exited, end);
        crate::time::put_ft(kernel, 0);
        crate::time::put_ft(user, used);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadTimes(h: u32, created: *mut u32, exited: *mut u32, kernel: *mut u32, user: *mut u32) -> i32 {
    let tid = crate::win8::GetThreadId(h);
    if tid == 0 {
        return FALSE;
    }
    let pid = crate::process::GetCurrentProcessId();
    let used = crate::win8::thread_time(pid, tid).unwrap_or(0);
    // When a thread started is not known: its process did before.
    static START: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    let mut start = START.load(core::sync::atomic::Ordering::Relaxed);
    if start == 0 {
        start = crate::win8::times_of(pid).map_or(0, |t| t.0);
        START.store(start, core::sync::atomic::Ordering::Relaxed);
    }
    unsafe {
        crate::time::put_ft(created, start);
        crate::time::put_ft(exited, 0);
        crate::time::put_ft(kernel, 0);
        crate::time::put_ft(user, used);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessAffinityMask(_h: u32, process: *mut usize, system: *mut usize) -> i32 {
    let mut cpus = 1u32;
    unsafe { os2::DosQuerySysInfo(26, 26, &mut cpus, 4) };
    let m = if cpus >= 32 { u32::MAX } else { (1 << cpus.max(1)) - 1 };
    unsafe {
        *process = m as usize;
        *system = m as usize;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessAffinityMask(_h: u32, _m: usize) -> i32 {
    TRUE
}

/// SetThreadAffinityMask: accepted (rs2 picks the processor); the old
/// mask is every processor's. 0 for a mask naming none of them.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadAffinityMask(_h: u32, m: usize) -> usize {
    let (mut p, mut sys) = (0, 0);
    unsafe { GetProcessAffinityMask(0, &mut p, &mut sys) };
    if m & sys == 0 {
        return fail(err::INVALID_PARAMETER, 0);
    }
    sys
}

/// A thread's registers: a debuggee's (debug.rs), or another of our own
/// threads', which the caller has suspended.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadContext(h: u32, ctx: *mut u8) -> i32 {
    unsafe { crate::debug::get_context(h, ctx) }.unwrap_or_else(|| crate::sync::thread_context(h, ctx, false))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadContext(h: u32, ctx: *const u8) -> i32 {
    unsafe { crate::debug::set_context(h, ctx) }.unwrap_or_else(|| crate::sync::thread_context(h, ctx as *mut u8, true))
}

/// MulDiv: a * b / c rounded half away from zero, -1 on overflow or for
/// c = 0.
#[unsafe(no_mangle)]
pub extern "stdcall" fn MulDiv(a: i32, b: i32, c: i32) -> i32 {
    if c == 0 {
        return -1;
    }
    let p = a as i64 * b as i64;
    let (p, c) = if c < 0 { (-p, -(c as i64)) } else { (p, c as i64) };
    let q = if p >= 0 { (p + c / 2) / c } else { (p - c / 2) / c };
    i32::try_from(q).unwrap_or(-1)
}

/// The DLL search path's extra directory: rs2 searches LIBPATH and the
/// program's directory, so it is noted nowhere.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDllDirectoryA(_dir: *const u8) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDllDirectoryW(_dir: *const u16) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDefaultDllDirectories(_flags: u32) -> i32 {
    1
}

/// The UI language list rs2 gives (Get*PreferredUILanguages): US English,
/// by name ("en-US") or, with MUI_LANGUAGE_ID (4), by number ("0409"), as
/// a double-null-terminated list.
unsafe fn ui_languages(flags: u32, count: *mut u32, buf: *mut u16, size: *mut u32) -> i32 {
    let s: &[u8] = if flags & 4 != 0 { b"0409\0\0" } else { b"en-US\0\0" };
    if size.is_null() {
        crate::set_error(87);
        return 0;
    }
    unsafe {
        if !count.is_null() {
            *count = 1;
        }
        let have = *size as usize;
        *size = s.len() as u32;
        if buf.is_null() {
            return 1;
        }
        if have < s.len() {
            crate::set_error(122);
            return 0;
        }
        for (i, &c) in s.iter().enumerate() {
            *buf.add(i) = c as u16;
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadPreferredUILanguages(flags: u32, count: *mut u32, buf: *mut u16, size: *mut u32) -> i32 {
    unsafe { ui_languages(flags, count, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, buf: *mut u16, size: *mut u32) -> i32 {
    unsafe { ui_languages(flags, count, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemPreferredUILanguages(flags: u32, count: *mut u32, buf: *mut u16, size: *mut u32) -> i32 {
    unsafe { ui_languages(flags, count, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessPreferredUILanguages(flags: u32, count: *mut u32, buf: *mut u16, size: *mut u32) -> i32 {
    unsafe { ui_languages(flags, count, buf, size) }
}

/// GetThreadUILanguage: English, as the other ones (Delphi calls it
/// without looking whether it is there).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetThreadUILanguage() -> u16 {
    0x0409
}

/// Set{Thread,Process}PreferredUILanguages: the languages counted, and not
/// used (the messages are English).
unsafe fn set_ui_languages(langs: *const u16, count: *mut u32) -> i32 {
    let mut n = 0;
    if !langs.is_null() {
        let mut p = langs;
        unsafe {
            while *p != 0 {
                while *p != 0 {
                    p = p.add(1);
                }
                p = p.add(1);
                n += 1;
            }
        }
    }
    if !count.is_null() {
        unsafe { *count = n };
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadPreferredUILanguages(_flags: u32, langs: *const u16, count: *mut u32) -> i32 {
    unsafe { set_ui_languages(langs, count) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetProcessPreferredUILanguages(_flags: u32, langs: *const u16, count: *mut u32) -> i32 {
    unsafe { set_ui_languages(langs, count) }
}

/// SetSearchPathMode: where SearchPath looks at the current directory
/// (BASE_SEARCH_PATH_ENABLE_SAFE_SEARCHMODE and its kind): not changed.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetSearchPathMode(_flags: u32) -> i32 {
    1
}

/// rs2 is no 64-bit Windows: no process is under WOW64.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsWow64Process(_h: u32, out: *mut i32) -> i32 {
    if out.is_null() {
        crate::set_error(87);
        return 0;
    }
    unsafe { *out = 0 };
    1
}

/// SetComputerName: Windows takes the new name at the next start; rs2's
/// is HOSTNAME, set in CONFIG.SYS, so the name is checked and not kept.
fn computer_name_ok(n: &[u8]) -> bool {
    !n.is_empty() && n.len() <= 15 && n.iter().all(|&c| c.is_ascii_alphanumeric() || b"!@#$%^&')(.-_{}~".contains(&c))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetComputerNameA(name: *const u8) -> i32 {
    if name.is_null() || !computer_name_ok(unsafe { crate::cstr(name) }) {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetComputerNameW(name: *const u16) -> i32 {
    if name.is_null() || !computer_name_ok(&crate::text::from_wide(unsafe { crate::wstr(name) })) {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    TRUE
}

/// FatalAppExit: the message in a box (W32USER's MessageBox), then the
/// process ends.
fn fatal_app_exit(msg: &[u8]) -> ! {
    crate::trace(&[&b"w32: FatalAppExit: "[..], msg].concat());
    let mut hm = 0;
    let mut f = [0u8; 64];
    let mut pfn = 0usize;
    if unsafe { os2::DosLoadModule(f.as_mut_ptr(), 64, b"W32USER\0".as_ptr(), &mut hm) } == 0
        && unsafe { os2::DosQueryProcAddr(hm, 0, b"MessageBoxA\0".as_ptr(), &mut pfn) } == 0
    {
        let m = crate::z(msg);
        let box_: extern "stdcall" fn(u32, *const u8, *const u8, u32) -> i32 = unsafe { core::mem::transmute(pfn) };
        // MB_OK | MB_ICONHAND | MB_SYSTEMMODAL
        box_(0, m.as_ptr(), b"Fatal Application Exit\0".as_ptr(), 0x1010);
    }
    crate::process::ExitProcess(255)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FatalAppExitA(_action: u32, msg: *const u8) {
    fatal_app_exit(if msg.is_null() { b"" } else { unsafe { crate::cstr(msg) } })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FatalAppExitW(_action: u32, msg: *const u16) {
    let m = if msg.is_null() { Vec::new() } else { crate::text::from_wide(unsafe { crate::wstr(msg) }) };
    fatal_app_exit(&m)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemWindowsDirectoryW(buf: *mut u16, size: u32) -> u32 {
    unsafe { GetWindowsDirectoryW(buf, size) }
}

/// SetThreadIdealProcessor: rs2 picks the processor; the first was ideal.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadIdealProcessor(_h: u32, _n: u32) -> u32 {
    0
}

/// SetThreadStackGuarantee(size): STACK_OVERFLOW's handlers have the
/// kernel's four pages (api/win32.rs) whatever is asked.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetThreadStackGuarantee(size: *mut u32) -> i32 {
    unsafe { *size = 0x4000 };
    TRUE
}

/// SYSTEM_POWER_STATUS: on the mains, no battery known.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetSystemPowerStatus(s: *mut u32) -> i32 {
    unsafe {
        (s as *mut [u8; 4]).write([1, 128, 255, 0]);
        s.add(1).write(u32::MAX);
        s.add(2).write(u32::MAX);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessShutdownParameters(_level: u32, _flags: u32) -> i32 {
    TRUE
}

/// HeapQueryInformation(HeapCompatibilityInformation): an ordinary heap.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn HeapQueryInformation(_h: u32, class: u32, buf: *mut u32, n: usize, ret: *mut usize) -> i32 {
    if class != 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    if !ret.is_null() {
        unsafe { *ret = 4 };
    }
    if n < 4 {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { *buf = 0 };
    TRUE
}

/// DelayLoadFailureHook: Windows's own DLLs call it when a delay-loaded
/// function is not there; it raises what the delay-load helper would.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DelayLoadFailureHook(_dll: *const u8, _function: *const u8) -> u32 {
    unsafe extern "stdcall" {
        #[link_name = "W32NTDLL.8"]
        fn RaiseException(code: u32, flags: u32, n: u32, args: *const usize);
    }
    unsafe { RaiseException(0xc06d_007f, 0, 0, core::ptr::null()) };
    0
}
