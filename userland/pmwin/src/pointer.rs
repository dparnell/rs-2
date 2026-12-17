//! Pointers and icons (HPOINTER): loaded from RT_POINTER resources and
//! files, made from bitmaps, rs2's own system pointers (SPTR_*), drawn
//! with WinDrawPointer; and the mouse pointer itself: a hardware cursor
//! when the display has one, otherwise drawn in software with a
//! save-under (drawing code hides it first so it never ends up in saved
//! pixels).
//!
//! Pointer objects live in the shared state (so the PM server can draw
//! any process's icons, e.g. for a minimized frame of a hung program);
//! a process's own pointers go when it ends. System pointers belong to
//! no process and cannot be destroyed.

#![allow(non_snake_case)]

use alloc::vec::Vec;

use gpi::icon::{self, Image};
use gpi::{Point, Rect};
use pmwin::sysptr;

use crate::gpiapi;
use crate::state::{pid, st, State};

/// A pointer or icon.
pub struct PtrObj {
    /// Owning process (0: a system pointer).
    pub pid: u32,
    /// Hot spot of `img`, from its bottom-left corner.
    pub hot: Point,
    /// A pointer rather than an icon.
    pub pointer: bool,
    pub img: Image,
    pub mini: Image,
    /// Monochrome (as created): POINTERINFO has no colour bitmap.
    pub mono: bool,
}

/// Handles are `BASE + index`.
const BASE: u32 = 0x2000_0001;

/// Size of icons and pointers on this display (SV_CXICON).
pub fn icon_size() -> i32 {
    crate::scale::px(32)
}
/// Size of mini icons.
pub fn mini_size() -> i32 {
    crate::scale::px(16)
}

unsafe extern "C" {
    #[link_name = "RS2API.5"]
    fn Rs2SetPointerShape(cx: u32, cy: u32, hx: u32, hy: u32, pixels: *const u32) -> u32;
    #[link_name = "RS2API.6"]
    fn Rs2ShowPointer(show: u32) -> u32;
}

pub fn get(h: u32) -> Option<&'static PtrObj> {
    st().ptrs.get(h.wrapping_sub(BASE) as usize)?.as_ref()
}

fn add(p: PtrObj) -> u32 {
    let s = st();
    let i = match s.ptrs.iter().position(|x| x.is_none()) {
        Some(i) => {
            s.ptrs[i] = Some(p);
            i
        }
        None => {
            s.ptrs.push(Some(p));
            s.ptrs.len() - 1
        }
    };
    BASE + i as u32
}

/// A hot spot coordinate `v` of an image `from` pels wide, in one
/// scaled to `to` pels: the pel whose centre is at the same place.
fn hot_scaled(v: i32, from: i32, to: i32) -> i32 {
    if from <= 0 || from == to { v } else { ((2 * v + 1) * to / (2 * from)).clamp(0, to - 1) }
}

/// System pointer `id`, created on first use.
pub fn system(id: u32) -> u32 {
    if id == 0 || id > sysptr::SPTR_RS2_PICKED {
        return 0;
    }
    let s = st();
    if s.sys_ptrs.len() <= id as usize {
        s.sys_ptrs.resize(id as usize + 1, 0);
    }
    if s.sys_ptrs[id as usize] == 0 {
        let Some(p) = sysptr::system(id) else { return 0 };
        // Drawn for 96 dpi: scaled with the UI (scale.rs).
        let (n, m) = (icon_size(), mini_size());
        let hot = Point::new(hot_scaled(p.hot.x, p.image.w, n), hot_scaled(p.hot.y, p.image.h, n));
        let h = add(PtrObj { pid: 0, hot, pointer: p.pointer, img: p.image.scaled(n, n), mini: p.mini.scaled(m, m), mono: false });
        st().sys_ptrs[id as usize] = h;
    }
    st().sys_ptrs[id as usize]
}

/// A pointer from a pointer/icon file or RT_POINTER resource.
pub fn from_data(b: &[u8], owner: u32) -> u32 {
    let entries = icon::parse(b);
    let screen = {
        let s = st();
        (s.surface.width, s.surface.height)
    };
    let Some(big) = icon::choose(&entries, icon_size(), screen) else { return 0 };
    let mini = icon::choose(&entries, mini_size(), screen).filter(|e| e.image.w <= icon_size()).unwrap_or(big);
    let scale = |e: &icon::Entry, n: i32| e.image.scaled(n, n);
    let k = |v: i32, from: i32| hot_scaled(v, from, icon_size());
    let hot = Point::new(k(big.hot.x, big.image.w), k(big.hot.y, big.image.h));
    let p = PtrObj {
        pid: owner,
        hot,
        pointer: big.is_pointer(),
        img: scale(big, icon_size()),
        mini: scale(mini, mini_size()),
        mono: big.bits == 1,
    };
    add(p)
}

