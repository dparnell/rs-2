//! Icons and cursors of programs: from their RT_GROUP_ICON/RT_ICON and
//! RT_GROUP_CURSOR/RT_CURSOR resources (LoadIcon, LoadCursor,
//! ExtractIcon) or made with CreateIcon. An icon is a monochrome AND mask
//! and a colour XOR image (GDI bitmaps, bitmap.rs), drawn by DrawIcon as
//! Windows draws them (the mask with SRCAND, the image with SRCINVERT).
//! The system icons (IDI_*) keep their IDs as handles; the system cursors
//! (IDC_*), whose IDs are partly the same numbers, have theirs less
//! `CURSORS`. They are rs2's own art: the cursors PM's system pointers and
//! those PM lacks (`ART`), the icons made from PM's message box and
//! program icons (`system`).

use alloc::vec::Vec;

use crate::gdi;
use crate::res::{self, Name};
use crate::Global;

use crate::res::{RT_CURSOR, RT_GROUP_CURSOR, RT_GROUP_ICON, RT_ICON};

const SRCAND: u32 = 0x0088_00c6;
const SRCINVERT: u32 = 0x0066_0046;

pub struct Icon {
    pub w: i32,
    pub h: i32,
    pub hot: (i32, i32),
    /// The AND mask and the XOR image (GDI bitmap handles).
    pub and: u16,
    pub xor: u16,
    pub cursor: bool,
    /// The PM pointer made for SetCursor (0: not yet).
    pub pm: u32,
    /// The module and icon group it was loaded from, for its other sizes.
    pub res: Option<(usize, &'static [u8])>,
    /// Its 16 x 16 form (`small`; 0: not yet).
    pub small: u16,
}

/// Icons by handle: 0xE000 + 2 * index (no selector, window or GDI
/// handle is in that range).
static ICONS: Global<Vec<Option<Icon>>> = Global::new(Vec::new());
const BASE: u16 = 0xe000;

pub fn get(h: u32) -> Option<&'static Icon> {
    if h > 0xffff {
        return None;
    }
    let i = (h as u16).checked_sub(BASE)? as usize / 2;
    ICONS.get().get(i)?.as_ref()
}

pub fn add(i: Icon) -> u16 {
    let v = ICONS.get();
    let k = match v.iter().position(|x| x.is_none()) {
        Some(k) => {
            v[k] = Some(i);
            k
        }
        None => {
            v.push(Some(i));
            v.len() - 1
        }
    };
    BASE + 2 * k as u16
}

pub fn destroy(h: u32) -> bool {
    if h > 0xffff {
        return false;
    }
    let Some(i) = (h as u16).checked_sub(BASE).map(|i| i as usize / 2) else { return false };
    let Some(icon) = ICONS.get().get_mut(i).and_then(|x| x.take()) else { return false };
    if icon.small != 0 {
        destroy(icon.small as u32);
    }
    gdi::delete_object(icon.and);
    gdi::delete_object(icon.xor);
    true
}

fn rd16(b: &[u8], o: usize) -> u16 {
    res::w16(b, o)
}

