//! A [`Session`] whose work another process does (docs/LAN.md, "The client
//! in a process of its own"): [`Client`] is the session as the redirector
//! sees it, and packs every call into a request; [`Host`] is the other end,
//! which has the real session and unpacks it. How a request gets there is
//! [`Link`]'s business.
//!
//! What reads a server's messages is then all in the process. The client
//! trusts nothing it answers: an answer that does not decode, or says more
//! than was asked for, is a [`Error::Protocol`], which ends the session.
//!
//! The datagrams of name queries and discovery are read there too
//! ([`asks`]), without a session.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::discover::{self, Device, Found};
use crate::netbios::{self, NodeName};
use crate::*;

/// How a [`Client`] reaches its [`Host`].
pub trait Link: Send {
    /// Ask for `op`; the answer has at most `most` bytes. An error is the
    /// link's: the process has ended, or nobody waits for it any more.
    fn ask(&mut self, op: u32, input: Vec<u8>, most: usize) -> Result<Vec<u8>>;
    /// The server has sent something nobody has read.
    fn pending(&mut self) -> bool;
}

pub mod op {
    pub const CONNECT: u32 = 1;
    /// The client is gone: the session with it.
    pub const CLOSED: u32 = 2;
    pub const TREE_CONNECT: u32 = 3;
    pub const TREE_DISCONNECT: u32 = 4;
    pub const OPEN: u32 = 5;
    pub const CLOSE: u32 = 6;
    pub const READ: u32 = 7;
    pub const WRITE: u32 = 8;
    pub const FLUSH: u32 = 9;
    pub const LOCK: u32 = 10;
    pub const UNLOCK: u32 = 11;
    /// Read what has arrived; every answer has the leases that broke.
    pub const LISTEN: u32 = 12;
    pub const STAT: u32 = 13;
    pub const STAT_PATH: u32 = 14;
    pub const LIST: u32 = 15;
    pub const SET_BASIC: u32 = 16;
    pub const SET_BASIC_PATH: u32 = 17;
    pub const SET_SIZE: u32 = 18;
    pub const MKDIR: u32 = 19;
    pub const RMDIR: u32 = 20;
    pub const DELETE: u32 = 21;
    pub const RENAME: u32 = 22;
    pub const FS_SIZE: u32 = 23;
    pub const EAS: u32 = 24;
    pub const SET_EAS: u32 = 25;
    pub const SHARES: u32 = 26;
    pub const SERVERS: u32 = 27;
    pub const ECHO: u32 = 28;
    pub const LOGOFF: u32 = 29;
    // Without a session.
    pub const NAME_ANSWER: u32 = 40;
    pub const NODE_STATUS: u32 = 41;
    pub const MDNS_SERVERS: u32 = 42;
    pub const MDNS_ADDR: u32 = 43;
    pub const WSD_DEVICES: u32 = 44;
    pub const WSD_COMPUTER: u32 = 45;
}

/// The longest answer to what has no size of its own (a directory, a list).
const LONG: usize = 32 << 20;
/// Room for what comes with every answer.
const EXTRA: usize = 64 << 10;
/// Reads and writes are of this size at most, whatever the host says.
const MAX_IO: u32 = 8 << 20;

// ---- Packing ----

trait Put {
    fn put(&self, o: &mut Vec<u8>);
}

trait Get: Sized {
    fn get(i: &mut &[u8]) -> Option<Self>;
}

fn take<'a>(i: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = i.split_at_checked(n)?;
    *i = b;
    Some(a)
}

macro_rules! numbers {
    ($($t:ty)*) => {$(
        impl Put for $t {
            fn put(&self, o: &mut Vec<u8>) {
                o.extend_from_slice(&self.to_le_bytes());
            }
        }
        impl Get for $t {
            fn get(i: &mut &[u8]) -> Option<$t> {
                Some(<$t>::from_le_bytes(take(i, size_of::<$t>())?.try_into().ok()?))
            }
        }
    )*};
}
numbers!(u16 u32 u64);

impl Put for bool {
    fn put(&self, o: &mut Vec<u8>) {
        o.push(*self as u8);
    }
}
impl Get for bool {
    fn get(i: &mut &[u8]) -> Option<bool> {
        Some(take(i, 1)?[0] != 0)
    }
}

