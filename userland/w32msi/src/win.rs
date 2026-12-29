//! What W32MSI uses of KERNEL32 (W32KERN), ADVAPI32 (W32ADV), USER32
//! (W32USER) and SHELL32 (W32SHELL).

use crate::{at, PTR};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    pub fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disp: u32, flags: u32, tmpl: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    pub fn ReadFile(h: u32, buf: *mut u8, n: u32, read: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.WriteFile"]
    pub fn WriteFile(h: u32, buf: *const u8, n: u32, written: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.SetFilePointer"]
    pub fn SetFilePointer(h: u32, lo: i32, hi: *mut i32, how: u32) -> u32;
    #[link_name = "W32KERN.GetFileSize"]
    pub fn GetFileSize(h: u32, hi: *mut u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    pub fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.CreateDirectoryW"]
    pub fn CreateDirectoryW(name: *const u16, sa: usize) -> i32;
    #[link_name = "W32KERN.DeleteFileW"]
    pub fn DeleteFileW(name: *const u16) -> i32;
    #[link_name = "W32KERN.RemoveDirectoryA"]
    pub fn RemoveDirectoryA(name: *const u8) -> i32;
    #[link_name = "W32KERN.GetFileAttributesW"]
    pub fn GetFileAttributesW(name: *const u16) -> u32;
    #[link_name = "W32KERN.FindFirstFileW"]
    pub fn FindFirstFileW(name: *const u16, fd: *mut [u16; 300]) -> u32;
    #[link_name = "W32KERN.FindNextFileW"]
    pub fn FindNextFileW(h: u32, fd: *mut [u16; 300]) -> i32;
    #[link_name = "W32KERN.FindClose"]
    pub fn FindClose(h: u32) -> i32;
    #[link_name = "W32KERN.GetLogicalDrives"]
    pub fn GetLogicalDrives() -> u32;
    #[link_name = "W32KERN.GetDriveTypeW"]
    pub fn GetDriveTypeW(root: *const u16) -> u32;
    #[link_name = "W32KERN.SetFileAttributesA"]
    pub fn SetFileAttributesA(name: *const u8, a: u32) -> i32;
    #[link_name = "W32KERN.CopyFileA"]
    pub fn CopyFileA(from: *const u8, to: *const u8, fail: i32) -> i32;
    #[link_name = "W32KERN.SetFileTime"]
    pub fn SetFileTime(h: u32, c: *const u64, a: *const u64, w: *const u64) -> i32;
    #[link_name = "W32KERN.DosDateTimeToFileTime"]
    pub fn DosDateTimeToFileTime(d: u16, t: u16, ft: *mut u64) -> i32;
    #[link_name = "W32KERN.LocalFileTimeToFileTime"]
    pub fn LocalFileTimeToFileTime(l: *const u64, ft: *mut u64) -> i32;
    #[link_name = "W32KERN.GetEnvironmentVariableW"]
    pub fn GetEnvironmentVariableW(name: *const u16, buf: *mut u16, n: u32) -> u32;
    #[link_name = "W32KERN.SetEnvironmentVariableW"]
    pub fn SetEnvironmentVariableW(name: *const u16, v: *const u16) -> i32;
    #[link_name = "W32KERN.WritePrivateProfileStringW"]
    pub fn WritePrivateProfileStringW(sec: *const u16, key: *const u16, v: *const u16, file: *const u16) -> i32;
    #[link_name = "W32KERN.GetFileVersionInfoSizeW"]
    pub fn GetFileVersionInfoSizeW(name: *const u16, h: *mut u32) -> u32;
    #[link_name = "W32KERN.GetFileVersionInfoW"]
    pub fn GetFileVersionInfoW(name: *const u16, h: u32, n: u32, data: *mut u8) -> i32;
    #[link_name = "W32KERN.VerQueryValueW"]
    pub fn VerQueryValueW(data: *const u8, sub: *const u16, out: *mut *const u8, n: *mut u32) -> i32;
    #[link_name = "W32KERN.LoadLibraryW"]
    pub fn LoadLibraryW(name: *const u16) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    pub fn GetProcAddress(h: usize, name: *const u8) -> usize;
    #[link_name = "W32KERN.FreeLibrary"]
    pub fn FreeLibrary(h: usize) -> i32;
    #[link_name = "W32KERN.CreateProcessW"]
    pub fn CreateProcessW(app: *const u16, cmd: *mut u16, psa: usize, tsa: usize, inherit: i32, flags: u32, env: usize, dir: *const u16, si: *const usize, pi: *mut [usize; 4]) -> i32;
    #[link_name = "W32KERN.GetExitCodeProcess"]
    pub fn GetExitCodeProcess(h: u32, code: *mut u32) -> i32;
    #[link_name = "W32KERN.GetTempPathW"]
    pub fn GetTempPathW(n: u32, buf: *mut u16) -> u32;
    #[link_name = "W32KERN.GetWindowsDirectoryW"]
    pub fn GetWindowsDirectoryW(buf: *mut u16, n: u32) -> u32;
    #[link_name = "W32KERN.GetSystemDirectoryW"]
    pub fn GetSystemDirectoryW(buf: *mut u16, n: u32) -> u32;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32KERN.GetSystemWow64DirectoryW"]
    pub fn GetSystemWow64DirectoryW(buf: *mut u16, n: u32) -> u32;
    #[link_name = "W32KERN.GetComputerNameW"]
    pub fn GetComputerNameW(buf: *mut u16, n: *mut u32) -> i32;
    #[link_name = "W32KERN.GlobalMemoryStatus"]
    pub fn GlobalMemoryStatus(ms: *mut [usize; at(32, 56) / PTR]);
    #[link_name = "W32KERN.GetLocalTime"]
    pub fn GetLocalTime(st: *mut [u16; 8]);
    #[link_name = "W32KERN.GetLastError"]
    pub fn GetLastError() -> u32;
    #[link_name = "W32KERN.OutputDebugStringA"]
    pub fn OutputDebugStringA(s: *const u8);
    #[link_name = "W32KERN.GetCurrentThreadId"]
    pub fn GetCurrentThreadId() -> u32;
    #[link_name = "W32KERN.GetFullPathNameW"]
    pub fn GetFullPathNameW(name: *const u16, n: u32, buf: *mut u16, part: *mut *mut u16) -> u32;

    #[link_name = "W32ADV.OpenSCManagerW"]
    pub fn OpenSCManagerW(machine: usize, db: usize, access: u32) -> u32;
    #[link_name = "W32ADV.OpenServiceW"]
    pub fn OpenServiceW(scm: u32, name: *const u16, access: u32) -> u32;
    #[link_name = "W32ADV.StartServiceW"]
    pub fn StartServiceW(h: u32, n: u32, args: usize) -> i32;
    #[link_name = "W32ADV.ControlService"]
    pub fn ControlService(h: u32, control: u32, status: *mut u32) -> i32;
    #[link_name = "W32ADV.CloseServiceHandle"]
    pub fn CloseServiceHandle(h: u32) -> i32;
    #[link_name = "W32ADV.RegCreateKeyExW"]
    pub fn RegCreateKeyExW(root: u32, sub: *const u16, res: u32, class: usize, opts: u32, sam: u32, sa: usize, out: *mut usize, disp: *mut u32) -> u32;
    #[link_name = "W32ADV.RegOpenKeyExW"]
    pub fn RegOpenKeyExW(root: u32, sub: *const u16, opts: u32, sam: u32, out: *mut usize) -> u32;
    #[link_name = "W32ADV.RegSetValueExW"]
    pub fn RegSetValueExW(k: u32, name: *const u16, res: u32, ty: u32, data: *const u8, n: u32) -> u32;
    #[link_name = "W32ADV.RegQueryValueExW"]
    pub fn RegQueryValueExW(k: u32, name: *const u16, res: usize, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    #[link_name = "W32ADV.RegEnumKeyExW"]
    pub fn RegEnumKeyExW(k: u32, i: u32, name: *mut u16, n: *mut u32, res: usize, class: usize, cn: usize, ft: usize) -> u32;
    #[link_name = "W32ADV.RegEnumValueW"]
    pub fn RegEnumValueW(k: u32, i: u32, name: *mut u16, n: *mut u32, res: usize, ty: usize, data: usize, dn: usize) -> u32;
    #[link_name = "W32ADV.RegDeleteValueW"]
    pub fn RegDeleteValueW(k: u32, name: *const u16) -> u32;
    #[cfg(target_arch = "x86")]
    #[link_name = "W32ADV.RegDeleteKeyW"]
    pub fn RegDeleteKeyW(k: u32, name: *const u16) -> u32;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32ADV.RegDeleteKeyExW"]
    pub fn RegDeleteKeyExW(k: u32, name: *const u16, sam: u32, res: u32) -> u32;
    #[link_name = "W32ADV.RegCloseKey"]
    pub fn RegCloseKey(k: u32) -> u32;
    #[link_name = "W32ADV.GetUserNameW"]
    pub fn GetUserNameW(buf: *mut u16, n: *mut u32) -> i32;

    #[link_name = "W32USER.MessageBoxW"]
    pub fn MessageBoxW(h: u32, text: *const u16, caption: *const u16, ty: u32) -> i32;
    #[link_name = "W32USER.GetSystemMetrics"]
    pub fn GetSystemMetrics(i: i32) -> i32;

    #[link_name = "W32SHELL.SHGetFolderPathW"]
    pub fn SHGetFolderPathW(h: u32, csidl: i32, tok: u32, flags: u32, path: *mut u16) -> u32;
}

/// A string as UTF-16 with its NUL.
pub fn wz(s: &str) -> alloc::vec::Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// A string as Windows-1252 with its NUL.
pub fn az(s: &str) -> alloc::vec::Vec<u8> {
    let mut v = msi::db::encode(1252, s);
    v.push(0);
    v
}

/// A NUL-ended UTF-16 string from a program (None for NULL).
pub unsafe fn from_w(p: *const u16) -> Option<alloc::string::String> {
    if p.is_null() {
        return None;
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    Some(alloc::string::String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(p, n) }))
}

/// A NUL-ended ANSI (Windows-1252) string from a program.
pub unsafe fn from_a(p: *const u8) -> Option<alloc::string::String> {
    if p.is_null() {
        return None;
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    Some(msi::db::decode(1252, unsafe { core::slice::from_raw_parts(p, n) }))
}

/// A UTF-16 buffer's text up to its NUL.
pub fn from_wbuf(b: &[u16]) -> alloc::string::String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    alloc::string::String::from_utf16_lossy(&b[..n])
}

/// A directory's entries but . and ..: (name, is a directory, size).
pub fn list_dir(path: &str) -> alloc::vec::Vec<(alloc::string::String, bool, u64)> {
    let mut out = alloc::vec::Vec::new();
    let pat = alloc::format!("{}\\*", path.trim_end_matches('\\'));
    let mut fd = [0u16; 300];
    let h = unsafe { FindFirstFileW(wz(&pat).as_ptr(), &mut fd) };
    if h == 0xffff_ffff {
        return out;
    }
    loop {
        // WIN32_FIND_DATAW: attributes, 3 times, size high and low, 2
        // reserved, the name.
        let attrs = fd[0] as u32 | (fd[1] as u32) << 16;
        let size = ((fd[14] as u64 | (fd[15] as u64) << 16) << 32) | (fd[16] as u64 | (fd[17] as u64) << 16);
        let name = from_wbuf(&fd[22..282]);
        if name != "." && name != ".." {
            out.push((name, attrs & 0x10 != 0, size));
        }
        if unsafe { FindNextFileW(h, &mut fd) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    out
}
