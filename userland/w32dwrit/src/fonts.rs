//! The machine's font files: the TrueType and OpenType files of PM's
//! \PSFONTS and of Windows' FONTS directory, as families and faces.
//! What is found stays for the process' life, so objects hold plain
//! references to it.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicPtr, Ordering::*};

use gpi::fontfile::{self, Face};
use gpi::ttf::Ttf;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, how: u32, fl: u32, t: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, p: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.SetFilePointer"]
    fn SetFilePointer(h: u32, lo: i32, hi: *mut i32, how: u32) -> u32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: u32, hi: *mut u32) -> u32;
    #[link_name = "W32KERN.GetFileTime"]
    fn GetFileTime(h: u32, c: *mut u32, a: *mut u32, w: *mut u32) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.FindFirstFileW"]
    fn FindFirstFileW(spec: *const u16, fd: *mut u8) -> u32;
    #[link_name = "W32KERN.FindNextFileW"]
    fn FindNextFileW(h: u32, fd: *mut u8) -> i32;
    #[link_name = "W32KERN.FindClose"]
    fn FindClose(h: u32) -> i32;
    #[link_name = "W32KERN.GetWindowsDirectoryW"]
    fn GetWindowsDirectoryW(p: *mut u16, n: u32) -> u32;
}

const INVALID: u32 = u32::MAX;

/// Faces under Windows' names, drawn from fonts of the same widths where
/// Windows' own are not there (as W32USER's GDI does).
const SUBSTITUTES: [(&str, &str); 3] = [("Arial", "Liberation Sans"), ("Times New Roman", "Liberation Serif"), ("Courier New", "Liberation Mono")];

/// A face of a file.
pub struct Font {
    /// The file's name, with its NUL: the key of its IDWriteFontFile.
    pub path: Vec<u16>,
    /// Its place in the file.
    pub index: u32,
    pub face: Face,
    data: AtomicPtr<Data>,
}

pub struct Data {
    pub bytes: &'static [u8],
    /// The parsed font (not of collections and CFF outlines).
    pub ttf: Option<Ttf>,
}

pub struct Family {
    pub name: Vec<u16>,
    pub fonts: Vec<&'static Font>,
}

pub struct Fonts {
    pub families: Vec<Family>,
    files: Vec<Vec<u16>>,
}

struct File(u32);

impl File {
    fn open(path: &[u16]) -> Option<File> {
        // GENERIC_READ, shared for reading, OPEN_EXISTING
        let h = unsafe { CreateFileW(path.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0) };
        (h != INVALID).then_some(File(h))
    }

    fn size(&self) -> usize {
        match unsafe { GetFileSize(self.0, core::ptr::null_mut()) } {
            INVALID => 0,
            n => n as usize,
        }
    }

    fn read(&self, at: usize, n: usize) -> Option<Vec<u8>> {
        if at.checked_add(n)? > self.size() || unsafe { SetFilePointer(self.0, at as i32, core::ptr::null_mut(), 0) } == INVALID {
            return None;
        }
        let mut v = Vec::new();
        v.try_reserve_exact(n).ok()?;
        v.resize(n, 0);
        let mut got = 0;
        let ok = unsafe { ReadFile(self.0, v.as_mut_ptr(), n as u32, &mut got, 0) };
        (ok != 0 && got as usize == n).then_some(v)
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// A file's last write time (a FILETIME).
pub fn written(path: &[u16]) -> u64 {
    let mut t = [0u32; 2];
    if let Some(f) = File::open(path) {
        unsafe { GetFileTime(f.0, core::ptr::null_mut(), core::ptr::null_mut(), t.as_mut_ptr()) };
    }
    t[0] as u64 | (t[1] as u64) << 32
}

/// Keep `v` for good in `p`, unless another thread was first.
fn settle<T>(p: &AtomicPtr<T>, v: T) -> &'static T {
    let new = Box::into_raw(Box::new(v));
    match p.compare_exchange(core::ptr::null_mut(), new, AcqRel, Acquire) {
        Ok(_) => unsafe { &*new },
        Err(old) => {
            drop(unsafe { Box::from_raw(new) });
            unsafe { &*old }
        }
    }
}

impl Font {
    /// The file's contents, read when first wanted.
    pub fn data(&self) -> Option<&'static Data> {
        let d = self.data.load(Acquire);
        if !d.is_null() {
            return Some(unsafe { &*d });
        }
        let f = File::open(&self.path)?;
        let bytes: &'static [u8] = Vec::leak(f.read(0, f.size())?);
        let ttf = if self.index == 0 { Ttf::parse(bytes) } else { None };
        Some(settle(&self.data, Data { bytes, ttf }))
    }

    pub fn glyph(&self, c: u32) -> u16 {
        match (char::from_u32(c), self.data().and_then(|d| d.ttf.as_ref())) {
            (Some(c), Some(t)) => t.glyph_index(c),
            _ => 0,
        }
    }

