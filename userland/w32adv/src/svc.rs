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