/// Pointers of a process that ended (or let go of PM).
pub fn process_gone(p: u32) {
    let s = st();
    if s.drag_layer.as_ref().is_some_and(|d| d.pid == p) {
        erase(s);
        s.drag_layer = None;
        draw(s);
    }
    for slot in s.ptrs.iter_mut() {
        if slot.as_ref().is_some_and(|x| x.pid == p) {
            *slot = None;
        }
    }
}

// ---- The API ----

/// WinLoadPointer(hwndDesktop, hmod, idres): a pointer or icon from an
/// RT_POINTER resource.
#[unsafe(no_mangle)]
pub extern "C" fn WinLoadPointer(_desk: u32, hmod: u32, id: u32) -> u32 {
    const RT_POINTER: u32 = 1;
    match crate::res::load(hmod, RT_POINTER, id) {
        Some(b) => from_data(b, pid()),
        None => 0,
    }
}

/// WinQuerySysPointer(hwndDesktop, iptr, fLoad): a handle of system
/// pointer `iptr` (with fLoad a copy the caller may destroy).
#[unsafe(no_mangle)]
pub extern "C" fn WinQuerySysPointer(_desk: u32, id: i32, copy: u32) -> u32 {
    let h = system(id as u32);
    if h == 0 || copy == 0 {
        return h;
    }
    let Some(p) = get(h) else { return 0 };
    let c = PtrObj { pid: pid(), hot: p.hot, pointer: p.pointer, img: p.img.clone(), mini: p.mini.clone(), mono: p.mono };
    add(c)
}

#[unsafe(no_mangle)]
pub extern "C" fn WinDestroyPointer(h: u32) -> u32 {
    let s = st();
    let i = h.wrapping_sub(BASE) as usize;
    match s.ptrs.get(i) {
        Some(Some(p)) if p.pid != 0 => {
            if s.held_ptr == h {
                s.held_ptr = 0;
            }
            if s.cur_ptr == h {
                set_shape(system(sysptr::SPTR_ARROW));
            }
            st().ptrs[i] = None;
            1
        }
        _ => 0,
    }
}

/// WinSetPointerOwner(hptr, pid, fDestroy): the pointer belongs to
/// `pid` (destroyed when it ends), or to nobody with fDestroy FALSE.
#[unsafe(no_mangle)]
pub extern "C" fn WinSetPointerOwner(h: u32, p: u32, destroy: u32) -> u32 {
    let s = st();
    match s.ptrs.get_mut(h.wrapping_sub(BASE) as usize) {
        Some(Some(x)) if x.pid != 0 => {
            x.pid = if destroy != 0 { p } else { u32::MAX };
            1
        }
        _ => 0,
    }
}

/// The bitmaps of a pointer: the AND/XOR mask and the colour bitmap.
fn bitmaps(img: &Image, mono: bool) -> (u32, u32) {
    let (m, mut c) = img.to_bitmaps(!mono);
    if let Some(c) = c.as_mut() {
        c.bitcount = crate::gpiobj::device_bitcount();
    }
    let hm = crate::gpiobj::new_bitmap(m);
    let hc = c.map_or(0, crate::gpiobj::new_bitmap);
    (hm, hc)
}

/// POINTERINFO: fPointer, xHotspot, yHotspot, hbmPointer, hbmColor,
/// hbmMiniPointer, hbmMiniColor.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PointerInfo {
    pub f_pointer: u32,
    pub x_hot: i32,
    pub y_hot: i32,
    pub hbm_pointer: u32,
    pub hbm_color: u32,
    pub hbm_mini_pointer: u32,
    pub hbm_mini_color: u32,
}

/// WinQueryPointerInfo(hptr, pPointerInfo): new bitmaps of the caller
/// with the pointer's images.
#[unsafe(no_mangle)]
pub extern "C" fn WinQueryPointerInfo(h: u32, pi: *mut PointerInfo) -> u32 {
    let Some(p) = get(h) else { return 0 };
    if pi.is_null() {
        return 0;
    }
    let (hot, pointer, mono) = (p.hot, p.pointer, p.mono);
    let (img, mini) = (p.img.clone(), p.mini.clone());
    let (a, b) = bitmaps(&img, mono);
    let (c, d) = bitmaps(&mini, mono);
    let v = PointerInfo { f_pointer: pointer as u32, x_hot: hot.x, y_hot: hot.y, hbm_pointer: a, hbm_color: b, hbm_mini_pointer: c, hbm_mini_color: d };
    unsafe { pi.write_unaligned(v) };
    1
}

