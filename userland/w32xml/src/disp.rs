//! IDispatch: not yet (late binding).

use crate::com::*;

pub(crate) unsafe extern "C" fn get_ids(_this: u32, _iid: u32, _names: *const u32, n: u32, _lcid: u32, ids: *mut i32) -> u32 {
    for k in 0..n as usize {
        if !ids.is_null() {
            unsafe { *ids.add(k) = -1 };
        }
    }
    DISP_E_UNKNOWNNAME
}

pub(crate) unsafe extern "C" fn invoke(_this: u32, _id: i32, _iid: u32, _lcid: u32, _flags: u32, _params: u32, _res: u32, _exc: u32, _arg: u32) -> u32 {
    DISP_E_MEMBERNOTFOUND
}
