//! The install engine's host over Win32: files, the registry, messages to
//! the UI (external handlers, else the internal UI), the log, and the
//! machine's properties.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use msi::host::*;
use msi::Record;

use crate::win::*;
use crate::*;

const INVALID: u32 = 0xFFFF_FFFF;

unsafe extern "C" {
    /// One transaction for what follows (userland/registry).
    #[link_name = "REGISTRY.Rs2RegBatch"]
    fn Rs2RegBatch(on: u32) -> u32;
}

/// A file read in pieces (cabinets).
struct WinFile(u32);

impl cab::Source for WinFile {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        let mut hi = (off >> 32) as i32;
        unsafe { SetFilePointer(self.0, off as u32 as i32, &mut hi, 0) };
        let mut at = 0usize;
        while at < buf.len() {
            let mut got = 0u32;
            let ok = unsafe { ReadFile(self.0, buf.as_mut_ptr().add(at), (buf.len() - at) as u32, &mut got, 0) };
            if ok == 0 || got == 0 {
                return false;
            }
            at += got as usize;
        }
        true
    }
}

impl Drop for WinFile {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub struct Win32Host {
    /// Registry writes left until the batch is committed (0: no batch).
    batch: u32,
    files: BTreeMap<FileId, u32>,
    next: FileId,
    log: u32,
    pub ui_level: u32,
    ext: ExtUi,
    ext_rec: ExtUi,
    /// The user cancelled (a handler answered IDCANCEL to progress).
    pub cancelled: bool,
    /// The progress dialog of the basic UI.
    pub ui: crate::ui::Progress,
}

impl Win32Host {
    pub fn new() -> Win32Host {
        let (ext, ext_rec, ui_level, log) = STATE.with(|st| (st.ext_ui, st.ext_ui_record, st.ui_level, st.log.clone()));
        let mut h = Win32Host { batch: 0, files: BTreeMap::new(), next: 1, log: INVALID, ui_level, ext, ext_rec, cancelled: false, ui: Default::default() };
        if let Some((path, _mode, append)) = log {
            let w = wz(&path);
            // The install truncated it (unless appending); nested
            // hosts (MsiDoAction from custom actions) add to it.
            let _ = append;
            let fh = unsafe { CreateFileW(w.as_ptr(), 0x4000_0000, 3, 0, 4, 0, 0) };
            if fh != INVALID {
                let mut hi = 0i32;
                unsafe { SetFilePointer(fh, 0, &mut hi, 2) };
                h.log = fh;
            }
        }
        h
    }
}

impl Drop for Win32Host {
    fn drop(&mut self) {
        for (_, h) in core::mem::take(&mut self.files) {
            unsafe { CloseHandle(h) };
        }
        if self.log != INVALID {
            unsafe { CloseHandle(self.log) };
        }
        self.ui.close();
    }
}

/// A message's text as external handlers get it.
pub fn message_text(kind: u32, rec: &Record) -> String {
    let f0 = rec.get(0).to_text();
    if !f0.is_empty() {
        return msi::format::format_record(&msi::format::NoLookup, rec);
    }
    match kind & 0xff00_0000 {
        MSG_ACTIONSTART => format!("Action {}: {}. {}", time_now(), rec.get(1).to_text(), rec.get(2).to_text()),
        _ => {
            let mut s = String::new();
            for i in 1..=rec.count() {
                if !s.is_empty() {
                    s.push(' ');
                }
                s.push_str(&format!("{}: {}", i, rec.get(i).to_text()));
            }
            s
        }
    }
}

pub fn time_now() -> String {
    let mut t = [0u16; 8];
    unsafe { GetLocalTime(&mut t) };
    format!("{:02}:{:02}:{:02}", t[4], t[5], t[6])
}

type HandlerA = unsafe extern "stdcall" fn(usize, u32, *const u8) -> i32;
type HandlerW = unsafe extern "stdcall" fn(usize, u32, *const u16) -> i32;
type HandlerR = unsafe extern "stdcall" fn(usize, u32, u32) -> i32;

/// Send a message to the external handlers: their answer, or 0 when
/// they leave it to the internal UI.
pub fn external(ext: &ExtUi, ext_rec: &ExtUi, kind: u32, rec: &Record) -> i32 {
    let bit = 1u32 << (kind >> 24);
    if ext_rec.handler != 0 && ext_rec.filter & bit != 0 {
        let h = STATE.with(|st| st.add(Obj::Record(rec.clone())));
        let f: HandlerR = unsafe { core::mem::transmute(ext_rec.handler) };
        let r = unsafe { f(ext_rec.ctx, kind, h) };
        MsiCloseHandle(h);
        if r != 0 {
            return r;
        }
    }
    if ext.handler != 0 && ext.filter & bit != 0 {
        let text = message_text(kind, rec);
        let r = if ext.wide {
            let w = wz(&text);
            let f: HandlerW = unsafe { core::mem::transmute(ext.handler) };
            unsafe { f(ext.ctx, kind, if kind >> 24 == 0x0c || kind >> 24 == 0x0d { core::ptr::null() } else { w.as_ptr() }) }
        } else {
            let a = az(&text);
            let f: HandlerA = unsafe { core::mem::transmute(ext.handler) };
            unsafe { f(ext.ctx, kind, if kind >> 24 == 0x0c || kind >> 24 == 0x0d { core::ptr::null() } else { a.as_ptr() }) }
        };
        if r != 0 {
            return r;
        }
    }
    0
}

impl Host for Win32Host {
    fn log(&mut self, line: &str) {
        if self.log != INVALID {
            let mut b = msi::db::encode(1252, line);
            b.extend_from_slice(b"\r\n");
            let mut n = 0;
            unsafe { WriteFile(self.log, b.as_ptr(), b.len() as u32, &mut n, 0) };
        }
        trace(line);
    }

