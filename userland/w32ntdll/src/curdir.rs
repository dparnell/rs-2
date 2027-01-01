//! The current directory as NTDLL keeps it, for the Cygwin and MSYS2
//! runtime, which changes it behind the system's back: under the PEB's
//! FastPebLock it puts a record of its own in NTDLL's pointer to the
//! present one, and its name in the process parameters. It finds the
//! pointer by the code of RtlGetCurrentDirectory_U, so that has the shape
//! of Windows' here: a call of a function that takes the lock and loads the
//! pointer. What was changed so is made the real current directory when the
//! lock is given back ([`changed`]).

use crate::rtl::Counted;

/// The PEB's FastPebLock, a CRITICAL_SECTION.
#[unsafe(no_mangle)]
static mut RS2_FAST_PEB_LOCK: [usize; 6] = [0; 6];
/// NTDLL's pointer to the record of the current directory (none until a
/// program puts one there).
#[unsafe(no_mangle)]
static mut RS2_CURRENT_DIRECTORY: usize = 0;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.InitializeCriticalSection"]
    fn InitializeCriticalSection(cs: usize);
    #[link_name = "W32KERN.GetProcessHeap"]
    fn GetProcessHeap() -> usize;
    #[link_name = "W32KERN.GetCurrentDirectoryW"]
    fn GetCurrentDirectoryW(n: u32, buf: *mut u16) -> u32;
    #[link_name = "W32KERN.SetCurrentDirectoryW"]
    fn SetCurrentDirectoryW(dir: *const u16) -> i32;
}

/// Put the lock in the PEB (at the start of a process), and the process
/// heap, which a record of the current directory is allocated from.
pub fn init(peb: usize) {
    unsafe {
        let cs = &raw mut RS2_FAST_PEB_LOCK as usize;
        InitializeCriticalSection(cs);
        ((peb + 7 * size_of::<usize>()) as *mut usize).write(cs);
        ((peb + 6 * size_of::<usize>()) as *mut usize).write(GetProcessHeap());
    }
}

/// RtlLeaveCriticalSection is about to give `cs` back.
pub fn changed(cs: usize, parameters: usize) {
    if cs != &raw const RS2_FAST_PEB_LOCK as usize || parameters == 0 {
        return;
    }
    // CurrentDirectory, after the standard handles.
    let s = (parameters + 0x10 + 5 * size_of::<usize>()) as *const Counted;
    let mut now = [0u16; 264];
    unsafe {
        if (*s).pointer() == 0 || (*s).room() == 0 {
            return;
        }
        let d = (*s).wide();
        let n = GetCurrentDirectoryW(264, now.as_mut_ptr()) as usize;
        let bare = |v: &[u16]| {
            let e = v.iter().position(|&c| c == 0).unwrap_or(v.len());
            v[..e].strip_suffix(&[b'\\' as u16]).unwrap_or(&v[..e]).to_vec()
        };
        // (A directory that is none, /proc: `\\?\PIPE\`.)
        if d.len() > 2 && d[1] == b':' as u16 && bare(&d) != bare(&now[..n.min(264)]) {
            SetCurrentDirectoryW(d.as_ptr());
        }
    }
}

/// RtlGetCurrentDirectory_U's work: bytes of room, the name, its bytes.
unsafe extern "C" fn current(room: u32, buf: *mut u16) -> u32 {
    unsafe { GetCurrentDirectoryW(room / 2, buf) * 2 }
}

#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlGetCurrentDirectory_U(room: u32, buf: *mut u16) -> u32 {
    unsafe { current(room, buf) }
}

#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "stdcall" fn RtlGetCurrentDirectory_U(room: u32, buf: *mut u16) -> u32 {
    core::arch::naked_asm!(
        ".seh_proc RtlGetCurrentDirectory_U",
        "push rbx",
        ".seh_pushreg rbx",
        "sub rsp, 0x30",
        ".seh_stackalloc 0x30",
        ".seh_endprologue",
        "mov [rsp + 0x20], rcx",
        "mov [rsp + 0x28], rdx",
        "call {held}",
        "mov rcx, [rsp + 0x20]",
        "mov rdx, [rsp + 0x28]",
        "call {current}",
        "add rsp, 0x30",
        "pop rbx",
        "ret",
        ".seh_endproc",
        held = sym held,
        current = sym current,
    )
}

/// Take the lock, look at the pointer, give the lock back.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn held() {
    core::arch::naked_asm!(
        "push rbx",
        "sub rsp, 0x20",
        "lea rcx, [rip + RS2_FAST_PEB_LOCK]",
        "call {enter}",
        "mov rbx, [rip + RS2_CURRENT_DIRECTORY]",
        "test rbx, rbx",
        "lea rcx, [rip + RS2_FAST_PEB_LOCK]",
        "call {leave}",
        "add rsp, 0x20",
        "pop rbx",
        "ret",
        enter = sym crate::ntsec::RtlEnterCriticalSection,
        leave = sym crate::ntsec::RtlLeaveCriticalSection,
    )
}