/// An icon or cursor image (a DIB whose height counts the XOR image and
/// the AND mask, the XOR image first) as an icon.
///
/// Since Windows Vista the image may be a PNG file: the large ones of
/// an icon file, and what winit makes a window's icon of.
pub fn from_image(dib: &[u8], hot: (i32, i32), cursor: bool) -> u16 {
    if dib.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png_dib(dib).map_or(0, |d| from_image(&d, hot, cursor));
    }
    if dib.len() < 40 {
        return 0;
    }
    let cb = res::l32(dib, 0) as usize;
    if cb < 40 {
        return 0;
    }
    let w = res::l32(dib, 4) as i32;
    let h = res::l32(dib, 8) as i32 / 2;
    let bpp = rd16(dib, 14);
    let used = res::l32(dib, 32) as usize;
    let colors = if bpp > 8 { 0 } else if used != 0 { used } else { 1 << bpp };
    let hdr_len = cb + colors * 4;
    let xor_len = (w as usize * bpp as usize).div_ceil(32) * 4 * h as usize;
    let and_len = (w as usize).div_ceil(32) * 4 * h as usize;
    if w <= 0 || h <= 0 || hdr_len + xor_len > dib.len() {
        return 0;
    }
    // The XOR image: the header with the real height.
    let mut x = dib[..hdr_len + xor_len].to_vec();
    x[8..12].copy_from_slice(&(h as u32).to_le_bytes());
    x[20..24].copy_from_slice(&0u32.to_le_bytes());
    // The AND mask: a 1-bit DIB, black and white.
    let mut m = Vec::with_capacity(48 + and_len);
    m.extend_from_slice(&40u32.to_le_bytes());
    m.extend_from_slice(&(w as u32).to_le_bytes());
    m.extend_from_slice(&(h as u32).to_le_bytes());
    m.extend_from_slice(&1u16.to_le_bytes());
    m.extend_from_slice(&1u16.to_le_bytes());
    m.extend_from_slice(&[0; 24]);
    m.extend_from_slice(&[0, 0, 0, 0, 0xff, 0xff, 0xff, 0]);
    let at = hdr_len + xor_len;
    match dib.get(at..at + and_len) {
        Some(b) => m.extend_from_slice(b),
        None => m.resize(m.len() + and_len, 0),
    }
    let xor = crate::bitmap::from_dib(&x);
    let and = crate::bitmap::from_dib(&m);
    if xor == 0 || and == 0 {
        return 0;
    }
    add(Icon { w, h, hot, and, xor, cursor, pm: 0, res: None, small: 0 })
}

/// A PNG file as the DIB an icon image is: 32 bits with alpha, and the
/// AND mask of what is wholly transparent.
fn png_dib(d: &[u8]) -> Option<Vec<u8>> {
    let f = wic::png::decode(d).ok()?.to(wic::format::BGRA32, &[])?;
    let (w, h) = (f.w as usize, f.h as usize);
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return None;
    }
    let mut o = Vec::with_capacity(40 + (4 * w + w.div_ceil(32) * 4) * h);
    for v in [40, w as u32, 2 * h as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        o.extend_from_slice(&v.to_le_bytes());
    }
    for y in (0..f.h).rev() {
        o.extend_from_slice(&f.row(y)[..4 * w]);
    }
    for y in (0..f.h).rev() {
        let mut m = alloc::vec![0u8; w.div_ceil(32) * 4];
        for (x, p) in f.row(y).chunks_exact(4).take(w).enumerate() {
            if p[3] == 0 {
                m[x / 8] |= 0x80 >> (x % 8);
            }
        }
        o.extend_from_slice(&m);
    }
    Some(o)
}

/// The best image of an icon or cursor group (the one nearest `size`
/// pels wide with the most colours up to 256): its resource ID.
pub fn pick(dir: &[u8], cursor: bool, size: i32) -> Option<u16> {
    let n = rd16(dir, 4) as usize;
    let mut best: Option<(i32, u16)> = None;
    for k in 0..n {
        let e = 6 + 14 * k;
        let (w, colors, bits) = if cursor {
            (rd16(dir, e) as i32, 2, rd16(dir, e + 6) as i32)
        } else {
            (dir.get(e).copied().unwrap_or(0) as i32, dir.get(e + 2).copied().unwrap_or(0) as i32, rd16(dir, e + 6) as i32)
        };
        let w = if w == 0 { 256 } else { w };
        let depth = if bits > 0 { bits } else if colors == 0 { 8 } else { (colors as u32).trailing_zeros() as i32 };
        let score = -(w - size).abs() * 100 + if depth <= 8 { depth } else { -depth };
        let id = rd16(dir, e + 12);
        if best.is_none_or(|b| score > b.0) {
            best = Some((score, id));
        }
    }
    best.map(|b| b.1)
}