    fn message(&mut self, kind: u32, rec: &Record) -> i32 {
        let r = external(&self.ext, &self.ext_rec, kind, rec);
        if kind >> 24 == (MSG_PROGRESS >> 24) && r == 2 {
            self.cancelled = true;
        }
        if r != 0 {
            return r;
        }
        crate::ui::internal(self, kind, rec)
    }

    fn environment(&self, name: &str) -> Option<String> {
        env(name)
    }

    fn open_read(&mut self, path: &str) -> Option<Box<dyn cab::Source>> {
        let w = wz(path);
        let h = unsafe { CreateFileW(w.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0) };
        if h == INVALID {
            return None;
        }
        Some(Box::new(WinFile(h)))
    }

    fn read_file(&mut self, path: &str) -> Option<Vec<u8>> {
        crate::api::read_file(path)
    }

    fn create_file(&mut self, path: &str) -> Option<FileId> {
        let w = wz(path);
        // A read-only file of an earlier install is in the way.
        unsafe { SetFileAttributesA(az(path).as_ptr(), 0x80) };
        let h = unsafe { CreateFileW(w.as_ptr(), 0x4000_0000, 0, 0, 2, 0x80, 0) };
        if h == INVALID {
            self.log(&format!("cannot create {} (error {})", path, unsafe { GetLastError() }));
            return None;
        }
        let id = self.next;
        self.next += 1;
        self.files.insert(id, h);
        Some(id)
    }

    fn write_file(&mut self, f: FileId, data: &[u8]) -> bool {
        let Some(&h) = self.files.get(&f) else { return false };
        let mut at = 0usize;
        while at < data.len() {
            let mut n = 0u32;
            let chunk = (data.len() - at).min(1 << 20);
            if unsafe { WriteFile(h, data.as_ptr().add(at), chunk as u32, &mut n, 0) } == 0 || n == 0 {
                return false;
            }
            at += n as usize;
        }
        true
    }

    fn close_file(&mut self, f: FileId, date: u16, time: u16, attribs: u32) {
        let Some(h) = self.files.remove(&f) else { return };
        if date != 0 {
            let mut local = 0u64;
            let mut ft = 0u64;
            unsafe {
                if DosDateTimeToFileTime(date, time, &mut local) != 0 && LocalFileTimeToFileTime(&local, &mut ft) != 0 {
                    SetFileTime(h, core::ptr::null(), core::ptr::null(), &ft);
                }
            }
        }
        unsafe { CloseHandle(h) };
        let _ = attribs; // read-only files stay writable: installs over them later
    }

