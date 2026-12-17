//! MSCTF.DLL, the Text Services Framework (input methods, speech,
//! handwriting): rs2 has no text services, so its objects cannot be made.
//! Programs go on without them, as on a Windows where they are turned
//! off (Visual Studio's editor asks for a thread manager).

const E_FAIL: u32 = 0x8000_4005;
const E_INVALIDARG: u32 = 0x8007_0057;

fn none(out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    E_FAIL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TF_CreateThreadMgr(out: *mut u32) -> u32 {
    none(out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn TF_GetThreadMgr(out: *mut u32) -> u32 {
    // S_FALSE: the thread has none.
    if none(out) == E_FAIL { 1 } else { E_INVALIDARG }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn TF_CreateInputProcessorProfiles(out: *mut u32) -> u32 {
    none(out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn TF_CreateCategoryMgr(out: *mut u32) -> u32 {
    none(out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn TF_CreateDisplayAttributeMgr(out: *mut u32) -> u32 {
    none(out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn TF_CreateLangBarMgr(out: *mut u32) -> u32 {
    none(out)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn TF_CreateLangBarItemMgr(out: *mut u32) -> u32 {
    none(out)
}