impl<const N: usize> Put for [u8; N] {
    fn put(&self, o: &mut Vec<u8>) {
        o.extend_from_slice(self);
    }
}
impl<const N: usize> Get for [u8; N] {
    fn get(i: &mut &[u8]) -> Option<[u8; N]> {
        take(i, N)?.try_into().ok()
    }
}

impl Put for [u8] {
    fn put(&self, o: &mut Vec<u8>) {
        (self.len() as u32).put(o);
        o.extend_from_slice(self);
    }
}
impl Put for Vec<u8> {
    fn put(&self, o: &mut Vec<u8>) {
        self[..].put(o);
    }
}
impl Get for Vec<u8> {
    fn get(i: &mut &[u8]) -> Option<Vec<u8>> {
        let n = u32::get(i)? as usize;
        Some(take(i, n)?.to_vec())
    }
}

impl Put for str {
    fn put(&self, o: &mut Vec<u8>) {
        self.as_bytes().put(o);
    }
}
impl Put for String {
    fn put(&self, o: &mut Vec<u8>) {
        self.as_bytes().put(o);
    }
}
impl Get for String {
    fn get(i: &mut &[u8]) -> Option<String> {
        String::from_utf8(Vec::get(i)?).ok()
    }
}

impl<T: Put> Put for Option<T> {
    fn put(&self, o: &mut Vec<u8>) {
        self.is_some().put(o);
        if let Some(v) = self {
            v.put(o);
        }
    }
}
impl<T: Get> Get for Option<T> {
    fn get(i: &mut &[u8]) -> Option<Option<T>> {
        Some(if bool::get(i)? { Some(T::get(i)?) } else { None })
    }
}

/// A list of anything but bytes.
struct List<T>(Vec<T>);

fn put_list<T: Put>(l: &[T], o: &mut Vec<u8>) {
    (l.len() as u32).put(o);
    l.iter().for_each(|x| x.put(o));
}
impl<T: Put> Put for List<T> {
    fn put(&self, o: &mut Vec<u8>) {
        put_list(&self.0, o);
    }
}
impl<T: Get> Get for List<T> {
    fn get(i: &mut &[u8]) -> Option<List<T>> {
        // (No room is made for a count that may be anything: every element
        // takes some of the answer.)
        let mut v = Vec::new();
        for _ in 0..u32::get(i)? {
            v.push(T::get(i)?);
        }
        Some(List(v))
    }
}

impl<T: Put + ?Sized> Put for &T {
    fn put(&self, o: &mut Vec<u8>) {
        (**self).put(o);
    }
}

impl Put for () {
    fn put(&self, _: &mut Vec<u8>) {}
}
impl Get for () {
    fn get(_: &mut &[u8]) -> Option<()> {
        Some(())
    }
}

macro_rules! tuples {
    ($(($($t:ident $n:tt),*))*) => {$(
        impl<$($t: Put),*> Put for ($($t,)*) {
            fn put(&self, o: &mut Vec<u8>) {
                $(self.$n.put(o);)*
            }
        }
        impl<$($t: Get),*> Get for ($($t,)*) {
            fn get(i: &mut &[u8]) -> Option<Self> {
                Some(($($t::get(i)?,)*))
            }
        }
    )*};
}
tuples!((A 0, B 1) (A 0, B 1, C 2) (A 0, B 1, C 2, D 3) (A 0, B 1, C 2, D 3, E 4));

macro_rules! packed {
    ($($t:ident { $($f:ident),* })*) => {$(
        impl Put for $t {
            fn put(&self, o: &mut Vec<u8>) {
                $(self.$f.put(o);)*
            }
        }
        impl Get for $t {
            fn get(i: &mut &[u8]) -> Option<$t> {
                Some($t { $($f: Get::get(i)?),* })
            }
        }
    )*};
}
packed! {
    FileAttrs { attr, size, alloc, created, accessed, written, changed, ea_size }
    DirEntry { name, attrs }
    SetBasic { created, accessed, written, attr }
    Opened { file, attrs, action, leased }
    Tree { id, kind }
    ShareInfo { name, typ, remark }
    FsSize { total_units, free_units, sectors_per_unit, bytes_per_sector }
    Credentials { user, password, domain, workstation }
    Options { server, netbios, calling, cred, smb2_only, smb1_only, client_guid, max_dialect, encrypt }
    Found { name, addr, workgroup, comment }
    Device { id, addr, port, path }
    OpenArgs { read, write, delete, disposition, directory, attr, share_read, share_write, lease }
}

