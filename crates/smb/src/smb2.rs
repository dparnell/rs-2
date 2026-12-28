//! SMB 2.0.2, 2.1, 3.0, 3.0.2 and 3.1.1 (MS-SMB2). A call's reads and
//! writes go out as several requests at once, as far as the server's
//! credits allow (64 KB each; up to 256 KB per request from 2.1 on);
//! short operations on a path are one compound message. Messages are
//! signed when the server requires it, and encrypted when the session or
//! the share asks for it ([`crate::secure`]); a protected request needs a
//! protected response. Opens can take a read lease.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

use crate::ntlm::{self, Credentials};
use crate::secure::{self, Preauth, Sealer, Signer, AES128_CCM, CIPHERS};
use crate::status as st;
use crate::wire::{from_utf16, slice, u16_at, u32_at, u64_at, utf16, Buf};
use crate::{
    Action, DirEntry, Ea, Env, Error, FileAttrs, FileId, FsSize, OpenArgs, Opened, Options, Result, ServerInfo, SetBasic, ShareInfo, ShareKind, Transport, Tree,
};

pub const NEGOTIATE: u16 = 0;
pub const SESSION_SETUP: u16 = 1;
pub const LOGOFF: u16 = 2;
pub const TREE_CONNECT: u16 = 3;
pub const TREE_DISCONNECT: u16 = 4;
pub const CREATE: u16 = 5;
pub const CLOSE: u16 = 6;
pub const FLUSH: u16 = 7;
pub const READ: u16 = 8;
pub const WRITE: u16 = 9;
pub const LOCK: u16 = 10;
pub const IOCTL: u16 = 11;
pub const ECHO: u16 = 13;
pub const QUERY_DIRECTORY: u16 = 14;
pub const QUERY_INFO: u16 = 16;
pub const SET_INFO: u16 = 17;
pub const OPLOCK_BREAK: u16 = 18;

const FLAGS_SERVER_TO_REDIR: u32 = 1;
const FLAGS_ASYNC: u32 = 2;
const FLAGS_RELATED: u32 = 4;
const FLAGS_SIGNED: u32 = 8;

pub const DIALECT_202: u16 = 0x0202;
pub const DIALECT_210: u16 = 0x0210;
pub const DIALECT_300: u16 = 0x0300;
pub const DIALECT_302: u16 = 0x0302;
pub const DIALECT_311: u16 = 0x0311;
pub const DIALECT_WILDCARD: u16 = 0x02FF;

const SIGNING_ENABLED: u16 = 1;
const SIGNING_REQUIRED: u16 = 2;

pub const CAP_LEASING: u32 = 2;
pub const CAP_LARGE_MTU: u32 = 4;
pub const CAP_ENCRYPTION: u32 = 0x40;

/// NEGOTIATE contexts (3.1.1).
pub const CONTEXT_PREAUTH: u16 = 1;
pub const CONTEXT_ENCRYPTION: u16 = 2;

/// SESSION_SETUP response flags.
pub const SESSION_GUEST: u16 = 1;
pub const SESSION_NULL: u16 = 2;
pub const SESSION_ENCRYPT: u16 = 4;
/// TREE_CONNECT share flag: messages for it must be encrypted.
pub const SHARE_ENCRYPT: u32 = 0x8000;

pub const OPLOCK_LEASE: u8 = 0xff;
pub const LEASE_READ: u32 = 1;

pub const LOCK_SHARED: u32 = 1;
pub const LOCK_EXCLUSIVE: u32 = 2;
pub const LOCK_UNLOCK: u32 = 4;
pub const LOCK_FAIL_IMMEDIATELY: u32 = 0x10;

/// The file id that means "the one this chain opened".
const RELATED: FileId = FileId([0xff; 16]);

// Access mask bits.
const FILE_READ_DATA: u32 = 0x1;
const FILE_WRITE_DATA: u32 = 0x2;
const FILE_APPEND_DATA: u32 = 0x4;
const FILE_READ_EA: u32 = 0x8;
const FILE_WRITE_EA: u32 = 0x10;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
const DELETE: u32 = 0x10000;
const READ_CONTROL: u32 = 0x20000;
const SYNCHRONIZE: u32 = 0x100000;

// Create options.
const FILE_DIRECTORY_FILE: u32 = 0x1;
const FILE_NON_DIRECTORY_FILE: u32 = 0x40;
const FILE_DELETE_ON_CLOSE: u32 = 0x1000;

// Information classes.
const INFO_FILE: u8 = 1;
const INFO_FILESYSTEM: u8 = 2;
const FILE_FULL_DIRECTORY_INFORMATION: u8 = 2;
const FILE_BASIC_INFORMATION: u8 = 4;
const FILE_RENAME_INFORMATION: u8 = 10;
const FILE_DISPOSITION_INFORMATION: u8 = 13;
const FILE_FULL_EA_INFORMATION: u8 = 15;
const FILE_END_OF_FILE_INFORMATION: u8 = 20;
const FILE_NETWORK_OPEN_INFORMATION: u8 = 34;
const FILE_EA_INFORMATION: u8 = 7;
const FS_SIZE_INFORMATION: u8 = 3;

const FSCTL_PIPE_TRANSCEIVE: u32 = 0x0011_C017;

pub const FSCTL_VALIDATE_NEGOTIATE_INFO: u32 = 0x0014_0204;

/// What one credit pays for.
const CREDIT: u32 = 65536;
/// Largest single read or write request.
const MAX_IO: u32 = 4 * CREDIT;
/// Largest read or write call: what may be in flight at once.
const WINDOW: u32 = 16 * CREDIT;
/// Credits we like to have at hand.
const CREDITS_WANTED: u32 = 64;
/// Buffers kept for messages of at least [`SPARE_MIN`] bytes.
const SPARES: usize = 2;
const SPARE_MIN: usize = 32 << 10;

/// A response: status and the whole message (header included, so body
/// offsets index it directly).
struct Resp {
    status: u32,
    m: Vec<u8>,
}

impl Resp {
    fn body(&self, at: usize) -> usize {
        64 + at
    }
    fn u16(&self, at: usize) -> u16 {
        u16_at(&self.m, 64 + at)
    }
    fn u32(&self, at: usize) -> u32 {
        u32_at(&self.m, 64 + at)
    }
    fn u64(&self, at: usize) -> u64 {
        u64_at(&self.m, 64 + at)
    }
}

