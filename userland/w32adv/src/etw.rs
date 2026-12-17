//! Event tracing: providers can register and nobody listens. No session
//! ever starts, so a provider's control callback is never called and its
//! events go nowhere.

use crate::fail;

const ERROR_WMI_INSTANCE_NOT_FOUND: u32 = 4201;
const ACCESS_DENIED: u32 = 5;
const REGISTRATION: u64 = 0x5452_4143;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterTraceGuidsW(_request: u32, _ctx: u32, _guid: u32, n: u32, guids: *mut u32, _mof: u32, _res: u32, h: *mut u64) -> u32 {
    // TRACE_GUID_REGISTRATION: the GUID, and the handle it is given.
    if !guids.is_null() {
        (0..n as usize).for_each(|i| unsafe { guids.add(2 * i + 1).write(REGISTRATION as u32) });
    }
    if !h.is_null() {
        unsafe { h.write_unaligned(REGISTRATION) };
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterTraceGuidsA(request: u32, ctx: u32, guid: u32, n: u32, guids: *mut u32, mof: u32, res: u32, h: *mut u64) -> u32 {
    unsafe { RegisterTraceGuidsW(request, ctx, guid, n, guids, mof, res, h) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterTraceGuids(_h: u64) -> u32 {
    0
}

/// No session: INVALID_HANDLE_VALUE.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTraceLoggerHandle(_header: u32) -> u64 {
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
pub extern "stdcall" fn TraceEvent(_session: u64, _event: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TraceEventInstance(_session: u64, _event: u32, _info: u32, _parent: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartTraceW(_h: u32, _name: u32, _props: u32) -> u32 {
    ACCESS_DENIED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartTraceA(_h: u32, _name: u32, _props: u32) -> u32 {
    ACCESS_DENIED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ControlTraceW(_h: u64, _name: u32, _props: u32, _code: u32) -> u32 {
    ERROR_WMI_INSTANCE_NOT_FOUND
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ControlTraceA(_h: u64, _name: u32, _props: u32, _code: u32) -> u32 {
    ERROR_WMI_INSTANCE_NOT_FOUND
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnableTrace(_enable: u32, _flags: u32, _level: u32, _guid: u32, _session: u64) -> u32 {
    ERROR_WMI_INSTANCE_NOT_FOUND
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumerateTraceGuids(_list: u32, _room: u32, n: *mut u32) -> u32 {
    unsafe { *n = 0 };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryAllTracesW(_list: u32, _room: u32, n: *mut u32) -> u32 {
    unsafe { *n = 0 };
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn TraceMessage(_session: u64, _flags: u32, _guid: u32, _number: u32) -> u32 {
    0
}