macro_rules! choices {
    ($($t:ident { $($v:ident = $n:literal),* })*) => {$(
        impl Put for $t {
            fn put(&self, o: &mut Vec<u8>) {
                o.push(match self { $($t::$v => $n),* });
            }
        }
        impl Get for $t {
            fn get(i: &mut &[u8]) -> Option<$t> {
                match take(i, 1)?[0] { $($n => Some($t::$v),)* _ => None }
            }
        }
    )*};
}
choices! {
    Action { Opened = 0, Created = 1, Overwritten = 2 }
    ShareKind { Disk = 0, Pipe = 1, Print = 2 }
    Disposition { Open = 1, Create = 2, OpenIf = 3, Overwrite = 4, OverwriteIf = 5 }
}

impl Put for FileId {
    fn put(&self, o: &mut Vec<u8>) {
        self.0.put(o);
    }
}
impl Get for FileId {
    fn get(i: &mut &[u8]) -> Option<FileId> {
        Get::get(i).map(FileId)
    }
}

impl Put for Ea {
    fn put(&self, o: &mut Vec<u8>) {
        ([self.flags], &self.name, &self.value).put(o);
    }
}
impl Get for Ea {
    fn get(i: &mut &[u8]) -> Option<Ea> {
        let ([flags], name, value) = Get::get(i)?;
        Some(Ea { flags, name, value })
    }
}

impl Put for ServerInfo {
    fn put(&self, o: &mut Vec<u8>) {
        (&self.name, [self.version.0, self.version.1], self.typ, &self.comment).put(o);
    }
}
impl Get for ServerInfo {
    fn get(i: &mut &[u8]) -> Option<ServerInfo> {
        let (name, [a, b], typ, comment) = Get::get(i)?;
        Some(ServerInfo { name, version: (a, b), typ, comment })
    }
}

impl Put for NodeName {
    fn put(&self, o: &mut Vec<u8>) {
        (&self.name, [self.typ], self.group).put(o);
    }
}
impl Get for NodeName {
    fn get(i: &mut &[u8]) -> Option<NodeName> {
        let (name, [typ], group) = Get::get(i)?;
        Some(NodeName { name, typ, group })
    }
}

impl Put for Error {
    fn put(&self, o: &mut Vec<u8>) {
        let (kind, n) = match *self {
            Error::Io(n) => (0, n),
            Error::Closed => (1, 0),
            Error::Status(n) => (2, n),
            Error::Dos(class, code) => (3, (class as u32) << 16 | code as u32),
            // (What it says stays in the process.)
            Error::Protocol(_) => (4, 0),
            Error::NoDialect => (5, 0),
            Error::NetbiosRefused(n) => (6, n as u32),
        };
        ([kind], n).put(o);
    }
}
impl Get for Error {
    fn get(i: &mut &[u8]) -> Option<Error> {
        let ([kind], n): ([u8; 1], u32) = Get::get(i)?;
        Some(match kind {
            0 => Error::Io(n),
            1 => Error::Closed,
            2 => Error::Status(n),
            3 => Error::Dos((n >> 16) as u8, n as u16),
            4 => Error::Protocol("the server's answer"),
            5 => Error::NoDialect,
            6 => Error::NetbiosRefused(n as u8),
            _ => return None,
        })
    }
}

fn pack(v: impl Put) -> Vec<u8> {
    let mut o = Vec::new();
    v.put(&mut o);
    o
}

/// All of `b` as a `T`.
fn unpack<T: Get>(mut b: &[u8]) -> Option<T> {
    T::get(&mut b).filter(|_| b.is_empty())
}

// ---- The session as the redirector sees it ----

/// What a session says of itself once it is set up.
type About = (String, String, u32);

const DIALECTS: [&str; 6] = ["SMB 3.1.1", "SMB 3.0.2", "SMB 3.0", "SMB 2.1", "SMB 2.0.2", "NT LM 0.12"];

pub struct Client {
    link: Box<dyn Link>,
    dialect: &'static str,
    domain: String,
    max_io: u32,
    encrypted: bool,
    /// Leases that broke, not asked for yet.
    broken: Vec<[u8; 16]>,
}