/// A request whose response is still to come.
struct Waiting {
    /// It went out encrypted (or signed): so must the response.
    sealed: bool,
    signed: bool,
}

pub struct Smb2 {
    t: Box<dyn Transport + Send>,
    env: Box<dyn Env + Send>,
    server: String,
    client_guid: [u8; 16],
    max_dialect: u16,
    want_encrypt: bool,
    msg_id: u64,
    /// Credits the server has granted and not yet taken back.
    credits: u32,
    waiting: BTreeMap<u64, Waiting>,
    arrived: BTreeMap<u64, Resp>,
    broken: Vec<[u8; 16]>,
    /// Buffers of large messages, for the next ones.
    spare: Vec<Vec<u8>>,
    session_id: u64,
    pub dialect: u16,
    /// Dialects offered in our own NEGOTIATE (empty: only SMB1's was sent).
    offered: Vec<u16>,
    server_mode: u16,
    server_caps: u32,
    server_guid: [u8; 16],
    cipher: u16,
    preauth: Preauth,
    /// Guests and anonymous users have no key.
    signer: Option<Signer>,
    sealer: Option<Sealer>,
    signing: bool,
    /// Encrypt everything, or the messages of these trees.
    encrypting: bool,
    encrypted_trees: Vec<u32>,
    /// The negotiation was checked (or cannot have been tampered with).
    validated: bool,
    max_read: u32,
    max_write: u32,
    max_trans: u32,
    domain: String,
    ipc: Option<u32>,
}

impl Smb2 {
    /// A client on a connected transport. `next_msg_id` is 1 when an
    /// SMB1 negotiate already took message id 0.
    pub fn new(t: Box<dyn Transport + Send>, env: Box<dyn Env + Send>, o: &Options, next_msg_id: u64) -> Smb2 {
        Smb2 {
            t,
            env,
            server: crate::wire::upper(&o.server),
            client_guid: o.client_guid,
            max_dialect: if o.max_dialect == 0 { DIALECT_311 } else { o.max_dialect },
            want_encrypt: o.encrypt,
            msg_id: next_msg_id,
            credits: 1,
            waiting: BTreeMap::new(),
            arrived: BTreeMap::new(),
            broken: Vec::new(),
            spare: Vec::new(),
            session_id: 0,
            dialect: 0,
            offered: Vec::new(),
            server_mode: 0,
            server_caps: 0,
            server_guid: [0; 16],
            cipher: 0,
            preauth: Preauth::new(),
            signer: None,
            sealer: None,
            signing: false,
            encrypting: false,
            encrypted_trees: Vec::new(),
            validated: false,
            max_read: CREDIT,
            max_write: CREDIT,
            max_trans: CREDIT,
            domain: String::new(),
            ipc: None,
        }
    }

    /// Credits a request or response of `bytes` costs.
    fn charge(bytes: u32) -> u32 {
        bytes.div_ceil(CREDIT).max(1)
    }

    /// Wait until the server has granted `n` credits. False if it never
    /// will: nothing is in flight that could bring more.
    fn need_credits(&mut self, n: u32) -> Result<bool> {
        while self.credits < n {
            if self.waiting.is_empty() {
                return Ok(false);
            }
            self.pump()?;
        }
        Ok(true)
    }

    /// Send requests as one transport message (several: a chain in which
    /// each works on the file the first opened). Their message ids.
    fn submit(&mut self, tid: u32, reqs: &[(u16, &[u8])], charge: u32) -> Result<Vec<u64>> {
        self.submit_data(tid, reqs, &[], charge)
    }

    /// The same, where the last request ends with `data`.
    fn submit_data(&mut self, tid: u32, reqs: &[(u16, &[u8])], data: &[u8], charge: u32) -> Result<Vec<u64>> {
        if !self.need_credits(charge * reqs.len() as u32)? {
            return Err(Error::Protocol("no credits"));
        }
        let sealed = self.sealer.is_some() && (self.encrypting || self.encrypted_trees.contains(&tid));
        let mut ids = Vec::new();
        let mut out: Vec<u8> = Vec::new();
        for (i, &(cmd, body)) in reqs.iter().enumerate() {
            let id = self.msg_id;
            // 2.0.2 has no charges: each request is one id, one credit.
            let cost = if self.dialect >= DIALECT_210 { charge } else { 1 };
            self.msg_id += cost as u64;
            self.credits -= cost;
            let ask = (CREDITS_WANTED.saturating_sub(self.credits)).max(cost) as u16;
            // Servers refuse a 3.1.1 tree connect that is not protected.
            let sign = !sealed
                && self.signer.is_some()
                && !matches!(cmd, NEGOTIATE | SESSION_SETUP)
                && (self.signing || cmd == TREE_CONNECT || (cmd == IOCTL && !self.validated));
            let mut h = Buf::new();
            h.bytes(b"\xfeSMB").u16(64).u16(if self.dialect >= DIALECT_210 { cost as u16 } else { 0 }).u32(0).u16(cmd).u16(ask);
            h.u32(if i > 0 { FLAGS_RELATED } else { 0 }).u32(0).u64(id).u32(0xFEFF).u32(tid).u64(self.session_id).zeros(16);
            h.bytes(body);
            if i + 1 < reqs.len() {
                h.align(8);
                let next = h.len() as u32;
                h.put_u32(20, next);
            }
            if sign {
                let data = if i + 1 < reqs.len() { &[] } else { data };
                self.signer.as_ref().unwrap().sign2(&mut h.0, data);
            }
            self.waiting.insert(id, Waiting { sealed, signed: sign });
            ids.push(id);
            if out.is_empty() {
                out = h.0;
            } else {
                out.extend_from_slice(&h.0);
            }
        }
        if matches!(reqs[0].0, NEGOTIATE | SESSION_SETUP) {
            self.preauth.add(&out);
        }
        if sealed {
            out = self.sealer.as_mut().unwrap().seal2(&out, data, if data.len() >= SPARE_MIN { self.spare.pop().unwrap_or_default() } else { Vec::new() });
            crate::send_frame(&mut *self.t, &out)?;
            self.keep(out);
        } else {
            out.splice(..0, crate::frame_head(out.len() + data.len()));
            self.t.send2(&out, data)?;
        }
        Ok(ids)
    }

    /// `v` is not needed any more.
    fn keep(&mut self, v: Vec<u8>) {
        if v.capacity() >= SPARE_MIN && self.spare.len() < SPARES {
            self.spare.push(v);
        }
    }

