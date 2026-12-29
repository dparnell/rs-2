//! Image lists. An HIMAGELIST points to an `ImageList`: its images as
//! pels (0x00RRGGBB, top-down, `cx` x `cy` each) and, with ILC_MASK,
//! their masks (true: transparent, as a mask bitmap's 1s). Drawing makes
//! a DIB of the image and blits it (the mask first with SRCAND, then the
//! image with its transparent pels black with SRCPAINT). ImageList_Read
//! and ImageList_Write use Windows' stream format: an ILHEAD and the
//! images (and masks) as bitmap files, four images a row. Dragging is
//! accepted and shows nothing.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::win::*;

const ILC_MASK: u32 = 0x1;
const ILD_BLEND25: u32 = 0x2;
const ILD_BLEND50: u32 = 0x4;
const ILD_MASK: u32 = 0x10;
const ILD_IMAGE: u32 = 0x20;
const ILD_TRANSPARENT: u32 = 0x1;
const CLR_NONE: u32 = 0xffff_ffff;
const CLR_DEFAULT: u32 = 0xff00_0000;
const COLOR_HIGHLIGHT: i32 = 13;
const SRCCOPY: u32 = 0x00cc_0020;
const SRCAND: u32 = 0x0088_00c6;
const SRCPAINT: u32 = 0x00ee_0086;

pub struct ImageList {
    magic: u32,
    flags: u32,
    cx: i32,
    cy: i32,
    grow: i32,
    bk: u32,
    images: Vec<(Vec<u32>, Vec<bool>)>,
    overlays: [i32; 4],
    /// GetImageInfo's bitmaps (made on demand).
    bitmaps: Option<(u32, u32)>,
}

const MAGIC: u32 = 0x4c49_3332; // "23IL"

fn il(h: u32) -> Option<&'static mut ImageList> {
    let p = h as *mut ImageList;
    if p.is_null() {
        return None;
    }
    let l = unsafe { &mut *p };
    (l.magic == MAGIC).then_some(l)
}

impl ImageList {
    fn masked(&self) -> bool {
        self.flags & ILC_MASK != 0
    }

    fn changed(&mut self) {
        if let Some((a, b)) = self.bitmaps.take() {
            unsafe {
                DeleteObject(a);
                DeleteObject(b);
            }
        }
    }

