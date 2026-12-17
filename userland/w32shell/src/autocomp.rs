//! The AutoComplete class: IAutoComplete and IAutoComplete2. The field it
//! is given just stays as it is, without suggestions (as SHAutoComplete's
//! does).

use crate::folder::IID_IUNKNOWN;
use crate::link::Vtbl;
use crate::*;

pub const CLSID_AUTOCOMPLETE: [u8; 16] = mkguid(0x00bb2763, 0x6a77, 0x11d0, [0xa5, 0x35, 0, 0xc0, 0x4f, 0xd7, 0xd0, 0x62]);
const IID_IAUTOCOMPLETE: [u8; 16] = mkguid(0x00bb2762, 0x6a77, 0x11d0, [0xa5, 0x35, 0, 0xc0, 0x4f, 0xd7, 0xd0, 0x62]);
const IID_IAUTOCOMPLETE2: [u8; 16] = mkguid(0xeac04bc0, 0x3791, 0x11d2, [0xbb, 0x95, 0, 0x60, 0x97, 0x7b, 0x46, 0x4c]);

/// The one object there is (it has nothing to keep).
#[repr(C)]
pub struct Object(*const Vtbl<7>);
unsafe impl Sync for Object {}
pub static OBJECT: Object = Object(&VTBL);

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2AcQuery(this: u32, riid: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    let ok = [IID_IUNKNOWN, IID_IAUTOCOMPLETE, IID_IAUTOCOMPLETE2].contains(&guid(riid));
    unsafe { *out = if ok { this } else { 0 } };
    if ok { S_OK } else { E_NOINTERFACE }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2AcInit(_this: u32, _edit: u32, _list: u32, _key: u32, _format: u32) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2AcEnable(_this: u32, _on: i32) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2AcSetOptions(_this: u32, _o: u32) -> u32 {
    S_OK
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2AcGetOptions(_this: u32, o: *mut u32) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    unsafe { *o = 0 }; // ACO_NONE
    S_OK
}

unsafe extern "C" {
    fn __w32t_Rs2AcQuery();
    fn __w32t_Rs2CfAddRef();
    fn __w32t_Rs2CfRelease();
    fn __w32t_Rs2AcInit();
    fn __w32t_Rs2AcEnable();
    fn __w32t_Rs2AcSetOptions();
    fn __w32t_Rs2AcGetOptions();
}
static VTBL: Vtbl<7> = Vtbl([
    __w32t_Rs2AcQuery,
    __w32t_Rs2CfAddRef,
    __w32t_Rs2CfRelease,
    __w32t_Rs2AcInit,
    __w32t_Rs2AcEnable,
    __w32t_Rs2AcSetOptions,
    __w32t_Rs2AcGetOptions,
]);