    /// Where a table of the face is in the file.
    pub fn table(&self, tag: &[u8; 4]) -> Option<&'static [u8]> {
        let d = self.data()?.bytes;
        let base = if d.starts_with(b"ttcf") { be32(d, 12 + 4 * self.index as usize)? as usize } else { 0 };
        let n = be16(d, base + 4)? as usize;
        let r = (0..n).map(|i| base + 12 + 16 * i).find(|&r| d.get(r..r + 4) == Some(&tag[..]))?;
        let (at, len) = (be32(d, r + 8)? as usize, be32(d, r + 12)? as usize);
        d.get(at..at.checked_add(len)?)
    }

    pub fn is_cff(&self) -> bool {
        self.data().is_some_and(|d| d.bytes.starts_with(b"OTTO"))
    }
}

pub fn be16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(o..o + 2)?.try_into().ok()?))
}

pub fn be32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

/// The faces of a file (its name with a NUL).
pub fn of_file(path: &[u16]) -> Vec<&'static Font> {
    let parsed = File::open(path).and_then(|f| {
        // A few KB name a plain TrueType file; others are read whole.
        let d = fontfile::head(&mut |at, n| f.read(at, n)).or_else(|| f.read(0, f.size()))?;
        fontfile::parse(&d).filter(|p| p.truetype)
    });
    let faces = parsed.map_or(Vec::new(), |p| p.faces);
    let font = |(i, face)| &*Box::leak(Box::new(Font { path: path.to_vec(), index: i as u32, face, data: AtomicPtr::new(core::ptr::null_mut()) }));
    faces.into_iter().enumerate().map(font).collect()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn same(a: &[u16], b: &[u16]) -> bool {
    let low = |c: &u16| if (0x41..=0x5a).contains(c) { c + 32 } else { *c };
    a.iter().map(low).eq(b.iter().map(low))
}

/// The font files there are, sorted.
fn files() -> Vec<Vec<u16>> {
    let mut win = [0u16; 260];
    let n = unsafe { GetWindowsDirectoryW(win.as_mut_ptr(), 260) } as usize;
    let win = &win[..n.min(259)];
    let mut boot = 0u32;
    // QSV_BOOT_DRIVE
    unsafe { os2::DosQuerySysInfo(5, 5, &mut boot, 4) };
    let mut ps = alloc::vec![0x40 + boot.clamp(1, 26) as u16];
    ps.extend(wide(":\\PSFONTS\\"));
    let mut dirs = alloc::vec![ps];
    if !win.is_empty() {
        let mut d = win.to_vec();
        d.extend(wide("\\FONTS\\"));
        dirs.push(d);
    }
    let mut out: Vec<Vec<u16>> = Vec::new();
    for dir in dirs {
        let mut spec = dir.clone();
        spec.extend(wide("*\0"));
        // WIN32_FIND_DATAW: the name is at 44, 260 characters.
        let mut fd = [0u32; 148];
        let h = unsafe { FindFirstFileW(spec.as_ptr(), fd.as_mut_ptr() as *mut u8) };
        if h == INVALID {
            continue;
        }
        loop {
            let name: Vec<u16> = (0..260).map(|i| (fd[11 + i / 2] >> (16 * (i % 2))) as u16).take_while(|&c| c != 0).collect();
            let ext = &name[name.len().saturating_sub(4)..];
            if [".ttf", ".otf", ".ttc"].iter().any(|e| same(ext, &wide(e))) {
                let mut p = dir.clone();
                p.extend(name);
                p.push(0);
                out.push(p);
            }
            if unsafe { FindNextFileW(h, fd.as_mut_ptr() as *mut u8) } == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
    }
    out.sort();
    out
}

static FONTS: AtomicPtr<Fonts> = AtomicPtr::new(core::ptr::null_mut());

/// The machine's fonts; looked for again if `update` and files came or
/// went.
pub fn system(update: bool) -> &'static Fonts {
    let have = FONTS.load(Acquire);
    let have = (!have.is_null()).then(|| unsafe { &*have });
    if let Some(f) = have
        && !update
    {
        return f;
    }
    let files = files();
    if let Some(f) = have
        && f.files == files
    {
        return f;
    }
    let mut families: Vec<Family> = Vec::new();
    for font in files.iter().flat_map(|f| of_file(f)) {
        match families.iter_mut().find(|f| same(&f.name, &font.face.family)) {
            Some(f) => f.fonts.push(font),
            None => families.push(Family { name: font.face.family.clone(), fonts: alloc::vec![font] }),
        }
    }
    for (name, of) in SUBSTITUTES {
        let name = wide(name);
        if !families.iter().any(|f| same(&f.name, &name))
            && let Some(f) = families.iter().find(|f| same(&f.name, &wide(of)))
        {
            let fonts = f.fonts.clone();
            families.push(Family { name, fonts });
        }
    }
    families.sort_by(|a, b| a.name.cmp(&b.name));
    // (Objects may still refer to the old list: it stays.)
    let new = Box::leak(Box::new(Fonts { families, files }));
    FONTS.store(new, Release);
    new
}

impl Fonts {
    pub fn find(&self, name: &[u16]) -> Option<usize> {
        self.families.iter().position(|f| same(&f.name, name))
    }
}