/// An image from the caller's mask bitmap and colour bitmap.
fn image_from(hbm: u32, hcolor: u32) -> Option<Image> {
    let colour = if hcolor != 0 { crate::gpiobj::with_bitmap(hcolor, |b| gpi::Bitmap { width: b.width, height: b.height, planes: b.planes, bitcount: b.bitcount, pixels: b.pixels.clone() }) } else { None };
    crate::gpiobj::with_bitmap(hbm, |m| Image::from_bitmaps(m, colour.as_ref()))
}

/// WinCreatePointer(hwndDesktop, hbmPointer, fPointer, xHot, yHot): a
/// pointer from a mask bitmap (AND mask above the XOR mask).
#[unsafe(no_mangle)]
pub extern "C" fn WinCreatePointer(_desk: u32, hbm: u32, pointer: u32, x: i32, y: i32) -> u32 {
    let Some(img) = image_from(hbm, 0) else { return 0 };
    make(img, None, pointer != 0, Point::new(x, y), true)
}

fn make(img: Image, mini: Option<Image>, pointer: bool, hot: Point, mono: bool) -> u32 {
    let (w, h) = (img.w, img.h);
    let k = |v: i32, from: i32| hot_scaled(v, from, icon_size());
    let hot = Point::new(k(hot.x, w), k(hot.y, h));
    let mini = mini.map_or_else(|| img.scaled(mini_size(), mini_size()), |m| m.scaled(mini_size(), mini_size()));
    add(PtrObj { pid: pid(), hot, pointer, img: img.scaled(icon_size(), icon_size()), mini, mono })
}

/// A template's look of an icon image `n` pixels square (IBM's shell
/// shows templates as their icon on a notepad): a white pad with a blue
/// binding along its top, the icon shrunk onto it.
fn template_image(src: &Image, n: i32) -> Image {
    const WHITE: u32 = 0xffff_ffff;
    const EDGE: u32 = 0xff60_6060;
    const BINDING: u32 = 0xff30_50a0;
    const RING: u32 = 0xff20_2020;
    let mut out = Image::new(n, n);
    let (l, r, b, t) = (n / 8, n - 1, 0, n - 1 - n / 16);
    for y in b..=t {
        for x in l..=r {
            let edge = x == l || x == r || y == b || y == t;
            out.set(x, y, if edge { EDGE } else { WHITE });
        }
    }
    // The binding: a band along the top with rings.
    let band = (n / 8).max(2);
    for y in t - band + 1..=t {
        for x in l..=r {
            out.set(x, y, BINDING);
        }
    }
    let mut x = l + 2;
    while x < r - 1 {
        out.set(x, t, RING);
        out.set(x, t - band, RING);
        x += (n / 8).max(2);
    }
    // The icon, three quarters of its size, on the pad.
    let k = n * 3 / 4;
    let small = src.scaled(k, k);
    let (ox, oy) = (l + (r - l + 1 - k) / 2, b + 1);
    for y in 0..k {
        for x in 0..k {
            let v = small.at(x, y);
            if v != icon::TRANSPARENT {
                out.set(ox + x, oy + y, v);
            }
        }
    }
    out
}

/// Rs2TemplateIcon(hptr): a new icon (the caller's) showing `hptr` as a
/// template; 0 if `hptr` is not an icon.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2TemplateIcon(h: u32) -> u32 {
    let Some(p) = get(h) else { return 0 };
    let (img, mini) = (template_image(&p.img, icon_size()), template_image(&p.mini, mini_size()));
    add(PtrObj { pid: pid(), hot: Point::new(0, 0), pointer: false, img, mini, mono: false })
}

/// WinCreatePointerIndirect(hwndDesktop, pptri): from POINTERINFO.
#[unsafe(no_mangle)]
pub extern "C" fn WinCreatePointerIndirect(_desk: u32, pi: *const PointerInfo) -> u32 {
    if pi.is_null() {
        return 0;
    }
    let v = unsafe { pi.read_unaligned() };
    let Some(img) = image_from(v.hbm_pointer, v.hbm_color) else { return 0 };
    let mini = if v.hbm_mini_pointer != 0 { image_from(v.hbm_mini_pointer, v.hbm_mini_color) } else { None };
    make(img, mini, v.f_pointer != 0, Point::new(v.x_hot, v.y_hot), v.hbm_color == 0)
}

pub const DP_HALFTONED: u32 = 0x0001;
pub const DP_INVERTED: u32 = 0x0002;
pub const DP_MINI: u32 = 0x0004;

