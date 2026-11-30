//! wglUseFontBitmapsA/W: display lists of a DC's font's glyphs, one
//! `glBitmap` each, as Windows' OPENGL32 makes them. GDI (W32USER) draws
//! each glyph white on black into a 24-bit memory bitmap; its lit pixels
//! become the bitmap, the glyph's cell wide and the font's height high,
//! with the baseline at the raster position and the advance its width.

use crate::exports;

/// W32USER's `name` (stdcall), 0 if not there.
fn user(name: &[u8]) -> usize {
    let mut m = 0u32;
    let mut p = 0usize;
    unsafe {
        if os2::DosQueryModuleHandle(c"W32USER".as_ptr().cast(), &mut m) != 0
            || os2::DosQueryProcAddr(m, 0, name.as_ptr(), &mut p) != 0
        {
            return 0;
        }
    }
    p
}

macro_rules! call {
    ($f:expr, ($($t:ty),*) -> $r:ty, $($a:expr),*) => {{
        let f: extern "stdcall" fn($($t),*) -> $r = unsafe { core::mem::transmute($f) };
        f($($a),*)
    }};
}

/// One of this DLL's GL entry points, as the function it is (stdcall).
macro_rules! gl {
    ($name:ident, ($($t:ty),*), $($a:expr),*) => {{
        let f: extern "C" fn() = exports::$name;
        let f: extern "stdcall" fn($($t),*) = unsafe { core::mem::transmute(f) };
        f($($a),*)
    }};
}

const GL_COMPILE: u32 = 0x1300;
const GL_UNPACK_ALIGNMENT: u32 = 0x0CF5;
const GL_UNPACK_LSB_FIRST: u32 = 0x0CF1;
const GL_UNPACK_ROW_LENGTH: u32 = 0x0CF2;
const GL_UNPACK_SKIP_ROWS: u32 = 0x0CF3;
const GL_UNPACK_SKIP_PIXELS: u32 = 0x0CF4;
const GL_UNPACK_SWAP_BYTES: u32 = 0x0CF0;
const GL_CLIENT_PIXEL_STORE_BIT: u32 = 1;

