//! The clipboard (OpenClipboard, SetClipboardData...) on PM's, shared
//! with every PM and Windows 3.x program.
//!
//! - Text: PM's CF_TEXT is in PM's code page; CF_TEXT, CF_OEMTEXT and
//!   CF_UNICODETEXT are made from it. CF_UNICODETEXT is also kept as it
//!   is, for characters the code page lacks.
//! - CF_BITMAP and CF_DIB: PM gets a PM bitmap of either, and each is made
//!   from the other.
//! - CF_METAFILEPICT (in WIN16's form: a 16-bit METAFILEPICT and the
//!   metafile's bits) and CF_ENHMETAFILE (its bits), each made from the
//!   other; CF_PALETTE (a LOGPALETTE).
//! - Registered formats are PM's atoms, the same numbers in every
//!   process; Windows' other predefined formats are PM formats named
//!   "Win16 format n", as WIN16 names them.
//! - Data other than text is a PM CFI_POINTER item holding the size and
//!   the bytes, so GlobalSize comes back exact.
//! - Delayed rendering (SetClipboardData with no data) is PM's: the
//!   owner gets WM_RENDERFORMAT (PM's WM_RENDERFMT). A window that is
//!   destroyed while it owes formats gets WM_RENDERALLFORMATS first.
//! - The handles GetClipboardData gives and SetClipboardData takes are
//!   the clipboard's: freed when its contents have changed and a program
//!   opens it again.

use alloc::vec::Vec;

use crate::pm::*;
use crate::wnd::{self, hw, wnd};
use crate::{fail, far_str, rd32, wide_str, wr32, Global};

unsafe extern "C" {
    #[link_name = "PMWIN.830"]
    fn WinQuerySystemAtomTable() -> u32;
    #[link_name = "PMWIN.700"]
    fn WinAddAtom(t: u32, name: *const u8) -> u32;
    #[link_name = "PMWIN.802"]
    fn WinQueryAtomName(t: u32, a: u32, buf: *mut u8, cch: u32) -> u32;
    #[link_name = "PMGPI.601"]
    fn GpiQueryBitmapInfoHeader(hbm: u32, p: *mut u8) -> u32;
}

const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_OEMTEXT: u32 = 7;
const CF_DIB: u32 = 8;
const CF_PALETTE: u32 = 9;
const CF_UNICODETEXT: u32 = 13;
const CF_ENHMETAFILE: u32 = 14;
const CF_DSPTEXT: u32 = 0x81;
const CF_DSPBITMAP: u32 = 0x82;
const CF_DSPMETAFILEPICT: u32 = 0x83;
const CF_DSPENHMETAFILE: u32 = 0x8e;

/// PM's formats and item kinds.
const PM_TEXT: u32 = 1;
const PM_BITMAP: u32 = 2;
const PM_DSPTEXT: u32 = 3;
const CFI_HANDLE: u32 = 0x0200;
const CFI_POINTER: u32 = 0x0400;

// PM's clipboard messages and Windows'.
const PM_RENDERFMT: u32 = 0x0060;
const PM_RENDERALLFMTS: u32 = 0x0061;
const PM_DESTROYCLIPBOARD: u32 = 0x0062;
const PM_DRAWCLIPBOARD: u32 = 0x0067;
const W_RENDERFORMAT: u16 = 0x0305;
const W_RENDERALLFORMATS: u16 = 0x0306;
const W_DESTROYCLIPBOARD: u16 = 0x0307;
const W_DRAWCLIPBOARD: u16 = 0x0308;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_CLIPBOARD_NOT_OPEN: u32 = 1418;

struct Clip {
    open: bool,
    /// The window that opened the clipboard (the owner after
    /// EmptyClipboard).
    opener: u32,
    /// Rendering a delayed format (SetClipboardData without opening).
    rendering: bool,
    /// Formats this process offered without data.
    offered: Vec<u32>,
    /// The clipboard's handles: (format, handle).
    given: Vec<(u32, u32)>,
    /// PM's change count when the first of `given` was handed out.
    seq: u32,
}

static CLIP: Global<Clip> = Global::new(Clip { open: false, opener: 0, rendering: false, offered: Vec::new(), given: Vec::new(), seq: 0 });

fn c() -> &'static mut Clip {
    CLIP.get()
}

