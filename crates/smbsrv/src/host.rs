//! What the server needs from the system it runs on.

use alloc::string::String;
use alloc::vec::Vec;

/// An NTSTATUS (`smb::status`).
pub type Status = u32;
pub type Result<T> = core::result::Result<T, Status>;

/// What a user may do with a share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    None,
    Read,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Disk,
    Printer,
}

#[derive(Clone, Debug)]
pub struct Share {
    pub name: String,
    pub kind: Kind,
    pub remark: String,
}

/// A file as its directory entry has it. Times are FILETIMEs in UTC, 0
/// when unknown; `attrs` are the DOS attribute bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub size: u64,
    pub alloc: u64,
    pub attrs: u32,
    pub created: u64,
    pub accessed: u64,
    pub written: u64,
    /// The same for the same file, different for others.
    pub id: u64,
    pub ea_size: u32,
}

impl Info {
    pub fn is_dir(&self) -> bool {
        self.attrs & 0x10 != 0
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub info: Info,
}

/// Which files an open takes (CREATE's CreateDisposition).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Supersede,
    Open,
    Create,
    OpenIf,
    Overwrite,
    OverwriteIf,
}

impl Disposition {
    /// It may make or empty a file.
    pub fn changes(self) -> bool {
        self != Disposition::Open
    }
}

/// An extended attribute: name, flags (0x80: critical), value.
pub type Ea = (String, u8, Vec<u8>);

pub struct Open<'a> {
    pub share: &'a str,
    /// Below the share's folder, `A\B` (checked: no `..`, no characters
    /// names cannot have); empty for the folder itself.
    pub path: &'a str,
    /// The data will be read, or written. Neither: only the directory
    /// entry is wanted, and sharing modes do not matter.
    pub read: bool,
    pub write: bool,
    pub share_read: bool,
    pub share_write: bool,
    pub disposition: Disposition,
    /// It must be a directory (or must not be one).
    pub dir: Option<bool>,
    /// Attributes and EAs for a new file.
    pub attrs: u32,
    pub eas: &'a [Ea],
}

pub struct Opened {
    /// The system's number for it.
    pub handle: u64,
    pub info: Info,
    /// FILE_SUPERSEDED 0, FILE_OPENED 1, FILE_CREATED 2, FILE_OVERWRITTEN 3.
    pub action: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Volume {
    pub label: String,
    pub serial: u32,
    /// Bytes.
    pub total: u64,
    pub free: u64,
    /// Bytes per allocation unit (a multiple of 512).
    pub unit: u32,
}

/// The new dates of a file (0: leave it) and attributes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Basic {
    pub attrs: Option<u32>,
    pub created: u64,
    pub accessed: u64,
    pub written: u64,
}

/// The system below one connection. Strings hold one OS/2 character
/// (code page 850) per `char`, as in the `smb` crate.
pub trait Host {
    /// The time as a FILETIME.
    fn now(&self) -> u64;
    fn random(&self, b: &mut [u8]);
    /// This machine's name and workgroup.
    fn name(&self) -> String;
    fn domain(&self) -> String;
    /// The same at every start.
    fn guid(&self) -> [u8; 16];

    /// The NT hash of a user's password ([`crate::password_hash`]); None
    /// for nobody's (or a disabled) account.
    fn password(&self, user: &str) -> Option<[u8; 16]>;
    /// A logon was refused: slow down whoever guesses passwords.
    fn refused(&self, _user: &str) {}
    /// A session began: `previous` is one of the same client's that a
    /// broken connection may have left (0: none).
    fn logged_on(&mut self, _id: u64, _user: &str, _workstation: &str, _previous: u64) {}
    fn logged_off(&mut self, _id: u64) {}

    fn shares(&self) -> Vec<Share>;
    fn access(&self, share: &str, user: &str) -> Access;
    /// A client connected to a share (refuse it when too many are), or
    /// let it go.
    fn connected(&mut self, _share: &str) -> Result<()> {
        Ok(())
    }
    fn disconnected(&mut self, _share: &str) {}

    fn open(&mut self, o: &Open) -> Result<Opened>;
    /// Open a print job on a printer share.
    fn print(&mut self, share: &str, user: &str) -> Result<u64>;
    fn close(&mut self, h: u64);
    fn read(&mut self, h: u64, at: u64, len: usize) -> Result<Vec<u8>>;
    fn write(&mut self, h: u64, at: u64, data: &[u8]) -> Result<()>;
    fn flush(&mut self, h: u64) -> Result<()>;
    fn info(&mut self, h: u64) -> Result<Info>;
    fn set_basic(&mut self, h: u64, b: &Basic) -> Result<()>;
    fn set_size(&mut self, h: u64, size: u64) -> Result<()>;
    /// Move an open file or directory to another path of its share.
    fn rename(&mut self, h: u64, to: &str, replace: bool) -> Result<()>;
    /// Delete it when it is closed, or not any more. Refused for
    /// read-only files and directories that are not empty.
    fn set_delete(&mut self, h: u64, delete: bool) -> Result<()>;
    /// What is in an open directory, without `.` and `..`.
    fn list(&mut self, h: u64) -> Result<Vec<Entry>>;
    fn volume(&mut self, share: &str) -> Result<Volume>;
    /// Lock or fail at once (LOCK_NOT_GRANTED).
    fn lock(&mut self, h: u64, at: u64, len: u64, shared: bool) -> Result<()>;
    fn unlock(&mut self, h: u64, at: u64, len: u64) -> Result<()>;
    /// Say when an open file's data, size or locks change other than by the
    /// handles leased with the same `id` (one of this connection's): false
    /// if that cannot be promised, or others have locks in it now.
    fn lease(&mut self, _h: u64, _id: u32) -> bool {
        false
    }
    /// The ids of leases whose files have changed since the last call. (Once
    /// for each is enough: such a lease is over.)
    fn changed(&mut self) -> Vec<u32> {
        Vec::new()
    }
    fn eas(&mut self, h: u64) -> Result<Vec<Ea>>;
    /// Set these; one without a value is deleted.
    fn set_eas(&mut self, h: u64, eas: &[Ea]) -> Result<()>;
}