    /// Cut images out of pels `w` wide (and mask bits); returns the index
    /// of the first.
    fn add(&mut self, w: i32, h: i32, px: &[u32], mask: Option<&[bool]>) -> i32 {
        let first = self.images.len() as i32;
        let n = (w / self.cx.max(1)).max(1);
        for k in 0..n {
            let mut img = alloc::vec![0u32; (self.cx * self.cy) as usize];
            let mut m = alloc::vec![false; (self.cx * self.cy) as usize];
            for y in 0..self.cy.min(h) {
                for x in 0..self.cx {
                    let sx = k * self.cx + x;
                    if sx >= w {
                        continue;
                    }
                    let s = (y * w + sx) as usize;
                    let d = (y * self.cx + x) as usize;
                    img[d] = px[s];
                    m[d] = mask.is_some_and(|mm| mm[s]);
                }
            }
            if self.masked() {
                // A transparent pel draws nothing: black in the image.
                for (p, &t) in img.iter_mut().zip(&m) {
                    if t {
                        *p = 0;
                    }
                }
            } else {
                m.iter_mut().for_each(|t| *t = false);
            }
            self.images.push((img, m));
        }
        self.changed();
        first
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Create(cx: i32, cy: i32, flags: u32, initial: i32, grow: i32) -> usize {
    if cx <= 0 || cy <= 0 {
        return 0;
    }
    let l = Box::new(ImageList {
        magic: MAGIC,
        flags,
        cx,
        cy,
        grow: grow.max(1),
        bk: CLR_NONE,
        images: Vec::with_capacity(initial.max(0) as usize),
        overlays: [-1; 4],
        bitmaps: None,
    });
    crate::handle(Box::into_raw(l) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Destroy(h: u32) -> i32 {
    let Some(l) = il(h) else { return 0 };
    l.changed();
    l.magic = 0;
    drop(unsafe { Box::from_raw(h as *mut ImageList) });
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_GetImageCount(h: u32) -> i32 {
    il(h).map_or(0, |l| l.images.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_SetImageCount(h: u32, n: u32) -> i32 {
    let Some(l) = il(h) else { return 0 };
    let size = (l.cx * l.cy) as usize;
    l.images.resize_with(n as usize, || (alloc::vec![0; size], alloc::vec![false; size]));
    l.changed();
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ImageList_GetIconSize(h: u32, cx: *mut i32, cy: *mut i32) -> i32 {
    let Some(l) = il(h) else { return 0 };
    unsafe {
        if !cx.is_null() {
            *cx = l.cx;
        }
        if !cy.is_null() {
            *cy = l.cy;
        }
    }
    1
}

/// ImageList_SetIconSize: the images go.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_SetIconSize(h: u32, cx: i32, cy: i32) -> i32 {
    let Some(l) = il(h) else { return 0 };
    if cx <= 0 || cy <= 0 {
        return 0;
    }
    l.cx = cx;
    l.cy = cy;
    l.images.clear();
    l.changed();
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_SetBkColor(h: u32, c: u32) -> u32 {
    il(h).map_or(CLR_NONE, |l| core::mem::replace(&mut l.bk, c))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_GetBkColor(h: u32) -> u32 {
    il(h).map_or(CLR_NONE, |l| l.bk)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Add(h: u32, image: u32, mask: u32) -> i32 {
    let Some(l) = il(h) else { return -1 };
    let Some((w, hh, px)) = bitmap_pels(image) else { return -1 };
    let m = if mask != 0 && l.masked() { bitmap_bits(mask).map(|(_, _, b)| b) } else { None };
    l.add(w, hh, &px, m.as_deref().filter(|m| m.len() == px.len()))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_AddMasked(h: u32, image: u32, key: u32) -> i32 {
    let Some(l) = il(h) else { return -1 };
    let Some((w, hh, px)) = bitmap_pels(image) else { return -1 };
    let key = rgb_of(key);
    let m: Vec<bool> = px.iter().map(|&p| p == key).collect();
    l.add(w, hh, &px, Some(&m))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Replace(h: u32, i: i32, image: u32, mask: u32) -> i32 {
    let Some(l) = il(h) else { return 0 };
    if i < 0 || i as usize >= l.images.len() {
        return 0;
    }
    let Some((w, hh, px)) = bitmap_pels(image) else { return 0 };
    let m = if mask != 0 && l.masked() { bitmap_bits(mask).map(|(_, _, b)| b) } else { None };
    let k = l.add(w.min(l.cx), hh, &cut(&px, w, hh, l.cx), m.map(|m| cut_b(&m, w, hh, l.cx)).as_deref());
    let img = l.images.remove(k as usize);
    l.images.truncate(k as usize);
    l.images[i as usize] = img;
    l.changed();
    1
}

/// The left `cx` columns of pels `w` wide.
fn cut(px: &[u32], w: i32, h: i32, cx: i32) -> Vec<u32> {
    let cw = cx.min(w);
    (0..h).flat_map(|y| (0..cw).map(move |x| px[(y * w + x) as usize])).collect()
}

fn cut_b(px: &[bool], w: i32, h: i32, cx: i32) -> Vec<bool> {
    let cw = cx.min(w);
    (0..h).flat_map(|y| (0..cw).map(move |x| px[(y * w + x) as usize])).collect()
}

/// ImageList_ReplaceIcon (-1: add): an icon's image and mask.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_ReplaceIcon(h: u32, i: i32, icon: u32) -> i32 {
    let Some(l) = il(h) else { return -1 };
    let mut ii = IconInfo::default();
    if unsafe { GetIconInfo(icon, &mut ii) } == 0 {
        return -1;
    }
    let (hmask, hcolor) = (ii.mask as u32, ii.color as u32);
    let mask = bitmap_bits(hmask);
    let color = if hcolor != 0 { bitmap_pels(hcolor) } else { None };
    // A monochrome icon: the mask bitmap is twice as high, AND over XOR.
    let (w, hh, px, m) = match (color, mask) {
        (Some((w, hh, px)), Some((_, _, m))) => {
            let m = if m.len() >= px.len() { m[..px.len()].to_vec() } else { alloc::vec![false; px.len()] };
            (w, hh, px, m)
        }
        (None, Some((w, h2, m))) => {
            let hh = h2 / 2;
            let n = (w * hh) as usize;
            let px = m[n..2 * n].iter().map(|&b| if b { 0x00ff_ffff } else { 0 }).collect();
            (w, hh, px, m[..n].to_vec())
        }
        _ => return -1,
    };
    unsafe {
        if hcolor != 0 {
            DeleteObject(hcolor);
        }
        if hmask != 0 {
            DeleteObject(hmask);
        }
    }
    let (px, m) = if w != l.cx || hh != l.cy { (scale(&px, w, hh, l.cx, l.cy), scale(&m, w, hh, l.cx, l.cy)) } else { (px, m) };
    let k = l.add(l.cx, l.cy, &px, Some(&m));
    if i < 0 {
        return k;
    }
    if i as usize >= k as usize {
        l.images.truncate(k as usize);
        return -1;
    }
    let img = l.images.remove(k as usize);
    l.images[i as usize] = img;
    i
}

fn scale<T: Copy>(px: &[T], w: i32, h: i32, nw: i32, nh: i32) -> Vec<T> {
    (0..nh).flat_map(|y| (0..nw).map(move |x| px[((y * h / nh) * w + x * w / nw) as usize])).collect()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Remove(h: u32, i: i32) -> i32 {
    let Some(l) = il(h) else { return 0 };
    if i < 0 {
        l.images.clear();
    } else if (i as usize) < l.images.len() {
        l.images.remove(i as usize);
    } else {
        return 0;
    }
    l.changed();
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_SetOverlayImage(h: u32, i: i32, overlay: i32) -> i32 {
    let Some(l) = il(h) else { return 0 };
    if !(1..=4).contains(&overlay) {
        return 0;
    }
    l.overlays[overlay as usize - 1] = i;
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Draw(h: u32, i: i32, hdc: u32, x: i32, y: i32, style: u32) -> i32 {
    ImageList_DrawEx(h, i, hdc, x, y, 0, 0, CLR_DEFAULT, CLR_DEFAULT, style)
}

/// Mix pel `p` with colour `c` (0x00RRGGBB), `num`/4 of `c`.
fn blend(p: u32, c: u32, num: u32) -> u32 {
    let mix = |s: u32| (((p >> s) & 0xff) * (4 - num) + ((c >> s) & 0xff) * num) / 4;
    mix(16) << 16 | mix(8) << 8 | mix(0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_DrawEx(h: u32, i: i32, hdc: u32, x: i32, y: i32, dx: i32, dy: i32, bk: u32, fg: u32, style: u32) -> i32 {
    let Some(l) = il(h) else { return 0 };
    let Some((img, m)) = l.images.get(i as usize).cloned().filter(|_| i >= 0) else { return 0 };
    let (cx, cy) = (l.cx, l.cy);
    let (w, hh) = (if dx > 0 { dx.min(cx) } else { cx }, if dy > 0 { dy.min(cy) } else { cy });
    let crop = |v: &[u32]| -> Vec<u32> { (0..hh).flat_map(|yy| (0..w).map(move |xx| v[(yy * cx + xx) as usize])).collect() };
    let cropb = |v: &[bool]| -> Vec<bool> { (0..hh).flat_map(|yy| (0..w).map(move |xx| v[(yy * cx + xx) as usize])).collect() };
    let (mut px, mk) = (crop(&img), cropb(&m));
    if style & ILD_MASK != 0 && style & ILD_IMAGE == 0 {
        let mp: Vec<u32> = mk.iter().map(|&t| if t { 0x00ff_ffff } else { 0 }).collect();
        draw_pels(hdc, x, y, w, hh, w, hh, &mp, SRCCOPY);
        return 1;
    }
    let bk = if bk == CLR_DEFAULT { l.bk } else { bk };
    if style & (ILD_BLEND25 | ILD_BLEND50) != 0 {
        let c = if fg == CLR_DEFAULT || fg == CLR_NONE { rgb_of(unsafe { GetSysColor(COLOR_HIGHLIGHT) }) } else { rgb_of(fg) };
        let num = if style & ILD_BLEND50 != 0 { 2 } else { 1 };
        for (p, &t) in px.iter_mut().zip(&mk) {
            if !t {
                *p = blend(*p, c, num);
            }
        }
    }
    let transparent = l.masked() && (style & ILD_TRANSPARENT != 0 || bk == CLR_NONE);
    if !transparent {
        if l.masked() {
            let b = rgb_of(bk);
            for (p, &t) in px.iter_mut().zip(&mk) {
                if t {
                    *p = b;
                }
            }
        }
        draw_pels(hdc, x, y, w, hh, w, hh, &px, SRCCOPY);
    } else {
        let mp: Vec<u32> = mk.iter().map(|&t| if t { 0x00ff_ffff } else { 0 }).collect();
        draw_pels(hdc, x, y, w, hh, w, hh, &mp, SRCAND);
        draw_pels(hdc, x, y, w, hh, w, hh, &px, SRCPAINT);
    }
    // An overlay image (INDEXTOOVERLAYMASK).
    let ov = (style >> 8) & 0xf;
    if (1..=4).contains(&ov) {
        let k = l.overlays[ov as usize - 1];
        if k >= 0 && k != i {
            ImageList_DrawEx(h, k, hdc, x, y, dx, dy, CLR_NONE, fg, ILD_TRANSPARENT);
        }
    }
    1
}

/// IMAGEINFO: hbmImage, hbmMask, two unused, rcImage.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ImageList_GetImageInfo(h: u32, i: i32, p: *mut [i32; 8]) -> i32 {
    let Some(l) = il(h) else { return 0 };
    if i < 0 || i as usize >= l.images.len() || p.is_null() {
        return 0;
    }
    let (bi, bm) = bitmaps(l);
    unsafe { *p = [bi as i32, bm as i32, 0, 0, i * l.cx, 0, (i + 1) * l.cx, l.cy] };
    1
}

/// The images side by side in a bitmap and a mask bitmap.
fn bitmaps(l: &mut ImageList) -> (u32, u32) {
    if let Some(b) = l.bitmaps {
        return b;
    }
    let n = l.images.len().max(1) as i32;
    let w = n * l.cx;
    let mut px = alloc::vec![0u32; (w * l.cy) as usize];
    let mut m = alloc::vec![false; (w * l.cy) as usize];
    for (k, (img, mk)) in l.images.iter().enumerate() {
        for y in 0..l.cy {
            for x in 0..l.cx {
                let d = (y * w + k as i32 * l.cx + x) as usize;
                let s = (y * l.cx + x) as usize;
                px[d] = img[s];
                m[d] = mk[s];
            }
        }
    }
    let b = (make_bitmap(w, l.cy, &px), make_mono(w, l.cy, &m));
    l.bitmaps = Some(b);
    b
}

/// ImageList_GetIcon: an icon of the image.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_GetIcon(h: u32, i: i32, _flags: u32) -> usize {
    let Some(l) = il(h) else { return 0 };
    let Some((img, m)) = l.images.get(i as usize).filter(|_| i >= 0) else { return 0 };
    let color = make_bitmap(l.cx, l.cy, img);
    let mask = make_mono(l.cx, l.cy, m);
    let ii = IconInfo { icon: 1, x: 0, y: 0, mask: crate::handle(mask), color: crate::handle(color) };
    let icon = unsafe { CreateIconIndirect(&ii) };
    unsafe {
        DeleteObject(color);
        DeleteObject(mask);
    }
    crate::handle(icon)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Copy(dst: u32, id: i32, src: u32, is: i32, flags: u32) -> i32 {
    let (Some(d), Some(s)) = (il(dst), il(src)) else { return 0 };
    let Some(img) = s.images.get(is as usize).cloned() else { return 0 };
    if id < 0 || id as usize >= d.images.len() || d.cx != s.cx || d.cy != s.cy {
        return 0;
    }
    if flags & 1 != 0 && dst == src {
        // ILCF_SWAP
        d.images.swap(id as usize, is as usize);
    } else {
        let old = core::mem::replace(&mut d.images[id as usize], img);
        if flags & 1 != 0 {
            s.images[is as usize] = old;
        }
    }
    d.changed();
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Duplicate(h: u32) -> usize {
    let Some(l) = il(h) else { return 0 };
    let n = ImageList_Create(l.cx, l.cy, l.flags, l.images.len() as i32, l.grow);
    if let Some(c) = il(n as u32) {
        c.bk = l.bk;
        c.images = l.images.clone();
        c.overlays = l.overlays;
    }
    n
}

/// ImageList_LoadImageA/W: a bitmap resource cut into images `cx` wide
/// (a mask from colour `key`, CLR_NONE for none).
fn load(bm: u32, cx: i32, grow: i32, key: u32) -> u32 {
    if bm == 0 {
        return 0;
    }
    let Some((w, hh, px)) = bitmap_pels(bm) else { return 0 };
    unsafe { DeleteObject(bm) };
    let cx = if cx > 0 { cx } else { hh };
    let flags = if key != CLR_NONE { ILC_MASK } else { 0 } | 0x18; // ILC_COLOR24
    let h = ImageList_Create(cx, hh, flags, w / cx, grow);
    let Some(l) = il(h as u32) else { return 0 };
    let m: Option<Vec<bool>> = (key != CLR_NONE).then(|| {
        let k = if key == CLR_DEFAULT { px[((hh - 1) * w) as usize] } else { rgb_of(key) };
        px.iter().map(|&p| p == k).collect()
    });
    l.add(w, hh, &px, m.as_deref());
    h as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_LoadImageA(hinst: usize, name: *const u8, cx: i32, grow: i32, key: u32, ty: u32, flags: u32) -> usize {
    if ty != 0 {
        return 0; // only IMAGE_BITMAP
    }
    crate::handle(load(unsafe { LoadImageA(hinst, name, 0, 0, 0, flags) }, cx, grow, key))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_LoadImageW(hinst: usize, name: *const u16, cx: i32, grow: i32, key: u32, ty: u32, flags: u32) -> usize {
    if ty != 0 {
        return 0;
    }
    crate::handle(load(unsafe { LoadImageW(hinst, name, 0, 0, 0, flags) }, cx, grow, key))
}

// ---- Dragging: accepted, nothing shown ----

static DRAGGING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_BeginDrag(h: u32, _i: i32, _x: i32, _y: i32) -> i32 {
    DRAGGING.store(il(h).is_some(), core::sync::atomic::Ordering::Relaxed);
    il(h).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_EndDrag() {
    DRAGGING.store(false, core::sync::atomic::Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_DragEnter(_h: u32, _x: i32, _y: i32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_DragLeave(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_DragMove(_x: i32, _y: i32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_DragShowNolock(_show: i32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_SetDragCursorImage(_h: u32, _i: i32, _x: i32, _y: i32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_GetDragImage(_pt: usize, _hot: usize) -> usize {
    0
}

// ---- Streams: ILHEAD and the images as bitmap files ----

/// IStream::Read (vtable slot 3) of `n` bytes; false if short.
fn read(stream: usize, buf: &mut [u8]) -> bool {
    let mut got = 0u32;
    let vt = unsafe { *(stream as *const *const usize) };
    let f: extern "stdcall" fn(usize, *mut u8, u32, *mut u32) -> u32 = unsafe { core::mem::transmute(*vt.add(3)) };
    f(stream, buf.as_mut_ptr(), buf.len() as u32, &mut got) & 0x8000_0000 == 0 && got as usize == buf.len()
}

/// IStream::Write (slot 4).
fn write(stream: usize, buf: &[u8]) -> bool {
    let mut put = 0u32;
    let vt = unsafe { *(stream as *const *const usize) };
    let f: extern "stdcall" fn(usize, *const u8, u32, *mut u32) -> u32 = unsafe { core::mem::transmute(*vt.add(4)) };
    f(stream, buf.as_ptr(), buf.len() as u32, &mut put) & 0x8000_0000 == 0 && put as usize == buf.len()
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

/// A bitmap file from the stream: its pels (top-down) and size.
fn read_bitmap(stream: usize) -> Option<(i32, i32, Vec<u32>)> {
    let mut fh = [0u8; 14];
    if !read(stream, &mut fh) || &fh[0..2] != b"BM" {
        return None;
    }
    let mut hs = [0u8; 4];
    if !read(stream, &mut hs) {
        return None;
    }
    let hsize = u32_at(&hs, 0) as usize;
    let mut hdr = alloc::vec![0u8; hsize.max(40)];
    hdr[..4].copy_from_slice(&hs);
    if !read(stream, &mut hdr[4..hsize]) {
        return None;
    }
    let w = u32_at(&hdr, 4) as i32;
    let h = u32_at(&hdr, 8) as i32;
    let bpp = u16_at(&hdr, 14) as i32;
    let used = u32_at(&hdr, 32) as usize;
    let colors = if bpp <= 8 { if used != 0 { used } else { 1 << bpp } } else { 0 };
    let mut pal = alloc::vec![0u8; colors * 4];
    if !read(stream, &mut pal) {
        return None;
    }
    let ah = h.abs();
    let stride = ((w * bpp + 31) / 32 * 4) as usize;
    let mut bits = alloc::vec![0u8; stride * ah as usize];
    // Whatever lies between the colours and the bits (bfOffBits).
    let off = u32_at(&fh, 10) as usize;
    let have = 14 + hsize + colors * 4;
    if off > have {
        let mut skip = alloc::vec![0u8; off - have];
        if !read(stream, &mut skip) {
            return None;
        }
    }
    if !read(stream, &mut bits) {
        return None;
    }
    let pc = |i: usize| -> u32 { (pal[i * 4 + 2] as u32) << 16 | (pal[i * 4 + 1] as u32) << 8 | pal[i * 4] as u32 };
    let mut px = alloc::vec![0u32; (w * ah) as usize];
    for y in 0..ah {
        let row = if h > 0 { ah - 1 - y } else { y } as usize * stride;
        for x in 0..w as usize {
            let v = match bpp {
                1 => pc(((bits[row + x / 8] >> (7 - x % 8)) & 1) as usize),
                4 => pc(((bits[row + x / 2] >> if x % 2 == 0 { 4 } else { 0 }) & 15) as usize),
                8 => pc(bits[row + x] as usize),
                16 => {
                    let v = u16_at(&bits, row + x * 2) as u32;
                    ((v >> 10) & 31) << 19 | ((v >> 5) & 31) << 11 | (v & 31) << 3
                }
                24 => (bits[row + x * 3 + 2] as u32) << 16 | (bits[row + x * 3 + 1] as u32) << 8 | bits[row + x * 3] as u32,
                32 => u32_at(&bits, row + x * 4) & 0x00ff_ffff,
                _ => 0,
            };
            px[y as usize * w as usize + x] = v;
        }
    }
    Some((w, ah, px))
}

/// ImageList_Read(IStream): a new image list, or 0.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Read(stream: usize) -> usize {
    let mut hd = [0u8; 28];
    if stream == 0 || !read(stream, &mut hd) || u16_at(&hd, 0) != 0x4c49 {
        return 0;
    }
    let (count, grow) = (u16_at(&hd, 4) as i32, u16_at(&hd, 8) as i32);
    let (cx, cy) = (u16_at(&hd, 10) as i32, u16_at(&hd, 12) as i32);
    let bk = u32_at(&hd, 14);
    let flags = u16_at(&hd, 18) as u32;
    let Some((w, h, px)) = read_bitmap(stream) else { return 0 };
    let mask = if flags & ILC_MASK != 0 { read_bitmap(stream) } else { None };
    let hl = ImageList_Create(cx, cy, flags, count, grow);
    let Some(l) = il(hl as u32) else { return 0 };
    l.bk = bk;
    for k in 0..4 {
        l.overlays[k] = u16_at(&hd, 20 + 2 * k) as i16 as i32;
    }
    let per_row = (w / cx.max(1)).max(1);
    for i in 0..count {
        let (ox, oy) = ((i % per_row) * cx, (i / per_row) * cy);
        let mut img = Vec::with_capacity((cx * cy) as usize);
        let mut m = Vec::with_capacity((cx * cy) as usize);
        for y in 0..cy {
            for x in 0..cx {
                let (sx, sy) = (ox + x, oy + y);
                let inside = sx < w && sy < h;
                let s = (sy * w + sx) as usize;
                img.push(if inside { px[s] } else { 0 });
                m.push(match &mask {
                    Some((mw, mh, mp)) if sx < *mw && sy < *mh => mp[(sy * mw + sx) as usize] != 0,
                    _ => false,
                });
            }
        }
        l.add(cx, cy, &img, mask.as_ref().map(|_| m.as_slice()));
    }
    hl
}

/// A 24-bit bitmap file of pels (or a 1-bit one of bits).
fn write_bitmap(stream: usize, w: i32, h: i32, px: &[u32], mono: bool) -> bool {
    let bpp = if mono { 1 } else { 24 };
    let stride = ((w * bpp + 31) / 32 * 4) as usize;
    let colors = if mono { 2 } else { 0 };
    let off = 14 + 40 + colors * 4;
    let size = off + stride * h as usize;
    let mut b = alloc::vec![0u8; size];
    b[0..2].copy_from_slice(b"BM");
    b[2..6].copy_from_slice(&(size as u32).to_le_bytes());
    b[10..14].copy_from_slice(&(off as u32).to_le_bytes());
    b[14..18].copy_from_slice(&40u32.to_le_bytes());
    b[18..22].copy_from_slice(&w.to_le_bytes());
    b[22..26].copy_from_slice(&h.to_le_bytes());
    b[26..28].copy_from_slice(&1u16.to_le_bytes());
    b[28..30].copy_from_slice(&(bpp as u16).to_le_bytes());
    if mono {
        b[54..58].copy_from_slice(&[0, 0, 0, 0]);
        b[58..62].copy_from_slice(&[255, 255, 255, 0]);
    }
    for y in 0..h {
        let row = off + (h - 1 - y) as usize * stride;
        for x in 0..w as usize {
            let p = px[y as usize * w as usize + x];
            if mono {
                if p != 0 {
                    b[row + x / 8] |= 0x80 >> (x % 8);
                }
            } else {
                b[row + x * 3] = p as u8;
                b[row + x * 3 + 1] = (p >> 8) as u8;
                b[row + x * 3 + 2] = (p >> 16) as u8;
            }
        }
    }
    write(stream, &b)
}

/// ImageList_Write(himl, IStream).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImageList_Write(h: u32, stream: usize) -> i32 {
    let Some(l) = il(h) else { return 0 };
    let n = l.images.len() as i32;
    let mut hd = [0u8; 28];
    hd[0..2].copy_from_slice(&0x4c49u16.to_le_bytes());
    hd[2..4].copy_from_slice(&0x101u16.to_le_bytes());
    hd[4..6].copy_from_slice(&(n as u16).to_le_bytes());
    hd[6..8].copy_from_slice(&((n + l.grow) as u16).to_le_bytes());
    hd[8..10].copy_from_slice(&(l.grow as u16).to_le_bytes());
    hd[10..12].copy_from_slice(&(l.cx as u16).to_le_bytes());
    hd[12..14].copy_from_slice(&(l.cy as u16).to_le_bytes());
    hd[14..18].copy_from_slice(&l.bk.to_le_bytes());
    hd[18..20].copy_from_slice(&(l.flags as u16).to_le_bytes());
    for k in 0..4 {
        hd[20 + 2 * k..22 + 2 * k].copy_from_slice(&(l.overlays[k] as i16).to_le_bytes());
    }
    if !write(stream, &hd) {
        return 0;
    }
    // Four images a row.
    let rows = ((n + 3) / 4).max(1);
    let (w, hh) = (4 * l.cx, rows * l.cy);
    let mut px = alloc::vec![0u32; (w * hh) as usize];
    let mut m = alloc::vec![0u32; (w * hh) as usize];
    for (i, (img, mk)) in l.images.iter().enumerate() {
        let (ox, oy) = ((i as i32 % 4) * l.cx, (i as i32 / 4) * l.cy);
        for y in 0..l.cy {
            for x in 0..l.cx {
                let d = ((oy + y) * w + ox + x) as usize;
                let s = (y * l.cx + x) as usize;
                px[d] = img[s];
                m[d] = mk[s] as u32;
            }
        }
    }
    if !write_bitmap(stream, w, hh, &px, false) {
        return 0;
    }
    if l.masked() && !write_bitmap(stream, w, hh, &m, true) {
        return 0;
    }
    1
}