fn hab() -> u32 {
    crate::hab()
}

// ---- Formats ----

fn atom(name: &[u8]) -> u32 {
    let z = crate::z(name);
    unsafe { WinAddAtom(WinQuerySystemAtomTable(), z.as_ptr()) }
}

fn atom_name(a: u32) -> Vec<u8> {
    let mut b = [0u8; 256];
    let n = unsafe { WinQueryAtomName(WinQuerySystemAtomTable(), a, b.as_mut_ptr(), b.len() as u32) };
    b[..(n as usize).min(255)].to_vec()
}

/// The PM format a Windows format is kept as.
fn pm_format(f: u32) -> u32 {
    match f {
        CF_TEXT | CF_OEMTEXT => PM_TEXT,
        CF_DSPTEXT => PM_DSPTEXT,
        CF_BITMAP | CF_DSPBITMAP => PM_BITMAP,
        0xc000..=0xffff => f,
        _ => atom(alloc::format!("Win16 format {f}").as_bytes()),
    }
}

/// The Windows format of a PM format.
fn win_format(f: u32) -> Option<u32> {
    match f {
        PM_TEXT => Some(CF_TEXT),
        PM_DSPTEXT => Some(CF_DSPTEXT),
        PM_BITMAP => Some(CF_BITMAP),
        0xc000..=0xffff => {
            let n = atom_name(f);
            match n.strip_prefix(b"Win16 format ") {
                Some(d) => d.iter().try_fold(0u32, |v, &c| c.is_ascii_digit().then(|| v * 10 + (c - b'0') as u32)),
                None => Some(f),
            }
        }
        _ => None,
    }
}

/// Is format `f` on PM's clipboard?
fn pm_has(f: u32) -> bool {
    let mut info = 0;
    unsafe { WinQueryClipbrdFmtInfo(hab(), f, &mut info) != 0 }
}

/// Is a Windows format there (with the ones made from others)?
fn available(f: u32) -> bool {
    match f {
        0 => false,
        CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT => pm_has(PM_TEXT),
        CF_DIB => pm_has(pm_format(CF_DIB)) || pm_has(PM_BITMAP),
        CF_METAFILEPICT | CF_ENHMETAFILE => pm_has(pm_format(CF_METAFILEPICT)) || pm_has(pm_format(CF_ENHMETAFILE)),
        _ => pm_has(pm_format(f)),
    }
}

/// The Windows formats on the clipboard: those that were put there, in
/// their order, then the ones made from them.
fn formats() -> Vec<u32> {
    let mut v = Vec::new();
    let mut f = 0;
    loop {
        f = unsafe { WinEnumClipbrdFmts(hab(), f) };
        if f == 0 {
            break;
        }
        if let Some(w) = win_format(f) {
            if !v.contains(&w) {
                v.push(w);
            }
        }
    }
    for (from, to) in [
        (CF_TEXT, CF_UNICODETEXT),
        (CF_TEXT, CF_OEMTEXT),
        (CF_BITMAP, CF_DIB),
        (CF_METAFILEPICT, CF_ENHMETAFILE),
        (CF_ENHMETAFILE, CF_METAFILEPICT),
    ] {
        if v.contains(&from) && !v.contains(&to) {
            v.push(to);
        }
    }
    v
}

// ---- Data in PM's items ----

/// Give PM giveable memory with `bytes` (CFI_POINTER), their number in
/// front if `sized`.
fn put_bytes(f: u32, bytes: &[u8], sized: bool) -> bool {
    let n = bytes.len() + if sized { 4 } else { 0 };
    let mut p: *mut u8 = core::ptr::null_mut();
    if unsafe { os2::DosAllocSharedMem(&mut p, core::ptr::null(), n.max(1) as u32, os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT | os2::OBJ_GIVEABLE) } != 0 {
        return false;
    }
    unsafe {
        let mut q = p;
        if sized {
            (q as *mut u32).write_unaligned(bytes.len() as u32);
            q = q.add(4);
        }
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), q, bytes.len());
        if WinSetClipbrdData(hab(), p as u32, f, CFI_POINTER) != 0 {
            return true;
        }
        os2::DosFreeMem(p);
    }
    false
}