    /// A file from the source tree. A CD's files are read-only and the
    /// copy keeps that: Windows Installer gives an installed file the
    /// File table's attributes, so a file installed again (by a second
    /// component, or a reinstall) can be overwritten; rs2 leaves it
    /// writable.
    fn copy_file(&mut self, from: &str, to: &str) -> bool {
        let t = az(to);
        unsafe {
            SetFileAttributesA(t.as_ptr(), 0x80);
            if CopyFileA(az(from).as_ptr(), t.as_ptr(), 0) == 0 {
                return false;
            }
            let a = GetFileAttributesW(wz(to).as_ptr());
            if a != INVALID && a & 1 != 0 {
                SetFileAttributesA(t.as_ptr(), a & !1);
            }
        }
        true
    }

    fn create_dir(&mut self, path: &str) -> bool {
        let p = path.trim_end_matches('\\');
        if p.is_empty() || p.ends_with(':') || self.exists(p) {
            return true;
        }
        if let Some(i) = p.rfind('\\') {
            if i > 0 {
                self.create_dir(&p[..i]);
            }
        }
        let w = wz(p);
        unsafe { CreateDirectoryW(w.as_ptr(), 0) != 0 || GetFileAttributesW(w.as_ptr()) != INVALID }
    }

    fn delete_file(&mut self, path: &str) -> bool {
        unsafe { SetFileAttributesA(az(path).as_ptr(), 0x80) };
        unsafe { DeleteFileW(wz(path).as_ptr()) != 0 }
    }

    fn remove_dir(&mut self, path: &str) -> bool {
        unsafe { RemoveDirectoryA(az(path.trim_end_matches('\\')).as_ptr()) != 0 }
    }

    fn exists(&mut self, path: &str) -> bool {
        let p = if path.len() > 3 { path.trim_end_matches('\\') } else { path };
        unsafe { GetFileAttributesW(wz(p).as_ptr()) != INVALID }
    }

    fn file_version(&mut self, path: &str) -> Option<u64> {
        file_version(path).map(|(v, _)| v)
    }

    fn list_dir(&mut self, path: &str) -> Vec<(String, bool, u64)> {
        list_dir(path)
    }

    fn fixed_drives(&mut self) -> Vec<String> {
        let mask = unsafe { GetLogicalDrives() };
        (2..26u8)
            .filter(|n| mask & 1 << n != 0)
            .map(|n| format!("{}:\\", (b'A' + n) as char))
            .filter(|r| unsafe { GetDriveTypeW(wz(r).as_ptr()) } == 3)
            .collect()
    }

    fn reg_get(&mut self, root: u32, key: &str, name: &str) -> Option<RegVal> {
        reg_get(root, key, name)
    }

    fn reg_enum(&mut self, root: u32, key: &str, subkeys: bool) -> Vec<String> {
        reg_enum(root, key, subkeys)
    }

    fn reg_batch(&mut self, on: bool) {
        self.batch = if on { 400 } else { 0 };
        unsafe { Rs2RegBatch(on as u32) };
    }

    fn reg_set(&mut self, root: u32, key: &str, name: &str, val: Option<&RegVal>) -> bool {
        // Other processes get their turn now and then.
        if self.batch > 0 {
            self.batch -= 1;
            if self.batch == 0 {
                self.reg_batch(true);
            }
        }
        let (root, sam) = root_view(root);
        let mut key_out = 0usize;
        let mut disp = 0u32;
        if unsafe { RegCreateKeyExW(root, wz(key).as_ptr(), 0, 0, 0, 0xF003F | sam, 0, &mut key_out, &mut disp) } != 0 {
            return false;
        }
        let k = key_out as u32;
        let ok = match val {
            None => true,
            Some(v) => {
                let (ty, data): (u32, Vec<u8>) = match v {
                    RegVal::Sz(s) => (1, w_bytes(s)),
                    RegVal::ExpandSz(s) => (2, w_bytes(s)),
                    RegVal::MultiSz(l) => {
                        let mut b = Vec::new();
                        for s in l {
                            b.extend(w_bytes(s));
                        }
                        b.extend_from_slice(&[0, 0]);
                        (7, b)
                    }
                    RegVal::Dword(d) => (4, d.to_le_bytes().to_vec()),
                    RegVal::Binary(b) => (3, b.clone()),
                };
                let n = wz(name);
                unsafe { RegSetValueExW(k, if name.is_empty() { core::ptr::null() } else { n.as_ptr() }, 0, ty, data.as_ptr(), data.len() as u32) == 0 }
            }
        };
        unsafe { RegCloseKey(k) };
        ok
    }

