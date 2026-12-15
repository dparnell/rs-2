//! The module handles of rs2's own Win32 DLLs.
//!
//! On Windows an HMODULE is the address of the DLL's image, and programs
//! look there: Microsoft's layer for Unicode (unicows.lib, linked into
//! Java 5's awt.dll) finds KERNEL32's and USER32's functions by walking
//! their export tables, API hookers and packers do the same. rs2's DLLs
//! are LX modules, so each one a program asks for gets an image to show:
//! the MS-DOS and PE headers and an export directory (names sorted, as
//! the linker leaves them) whose RVAs lead to the DLL's functions. The
//! functions lie outside the image; RVAs are added modulo 2^32.

use alloc::vec::Vec;

use crate::{z, Global};

unsafe extern "C" {
    #[link_name = "RS2API.438"]
    fn Rs2W32ModuleExports(hmte: u32, prefix: *const u8, buf: *mut u8, cb: u32) -> u32;
}

#[derive(Clone, Copy)]
pub struct Facade {
    pub base: u32,
    pub hmte: u32,
    /// W32STUB's number of the DLL it only has stubs for, else 0.
    pub stub: u32,
}

static FACADES: Global<Vec<Facade>> = Global::new(Vec::new());

/// The façade at `base`.
pub fn find(base: u32) -> Option<Facade> {
    FACADES.with(|f| f.iter().find(|x| x.base == base).copied())
}

/// The module handle of rs2's DLL `hmte` that programs call `name`
/// (`stub`: the DLL `stub` of W32STUB's); `hmte` itself when there is no
/// memory for the image.
pub fn handle(hmte: u32, stub: u32, name: &[u8]) -> u32 {
    if let Some(b) = FACADES.with(|f| f.iter().find(|x| x.hmte == hmte && x.stub == stub).map(|x| x.base)) {
        return b;
    }
    let Some(base) = build(hmte, stub, name) else { return hmte };
    // Another thread may have been quicker: its image is the module.
    FACADES.with(|f| match f.iter().find(|x| x.hmte == hmte && x.stub == stub) {
        Some(x) => x.base,
        None => {
            f.push(Facade { base, hmte, stub });
            base
        }
    })
}

/// The exports: (name, ordinal, address), in the names' order.
fn exports(hmte: u32, prefix: &[u8]) -> Vec<(Vec<u8>, u32, u32)> {
    let p = z(prefix);
    let mut buf = alloc::vec![0u8; 0x1_0000];
    loop {
        let need = unsafe { Rs2W32ModuleExports(hmte, p.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if need <= buf.len() {
            buf.truncate(need);
            break;
        }
        buf = alloc::vec![0u8; need];
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + 7 <= buf.len() {
        let addr = u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
        let ord = u16::from_le_bytes([buf[i + 4], buf[i + 5]]) as u32;
        let n = buf[i + 6] as usize;
        out.push((buf[i + 7..i + 7 + n].to_vec(), ord, addr));
        i += 7 + n;
    }
    out.sort();
    out
}

fn build(hmte: u32, stub: u32, name: &[u8]) -> Option<u32> {
    const EXPORTS: usize = 0x200;
    let mut prefix = Vec::new();
    if stub != 0 {
        prefix.extend_from_slice(&name.to_ascii_uppercase());
        prefix.push(b'.');
    }
    let ex = exports(hmte, &prefix);
    let lo = ex.iter().map(|e| e.1).min().unwrap_or(1);
    let slots = ex.iter().map(|e| e.1 - lo + 1).max().unwrap_or(0) as usize;
    // The directory, the functions, the names' addresses and ordinals,
    // then the strings.
    let funcs = EXPORTS + 40;
    let names = funcs + slots * 4;
    let ords = names + ex.len() * 4;
    let dll = ords + ex.len() * 2;
    let total = dll + name.len() + 5 + ex.iter().map(|e| e.0.len() + 1).sum::<usize>();
    let size = (total + 0xfff) & !0xfff;
    let mut mem: *mut u8 = core::ptr::null_mut();
    // PAG_READ | PAG_WRITE | PAG_COMMIT: private, zeroed.
    if unsafe { os2::DosAllocMem(&mut mem, size as u32, 0x13) } != 0 {
        return None;
    }
    let base = mem as u32;
    let b = unsafe { core::slice::from_raw_parts_mut(mem, size) };
    let w16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    b[..2].copy_from_slice(b"MZ");
    w32(b, 0x3c, 0x80);
    // IMAGE_FILE_HEADER: i386, no sections, a 32-bit DLL.
    b[0x80..0x84].copy_from_slice(b"PE\0\0");
    w16(b, 0x84, 0x14c);
    w16(b, 0x94, 0xe0);
    w16(b, 0x96, 0x210e);
    // IMAGE_OPTIONAL_HEADER.
    let o = 0x98;
    w16(b, o, 0x10b);
    w32(b, o + 28, base);
    w32(b, o + 32, 0x1000);
    w32(b, o + 36, 0x200);
    // Versions as Windows XP's: the system's and the subsystem's.
    w16(b, o + 40, 5);
    w16(b, o + 42, 1);
    w16(b, o + 44, 5);
    w16(b, o + 46, 1);
    w16(b, o + 48, 4);
    w32(b, o + 56, size as u32);
    w32(b, o + 60, EXPORTS as u32);
    w16(b, o + 68, 3);
    w32(b, o + 92, 16);
    w32(b, o + 96, EXPORTS as u32);
    w32(b, o + 100, (total - EXPORTS) as u32);
    // IMAGE_EXPORT_DIRECTORY.
    w32(b, EXPORTS + 12, dll as u32);
    w32(b, EXPORTS + 16, lo);
    w32(b, EXPORTS + 20, slots as u32);
    w32(b, EXPORTS + 24, ex.len() as u32);
    w32(b, EXPORTS + 28, funcs as u32);
    w32(b, EXPORTS + 32, names as u32);
    w32(b, EXPORTS + 36, ords as u32);
    b[dll..dll + name.len()].copy_from_slice(name);
    b[dll + name.len()..dll + name.len() + 4].copy_from_slice(b".dll");
    let mut at = dll + name.len() + 5;
    for (i, (n, ord, addr)) in ex.iter().enumerate() {
        w32(b, funcs + (ord - lo) as usize * 4, addr.wrapping_sub(base));
        w32(b, names + i * 4, at as u32);
        w16(b, ords + i * 2, (ord - lo) as u16);
        b[at..at + n.len()].copy_from_slice(n);
        at += n.len() + 1;
    }
    Some(base)
}