/// The bytes of a sized item.
fn get_bytes(f: u32) -> Option<Vec<u8>> {
    let p = unsafe { WinQueryClipbrdData(hab(), f) } as *const u8;
    if p.is_null() {
        return None;
    }
    let n = unsafe { (p as *const u32).read_unaligned() } as usize;
    Some(unsafe { core::slice::from_raw_parts(p.add(4), n) }.to_vec())
}

fn block_bytes(g: u32) -> Vec<u8> {
    let n = crate::kern::global_size(g as usize) as usize;
    let p = crate::kern::global_lock(g as usize);
    if p == 0 {
        return Vec::new();
    }
    let v = unsafe { core::slice::from_raw_parts(p as *const u8, n) }.to_vec();
    crate::kern::global_unlock(g as usize);
    v
}

/// A global block (GMEM_MOVEABLE | GMEM_DDESHARE) with `bytes`.
fn new_block(bytes: &[u8]) -> usize {
    let g = crate::kern::global_alloc(0x2042, bytes.len().max(1) as usize);
    let p = crate::kern::global_lock(g);
    if p == 0 {
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len()) };
    crate::kern::global_unlock(g);
    g
}

/// The size of a DIB's header and colour table.
fn dib_header_size(d: &[u8]) -> usize {
    if d.len() < 16 {
        return d.len();
    }
    let rd = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
    let fix = rd(0) as usize;
    if fix == 12 {
        let bits = u16::from_le_bytes([d[10], d[11]]);
        return 12 + if bits <= 8 { 3 << bits } else { 0 };
    }
    let bits = u16::from_le_bytes([d[14], d[15]]);
    let used = if fix >= 36 && d.len() >= 36 { rd(32) } else { 0 };
    let n = if used != 0 { used as usize } else if bits <= 8 { 1 << bits } else { 0 };
    // BI_BITFIELDS: three masks.
    let masks = if fix == 40 && d.len() >= 20 && rd(16) == 3 { 12 } else { 0 };
    fix.saturating_add(n.saturating_mul(4)).saturating_add(masks)
}

/// A 24-bit DIB of a PM bitmap.
fn pm_to_dib(hbm: u32) -> Option<Vec<u8>> {
    let mut hdr = [0u8; 40];
    hdr[0] = 40;
    if unsafe { GpiQueryBitmapInfoHeader(hbm, hdr.as_mut_ptr()) } == 0 {
        return None;
    }
    let w = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
    let h = u32::from_le_bytes(hdr[8..12].try_into().unwrap()) as usize;
    let stride = (w * 3).next_multiple_of(4);
    let mut info = [0u8; 40];
    info[0] = 40;
    info[4..8].copy_from_slice(&(w as u32).to_le_bytes());
    info[8..12].copy_from_slice(&(h as u32).to_le_bytes());
    info[12] = 1;
    info[14] = 24;
    info[20..24].copy_from_slice(&((stride * h) as u32).to_le_bytes());
    let mut bits = alloc::vec![0u8; stride * h];
    let dc = unsafe { DevOpenDC(hab(), 8, b"*\0".as_ptr(), 0, core::ptr::null(), 0) };
    if dc == 0 {
        return None;
    }
    let size = [0i32, 0];
    // PU_PELS | GPIT_MICRO | GPIA_ASSOC
    let ps = unsafe { GpiCreatePS(hab(), dc, size.as_ptr(), 0x0008 | 0x1000 | 0x4000) };
    let mut ok = false;
    if ps != 0 {
        unsafe {
            GpiSetBitmap(ps, hbm);
            let mut q = info;
            ok = GpiQueryBitmapBits(ps, 0, h as i32, bits.as_mut_ptr(), q.as_mut_ptr()) > 0;
            GpiSetBitmap(ps, 0);
            GpiDestroyPS(ps);
        }
    }
    unsafe { DevCloseDC(dc) };
    if !ok {
        return None;
    }
    let mut d = info.to_vec();
    d.extend_from_slice(&bits);
    Some(d)
}