    /// Receive one transport message and sort its responses.
    fn pump(&mut self) -> Result<()> {
        let spare = &mut self.spare;
        let mut m = crate::recv_frame_in(&mut *self.t, |n| if n >= SPARE_MIN { spare.pop().unwrap_or_default() } else { Vec::new() })?;
        let sealed = m.len() >= 4 && &m[..4] == b"\xfdSMB";
        if sealed {
            let s = self.sealer.as_ref().ok_or(Error::Protocol("unexpected encryption"))?;
            m = s.open(m).ok_or(Error::Protocol("bad encryption"))?;
        }
        loop {
            if m.len() < 66 || &m[..4] != b"\xfeSMB" {
                return Err(Error::Protocol("not an SMB2 response"));
            }
            let next = u32_at(&m, 20) as usize;
            if next == 0 {
                return self.response(m, sealed);
            }
            if next < 66 || next >= m.len() {
                return Err(Error::Protocol("bad compound response"));
            }
            let rest = m.split_off(next);
            self.response(m, sealed)?;
            m = rest;
        }
    }

    fn response(&mut self, m: Vec<u8>, sealed: bool) -> Result<()> {
        let (status, id, flags) = (u32_at(&m, 8), u64_at(&m, 24), u32_at(&m, 16));
        if flags & FLAGS_SERVER_TO_REDIR == 0 {
            return Ok(());
        }
        if id == u64::MAX {
            if m.len() >= 64 + 44 && u16_at(&m, 12) == OPLOCK_BREAK && u16_at(&m, 64) == 44 {
                self.lease_break(&m)?;
            }
            return Ok(());
        }
        let Some(w) = self.waiting.get(&id) else { return Ok(()) };
        let interim = status == st::PENDING && flags & FLAGS_ASYNC != 0;
        if w.sealed && !sealed {
            return Err(Error::Protocol("response not encrypted"));
        }
        if w.signed && !sealed && !interim && !self.signer.as_ref().is_some_and(|s| s.verify(&m)) {
            // A server that has dropped the session can no longer sign.
            if !matches!(status, st::USER_SESSION_DELETED | st::NETWORK_SESSION_EXPIRED) {
                return Err(Error::Protocol("bad signature"));
            }
        }
        self.credits = self.credits.saturating_add(u16_at(&m, 14) as u32).min(8192);
        if !interim {
            self.waiting.remove(&id);
            self.arrived.insert(id, Resp { status, m });
        }
        Ok(())
    }

    /// The server takes a lease back (we only hold read leases, which need
    /// no answer; one that asks for it gets it).
    fn lease_break(&mut self, m: &[u8]) -> Result<()> {
        // (The whole body, or it is none.)
        let Ok(key) = <[u8; 16]>::try_from(slice(m, 64 + 8, 16)) else { return Err(Error::Protocol("short lease break")) };
        let (flags, new) = (u32_at(m, 64 + 4), u32_at(m, 64 + 28));
        self.broken.push(key);
        if flags & 1 != 0 && self.credits > 0 {
            let mut b = Buf::new();
            b.u16(36).u16(0).u32(0).bytes(&key).u32(new).u64(0);
            let id = self.submit(0, &[(OPLOCK_BREAK, &b.0)], 1)?[0];
            self.wait(id)?;
        }
        Ok(())
    }

    fn wait(&mut self, id: u64) -> Result<Resp> {
        loop {
            if let Some(r) = self.arrived.remove(&id) {
                return Ok(r);
            }
            self.pump()?;
        }
    }

    fn call(&mut self, cmd: u16, tid: u32, body: &[u8]) -> Result<Resp> {
        let id = self.submit(tid, &[(cmd, body)], 1)?[0];
        self.wait(id)
    }

    fn check(r: Resp, ok: &[u32]) -> Result<Resp> {
        if r.status != st::SUCCESS && !ok.contains(&r.status) {
            return Err(Error::Status(r.status));
        }
        Ok(r)
    }

    /// Call and fail on any status but success (and the ones in `ok`).
    fn ok(&mut self, cmd: u16, tid: u32, body: &[u8], ok: &[u32]) -> Result<Resp> {
        Self::check(self.call(cmd, tid, body)?, ok)
    }

    /// Send the SMB2 NEGOTIATE (2.0.2 up to `max_dialect`) and read the
    /// answer.
    pub fn negotiate(&mut self) -> Result<()> {
        self.offered = [DIALECT_202, DIALECT_210, DIALECT_300, DIALECT_302, DIALECT_311].into_iter().filter(|&d| d <= self.max_dialect).collect();
        let mut b = Buf::new();
        b.u16(36).u16(self.offered.len() as u16).u16(SIGNING_ENABLED).u16(0).u32(self.caps()).bytes(&self.client_guid.clone()).u64(0);
        for &d in &self.offered {
            b.u16(d);
        }
        if self.max_dialect >= DIALECT_311 {
            b.align(8);
            let at = 64 + b.len() as u32;
            b.put_u32(28, at);
            b.put_u16(32, 2);
            let mut salt = [0u8; 32];
            self.env.random(&mut salt);
            b.u16(CONTEXT_PREAUTH).u16(38).u32(0).u16(1).u16(32).u16(1).bytes(&salt).align(8);
            b.u16(CONTEXT_ENCRYPTION).u16(2 + 2 * CIPHERS.len() as u16).u32(0).u16(CIPHERS.len() as u16);
            for c in CIPHERS {
                b.u16(c);
            }
        }
        self.preauth = Preauth::new();
        // A wildcard answer to the SMB1 negotiate fixed no dialect.
        self.dialect = 0;
        let r = self.ok(NEGOTIATE, 0, &b.0, &[])?;
        self.preauth.add(&r.m);
        self.negotiated(&r.m)?;
        if self.dialect != DIALECT_WILDCARD && !self.offered.contains(&self.dialect) {
            return Err(Error::NoDialect);
        }
        Ok(())
    }

    fn caps(&self) -> u32 {
        if self.max_dialect >= DIALECT_300 { CAP_LEASING | CAP_LARGE_MTU | CAP_ENCRYPTION } else { 0 }
    }

