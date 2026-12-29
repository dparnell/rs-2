//! SHGetFileInfo, and the system image lists (small 16 x 16, large 32 x
//! 32: COMCTL32 image lists, made once a process) of rs2's own icons:
//! a document, a folder (closed and open), a hard disk, a floppy, a CD,
//! the computer, the desktop, an application, a network drive.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::folder::*;
use crate::pidl::*;
use crate::*;

const SHGFI_ICON: u32 = 0x100;
const SHGFI_DISPLAYNAME: u32 = 0x200;
const SHGFI_TYPENAME: u32 = 0x400;
const SHGFI_ATTRIBUTES: u32 = 0x800;
const SHGFI_ICONLOCATION: u32 = 0x1000;
const SHGFI_EXETYPE: u32 = 0x2000;
const SHGFI_SYSICONINDEX: u32 = 0x4000;
const SHGFI_SMALLICON: u32 = 0x1;
const SHGFI_OPENICON: u32 = 0x2;
const SHGFI_SHELLICONSIZE: u32 = 0x4;
const SHGFI_PIDL: u32 = 0x8;
const SHGFI_USEFILEATTRIBUTES: u32 = 0x10;

pub const ICON_DOCUMENT: i32 = 0;
pub const ICON_FOLDER: i32 = 1;
pub const ICON_FOLDER_OPEN: i32 = 2;
pub const ICON_DISK: i32 = 3;
pub const ICON_FLOPPY: i32 = 4;
pub const ICON_CD: i32 = 5;
pub const ICON_COMPUTER: i32 = 6;
pub const ICON_DESKTOP: i32 = 7;
pub const ICON_APP: i32 = 8;
pub const ICON_NETDRIVE: i32 = 9;

unsafe extern "stdcall" {
    #[link_name = "W32CCTL.ImageList_Create"]
    fn ImageList_Create(cx: i32, cy: i32, flags: u32, initial: i32, grow: i32) -> u32;
    #[link_name = "W32CCTL.ImageList_Add"]
    fn ImageList_Add(h: u32, image: u32, mask: u32) -> i32;
    #[link_name = "W32CCTL.ImageList_GetIcon"]
    fn ImageList_GetIcon(h: u32, i: i32, flags: u32) -> u32;
    #[link_name = "W32USER.GetDC"]
    fn GetDC(h: u32) -> u32;
    #[link_name = "W32USER.ReleaseDC"]
    fn ReleaseDC(h: u32, dc: u32) -> i32;
    #[link_name = "W32USER.CreateCompatibleBitmap"]
    fn CreateCompatibleBitmap(dc: u32, w: i32, h: i32) -> u32;
    #[link_name = "W32USER.SetDIBits"]
    fn SetDIBits(dc: u32, bm: u32, start: u32, n: u32, bits: *const u8, bmi: *const u8, usage: u32) -> i32;
    #[link_name = "W32USER.CreateBitmap"]
    fn CreateBitmap(w: i32, h: i32, planes: u32, bpp: u32, bits: *const u8) -> u32;
    #[link_name = "W32USER.DeleteObject"]
    fn DeleteObject(o: u32) -> i32;
}