/// WinDrawPointer(hps, x, y, hptr, fs): draw an icon or pointer with its
/// bottom-left corner at (x, y): DP_NORMAL, DP_MINI, DP_HALFTONED,
/// DP_INVERTED.
#[unsafe(no_mangle)]
pub extern "C" fn WinDrawPointer(hps: u32, x: i32, y: i32, h: u32, fs: u32) -> u32 {
    let Some(p) = get(h) else { return 0 };
    let img: &Image = if fs & DP_MINI != 0 { &p.mini } else { &p.img };
    let inverted;
    let img = if fs & DP_INVERTED != 0 {
        let mut i = img.clone();
        for v in i.px.iter_mut() {
            if *v & icon::OPAQUE == icon::OPAQUE {
                *v = icon::OPAQUE | !*v & 0xff_ffff;
            }
        }
        inverted = i;
        &inverted
    } else {
        img
    };
    // On the PS's target: the screen, or the bitmap of a memory PS (OS/2's
    // Klondike draws its cards' pictures into bitmaps this way).
    gpiapi::draw(hps, |e, surface| {
        let (dx, dy) = e.ps.world_to_device().apply(x as f64, y as f64);
        let o = e.ps.origin;
        icon::draw(surface, &e.ps.clip, dx as i32 + o.x, dy as i32 + o.y, img, fs & DP_HALFTONED != 0);
    })
    .is_some() as u32
}

/// WinStretchPointer(hps, x, y, cx, cy, hptr, fs) (PMWIN 968): as
/// WinDrawPointer, the image scaled to cx by cy (IBM's StretchPointer).
#[unsafe(no_mangle)]
pub extern "C" fn WinStretchPointer(hps: u32, x: i32, y: i32, cx: i32, cy: i32, h: u32, fs: u32) -> u32 {
    let Some(p) = get(h) else { return 0 };
    if cx <= 0 || cy <= 0 {
        return 0;
    }
    let src: &Image = if fs & DP_MINI != 0 { &p.mini } else { &p.img };
    let mut img = src.scaled(cx, cy);
    if fs & DP_INVERTED != 0 {
        for v in img.px.iter_mut() {
            if *v & icon::OPAQUE == icon::OPAQUE {
                *v = icon::OPAQUE | !*v & 0xff_ffff;
            }
        }
    }
    gpiapi::draw(hps, |e, surface| {
        let (dx, dy) = e.ps.world_to_device().apply(x as f64, y as f64);
        let o = e.ps.origin;
        icon::draw(surface, &e.ps.clip, dx as i32 + o.x, dy as i32 + o.y, &img, fs & DP_HALFTONED != 0);
    })
    .is_some() as u32
}

/// WinBuildPtrHandle(pData) (PMWIN 964, IBM's Win32BuildPtrHandle): a
/// pointer of the caller from pointer or icon file data in memory (a
/// bitmap array or a single 'CI'/'IC'/'PT'/'CP' image), as IBM's
/// BuildPointerHandle; 0 if the data is not one. MMPARTS makes its image
/// files' icons so.
#[unsafe(no_mangle)]
pub extern "C" fn WinBuildPtrHandle(data: *const u8) -> u32 {
    unsafe extern "C" {
        #[link_name = "DOSCALLS.306"]
        fn DosQueryMem(pb: *const u8, pcb: *mut u32, pfl: *mut u32) -> u32;
    }
    if data.is_null() {
        return 0;
    }
    // The data's extent is not given: what is committed from it on.
    let (mut cb, mut fl) = (u32::MAX, 0u32);
    if unsafe { DosQueryMem(data, &mut cb, &mut fl) } != 0 || fl & 0x10 == 0 {
        return 0;
    }
    let b = unsafe { core::slice::from_raw_parts(data, cb.min(0x40_0000) as usize) };
    if !matches!(&b[..2.min(b.len())], b"BA" | b"CI" | b"IC" | b"PT" | b"CP") {
        return 0;
    }
    from_data(b, pid())
}

/// Draw an icon (mini when `mini`) centred in `r` of a canvas.
pub fn draw_in(c: &mut crate::draw::Canvas, r: Rect, h: u32, mini: bool, halftone: bool) -> bool {
    let Some(p) = get(h) else { return false };
    let img = if mini { &p.mini } else { &p.img };
    let (x, y) = (r.left + (r.width() - img.w) / 2, r.bottom + (r.height() - img.h) / 2);
    c.icon(x, y, img, halftone);
    true
}

/// WinQueryPointer(hwndDesktop): the pointer shown now.
#[unsafe(no_mangle)]
pub extern "C" fn WinQueryPointer(_desk: u32) -> u32 {
    let s = st();
    if s.cur_ptr == 0 { system(sysptr::SPTR_ARROW) } else { s.cur_ptr }
}

