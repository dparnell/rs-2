//! What the engine asks of the system. W32MSI implements it over Win32;
//! tests implement it in memory.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::record::Record;

pub const HKCR: u32 = 0x8000_0000;
pub const HKCU: u32 = 0x8000_0001;
pub const HKLM: u32 = 0x8000_0002;
pub const HKU: u32 = 0x8000_0003;

/// Added to a root key by a 64-bit installer: which of the registry's two
/// views is meant (KEY_WOW64_64KEY, KEY_WOW64_32KEY). Neither: the
/// installer's own.
pub const VIEW64: u32 = 0x100;
pub const VIEW32: u32 = 0x200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegVal {
    Sz(String),
    ExpandSz(String),
    MultiSz(Vec<String>),
    Dword(u32),
    Binary(Vec<u8>),
}

impl RegVal {
    pub fn text(&self) -> String {
        match self {
            RegVal::Sz(s) | RegVal::ExpandSz(s) => s.clone(),
            RegVal::MultiSz(v) => v.join("\0"),
            RegVal::Dword(d) => alloc::format!("#{}", d),
            RegVal::Binary(b) => {
                let mut s = String::from("#x");
                for x in b {
                    s.push_str(&alloc::format!("{:02x}", x));
                }
                s
            }
        }
    }
}

// INSTALLMESSAGE_*, as the kind's top byte.
pub const MSG_FATALEXIT: u32 = 0x0000_0000;
pub const MSG_ERROR: u32 = 0x0100_0000;
pub const MSG_WARNING: u32 = 0x0200_0000;
pub const MSG_USER: u32 = 0x0300_0000;
pub const MSG_INFO: u32 = 0x0400_0000;
pub const MSG_RESOLVESOURCE: u32 = 0x0600_0000;
pub const MSG_ACTIONSTART: u32 = 0x0800_0000;
pub const MSG_ACTIONDATA: u32 = 0x0900_0000;
pub const MSG_PROGRESS: u32 = 0x0A00_0000;
pub const MSG_COMMONDATA: u32 = 0x0B00_0000;
pub const MSG_INITIALIZE: u32 = 0x0C00_0000;
pub const MSG_TERMINATE: u32 = 0x0D00_0000;
pub const MSG_SHOWDIALOG: u32 = 0x0E00_0000;

/// A file open for writing.
pub type FileId = u32;

pub trait Host {
    /// A line for the log (MsiEnableLog, /l*v).
    fn log(&mut self, line: &str);
    /// A message for the UI (external handlers, the internal UI): the
    /// kind (MSG_* | MB_* flags) and its record, already formatted into
    /// field 0 where the message has text. IDOK (1), IDCANCEL (2)...; 0
    /// for no answer.
    fn message(&mut self, kind: u32, rec: &Record) -> i32;
    fn environment(&self, name: &str) -> Option<String>;

    /// A file to read in pieces (cabinets).
    fn open_read(&mut self, path: &str) -> Option<Box<dyn cab::Source>>;
    /// A small file, whole.
    fn read_file(&mut self, path: &str) -> Option<Vec<u8>>;
    fn create_file(&mut self, path: &str) -> Option<FileId>;
    fn write_file(&mut self, f: FileId, data: &[u8]) -> bool;
    /// Close, setting the file's time (MS-DOS date and time; 0 for now)
    /// and attributes (FILE_ATTRIBUTE_*).
    fn close_file(&mut self, f: FileId, date: u16, time: u16, attribs: u32);
    fn copy_file(&mut self, from: &str, to: &str) -> bool;
    /// Make a directory and its parents.
    fn create_dir(&mut self, path: &str) -> bool;
    fn delete_file(&mut self, path: &str) -> bool;
    /// Remove an empty directory.
    fn remove_dir(&mut self, path: &str) -> bool;
    fn exists(&mut self, path: &str) -> bool;
    /// A file's version resource (FileVersion as major<<48|...).
    fn file_version(&mut self, path: &str) -> Option<u64>;
    /// A directory's entries: (name, is a directory, size). Searches
    /// that look below a directory (DrLocator depths) use it.
    fn list_dir(&mut self, _path: &str) -> Vec<(String, bool, u64)> {
        Vec::new()
    }
    /// The fixed drives' roots ("C:\\"), for searches without a drive.
    fn fixed_drives(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reg_get(&mut self, root: u32, key: &str, name: &str) -> Option<RegVal>;
    /// Value names, or (subkeys = true) subkey names, of a key.
    fn reg_enum(&mut self, root: u32, key: &str, subkeys: bool) -> Vec<String>;
    /// Many registry writes follow (until called with false).
    fn reg_batch(&mut self, _on: bool) {}
    /// Set a value (name "" is the default); create the key alone if
    /// `val` is None.
    fn reg_set(&mut self, root: u32, key: &str, name: &str, val: Option<&RegVal>) -> bool;
    fn reg_delete_value(&mut self, root: u32, key: &str, name: &str) -> bool;
    /// Delete a key and everything below it.
    fn reg_delete_key(&mut self, root: u32, key: &str) -> bool;

    /// Write or remove (`value` None) an INI entry.
    fn ini_write(&mut self, path: &str, section: &str, key: &str, value: Option<&str>) -> bool;
    /// Set (`value` None: remove) an environment variable for the system
    /// or the user, from now on.
    fn set_environment(&mut self, name: &str, value: Option<&str>, system: bool) -> bool;
    /// A shortcut (Start menu, desktop): `path` is the .lnk's path.
    fn shortcut(&mut self, path: &str, target: &str, args: &str, dir: &str, description: &str, icon: Option<(&str, i32)>) -> bool;
    /// DllRegisterServer / DllUnregisterServer of a DLL.
    fn self_register(&mut self, path: &str, register: bool) -> bool;
    /// Start a service (its arguments separated by commas), or stop it.
    fn control_service(&mut self, _name: &str, _args: &str, _start: bool) -> bool {
        false
    }
    /// Register (unregister) the type library in a file, as
    /// RegisterTypeLib does (its interfaces too). False if the host cannot:
    /// the TypeLib table's keys are written instead.
    fn register_type_lib(&mut self, _path: &str, _register: bool) -> bool {
        false
    }
}