/// [`crate::connect`] at the other end of `link`, over the connection it
/// has there.
pub fn connect(link: Box<dyn Link>, o: &Options) -> Result<Box<dyn Session>> {
    let mut c = Client { link, dialect: "SMB", domain: String::new(), max_io: 0, encrypted: false, broken: Vec::new() };
    let (dialect, domain, max_io): About = c.ask(op::CONNECT, o, EXTRA)?;
    c.dialect = DIALECTS.into_iter().find(|d| *d == dialect).unwrap_or("SMB");
    c.domain = domain;
    c.max_io = max_io.clamp(1024, MAX_IO);
    Ok(Box::new(c))
}

const BAD: Error = Error::Protocol("the process's answer");

impl Client {
    fn ask<T: Get>(&mut self, op: u32, args: impl Put, most: usize) -> Result<T> {
        let a = self.link.ask(op, pack(args), most)?;
        let n = self.tail(&a)?;
        unpack(&a[..n]).ok_or(BAD)
    }

    /// What comes with every answer, and how the call went: how much of `a`
    /// is the answer itself. (That comes first, so that a file's data need
    /// not be moved to get at it.)
    fn tail(&mut self, a: &[u8]) -> Result<usize> {
        let (rest, n) = a.split_last_chunk::<4>().ok_or(BAD)?;
        let at = rest.len().checked_sub(u32::from_le_bytes(*n) as usize).ok_or(BAD)?;
        let (encrypted, broken, e): (bool, List<[u8; 16]>, Option<Error>) = unpack(&rest[at..]).ok_or(BAD)?;
        self.encrypted = encrypted;
        self.broken.extend(broken.0);
        e.map_or(Ok(at), Err)
    }
}