/// PM's bitmap item from a GDI bitmap (the program's stays as it is).
fn put_bitmap(h: u32) -> bool {
    let Some((hbm, ..)) = crate::bitmap::bitmap_of(h as u16) else { return false };
    let Some(d) = pm_to_dib(hbm) else { return false };
    let copy = unsafe { GpiCreateBitmap(0, d.as_ptr(), 4, d.as_ptr().add(40), d.as_ptr()) };
    if copy == 0 {
        return false;
    }
    if unsafe { WinSetClipbrdData(hab(), copy, PM_BITMAP, CFI_HANDLE) } == 0 {
        unsafe { GpiDeleteBitmap(copy) };
        return false;
    }
    true
}

/// The PM bitmap, as a GDI bitmap.
fn get_bitmap() -> u32 {
    let hbm = unsafe { WinQueryClipbrdData(hab(), PM_BITMAP) };
    if hbm == 0 {
        return 0;
    }
    pm_to_dib(hbm).map_or(0, |d| crate::bitmap::from_dib(&d) as u32)
}

/// METAFILEPICT (mm, xExt, yExt, hMF) as WIN16 keeps it: 16-bit fields,
/// then the metafile's bits. Extents too big for 16 bits keep their
/// proportions.
fn pack_mfp(g: u32) -> Option<Vec<u8>> {
    let m = block_bytes(g);
    if m.len() < MFP_HMF + crate::W {
        return None;
    }
    let rd = |o: usize| i32::from_le_bytes(m[o..o + 4].try_into().unwrap());
    let (mm, mut x, mut y, hmf) = (rd(0), rd(4), rd(8), rd(MFP_HMF) as u32);
    while x.unsigned_abs() > 0x7fff || y.unsigned_abs() > 0x7fff {
        x /= 2;
        y /= 2;
    }
    let n = crate::wmf::GetMetaFileBitsEx(hmf, 0, core::ptr::null_mut());
    let mut v = alloc::vec![0u8; 8 + n as usize];
    v[..2].copy_from_slice(&(mm as i16).to_le_bytes());
    v[2..4].copy_from_slice(&(x as i16).to_le_bytes());
    v[4..6].copy_from_slice(&(y as i16).to_le_bytes());
    crate::wmf::GetMetaFileBitsEx(hmf, n, unsafe { v.as_mut_ptr().add(8) });
    Some(v)
}

fn mfp_block(mm: i32, x: i32, y: i32, hmf: usize) -> usize {
    let mut v = Vec::with_capacity(24);
    for n in [mm, x, y] {
        v.extend_from_slice(&n.to_le_bytes());
    }
    v.resize(MFP_HMF, 0);
    v.extend_from_slice(&hmf.to_le_bytes());
    new_block(&v)
}

fn emf_bits(h: u32) -> Vec<u8> {
    let n = crate::emf::GetEnhMetaFileBits(h, 0, core::ptr::null_mut());
    let mut v = alloc::vec![0u8; n as usize];
    crate::emf::GetEnhMetaFileBits(h, n, v.as_mut_ptr());
    v
}

const MM_ANISOTROPIC: i32 = 8;
/// METAFILEPICT: mm, xExt, yExt, hMF.
const MFP_HMF: usize = crate::at(12, 16);

fn get_metafile(f: u32) -> usize {
    let emf = if f == CF_DSPMETAFILEPICT || f == CF_DSPENHMETAFILE { CF_DSPENHMETAFILE } else { CF_ENHMETAFILE };
    let wmf = if emf == CF_ENHMETAFILE { CF_METAFILEPICT } else { CF_DSPMETAFILEPICT };
    if f == emf {
        if let Some(b) = get_bytes(pm_format(emf)) {
            return crate::emf::SetEnhMetaFileBits(b.len() as u32, b.as_ptr());
        }
        let Some(b) = get_bytes(pm_format(wmf)).filter(|b| b.len() > 8) else { return 0 };
        let w = |o: usize| i16::from_le_bytes([b[o], b[o + 1]]) as i32;
        let mfp = [w(0), w(2), w(4), 0];
        return crate::wmf::SetWinMetaFileBits(b.len() as u32 - 8, b[8..].as_ptr(), 0, mfp.as_ptr() as usize);
    }
    if let Some(b) = get_bytes(pm_format(wmf)).filter(|b| b.len() > 8) {
        let w = |o: usize| i16::from_le_bytes([b[o], b[o + 1]]) as i32;
        let hmf = crate::wmf::SetMetaFileBitsEx(b.len() as u32 - 8, b[8..].as_ptr());
        return if hmf == 0 { 0 } else { mfp_block(w(0), w(2), w(4), hmf) };
    }
    let Some(b) = get_bytes(pm_format(emf)).filter(|b| b.len() >= 40) else { return 0 };
    let rd = |o: usize| i32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    // rclFrame: the picture's size (HIMETRIC).
    let (x, y) = (rd(32) - rd(24), rd(36) - rd(28));
    let h = crate::emf::SetEnhMetaFileBits(b.len() as u32, b.as_ptr());
    if h == 0 {
        return 0;
    }
    let n = crate::wmf::GetWinMetaFileBits(h as u32, 0, core::ptr::null_mut(), MM_ANISOTROPIC, 0);
    let mut v = alloc::vec![0u8; n as usize];
    crate::wmf::GetWinMetaFileBits(h as u32, n, v.as_mut_ptr(), MM_ANISOTROPIC, 0);
    crate::emf::DeleteEnhMetaFile(h as u32);
    let hmf = crate::wmf::SetMetaFileBitsEx(n, v.as_ptr());
    if hmf == 0 { 0 } else { mfp_block(MM_ANISOTROPIC, x, y, hmf) }
}