    /// Take the dialect and limits from a NEGOTIATE response (also the
    /// one an SMB1 negotiate gets from an SMB2 server).
    pub fn negotiated(&mut self, m: &[u8]) -> Result<()> {
        let body = &m[64..];
        if u16_at(body, 0) != 65 || body.len() < 64 {
            return Err(Error::Protocol("bad negotiate response"));
        }
        self.server_mode = u16_at(body, 2);
        self.dialect = u16_at(body, 4);
        self.server_guid.copy_from_slice(&body[8..24]);
        self.server_caps = u32_at(body, 24);
        // One request may carry more than a credit's worth from 2.1 on.
        let most = if self.dialect >= DIALECT_210 && self.dialect != DIALECT_WILDCARD && self.server_caps & CAP_LARGE_MTU != 0 { MAX_IO } else { CREDIT };
        self.max_trans = u32_at(body, 28).clamp(4096, CREDIT);
        self.max_read = u32_at(body, 32).clamp(4096, most);
        self.max_write = u32_at(body, 36).clamp(4096, most);
        self.cipher = match self.dialect {
            DIALECT_300 | DIALECT_302 if self.server_caps & CAP_ENCRYPTION != 0 => AES128_CCM,
            _ => 0,
        };
        if self.dialect == DIALECT_311 {
            let (mut at, mut hashed) = (u32_at(body, 60) as usize, false);
            for _ in 0..u16_at(body, 6) {
                let (typ, len) = (u16_at(m, at), u16_at(m, at + 2) as usize);
                let d = slice(m, at + 8, len);
                match typ {
                    CONTEXT_PREAUTH => hashed = u16_at(d, 0) == 1 && u16_at(d, 4) == 1,
                    CONTEXT_ENCRYPTION if u16_at(d, 0) == 1 && CIPHERS.contains(&u16_at(d, 2)) => self.cipher = u16_at(d, 2),
                    _ => {}
                }
                at += (8 + len).next_multiple_of(8);
            }
            if !hashed {
                return Err(Error::Protocol("no preauthentication hash"));
            }
        }
        match self.dialect {
            DIALECT_202 | DIALECT_210 | DIALECT_300 | DIALECT_302 | DIALECT_311 | DIALECT_WILDCARD => Ok(()),
            _ => Err(Error::NoDialect),
        }
    }

    /// NTLMSSP logon in two SESSION_SETUP rounds.
    pub fn session_setup(&mut self, cred: &Credentials) -> Result<()> {
        let mode = if self.server_mode & SIGNING_REQUIRED != 0 { SIGNING_REQUIRED } else { SIGNING_ENABLED };
        let setup = |blob: &[u8]| {
            let mut b = Buf::new();
            b.u16(25).u8(0).u8(mode as u8).u32(0).u32(0).u16(64 + 24).u16(blob.len() as u16).u64(0).bytes(blob);
            b.0
        };
        let r = self.call(SESSION_SETUP, 0, &setup(&ntlm::spnego_init(&ntlm::negotiate())))?;
        if r.status != st::MORE_PROCESSING_REQUIRED {
            return Err(Error::Status(if r.status == 0 { st::LOGON_FAILURE } else { r.status }));
        }
        self.preauth.add(&r.m);
        self.session_id = u64_at(&r.m, 40);
        let blob = slice(&r.m, r.u16(4) as usize, r.u16(6) as usize);
        let ch = ntlm::parse_challenge(blob).ok_or(Error::Protocol("no NTLM challenge"))?;
        self.domain = ch.nb_domain.clone();
        let mut rnd = [0u8; 24];
        self.env.random(&mut rnd);
        let auth = ntlm::authenticate(cred, &ch, self.env.now(), &rnd);
        let r = self.call(SESSION_SETUP, 0, &setup(&ntlm::spnego_response(&auth.message)))?;
        if r.status != st::SUCCESS {
            self.session_id = 0;
            return Err(Error::Status(r.status));
        }
        let flags = r.u16(2);
        // Guest and anonymous sessions can neither sign nor encrypt.
        let guest = flags & (SESSION_GUEST | SESSION_NULL) != 0 || cred.anonymous();
        if guest {
            return if self.want_encrypt { Err(Error::Status(st::ACCESS_DENIED)) } else { Ok(()) };
        }
        let signer = secure::signer(self.dialect, &auth.session_key, &self.preauth);
        // The last response proves the server knows the password (and, in
        // 3.1.1, that nobody changed the negotiation).
        if !signer.verify(&r.m) && (self.dialect >= DIALECT_300 || u32_at(&r.m, 16) & FLAGS_SIGNED != 0) {
            return Err(Error::Protocol("logon response not signed"));
        }
        self.signer = Some(signer);
        self.validated = self.dialect == DIALECT_311;
        self.signing = self.server_mode & SIGNING_REQUIRED != 0;
        if self.cipher != 0 {
            self.sealer = Some(secure::sealer(self.dialect, self.cipher, &auth.session_key, &self.preauth, self.session_id, false));
        }
        self.encrypting = flags & SESSION_ENCRYPT != 0 || self.want_encrypt;
        if self.encrypting && self.sealer.is_none() {
            return Err(Error::NoDialect);
        }
        Ok(())
    }

    /// Before 3.1.1 somebody in between could have cut the dialects we
    /// offered: ask again, signed, and compare (FSCTL_VALIDATE_NEGOTIATE).
    fn validate(&mut self, tid: u32) -> Result<()> {
        if self.validated || self.signer.is_none() || self.max_dialect < DIALECT_300 || self.offered.is_empty() {
            return Ok(());
        }
        let mut d = Buf::new();
        d.u32(self.caps()).bytes(&self.client_guid).u16(SIGNING_ENABLED).u16(self.offered.len() as u16);
        for &x in &self.offered {
            d.u16(x);
        }
        let mut b = Buf::new();
        b.u16(57).u16(0).u32(FSCTL_VALIDATE_NEGOTIATE_INFO).bytes(&[0xff; 16]).u32(64 + 56).u32(d.len() as u32).u32(0).u32(0).u32(0);
        b.u32(24).u32(1).u32(0).bytes(&d.0);
        let r = self.call(IOCTL, tid, &b.0)?;
        // A server before 3.0 does not know the question; its refusal is
        // signed, so it is the server's own.
        if r.status == st::SUCCESS {
            let o = slice(&r.m, r.u32(32) as usize, r.u32(36) as usize);
            if o.len() < 24
                || u32_at(o, 0) != self.server_caps
                || o[4..20] != self.server_guid
                || u16_at(o, 20) != self.server_mode
                || u16_at(o, 22) != self.dialect
            {
                return Err(Error::Protocol("the negotiation was tampered with"));
            }
        } else if self.dialect >= DIALECT_300 {
            return Err(Error::Protocol("the negotiation cannot be checked"));
        }
        self.validated = true;
        Ok(())
    }