/// The PM pointer of a cursor or icon (made when first set): its AND
/// mask over its image, as PM's monochrome pointers are, with the hot
/// spot from the bottom.
pub fn pm_pointer(h: u32) -> u32 {
    if h > 0xffff {
        return 0;
    }
    let Some(i) = (h as u16).checked_sub(BASE).map(|i| i as usize / 2) else { return 0 };
    let Some(Some(ic)) = ICONS.get().get(i) else { return 0 };
    if ic.pm != 0 {
        return ic.pm;
    }
    let (and, xor, hot, ih) = (ic.and, ic.xor, ic.hot, ic.h);
    let (Some((w, h1, a)), Some((_, h2, x))) = (crate::bitmap::mono_rows(and), crate::bitmap::mono_rows(xor)) else { return 0 };
    if h1 != h2 {
        return 0;
    }
    // PM's pointer bitmap: the XOR image below, the AND mask above.
    let mut bits = x;
    bits.extend_from_slice(&a);
    let hbm = crate::bitmap::pm_bitmap_from(w, 2 * h1, 1, &bits, &[0, 0xffffff]);
    if hbm == 0 {
        return 0;
    }
    let p = unsafe { crate::pm::WinCreatePointer(crate::pm::HWND_DESKTOP, hbm, 1, hot.0, ih - 1 - hot.1) };
    unsafe { crate::pm::GpiDeleteBitmap(hbm) };
    if let Some(Some(ic)) = ICONS.get().get_mut(i) {
        ic.pm = p;
    }
    p
}

/// LoadIcon / LoadCursor from a module's resources: the image nearest
/// `size` pels wide.
pub fn load(hinst: usize, name: &Name, cursor: bool, size: i32) -> u16 {
    let Some(dir) = res::find(hinst, if cursor { RT_GROUP_CURSOR } else { RT_GROUP_ICON }, name) else { return 0 };
    let h = load_from(hinst, dir, cursor, size);
    if let Some(i) = get_mut(h) {
        i.res = Some((hinst, dir));
    }
    h
}

fn get_mut(h: u16) -> Option<&'static mut Icon> {
    ICONS.get().get_mut(h.checked_sub(BASE)? as usize / 2)?.as_mut()
}

/// A copy of an icon at `w` x `h` pels (0: its own size), from the
/// nearest image of its group with `reload`; 0 for no icon.
pub fn resized(h: u32, w: i32, ih: i32, reload: bool) -> u16 {
    let Some(i) = get(h).or_else(|| system(h).and_then(|s| get(s as u32))) else { return 0 };
    let (w, ih) = (if w > 0 { w } else { i.w }, if ih > 0 { ih } else { i.h });
    let group = i.res;
    if reload
        && let Some((hinst, dir)) = group
    {
        let n = load_from(hinst as usize, dir, i.cursor, w);
        if let Some(x) = get_mut(n) {
            x.res = group;
            if (x.w, x.h) == (w, ih) {
                return n;
            }
            let r = resized(n as u32, w, ih, false);
            destroy(n as u32);
            return r;
        }
    }
    let scale = |b: u16| {
        let Some((_, bw, bh, bpp)) = crate::bitmap::bitmap_of(b) else { return 0 };
        if (bw, bh) == (w, ih) {
            return crate::bitmap::copy_bitmap(b);
        }
        let n = crate::bitmap::new_bitmap(w, ih, bpp);
        let (from, to) = (crate::bitmap::create_memory_dc(), crate::bitmap::create_memory_dc());
        crate::bitmap::select(from, b);
        crate::bitmap::select(to, n);
        gdi::set_stretch_mode(to, 3); // COLORONCOLOR
        crate::bitmap::blt(to, 0, 0, w, ih, from, 0, 0, bw, bh, 0x00cc_0020);
        for m in [from, to] {
            crate::bitmap::deselect(m);
            gdi::release_dc(m);
        }
        n
    };
    let hot = (i.hot.0 * w / i.w.max(1), i.hot.1 * ih / i.h.max(1));
    let (and, xor, cursor) = (scale(i.and), scale(i.xor), i.cursor);
    if and == 0 || xor == 0 {
        return 0;
    }
    add(Icon { w, h: ih, hot, and, xor, cursor, pm: 0, res: group, small: 0 })
}

/// The 16 x 16 form of an icon, kept with it: what a class with an icon
/// but no small one has as its small icon.
pub fn small(h: u32) -> u32 {
    let own = if h >> 16 == 0 { system(h).unwrap_or(h as u16) } else { return 0 };
    let Some(i) = get(own as u32) else { return 0 };
    if i.small != 0 {
        return i.small as u32;
    }
    if (i.w, i.h) == (16, 16) {
        return h;
    }
    let s = resized(own as u32, 16, 16, true);
    if let Some(i) = get_mut(own) {
        i.small = s;
    }
    s as u32
}

