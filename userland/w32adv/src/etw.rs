//! Event tracing: providers can register and nobody listens. No session
//! ever starts, so a provider's control callback is never called and its
//! events go nowhere.

use crate::fail;

const ERROR_WMI_INSTANCE_NOT_FOUND: u32 = 4201;
const ACCESS_DENIED: u32 = 5;
const REGISTRATION: u64 = 0x5452_4143;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterTraceGuidsW(_request: usize, _ctx: usize, _guid: usize, n: u32, guids: *mut usize, _mof: usize, _res: usize, h: *mut u64) -> u32 {
    // TRACE_GUID_REGISTRATION: the GUID, and the handle it is given.
    if !guids.is_null() {
        (0..n as usize).for_each(|i| unsafe { guids.add(2 * i + 1).write((REGISTRATION as u32) as usize) });
    }
    if !h.is_null() {
        unsafe { h.write_unaligned(REGISTRATION) };
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterTraceGuidsA(request: usize, ctx: usize, guid: usize, n: u32, guids: *mut usize, mof: usize, res: usize, h: *mut u64) -> u32 {
    unsafe { RegisterTraceGuidsW(request, ctx, guid, n, guids, mof, res, h) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterTraceGuids(_h: u64) -> u32 {
    0
}

/// No session: INVALID_HANDLE_VALUE.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTraceLoggerHandle(_header: usize) -> u64 {
    fail(6, u64::MAX)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTraceEnableLevel(_session: u64) -> u8 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTraceEnableFlags(_session: u64) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TraceEvent(_session: u64, _event: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TraceEventInstance(_session: u64, _event: usize, _info: usize, _parent: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartTraceW(_h: usize, _name: usize, _props: usize) -> u32 {
    ACCESS_DENIED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartTraceA(_h: usize, _name: usize, _props: usize) -> u32 {
    ACCESS_DENIED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ControlTraceW(_h: u64, _name: usize, _props: usize, _code: u32) -> u32 {
    ERROR_WMI_INSTANCE_NOT_FOUND
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ControlTraceA(_h: u64, _name: usize, _props: usize, _code: u32) -> u32 {
    ERROR_WMI_INSTANCE_NOT_FOUND
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnableTrace(_enable: u32, _flags: u32, _level: u32, _guid: usize, _session: u64) -> u32 {
    ERROR_WMI_INSTANCE_NOT_FOUND
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumerateTraceGuids(_list: usize, _room: u32, n: *mut u32) -> u32 {
    unsafe { *n = 0 };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryAllTracesW(_list: usize, _room: u32, n: *mut u32) -> u32 {
    unsafe { *n = 0 };
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn TraceMessage(_session: u64, _flags: u32, _guid: usize, _number: u32) -> u32 {
    0
}

// ---- Vista's providers ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EventRegister(_provider: usize, _enable: usize, _context: usize, h: *mut u64) -> u32 {
    unsafe { h.write_unaligned(REGISTRATION) };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EventUnregister(_h: u64) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EventSetInformation(_h: u64, _class: u32, _info: usize, _n: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EventWrite(_h: u64, _event: usize, _n: u32, _data: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EventWriteTransfer(_h: u64, _event: usize, _id: usize, _related: usize, _n: u32, _data: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EventWriteString(_h: u64, _level: u8, _keyword: u64, _text: usize) -> u32 {
    0
}

/// No session wants an event.
#[unsafe(no_mangle)]
pub extern "stdcall" fn EventEnabled(_h: u64, _event: usize) -> u8 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EventProviderEnabled(_h: u64, _level: u8, _keyword: u64) -> u8 {
    0
}

/// The thread's activity: none (EVENT_ACTIVITY_CTRL_GET_ID 1, _CREATE_ID 3,
/// _GET_SET_ID 4 give a GUID).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EventActivityIdControl(code: u32, id: *mut [u32; 4]) -> u32 {
    if matches!(code, 1 | 3 | 4 | 5) && !id.is_null() {
        unsafe { id.write_unaligned([0; 4]) };
    }
    0
}

/// A number no other call has given.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AllocateLocallyUniqueId(luid: *mut [u32; 2]) -> i32 {
    static NEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0x1_0000);
    unsafe { luid.write_unaligned([NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed), 0]) };
    1
}