/// WinSetPointer(hwndDesktop, hptr): the mouse pointer's shape (0
/// hides it until another is set).
#[unsafe(no_mangle)]
pub extern "C" fn WinSetPointer(_desk: u32, h: u32) -> u32 {
    // A process may draw before WinInitialize (a Win32 program's first
    // SetCursor or GetDC): the framebuffer is mapped first.
    crate::misc::ensure_mapped();
    if h != 0 && get(h).is_none() {
        return 0;
    }
    set_shape(h);
    1
}

/// WinSetPointerPos(hwndDesktop, x, y): not moved (the pointer follows
/// the mouse only); accepted.
#[unsafe(no_mangle)]
pub extern "C" fn WinSetPointerPos(_desk: u32, _x: i32, _y: i32) -> u32 {
    1
}

/// ICONINFO for WinQuerySysPointerData: only the size is filled in
/// (ICON_DATA would need the file format back); not supported.
#[unsafe(no_mangle)]
pub extern "C" fn WinQuerySysPointerData(_desk: u32, _id: u32, _pi: *mut u8) -> u32 {
    0
}

// ---- Drag images (PMDRAG) ----

/// DRAGIMAGE.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DragImage {
    cb: u16,
    cptl: u16,
    h_image: u32,
    stretch: (i32, i32),
    fl: u32,
    cx_offset: i16,
    cy_offset: i16,
}

const DRG_ICON: u32 = 0x01;
const DRG_BITMAP: u32 = 0x02;
const DRG_POLYGON: u32 = 0x04;
const DRG_STRETCH: u32 = 0x08;
const DRG_TRANSPARENT: u32 = 0x10;
const DRG_CLOSED: u32 = 0x20;
const DRG_MINIBITMAP: u32 = 0x40;
/// Rs2DragImages: draw the images halftoned (a copy).
const DRAG_HALFTONE: u32 = 1;
/// Rs2DragImages: the link line, from its first argument to the pointer.
const DRAG_LINK: u32 = 2;
/// The largest side of the drag images together.
const DRAG_MAX: i32 = 1024;
/// The balls at the link line's ends.
const BALL: i32 = 4;

/// What a drag shows on the screen, under the pointer: its images, and
/// the line of a link.
pub struct DragLayer {
    pid: u32,
    /// The images' bottom-left corner from the hot spot.
    at: Point,
    img: Image,
    /// Where a link's line starts (the drag's start).
    link: Option<Point>,
    /// The pels behind, while it is on the screen: the images' corner and
    /// pels, then the line's.
    saved: Option<(Point, Vec<u32>, Vec<(i32, i32, u32)>)>,
}

/// One drag image as pixels, its bottom-left corner relative to the hot
/// spot.
fn drag_image(d: &DragImage) -> Option<(Point, Image)> {
    let at = Point::new(d.cx_offset as i32, d.cy_offset as i32);
    let mut img = if d.fl & DRG_ICON != 0 {
        let p = get(d.h_image)?;
        if d.fl & DRG_MINIBITMAP != 0 { p.mini.clone() } else { p.img.clone() }
    } else if d.fl & DRG_BITMAP != 0 {
        let mut img = crate::gpiobj::with_bitmap(d.h_image, |b| {
            let mut img = Image::new(b.width, b.height);
            for y in 0..b.height {
                for x in 0..b.width {
                    let v = b.pixels.get(((b.height - 1 - y) * b.width + x) as usize).copied().unwrap_or(0);
                    img.set(x, y, icon::OPAQUE | v & 0xff_ffff);
                }
            }
            img
        })?;
        // The colour of the bottom-left pel shows what is behind.
        if d.fl & DRG_TRANSPARENT != 0 {
            let bg = img.at(0, 0);
            for p in img.px.iter_mut().filter(|p| **p == bg) {
                *p = icon::TRANSPARENT;
            }
        }
        img
    } else if d.fl & DRG_POLYGON != 0 {
        // hImage: the caller's POINTLs (relative to the offset).
        let n = d.cptl as usize;
        if d.h_image == 0 || n == 0 {
            return None;
        }
        let pts: Vec<Point> = (0..n).map(|i| unsafe { *((d.h_image as *const i32).add(2 * i)) }).zip((0..n).map(|i| unsafe { *((d.h_image as *const i32).add(2 * i + 1)) })).map(|(x, y)| Point::new(x, y)).collect();
        let (x0, y0) = (pts.iter().map(|p| p.x).min()?, pts.iter().map(|p| p.y).min()?);
        let (x1, y1) = (pts.iter().map(|p| p.x).max()?, pts.iter().map(|p| p.y).max()?);
        let mut img = Image::new((x1 - x0 + 1).min(DRAG_MAX), (y1 - y0 + 1).min(DRAG_MAX));
        let mut segs: Vec<(Point, Point)> = pts.windows(2).map(|w| (w[0], w[1])).collect();
        if d.fl & DRG_CLOSED != 0 && n > 2 {
            segs.push((pts[n - 1], pts[0]));
        }
        for (a, b) in segs {
            let steps = (b.x - a.x).abs().max((b.y - a.y).abs()).max(1);
            for i in 0..=steps {
                let x = a.x + (b.x - a.x) * i / steps - x0;
                let y = a.y + (b.y - a.y) * i / steps - y0;
                img.set(x, y, icon::INVERT);
            }
        }
        return Some((Point::new(at.x + x0, at.y + y0), img));
    } else {
        return None;
    };
    if d.fl & DRG_STRETCH != 0 && d.stretch.0 > 0 && d.stretch.1 > 0 {
        img = img.scaled(d.stretch.0.min(DRAG_MAX), d.stretch.1.min(DRAG_MAX));
    }
    Some((at, img))
}