/// Free a handle of the clipboard's.
fn free(f: u32, h: u32) {
    match f {
        CF_BITMAP | CF_DSPBITMAP | CF_PALETTE => {
            crate::gdi32::DeleteObject(h);
        }
        CF_ENHMETAFILE | CF_DSPENHMETAFILE => {
            crate::emf::DeleteEnhMetaFile(h);
        }
        CF_METAFILEPICT | CF_DSPMETAFILEPICT => {
            let m = block_bytes(h);
            if m.len() >= MFP_HMF + crate::W {
                crate::wmf::DeleteMetaFile(u32::from_le_bytes(m[MFP_HMF..MFP_HMF + 4].try_into().unwrap()) as _);
            }
            crate::kern::global_free(h as usize);
        }
        // CF_PRIVATEFIRST..CF_PRIVATELAST are the program's to free.
        0x200..=0x2ff => {}
        _ => crate::kern::global_free(h as usize),
    }
}

fn free_given() {
    for (f, h) in core::mem::take(&mut c().given) {
        free(f, h);
    }
}

fn until_nul(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]
}

/// Keep `h` (format `f`) on PM's clipboard.
fn store(f: u32, h: u32) -> bool {
    let pf = pm_format(f);
    match f {
        CF_TEXT | CF_OEMTEXT | CF_DSPTEXT => {
            let b = block_bytes(h);
            let t = until_nul(&b);
            let t = if f == CF_OEMTEXT { t.to_vec() } else { crate::kern::to_pm(t) };
            put_bytes(pf, &crate::z(&t), false)
        }
        CF_UNICODETEXT => {
            let b = block_bytes(h);
            let ok = put_bytes(pf, &b, true);
            let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
            // (Text the program put there itself stays.)
            if ok && (c().offered.contains(&f) && !c().offered.contains(&CF_TEXT) || !pm_has(PM_TEXT)) {
                put_bytes(PM_TEXT, &crate::z(&crate::kern::to_pm(&crate::narrow(&w))), false);
            }
            ok
        }
        CF_BITMAP | CF_DSPBITMAP => put_bitmap(h),
        CF_METAFILEPICT | CF_DSPMETAFILEPICT => pack_mfp(h).is_some_and(|v| put_bytes(pf, &v, true)),
        CF_ENHMETAFILE | CF_DSPENHMETAFILE => {
            let b = emf_bits(h);
            !b.is_empty() && put_bytes(pf, &b, true)
        }
        CF_PALETTE => {
            let n = crate::gdi32::GetPaletteEntries(h, 0, 0, 0);
            let mut v = alloc::vec![0u32; n as usize + 1];
            crate::gdi32::GetPaletteEntries(h, 0, n, unsafe { v.as_mut_ptr().add(1) } as usize);
            v[0] = 0x300 | n << 16;
            let b: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
            n != 0 && put_bytes(pf, &b, true)
        }
        _ => {
            let b = block_bytes(h);
            let ok = put_bytes(pf, &b, true);
            let hs = dib_header_size(&b);
            if ok && f == CF_DIB && hs >= 12 && b.len() > hs && !pm_has(PM_BITMAP) {
                let hbm = unsafe { GpiCreateBitmap(0, b.as_ptr(), 4, b.as_ptr().add(hs), b.as_ptr()) };
                if hbm != 0 && unsafe { WinSetClipbrdData(hab(), hbm, PM_BITMAP, CFI_HANDLE) } == 0 {
                    unsafe { GpiDeleteBitmap(hbm) };
                }
            }
            ok
        }
    }
}