impl Session for Client {
    fn dialect(&self) -> &'static str {
        self.dialect
    }
    fn server_domain(&self) -> String {
        self.domain.clone()
    }
    fn encrypted(&self) -> bool {
        self.encrypted
    }
    fn max_io(&self) -> u32 {
        self.max_io
    }
    fn tree_connect(&mut self, share: &str) -> Result<Tree> {
        self.ask(op::TREE_CONNECT, share, EXTRA)
    }
    fn tree_disconnect(&mut self, tid: u32) -> Result<()> {
        self.ask(op::TREE_DISCONNECT, tid, EXTRA)
    }
    fn open(&mut self, tid: u32, path: &str, a: &OpenArgs) -> Result<Opened> {
        self.ask(op::OPEN, (tid, path, a), EXTRA)
    }
    fn close(&mut self, tid: u32, f: FileId) -> Result<()> {
        self.ask(op::CLOSE, (tid, f), EXTRA)
    }
    fn read(&mut self, tid: u32, f: FileId, off: u64, len: u32) -> Result<Vec<u8>> {
        let mut a = self.link.ask(op::READ, pack((tid, f, off, len)), len as usize + EXTRA)?;
        let n = self.tail(&a)?;
        if n > len as usize {
            return Err(BAD);
        }
        a.truncate(n);
        Ok(a)
    }
    fn write(&mut self, tid: u32, f: FileId, off: u64, data: &[u8]) -> Result<u32> {
        let mut q = Vec::with_capacity(data.len() + 64);
        (tid, f, off).put(&mut q);
        q.extend_from_slice(data);
        let a = self.link.ask(op::WRITE, q, EXTRA)?;
        let n = self.tail(&a)?;
        unpack(&a[..n]).filter(|&n: &u32| n as usize <= data.len()).ok_or(BAD)
    }
    fn flush(&mut self, tid: u32, f: FileId) -> Result<()> {
        self.ask(op::FLUSH, (tid, f), EXTRA)
    }
    fn lock(&mut self, tid: u32, f: FileId, off: u64, len: u64, shared: bool) -> Result<()> {
        self.ask(op::LOCK, (tid, f, off, len, shared), EXTRA)
    }
    fn unlock(&mut self, tid: u32, f: FileId, off: u64, len: u64) -> Result<()> {
        self.ask(op::UNLOCK, (tid, f, off, len), EXTRA)
    }
    fn broken_leases(&mut self) -> Result<Vec<[u8; 16]>> {
        if self.link.pending() {
            self.ask::<()>(op::LISTEN, (), EXTRA)?;
        }
        Ok(core::mem::take(&mut self.broken))
    }
    fn stat(&mut self, tid: u32, f: FileId) -> Result<FileAttrs> {
        self.ask(op::STAT, (tid, f), EXTRA)
    }
    fn stat_path(&mut self, tid: u32, path: &str) -> Result<FileAttrs> {
        self.ask(op::STAT_PATH, (tid, path), EXTRA)
    }
    fn list(&mut self, tid: u32, dir: &str, pattern: &str) -> Result<Vec<DirEntry>> {
        self.ask(op::LIST, (tid, dir, pattern), LONG).map(|l: List<_>| l.0)
    }
    fn set_basic(&mut self, tid: u32, f: FileId, b: &SetBasic) -> Result<()> {
        self.ask(op::SET_BASIC, (tid, f, b), EXTRA)
    }
    fn set_basic_path(&mut self, tid: u32, path: &str, b: &SetBasic) -> Result<()> {
        self.ask(op::SET_BASIC_PATH, (tid, path, b), EXTRA)
    }
    fn set_size(&mut self, tid: u32, f: FileId, size: u64) -> Result<()> {
        self.ask(op::SET_SIZE, (tid, f, size), EXTRA)
    }
    fn mkdir(&mut self, tid: u32, path: &str) -> Result<()> {
        self.ask(op::MKDIR, (tid, path), EXTRA)
    }
    fn rmdir(&mut self, tid: u32, path: &str) -> Result<()> {
        self.ask(op::RMDIR, (tid, path), EXTRA)
    }
    fn delete(&mut self, tid: u32, path: &str) -> Result<()> {
        self.ask(op::DELETE, (tid, path), EXTRA)
    }
    fn rename(&mut self, tid: u32, from: &str, to: &str) -> Result<()> {
        self.ask(op::RENAME, (tid, from, to), EXTRA)
    }
    fn fs_size(&mut self, tid: u32) -> Result<FsSize> {
        self.ask(op::FS_SIZE, tid, EXTRA)
    }
    fn eas(&mut self, tid: u32, path: &str) -> Result<Vec<Ea>> {
        self.ask(op::EAS, (tid, path), LONG).map(|l: List<_>| l.0)
    }
    fn set_eas(&mut self, tid: u32, path: &str, eas: &[Ea]) -> Result<()> {
        let mut q = pack((tid, path));
        put_list(eas, &mut q);
        self.ask(op::SET_EAS, Raw(&q), EXTRA)
    }
    fn shares(&mut self) -> Result<Vec<ShareInfo>> {
        self.ask(op::SHARES, (), LONG).map(|l: List<_>| l.0)
    }
    fn servers(&mut self, domain: Option<&str>, typ: u32) -> Result<Vec<ServerInfo>> {
        self.ask(op::SERVERS, (domain, typ), LONG).map(|l: List<_>| l.0)
    }
    fn echo(&mut self) -> Result<()> {
        self.ask(op::ECHO, (), EXTRA)
    }
    fn logoff(&mut self) -> Result<()> {
        self.ask(op::LOGOFF, (), EXTRA)
    }
}

/// Packed already.
struct Raw<'a>(&'a [u8]);
impl Put for Raw<'_> {
    fn put(&self, o: &mut Vec<u8>) {
        o.extend_from_slice(self.0);
    }
}

// ---- The process's end ----

/// A session at the process's end.
#[derive(Default)]
pub struct Host(Option<Box<dyn Session>>);

impl Host {
    /// Do what the client asks. `wire` gives the connection to a server
    /// that is to be logged on to, and the time and random numbers.
    pub fn answer(&mut self, op: u32, input: &[u8], wire: impl FnOnce() -> (Box<dyn Transport + Send>, Box<dyn Env + Send>), out: &mut Vec<u8>) {
        out.clear();
        let r = match op {
            op::CONNECT => unpack::<Options>(input).ok_or(BAD).and_then(|o| {
                let (t, env) = wire();
                let s = crate::connect(t, env, &o)?;
                (s.dialect(), s.server_domain(), s.max_io()).put(out);
                self.0 = Some(s);
                Ok(())
            }),
            _ => match &mut self.0 {
                Some(s) => run(&mut **s, op, input, out),
                None => Err(Error::Closed),
            },
        };
        // What the server has said meanwhile.
        let broken = match self.0.as_mut().map(|s| s.broken_leases()) {
            Some(Ok(v)) => v,
            Some(Err(_)) => {
                // (The client hears of it with its next call.)
                self.0 = None;
                Vec::new()
            }
            None => Vec::new(),
        };
        let encrypted = self.0.as_ref().is_some_and(|s| s.encrypted());
        if r.is_err() {
            out.clear();
        }
        let at = out.len();
        (encrypted, List(broken), r.as_ref().err()).put(out);
        ((out.len() - at) as u32).put(out);
    }
}