/// Rs2DragImages(pptlLink, pdimg, cdimg, fl) (private, for PMDRAG): what
/// a drag shows moves with the pointer, drawn on the screen under it, as
/// IBM's does: the drag images at their offsets (the first on top),
/// halftoned with DRAG_HALFTONE, and with DRAG_LINK the inverted line
/// from `pptlLink` to the pointer, a ball at each end. No images and no
/// line: nothing (the drag ended).
#[unsafe(no_mangle)]
pub extern "C" fn Rs2DragImages(link: *const Point, pdimg: *const DragImage, n: u32, fl: u32) -> u32 {
    let mut parts: Vec<(Point, Image)> = Vec::new();
    if !pdimg.is_null() {
        for i in 0..n.min(64) as usize {
            let d = unsafe { pdimg.add(i).read_unaligned() };
            parts.extend(drag_image(&d));
        }
    }
    let link = if fl & DRAG_LINK != 0 && !link.is_null() { Some(unsafe { link.read_unaligned() }) } else { None };
    let l = parts.iter().map(|p| p.0.x).min().unwrap_or(0).max(-DRAG_MAX);
    let b = parts.iter().map(|p| p.0.y).min().unwrap_or(0).max(-DRAG_MAX);
    let r = parts.iter().map(|p| p.0.x + p.1.w).max().unwrap_or(0).min(l + DRAG_MAX);
    let t = parts.iter().map(|p| p.0.y + p.1.h).max().unwrap_or(0).min(b + DRAG_MAX);
    let mut out = Image::new((r - l).max(0), (t - b).max(0));
    for (at, img) in parts.iter().rev() {
        for y in 0..img.h {
            for x in 0..img.w {
                let v = img.at(x, y);
                if v != icon::TRANSPARENT {
                    out.set(at.x + x - l, at.y + y - b, v);
                }
            }
        }
    }
    if fl & DRAG_HALFTONE != 0 {
        for y in 0..out.h {
            for x in (y & 1..out.w).step_by(2) {
                out.set(x, y, icon::TRANSPARENT);
            }
        }
    }
    let s = st();
    erase(s);
    s.drag_layer = (!out.px.is_empty() || link.is_some()).then(|| DragLayer { pid: pid(), at: Point::new(l, b), img: out, link, saved: None });
    draw(s);
    1
}

/// Rs2HoldPointer(hptr) (private, for PMDRAG): show `hptr` as the
/// mouse pointer and keep it while a drag runs, whatever windows set
/// (WM_CONTROLPOINTER); 0 lets go (the arrow, until a window sets its
/// own).
#[unsafe(no_mangle)]
pub extern "C" fn Rs2HoldPointer(h: u32) -> u32 {
    if h != 0 && get(h).is_none() {
        return 0;
    }
    let s = st();
    s.held_ptr = h;
    set_shape(if h != 0 { h } else { system(sysptr::SPTR_ARROW) });
    1
}

/// Rs2LazyPointer(fOn) (private, for PMDRAG): objects are picked up, or
/// down again: the pointer, whatever its shape, has a case beside it
/// meanwhile.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2LazyPointer(on: u32) -> u32 {
    let s = st();
    if s.lazy_ptr != (on != 0) {
        erase(s);
        s.lazy_ptr = on != 0;
        with_case();
        let s = st();
        if s.ptr_hardware {
            upload(s);
        }
        draw(s);
    }
    1
}