/// A new handle for what PM's clipboard has (format `f`).
fn fetch(f: u32) -> usize {
    match f {
        CF_TEXT | CF_OEMTEXT | CF_DSPTEXT => {
            let p = unsafe { WinQueryClipbrdData(hab(), pm_format(f)) } as *const u8;
            if p.is_null() {
                return 0;
            }
            let t = unsafe { crate::cstr(p) };
            let t = if f == CF_OEMTEXT { t.to_vec() } else { crate::kern::from_pm_str(t) };
            new_block(&crate::z(&t))
        }
        CF_UNICODETEXT => {
            let pf = pm_format(f);
            if pm_has(pf) {
                if let Some(b) = get_bytes(pf) {
                    return new_block(&b);
                }
            }
            let Some(t) = text() else { return 0 };
            let b: Vec<u8> = crate::zw(&crate::to_wide(&t)).iter().flat_map(|c| c.to_le_bytes()).collect();
            new_block(&b)
        }
        CF_BITMAP | CF_DSPBITMAP => get_bitmap() as usize,
        CF_DIB => {
            if let Some(b) = get_bytes(pm_format(f)) {
                return new_block(&b);
            }
            let hbm = unsafe { WinQueryClipbrdData(hab(), PM_BITMAP) };
            if hbm == 0 { 0 } else { pm_to_dib(hbm).map_or(0, |d| new_block(&d)) }
        }
        CF_METAFILEPICT | CF_ENHMETAFILE | CF_DSPMETAFILEPICT | CF_DSPENHMETAFILE => get_metafile(f),
        CF_PALETTE => get_bytes(pm_format(f)).filter(|b| b.len() >= 8).map_or(0, |b| crate::gdi32::CreatePalette(b.as_ptr() as usize)),
        _ => get_bytes(pm_format(f)).map_or(0, |b| new_block(&b)),
    }
}

// ---- For the controls (EDIT) ----

/// Text on the clipboard, in the program's code page.
pub fn text() -> Option<Vec<u8>> {
    let was = c().open;
    if !was && unsafe { WinOpenClipbrd(hab()) } == 0 {
        return None;
    }
    let p = unsafe { WinQueryClipbrdData(hab(), PM_TEXT) } as *const u8;
    let r = if p.is_null() { None } else { Some(crate::kern::from_pm_str(unsafe { crate::cstr(p) })) };
    if !was {
        unsafe { WinCloseClipbrd(hab()) };
    }
    r
}

/// Put text on the clipboard (replacing what is there).
pub fn set_text(t: &[u8]) -> bool {
    let was = c().open;
    if !was && unsafe { WinOpenClipbrd(hab()) } == 0 {
        return false;
    }
    unsafe { WinEmptyClipbrd(hab()) };
    c().offered.clear();
    let ok = put_bytes(PM_TEXT, &crate::z(&crate::kern::to_pm(t)), false);
    if !was {
        unsafe { WinCloseClipbrd(hab()) };
    }
    ok
}

// ---- Messages ----

pub fn is_message(m: u32) -> bool {
    matches!(m, PM_RENDERFMT | PM_RENDERALLFMTS | PM_DESTROYCLIPBOARD | PM_DRAWCLIPBOARD)
}

/// PM's clipboard message (its format in mp1) as Windows' one.
pub fn translate(m: u32, mp1: u32) -> (u16, usize, usize) {
    match m {
        PM_RENDERFMT => {
            // The program renders with SetClipboardData (unopened): the
            // format it offered, which may be another kind of text.
            c().rendering = true;
            let f = win_format(mp1).unwrap_or(0);
            let o = &c().offered;
            let alike: &[u32] = match f {
                CF_TEXT => &[CF_TEXT, CF_UNICODETEXT, CF_OEMTEXT],
                CF_BITMAP => &[CF_BITMAP, CF_DIB],
                _ => &[],
            };
            (W_RENDERFORMAT, (alike.iter().copied().find(|x| o.contains(x)).unwrap_or(f)) as usize, 0)
        }
        PM_RENDERALLFMTS => (W_RENDERALLFORMATS, 0, 0),
        PM_DESTROYCLIPBOARD => (W_DESTROYCLIPBOARD, 0, 0),
        _ => (W_DRAWCLIPBOARD, (hwnd_for(unsafe { WinQueryClipbrdViewer(hab()) })) as usize, 0),
    }
}

