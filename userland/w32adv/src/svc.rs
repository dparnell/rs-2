//! The service control manager: there, with no services. A program that
//! is not a service sees what it would on Windows: OpenSCManager gives a
//! handle, OpenService finds nothing (ERROR_SERVICE_DOES_NOT_EXIST), the
//! list of services is empty, and StartServiceCtrlDispatcher fails with
//! ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, as for a program started from
//! a command line. Creating a service is refused (ERROR_ACCESS_DENIED).
//! (IntraWeb's stand-alone servers ask the manager at their start and
//! ended with "System Error. Code: 120" when it was missing.)

use crate::{fail, FALSE, TRUE};

/// The handle of the service control manager.
const MANAGER: u32 = 0x5c4d_0004;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_FAILED_SERVICE_CONTROLLER_CONNECT: u32 = 1063;

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenSCManagerA(_machine: u32, _db: u32, _access: u32) -> u32 {
    crate::set_error(0);
    MANAGER
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenSCManagerW(_machine: u32, _db: u32, _access: u32) -> u32 {
    crate::set_error(0);
    MANAGER
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseServiceHandle(h: u32) -> i32 {
    if h == MANAGER { TRUE } else { fail(ERROR_INVALID_HANDLE, FALSE) }
}

fn open(manager: u32) -> u32 {
    if manager != MANAGER {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    fail(ERROR_SERVICE_DOES_NOT_EXIST, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenServiceA(manager: u32, _name: u32, _access: u32) -> u32 {
    open(manager)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenServiceW(manager: u32, _name: u32, _access: u32) -> u32 {
    open(manager)
}

fn create(manager: u32) -> u32 {
    if manager != MANAGER {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateServiceA(manager: u32, _name: u32, _display: u32, _access: u32, _ty: u32, _start: u32, _error: u32, _path: u32, _group: u32, _tag: u32, _deps: u32, _user: u32, _password: u32) -> u32 {
    create(manager)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateServiceW(manager: u32, _name: u32, _display: u32, _access: u32, _ty: u32, _start: u32, _error: u32, _path: u32, _group: u32, _tag: u32, _deps: u32, _user: u32, _password: u32) -> u32 {
    create(manager)
}

/// EnumServicesStatus: no services.
unsafe fn enum_none(manager: u32, needed: *mut u32, returned: *mut u32, resume: *mut u32) -> i32 {
    if manager != MANAGER {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    }
    unsafe {
        for p in [needed, returned, resume] {
            if !p.is_null() {
                *p = 0;
            }
        }
    }
    crate::set_error(0);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumServicesStatusA(manager: u32, _ty: u32, _state: u32, _buf: u32, _size: u32, needed: *mut u32, returned: *mut u32, resume: *mut u32) -> i32 {
    unsafe { enum_none(manager, needed, returned, resume) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumServicesStatusW(manager: u32, _ty: u32, _state: u32, _buf: u32, _size: u32, needed: *mut u32, returned: *mut u32, resume: *mut u32) -> i32 {
    unsafe { enum_none(manager, needed, returned, resume) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartServiceCtrlDispatcherA(_table: u32) -> i32 {
    fail(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartServiceCtrlDispatcherW(_table: u32) -> i32 {
    fail(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterServiceCtrlHandlerA(_name: u32, _handler: u32) -> u32 {
    fail(ERROR_SERVICE_DOES_NOT_EXIST, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterServiceCtrlHandlerW(_name: u32, _handler: u32) -> u32 {
    fail(ERROR_SERVICE_DOES_NOT_EXIST, 0)
}

// A service's handle never exists, so these only refuse theirs.

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetServiceStatus(_h: u32, _status: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn QueryServiceStatus(_h: u32, _status: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ControlService(_h: u32, _control: u32, _status: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteService(_h: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartServiceA(_h: u32, _n: u32, _args: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartServiceW(_h: u32, _n: u32, _args: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

// ---- The rest of the manager's calls: no service exists, so a service
// handle is always invalid and names are unknown ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeServiceConfigA(_h: u32, _ty: u32, _start: u32, _error: u32, _path: u32, _group: u32, _tag: u32, _deps: u32, _user: u32, _password: u32, _display: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeServiceConfigW(_h: u32, _ty: u32, _start: u32, _error: u32, _path: u32, _group: u32, _tag: u32, _deps: u32, _user: u32, _password: u32, _display: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn QueryServiceConfigA(_h: u32, _config: u32, _size: u32, _needed: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn QueryServiceConfigW(_h: u32, _config: u32, _size: u32, _needed: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDependentServicesA(_h: u32, _state: u32, _buf: u32, _size: u32, _needed: u32, _returned: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDependentServicesW(_h: u32, _state: u32, _buf: u32, _size: u32, _needed: u32, _returned: u32) -> i32 {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

/// QUERY_SERVICE_LOCK_STATUS: the database is not locked.
unsafe fn lock_status(manager: u32, status: *mut u32, size: u32, needed: *mut u32) -> i32 {
    if manager != MANAGER {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    }
    // fIsLocked, lpLockOwner (an empty string after the struct), dwLockDuration.
    let need = 12 + 4;
    unsafe {
        if !needed.is_null() {
            *needed = need;
        }
        if status.is_null() || size < need {
            // ERROR_INSUFFICIENT_BUFFER
            return fail(122, FALSE);
        }
        *status = 0;
        *status.add(1) = status.add(3) as u32;
        *status.add(2) = 0;
        *status.add(3) = 0;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceLockStatusA(manager: u32, status: *mut u32, size: u32, needed: *mut u32) -> i32 {
    unsafe { lock_status(manager, status, size, needed) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceLockStatusW(manager: u32, status: *mut u32, size: u32, needed: *mut u32) -> i32 {
    unsafe { lock_status(manager, status, size, needed) }
}

fn name_of(manager: u32) -> i32 {
    if manager != MANAGER {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    }
    fail(ERROR_SERVICE_DOES_NOT_EXIST, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetServiceKeyNameA(manager: u32, _display: u32, _buf: u32, _cch: u32) -> i32 {
    name_of(manager)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetServiceKeyNameW(manager: u32, _display: u32, _buf: u32, _cch: u32) -> i32 {
    name_of(manager)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetServiceDisplayNameA(manager: u32, _name: u32, _buf: u32, _cch: u32) -> i32 {
    name_of(manager)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetServiceDisplayNameW(manager: u32, _name: u32, _buf: u32, _cch: u32) -> i32 {
    name_of(manager)
}