/// Make the shape for the current pointer while objects are picked up: it
/// and the case, right of and below the hot spot.
fn with_case() {
    let old = core::mem::replace(&mut st().lazy_shape, 0);
    if old != 0 {
        st().ptrs[(old - BASE) as usize] = None;
    }
    if !st().lazy_ptr {
        return;
    }
    let case = system(sysptr::SPTR_RS2_PICKED);
    let (Some(p), Some(c)) = (get(st().cur_ptr), get(case)) else { return };
    // Both hot spots at the same place of a picture that holds both.
    let left = p.hot.x.max(c.hot.x);
    let below = p.hot.y.max(c.hot.y);
    let w = left + (p.img.w - p.hot.x).max(c.img.w - c.hot.x);
    let h = below + (p.img.h - p.hot.y).max(c.img.h - c.hot.y);
    let mut img = Image::new(w, h);
    for o in [p, c] {
        let (dx, dy) = (left - o.hot.x, below - o.hot.y);
        for y in 0..o.img.h {
            for x in 0..o.img.w {
                let v = o.img.at(x, y);
                if v != icon::TRANSPARENT {
                    img.set(x + dx, y + dy, v);
                }
            }
        }
    }
    let mini = p.mini.clone();
    let shape = add(PtrObj { pid: 0, hot: Point::new(left, below), pointer: true, img, mini, mono: false });
    st().lazy_shape = shape;
}

/// The pointer on the screen: the current one, or it with the case.
fn shown(s: &State) -> u32 {
    if s.lazy_shape != 0 { s.lazy_shape } else { s.cur_ptr }
}

// ---- The mouse pointer ----

/// Show system pointer `id`.
pub fn set_system(id: u32) {
    set_shape(system(id));
}

/// Change the pointer's shape (0: no pointer).
pub fn set_shape(h: u32) {
    let s = st();
    if s.held_ptr != 0 {
        if get(s.held_ptr).is_some() {
            if h != s.held_ptr {
                return;
            }
        } else {
            s.held_ptr = 0;
        }
    }
    if s.cur_ptr == h && s.cur_ptr != 0 {
        return;
    }
    erase(s);
    s.cur_ptr = h;
    if s.lazy_ptr {
        with_case();
    }
    let s = st();
    if s.ptr_hardware {
        upload(s);
    }
    draw(s);
}

/// Give the shape to the hardware cursor.
fn upload(s: &mut State) {
    let Some(p) = get(shown(s)) else {
        let none = [0u32; 1];
        unsafe { Rs2SetPointerShape(1, 1, 0, 0, none.as_ptr()) };
        return;
    };
    hardware_shape(p);
}

/// Give pointer `p` to the hardware cursor (at most 64 x 64 pels: a
/// bigger one, at a UI scale above 200%, is made smaller).
fn hardware_shape(p: &PtrObj) -> bool {
    let (img, hot) = if p.img.w > 64 || p.img.h > 64 {
        (p.img.scaled(64, 64), Point::new(hot_scaled(p.hot.x, p.img.w, 64), hot_scaled(p.hot.y, p.img.h, 64)))
    } else {
        (p.img.clone(), p.hot)
    };
    let px = img.argb();
    let (w, h) = (img.w as u32, img.h as u32);
    // The kernel wants the hot spot from the top-left corner.
    let (hx, hy) = (hot.x.clamp(0, img.w - 1) as u32, (img.h - 1 - hot.y).clamp(0, img.h - 1) as u32);
    unsafe { Rs2SetPointerShape(w, h, hx, hy, px.as_ptr()) == 0 }
}

/// The PM server takes the pointer over: a hardware cursor if the display
/// has one (the kernel moves it, so it never waits for PM), otherwise
/// drawn here in software.
pub fn init(s: &mut State) {
    erase(s);
    s.ptr_hidden = 0;
    let arrow = system(sysptr::SPTR_ARROW);
    let s = st();
    s.cur_ptr = arrow;
    let p = get(arrow).expect("arrow");
    s.ptr_hardware = hardware_shape(p);
    draw(s);
}

/// WinShowPointer(hwndDesktop, fShow): a show count; the pointer is seen
/// while it is not negative.
#[unsafe(no_mangle)]
pub extern "C" fn WinShowPointer(_desk: u32, show: u32) -> u32 {
    crate::misc::ensure_mapped();
    let s = st();
    if show != 0 {
        s.ptr_level = s.ptr_level.saturating_add(1);
    } else {
        s.ptr_level = s.ptr_level.saturating_sub(1);
    }
    let on = s.ptr_level >= 0;
    if s.ptr_hardware {
        unsafe { Rs2ShowPointer(on as u32) };
    } else if on {
        draw(s);
    } else {
        erase(s);
    }
    1
}

