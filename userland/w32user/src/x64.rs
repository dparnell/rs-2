//! Win64 only: the *Ptr calls (macros for the plain ones in Win32) and
//! the calls with a POINT by value, one argument there and two here.

use crate::{user2, user32, wnd};
use wnd::hw;

macro_rules! export {
    ($($name:ident($($a:ident: $t:ty),*) -> $r:ty = $e:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "C" fn $name($($a: $t),*) -> $r {
            $e
        }
    )*};
}

export! {
    GetWindowLongPtrA(h: u32, i: i32) -> usize = wnd::window_value(hw(h), i, None, 8, false);
    GetWindowLongPtrW(h: u32, i: i32) -> usize = wnd::window_value(hw(h), i, None, 8, true);
    SetWindowLongPtrA(h: u32, i: i32, v: usize) -> usize = wnd::window_value(hw(h), i, Some(v), 8, false);
    SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize = wnd::window_value(hw(h), i, Some(v), 8, true);
    GetClassLongPtrA(h: u32, i: i32) -> usize = wnd::class_value(hw(h), i, None, 8);
    GetClassLongPtrW(h: u32, i: i32) -> usize = wnd::class_value(hw(h), i, None, 8);
    SetClassLongPtrA(h: u32, i: i32, v: usize) -> usize = wnd::class_value(hw(h), i, Some(v), 8);
    SetClassLongPtrW(h: u32, i: i32, v: usize) -> usize = wnd::class_value(hw(h), i, Some(v), 8);
}

macro_rules! point {
    ($($name:literal $f:ident($($a:ident),*; $($b:ident),*) = $m:ident::$to:ident;)*) => {$(
        #[unsafe(export_name = $name)]
        pub extern "C" fn $f($($a: u32,)* pt: u64 $(, $b: u32)*) -> usize {
            crate::handle($m::$to($($a,)* pt as i32, (pt >> 32) as i32 $(, $b)*) as u32)
        }
    )*};
}

point! {
    "WindowFromPoint" window_from_point(;) = user32::WindowFromPoint;
    "WindowFromPhysicalPoint" window_from_physical_point(;) = user2::WindowFromPhysicalPoint;
    "ChildWindowFromPoint" child_window_from_point(h;) = user32::ChildWindowFromPoint;
    "ChildWindowFromPointEx" child_window_from_point_ex(h; fl) = user32::ChildWindowFromPointEx;
    "RealChildWindowFromPoint" real_child_window_from_point(h;) = user32::RealChildWindowFromPoint;
    "DragDetect" drag_detect(h;) = user32::DragDetect;
    "MenuItemFromPoint" menu_item_from_point(h, m;) = user32::MenuItemFromPoint;
    "MonitorFromPoint" monitor_from_point(; f) = user32::MonitorFromPoint;
}

#[unsafe(export_name = "PtInRect")]
pub extern "C" fn pt_in_rect(r: usize, pt: u64) -> i32 {
    user32::PtInRect(r, pt as i32, (pt >> 32) as i32)
}