pub extern "C" fn use_font_bitmaps(hdc: u32, first: u32, count: u32, base: u32, wide: u32) -> u32 {
    let names: [&[u8]; 12] = [
        b"GetCurrentObject\0",
        b"CreateCompatibleDC\0",
        b"SelectObject\0",
        b"GetTextMetricsA\0",
        b"CreateCompatibleBitmap\0",
        b"SetTextColor\0",
        b"SetBkColor\0",
        b"SetBkMode\0",
        b"GetTextExtentPoint32W\0",
        b"PatBlt\0",
        b"TextOutW\0",
        b"GetDIBits\0",
    ];
    let mut f = [0usize; 12];
    for (i, n) in names.iter().enumerate() {
        f[i] = user(n);
        if f[i] == 0 {
            return 0;
        }
    }
    let [cur, mkdc, select, metrics, mkbm, textcol, bkcol, bkmode, extent, patblt, textout, dibits] = f;
    let (deldc, delobj) = (user(b"DeleteDC\0"), user(b"DeleteObject\0"));

    let font = call!(cur, (u32, u32) -> u32, hdc, 6);
    let mem = call!(mkdc, (u32) -> u32, hdc);
    if mem == 0 {
        return 0;
    }
    if font != 0 {
        call!(select, (u32, u32) -> u32, mem, font);
    }
    let mut tm = [0i32; 16];
    call!(metrics, (u32, *mut i32) -> i32, mem, tm.as_mut_ptr());
    let (height, descent, maxw) = (tm[0].clamp(1, 256), tm[2].max(0), tm[6].clamp(1, 256));
    // The glyph image (24 bits, rows of 4 bytes) and the GL bitmap.
    let row = (maxw as usize * 3).next_multiple_of(4);
    let size = row * height as usize + (maxw as usize).div_ceil(8) * height as usize;
    let mut mem_block: *mut u8 = core::ptr::null_mut();
    if unsafe { os2::DosAllocMem(&mut mem_block, size as u32, 0x13) } != 0 {
        call!(deldc, (u32) -> i32, mem);
        return 0;
    }
    let pixels = mem_block as *mut u8;
    let bits = unsafe { pixels.add(row * height as usize) };
    let bm = call!(mkbm, (u32, i32, i32) -> u32, hdc, maxw, height);
    let old = call!(select, (u32, u32) -> u32, mem, bm);
    call!(textcol, (u32, u32) -> u32, mem, 0xffffff);
    call!(bkcol, (u32, u32) -> u32, mem, 0);
    call!(bkmode, (u32, i32) -> i32, mem, 2);

    gl!(glPushClientAttrib, (u32), GL_CLIENT_PIXEL_STORE_BIT);
    gl!(glPixelStorei, (u32, i32), GL_UNPACK_ALIGNMENT, 1);
    gl!(glPixelStorei, (u32, i32), GL_UNPACK_LSB_FIRST, 0);
    gl!(glPixelStorei, (u32, i32), GL_UNPACK_ROW_LENGTH, 0);
    gl!(glPixelStorei, (u32, i32), GL_UNPACK_SKIP_ROWS, 0);
    gl!(glPixelStorei, (u32, i32), GL_UNPACK_SKIP_PIXELS, 0);
    gl!(glPixelStorei, (u32, i32), GL_UNPACK_SWAP_BYTES, 0);
    for i in 0..count {
        let c = first + i;
        // The A form's characters are the font's code points (bytes).
        let ch: u16 = if wide != 0 { c as u16 } else { (c & 0xff) as u16 };
        let mut ext = [0i32; 2];
        call!(extent, (u32, *const u16, i32, *mut i32) -> i32, mem, &ch, 1, ext.as_mut_ptr());
        let w = ext[0].clamp(0, maxw);
        call!(patblt, (u32, i32, i32, i32, i32, u32) -> i32, mem, 0, 0, maxw, height, 0x0000_0042);
        call!(textout, (u32, i32, i32, *const u16, i32) -> i32, mem, 0, 0, &ch, 1);
        // BITMAPINFOHEADER: 24 bits, bottom-up, as GL's rows go.
        let mut bmi = [0u32; 10];
        bmi[0] = 40;
        bmi[1] = maxw as u32;
        bmi[2] = height as u32;
        bmi[3] = 1 | 24 << 16;
        let got = call!(dibits, (u32, u32, u32, u32, *mut u8, *mut u32, u32) -> i32, mem, bm, 0, height as u32, pixels, bmi.as_mut_ptr(), 0);
        let stride = (w as usize).div_ceil(8);
        for y in 0..height as usize {
            for bx in 0..stride {
                let mut byte = 0u8;
                for k in 0..8 {
                    let x = bx * 8 + k;
                    if x < w as usize && got > 0 {
                        let p = unsafe { pixels.add(y * row + x * 3) };
                        let lit = unsafe { *p as u32 + *p.add(1) as u32 + *p.add(2) as u32 } > 3 * 127;
                        if lit {
                            byte |= 0x80 >> k;
                        }
                    }
                }
                unsafe { *bits.add(y * stride + bx) = byte };
            }
        }
        gl!(glNewList, (u32, u32), base + i, GL_COMPILE);
        gl!(glBitmap, (i32, i32, f32, f32, f32, f32, *const u8), w, height, 0.0, descent as f32, w as f32, 0.0, bits);
        gl!(glEndList, (), );
    }
    gl!(glPopClientAttrib, (), );

    call!(select, (u32, u32) -> u32, mem, old);
    if delobj != 0 {
        call!(delobj, (u32) -> i32, bm);
    }
    if deldc != 0 {
        call!(deldc, (u32) -> i32, mem);
    }
    unsafe { os2::DosFreeMem(mem_block) };
    1
}
