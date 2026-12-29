//! DWMAPI: windows are not composed here, as on Windows 7 with a classic
//! theme, and these calls say so.

const S_OK: u32 = 0;
const DWM_E_COMPOSITIONDISABLED: u32 = 0x8026_3001;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DwmIsCompositionEnabled(on: *mut i32) -> u32 {
    unsafe { *on = 0 };
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DwmFlush() -> u32 {
    DWM_E_COMPOSITIONDISABLED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DwmEnableComposition(_action: u32) -> u32 {
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DwmExtendFrameIntoClientArea(_hwnd: usize, _margins: usize) -> u32 {
    DWM_E_COMPOSITIONDISABLED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DwmEnableBlurBehindWindow(_hwnd: usize, _blur: usize) -> u32 {
    DWM_E_COMPOSITIONDISABLED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DwmGetCompositionTimingInfo(_hwnd: usize, _info: usize) -> u32 {
    DWM_E_COMPOSITIONDISABLED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DwmGetColorizationColor(_color: *mut u32, _opaque: *mut i32) -> u32 {
    DWM_E_COMPOSITIONDISABLED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DwmSetWindowAttribute(_hwnd: usize, _attribute: u32, _value: usize, _size: u32) -> u32 {
    DWM_E_COMPOSITIONDISABLED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DwmGetWindowAttribute(_hwnd: usize, _attribute: u32, _value: usize, _size: u32) -> u32 {
    DWM_E_COMPOSITIONDISABLED
}

/// Not a message this took care of.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DwmDefWindowProc(_hwnd: usize, _msg: u32, _w: usize, _l: usize, _result: usize) -> i32 {
    0
}
