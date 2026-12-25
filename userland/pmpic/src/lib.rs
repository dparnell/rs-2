//! PMPIC.DLL: pictures from files. PicPrint queues a metafile as a print
//! job for the default printer (the spooler plays it: PM_Q_STD); the
//! conversions of PIF picture files (IBM's 3270 graphics orders) are not
//! done: PicPrint of one, PicIchg and PrfPif2Met fail.
//!
//! IBM's Toolkit links it for these calls only, but the import units of
//! other compilers name them for every program (Free Pascal's PMBitmap).

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::ptr::null_mut;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

unsafe extern "C" {
    #[link_name = "PMSPL.301"]
    fn SplQmOpen(token: *const u8, n: i32, dop: *const u32) -> u32;
    #[link_name = "PMSPL.302"]
    fn SplQmStartDoc(h: u32, name: *const u8) -> u32;
    #[link_name = "PMSPL.303"]
    fn SplQmEndDoc(h: u32) -> u32;
    #[link_name = "PMSPL.304"]
    fn SplQmWrite(h: u32, n: i32, data: *const u8) -> u32;
    #[link_name = "PMSPL.306"]
    fn SplQmClose(h: u32) -> u32;
}

fn read_file(name: *const u8) -> Option<Vec<u8>> {
    let (mut hf, mut n) = (0u32, 0u32);
    // OPEN_ACTION_OPEN_IF_EXISTS; OPEN_SHARE_DENYWRITE | READONLY.
    if name.is_null() || unsafe { os2::DosOpen(name, &mut hf, &mut n, 0, 0, 1, 0x20, null_mut()) } != 0 {
        return None;
    }
    let mut v = Vec::new();
    let mut b = vec![0u8; 0x8000];
    while unsafe { os2::DosRead(hf, b.as_mut_ptr(), b.len() as u32, &mut n) } == 0 && n > 0 {
        v.extend_from_slice(&b[..n as usize]);
    }
    unsafe { os2::DosClose(hf) };
    Some(v)
}

const PIP_MF: i32 = 1;

/// PicPrint(hab, pszFilename, lType, pszParams): print a metafile (PIP_MF);
/// the parameters are the queue processor's (XFM=0, COP=2 ...).
#[unsafe(no_mangle)]
pub extern "C" fn PicPrint(_hab: u32, file: *const u8, ty: i32, params: *const u8) -> u32 {
    // A metafile starts with a structured field (D3A8A8: begin document).
    let Some(d) = read_file(file).filter(|d| ty == PIP_MF && d.get(2..5) == Some(&[0xd3, 0xa8, 0xa8])) else { return 0 };
    // DEVOPENSTRUC: queue (the default one), driver, driver data, data
    // type, comment, queue processor, its parameters.
    let mut dop = [0u32; 7];
    dop[3] = c"PM_Q_STD".as_ptr() as u32;
    dop[6] = params as u32;
    unsafe {
        let h = SplQmOpen(c"*".as_ptr().cast(), 7, dop.as_ptr());
        if h == 0 {
            return 0;
        }
        let ok = SplQmStartDoc(h, file) != 0 && SplQmWrite(h, d.len() as i32, d.as_ptr()) != 0 && SplQmEndDoc(h) != 0;
        SplQmClose(h);
        ok as u32
    }
}

/// PicIchg(hab, pszFilename1, pszFilename2, lType): convert a PIF file to
/// a metafile, or a DOS font file.
#[unsafe(no_mangle)]
pub extern "C" fn PicIchg(_hab: u32, _from: *const u8, _to: *const u8, _ty: i32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn PrfPif2Met(_hab: u32, _from: *const u8, _to: *const u8) -> u32 {
    0
}

macro_rules! aligned {
    ($($tramp:ident => $target:path, $copy:literal;)*) => {$(
        #[unsafe(naked)]
        #[unsafe(no_mangle)]
        pub extern "C" fn $tramp() {
            core::arch::naked_asm!(
                "push ebp", "mov ebp, esp", "and esp, -16",
                "sub esp, {pad}",
                "push esi", "push edi", "push ecx",
                "lea esi, [ebp + 8]", "lea edi, [esp + 12]", "mov ecx, {n}", "rep movsd",
                "pop ecx", "pop edi", "pop esi",
                "call {f}", "mov esp, ebp", "pop ebp", "ret",
                pad = const ($copy * 4 + 15) / 16 * 16, n = const $copy, f = sym $target,
            );
        }
    )*};
}

aligned! {
    __a_PicPrint => crate::PicPrint, 4;
    __a_PicIchg => crate::PicIchg, 4;
    __a_PrfPif2Met => crate::PrfPif2Met, 3;
}