    fn reg_delete_value(&mut self, root: u32, key: &str, name: &str) -> bool {
        let (root, sam) = root_view(root);
        let mut key_out = 0usize;
        if unsafe { RegOpenKeyExW(root, wz(key).as_ptr(), 0, 0xF003F | sam, &mut key_out) } != 0 {
            return false;
        }
        let k = key_out as u32;
        let r = unsafe { RegDeleteValueW(k, wz(name).as_ptr()) };
        unsafe { RegCloseKey(k) };
        r == 0
    }

    fn reg_delete_key(&mut self, root: u32, key: &str) -> bool {
        for sub in reg_enum(root, key, true) {
            self.reg_delete_key(root, &format!("{}\\{}", key, sub));
        }
        #[cfg(target_arch = "x86")]
        unsafe {
            RegDeleteKeyW(root, wz(key).as_ptr()) == 0
        }
        #[cfg(target_arch = "x86_64")]
        unsafe {
            let (root, sam) = root_view(root);
            RegDeleteKeyExW(root, wz(key).as_ptr(), sam, 0) == 0
        }
    }

    fn ini_write(&mut self, path: &str, section: &str, key: &str, value: Option<&str>) -> bool {
        let v = value.map(wz);
        unsafe { WritePrivateProfileStringW(wz(section).as_ptr(), wz(key).as_ptr(), v.as_ref().map(|v| v.as_ptr()).unwrap_or(core::ptr::null()), wz(path).as_ptr()) != 0 }
    }

    fn set_environment(&mut self, name: &str, value: Option<&str>, system: bool) -> bool {
        let (root, key) = if system { (HKLM, "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment") } else { (HKCU, "Environment") };
        let ok = match value {
            Some(v) => self.reg_set(root, key, name, Some(&RegVal::ExpandSz(v.to_string()))),
            None => self.reg_delete_value(root, key, name),
        };
        let v = value.map(wz);
        unsafe { SetEnvironmentVariableW(wz(name).as_ptr(), v.as_ref().map(|v| v.as_ptr()).unwrap_or(core::ptr::null())) };
        ok
    }

    /// A .lnk file (crates/shlink), as W32SHELL's ShellLink writes them.
    fn shortcut(&mut self, path: &str, target: &str, args: &str, dir: &str, description: &str, icon: Option<(&str, i32)>) -> bool {
        let ansi = |s: &str| shlink::narrow(&s.encode_utf16().collect::<Vec<u16>>());
        let link = shlink::Link {
            path: ansi(target),
            args: ansi(args),
            dir: ansi(dir.trim_end_matches('\\')),
            desc: ansi(description),
            icon: icon.map(|i| ansi(i.0)).unwrap_or_default(),
            icon_index: icon.map_or(0, |i| i.1),
            show: 1,
            hotkey: 0,
        };
        let Some(f) = self.create_file(path) else { return false };
        let ok = self.write_file(f, &shlink::build(&link));
        self.close_file(f, 0, 0, 0x20);
        self.log(&format!("shortcut {} -> {} {}", path, target, args));
        ok
    }

    fn self_register(&mut self, path: &str, register: bool) -> bool {
        let h = unsafe { LoadLibraryW(wz(path).as_ptr()) };
        if h == 0 {
            return false;
        }
        let name: &[u8] = if register { b"DllRegisterServer\0" } else { b"DllUnregisterServer\0" };
        let f = unsafe { GetProcAddress(h, name.as_ptr()) };
        let ok = if f != 0 {
            let f: unsafe extern "stdcall" fn() -> u32 = unsafe { core::mem::transmute(f) };
            (unsafe { f() }) == 0
        } else {
            false
        };
        unsafe { FreeLibrary(h) };
        ok
    }

    fn control_service(&mut self, name: &str, _args: &str, start: bool) -> bool {
        unsafe {
            let scm = OpenSCManagerW(0, 0, 0xf003f);
            let h = OpenServiceW(scm, wz(name).as_ptr(), 0xf01ff);
            let mut status = [0u32; 7];
            let ok = h != 0 && if start { StartServiceW(h, 0, 0) != 0 } else { ControlService(h, 1, status.as_mut_ptr()) != 0 };
            CloseServiceHandle(h);
            CloseServiceHandle(scm);
            ok
        }
    }