fn load_from(hinst: usize, dir: &[u8], cursor: bool, size: i32) -> u16 {
    let Some(id) = pick(dir, cursor, size) else { return 0 };
    let Some(img) = res::find(hinst, if cursor { RT_CURSOR } else { RT_ICON }, &Name::Id(id)) else { return 0 };
    if cursor {
        // A cursor image starts with its hot spot.
        let hot = (rd16(img, 0) as i32, rd16(img, 2) as i32);
        img.get(4..).map_or(0, |d| from_image(d, hot, true))
    } else {
        from_image(img, (0, 0), false)
    }
}

/// CreateIcon(hinst, w, h, planes, bpp, and bits, xor bits): DDB bits.
pub fn create(w: i32, h: i32, planes: u16, bpp: u16, and: *const u8, xor: *const u8) -> u16 {
    if w <= 0 || h <= 0 {
        return 0;
    }
    let a = crate::bitmap::create_ddb(w, h, 1, and);
    let x = crate::bitmap::create_ddb(w, h, planes * bpp, xor);
    if a == 0 || x == 0 {
        return 0;
    }
    add(Icon { w, h, hot: (w / 2, h / 2), and: a, xor: x, cursor: false, pm: 0, res: None, small: 0 })
}

/// DrawIcon(hdc, x, y, hicon)
pub fn draw(hdc: u16, x: i32, y: i32, h: u32) -> bool {
    draw_ex(hdc, x, y, h, 0, 0, 3)
}

/// DrawIconEx: at `cx` x `cy` pels (0: its own size), the mask with
/// DI_MASK (1) and the image with DI_IMAGE (2); one alone is copied.
pub fn draw_ex(hdc: u16, x: i32, y: i32, h: u32, cx: i32, cy: i32, fl: u32) -> bool {
    let Some(i) = get(h).or_else(|| system(h).and_then(|s| get(s as u32))) else {
        system_icon(hdc, x, y, h);
        return true;
    };
    let (w, ih, and, xor) = (i.w, i.h, i.and, i.xor);
    let (cx, cy) = (if cx > 0 { cx } else { w }, if cy > 0 { cy } else { ih });
    let mem = crate::bitmap::create_memory_dc();
    let (text, bk) = (gdi::set_text_color(hdc, 0), gdi::set_bk_color(hdc, 0xffffff));
    let mode = gdi::set_stretch_mode(hdc, 3); // COLORONCOLOR
    for (flag, b, rop) in [(1, and, SRCAND), (2, xor, SRCINVERT)] {
        if fl & flag != 0 {
            crate::bitmap::select(mem, b);
            crate::bitmap::blt(hdc, x, y, cx, cy, mem, 0, 0, w, ih, if fl & 3 == 3 { rop } else { 0x00cc_0020 });
        }
    }
    gdi::set_stretch_mode(hdc, mode);
    gdi::set_text_color(hdc, text);
    gdi::set_bk_color(hdc, bk);
    crate::bitmap::deselect(mem);
    gdi::release_dc(mem);
    true
}

/// What a built-in cursor's handle is less than its ID (IDC_*).
pub const CURSORS: u32 = 0x200;

/// The handle of a built-in cursor.
pub const fn cursor_handle(id: u32) -> u32 {
    id - CURSORS
}

/// The ID of a built-in cursor's handle (or of a bare ID, which programs
/// may put in a class).
fn cursor_id(h: u32) -> u32 {
    if (32512 - CURSORS..=32651 - CURSORS).contains(&h) { h + CURSORS } else { h }
}

/// The cursor SetCursor shows for `c`: a built-in one PM has no pointer
/// for is an image of ours.
pub fn drawn_cursor(c: u32) -> u32 {
    let id = cursor_id(c);
    if ART.iter().any(|a| a.0 == id) { system(cursor_handle(id)).map_or(c, |s| s as u32) } else { c }
}