    fn tree_path(&self, share: &str) -> Vec<u8> {
        utf16(&alloc::format!("\\\\{}\\{}", self.server, share))
    }

    fn create_body(&self, path: &str, access: u32, attr: u32, share: u32, disp: u32, options: u32, lease: Option<[u8; 16]>) -> Vec<u8> {
        let name = utf16(path);
        let lease = lease.filter(|_| self.dialect >= DIALECT_210 && self.server_caps & CAP_LEASING != 0);
        let mut b = Buf::new();
        b.u16(57).u8(0).u8(if lease.is_some() { OPLOCK_LEASE } else { 0 }).u32(2).u64(0).u64(0);
        b.u32(access).u32(attr).u32(share).u32(disp).u32(options);
        b.u16(64 + 56).u16(name.len() as u16).u32(0).u32(0).bytes(&name);
        if let Some(key) = lease {
            let v2 = self.dialect >= DIALECT_300;
            b.align(8);
            let at = b.len();
            b.u32(0).u16(16).u16(4).u16(0).u16(24).u32(if v2 { 52 } else { 32 }).bytes(b"RqLs").u32(0);
            b.bytes(&key).u32(LEASE_READ).u32(0).u64(0);
            if v2 {
                b.zeros(16).u16(0).u16(0);
            }
            let n = (b.len() - at) as u32;
            b.put_u32(48, 64 + at as u32);
            b.put_u32(52, n);
        } else if name.is_empty() {
            b.u8(0);
        }
        b.0
    }

    fn created(r: &Resp) -> Opened {
        let action = match r.u32(4) {
            2 => Action::Created,
            0 | 3 => Action::Overwritten,
            _ => Action::Opened,
        };
        let attrs = FileAttrs {
            created: r.u64(8),
            accessed: r.u64(16),
            written: r.u64(24),
            changed: r.u64(32),
            alloc: r.u64(40),
            size: r.u64(48),
            attr: r.u32(56),
            ea_size: 0,
        };
        let mut file = FileId::default();
        if let Ok(f) = slice(&r.m, r.body(64), 16).try_into() {
            file.0 = f;
        }
        let mut leased = false;
        let mut ctx = slice(&r.m, r.u32(80) as usize, r.u32(84) as usize);
        while ctx.len() >= 16 {
            let name = slice(ctx, u16_at(ctx, 4) as usize, u16_at(ctx, 6) as usize);
            let data = slice(ctx, u16_at(ctx, 10) as usize, u32_at(ctx, 12) as usize);
            if name == b"RqLs" && r.m[64 + 2] == OPLOCK_LEASE {
                leased = u32_at(data, 16) & LEASE_READ != 0;
            }
            match u32_at(ctx, 0) as usize {
                0 => break,
                n => ctx = ctx.get(n..).unwrap_or(&[]),
            }
        }
        Opened { file, attrs, action, leased }
    }

    fn create(&mut self, tid: u32, path: &str, access: u32, attr: u32, share: u32, disp: u32, options: u32) -> Result<FileId> {
        let b = self.create_body(path, access, attr, share, disp, options, None);
        Ok(Self::created(&self.ok(CREATE, tid, &b, &[])?).file)
    }

    /// Open `path`, run the requests `reqs` (whose file id is
    /// [`RELATED`]) on it and close it, in one round trip. Their responses
    /// after the open's, or the open's failure.
    fn chain(&mut self, tid: u32, path: &str, access: u32, options: u32, reqs: &[(u16, &[u8])]) -> Result<(Opened, Vec<Resp>)> {
        let create = self.create_body(path, access | SYNCHRONIZE, 0, 7, 1, options, None);
        let close = Self::fid_body(24, RELATED);
        let mut all: Vec<(u16, &[u8])> = alloc::vec![(CREATE, &create[..])];
        all.extend_from_slice(reqs);
        all.push((CLOSE, &close));
        let ids = self.submit(tid, &all, 1)?;
        let mut r = Vec::new();
        for id in ids {
            r.push(self.wait(id)?);
        }
        let o = Self::created(&Self::check(r.remove(0), &[])?);
        Self::check(r.pop().unwrap(), &[])?;
        Ok((o, r))
    }

    fn fid_body(size: u16, f: FileId) -> Vec<u8> {
        let mut b = Buf::new();
        b.u16(size).u16(0).u32(0).bytes(&f.0);
        b.0
    }

    fn query_body(f: FileId, typ: u8, class: u8, out: u32) -> Vec<u8> {
        let mut b = Buf::new();
        b.u16(41).u8(typ).u8(class).u32(out).u16(0).u16(0).u32(0).u32(0).u32(if class == FILE_FULL_EA_INFORMATION { 1 } else { 0 }).bytes(&f.0).u8(0);
        b.0
    }

    fn query_info(&mut self, tid: u32, f: FileId, typ: u8, class: u8, out: u32) -> Result<Vec<u8>> {
        let r = self.ok(QUERY_INFO, tid, &Self::query_body(f, typ, class, out), &[st::BUFFER_OVERFLOW])?;
        Ok(slice(&r.m, r.u16(2) as usize, r.u32(4) as usize).to_vec())
    }

    fn set_info(&mut self, tid: u32, f: FileId, typ: u8, class: u8, data: &[u8]) -> Result<()> {
        let mut b = Buf::new();
        b.u16(33).u8(typ).u8(class).u32(data.len() as u32).u16(64 + 32).u16(0).u32(0).bytes(&f.0).bytes(data);
        self.ok(SET_INFO, tid, &b.0, &[])?;
        Ok(())
    }

    /// Open `path`, run `f` on the handle, close it whatever happened.
    fn with_open<R>(
        &mut self,
        tid: u32,
        path: &str,
        access: u32,
        options: u32,
        f: impl FnOnce(&mut Self, FileId) -> Result<R>,
    ) -> Result<R> {
        let fid = self.create(tid, path, access | SYNCHRONIZE, 0, 7, 1, options)?;
        let r = f(self, fid);
        let c = crate::Session::close(self, tid, fid);
        let v = r?;
        c?;
        Ok(v)
    }

