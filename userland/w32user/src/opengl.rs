//! GDI32's OpenGL calls (docs/GPU.md, "OPENGL32"): pixel formats and
//! SwapBuffers. As on Windows, GDI32 hands them to OPENGL32 (W32GL.DLL,
//! loaded when first needed), whose WGL keeps them.

use crate::Global;

/// W32GL's `name` (0 if W32GL cannot be loaded).
fn wgl(name: &[u8]) -> usize {
    static MODULE: Global<u32> = Global::new(0);
    let m = MODULE.get();
    if *m == 0 {
        let mut fail = [0u8; 32];
        if unsafe { os2::DosLoadModule(fail.as_mut_ptr(), 32, b"W32GL\0".as_ptr(), m) } != 0 {
            return 0;
        }
    }
    let mut f = 0usize;
    if unsafe { os2::DosQueryProcAddr(*m, 0, name.as_ptr(), &mut f) } != 0 {
        return 0;
    }
    f
}

macro_rules! forward {
    ($($name:ident($($a:ident),*) => $to:literal;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $name($($a: usize),*) -> i32 {
            let f = wgl($to);
            if f == 0 {
                return 0;
            }
            let f: extern "stdcall" fn($($a: usize),*) -> i32 = unsafe { core::mem::transmute(f) };
            f($($a),*)
        }
    )*};
}

forward! {
    ChoosePixelFormat(hdc, ppfd) => b"wglChoosePixelFormat\0";
    DescribePixelFormat(hdc, format, size, ppfd) => b"wglDescribePixelFormat\0";
    GetPixelFormat(hdc) => b"wglGetPixelFormat\0";
    SetPixelFormat(hdc, format, ppfd) => b"wglSetPixelFormat\0";
    SwapBuffers(hdc) => b"wglSwapBuffers\0";
}