/// A window is being destroyed: what it owes the clipboard is rendered.
pub fn window_going(h: u16) {
    if crate::kern::host().is_some() || c().offered.is_empty() {
        return;
    }
    let pm = wnd(h).map_or(0, |w| w.client);
    if pm != 0 && unsafe { WinQueryClipbrdOwner(hab()) } == pm {
        wnd::send(h, W_RENDERALLFORMATS, 0, 0);
        c().offered.clear();
    }
}

fn hwnd_for(pm: u32) -> u32 {
    if pm == 0 {
        return 0;
    }
    match wnd::hwnd_of(pm) {
        0 => crate::foreign::hwnd_of_pm(pm),
        h => h as u32,
    }
}

fn pm_for(h: u32) -> u32 {
    if h == 0 {
        return 0;
    }
    wnd(hw(h)).map(|w| w.client).or_else(|| crate::foreign::pm(h)).unwrap_or(0)
}

// ---- The API ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenClipboard(h: u32) -> i32 {
    if c().open {
        // Open for this window: again; for another one: no.
        return if c().opener == h { 1 } else { fail(5, 0) };
    }
    if unsafe { WinOpenClipbrd(hab()) } == 0 {
        return fail(5, 0);
    }
    c().open = true;
    c().opener = h;
    if unsafe { Rs2QueryClipbrdSeq() } != c().seq {
        free_given();
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseClipboard() -> i32 {
    if !c().open {
        return fail(ERROR_CLIPBOARD_NOT_OPEN, 0);
    }
    c().open = false;
    unsafe { WinCloseClipbrd(hab()) };
    // What this program put there is what `given` holds.
    c().seq = unsafe { Rs2QueryClipbrdSeq() };
    1
}

/// EmptyClipboard: the window that opened it owns it now.
#[unsafe(no_mangle)]
pub extern "stdcall" fn EmptyClipboard() -> i32 {
    if !c().open {
        return fail(ERROR_CLIPBOARD_NOT_OPEN, 0);
    }
    unsafe {
        WinEmptyClipbrd(hab());
        WinSetClipbrdOwner(hab(), pm_for(c().opener));
    }
    c().offered.clear();
    free_given();
    1
}

/// SetClipboardData(format, handle): the clipboard's from now on; no
/// handle: the owner renders the format when asked.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetClipboardData(f: u32, h: u32) -> usize {
    if !c().open && !c().rendering {
        return fail(ERROR_CLIPBOARD_NOT_OPEN, 0);
    }
    if f == 0 {
        return fail(87, 0);
    }
    if crate::tracing() {
        crate::trace(format_args!("W32 SetClipboardData {f:#x} {h:#x}"));
    }
    if h == 0 {
        let pf = pm_format(f);
        unsafe { WinSetClipbrdData(hab(), 0, pf, if pf == PM_BITMAP { CFI_HANDLE } else { CFI_POINTER }) };
        let base = match f {
            CF_UNICODETEXT => PM_TEXT,
            CF_DIB => PM_BITMAP,
            _ => 0,
        };
        if base != 0 && !pm_has(base) {
            unsafe { WinSetClipbrdData(hab(), 0, base, if base == PM_BITMAP { CFI_HANDLE } else { CFI_POINTER }) };
        }
        if !c().offered.contains(&f) {
            c().offered.push(f);
        }
        return 0;
    }
    if !store(f, h) {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    if !c().open {
        // The WM_RENDERFORMAT's format.
        c().rendering = false;
    }
    c().offered.retain(|&x| x != f);
    if let Some(i) = c().given.iter().position(|x| x.0 == f) {
        let (f, old) = c().given.remove(i);
        if old != h {
            free(f, old);
        }
    }
    c().given.push((f, h));
    crate::handle(h)
}

/// GetClipboardData(format): a handle of the clipboard's.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipboardData(f: u32) -> usize {
    if !c().open {
        return fail(ERROR_CLIPBOARD_NOT_OPEN, 0);
    }
    if let Some(&(_, h)) = c().given.iter().find(|x| x.0 == f) {
        return crate::handle(h);
    }
    if !available(f) {
        return 0;
    }
    let h = fetch(f);
    if crate::tracing() {
        crate::trace(format_args!("W32 GetClipboardData {f:#x} -> {h:#x}"));
    }
    // (Rendering in this process may have given one.)
    if let Some(&(_, g)) = c().given.iter().find(|x| x.0 == f) {
        if h != 0 && h != crate::handle(g) {
            free(f, h as u32);
        }
        return crate::handle(g);
    }
    if h != 0 {
        c().given.push((f, h as u32));
    }
    h
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsClipboardFormatAvailable(f: u32) -> i32 {
    available(f) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CountClipboardFormats() -> i32 {
    formats().len() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumClipboardFormats(f: u32) -> u32 {
    let v = formats();
    let next = if f == 0 { v.first() } else { v.iter().position(|&x| x == f).and_then(|i| v.get(i + 1)) };
    next.copied().unwrap_or_else(|| fail(0, 0))
}

/// GetPriorityClipboardFormat(formats, n): the first one there; 0 for an
/// empty clipboard, -1 if it has none of them.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPriorityClipboardFormat(p: usize, n: i32) -> i32 {
    if formats().is_empty() {
        return 0;
    }
    (0..n.max(0) as u32).map(|i| rd32(p, (4 * i) as usize)).find(|&f| available(f)).map_or(-1, |f| f as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterClipboardFormatA(n: usize) -> u32 {
    crate::user32::register_message(far_str(n).unwrap_or(b""))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterClipboardFormatW(n: usize) -> u32 {
    crate::user32::register_message(&wide_str(n).unwrap_or_default())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipboardFormatNameA(f: u32, b: usize, m: i32) -> i32 {
    if !(0xc000..=0xffff).contains(&f) {
        return fail(87, 0);
    }
    crate::copy_out(&atom_name(f), b as *mut u8, m) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipboardFormatNameW(f: u32, b: usize, m: i32) -> i32 {
    if !(0xc000..=0xffff).contains(&f) {
        return fail(87, 0);
    }
    crate::copy_out_w(&crate::to_wide(&atom_name(f)), b as *mut u16, m) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipboardOwner() -> usize {
    crate::handle(hwnd_for(unsafe { WinQueryClipbrdOwner(hab()) }))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetOpenClipboardWindow() -> usize {
    if c().open { crate::handle(c().opener) } else { 0 }
}

/// SetClipboardViewer: PM has one viewer; the program passes the
/// messages on to the one that was.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetClipboardViewer(h: u32) -> usize {
    let old = unsafe { WinQueryClipbrdViewer(hab()) };
    unsafe { WinSetClipbrdViewer(hab(), pm_for(h)) };
    crate::handle(hwnd_for(old))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipboardViewer() -> usize {
    crate::handle(hwnd_for(unsafe { WinQueryClipbrdViewer(hab()) }))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeClipboardChain(rm: u32, next: u32) -> i32 {
    if unsafe { WinQueryClipbrdViewer(hab()) } == pm_for(rm) {
        unsafe { WinSetClipbrdViewer(hab(), pm_for(next)) };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddClipboardFormatListener(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveClipboardFormatListener(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipboardSequenceNumber() -> u32 {
    unsafe { Rs2QueryClipbrdSeq() }.wrapping_add(1)
}

/// GetUpdatedClipboardFormats(formats, n, &count): those on the
/// clipboard.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUpdatedClipboardFormats(p: usize, n: u32, out: usize) -> i32 {
    if out == 0 {
        return fail(87, 0);
    }
    let v = formats();
    wr32(out, 0, v.len() as u32);
    if (v.len() as u32) > n || (p == 0 && !v.is_empty()) {
        return fail(122, 0);
    }
    for (i, f) in v.iter().enumerate() {
        wr32(p, (4 * i as u32) as usize, *f);
    }
    1
}