    /// How much of `left` bytes the next request carries: at most `most`,
    /// and no more than the credits at hand pay for (0: none left).
    fn piece(&self, left: u32, most: u32) -> u32 {
        left.min(most).min(self.credits.saturating_mul(CREDIT))
    }

    fn lock_request(&mut self, tid: u32, f: FileId, off: u64, len: u64, flags: u32) -> Result<()> {
        let mut b = Buf::new();
        b.u16(48).u16(1).u32(0).bytes(&f.0).u64(off).u64(len).u32(flags).u32(0);
        self.ok(LOCK, tid, &b.0, &[])?;
        Ok(())
    }

    fn ipc(&mut self) -> Result<u32> {
        if let Some(t) = self.ipc {
            return Ok(t);
        }
        let t = crate::Session::tree_connect(self, "IPC$")?.id;
        self.ipc = Some(t);
        Ok(t)
    }

    /// One DCE/RPC call on a pipe of IPC$: write the request, read the
    /// whole response (FSCTL_PIPE_TRANSCEIVE, then READs while the server
    /// says there is more).
    fn transceive(&mut self, tid: u32, f: FileId, req: &[u8]) -> Result<Vec<u8>> {
        let mut b = Buf::new();
        b.u16(57).u16(0).u32(FSCTL_PIPE_TRANSCEIVE).bytes(&f.0).u32(64 + 56).u32(req.len() as u32).u32(0).u32(0).u32(0);
        b.u32(self.max_trans).u32(1).u32(0).bytes(req);
        let r = self.ok(IOCTL, tid, &b.0, &[st::BUFFER_OVERFLOW])?;
        let mut out = slice(&r.m, r.u32(32) as usize, r.u32(36) as usize).to_vec();
        let mut more = r.status == st::BUFFER_OVERFLOW;
        while more {
            let mut b = Buf::new();
            b.u16(49).u8(0x50).u8(0).u32(self.max_read).u64(0).bytes(&f.0).u32(0).u32(0).u32(0).u16(0).u16(0).u8(0);
            let r = self.ok(READ, tid, &b.0, &[st::BUFFER_OVERFLOW])?;
            out.extend_from_slice(slice(&r.m, r.u16(2) as u8 as usize, r.u32(4) as usize));
            more = r.status == st::BUFFER_OVERFLOW;
        }
        Ok(out)
    }
}

fn access_of(a: &OpenArgs) -> u32 {
    let mut m = FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    if a.read {
        m |= FILE_READ_DATA | FILE_READ_EA | READ_CONTROL;
    }
    if a.write {
        m |= FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES;
    }
    if a.delete {
        m |= DELETE;
    }
    m
}

/// FileFullEaInformation list to EAs.
pub fn parse_full_ea(b: &[u8]) -> Vec<Ea> {
    let mut v = Vec::new();
    let mut at = 0;
    while at + 8 <= b.len() {
        let next = u32_at(b, at) as usize;
        let (flags, nlen, vlen) = (b[at + 4], b[at + 5] as usize, u16_at(b, at + 6) as usize);
        let name = slice(b, at + 8, nlen).to_vec();
        let value = slice(b, at + 9 + nlen, vlen).to_vec();
        v.push(Ea { flags, name, value });
        if next == 0 {
            break;
        }
        at += next;
    }
    v
}

/// EAs as a FileFullEaInformation list.
pub fn full_ea(eas: &[Ea]) -> Vec<u8> {
    let mut b = Buf::new();
    for (i, e) in eas.iter().enumerate() {
        let start = b.len();
        b.u32(0).u8(e.flags).u8(e.name.len() as u8).u16(e.value.len() as u16).bytes(&e.name).u8(0).bytes(&e.value);
        if i + 1 < eas.len() {
            b.align(4);
            let next = (b.len() - start) as u32;
            b.put_u32(start, next);
        }
    }
    b.0
}

