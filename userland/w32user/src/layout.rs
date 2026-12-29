//! Structures programs and windows exchange, in the target's own
//! layout: `repr(C)` puts the pointers and handles where Win32 (or
//! Win64) has them.

/// DRAWITEMSTRUCT.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DrawItem {
    pub ty: u32,
    pub id: u32,
    pub item: u32,
    pub action: u32,
    pub state: u32,
    pub hwnd: usize,
    pub hdc: usize,
    pub rc: [i32; 4],
    pub data: usize,
}

/// MEASUREITEMSTRUCT.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MeasureItem {
    pub ty: u32,
    pub id: u32,
    pub item: u32,
    pub cx: u32,
    pub cy: u32,
    pub data: usize,
}

/// DELETEITEMSTRUCT.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DeleteItem {
    pub ty: u32,
    pub id: u32,
    pub item: u32,
    pub hwnd: usize,
    pub data: usize,
}

/// NMHDR.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NmHdr {
    pub hwnd: usize,
    pub id: usize,
    pub code: u32,
}

/// OFNOTIFY.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct OfNotify {
    pub hdr: NmHdr,
    pub ofn: usize,
    pub file: usize,
}

/// WNDCLASS without its first word (WNDCLASSEX's size comes before the
/// style, the small icon last).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WndClass {
    pub style: u32,
    pub proc_: usize,
    pub cls_extra: u32,
    pub wnd_extra: u32,
    pub hinst: usize,
    pub icon: usize,
    pub cursor: usize,
    pub brush: usize,
    pub menu: usize,
    pub name: usize,
}

/// WNDCLASSEX.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WndClassEx {
    pub size: u32,
    pub style: u32,
    pub proc_: usize,
    pub cls_extra: u32,
    pub wnd_extra: u32,
    pub hinst: usize,
    pub icon: usize,
    pub cursor: usize,
    pub brush: usize,
    pub menu: usize,
    pub name: usize,
    pub icon_sm: usize,
}

impl WndClassEx {
    pub fn read(p: usize, ex: bool) -> WndClassEx {
        if ex {
            return unsafe { (p as *const WndClassEx).read_unaligned() };
        }
        let c = unsafe { (p as *const WndClass).read_unaligned() };
        WndClassEx { size: 0, style: c.style, proc_: c.proc_, cls_extra: c.cls_extra, wnd_extra: c.wnd_extra, hinst: c.hinst, icon: c.icon, cursor: c.cursor, brush: c.brush, menu: c.menu, name: c.name, icon_sm: 0 }
    }
    pub fn write(&self, p: usize, ex: bool) {
        if ex {
            // (The size stays the program's.)
            let size = crate::rd32(p, 0);
            return unsafe { (p as *mut WndClassEx).write_unaligned(WndClassEx { size, ..*self }) };
        }
        let c = WndClass { style: self.style, proc_: self.proc_, cls_extra: self.cls_extra, wnd_extra: self.wnd_extra, hinst: self.hinst, icon: self.icon, cursor: self.cursor, brush: self.brush, menu: self.menu, name: self.name };
        unsafe { (p as *mut WndClass).write_unaligned(c) };
    }
}

/// MDICREATESTRUCT.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MdiCreate {
    pub class: usize,
    pub title: usize,
    pub owner: usize,
    pub x: i32,
    pub y: i32,
    pub cx: i32,
    pub cy: i32,
    pub style: u32,
    pub param: usize,
}

/// COPYDATASTRUCT.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CopyData {
    pub data: usize,
    pub cb: u32,
    pub p: usize,
}
