//! An SMB2/SMB3 server (MS-SMB2: 2.0.2, 2.1, 3.0, 3.0.2, 3.1.1) without
//! an operating system: frames go into a [`Conn`] and answers come out;
//! files, accounts and shares are a [`Host`]'s. rs2's SMBSRV.EXE
//! (`userland/lanreq`) runs it over OS/2's file calls, the tests over
//! std's.
//!
//! Left out: SMB1 (only its negotiate message, which older clients start
//! with), Kerberos, oplocks, leases to write or to keep files open (those
//! to read are granted, so clients cache what they read), durable handles,
//! multichannel, change notification.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod auth;
pub mod config;
mod host;
mod info;
mod pipe;

pub use auth::password_hash;
pub use host::*;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use smb::secure::{self, Preauth, Sealer, Signer};
use smb::status::*;
use smb::wire::{slice, u16_at, u32_at, u64_at, upper, Buf};

use auth::{Logon, Us};
use pipe::{About, Pipe};

const NEGOTIATE: u16 = 0;
const SESSION_SETUP: u16 = 1;
const LOGOFF: u16 = 2;
const TREE_CONNECT: u16 = 3;
const TREE_DISCONNECT: u16 = 4;
const CREATE: u16 = 5;
const CLOSE: u16 = 6;
const FLUSH: u16 = 7;
const READ: u16 = 8;
const WRITE: u16 = 9;
const LOCK: u16 = 10;
const IOCTL: u16 = 11;
const CANCEL: u16 = 12;
const ECHO: u16 = 13;
const QUERY_DIRECTORY: u16 = 14;
const QUERY_INFO: u16 = 16;
const SET_INFO: u16 = 17;

const OPLOCK_BREAK: u16 = 18;

const FLAG_RESPONSE: u32 = 1;
const FLAG_ASYNC: u32 = 2;
const FLAG_RELATED: u32 = 4;
const FLAG_SIGNED: u32 = 8;

const INVALID_DEVICE_REQUEST: u32 = 0xC000_0010;
const FS_DRIVER_REQUIRED: u32 = 0xC000_019C;
const INFO_LENGTH_MISMATCH: u32 = 0xC000_0004;
const INVALID_INFO_CLASS: u32 = 0xC000_0003;
const RANGE_NOT_LOCKED: u32 = 0xC000_007E;
const TOO_MANY_OPENED_FILES: u32 = 0xC000_011F;

const CAP_LEASING: u32 = 2;
const CAP_LARGE_MTU: u32 = 4;
const OPLOCK_LEASE: u8 = 0xff;
const LEASE_READ: u32 = 1;
const CAP_ENCRYPTION: u32 = 0x40;

/// Largest read, write or transaction.
const MAX_IO: u32 = 1 << 20;
const MAX_IO_20: u32 = 64 << 10;
/// Most credits a client may hold.
const MAX_CREDITS: u32 = 512;
const MAX_SESSIONS: usize = 64;
const MAX_TREES: usize = 256;
const MAX_OPENS: usize = 4096;

// Access rights.
const READ_DATA: u32 = 1;
const WRITE_DATA: u32 = 2;
const APPEND_DATA: u32 = 4;
const WRITE_EA: u32 = 0x10;
const EXECUTE: u32 = 0x20;
const WRITE_ATTRIBUTES: u32 = 0x100;
const DELETE: u32 = 0x1_0000;
const WRITE_DAC: u32 = 0x4_0000;
const WRITE_OWNER: u32 = 0x8_0000;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const ACCESS_READ: u32 = 0x0012_00a9;
const ACCESS_FULL: u32 = 0x001f_01ff;
/// Rights that change something (0x40: delete a directory's children).
const CHANGES: u32 = WRITE_DATA | APPEND_DATA | WRITE_EA | 0x40 | WRITE_ATTRIBUTES | DELETE | WRITE_DAC | WRITE_OWNER;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Only clients that sign (or encrypt) every message.
    pub require_signing: bool,
    /// Only encrypted sessions (so only SMB 3).
    pub require_encryption: bool,
    pub min_dialect: u16,
    pub max_dialect: u16,
    /// Unknown users, and clients that give none, are guests.
    pub guest: bool,
    /// Clients may keep what they read (SMB 2.1 and later).
    pub leases: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options { require_signing: false, require_encryption: false, min_dialect: 0x0202, max_dialect: 0x0311, guest: false, leases: true }
    }
}

/// The connection is to be closed: the client does not speak the protocol.
#[derive(Debug)]
pub struct Broken;

struct User {
    name: String,
    guest: bool,
    signer: Option<Signer>,
    sealer: Option<Sealer>,
    /// Everything must come and go encrypted.
    sealed: bool,
    must_sign: bool,
}

struct Session {
    logon: Option<Logon>,
    pre: Preauth,
    user: Option<User>,
}

struct Tree {
    session: u64,
    /// None: IPC$.
    share: Option<Share>,
    access: Access,
}

enum What {
    File,
    Dir(Option<Search>),
    Pipe(Pipe),
    Print,
}

struct Search {
    pattern: String,
    entries: Vec<Entry>,
    at: usize,
}

struct OpenFile {
    session: u64,
    tree: u32,
    handle: u64,
    granted: u32,
    path: String,
    what: What,
    /// The key it was opened with, whether the lease was given or not.
    lease: Option<[u8; 16]>,
}

/// A client may keep what it reads of a file, until a lease break. The
/// lease is that of all files open with its key, from the first to the last:
/// also of those that were open before it was given (again).
struct Lease {
    /// The host's number for it; 0: not given, or taken back.
    id: u32,
    /// Its file, `SHARE\path`.
    file: String,
    /// Asked for with version 2 of the context, which counts changes.
    v2: bool,
    epoch: u16,
}

/// A lock waited for.
struct Waiting {
    message: u64,
    id: u64,
    session: u64,
    file: u64,
    /// Offset, length, shared.
    range: (u64, u64, bool),
    signed: bool,
    sealed: bool,
}

/// One client's connection.
pub struct Conn<H: Host> {
    pub host: H,
    opt: Options,
    /// 0: not negotiated; 0x02ff: an SMB1 negotiate was answered.
    dialect: u16,
    cipher: u16,
    /// For FSCTL_VALIDATE_NEGOTIATE_INFO.
    client: (u32, [u8; 16], u16),
    caps: u32,
    pre: Preauth,
    sessions: BTreeMap<u64, Session>,
    trees: BTreeMap<u32, Tree>,
    files: BTreeMap<u64, OpenFile>,
    waiting: Vec<Waiting>,
    /// By the client's key.
    leases: BTreeMap<[u8; 16], Lease>,
    next_lease: u32,
    /// Leases to take back for another reason than the host's.
    over: Vec<[u8; 16]>,
    next_id: u64,
    /// Credits the client holds.
    credits: u32,
}

/// A request: `m` starts at its header.
struct Req<'a> {
    m: &'a [u8],
    b: &'a [u8],
    cmd: u16,
    session: u64,
    tree: u32,
    related: bool,
    sealed: bool,
}

/// What related requests of a compound take from the one before.
#[derive(Default)]
struct Chain {
    session: u64,
    tree: u32,
    file: Option<u64>,
    status: u32,
}

struct Reply {
    status: u32,
    body: Vec<u8>,
}

type Done = core::result::Result<Reply, u32>;

fn ok(b: Buf) -> Done {
    Ok(Reply { status: SUCCESS, body: b.0 })
}

fn error_body(data: &[u8]) -> Vec<u8> {
    let mut b = Buf::new();
    b.u16(9).u16(0).u32(data.len() as u32).bytes(data);
    if data.is_empty() {
        b.u8(0);
    }
    b.0
}

/// A file or share name from the wire. None: it has characters OS/2
/// cannot write.
fn name_of(b: &[u8]) -> Option<String> {
    let mut s = String::new();
    for c in b.chunks_exact(2) {
        let u = u16::from_le_bytes([c[0], c[1]]);
        let o = smb::wire::unicode_to_cp(u);
        if u == 0 || (o == b'_' && u != '_' as u16) {
            return None;
        }
        s.push(o as char);
    }
    Some(s)
}