/// Where the current shape goes with the hot spot at `p`: its bottom-left
/// corner, and the image.
fn placed(s: &State, p: Point) -> Option<(Point, &'static Image)> {
    let o = get(shown(s))?;
    Some((Point::new(p.x - o.hot.x, p.y - o.hot.y), &o.img))
}

/// The screen as the pointer draws on it: in true colour, whichever
/// process moves it. Under the lock of a program with RS2COLORS=256 the
/// surface draws in its 256-colour palette, and the pels saved under the
/// pointer came back in that palette's colours: a 32 by 32 square of
/// nearly the desktop's colour was left behind (OWL PAINT).
fn screen(s: &State) -> gpi::Surface {
    let mut surface = s.surface;
    unsafe { surface.set_palette(core::ptr::null_mut()) };
    surface
}

pub fn draw(s: &mut State) {
    if s.ptr_hidden > 0 {
        return;
    }
    draw_layer(s);
    if s.ptr_hardware || s.ptr_level < 0 || s.ptr_saved.is_some() {
        return;
    }
    let Some((at, img)) = placed(s, s.pointer) else { return };
    let mut surface = screen(s);
    let saved = save(&surface, at, img);
    let all = surface.bounds();
    icon::draw(&mut surface, &[all], at.x, at.y, img, false);
    s.ptr_saved = Some((at, img.w, img.h, saved));
}

/// The screen's pels where `img` goes.
fn save(surface: &gpi::Surface, at: Point, img: &Image) -> Vec<u32> {
    let mut saved = Vec::with_capacity((img.w * img.h) as usize);
    for y in 0..img.h {
        for x in 0..img.w {
            saved.push(surface.get(at.x + x, at.y + y).unwrap_or(0));
        }
    }
    saved
}

fn restore(surface: &mut gpi::Surface, at: Point, w: i32, h: i32, saved: &[u32]) {
    let mut i = 0;
    for y in 0..h {
        for x in 0..w {
            surface.set(at.x + x, at.y + y, saved[i]);
            i += 1;
        }
    }
}

/// Draw what a drag shows. (Only where the pointer is not drawn yet: it
/// goes on top.)
fn draw_layer(s: &mut State) {
    let (surface, p) = (screen(s), s.pointer);
    let Some(d) = s.drag_layer.as_mut().filter(|d| d.saved.is_none()) else { return };
    let mut surface = surface;
    let at = Point::new(p.x + d.at.x, p.y + d.at.y);
    let saved = save(&surface, at, &d.img);
    let all = surface.bounds();
    icon::draw(&mut surface, &[all], at.x, at.y, &d.img, false);
    let mut line = Vec::new();
    if let Some(from) = d.link {
        // Each pel once, so that the balls do not undo the line.
        let mut pels = Vec::new();
        for c in [from, p] {
            for y in -BALL..=BALL {
                for x in -BALL..=BALL {
                    if x * x + y * y <= BALL * BALL + 1 {
                        pels.push((c.y + y, c.x + x));
                    }
                }
            }
        }
        let (dx, dy) = (p.x - from.x, p.y - from.y);
        let n = dx.abs().max(dy.abs()).max(1);
        pels.extend((0..=n).map(|i| (from.y + dy * i / n, from.x + dx * i / n)));
        pels.sort_unstable();
        pels.dedup();
        for (y, x) in pels {
            if let Some(v) = surface.get(x, y) {
                surface.set(x, y, !v & 0xff_ffff);
                line.push((x, y, v));
            }
        }
    }
    d.saved = Some((at, saved, line));
}

pub fn erase(s: &mut State) {
    let mut surface = screen(s);
    if let Some((at, w, h, saved)) = s.ptr_saved.take() {
        restore(&mut surface, at, w, h, &saved);
    }
    let Some(d) = s.drag_layer.as_mut() else { return };
    if let Some((at, saved, line)) = d.saved.take() {
        for (x, y, v) in line {
            surface.set(x, y, v);
        }
        restore(&mut surface, at, d.img.w, d.img.h, &saved);
    }
}

/// What was saved behind the pointer is no longer the screen's (it is
/// painted again, or elsewhere).
pub fn forget(s: &mut State) {
    s.ptr_saved = None;
    if let Some(d) = s.drag_layer.as_mut() {
        d.saved = None;
    }
}

/// Hide the pointer around drawing (only ever within one PMWIN call:
/// never across application code).
pub fn hide(s: &mut State) {
    erase(s);
    s.ptr_hidden += 1;
}

pub fn show(s: &mut State) {
    s.ptr_hidden = s.ptr_hidden.saturating_sub(1);
    draw(s);
}

pub fn move_to(s: &mut State, p: Point) {
    erase(s);
    s.pointer = p;
    draw(s);
}

