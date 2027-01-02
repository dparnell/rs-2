//! Photographs: the picture shown as a file, and on the clipboard.

use alloc::vec::Vec;

use camera::device::Mode;
use pmkit::*;

/// The largest number a file gets.
const LAST: u32 = 99999;

/// `<start-up drive>:\PICTURES`, unless the user chose another folder.
pub fn usual_folder() -> Vec<u8> {
    [&[boot_drive()][..], b":\\PICTURES"].concat()
}

fn exists(path: &[u8]) -> bool {
    let mut b = [0u8; 64];
    let p = z(path);
    unsafe { os2::DosQueryPathInfo(p.as_ptr(), 1, b.as_mut_ptr(), b.len() as u32) == 0 }
}

/// Make a folder, with those above it.
fn make(folder: &[u8]) -> Result<(), u32> {
    if exists(folder) || folder.len() <= 3 {
        return Ok(());
    }
    if let Some(i) = folder.iter().rposition(|&c| c == b'\\') {
        make(&folder[..i])?;
    }
    let p = z(folder);
    match unsafe { os2::DosCreateDir(p.as_ptr(), core::ptr::null_mut()) } {
        0 => Ok(()),
        rc => Err(rc),
    }
}

/// Save a picture as the next PICnnnnn.JPG in `folder`: the file's path.
/// Motion JPEG is kept as it came (`raw`), anything else is made a JPEG.
pub fn save(folder: &[u8], mode: &Mode, raw: &[u8]) -> Result<Vec<u8>, u32> {
    let data = file(mode, raw).ok_or(13u32)?;
    let folder = match folder {
        [dir @ .., b'\\'] if dir.len() > 2 => dir,
        f => f,
    };
    make(folder)?;
    let name = |n: u32| [folder, if folder.ends_with(b"\\") { b"" } else { b"\\" }, alloc::format!("PIC{n:05}.JPG").as_bytes()].concat();
    // After the last one there: double steps up, then halves down.
    let (mut low, mut high) = (0, 1);
    while high < LAST && exists(&name(high)) {
        low = high;
        high = (high * 2).min(LAST);
    }
    while high - low > 1 {
        let mid = (low + high) / 2;
        if exists(&name(mid)) { low = mid } else { high = mid }
    }
    let path = name(high);
    write_file(&path, &data)?;
    Ok(path)
}

/// The picture as a JPEG file.
pub fn file(mode: &Mode, raw: &[u8]) -> Option<Vec<u8>> {
    if mode.format == camera::MJPG {
        return camera::pixels::jpeg_file(raw);
    }
    let mut bgr = Vec::new();
    if !camera::pixels::to_bgr(mode.format, mode.width, mode.height, raw, &mut bgr) {
        return None;
    }
    let mut i = mmimage::Image::new(mode.width, mode.height, 24);
    let row = camera::pixels::stride(mode.width);
    for (y, line) in bgr.chunks_exact(row).rev().enumerate() {
        for (x, p) in line[..mode.width as usize * 3].as_chunks::<3>().0.iter().enumerate() {
            i.set_rgb(x as u32, y as u32, [p[2], p[1], p[0]]);
        }
    }
    Some(mmimage::jpeg::encode(&i, 92))
}

/// Put a picture on the clipboard, as a bitmap.
pub fn copy(hab: u32, hwnd: u32, bgr: &[u8], width: u32, height: u32) -> bool {
    let bih = BitmapInfoHeader2::new(width, height, 24);
    unsafe {
        let hps = WinGetPS(hwnd);
        // CBM_INIT.
        let hbm = GpiCreateBitmap(hps, &bih, 4, bgr.as_ptr(), &bih as *const BitmapInfoHeader2 as *const u8);
        WinReleasePS(hps);
        if hbm == 0 || WinOpenClipbrd(hab) == 0 {
            return false;
        }
        WinEmptyClipbrd(hab);
        let ok = WinSetClipbrdData(hab, hbm, CF_BITMAP, CFI_HANDLE) != 0;
        WinCloseClipbrd(hab);
        ok
    }
}