fn run(s: &mut dyn Session, op: u32, mut input: &[u8], out: &mut Vec<u8>) -> Result<()> {
    fn args<T: Get>(b: &[u8]) -> Result<T> {
        unpack(b).ok_or(BAD)
    }
    let i = input;
    match op {
        op::TREE_CONNECT => s.tree_connect(&args::<String>(i)?)?.put(out),
        op::TREE_DISCONNECT => s.tree_disconnect(args(i)?)?,
        op::OPEN => {
            let (t, p, a): (u32, String, OpenArgs) = args(i)?;
            s.open(t, &p, &a)?.put(out);
        }
        op::CLOSE => {
            let (t, f) = args(i)?;
            s.close(t, f)?;
        }
        op::READ => {
            let (t, f, off, len) = args(i)?;
            // (With what [`Host::answer`] puts behind it.)
            out.reserve_exact((len as usize).min(s.max_io() as usize) + 256);
            s.read_to(t, f, off, len, out)?;
        }
        op::WRITE => {
            let (t, f, off) = Get::get(&mut input).ok_or(BAD)?;
            s.write(t, f, off, input)?.put(out);
        }
        op::FLUSH => {
            let (t, f) = args(i)?;
            s.flush(t, f)?;
        }
        op::LOCK => {
            let (t, f, off, len, shared) = args(i)?;
            s.lock(t, f, off, len, shared)?;
        }
        op::UNLOCK => {
            let (t, f, off, len) = args(i)?;
            s.unlock(t, f, off, len)?;
        }
        // (`answer` listens after every call.)
        op::LISTEN => {}
        op::STAT => {
            let (t, f) = args(i)?;
            s.stat(t, f)?.put(out);
        }
        op::STAT_PATH => {
            let (t, p): (u32, String) = args(i)?;
            s.stat_path(t, &p)?.put(out);
        }
        op::LIST => {
            let (t, d, p): (u32, String, String) = args(i)?;
            put_list(&s.list(t, &d, &p)?, out);
        }
        op::SET_BASIC => {
            let (t, f, b): (_, _, SetBasic) = args(i)?;
            s.set_basic(t, f, &b)?;
        }
        op::SET_BASIC_PATH => {
            let (t, p, b): (u32, String, SetBasic) = args(i)?;
            s.set_basic_path(t, &p, &b)?;
        }
        op::SET_SIZE => {
            let (t, f, n) = args(i)?;
            s.set_size(t, f, n)?;
        }
        op::MKDIR | op::RMDIR | op::DELETE => {
            let (t, p): (u32, String) = args(i)?;
            match op {
                op::MKDIR => s.mkdir(t, &p)?,
                op::RMDIR => s.rmdir(t, &p)?,
                _ => s.delete(t, &p)?,
            }
        }
        op::RENAME => {
            let (t, a, b): (u32, String, String) = args(i)?;
            s.rename(t, &a, &b)?;
        }
        op::FS_SIZE => s.fs_size(args(i)?)?.put(out),
        op::EAS => {
            let (t, p): (u32, String) = args(i)?;
            put_list(&s.eas(t, &p)?, out);
        }
        op::SET_EAS => {
            let (t, p, l): (u32, String, List<Ea>) = args(i)?;
            s.set_eas(t, &p, &l.0)?;
        }
        op::SHARES => put_list(&s.shares()?, out),
        op::SERVERS => {
            let (d, typ): (Option<String>, u32) = args(i)?;
            put_list(&s.servers(d.as_deref(), typ)?, out);
        }
        op::ECHO => s.echo()?,
        op::LOGOFF => s.logoff()?,
        _ => return Err(BAD),
    }
    Ok(())
}