/// The PM system pointer of a built-in cursor.
pub fn system_pointer(c: u32) -> u32 {
    match cursor_id(c) {
        32513 => 2,         // IDC_IBEAM: SPTR_TEXT
        32514 | 32650 => 3, // IDC_WAIT, IDC_APPSTARTING
        32640 | 32646 => 5, // IDC_SIZE, IDC_SIZEALL: SPTR_MOVE
        32642 => 6,         // IDC_SIZENWSE
        32643 => 7,         // IDC_SIZENESW
        32644 => 8,         // IDC_SIZEWE
        32645 => 9,         // IDC_SIZENS
        32648 => 18,        // IDC_NO: SPTR_ILLEGAL
        _ => 1,             // IDC_ARROW and the rest
    }
}

/// The built-in icons (IDI_APPLICATION .. IDI_SHIELD) as icons: PM's
/// own message box and program icons (crates/pmwin sysptr), made when
/// first drawn, and the built-in cursors by their handles.
static SYSTEM: Global<Vec<(u32, u16)>> = Global::new(Vec::new());

pub fn system(h: u32) -> Option<u16> {
    use pmwin::sysptr::*;
    if let Some(x) = SYSTEM.get().iter().find(|x| x.0 == h) {
        return Some(x.1);
    }
    let id = cursor_id(h);
    if id != h {
        let (img, hot) = match ART.iter().find(|a| a.0 == id) {
            Some(&(_, hot, rows)) => (art(rows), hot),
            None => {
                let p = pmwin::sysptr::system(system_pointer(h))?;
                (p.image.clone(), (p.hot.x, p.image.h - 1 - p.hot.y))
            }
        };
        let ic = from_pointer(&img, hot, true);
        if ic != 0 {
            SYSTEM.get().push((h, ic));
        }
        return (ic != 0).then_some(ic);
    }
    if !(32512..32519).contains(&h) {
        return None;
    }
    let sp = match h {
        32513 => SPTR_ICONERROR,       // IDI_HAND
        32514 => SPTR_ICONQUESTION,    // IDI_QUESTION
        32515 => SPTR_ICONWARNING,     // IDI_EXCLAMATION
        32516 => SPTR_ICONINFORMATION, // IDI_ASTERISK
        _ => SPTR_APPICON,             // IDI_APPLICATION, IDI_WINLOGO, IDI_SHIELD
    };
    let img = pmwin::sysptr::system(sp)?.image;
    let ic = from_pointer(&img, (img.w / 2, img.h / 2), false);
    if ic != 0 {
        SYSTEM.get().push((h, ic));
    }
    (ic != 0).then_some(ic)
}

/// The cursors PM has no pointer for: ID, hot spot and rows ('#' black,
/// '.' white, 'x' the screen inverted).
#[rustfmt::skip]
static ART: [(u32, (i32, i32), &[&str]); 4] = [
    (32515, (10, 10), &[ // IDC_CROSS
        "          x", "          x", "          x", "          x", "          x", "          x", "          x", "          x", "          x", "          x",
        "xxxxxxxxxxxxxxxxxxxxx",
        "          x", "          x", "          x", "          x", "          x", "          x", "          x", "          x", "          x", "          x",
    ]),
    (32516, (4, 0), &[ // IDC_UPARROW
        "    #", "   #.#", "  #...#", " #.....#", "#.......#", "####.####",
        "   #.#", "   #.#", "   #.#", "   #.#", "   #.#", "   #.#", "   #.#", "   #.#", "   #.#", "   #.#", "   #.#", "   #.#", "   ###",
    ]),
    (32649, (5, 0), &[ // IDC_HAND
        "     ##", "    #..#", "    #..#", "    #..#", "    #..#", "    #..###", "    #..#..###", "    #..#..#..##", "    #..#..#..#.#",
        "### #..#..#..#..#", "#..##........#..#", "#...#...........#", " #..#...........#", "  #.#...........#", "  #.............#",
        "   #............#", "   #...........#", "    #..........#", "    #..........#", "     #........#", "     #........#", "     ##########",
    ]),
    (32651, (0, 0), &[ // IDC_HELP
        "#", "##           ####", "#.#         #....#", "#..#       #..##..#", "#...#      #..##..#", "#....#      ## #..#", "#.....#       #..#",
        "#......#     #..#", "#.......#    #..#", "#........#    ##", "#.....#####   ##", "#..#..#      #..#", "#.# #..#     #..#", "##  #..#      ##",
        "#    #..#", "     #..#", "      ##",
    ]),
];

