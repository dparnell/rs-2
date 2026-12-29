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