    /// LoadTypeLibEx with REGKIND_REGISTER (OLEAUT32's, loaded here:
    /// RegisterTypeLib registers the library and its interfaces).
    /// Unregistering is left to the TypeLib table's keys.
    fn register_type_lib(&mut self, path: &str, register: bool) -> bool {
        if !register {
            return false;
        }
        let h = unsafe { LoadLibraryW(wz("OLEAUT32.DLL").as_ptr()) };
        if h == 0 {
            return false;
        }
        let f = unsafe { GetProcAddress(h, b"LoadTypeLibEx\0".as_ptr()) };
        if f == 0 {
            return false;
        }
        let f: unsafe extern "stdcall" fn(*const u16, u32, *mut usize) -> u32 = unsafe { core::mem::transmute(f) };
        let mut tl = 0usize;
        let r = unsafe { f(wz(path).as_ptr(), 1, &mut tl) };
        if r == 0 && tl != 0 {
            // ITypeLib::Release.
            unsafe {
                let vt = *(tl as *const usize);
                let rel: unsafe extern "stdcall" fn(usize) -> u32 = core::mem::transmute(*((vt + PTR * 2) as *const usize));
                rel(tl);
            }
        }
        if r != 0 {
            self.log(&alloc::format!("RegisterTypeLibraries: {} failed: {:#x}", path, r));
        }
        r == 0
    }
}

/// A root key and the KEY_WOW64 flag that came with it (the engine gives
/// one only in the 64-bit build).
fn root_view(root: u32) -> (u32, u32) {
    let view = VIEW64 | VIEW32;
    (root & !view, root & view)
}

fn w_bytes(s: &str) -> Vec<u8> {
    let mut b: Vec<u8> = s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    b.extend_from_slice(&[0, 0]);
    b
}

pub fn env(name: &str) -> Option<String> {
    let mut buf = alloc::vec![0u16; 1024];
    let n = unsafe { GetEnvironmentVariableW(wz(name).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 {
        return None;
    }
    if n > buf.len() {
        buf = alloc::vec![0u16; n];
        unsafe { GetEnvironmentVariableW(wz(name).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    }
    Some(from_wbuf(&buf))
}

pub fn reg_get(root: u32, key: &str, name: &str) -> Option<RegVal> {
    let (root, sam) = root_view(root);
    let mut key_out = 0usize;
    if unsafe { RegOpenKeyExW(root, wz(key).as_ptr(), 0, 0x20019 | sam, &mut key_out) } != 0 {
        return None;
    }
    let k = key_out as u32;
    let n = wz(name);
    let np = if name.is_empty() { core::ptr::null() } else { n.as_ptr() };
    let mut ty = 0u32;
    let mut size = 0u32;
    let mut r = unsafe { RegQueryValueExW(k, np, 0, &mut ty, core::ptr::null_mut(), &mut size) };
    let mut data = alloc::vec![0u8; size as usize + 2];
    if r == 0 {
        size = data.len() as u32;
        r = unsafe { RegQueryValueExW(k, np, 0, &mut ty, data.as_mut_ptr(), &mut size) };
    }
    unsafe { RegCloseKey(k) };
    if r != 0 {
        return None;
    }
    data.truncate(size as usize);
    let text = |d: &[u8]| -> String {
        let w: Vec<u16> = d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        from_wbuf(&w)
    };
    Some(match ty {
        1 => RegVal::Sz(text(&data)),
        2 => RegVal::ExpandSz(text(&data)),
        4 if data.len() >= 4 => RegVal::Dword(u32::from_le_bytes([data[0], data[1], data[2], data[3]])),
        7 => {
            let w: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            RegVal::MultiSz(w.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect())
        }
        _ => RegVal::Binary(data),
    })
}

pub fn reg_enum(root: u32, key: &str, subkeys: bool) -> Vec<String> {
    let mut out = Vec::new();
    let (root, sam) = root_view(root);
    let mut key_out = 0usize;
    if unsafe { RegOpenKeyExW(root, wz(key).as_ptr(), 0, 0x20019 | sam, &mut key_out) } != 0 {
        return out;
    }
    let k = key_out as u32;
    let mut i = 0;
    loop {
        let mut buf = [0u16; 512];
        let mut n = buf.len() as u32;
        let r = if subkeys {
            unsafe { RegEnumKeyExW(k, i, buf.as_mut_ptr(), &mut n, 0, 0, 0, 0) }
        } else {
            unsafe { RegEnumValueW(k, i, buf.as_mut_ptr(), &mut n, 0, 0, 0, 0) }
        };
        if r != 0 {
            break;
        }
        out.push(from_wbuf(&buf));
        i += 1;
    }
    unsafe { RegCloseKey(k) };
    out
}

/// A file's version (FileVersion as major<<48|...) and language.
pub fn file_version(path: &str) -> Option<(u64, u32)> {
    let w = wz(path);
    let mut h = 0u32;
    let n = unsafe { GetFileVersionInfoSizeW(w.as_ptr(), &mut h) };
    if n == 0 {
        return None;
    }
    let mut data = alloc::vec![0u8; n as usize];
    if unsafe { GetFileVersionInfoW(w.as_ptr(), 0, n, data.as_mut_ptr()) } == 0 {
        return None;
    }
    let mut p: *const u8 = core::ptr::null();
    let mut len = 0u32;
    if unsafe { VerQueryValueW(data.as_ptr(), wz("\\").as_ptr(), &mut p, &mut len) } == 0 || len < 16 {
        return None;
    }
    let ms = unsafe { (p.add(8) as *const u32).read_unaligned() } as u64;
    let ls = unsafe { (p.add(12) as *const u32).read_unaligned() } as u64;
    let mut lang = 0u32;
    if unsafe { VerQueryValueW(data.as_ptr(), wz("\\VarFileInfo\\Translation").as_ptr(), &mut p, &mut len) } != 0 && len >= 2 {
        lang = unsafe { (p as *const u16).read_unaligned() } as u32;
    }
    Some(((ms << 32) | ls, lang))
}

/// A special folder's path, whether or not it is there yet
/// (CSIDL_FLAG_DONT_VERIFY): the Start menu's Programs folder is made when
/// a shortcut goes in it.
fn folder(csidl: i32) -> Option<String> {
    let mut buf = [0u16; 260];
    if unsafe { SHGetFolderPathW(0, csidl | 0x4000, 0, 0, buf.as_mut_ptr()) } != 0 {
        return None;
    }
    let s = from_wbuf(&buf);
    (!s.is_empty()).then_some(s)
}

fn slash(mut s: String) -> String {
    if !s.ends_with('\\') {
        s.push('\\');
    }
    s
}

/// The machine's properties for a session. `x64`: its package is for x64.
pub fn system_props(x64: bool) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    let mut add = |k: &str, val: String| v.push((k.to_string(), val));
    let mut buf = [0u16; 260];
    let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), 260) };
    let windows = if n > 0 { from_wbuf(&buf) } else { "C:\\WINDOWS".into() };
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), 260) };
    let system = if n > 0 { from_wbuf(&buf) } else { format!("{}\\system32", windows) };
    buf = [0u16; 260];
    let n = unsafe { GetTempPathW(260, buf.as_mut_ptr()) };
    let temp = if n > 0 { from_wbuf(&buf) } else { "C:\\TEMP\\".into() };
    let volume = windows.get(..3).unwrap_or("C:\\").to_string();
    if cfg!(target_arch = "x86_64") {
        // The Windows 7 that Win64 programs see.
        add("VersionNT", "601".into());
        add("VersionNT64", "601".into());
        add("WindowsBuild", "7601".into());
        add("ServicePackLevel", "1".into());
        add("Msix64", "6".into());
        add("MsiAMD64", "6".into());
    } else {
        add("VersionNT", "501".into());
        add("WindowsBuild", "2600".into());
        add("ServicePackLevel", "3".into());
    }
    add("ServicePackLevelMinor", "0".into());
    add("MsiNTProductType", "1".into());
    add("VersionMsi", "4.50".into());
    add("VersionDatabase", "301".into());
    add("Intel", "6".into());
    add("Privileged", "1".into());
    add("AdminUser", "1".into());
    add("UserLanguageID", "1033".into());
    add("SystemLanguageID", "1033".into());
    add("TTCSupport", "1".into());
    add("ColorBits", "32".into());
    add("ScreenX", unsafe { GetSystemMetrics(0) }.to_string());
    add("ScreenY", unsafe { GetSystemMetrics(1) }.to_string());
    // MEMORYSTATUS: two DWORDs (its size first), then the sizes: the
    // memory's, free, the page file's, free, the address space's, free.
    let mut ms = [0usize; at(32, 56) / PTR];
    ms[0] = at(32, 56);
    unsafe { GlobalMemoryStatus(&mut ms) };
    let first = 8 / PTR;
    add("PhysicalMemory", (ms[first] / (1024 * 1024)).max(32).to_string());
    add("VirtualMemory", (ms[first + 4] / (1024 * 1024)).to_string());
    let mut cn = [0u16; 64];
    let mut cl = 64u32;
    unsafe { GetComputerNameW(cn.as_mut_ptr(), &mut cl) };
    add("ComputerName", from_wbuf(&cn));
    let mut un = [0u16; 64];
    let mut ul = 64u32;
    unsafe { GetUserNameW(un.as_mut_ptr(), &mut ul) };
    let user = from_wbuf(&un);
    add("LogonUser", if user.is_empty() { "User".into() } else { user });
    add("WindowsFolder", slash(windows.clone()));
    add("WindowsVolume", volume.clone());
    add("ROOTDRIVE", volume.clone());
    #[cfg(target_arch = "x86_64")]
    {
        add("System64Folder", slash(system.clone()));
        // The 32-bit DLLs' directory, once W32KERN has one.
        buf = [0u16; 260];
        let n = if x64 { unsafe { GetSystemWow64DirectoryW(buf.as_mut_ptr(), 260) } } else { 0 };
        add("SystemFolder", slash(if n > 0 { from_wbuf(&buf) } else { system.clone() }));
    }
    #[cfg(target_arch = "x86")]
    add("SystemFolder", slash(system.clone()));
    add("System16Folder", slash(format!("{}\\system", windows)));
    add("TempFolder", slash(temp));
    add("FontsFolder", slash(folder(0x14).unwrap_or_else(|| format!("{}\\Fonts", windows))));
    let pf = folder(0x26).unwrap_or_else(|| format!("{}Program Files", volume));
    let common = folder(0x2b).unwrap_or_else(|| format!("{}\\Common Files", pf));
    if cfg!(target_arch = "x86_64") {
        add("ProgramFiles64Folder", slash(pf.clone()));
        add("CommonFiles64Folder", slash(common.clone()));
    }
    if x64 {
        let pf = env("ProgramFiles(x86)").unwrap_or_else(|| format!("{} (x86)", pf.trim_end_matches('\\')));
        add("ProgramFilesFolder", slash(pf.clone()));
        add("CommonFilesFolder", slash(format!("{}\\Common Files", pf.trim_end_matches('\\'))));
    } else {
        add("ProgramFilesFolder", slash(pf));
        add("CommonFilesFolder", slash(common));
    }
    for (k, c) in [
        ("AppDataFolder", 0x1a),
        ("LocalAppDataFolder", 0x1c),
        ("CommonAppDataFolder", 0x23),
        ("DesktopFolder", 0x10),
        ("ProgramMenuFolder", 0x02),
        ("StartMenuFolder", 0x0b),
        ("StartupFolder", 0x07),
        ("PersonalFolder", 0x05),
        ("FavoritesFolder", 0x06),
        ("SendToFolder", 0x09),
        ("TemplateFolder", 0x15),
        ("MyPicturesFolder", 0x27),
        ("AdminToolsFolder", 0x30),
        ("NetHoodFolder", 0x13),
        ("PrintHoodFolder", 0x1b),
        ("RecentFolder", 0x08),
    ] {
        if let Some(p) = folder(c) {
            add(k, slash(p));
        }
    }
    let mut t = [0u16; 8];
    unsafe { GetLocalTime(&mut t) };
    add("Date", format!("{}/{}/{}", t[1], t[3], t[0]));
    add("Time", format!("{}:{:02}:{:02}", t[4], t[5], t[6]));
    v
}
