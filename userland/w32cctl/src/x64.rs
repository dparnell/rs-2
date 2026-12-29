//! Win64 only: the call with a POINT by value, one argument there and two
//! in Win32.

#[unsafe(export_name = "LBItemFromPt")]
pub extern "C" fn lb_item_from_pt(lb: u32, pt: u64, scroll: i32) -> i32 {
    crate::draglist::LBItemFromPt(lb, pt as i32, (pt >> 32) as i32, scroll)
}