fn art(rows: &[&str]) -> gpi::icon::Image {
    let mut img = gpi::icon::Image::new(32, 32);
    for (y, r) in rows.iter().enumerate() {
        for (x, c) in r.bytes().enumerate() {
            img.px[y * 32 + x] = match c {
                b'#' => gpi::icon::OPAQUE,
                b'.' => gpi::icon::OPAQUE | 0xff_ffff,
                b'x' => gpi::icon::INVERT,
                _ => gpi::icon::TRANSPARENT,
            };
        }
    }
    img
}

/// A PM pointer's image as an icon or cursor.
fn from_pointer(img: &gpi::icon::Image, hot: (i32, i32), cursor: bool) -> u16 {
    let (w, ih) = (img.w, img.h);
    // An icon image: a 32 bpp DIB (bottom-up), then its AND mask.
    let and_stride = (w as usize).div_ceil(32) * 4;
    let mut d = Vec::with_capacity(40 + (4 * w as usize + and_stride) * ih as usize);
    d.extend_from_slice(&40u32.to_le_bytes());
    d.extend_from_slice(&(w as u32).to_le_bytes());
    d.extend_from_slice(&(2 * ih as u32).to_le_bytes());
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&32u16.to_le_bytes());
    d.extend_from_slice(&[0; 24]);
    let mut mask = alloc::vec![0u8; and_stride * ih as usize];
    for y in 0..ih {
        for x in 0..w {
            let p = img.at(x, y);
            let (c, transparent) = match p {
                gpi::icon::TRANSPARENT => (0, true),
                gpi::icon::INVERT => (0xff_ffff, true),
                _ => (p & 0xff_ffff, false),
            };
            d.extend_from_slice(&c.to_le_bytes());
            if transparent {
                mask[y as usize * and_stride + x as usize / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    d.extend_from_slice(&mask);
    from_image(&d, hot, cursor)
}

/// The built-in icons that could not be made: a plain frame.
pub fn system_icon(hdc: u16, x: i32, y: i32, _id: u32) {
    gdi::fill(hdc, [x + 2, y + 2, x + 30, y + 30], 0xc0c0c0);
    gdi::frame(hdc, [x + 2, y + 2, x + 30, y + 30], 0);
}

/// An .ico or .cur file's best image (ICONDIR: reserved, type 1 or 2,
/// count, then 16-byte entries: width, height, colours, reserved,
/// planes or the hot spot's x, bits or its y, size, offset).
pub fn from_file(d: &[u8]) -> u16 {
    let (ty, n) = (rd16(d, 2), rd16(d, 4) as usize);
    if rd16(d, 0) != 0 || !(1..=2).contains(&ty) || n == 0 {
        return 0;
    }
    let cursor = ty == 2;
    let mut best: Option<(i32, usize)> = None;
    for k in 0..n {
        let e = 6 + 16 * k;
        let w = d.get(e).copied().unwrap_or(0) as i32;
        let w = if w == 0 { 256 } else { w };
        let bits = if cursor { 1 } else { rd16(d, e + 6) as i32 };
        let score = -(w - 32).abs() * 100 + if bits <= 8 { bits } else { -bits };
        if best.is_none_or(|b| score > b.0) {
            best = Some((score, e));
        }
    }
    let Some((_, e)) = best else { return 0 };
    let (size, off) = (res::l32(d, e + 8) as usize, res::l32(d, e + 12) as usize);
    let Some(img) = d.get(off..off + size) else { return 0 };
    let hot = if cursor { (rd16(d, e + 4) as i32, rd16(d, e + 6) as i32) } else { (0, 0) };
    from_image(img, hot, cursor)
}

/// CreateCursor(hinst, x, y, w, h, and, xor): monochrome planes.
pub fn create_cursor(w: i32, h: i32, hot: (i32, i32), and: *const u8, xor: *const u8) -> u16 {
    let c = create(w, h, 1, 1, and, xor);
    if let Some(Some(ic)) = (c as u32 >= BASE as u32).then(|| ICONS.get().get_mut(((c - BASE) / 2) as usize)).flatten() {
        ic.cursor = true;
        ic.hot = hot;
    }
    c
}
