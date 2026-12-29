//! Flat scroll bars (FlatSB_*, InitializeFlatSB): Delphi's VCL calls them
//! for every form and scrolling control. rs2 draws no flat style, so they
//! are the window's ordinary scroll bars, as Windows' are on a window
//! that InitializeFlatSB was not called for.

unsafe extern "stdcall" {
    #[link_name = "W32USER.EnableScrollBar"]
    fn EnableScrollBar(h: u32, bar: u32, fl: u32) -> i32;
    #[link_name = "W32USER.GetScrollInfo"]
    fn GetScrollInfo(h: u32, bar: i32, si: usize) -> i32;
    #[link_name = "W32USER.GetScrollPos"]
    fn GetScrollPos(h: u32, bar: i32) -> i32;
    #[link_name = "W32USER.GetScrollRange"]
    fn GetScrollRange(h: u32, bar: i32, lo: usize, hi: usize) -> i32;
    #[link_name = "W32USER.SetScrollInfo"]
    fn SetScrollInfo(h: u32, bar: i32, si: *const u32, rd: i32) -> i32;
    #[link_name = "W32USER.SetScrollPos"]
    fn SetScrollPos(h: u32, bar: i32, pos: i32, rd: i32) -> i32;
    #[link_name = "W32USER.SetScrollRange"]
    fn SetScrollRange(h: u32, bar: i32, lo: i32, hi: i32, rd: i32) -> i32;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitializeFlatSB(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UninitializeFlatSB(_h: u32) -> u32 {
    0 // S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlatSB_EnableScrollBar(h: u32, bar: u32, fl: u32) -> i32 {
    unsafe { EnableScrollBar(h, bar, fl) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlatSB_ShowScrollBar(h: u32, bar: i32, show: i32) -> i32 {
    unsafe { crate::win::ShowScrollBar(h, bar, show) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlatSB_GetScrollInfo(h: u32, bar: i32, si: usize) -> i32 {
    unsafe { GetScrollInfo(h, bar, si) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlatSB_GetScrollPos(h: u32, bar: i32) -> i32 {
    unsafe { GetScrollPos(h, bar) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlatSB_GetScrollRange(h: u32, bar: i32, lo: usize, hi: usize) -> i32 {
    unsafe { GetScrollRange(h, bar, lo, hi) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlatSB_SetScrollInfo(h: u32, bar: i32, si: usize, rd: i32) -> i32 {
    unsafe { SetScrollInfo(h, bar, si as *const u32, rd) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlatSB_SetScrollPos(h: u32, bar: i32, pos: i32, rd: i32) -> i32 {
    unsafe { SetScrollPos(h, bar, pos, rd) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlatSB_SetScrollRange(h: u32, bar: i32, lo: i32, hi: i32, rd: i32) -> i32 {
    unsafe { SetScrollRange(h, bar, lo, hi, rd) }
}

/// The flat style's properties (WSB_PROP_*): none to read, so 0.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FlatSB_GetScrollProp(_h: u32, _prop: u32, val: *mut i32) -> i32 {
    if !val.is_null() {
        unsafe { *val = 0 };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlatSB_SetScrollProp(_h: u32, _prop: u32, _val: isize, _rd: i32) -> i32 {
    1
}