/// A path below a share, checked: nothing in it leads out of the share's
/// folder or to anything but files.
fn path_of(b: &[u8]) -> Result<String> {
    let p = name_of(b).ok_or(OBJECT_NAME_INVALID)?;
    let p = p.trim_start_matches('\\').trim_end_matches('\\');
    if p.is_empty() {
        return Ok(String::new());
    }
    if p.len() > 1000 {
        return Err(OBJECT_NAME_INVALID);
    }
    for part in p.split('\\') {
        let bad = |c: char| (c as u32) < 0x20 || matches!(c, '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
        // Trailing dots and spaces: OS/2 drops them, so `.. ` is `..`.
        if part.is_empty() || part.contains(bad) || part.ends_with(['.', ' ']) {
            return Err(OBJECT_NAME_INVALID);
        }
    }
    Ok(p.into())
}

/// The 4-byte length in front of a message on TCP.
pub fn frame(m: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(m.len() + 4);
    v.extend_from_slice(&(m.len() as u32).to_be_bytes());
    v.extend_from_slice(m);
    v
}

impl<H: Host> Conn<H> {
    pub fn new(host: H, opt: Options) -> Conn<H> {
        let mut r = [0u8; 8];
        host.random(&mut r);
        Conn {
            host,
            opt,
            dialect: 0,
            cipher: 0,
            client: (0, [0; 16], 0),
            caps: 0,
            pre: Preauth::new(),
            sessions: BTreeMap::new(),
            trees: BTreeMap::new(),
            files: BTreeMap::new(),
            waiting: Vec::new(),
            leases: BTreeMap::new(),
            next_lease: 0,
            over: Vec::new(),
            next_id: u64::from_le_bytes(r) >> 8 | 1,
            credits: 1,
        }
    }

    /// The longest message to accept now: strangers get no memory.
    pub fn max_frame(&self) -> usize {
        if self.sessions.values().any(|s| s.user.is_some()) { MAX_IO as usize + 64 * 1024 } else { 64 * 1024 }
    }

    /// Something waits for its time: call [`Conn::poll`] now and then.
    pub fn waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// A message (without its length) from the client: what to send back,
    /// each in a frame of its own.
    pub fn input(&mut self, mut m: Vec<u8>) -> core::result::Result<Vec<Vec<u8>>, Broken> {
        // Sessions logged off, whose last answer is gone.
        self.sessions.retain(|_, s| s.user.as_ref().is_none_or(|u| !u.name.is_empty()));
        if m.starts_with(b"\xffSMB") {
            return self.smb1(&m);
        }
        let sealed = match secure::sealed_session(&m) {
            None => None,
            Some(id) => {
                let s = self.sessions.get(&id).and_then(|s| s.user.as_ref()).and_then(|u| u.sealer.as_ref()).ok_or(Broken)?;
                m = s.open(m).ok_or(Broken)?;
                Some(id)
            }
        };
        let (mut out, mut extra) = (Vec::<Vec<u8>>::new(), Vec::new());
        let mut chain = Chain::default();
        let mut at = 0;
        loop {
            let h = m.get(at..).filter(|h| h.len() >= 64 && h.starts_with(b"\xfeSMB") && u16_at(h, 4) == 64).ok_or(Broken)?;
            let next = u32_at(h, 20) as usize;
            let one = if next == 0 { h } else { h.get(..next).filter(|_| next >= 64 && next % 8 == 0).ok_or(Broken)? };
            self.message(one, &mut chain, sealed, &mut out, &mut extra)?;
            if next == 0 {
                break;
            }
            at += next;
        }
        // A compound's answers go in one message.
        let n = out.len();
        let mut all = Vec::new();
        for (i, mut r) in out.into_iter().enumerate() {
            if i + 1 < n {
                r.resize(r.len().next_multiple_of(8), 0);
                let l = r.len() as u32;
                r[20..24].copy_from_slice(&l.to_le_bytes());
            }
            self.sign(&mut r, sealed.is_some());
            let (cmd, status, id) = (u16_at(&r, 12), u32_at(&r, 8), u64_at(&r, 40));
            match cmd {
                NEGOTIATE => self.pre.add(&r),
                SESSION_SETUP if status == MORE_PROCESSING_REQUIRED => {
                    if let Some(s) = self.sessions.get_mut(&id) {
                        s.pre.add(&r);
                    }
                }
                _ => {}
            }
            all.extend_from_slice(&r);
        }
        let mut v = Vec::new();
        for r in extra.into_iter().chain((!all.is_empty()).then_some(all)) {
            v.push(self.seal(r, sealed));
        }
        Ok(v)
    }

    fn seal(&mut self, m: Vec<u8>, session: Option<u64>) -> Vec<u8> {
        let s = session.and_then(|id| self.sessions.get_mut(&id)).and_then(|s| s.user.as_mut()).and_then(|u| u.sealer.as_mut());
        match s {
            Some(s) => s.seal(&m),
            None => m,
        }
    }

    /// Sign an answer whose header says so.
    fn sign(&self, r: &mut [u8], sealed: bool) {
        if sealed || u32_at(r, 16) & FLAG_SIGNED == 0 {
            return;
        }
        let signer = self.sessions.get(&u64_at(r, 40)).and_then(|s| s.user.as_ref()).and_then(|u| u.signer.as_ref());
        match signer {
            Some(s) => s.sign(r),
            None => r[16] &= !(FLAG_SIGNED as u8),
        }
    }

    /// The header of an answer to `h`.
    fn header(h: &[u8], status: u32, credits: u16, flags: u32) -> Buf {
        let mut b = Buf::new();
        b.bytes(b"\xfeSMB").u16(64).u16(u16_at(h, 6)).u32(status).u16(u16_at(h, 12)).u16(credits);
        b.u32(flags | FLAG_RESPONSE).u32(0).u64(u64_at(h, 24)).u32(0xfeff).u32(u32_at(h, 36)).u64(u64_at(h, 40)).zeros(16);
        b
    }

    fn message(&mut self, m: &[u8], chain: &mut Chain, sealed: Option<u64>, out: &mut Vec<Vec<u8>>, extra: &mut Vec<Vec<u8>>) -> core::result::Result<(), Broken> {
        let cmd = u16_at(m, 12);
        let flags = u32_at(m, 16);
        if flags & FLAG_RESPONSE != 0 || (cmd != NEGOTIATE && matches!(self.dialect, 0 | 0x02ff)) {
            return Err(Broken);
        }
        let related = flags & FLAG_RELATED != 0;
        let (session, tree) = if related { (chain.session, chain.tree) } else { (u64_at(m, 40), u32_at(m, 36)) };
        if cmd == CANCEL {
            let (id, message) = (u64_at(m, 32), u64_at(m, 24));
            let i = self.waiting.iter().position(|w| w.session == session && if flags & FLAG_ASYNC != 0 { w.id == id } else { w.message == message });
            if let Some(i) = i {
                let w = self.waiting.remove(i);
                extra.push(self.late(&w, CANCELLED));
            }
            return Ok(());
        }
        let r = Req { m, b: &m[64..], cmd, session, tree, related, sealed: sealed.is_some() };
        let mut wait = None;
        let done = match self.check(&r, sealed) {
            // Nothing before it that it could be related to.
            _ if related && out.is_empty() => Err(INVALID_PARAMETER),
            Err(e) => Err(e),
            // What the one before failed with fails those that need it.
            Ok(()) if related && chain.status != SUCCESS && chain.status & 0xC000_0000 == 0xC000_0000 => Err(chain.status),
            Ok(()) => self.command(&r, chain, &mut wait)?,
        };
        let (status, body) = match done {
            Ok(r) => (r.status, r.body),
            Err(e) => (e, error_body(&[])),
        };
        chain.status = status;
        let used = (u16_at(m, 6) as u32).max(1);
        self.credits = self.credits.saturating_sub(used);
        let grant = (u16_at(m, 14) as u32).max(1).min((MAX_CREDITS - self.credits.min(MAX_CREDITS)).max(1));
        self.credits += grant;
        let user = self.sessions.get(&chain.session).and_then(|s| s.user.as_ref());
        // The last message of a logon proves the server knows the key.
        let sign = flags & FLAG_SIGNED != 0 || user.is_some_and(|u| u.must_sign || cmd == SESSION_SETUP && status == SUCCESS);
        let mut b = Self::header(m, status, grant as u16, if sign { FLAG_SIGNED } else { 0 } | flags & FLAG_RELATED);
        b.put_u32(36, chain.tree);
        b.0[40..48].copy_from_slice(&chain.session.to_le_bytes());
        if let Some(mut w) = wait {
            // The interim answer: asynchronous from here on.
            w.signed = sign;
            b.0[16] |= FLAG_ASYNC as u8;
            b.0[32..40].copy_from_slice(&w.id.to_le_bytes());
            self.waiting.push(w);
        }
        b.bytes(&body);
        out.push(b.0);
        Ok(())
    }

    /// The final answer to a request that waited.
    fn late(&mut self, w: &Waiting, status: u32) -> Vec<u8> {
        let mut b = Buf::new();
        b.bytes(b"\xfeSMB").u16(64).u16(0).u32(status).u16(LOCK).u16(0);
        b.u32(FLAG_RESPONSE | FLAG_ASYNC | if w.signed { FLAG_SIGNED } else { 0 }).u32(0).u64(w.message).u64(w.id).u64(w.session).zeros(16);
        if status == SUCCESS {
            b.u16(4).u16(0);
        } else {
            b.bytes(&error_body(&[]));
        }
        self.sign(&mut b.0, w.sealed);
        b.0
    }

    /// Look again at what waits.
    pub fn poll(&mut self) -> Vec<Vec<u8>> {
        let mut v = Vec::new();
        for w in core::mem::take(&mut self.waiting) {
            let Some(f) = self.files.get(&w.file) else {
                let m = self.late(&w, RANGE_NOT_LOCKED);
                v.push(self.seal(m, w.sealed.then_some(w.session)));
                continue;
            };
            let (at, len, shared) = w.range;
            match self.host.lock(f.handle, at, len, shared) {
                Err(LOCK_NOT_GRANTED | FILE_LOCK_CONFLICT) => self.waiting.push(w),
                r => {
                    let m = self.late(&w, r.err().unwrap_or(SUCCESS));
                    v.push(self.seal(m, w.sealed.then_some(w.session)));
                }
            }
        }
        v
    }

    /// The leases to take back, as messages to send. Call it after the
    /// answers of [`Conn::input`] are on their way (one may have granted the
    /// lease), and when [`Host::changed`] has something to say.
    pub fn breaks(&mut self) -> Vec<Vec<u8>> {
        let changed = self.host.changed();
        let mut keys = core::mem::take(&mut self.over);
        keys.extend(self.leases.iter().filter(|l| l.1.id != 0 && changed.contains(&l.1.id)).map(|l| *l.0));
        let mut v = Vec::new();
        for key in keys {
            let Some(l) = self.leases.get_mut(&key).filter(|l| l.id != 0) else { continue };
            l.id = 0;
            l.epoch = l.epoch.wrapping_add(1);
            // Of no session, so neither signed nor encrypted. A lease to
            // read is just over: nothing is to be answered.
            let mut b = Buf::new();
            b.bytes(b"\xfeSMB").u16(64).u16(0).u32(0).u16(OPLOCK_BREAK).u16(0).u32(FLAG_RESPONSE).u32(0).u64(u64::MAX).u32(0).u32(0).u64(0).zeros(16);
            b.u16(44).u16(if l.v2 { l.epoch } else { 0 }).u32(0).bytes(&key).u32(LEASE_READ).u32(0).zeros(12);
            v.push(b.0);
        }
        v
    }

    /// A lease on the file just opened, if `ctx` (RqLs) asks for one that
    /// includes reading: the key, and what to answer if it is given.
    fn lease(&mut self, ctx: &[u8], handle: u64, file: String) -> (Option<[u8; 16]>, Option<Vec<u8>>) {
        if self.caps & CAP_LEASING == 0 || ctx.len() < 32 || u32_at(ctx, 16) & LEASE_READ == 0 {
            return (None, None);
        }
        let Ok(key) = <[u8; 16]>::try_from(slice(ctx, 0, 16)) else { return (None, None) };
        let v2 = self.dialect >= 0x0300 && ctx.len() >= 52;
        // A key is for one file.
        if self.leases.get(&key).is_some_and(|l| !l.file.eq_ignore_ascii_case(&file)) {
            return (None, None);
        }
        let l = self.leases.entry(key).or_insert_with(|| Lease { id: 0, file, v2, epoch: if v2 { u16_at(ctx, 48) } else { 0 } });
        if self.over.contains(&key) {
            return (Some(key), None);
        }
        let mut id = l.id;
        if id == 0 {
            self.next_lease = self.next_lease.checked_add(1).unwrap_or(1);
            id = self.next_lease;
        }
        if !self.host.lease(handle, id) {
            return (Some(key), None);
        }
        if l.id == 0 {
            // The files open with the key already have it as well now.
            if !self.files.values().filter(|f| f.lease == Some(key)).all(|f| self.host.lease(f.handle, id)) {
                return (Some(key), None);
            }
            (l.id, l.v2, l.epoch) = (id, v2, l.epoch.wrapping_add(1));
        }
        let epoch = l.epoch;
        let mut b = Buf::new();
        b.bytes(&key).u32(LEASE_READ).u32(0).u64(0);
        if v2 {
            b.zeros(16).u16(epoch).u16(0);
        }
        (Some(key), Some(b.0))
    }

    /// The connection is gone: close everything.
    pub fn end(&mut self) {
        self.waiting.clear();
        for (_, f) in core::mem::take(&mut self.files) {
            self.shut(f);
        }
        for (id, s) in core::mem::take(&mut self.sessions) {
            if s.user.is_some() {
                self.host.logged_off(id);
            }
        }
        self.leave(|_| true);
    }

    /// Who is logged on, and how many files are open.
    pub fn users(&self) -> (Vec<String>, usize) {
        (self.sessions.values().filter_map(|s| s.user.as_ref()).map(|u| u.name.clone()).collect(), self.files.len())
    }

    /// The system below, for what it does between messages.
    pub fn host(&mut self) -> &mut H {
        &mut self.host
    }

    /// The SMB dialect in use.
    pub fn dialect(&self) -> u16 {
        self.dialect
    }

    /// Let go of trees whose files are closed.
    fn leave(&mut self, which: impl Fn(&Tree) -> bool) {
        let host = &mut self.host;
        self.trees.retain(|_, t| {
            let gone = which(t);
            if let (true, Some(s)) = (gone, &t.share) {
                host.disconnected(&s.name);
            }
            !gone
        });
    }

    fn shut(&mut self, f: OpenFile) {
        if !matches!(f.what, What::Pipe(_)) {
            self.host.close(f.handle);
        }
        if let Some(key) = f.lease {
            if !self.files.values().any(|f| f.lease == Some(key)) {
                self.leases.remove(&key);
            }
        }
    }

    /// Signature, encryption, session.
    fn check(&self, r: &Req, sealed: Option<u64>) -> core::result::Result<(), u32> {
        if matches!(r.cmd, NEGOTIATE) || (r.cmd == ECHO && r.session == 0) {
            return Ok(());
        }
        if sealed.is_some_and(|s| s != r.session) {
            return Err(ACCESS_DENIED);
        }
        let user = self.sessions.get(&r.session).and_then(|s| s.user.as_ref());
        let Some(u) = user else {
            return if r.cmd == SESSION_SETUP { Ok(()) } else { Err(USER_SESSION_DELETED) };
        };
        if r.sealed {
            return Ok(());
        }
        if u32_at(r.m, 16) & FLAG_SIGNED != 0 {
            if u.signer.as_ref().is_some_and(|s| !s.verify(r.m)) {
                return Err(ACCESS_DENIED);
            }
        } else if u.must_sign {
            return Err(ACCESS_DENIED);
        }
        if u.sealed && r.cmd != SESSION_SETUP {
            return Err(ACCESS_DENIED);
        }
        Ok(())
    }

    fn command(&mut self, r: &Req, chain: &mut Chain, wait: &mut Option<Waiting>) -> core::result::Result<Done, Broken> {
        chain.session = r.session;
        chain.tree = r.tree;
        if r.cmd == NEGOTIATE {
            return self.negotiate(r);
        }
        if matches!(r.cmd, READ | WRITE | IOCTL | QUERY_DIRECTORY | QUERY_INFO | SET_INFO | CREATE..=FLUSH | LOCK) {
            match self.trees.get(&r.tree) {
                Some(t) if t.session == r.session => {}
                _ => return Ok(Err(NETWORK_NAME_DELETED)),
            }
        }
        Ok(match r.cmd {
            SESSION_SETUP => self.session_setup(r, chain),
            LOGOFF => self.logoff(r),
            TREE_CONNECT => self.tree_connect(r, chain),
            TREE_DISCONNECT => self.tree_disconnect(r),
            CREATE => self.create(r, chain),
            CLOSE => self.close(r, chain),
            FLUSH => self.flush(r, chain),
            READ => self.read(r, chain),
            WRITE => self.write(r, chain),
            LOCK => self.lock(r, chain, wait),
            IOCTL => self.ioctl(r, chain)?,
            ECHO => ok(simple(4)),
            QUERY_DIRECTORY => self.query_directory(r, chain),
            QUERY_INFO => self.query_info(r, chain),
            SET_INFO => self.set_info(r, chain),
            // CHANGE_NOTIFY: clients look for themselves.
            15 => Err(NOT_SUPPORTED),
            _ => Err(INVALID_PARAMETER),
        })
    }

    // ---- Negotiation and logon ----

    /// An SMB1 negotiate that offers SMB2.
    fn smb1(&mut self, m: &[u8]) -> core::result::Result<Vec<Vec<u8>>, Broken> {
        let has = |d: &[u8]| m.windows(d.len()).any(|w| w == d);
        if self.dialect != 0 || m.get(4) != Some(&0x72) {
            return Err(Broken);
        }
        let dialect = if has(b"SMB 2.???\0") && self.opt.max_dialect > 0x0202 {
            0x02ff
        } else if has(b"SMB 2.002\0") && self.opt.min_dialect <= 0x0202 {
            0x0202
        } else {
            return Err(Broken);
        };
        self.dialect = dialect;
        self.caps = if dialect == 0x02ff { CAP_LARGE_MTU } else { 0 };
        let mut b = Self::header(&[0; 64], SUCCESS, 1, 0);
        let body = self.negotiated(dialect, &[]);
        b.bytes(&body);
        Ok(alloc::vec![b.0])
    }

    /// The body of a negotiate response.
    fn negotiated(&self, dialect: u16, contexts: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let max = if dialect == 0x0202 { MAX_IO_20 } else { MAX_IO };
        let blob = auth::offer();
        let mut b = Buf::new();
        b.u16(65).u16(self.security_mode()).u16(dialect).u16(contexts.len() as u16).bytes(&self.host.guid());
        b.u32(self.caps).u32(max).u32(max).u32(max).u64(self.host.now()).u64(0);
        b.u16(128).u16(blob.len() as u16).u32(0).bytes(&blob);
        if !contexts.is_empty() {
            b.align(8);
            let at = 64 + b.len() as u32;
            b.put_u32(60, at);
            for (i, (typ, d)) in contexts.iter().enumerate() {
                if i > 0 {
                    b.align(8);
                }
                b.u16(*typ).u16(d.len() as u16).u32(0).bytes(d);
            }
        }
        b.0
    }

    fn security_mode(&self) -> u16 {
        if self.opt.require_signing { 3 } else { 1 }
    }

    fn negotiate(&mut self, r: &Req) -> core::result::Result<Done, Broken> {
        if !matches!(self.dialect, 0 | 0x02ff) || r.b.len() < 36 {
            return Err(Broken);
        }
        let n = u16_at(r.b, 2) as usize;
        let offered: Vec<u16> = slice(r.b, 36, n * 2).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let min = if self.opt.require_encryption { self.opt.min_dialect.max(0x0300) } else { self.opt.min_dialect };
        let ours = [0x0311, 0x0302, 0x0300, 0x0210, 0x0202];
        let Some(dialect) = ours.into_iter().find(|d| offered.contains(d) && (min..=self.opt.max_dialect).contains(d)) else {
            return Ok(Err(NOT_SUPPORTED));
        };
        self.client = (u32_at(r.b, 8), slice(r.b, 12, 16).try_into().unwrap_or_default(), u16_at(r.b, 4));
        self.caps = if dialect >= 0x0210 { CAP_LARGE_MTU | if self.opt.leases { CAP_LEASING } else { 0 } } else { 0 };
        let mut contexts = Vec::new();
        match dialect {
            0x0300 | 0x0302 if self.client.0 & CAP_ENCRYPTION != 0 => {
                self.caps |= CAP_ENCRYPTION;
                self.cipher = secure::AES128_CCM;
            }
            0x0311 => {
                let mut at = u32_at(r.b, 28) as usize;
                let mut hash = false;
                for _ in 0..u16_at(r.b, 32).min(32) {
                    let (typ, len) = (u16_at(r.m, at), u16_at(r.m, at + 2) as usize);
                    let d = slice(r.m, at + 8, len);
                    let ids = |from: usize, n: usize| -> Vec<u16> { slice(d, from, n * 2).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect() };
                    match typ {
                        // Preauthentication integrity: SHA-512, and salt.
                        1 if ids(4, u16_at(d, 0) as usize).contains(&1) => {
                            hash = true;
                            let mut salt = [0u8; 32];
                            self.host.random(&mut salt);
                            let mut b = Buf::new();
                            b.u16(1).u16(32).u16(1).bytes(&salt);
                            contexts.push((1, b.0));
                        }
                        2 => {
                            let theirs = ids(2, u16_at(d, 0) as usize);
                            self.cipher = secure::CIPHERS.into_iter().find(|c| theirs.contains(c)).unwrap_or(0);
                            let mut b = Buf::new();
                            b.u16(1).u16(self.cipher);
                            contexts.push((2, b.0));
                        }
                        // Signing: AES-CMAC.
                        8 if ids(2, u16_at(d, 0) as usize).contains(&1) => {
                            let mut b = Buf::new();
                            b.u16(1).u16(1);
                            contexts.push((8, b.0));
                        }
                        _ => {}
                    }
                    at += (8 + len).next_multiple_of(8);
                }
                if !hash {
                    return Ok(Err(INVALID_PARAMETER));
                }
            }
            _ => {}
        }
        if self.opt.require_encryption && self.cipher == 0 {
            return Ok(Err(ACCESS_DENIED));
        }
        self.dialect = dialect;
        self.pre = Preauth::new();
        self.pre.add(r.m);
        Ok(Ok(Reply { status: SUCCESS, body: self.negotiated(dialect, &contexts) }))
    }

    fn session_setup(&mut self, r: &Req, chain: &mut Chain) -> Done {
        let blob = slice(r.m, u16_at(r.b, 12) as usize, u16_at(r.b, 14) as usize);
        if r.b.len() < 24 || r.b[2] & 1 != 0 {
            // Another channel of a session.
            return Err(REQUEST_NOT_ACCEPTED);
        }
        let mut challenge = [0u8; 8];
        self.host.random(&mut challenge);
        let (name, domain) = (self.host.name(), self.host.domain());
        let us = Us { name: &name, domain: &domain, now: self.host.now(), challenge };
        let body = |flags: u16, blob: &[u8]| {
            let mut b = Buf::new();
            b.u16(9).u16(flags).u16(72).u16(blob.len() as u16).bytes(blob);
            b.0
        };
        let mut id = r.session;
        if id == 0 {
            if self.sessions.len() >= MAX_SESSIONS {
                return Err(INSUFFICIENT_RESOURCES);
            }
            let mut b = [0u8; 8];
            self.host.random(&mut b);
            id = u64::from_le_bytes(b) | 1;
            self.sessions.insert(id, Session { logon: None, pre: self.pre, user: None });
        }
        chain.session = id;
        let s = self.sessions.get_mut(&id).ok_or(USER_SESSION_DELETED)?;
        if s.user.is_none() {
            s.pre.add(r.m);
        }
        let Some(mut logon) = s.logon.take() else {
            let Some((logon, answer)) = Logon::start(blob, &us) else {
                return self.refuse(id, "");
            };
            s.logon = Some(logon);
            return Ok(Reply { status: MORE_PROCESSING_REQUIRED, body: body(0, &answer) });
        };
        let host = &self.host;
        let (who, answer) = match logon.next(blob, &us, |u| host.password(u)) {
            Some(Ok(x)) => x,
            Some(Err(answer)) => {
                s.logon = Some(logon);
                return Ok(Reply { status: MORE_PROCESSING_REQUIRED, body: body(0, &answer) });
            }
            None if self.opt.guest && s.user.is_none() && !self.opt.require_signing && !self.opt.require_encryption => {
                // Unknown: a guest, with no key to sign by. A known user
                // with a wrong password is refused.
                let user = auth::user_in(blob);
                if user.is_empty() || host.password(&user).is_some() {
                    return self.refuse(id, &user);
                }
                (auth::Identity { user: String::new(), workstation: String::new(), key: [0; 16] }, Vec::new())
            }
            None => {
                let user = auth::user_in(blob);
                return self.refuse(id, &user);
            }
        };
        let guest = who.user.is_empty();
        if guest && (!self.opt.guest || self.opt.require_signing || self.opt.require_encryption) {
            return self.refuse(id, "");
        }
        if let Some(u) = &s.user {
            // The same user proved it again: the keys stay.
            return if upper(&u.name) == upper(&who.user) { ok_body(body(u.guest as u16, &answer)) } else { self.refuse(id, &who.user) };
        }
        let mut user = User { name: if guest { "GUEST".into() } else { who.user.clone() }, guest, signer: None, sealer: None, sealed: false, must_sign: false };
        let mut flags = guest as u16;
        if !guest {
            user.signer = Some(secure::signer(self.dialect, &who.key, &s.pre));
            user.must_sign = self.opt.require_signing || r.b[3] & 2 != 0;
            if self.cipher != 0 {
                user.sealer = Some(secure::sealer(self.dialect, self.cipher, &who.key, &s.pre, id, true));
                user.sealed = self.opt.require_encryption;
                flags |= if user.sealed { 4 } else { 0 };
            }
        }
        let name = user.name.clone();
        s.user = Some(user);
        self.host.logged_on(id, &name, &who.workstation, u64_at(r.b, 16));
        ok_body(body(flags, &answer))
    }

    fn refuse(&mut self, id: u64, user: &str) -> Done {
        self.host.refused(user);
        if self.sessions.get(&id).is_some_and(|s| s.user.is_none()) {
            self.sessions.remove(&id);
        }
        Err(LOGON_FAILURE)
    }

    fn logoff(&mut self, r: &Req) -> Done {
        let gone: Vec<u64> = self.files.iter().filter(|f| f.1.session == r.session).map(|f| *f.0).collect();
        for f in gone {
            if let Some(f) = self.files.remove(&f) {
                self.shut(f);
            }
        }
        self.leave(|t| t.session == r.session);
        self.waiting.retain(|w| w.session != r.session);
        // The answer is signed with the session's key: without its user
        // the session is of no more use, but still there to sign.
        if let Some(u) = self.sessions.get_mut(&r.session).and_then(|s| s.user.as_mut()) {
            u.name.clear();
        }
        self.host.logged_off(r.session);
        ok(simple(4))
    }

    // ---- Shares ----

    fn user(&self, session: u64) -> String {
        self.sessions.get(&session).and_then(|s| s.user.as_ref()).map(|u| u.name.clone()).unwrap_or_default()
    }

    fn tree_connect(&mut self, r: &Req, chain: &mut Chain) -> Done {
        let path = name_of(slice(r.m, u16_at(r.b, 4) as usize, u16_at(r.b, 6) as usize)).ok_or(BAD_NETWORK_NAME)?;
        let name = upper(path.trim_start_matches('\\').split_once('\\').ok_or(BAD_NETWORK_NAME)?.1);
        let user = self.user(r.session);
        // Logged off already.
        if user.is_empty() {
            return Err(USER_SESSION_DELETED);
        }
        // 3.1.1: proof that nobody changed the negotiation.
        let guest = self.sessions[&r.session].user.as_ref().is_some_and(|u| u.guest);
        if self.dialect == 0x0311 && !guest && !r.sealed && u32_at(r.m, 16) & FLAG_SIGNED == 0 {
            return Err(ACCESS_DENIED);
        }
        if self.trees.len() >= MAX_TREES {
            return Err(INSUFFICIENT_RESOURCES);
        }
        let (share, access) = if name == "IPC$" {
            (None, Access::Full)
        } else {
            let s = self.host.shares().into_iter().find(|s| upper(&s.name) == name).ok_or(BAD_NETWORK_NAME)?;
            let a = self.host.access(&s.name, &user);
            if a == Access::None {
                return Err(ACCESS_DENIED);
            }
            self.host.connected(&s.name)?;
            (Some(s), a)
        };
        let typ = match &share {
            None => 2,
            Some(s) if s.kind == Kind::Printer => 3,
            Some(_) => 1,
        };
        let id = (1..).find(|i| !self.trees.contains_key(i)).unwrap();
        self.trees.insert(id, Tree { session: r.session, share, access });
        chain.tree = id;
        let mut b = Buf::new();
        // No offline caching.
        b.u16(16).u8(typ).u8(0).u32(0x30).u32(0).u32(if access == Access::Full { ACCESS_FULL } else { ACCESS_READ });
        ok(b)
    }

    fn tree_disconnect(&mut self, r: &Req) -> Done {
        if self.trees.get(&r.tree).is_none_or(|t| t.session != r.session) {
            return Err(NETWORK_NAME_DELETED);
        }
        let gone: Vec<u64> = self.files.iter().filter(|f| f.1.tree == r.tree).map(|f| *f.0).collect();
        for f in gone {
            if let Some(f) = self.files.remove(&f) {
                self.shut(f);
            }
        }
        if let Some(Tree { share: Some(s), .. }) = self.trees.remove(&r.tree) {
            self.host.disconnected(&s.name);
        }
        ok(simple(4))
    }

    // ---- Files ----

    /// The open file a request names at `at`.
    fn file(&mut self, r: &Req, at: usize, chain: &mut Chain) -> core::result::Result<&mut OpenFile, u32> {
        let id = slice(r.b, at, 16);
        let id = if r.related && id == [0xff; 16] { chain.file.ok_or(FILE_CLOSED)? } else { u64_at(id, 8) };
        let f = self.files.get_mut(&id).filter(|f| f.session == r.session && f.tree == r.tree).ok_or(FILE_CLOSED)?;
        chain.file = Some(id);
        Ok(f)
    }

    fn create(&mut self, r: &Req, chain: &mut Chain) -> Done {
        chain.file = None;
        if r.b.len() < 56 || self.files.len() >= MAX_OPENS {
            return Err(if r.b.len() < 56 { INVALID_PARAMETER } else { TOO_MANY_OPENED_FILES });
        }
        let raw = slice(r.m, u16_at(r.b, 44) as usize, u16_at(r.b, 46) as usize);
        let tree = &self.trees[&r.tree];
        let access = tree.access;
        let id = self.next_id + 1;
        let Some(share) = tree.share.clone() else {
            let p = name_of(raw).and_then(|n| Pipe::open(&n)).ok_or(OBJECT_NAME_NOT_FOUND)?;
            self.next_id = id;
            self.files.insert(id, OpenFile { session: r.session, tree: r.tree, handle: 0, granted: ACCESS_FULL, path: String::new(), what: What::Pipe(p), lease: None });
            chain.file = Some(id);
            return ok(created(id, 1, &Info::default(), &[]));
        };
        if share.kind == Kind::Printer {
            let user = self.user(r.session);
            let handle = self.host.print(&share.name, &user)?;
            self.next_id = id;
            self.files.insert(id, OpenFile { session: r.session, tree: r.tree, handle, granted: ACCESS_FULL, path: String::new(), what: What::Print, lease: None });
            chain.file = Some(id);
            return ok(created(id, 2, &Info::default(), &[]));
        }
        let path = path_of(raw)?;
        let options = u32_at(r.b, 40);
        let disposition = match u32_at(r.b, 36) {
            0 => Disposition::Supersede,
            1 => Disposition::Open,
            2 => Disposition::Create,
            3 => Disposition::OpenIf,
            4 => Disposition::Overwrite,
            5 => Disposition::OverwriteIf,
            _ => return Err(INVALID_PARAMETER),
        };
        if u32_at(r.b, 4) > 3 {
            return Err(BAD_IMPERSONATION_LEVEL);
        }
        let dir = match options & 0x41 {
            0 => None,
            1 => Some(true),
            0x40 => Some(false),
            _ => return Err(INVALID_PARAMETER),
        };
        // What was asked for, with the generic rights spelled out.
        let asked = u32_at(r.b, 24);
        let all = if access == Access::Full { ACCESS_FULL } else { ACCESS_READ };
        let mut granted = asked & 0x001f_01ff;
        for (bit, rights) in [(31, 0x0012_0089), (30, 0x0012_0116), (29, 0x0012_00a0), (28, ACCESS_FULL)] {
            if asked >> bit & 1 != 0 {
                granted |= rights;
            }
        }
        let delete = options & 0x1000 != 0;
        if access != Access::Full && (granted & CHANGES != 0 || delete) || delete && granted & DELETE == 0 && asked & MAXIMUM_ALLOWED == 0 {
            return Err(ACCESS_DENIED);
        }
        if access != Access::Full && disposition.changes() && disposition != Disposition::OpenIf {
            return Err(ACCESS_DENIED);
        }
        let disposition = if access != Access::Full { Disposition::Open } else { disposition };
        let maximum = asked & MAXIMUM_ALLOWED != 0;
        if maximum {
            granted |= all;
        }
        let (mut eas, mut contexts, mut asked_lease) = (Vec::new(), Vec::new(), &[][..]);
        let mut at = u32_at(r.b, 48) as usize;
        let end = at + u32_at(r.b, 52) as usize;
        while at != 0 && at + 16 <= end.min(r.m.len()) {
            let tag = slice(r.m, at + u16_at(r.m, at + 4) as usize, u16_at(r.m, at + 6) as usize);
            let data = slice(r.m, at + u16_at(r.m, at + 10) as usize, u32_at(r.m, at + 12) as usize);
            match tag {
                b"ExtA" => eas = info::parse_eas(data),
                // An earlier state of the file: there are none.
                b"TWrp" => return Err(OBJECT_NAME_NOT_FOUND),
                b"MxAc" | b"QFid" => contexts.push(tag),
                b"RqLs" if slice(r.b, 3, 1) == [OPLOCK_LEASE] => asked_lease = data,
                _ => {}
            }
            match u32_at(r.m, at) as usize {
                0 => break,
                n => at += n,
            }
        }
        let sharing = u32_at(r.b, 32);
        let mut o = Open {
            share: &share.name,
            path: &path,
            read: granted & (READ_DATA | EXECUTE) != 0,
            write: granted & (WRITE_DATA | APPEND_DATA) != 0,
            share_read: sharing & 1 != 0,
            share_write: sharing & 2 != 0,
            disposition,
            dir,
            attrs: u32_at(r.b, 28) & 0x27,
            eas: &eas,
        };
        let mut opened = self.host.open(&o);
        // "As much as there is": less, where the file allows less.
        if maximum && disposition == Disposition::Open {
            for (read, write) in [(true, false), (false, false)] {
                if matches!(opened, Err(ACCESS_DENIED | SHARING_VIOLATION | MEDIA_WRITE_PROTECTED)) && (o.read, o.write) != (read, write) {
                    (o.read, o.write) = (read, write);
                    granted &= !(WRITE_DATA | APPEND_DATA) & if read { !0 } else { !(READ_DATA | EXECUTE) };
                    opened = self.host.open(&o);
                }
            }
        }
        let mut opened = opened?;
        if delete {
            if let Err(e) = self.host.set_delete(opened.handle, true) {
                self.host.close(opened.handle);
                return Err(e);
            }
        }
        let what = if opened.info.is_dir() { What::Dir(None) } else { What::File };
        let (key, lease) = if let (What::File, true) = (&what, o.read || o.write) { self.lease(asked_lease, opened.handle, alloc::format!("{}\\{path}", share.name)) } else { (None, None) };
        if lease.is_some() {
            // It may have changed just before: what it is now counts.
            opened.info = self.host.info(opened.handle).unwrap_or(opened.info);
        }
        self.next_id = id;
        self.files.insert(id, OpenFile { session: r.session, tree: r.tree, handle: opened.handle, granted, path, what, lease: key });
        chain.file = Some(id);
        let mut contexts: Vec<(&[u8], Vec<u8>)> = contexts
            .into_iter()
            .map(|t| {
                let mut b = Buf::new();
                if t == b"MxAc" {
                    b.u32(0).u32(all);
                } else {
                    b.u64(opened.info.id).u64(1).zeros(16);
                }
                (t, b.0)
            })
            .collect();
        let leased = lease.is_some();
        contexts.extend(lease.map(|l| (&b"RqLs"[..], l)));
        let mut b = created(id, opened.action, &opened.info, &contexts);
        if leased {
            b.0[2] = OPLOCK_LEASE;
        }
        ok(b)
    }

    fn close(&mut self, r: &Req, chain: &mut Chain) -> Done {
        self.file(r, 8, chain)?;
        let id = chain.file.take().unwrap();
        let f = self.files.remove(&id).unwrap();
        let info = match f.what {
            What::File | What::Dir(_) if u16_at(r.b, 2) & 1 != 0 => self.host.info(f.handle).ok(),
            _ => None,
        };
        self.shut(f);
        let mut b = Buf::new();
        b.u16(60).u16(info.is_some() as u16).u32(0);
        let i = info.unwrap_or_default();
        b.bytes(&info::times(&i)).u64(i.alloc).u64(i.size).u32(if info.is_some() { info::attrs(&i) } else { 0 });
        // Later ones of the compound would name a file that is gone.
        ok(b)
    }

    fn flush(&mut self, r: &Req, chain: &mut Chain) -> Done {
        let f = self.file(r, 8, chain)?;
        if let What::File = f.what {
            let h = f.handle;
            self.host.flush(h)?;
        }
        ok(simple(4))
    }

    fn max_io(&self) -> u32 {
        if self.dialect == 0x0202 { MAX_IO_20 } else { MAX_IO }
    }

    fn read(&mut self, r: &Req, chain: &mut Chain) -> Done {
        let (len, at, min) = (u32_at(r.b, 4), u64_at(r.b, 8), u32_at(r.b, 32));
        if len > self.max_io() {
            return Err(INVALID_PARAMETER);
        }
        let f = self.file(r, 16, chain)?;
        let (data, status) = match &mut f.what {
            What::Pipe(p) if p.empty() => return Err(PIPE_EMPTY),
            What::Pipe(p) => {
                let (d, more) = p.read(len as usize);
                (d, if more { BUFFER_OVERFLOW } else { SUCCESS })
            }
            What::File if f.granted & (READ_DATA | EXECUTE) != 0 => {
                let h = f.handle;
                let d = self.host.read(h, at, len as usize)?;
                if len > 0 && (d.is_empty() || d.len() < min as usize) {
                    return Err(END_OF_FILE);
                }
                (d, SUCCESS)
            }
            What::File => return Err(ACCESS_DENIED),
            _ => return Err(INVALID_DEVICE_REQUEST),
        };
        let mut b = Buf(Vec::with_capacity(16 + data.len()));
        b.u16(17).u8(80).u8(0).u32(data.len() as u32).u64(0).bytes(&data);
        Ok(Reply { status, body: b.0 })
    }

    fn write(&mut self, r: &Req, chain: &mut Chain) -> Done {
        let (from, len, at) = (u16_at(r.b, 2) as usize, u32_at(r.b, 4), u64_at(r.b, 8));
        let data = r.m.get(from..from.saturating_add(len as usize)).ok_or(INVALID_PARAMETER)?;
        if len > self.max_io() {
            return Err(INVALID_PARAMETER);
        }
        let session = r.session;
        let about = self.about(session);
        let f = self.file(r, 16, chain)?;
        match &mut f.what {
            What::Pipe(p) => {
                if !p.write(data, &|| about()) {
                    return Err(INVALID_PARAMETER);
                }
            }
            What::File | What::Print if f.granted & (WRITE_DATA | APPEND_DATA) != 0 => {
                let h = f.handle;
                self.host.write(h, at, data)?;
                if u32_at(r.b, 44) & 1 != 0 {
                    self.host.flush(h)?;
                }
            }
            What::Dir(_) => return Err(INVALID_DEVICE_REQUEST),
            _ => return Err(ACCESS_DENIED),
        }
        let mut b = Buf::new();
        b.u16(17).u16(0).u32(len).u32(0).u32(0);
        ok(b)
    }

    /// What IPC$'s services tell this user: only the shares it may use.
    fn about(&self, session: u64) -> impl Fn() -> About + use<H> {
        let user = self.user(session);
        let shares: Vec<Share> = self.host.shares().into_iter().filter(|s| self.host.access(&s.name, &user) != Access::None).collect();
        let (name, domain) = (self.host.name(), self.host.domain());
        move || About { name: name.clone(), domain: domain.clone(), shares: shares.clone() }
    }

    fn lock(&mut self, r: &Req, chain: &mut Chain, wait: &mut Option<Waiting>) -> Done {
        let n = u16_at(r.b, 2) as usize;
        self.file(r, 8, chain)?;
        let locks = r.b.get(24..24 + n * 24).filter(|_| n > 0).ok_or(INVALID_PARAMETER)?;
        let f = self.file(r, 8, chain)?;
        if !matches!(f.what, What::File) {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let h = f.handle;
        let file = chain.file.unwrap();
        let mut taken = Vec::new();
        for l in locks.chunks_exact(24) {
            let (at, len, flags) = (u64_at(l, 0), u64_at(l, 8), u32_at(l, 16));
            let shared = flags & 1 != 0;
            let e = match flags & 7 {
                4 => {
                    self.host.unlock(h, at, len)?;
                    continue;
                }
                1 | 2 => self.host.lock(h, at, len, shared),
                _ => Err(INVALID_PARAMETER),
            };
            match e {
                Ok(()) => taken.push((at, len)),
                // One lock may wait for its turn, outside a compound.
                Err(LOCK_NOT_GRANTED | FILE_LOCK_CONFLICT) if flags & 0x10 == 0 && n == 1 && !r.related && u32_at(r.m, 20) == 0 && self.waiting.len() < 64 => {
                    let id = self.id();
                    *wait = Some(Waiting { message: u64_at(r.m, 24), id, session: r.session, file, range: (at, len, shared), signed: false, sealed: r.sealed });
                    return Err(PENDING);
                }
                Err(e) => {
                    for (at, len) in taken {
                        let _ = self.host.unlock(h, at, len);
                    }
                    return Err(e);
                }
            }
        }
        ok(simple(4))
    }

    fn ioctl(&mut self, r: &Req, chain: &mut Chain) -> core::result::Result<Done, Broken> {
        const VALIDATE_NEGOTIATE_INFO: u32 = 0x0014_0204;
        const PIPE_TRANSCEIVE: u32 = 0x0011_c017;
        const DFS_GET_REFERRALS: u32 = 0x0006_0194;
        const DFS_GET_REFERRALS_EX: u32 = 0x0006_01b0;
        let code = u32_at(r.b, 4);
        let input = slice(r.m, u32_at(r.b, 24) as usize, u32_at(r.b, 28) as usize);
        let max = u32_at(r.b, 44).min(self.max_io()) as usize;
        // Flag 1: a file system control; others do not exist.
        if u32_at(r.b, 48) != 1 {
            return Ok(Err(NOT_SUPPORTED));
        }
        let (status, out) = match code {
            VALIDATE_NEGOTIATE_INFO => {
                let n = u16_at(input, 22) as usize;
                let offered: Vec<u16> = slice(input, 24, n * 2).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let best = [0x0311, 0x0302, 0x0300, 0x0210, 0x0202].into_iter().find(|d| offered.contains(d) && (self.opt.min_dialect..=self.opt.max_dialect).contains(d));
                let same = (u32_at(input, 0), slice(input, 4, 16), u16_at(input, 20)) == (self.client.0, &self.client.1[..], self.client.2);
                // Somebody changed what the client had offered.
                if !same || best != Some(self.dialect) {
                    return Err(Broken);
                }
                let mut b = Buf::new();
                b.u32(self.caps).bytes(&self.host.guid()).u16(self.security_mode()).u16(self.dialect);
                (SUCCESS, b.0)
            }
            PIPE_TRANSCEIVE => {
                let about = self.about(r.session);
                let f = match self.file(r, 8, chain) {
                    Ok(f) => f,
                    Err(e) => return Ok(Err(e)),
                };
                let What::Pipe(p) = &mut f.what else { return Ok(Err(INVALID_DEVICE_REQUEST)) };
                if !p.write(input, &|| about()) {
                    return Ok(Err(INVALID_PARAMETER));
                }
                let (d, more) = p.read_all(max);
                (if more { BUFFER_OVERFLOW } else { SUCCESS }, d)
            }
            DFS_GET_REFERRALS | DFS_GET_REFERRALS_EX => return Ok(Err(FS_DRIVER_REQUIRED)),
            _ => return Ok(Err(INVALID_DEVICE_REQUEST)),
        };
        let mut b = Buf::new();
        b.u16(49).u16(0).u32(code).bytes(&r.b.get(8..24).map_or([0; 16], |s| s.try_into().unwrap()));
        b.u32(112).u32(0).u32(112).u32(out.len() as u32).u64(0).bytes(&out);
        Ok(Ok(Reply { status, body: b.0 }))
    }

    fn query_directory(&mut self, r: &Req, chain: &mut Chain) -> Done {
        let (class, flags) = (slice(r.b, 2, 1).first().copied().unwrap_or(0), slice(r.b, 3, 1).first().copied().unwrap_or(0));
        let max = u32_at(r.b, 28).min(self.max_io()) as usize;
        let pattern = name_of(slice(r.m, u16_at(r.b, 24) as usize, u16_at(r.b, 26) as usize)).ok_or(OBJECT_NAME_INVALID)?;
        if !info::DIRECTORY_CLASSES.contains(&class) {
            return Err(INVALID_INFO_CLASS);
        }
        let f = self.file(r, 8, chain)?;
        let h = f.handle;
        let What::Dir(search) = &mut f.what else { return Err(INVALID_PARAMETER) };
        if f.granted & READ_DATA == 0 {
            return Err(ACCESS_DENIED);
        }
        // Restart, or reopen with another pattern.
        let mut s = match search.take() {
            Some(s) if flags & 0x11 == 0 => s,
            old => {
                let pattern = if pattern.is_empty() { old.map_or("*".into(), |o| o.pattern) } else { pattern };
                let me = self.host.info(h)?;
                let mut entries: Vec<Entry> = [".", ".."].into_iter().map(|n| Entry { name: n.into(), info: me }).collect();
                entries.extend(self.host.list(h)?);
                entries.retain(|e| info::matches(&pattern, &e.name));
                if entries.is_empty() {
                    self.keep(chain, Search { pattern, entries, at: 0 });
                    return Err(NO_SUCH_FILE);
                }
                Search { pattern, entries, at: 0 }
            }
        };
        if s.at >= s.entries.len() {
            self.keep(chain, s);
            return Err(NO_MORE_FILES);
        }
        let mut d = Buf::new();
        let mut last = None;
        while let Some(e) = s.entries.get(s.at) {
            let rec = info::directory_entry(class, e);
            let at = d.len().next_multiple_of(8);
            if at + rec.len() > max {
                break;
            }
            d.align(8);
            if let Some(l) = last {
                d.put_u32(l, (at - l) as u32);
            }
            last = Some(at);
            d.bytes(&rec);
            s.at += 1;
            if flags & 2 != 0 {
                break;
            }
        }
        self.keep(chain, s);
        if last.is_none() {
            return Err(INFO_LENGTH_MISMATCH);
        }
        let mut b = Buf::new();
        b.u16(9).u16(72).u32(d.len() as u32).bytes(&d.0);
        ok(b)
    }

    fn keep(&mut self, chain: &Chain, s: Search) {
        if let Some(f) = chain.file.and_then(|f| self.files.get_mut(&f)) {
            f.what = What::Dir(Some(s));
        }
    }

    fn query_info(&mut self, r: &Req, chain: &mut Chain) -> Done {
        let (typ, class) = (slice(r.b, 2, 1).first().copied().unwrap_or(0), slice(r.b, 3, 1).first().copied().unwrap_or(0));
        let max = u32_at(r.b, 4).min(self.max_io()) as usize;
        let tree = &self.trees[&r.tree];
        let (share, access) = (tree.share.clone(), tree.access);
        let f = self.file(r, 24, chain)?;
        let (h, granted, path) = (f.handle, f.granted, f.path.clone());
        let on_disk = matches!(f.what, What::File | What::Dir(_));
        let data = match (typ, class) {
            (1, 5) if !on_disk => {
                let mut b = Buf::new();
                b.u64(4096).u64(0).u32(1).u8(1).u8(0).u16(0);
                b.0
            }
            (1 | 3, _) if !on_disk => return Err(INVALID_DEVICE_REQUEST),
            (1, 15) => {
                let eas = self.host.eas(h)?;
                if eas.is_empty() {
                    return Err(NO_EAS_ON_FILE);
                }
                info::build_eas(&eas)
            }
            (1, _) => {
                let i = self.host.info(h)?;
                info::file(class, &i, granted, &path)?
            }
            (2, _) => {
                let v = match &share {
                    Some(s) if s.kind == Kind::Disk => self.host.volume(&s.name)?,
                    _ => return Err(INVALID_DEVICE_REQUEST),
                };
                info::volume(class, &v)?
            }
            (3, _) => {
                let d = info::security(if access == Access::Full { ACCESS_FULL } else { ACCESS_READ }, u32_at(r.b, 16));
                if d.len() > max {
                    return Ok(Reply { status: BUFFER_TOO_SMALL, body: error_body(&(d.len() as u32).to_le_bytes()) });
                }
                d
            }
            _ => return Err(NOT_SUPPORTED),
        };
        // Names at the end may be cut off, other things not.
        let cut = data.len() > max;
        let fixed = match (typ, class) {
            (1, 18) => 100,
            (2, 1) => 24,
            (2, 5) => 16,
            _ => 8,
        };
        if cut && max < fixed {
            return Err(INFO_LENGTH_MISMATCH);
        }
        if cut && !matches!((typ, class), (1, 9 | 18 | 48) | (2, 1 | 5)) {
            return Err(if (typ, class) == (1, 15) { BUFFER_TOO_SMALL } else { INFO_LENGTH_MISMATCH });
        }
        let data = &data[..data.len().min(max)];
        let mut b = Buf::new();
        b.u16(9).u16(72).u32(data.len() as u32).bytes(data);
        Ok(Reply { status: if cut { BUFFER_OVERFLOW } else { SUCCESS }, body: b.0 })
    }

    fn set_info(&mut self, r: &Req, chain: &mut Chain) -> Done {
        let (typ, class) = (slice(r.b, 2, 1).first().copied().unwrap_or(0), slice(r.b, 3, 1).first().copied().unwrap_or(0));
        let len = u32_at(r.b, 4) as usize;
        let at = u16_at(r.b, 8) as usize;
        let d = r.m.get(at..at.saturating_add(len)).ok_or(INVALID_PARAMETER)?;
        let byte = |i: usize| d.get(i).copied().unwrap_or(0);
        let f = self.file(r, 16, chain)?;
        if !matches!(f.what, What::File | What::Dir(_)) {
            return Err(INVALID_DEVICE_REQUEST);
        }
        let (h, granted) = (f.handle, f.granted);
        let file = matches!(f.what, What::File);
        let need = |right: u32| if granted & right != 0 { Ok(()) } else { Err(ACCESS_DENIED) };
        let least = |n: usize| if d.len() >= n { Ok(()) } else { Err(INFO_LENGTH_MISMATCH) };
        match (typ, class) {
            (1, 4) => {
                need(WRITE_ATTRIBUTES)?;
                least(36)?;
                // All ones: leave that date alone from now on.
                let time = |i: usize| Some(u64_at(d, i)).filter(|t| (*t as i64) > 0).unwrap_or(0);
                let attrs = u32_at(d, 32);
                let b = Basic { attrs: (attrs != 0).then_some(attrs & 0x27), created: time(0), accessed: time(8), written: time(16) };
                self.host.set_basic(h, &b)?;
            }
            (1, 10 | 65) => {
                need(DELETE)?;
                least(20)?;
                let replace = if class == 10 { byte(0) != 0 } else { u32_at(d, 0) & 1 != 0 };
                let to = path_of(d.get(20..20usize.saturating_add(u32_at(d, 16) as usize)).ok_or(INFO_LENGTH_MISMATCH)?)?;
                if to.is_empty() || u64_at(d, 8) != 0 {
                    return Err(INVALID_PARAMETER);
                }
                // The host may have to open it again.
                let lease = f.lease;
                self.over.extend(lease);
                self.host.rename(h, &to, replace)?;
                if let Some(l) = lease.and_then(|k| self.leases.get_mut(&k)) {
                    let share = l.file.split('\\').next().unwrap_or_default();
                    l.file = alloc::format!("{share}\\{to}");
                }
                if let Some(f) = chain.file.and_then(|f| self.files.get_mut(&f)) {
                    f.path = to;
                }
            }
            (1, 13 | 64) => {
                need(DELETE)?;
                least(1)?;
                self.host.set_delete(h, byte(0) & 1 != 0)?;
            }
            (1, 15) => {
                need(WRITE_EA)?;
                self.host.set_eas(h, &info::parse_eas(d))?;
            }
            (1, 20) if file => {
                need(WRITE_DATA)?;
                least(8)?;
                self.host.set_size(h, u64_at(d, 0))?;
            }
            // Room to come: only a smaller one means something.
            (1, 19) if file => {
                need(WRITE_DATA)?;
                least(8)?;
                if u64_at(d, 0) < self.host.info(h)?.size {
                    self.host.set_size(h, u64_at(d, 0))?;
                }
            }
            (1, 14 | 16) => {}
            (1, 11) => return Err(NOT_SUPPORTED),
            (1, _) => return Err(INVALID_INFO_CLASS),
            _ => return Err(NOT_SUPPORTED),
        }
        ok(simple(2))
    }
}

/// A body of nothing but its size.
fn simple(size: u16) -> Buf {
    let mut b = Buf::new();
    b.u16(size);
    if size > 2 {
        b.u16(0);
    }
    b
}

fn ok_body(body: Vec<u8>) -> Done {
    Ok(Reply { status: SUCCESS, body })
}

fn created(id: u64, action: u32, i: &Info, contexts: &[(&[u8], Vec<u8>)]) -> Buf {
    let mut b = Buf::new();
    b.u16(89).u8(0).u8(0).u32(action).bytes(&info::times(i)).u64(i.alloc).u64(i.size).u32(info::attrs(i)).u32(0);
    b.u64(id).u64(id).u32(0).u32(0);
    if !contexts.is_empty() {
        let start = b.len();
        b.put_u32(80, 64 + start as u32);
        for (n, (tag, d)) in contexts.iter().enumerate() {
            b.align(8);
            let at = b.len();
            b.u32(0).u16(16).u16(4).u16(0).u16(24).u32(d.len() as u32).bytes(tag).u32(0).bytes(d);
            if n + 1 < contexts.len() {
                let next = b.len().next_multiple_of(8) - at;
                b.put_u32(at, next as u32);
            }
        }
        let l = b.len() - start;
        b.put_u32(84, l as u32);
    }
    b
}