impl crate::Session for Smb2 {
    fn dialect(&self) -> &'static str {
        match self.dialect {
            DIALECT_311 => "SMB 3.1.1",
            DIALECT_302 => "SMB 3.0.2",
            DIALECT_300 => "SMB 3.0",
            DIALECT_210 => "SMB 2.1",
            _ => "SMB 2.0.2",
        }
    }

    fn encrypted(&self) -> bool {
        self.encrypting || !self.encrypted_trees.is_empty()
    }

    fn server_domain(&self) -> String {
        self.domain.clone()
    }

    fn max_io(&self) -> u32 {
        WINDOW
    }

    fn tree_connect(&mut self, share: &str) -> Result<Tree> {
        let p = self.tree_path(share);
        let mut b = Buf::new();
        b.u16(9).u16(0).u16(64 + 8).u16(p.len() as u16).bytes(&p);
        let r = self.ok(TREE_CONNECT, 0, &b.0, &[])?;
        let kind = match r.u16(2) as u8 {
            2 => ShareKind::Pipe,
            3 => ShareKind::Print,
            _ => ShareKind::Disk,
        };
        let id = u32_at(&r.m, 36);
        if r.u32(4) & SHARE_ENCRYPT != 0 && !self.encrypting {
            if self.sealer.is_none() {
                return Err(Error::Status(st::ACCESS_DENIED));
            }
            self.encrypted_trees.push(id);
        }
        self.validate(id)?;
        Ok(Tree { id, kind })
    }

    fn tree_disconnect(&mut self, tid: u32) -> Result<()> {
        self.ok(TREE_DISCONNECT, tid, &[4, 0, 0, 0], &[])?;
        self.encrypted_trees.retain(|&t| t != tid);
        if self.ipc == Some(tid) {
            self.ipc = None;
        }
        Ok(())
    }

    fn open(&mut self, tid: u32, path: &str, a: &OpenArgs) -> Result<Opened> {
        let options = match a.directory {
            Some(true) => FILE_DIRECTORY_FILE,
            Some(false) => FILE_NON_DIRECTORY_FILE,
            None => 0,
        };
        let share = a.share_read as u32 | (a.share_write as u32) << 1 | 4;
        let b = self.create_body(path, access_of(a), a.attr, share, a.disposition as u32, options, a.lease);
        Ok(Self::created(&self.ok(CREATE, tid, &b, &[])?))
    }

    fn close(&mut self, tid: u32, f: FileId) -> Result<()> {
        self.ok(CLOSE, tid, &Self::fid_body(24, f), &[])?;
        Ok(())
    }

    fn read(&mut self, tid: u32, f: FileId, off: u64, len: u32) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.read_to(tid, f, off, len, &mut out)?;
        Ok(out)
    }

    fn read_to(&mut self, tid: u32, f: FileId, off: u64, len: u32, out: &mut Vec<u8>) -> Result<()> {
        let len = len.min(WINDOW);
        let start = out.len();
        let (mut sent, mut end, mut failed) = (0u32, false, None);
        let mut flight: VecDeque<(u64, u32)> = VecDeque::new();
        loop {
            while sent < len && !end && failed.is_none() {
                let n = self.piece(len - sent, self.max_read);
                // Out of credits: take an answer first.
                if n == 0 && !flight.is_empty() {
                    break;
                }
                let mut b = Buf::new();
                b.u16(49).u8(0x50).u8(0).u32(n).u64(off.wrapping_add(sent as u64)).bytes(&f.0).u32(0).u32(0).u32(0).u16(0).u16(0).u8(0);
                flight.push_back((self.submit(tid, &[(READ, &b.0)], Self::charge(n))?[0], n));
                sent += n;
            }
            // Every answer is taken, whatever the others said.
            let Some((id, n)) = flight.pop_front() else { break };
            let r = self.wait(id)?;
            match r.status {
                _ if end || failed.is_some() => {}
                st::SUCCESS => {
                    let d = slice(&r.m, r.u16(2) as u8 as usize, r.u32(4).min(n) as usize);
                    end = d.len() < n as usize;
                    // (Room for all of it at once, if there is that much.)
                    out.reserve_exact(if end { d.len() } else { (len as usize + start).saturating_sub(out.len()).max(d.len()) });
                    out.extend_from_slice(d);
                }
                st::END_OF_FILE => end = true,
                e => failed = Some(e),
            }
            self.keep(r.m);
        }
        match failed {
            Some(e) if out.len() == start => Err(Error::Status(e)),
            _ => Ok(()),
        }
    }

    fn write(&mut self, tid: u32, f: FileId, off: u64, data: &[u8]) -> Result<u32> {
        if data.is_empty() {
            return Ok(0);
        }
        let data = &data[..data.len().min(WINDOW as usize)];
        let (mut sent, mut done, mut failed) = (0usize, 0u32, None);
        let mut short = false;
        let mut flight: VecDeque<(u64, u32)> = VecDeque::new();
        loop {
            while failed.is_none() && !short && sent < data.len() {
                let n = self.piece((data.len() - sent) as u32, self.max_write) as usize;
                if n == 0 && !flight.is_empty() {
                    break;
                }
                let mut b = Buf::new();
                b.u16(49).u16(64 + 48).u32(n as u32).u64(off.wrapping_add(sent as u64)).bytes(&f.0).u32(0).u32(0).u16(0).u16(0).u32(0);
                flight.push_back((self.submit_data(tid, &[(WRITE, &b.0)], &data[sent..sent + n], Self::charge(n as u32))?[0], n as u32));
                sent += n;
            }
            let Some((id, n)) = flight.pop_front() else { break };
            let r = self.wait(id)?;
            if failed.is_some() || short {
                continue;
            }
            if r.status != st::SUCCESS {
                failed = Some(r.status);
                continue;
            }
            done += r.u32(4).min(n);
            short = r.u32(4) < n;
        }
        match failed {
            Some(e) if done == 0 => Err(Error::Status(e)),
            _ => Ok(done),
        }
    }

    fn lock(&mut self, tid: u32, f: FileId, off: u64, len: u64, shared: bool) -> Result<()> {
        self.lock_request(tid, f, off, len, if shared { LOCK_SHARED } else { LOCK_EXCLUSIVE } | LOCK_FAIL_IMMEDIATELY)
    }

    fn unlock(&mut self, tid: u32, f: FileId, off: u64, len: u64) -> Result<()> {
        self.lock_request(tid, f, off, len, LOCK_UNLOCK)
    }

    fn broken_leases(&mut self) -> Result<Vec<[u8; 16]>> {
        while self.t.pending() {
            self.pump()?;
        }
        Ok(core::mem::take(&mut self.broken))
    }

    fn flush(&mut self, tid: u32, f: FileId) -> Result<()> {
        self.ok(FLUSH, tid, &Self::fid_body(24, f), &[])?;
        Ok(())
    }

    fn stat(&mut self, tid: u32, f: FileId) -> Result<FileAttrs> {
        let b = self.query_info(tid, f, INFO_FILE, FILE_NETWORK_OPEN_INFORMATION, 56)?;
        let mut a = FileAttrs {
            created: u64_at(&b, 0),
            accessed: u64_at(&b, 8),
            written: u64_at(&b, 16),
            changed: u64_at(&b, 24),
            alloc: u64_at(&b, 32),
            size: u64_at(&b, 40),
            attr: u32_at(&b, 48),
            ea_size: 0,
        };
        if let Ok(e) = self.query_info(tid, f, INFO_FILE, FILE_EA_INFORMATION, 4) {
            a.ea_size = u32_at(&e, 0);
        }
        Ok(a)
    }

    fn stat_path(&mut self, tid: u32, path: &str) -> Result<FileAttrs> {
        let q = Self::query_body(RELATED, INFO_FILE, FILE_EA_INFORMATION, 4);
        let (o, r) = self.chain(tid, path, FILE_READ_ATTRIBUTES | FILE_READ_EA, 0, &[(QUERY_INFO, &q)])?;
        let mut a = o.attrs;
        if r[0].status == st::SUCCESS {
            a.ea_size = u32_at(slice(&r[0].m, r[0].u16(2) as usize, r[0].u32(4) as usize), 0);
        }
        Ok(a)
    }

    fn list(&mut self, tid: u32, dir: &str, pattern: &str) -> Result<Vec<DirEntry>> {
        let pat = utf16(pattern);
        let out_len = self.max_trans;
        self.with_open(tid, dir, FILE_READ_DATA | FILE_READ_ATTRIBUTES, FILE_DIRECTORY_FILE, |s, f| {
            let mut v = Vec::new();
            let mut flags = 1u8; // RESTART_SCANS
            loop {
                let mut b = Buf::new();
                b.u16(33).u8(FILE_FULL_DIRECTORY_INFORMATION).u8(flags).u32(0).bytes(&f.0).u16(64 + 32).u16(pat.len() as u16).u32(out_len).bytes(&pat);
                let r = s.call(QUERY_DIRECTORY, tid, &b.0)?;
                match r.status {
                    st::SUCCESS => {}
                    st::NO_MORE_FILES | st::NO_SUCH_FILE => break,
                    e => return Err(Error::Status(e)),
                }
                flags = 0;
                let buf = slice(&r.m, r.u16(2) as usize, r.u32(4) as usize);
                let mut at = 0;
                while at + 68 <= buf.len() {
                    let next = u32_at(buf, at) as usize;
                    let name = from_utf16(slice(buf, at + 68, u32_at(buf, at + 60) as usize));
                    if name != "." && name != ".." {
                        v.push(DirEntry {
                            name,
                            attrs: FileAttrs {
                                created: u64_at(buf, at + 8),
                                accessed: u64_at(buf, at + 16),
                                written: u64_at(buf, at + 24),
                                changed: u64_at(buf, at + 32),
                                size: u64_at(buf, at + 40),
                                alloc: u64_at(buf, at + 48),
                                attr: u32_at(buf, at + 56),
                                ea_size: u32_at(buf, at + 64),
                            },
                        });
                    }
                    if next == 0 {
                        break;
                    }
                    at += next;
                }
            }
            Ok(v)
        })
    }

    fn set_basic(&mut self, tid: u32, f: FileId, sb: &SetBasic) -> Result<()> {
        let attr = sb.attr.map_or(0, |a| if a == 0 { crate::attr::NORMAL } else { a });
        let mut b = Buf::new();
        b.u64(sb.created).u64(sb.accessed).u64(sb.written).u64(0).u32(attr).u32(0);
        self.set_info(tid, f, INFO_FILE, FILE_BASIC_INFORMATION, &b.0)
    }

    fn set_basic_path(&mut self, tid: u32, path: &str, sb: &SetBasic) -> Result<()> {
        self.with_open(tid, path, FILE_WRITE_ATTRIBUTES | FILE_READ_ATTRIBUTES, 0, |s, f| s.set_basic(tid, f, sb))
    }

    fn set_size(&mut self, tid: u32, f: FileId, size: u64) -> Result<()> {
        self.set_info(tid, f, INFO_FILE, FILE_END_OF_FILE_INFORMATION, &size.to_le_bytes())
    }

    fn mkdir(&mut self, tid: u32, path: &str) -> Result<()> {
        let f = self.create(tid, path, FILE_READ_ATTRIBUTES | SYNCHRONIZE, 0, 7, 2, FILE_DIRECTORY_FILE)?;
        self.close(tid, f)
    }

    fn rmdir(&mut self, tid: u32, path: &str) -> Result<()> {
        let f = self.create(tid, path, DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE, 0, 7, 1, FILE_DIRECTORY_FILE)?;
        let r = self.set_info(tid, f, INFO_FILE, FILE_DISPOSITION_INFORMATION, &[1]);
        let c = self.close(tid, f);
        r?;
        c
    }

    fn delete(&mut self, tid: u32, path: &str) -> Result<()> {
        self.chain(tid, path, DELETE | FILE_READ_ATTRIBUTES, FILE_NON_DIRECTORY_FILE | FILE_DELETE_ON_CLOSE, &[])?;
        Ok(())
    }

    fn rename(&mut self, tid: u32, from: &str, to: &str) -> Result<()> {
        let name = utf16(to);
        let mut b = Buf::new();
        b.u8(0).zeros(7).u64(0).u32(name.len() as u32).bytes(&name);
        self.with_open(tid, from, DELETE | FILE_READ_ATTRIBUTES, 0, |s, f| s.set_info(tid, f, INFO_FILE, FILE_RENAME_INFORMATION, &b.0))
    }

    fn fs_size(&mut self, tid: u32) -> Result<FsSize> {
        let q = Self::query_body(RELATED, INFO_FILESYSTEM, FS_SIZE_INFORMATION, 24);
        let (_, mut r) = self.chain(tid, "", FILE_READ_ATTRIBUTES, 0, &[(QUERY_INFO, &q)])?;
        let r = Self::check(r.remove(0), &[])?;
        let b = slice(&r.m, r.u16(2) as usize, r.u32(4) as usize);
        Ok(FsSize { total_units: u64_at(b, 0), free_units: u64_at(b, 8), sectors_per_unit: u32_at(b, 16), bytes_per_sector: u32_at(b, 20) })
    }

    fn eas(&mut self, tid: u32, path: &str) -> Result<Vec<Ea>> {
        let out = self.max_trans;
        self.with_open(tid, path, FILE_READ_EA | FILE_READ_ATTRIBUTES, 0, |s, f| {
            match s.query_info(tid, f, INFO_FILE, FILE_FULL_EA_INFORMATION, out) {
                Ok(b) => Ok(parse_full_ea(&b)),
                Err(Error::Status(st::NO_EAS_ON_FILE)) => Ok(Vec::new()),
                Err(e) => Err(e),
            }
        })
    }

    fn set_eas(&mut self, tid: u32, path: &str, eas: &[Ea]) -> Result<()> {
        if eas.is_empty() {
            return Ok(());
        }
        let data = full_ea(eas);
        self.with_open(tid, path, FILE_WRITE_EA | FILE_READ_ATTRIBUTES, 0, |s, f| s.set_info(tid, f, INFO_FILE, FILE_FULL_EA_INFORMATION, &data))
    }

    fn shares(&mut self) -> Result<Vec<ShareInfo>> {
        let tid = self.ipc()?;
        let f = self.create(tid, "srvsvc", FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE, 0, 3, 1, 0)?;
        let server = self.server.clone();
        let r = (|| {
            let ack = self.transceive(tid, f, &crate::rpc::bind_srvsvc(1))?;
            crate::rpc::check_bind_ack(&ack)?;
            let resp = self.transceive(tid, f, &crate::rpc::net_share_enum(2, &server))?;
            crate::rpc::parse_share_enum(&resp)
        })();
        let _ = self.close(tid, f);
        r
    }

    fn servers(&mut self, _domain: Option<&str>, _typ: u32) -> Result<Vec<ServerInfo>> {
        Ok(Vec::new())
    }

    fn echo(&mut self) -> Result<()> {
        self.ok(ECHO, 0, &[4, 0, 0, 0], &[])?;
        Ok(())
    }

    fn logoff(&mut self) -> Result<()> {
        self.ok(LOGOFF, 0, &[4, 0, 0, 0], &[])?;
        self.session_id = 0;
        Ok(())
    }
}