type Art = [&'static str; 16];

fn colour(c: u8) -> u32 {
    match c {
        b'k' => 0x000000,
        b'w' => 0xffffff,
        b'g' => 0xc0c0c0,
        b'd' => 0x808080,
        b'y' => 0xffff00,
        b'o' => 0xc0a000,
        b'b' => 0x0000ff,
        b'n' => 0x000080,
        b'e' => 0x008000,
        b'l' => 0x00ff00,
        b'c' => 0x00ffff,
        b't' => 0x008080,
        b'r' => 0xff0000,
        _ => 0,
    }
}

const DOCUMENT: Art = [
    "...kkkkkkkk.....",
    "...kwwwwwwkk....",
    "...kwwwwwwkwk...",
    "...kwwwwwwkkkk..",
    "...kwwwwwwwwwk..",
    "...kwwwwwwwwwk..",
    "...kwwwwwwwwwk..",
    "...kwwwwwwwwwk..",
    "...kwwwwwwwwwk..",
    "...kwwwwwwwwwk..",
    "...kwwwwwwwwwk..",
    "...kwwwwwwwwwk..",
    "...kwwwwwwwwwk..",
    "...kwwwwwwwwwk..",
    "...kkkkkkkkkkk..",
    "................",
];

const FOLDER: Art = [
    "................",
    "................",
    "..kkkkk.........",
    ".kyyyyyk........",
    "kyyyyyyykkkkkk..",
    "kwwwwwwwwwwwwyk.",
    "kwyyyyyyyyyyyok.",
    "kwyyyyyyyyyyyok.",
    "kwyyyyyyyyyyyok.",
    "kwyyyyyyyyyyyok.",
    "kwyyyyyyyyyyyok.",
    "kwyyyyyyyyyyyok.",
    "kwyyyyyyyyyyyok.",
    "koooooooooooook.",
    ".kkkkkkkkkkkkkk.",
    "................",
];

const FOLDER_OPEN: Art = [
    "................",
    "................",
    "..kkkkk.........",
    ".kyyyyyk........",
    "kyyyyyyykkkkkk..",
    "kyyyyyyyyyyyyyk.",
    "kyyykkkkkkkkkkkk",
    "kyykwwwwwwwwwwwk",
    "kyykwyyyyyyyyyok",
    "kykwyyyyyyyyyok.",
    "kykwyyyyyyyyyok.",
    "kkwyyyyyyyyyok..",
    "kkwyyyyyyyyyok..",
    "kkoooooooooook..",
    "kkkkkkkkkkkkk...",
    "................",
];

const DISK: Art = [
    "................",
    "................",
    "................",
    "................",
    "..kkkkkkkkkkkk..",
    ".kwwwwwwwwwwwdk.",
    ".kgggggggggggdk.",
    ".kgggggggggggdk.",
    ".kgggggggggllgk.",
    ".kgggggggggggdk.",
    ".kddddddddddddk.",
    "..kkkkkkkkkkkk..",
    "................",
    "................",
    "................",
    "................",
];

const FLOPPY: Art = [
    "................",
    "................",
    "................",
    "..kkkkkkkkkkkk..",
    ".kgggggggggggdk.",
    ".kgkkkkkkkkkgdk.",
    ".kgggggggggggdk.",
    ".kddddddddddddk.",
    "..kkkkkkkkkkkk..",
    "................",
    "................",
    "................",
    "................",
    "................",
    "................",
    "................",
];

const CD: Art = [
    "................",
    ".....kkkkkk.....",
    "...kkccwwwwkk...",
    "..kccccwwwwwwk..",
    ".kccccccwwwwwwk.",
    ".kcccccdddwwwwk.",
    "kccccccdkdwwwwwk",
    "kccccccdkdwwwwwk",
    "kccccccdddwwwwwk",
    "kccccccccwwwwwwk",
    ".kcccccccwwwwwk.",
    ".kcccccccwwwwwk.",
    "..kccccccwwwwk..",
    "...kkccccwwkk...",
    ".....kkkkkk.....",
    "................",
];

const COMPUTER: Art = [
    "................",
    "..kkkkkkkkkkkk..",
    "..kggggggggggk..",
    "..kgnnnnnnnngk..",
    "..kgnbbbbbbngk..",
    "..kgnbbbbbbngk..",
    "..kgnbbbbbbngk..",
    "..kgnnnnnnnngk..",
    "..kggggggggggk..",
    "..kkkkkkkkkkkk..",
    "......kggk......",
    ".kkkkkkkkkkkkkk.",
    ".kgggggggggllgk.",
    ".kddddddddddddk.",
    ".kkkkkkkkkkkkkk.",
    "................",
];

const DESKTOP: Art = [
    "................",
    ".kkkkkkkkkkkkkk.",
    ".ktttttttttttttk",
    ".ktwwttttttttttk",
    ".ktwwttttttttttk",
    ".kttttttttttwwtk",
    ".kttttttttttwwtk",
    ".ktttttttttttttk",
    ".ktwwttttttttttk",
    ".ktwwttttttttttk",
    ".ktttttttttttttk",
    ".kkkkkkkkkkkkkkk",
    "......kggk......",
    "....kkkkkkkk....",
    "................",
    "................",
];

const APP: Art = [
    "................",
    ".kkkkkkkkkkkkkk.",
    ".knnnnnnnnnnwnk.",
    ".kkkkkkkkkkkkkk.",
    ".kwwwwwwwwwwwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kwwwwwwwwwwwwk.",
    ".kkkkkkkkkkkkkk.",
    "................",
    "................",
    "................",
];

const NETDRIVE: Art = [
    "................",
    "................",
    "..kkkkkkkkkkkk..",
    ".kwwwwwwwwwwwdk.",
    ".kgggggggggggdk.",
    ".kgggggggggllgk.",
    ".kddddddddddddk.",
    "..kkkkkkkkkkkk..",
    ".......kk.......",
    ".......kk.......",
    ".....kkkkkk.....",
    "..kkkkeeeekkkk..",
    ".....kkkkkk.....",
    "................",
    "................",
    "................",
];

fn icons() -> [&'static Art; 10] {
    [&DOCUMENT, &FOLDER, &FOLDER_OPEN, &DISK, &FLOPPY, &CD, &COMPUTER, &DESKTOP, &APP, &NETDRIVE]
}

/// A BITMAPINFOHEADER for 32 bits a pel, top-down.
fn bmi32(w: i32, h: i32) -> [u8; 40] {
    let mut b = [0u8; 40];
    b[0..4].copy_from_slice(&40u32.to_le_bytes());
    b[4..8].copy_from_slice(&w.to_le_bytes());
    b[8..12].copy_from_slice(&(-h).to_le_bytes());
    b[12..14].copy_from_slice(&1u16.to_le_bytes());
    b[14..16].copy_from_slice(&32u16.to_le_bytes());
    b
}

/// An image list of the icons at `s` pels.
fn make_list(s: i32) -> u32 {
    let set = icons();
    let n = set.len() as i32;
    let w = s * n;
    let mut px = alloc::vec![0u32; (w * s) as usize];
    let stride = ((w as usize + 15) / 16) * 2;
    let mut mono = alloc::vec![0u8; stride * s as usize];
    for (k, art) in set.iter().enumerate() {
        for y in 0..s {
            for x in 0..s {
                let c = art[(y * 16 / s) as usize].as_bytes()[(x * 16 / s) as usize];
                let gx = k as i32 * s + x;
                if c == b'.' {
                    mono[y as usize * stride + gx as usize / 8] |= 0x80 >> (gx % 8);
                } else {
                    px[(y * w + gx) as usize] = colour(c);
                }
            }
        }
    }
    let list = unsafe { ImageList_Create(s, s, 0x19, n, 4) }; // ILC_COLOR24 | ILC_MASK
    unsafe {
        let dc = GetDC(0);
        let bm = CreateCompatibleBitmap(dc, w, s);
        let bmi = bmi32(w, s);
        SetDIBits(dc, bm, 0, s as u32, px.as_ptr() as *const u8, bmi.as_ptr(), 0);
        ReleaseDC(0, dc);
        let mask = CreateBitmap(w, s, 1, 1, mono.as_ptr());
        ImageList_Add(list, bm, mask);
        DeleteObject(bm);
        DeleteObject(mask);
    }
    list
}

static SMALL: AtomicU32 = AtomicU32::new(0);
static LARGE: AtomicU32 = AtomicU32::new(0);

pub fn system_list(small: bool) -> u32 {
    let cell = if small { &SMALL } else { &LARGE };
    let h = cell.load(Ordering::Acquire);
    if h != 0 {
        return h;
    }
    let l = make_list(if small { 16 } else { 32 });
    match cell.compare_exchange(0, l, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => l,
        Err(other) => other,
    }
}

/// The icon of an item (`full`: its absolute list).
pub fn icon_index(full: &[Item], open: bool) -> i32 {
    match full.last() {
        None => ICON_DESKTOP,
        Some(Item::Computer) => ICON_COMPUTER,
        Some(Item::Network) => ICON_NETDRIVE,
        Some(Item::Drive(d)) => match unsafe { GetDriveTypeA([*d, b':', b'\\', 0].as_ptr()) } {
            2 => ICON_FLOPPY,
            4 => ICON_NETDRIVE,
            5 => ICON_CD,
            _ => ICON_DISK,
        },
        Some(Item::Fs { dir: true, .. }) => {
            if open {
                ICON_FOLDER_OPEN
            } else {
                ICON_FOLDER
            }
        }
        Some(Item::Fs { name, .. }) => {
            let lower: Vec<u8> = name.iter().map(|c| c.to_ascii_lowercase()).collect();
            if lower.ends_with(b".exe") || lower.ends_with(b".com") {
                ICON_APP
            } else {
                ICON_DOCUMENT
            }
        }
    }
}

/// Shell_GetImageLists(large, small).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Shell_GetImageLists(large: *mut usize, small: *mut usize) -> i32 {
    unsafe {
        if !large.is_null() {
            *large = handle(system_list(false));
        }
        if !small.is_null() {
            *small = handle(system_list(true));
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FileIconInit(_restore: i32) -> i32 {
    1
}

/// The item SHGetFileInfo is asked about: its absolute list.
unsafe fn item_of(path: &[u8], pidl: *const u8, attrs: u32, flags: u32) -> Option<Vec<Item>> {
    if flags & SHGFI_PIDL != 0 {
        return Some(unsafe { decode(pidl) });
    }
    if flags & SHGFI_USEFILEATTRIBUTES != 0 {
        // Not looked at: a name and the attributes given.
        let name = path.rsplit(|&c| c == b'\\' || c == b'/').next().unwrap_or(path).to_vec();
        return Some(alloc::vec![Item::Fs { dir: attrs & FILE_ATTRIBUTE_DIRECTORY != 0, attrs, size: 0, time: 0, name }]);
    }
    path_items(path)
}

/// Both forms: `wide` decides the strings' layout (SHFILEINFOA: hIcon,
/// iIcon, dwAttributes, szDisplayName[260], szTypeName[80]; the W form's
/// strings are UTF-16). In Win64 the icon takes 8 bytes.
unsafe fn file_info(path: &[u8], pidl: *const u8, attrs: u32, out: usize, flags: u32, wide: bool) -> usize {
    let Some(full) = (unsafe { item_of(path, pidl, attrs, flags) }) else { return 0 };
    let small = flags & (SHGFI_SMALLICON | SHGFI_SHELLICONSIZE) == SHGFI_SMALLICON;
    let idx = icon_index(&full, flags & SHGFI_OPENICON != 0);
    let put = |at: usize, s: &[u8], cap: usize| {
        if wide {
            put_w(s, at as *mut u16, cap);
        } else {
            put_a(s, at as *mut u8, cap);
        }
    };
    let (name_at, type_at) = (W + 8, W + 8 + if wide { 520 } else { 260 });
    if out != 0 {
        if flags & (SHGFI_ICON | SHGFI_SYSICONINDEX | SHGFI_ICONLOCATION) != 0 {
            wr32(out, W, idx as u32);
        }
        if flags & SHGFI_ICON != 0 {
            wrw(out, 0, handle(unsafe { ImageList_GetIcon(system_list(small), idx, 0) }));
        }
        if flags & SHGFI_DISPLAYNAME != 0 {
            put(out + name_at, &display_name(&full, 0), 260);
        }
        if flags & SHGFI_ICONLOCATION != 0 {
            put(out + name_at, b"", 260);
        }
        if flags & SHGFI_TYPENAME != 0 {
            let t = full.last().map_or_else(|| b"System Folder".to_vec(), type_name);
            put(out + type_at, &t, 80);
        }
        if flags & SHGFI_ATTRIBUTES != 0 {
            wr32(out, W + 4, attributes(&full, u32::MAX));
        }
    }
    if flags & SHGFI_EXETYPE != 0 {
        // A Windows program: "PE" and its Windows version (4.0).
        let exe = matches!(full.last(), Some(Item::Fs { name, .. }) if name.to_ascii_lowercase().ends_with(b".exe"));
        return if exe { 0x0400_4550 } else { 0 };
    }
    if flags & SHGFI_SYSICONINDEX != 0 {
        return handle(system_list(small));
    }
    1
}

/// SHGetFileInfoA(path (or a PIDL with SHGFI_PIDL), attributes, info,
/// size, flags).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetFileInfoA(path: *const u8, attrs: u32, out: usize, _size: u32, flags: u32) -> usize {
    let p = if flags & SHGFI_PIDL != 0 { Vec::new() } else { unsafe { cstr(path) }.to_vec() };
    unsafe { file_info(&p, path, attrs, out, flags, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetFileInfoW(path: *const u16, attrs: u32, out: usize, _size: u32, flags: u32) -> usize {
    let p = if flags & SHGFI_PIDL != 0 { Vec::new() } else { narrow(&wstr(path)) };
    unsafe { file_info(&p, path as *const u8, attrs, out, flags, true) }
}