/// Answer a request without a session ([`asks`]); None: not one.
pub fn read_datagram(op: u32, i: &[u8]) -> Option<Vec<u8>> {
    Some(match op {
        op::NAME_ANSWER => {
            let (p, id): (Vec<u8>, u16) = unpack(i)?;
            pack(netbios::parse_query_response(&p, id).map(List))
        }
        op::NODE_STATUS => {
            let (p, id): (Vec<u8>, u16) = unpack(i)?;
            pack(netbios::parse_node_status(&p, id).map(List))
        }
        op::MDNS_SERVERS => {
            let (p, id, from): (Vec<u8>, u16, [u8; 4]) = unpack(i)?;
            pack(List(discover::mdns_servers(&p, id, from)))
        }
        op::MDNS_ADDR => {
            let (p, id, host): (Vec<u8>, u16, String) = unpack(i)?;
            pack(discover::mdns_addr(&p, id, &host))
        }
        op::WSD_DEVICES => {
            let (p, messages, from): (Vec<u8>, List<String>, [u8; 4]) = unpack(i)?;
            pack(List(discover::wsd_devices(&String::from_utf8_lossy(&p), &messages.0, from)))
        }
        op::WSD_COMPUTER => {
            let (p, from): (Vec<u8>, [u8; 4]) = unpack(i)?;
            pack(discover::wsd_computer(&p, from))
        }
        _ => return None,
    })
}

/// The readers of datagrams, done at the other end. `ask` is given the
/// request and the size of its answer; without an answer there was nothing
/// in the datagram.
pub mod asks {
    use super::*;

    pub type Ask<'a> = &'a dyn Fn(u32, &[u8], usize) -> Option<Vec<u8>>;

    fn ask<T: Get>(a: Ask, op: u32, args: impl Put) -> Option<T> {
        unpack(&a(op, &pack(args), EXTRA)?)
    }

    pub fn name_answer(a: Ask, p: &[u8], id: u16) -> Option<Vec<[u8; 4]>> {
        ask::<Option<List<_>>>(a, op::NAME_ANSWER, (p, id))?.map(|l| l.0)
    }
    pub fn node_status(a: Ask, p: &[u8], id: u16) -> Option<Vec<NodeName>> {
        ask::<Option<List<_>>>(a, op::NODE_STATUS, (p, id))?.map(|l| l.0)
    }
    pub fn mdns_servers(a: Ask, p: &[u8], id: u16, from: [u8; 4]) -> Vec<Found> {
        ask::<List<_>>(a, op::MDNS_SERVERS, (p, id, from)).map_or(Vec::new(), |l| l.0)
    }
    pub fn mdns_addr(a: Ask, p: &[u8], id: u16, host: &str) -> Option<[u8; 4]> {
        ask::<Option<_>>(a, op::MDNS_ADDR, (p, id, host))?
    }
    pub fn wsd_devices(a: Ask, p: &[u8], messages: &[String], from: [u8; 4]) -> Vec<Device> {
        let mut q = pack(p);
        put_list(messages, &mut q);
        from.put(&mut q);
        ask::<List<_>>(a, op::WSD_DEVICES, Raw(&q)).map_or(Vec::new(), |l| l.0)
    }
    pub fn wsd_computer(a: Ask, p: &[u8], from: [u8; 4]) -> Option<Found> {
        ask::<Option<_>>(a, op::WSD_COMPUTER, (p, from))?
    }
}

// ---- The kernel's calls ----

/// RS2API ordinals SMBHOST.EXE uses (kernel/src/fs/redirproc.rs). They
/// serve no other process.
pub mod ord {
    /// `(id, answer, len, request, buf, cap)`: give the answer to request
    /// `id` (0: none), then wait for the next: `[id, session, op, bytes of
    /// its data in buf]`. [`MORE_DATA`]: `buf` is too small for it.
    pub const SERVE: u16 = 850;
    /// `(session, buf, cap, got: *u32, all)`: from the session's server;
    /// `all`: `cap` bytes, or it has closed the connection.
    pub const RECV: u16 = 851;
    /// `(session, data, len, data2, len2)`
    pub const SEND: u16 = 852;
    /// `(session)`: 1 if something can be received without waiting.
    pub const PENDING: u16 = 853;
    /// `(out)`: the time (a FILETIME), then [`RANDOM`] random bytes.
    pub const ENV: u16 = 854;
    /// `(text, len)`: the process has panicked, and ends.
    pub const PANIC: u16 = 855;
    pub const LAST: u16 = PANIC;

    pub const MORE_DATA: u32 = 234;
    pub const RANDOM: usize = 64;
}
