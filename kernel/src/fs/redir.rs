//! The LAN requester's redirector: network drives, UNC paths and
//! redirected printer ports on SMB servers (`crates/smb`), the role of
//! IBM's NETWKSTA.200 and its "LAN" file system.
//!
//! * The requester is started (`start`) with this machine's NetBIOS name,
//!   its workgroup and options; `logon` sets the user name, password and
//!   domain sessions use.
//! * A [`Server`] holds one SMB session behind a sleeping lock: every
//!   operation is a request/response pair on it, so the I/O sleeps in the
//!   socket layer and other threads run meanwhile. A transport failure
//!   (or a session the server dropped) reconnects once and retries; open
//!   files reopen themselves, and take their locks again, after a
//!   reconnect. Sharing modes and byte-range locks are the server's.
//! * Files are opened with a read lease where the server gives one, and
//!   what is read is kept as long as it lasts (redircache.rs). A thread per
//!   server reads ahead of programs that read from front to back.
//! * [`RedirFs`] is the file system of one share: mounted on a drive by
//!   NET USE, or made for `\\SERVER\SHARE` paths (path.rs maps each share
//!   named in a UNC path to a pseudo-drive from [`UNC_BASE`] up).
//! * Uses (`use_add`, `use_del`, `uses`): drives, LPT1-LPT9 and
//!   deviceless connections, what NetUseAdd/Del/Enum report.
//! * Names resolve through dotted quads, LMHOSTS, NBNS (a WINS server, or
//!   a broadcast) and DNS; port 445 is tried first, then the NetBIOS
//!   session service on 139.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use smb::{Credentials, Disposition, OpenArgs, Session, Transport};
use tcpip::{Endpoint, Ipv4};

use super::redircache::{Ahead, FileCache, Waited, BLOCK};
use super::{attr, mode, Ea, FileInfo, FileSystem, FsFile, SetInfo, Stamp, VolumeInfo};
use crate::net::socket;
use crate::sync::{Mutex, SpinLock};
use crate::task::thread::Thread;
use crate::task::{sched, WaitQueue};

/// Pseudo-drives for `\\SERVER\SHARE` paths start here.
pub const UNC_BASE: u8 = 32;

// Errors the requester reports beyond the file system's.
pub const ERROR_BAD_NETPATH: u32 = 53;
pub const ERROR_BAD_NET_NAME: u32 = 67;
pub const ERROR_ALREADY_ASSIGNED: u32 = 85;
pub const ERROR_INVALID_PASSWORD: u32 = 86;
pub const ERROR_UNEXP_NET_ERR: u32 = 59;
pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_INVALID_DRIVE: u32 = 15;
pub const ERROR_FILE_NOT_FOUND: u32 = 2;
pub const ERROR_NOT_SUPPORTED: u32 = 50;
pub const NERR_WKSTA_NOT_STARTED: u32 = 2138;
pub const NERR_USE_NOT_FOUND: u32 = 2250;
pub const NERR_OPEN_FILES: u32 = 2401;
pub const NERR_BAD_DEV: u32 = 2341;
pub const NERR_NAME_NOT_FOUND: u32 = 2273;

/// How long connecting to a server may take, and a request.
const CONNECT_MS: u64 = 6000;
const REQUEST_S: u32 = 45;
/// TCP buffers of a connection.
const WINDOW: u32 = 512 << 10;

// ---- Configuration ----

#[derive(Clone, Default)]
pub struct Config {
    pub started: bool,
    /// This machine's NetBIOS name and its workgroup/domain.
    pub computer: String,
    pub workgroup: String,
    /// The logged-on user (empty: none; servers see a guest).
    pub user: String,
    pub password: String,
    pub domain: String,
    /// WINS server (and port, 137 normally) for NBNS queries; None:
    /// broadcast.
    pub wins: Option<(Ipv4, u16)>,
    pub smb_port: u16,
    pub nb_port: u16,
    /// The LMHOSTS file.
    pub lmhosts: String,
    /// Use only encrypted sessions (SMB 3).
    pub encrypt: bool,
    /// Do not ask with mDNS and WS-Discovery.
    pub no_discovery: bool,
    /// The client runs in a process of its own (redirproc.rs): the default.
    pub process: bool,
    /// Extra workgroups to browse (OTHDOMAINS).
    pub other_domains: Vec<String>,
}

static CONFIG: SpinLock<Option<Config>> = SpinLock::new(None);

/// The requester's administration (start, stop, logon, NET USE add and
/// delete): one at a time, held across the network I/O of a use, so a
/// check (the letter is free, the last use of a server goes) stays true
/// until it is acted on. Taken before fs::MOUNTING and the servers'
/// connections.
static ADMIN: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

pub fn config() -> Option<Config> {
    CONFIG.lock().clone().filter(|c| c.started)
}

/// Start the requester. `opts`: `key=value` separated by `;`: wins=a.b.c.d[:port],
/// smbport=, nbport=, lmhosts=path, othdomains=a,b, encrypt=, discovery=,
/// process=.
pub fn start(computer: &str, workgroup: &str, opts: &str) -> Result<(), u32> {
    let _a = ADMIN.lock();
    let mut c = Config {
        started: true,
        computer: smb::wire::upper(computer),
        workgroup: smb::wire::upper(workgroup),
        smb_port: 445,
        nb_port: 139,
        lmhosts: String::from("C:\\MPTN\\ETC\\LMHOSTS"),
        process: true,
        ..Default::default()
    };
    if let Some(old) = CONFIG.lock().as_ref() {
        c.user = old.user.clone();
        c.password = old.password.clone();
        c.domain = old.domain.clone();
    }
    for kv in opts.split(';') {
        let Some((k, v)) = kv.split_once('=') else { continue };
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "wins" if !v.is_empty() => {
                let (a, p) = v.split_once(':').unwrap_or((v, "137"));
                if let Some(ip) = smb::netbios::parse_ipv4(a) {
                    c.wins = Some((Ipv4(ip), p.parse().unwrap_or(137)));
                }
            }
            "smbport" => c.smb_port = v.parse().unwrap_or(445),
            "nbport" => c.nb_port = v.parse().unwrap_or(139),
            "lmhosts" if !v.is_empty() => c.lmhosts = v.to_string(),
            "encrypt" => c.encrypt = matches!(v.to_ascii_lowercase().as_str(), "yes" | "1" | "on" | "required"),
            "discovery" => c.no_discovery = matches!(v.to_ascii_lowercase().as_str(), "no" | "0" | "off"),
            "process" => c.process = !matches!(v.to_ascii_lowercase().as_str(), "no" | "0" | "off"),
            "othdomains" => c.other_domains = v.split(',').map(|s| smb::wire::upper(s.trim())).filter(|s| !s.is_empty()).collect(),
            _ => {}
        }
    }
    crate::println!("requester: started as {} in {}", c.computer, c.workgroup);
    *CONFIG.lock() = Some(c);
    Ok(())
}

/// Stop the requester: every use is deleted, every session ends.
pub fn stop() {
    let _a = ADMIN.lock();
    let all: Vec<Use> = USES.lock().drain(..).collect();
    for u in all {
        if let Local::Drive(d) = u.local {
            super::unmount(d);
        }
    }
    let servers: Vec<Arc<Server>> = SERVERS.lock().values().cloned().collect();
    for s in servers {
        s.disconnect();
    }
    SERVERS.lock().clear();
    super::redirproc::dismiss();
    if let Some(c) = CONFIG.lock().as_mut() {
        c.started = false;
        // Stopping logs the user off.
        c.user.clear();
        c.password.clear();
        c.domain.clear();
    }
}

/// LOGON (user, password, domain) or LOGOFF (empty user).
pub fn logon(user: &str, password: &str, domain: &str) -> Result<(), u32> {
    let _a = ADMIN.lock();
    let mut g = CONFIG.lock();
    let c = g.as_mut().filter(|c| c.started).ok_or(NERR_WKSTA_NOT_STARTED)?;
    c.user = user.to_string();
    c.password = password.to_string();
    c.domain = if domain.is_empty() { c.workgroup.clone() } else { smb::wire::upper(domain) };
    Ok(())
}

// ---- Transport ----

/// A TCP connection of the redirector (sockets owned by no process).
pub struct Tcp(u32);

pub const OWNER: u32 = 0;
/// Data that goes with a message's header.
const HEAD: usize = 32 << 10;

impl Tcp {
    /// The socket, which the caller closes from now on.
    pub fn take(self) -> u32 {
        core::mem::ManuallyDrop::new(self).0
    }
}

impl Transport for Tcp {
    fn send(&mut self, d: &[u8]) -> smb::Result<()> {
        let mut at = 0;
        while at < d.len() {
            match socket::send(OWNER, self.0, &d[at..], 0, None) {
                Ok(0) => return Err(smb::Error::Closed),
                Ok(n) => at += n,
                Err(e) => return Err(smb::Error::Io(e)),
            }
        }
        Ok(())
    }
    fn recv(&mut self, b: &mut [u8]) -> smb::Result<usize> {
        socket::recv_into(OWNER, self.0, b).map_err(smb::Error::Io)
    }
    fn send2(&mut self, a: &[u8], b: &[u8]) -> smb::Result<()> {
        // The first packets have some of both; the rest goes as it is.
        let n = b.len().min(HEAD);
        self.send(&[a, &b[..n]].concat())?;
        self.send(&b[n..])
    }
    fn pending(&mut self) -> bool {
        socket::select(OWNER, &mut [self.0], 1, 0, 0).is_ok_and(|n| n > 0)
    }
}

impl Drop for Tcp {
    fn drop(&mut self) {
        let _ = socket::close(OWNER, self.0);
    }
}

pub struct KEnv;

impl smb::Env for KEnv {
    fn now(&self) -> u64 {
        smb::FILETIME_1970 + crate::rtc::utc_ms() * 10_000
    }
    fn random(&self, b: &mut [u8]) {
        let n = crate::chardev::random_fill(b);
        let mut x = crate::irq::uptime_ms() ^ 0x9e37_79b9_7f4a_7c15 ^ crate::rtc::now_ms().rotate_left(17);
        for v in &mut b[n..] {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *v = x as u8;
        }
    }
}

fn timeval(secs: u32) -> [u8; 8] {
    let mut t = [0u8; 8];
    t[..4].copy_from_slice(&secs.to_le_bytes());
    t
}

/// A TCP connection to `ep`, or None after CONNECT_MS.
fn tcp_connect(ep: Endpoint) -> Result<Tcp, u32> {
    let s = socket::create(OWNER, socket::AF_INET, socket::SOCK_STREAM, 0)?;
    let t = Tcp(s);
    socket::ioctl(OWNER, s, socket::FIONBIO, 1)?;
    // Several requests and answers are under way at once.
    for opt in [socket::SO_RCVBUF, socket::SO_SNDBUF] {
        socket::set_option(OWNER, s, socket::SOL_SOCKET, opt, &WINDOW.to_le_bytes())?;
    }
    socket::set_option(OWNER, s, socket::IPPROTO_TCP, socket::TCP_NODELAY, &1u32.to_le_bytes())?;
    match socket::connect(OWNER, s, ep) {
        Ok(()) => {}
        Err(socket::EINPROGRESS) => {
            let mut set = [s];
            let n = socket::select(OWNER, &mut set, 0, 1, CONNECT_MS as i32)?;
            if n == 0 {
                return Err(60); // ETIMEDOUT
            }
            let e = socket::get_option(OWNER, s, socket::SOL_SOCKET, socket::SO_ERROR)?;
            let e = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
            if e != 0 {
                return Err(e);
            }
        }
        Err(e) => return Err(e),
    }
    socket::ioctl(OWNER, s, socket::FIONBIO, 0)?;
    socket::set_option(OWNER, s, socket::SOL_SOCKET, socket::SO_RCVTIMEO, &timeval(REQUEST_S))?;
    socket::set_option(OWNER, s, socket::SOL_SOCKET, socket::SO_SNDTIMEO, &timeval(REQUEST_S))?;
    Ok(t)
}

// ---- Names ----

/// What others sent to name queries and discovery, read here or in the
/// client's process.
mod read {
    use alloc::string::String;
    use alloc::vec::Vec;

    use smb::discover::{self, Device, Found};
    use smb::netbios::{self, NodeName};
    use smb::remote::asks;

    use crate::fs::redirproc::datagram;

    fn away() -> bool {
        super::config().is_some_and(|c| c.process)
    }

    pub fn name_answer(p: &[u8], id: u16) -> Option<Vec<[u8; 4]>> {
        if away() { asks::name_answer(&datagram, p, id) } else { netbios::parse_query_response(p, id) }
    }
    pub fn node_status(p: &[u8], id: u16) -> Option<Vec<NodeName>> {
        if away() { asks::node_status(&datagram, p, id) } else { netbios::parse_node_status(p, id) }
    }
    pub fn mdns_servers(p: &[u8], id: u16, from: [u8; 4]) -> Vec<Found> {
        if away() { asks::mdns_servers(&datagram, p, id, from) } else { discover::mdns_servers(p, id, from) }
    }
    pub fn mdns_addr(p: &[u8], id: u16, host: &str) -> Option<[u8; 4]> {
        if away() { asks::mdns_addr(&datagram, p, id, host) } else { discover::mdns_addr(p, id, host) }
    }
    pub fn wsd_devices(p: &[u8], messages: &[String], from: [u8; 4]) -> Vec<Device> {
        if away() { asks::wsd_devices(&datagram, p, messages, from) } else { discover::wsd_devices(&String::from_utf8_lossy(p), messages, from) }
    }
    pub fn wsd_computer(p: &[u8], from: [u8; 4]) -> Option<Found> {
        if away() { asks::wsd_computer(&datagram, p, from) } else { discover::wsd_computer(p, from) }
    }
}

fn lmhosts(c: &Config) -> Vec<smb::netbios::LmHost> {
    super::read_file(&c.lmhosts).map(|d| smb::netbios::parse_lmhosts(&String::from_utf8_lossy(&d))).unwrap_or_default()
}

/// One NBNS exchange: send `q` to `to`, collect what `parse` accepts until
/// `ms` pass (all answers for a broadcast, the first otherwise).
fn nbns<T>(q: &[u8], to: Endpoint, ms: u32, all: bool, mut parse: impl FnMut(&[u8], Endpoint) -> Option<T>) -> Vec<T> {
    let mut out = Vec::new();
    let Ok(s) = socket::create(OWNER, socket::AF_INET, socket::SOCK_DGRAM, 0) else { return out };
    let _ = socket::set_option(OWNER, s, socket::SOL_SOCKET, socket::SO_BROADCAST, &1u32.to_le_bytes());
    let deadline = crate::irq::uptime_ms() + ms as u64;
    if socket::send(OWNER, s, q, 0, Some(to)).is_ok() {
        loop {
            let left = deadline.saturating_sub(crate::irq::uptime_ms());
            if left == 0 {
                break;
            }
            let mut set = [s];
            if socket::select(OWNER, &mut set, 1, 0, left as i32).unwrap_or(0) == 0 {
                break;
            }
            let Ok((p, from)) = socket::recv(OWNER, s, 1500, 0) else { break };
            if let Some(v) = parse(&p, from) {
                out.push(v);
                if !all {
                    break;
                }
            }
        }
    }
    let _ = socket::close(OWNER, s);
    out
}

static NB_ID: AtomicU32 = AtomicU32::new(0x5200);

fn nb_id() -> u16 {
    NB_ID.fetch_add(1, Ordering::Relaxed) as u16
}

/// NBNS name query: through WINS, else a broadcast.
pub fn nbns_query(c: &Config, name: &str, typ: u8) -> Option<Ipv4> {
    wait_network();
    let id = nb_id();
    let (to, bcast) = match c.wins {
        Some((a, p)) => (Endpoint::new(a, p), false),
        None => (Endpoint::new(Ipv4::BROADCAST, 137), true),
    };
    let q = smb::netbios::name_query(id, name, typ, bcast);
    for _ in 0..3 {
        // RFC 1002: BCAST_REQ_RETRY_TIMEOUT is 250 ms.
        let r = nbns(&q, to, if bcast { 250 } else { 800 }, false, |p, _| read::name_answer(p, id).and_then(|v| v.first().copied()));
        if let Some(a) = r.first() {
            return Some(Ipv4(*a));
        }
    }
    None
}

/// NBNS node status of the node at `addr`: its names.
pub fn node_status(c: &Config, addr: Ipv4) -> Vec<smb::netbios::NodeName> {
    let id = nb_id();
    let port = c.wins.map_or(137, |w| w.1);
    let q = smb::netbios::node_status_query(id);
    nbns(&q, Endpoint::new(addr, port), 1000, false, |p, _| read::node_status(p, id)).into_iter().next().unwrap_or_default()
}

/// Wait (up to 30 s) until an interface has an address: right after
/// boot DHCP may not be done yet.
fn wait_network() {
    for _ in 0..300 {
        let up = (1..8).filter_map(crate::net::iface_info).any(|i| i.addr != Ipv4::UNSPECIFIED && i.flags & 1 != 0);
        if up || !crate::net::running() || crate::net::nic_count() == 0 {
            return;
        }
        crate::task::sched::sleep_ms(100);
    }
}

/// The address of server `name`.
pub fn resolve(c: &Config, name: &str) -> Result<Ipv4, u32> {
    wait_network();
    if let Some(a) = smb::netbios::parse_ipv4(name) {
        return Ok(Ipv4(a));
    }
    let up = smb::wire::upper(name);
    // This machine's own server.
    if up == c.computer || up == "LOCALHOST" {
        return Ok(Ipv4([127, 0, 0, 1]));
    }
    if let Some(h) = lmhosts(c).into_iter().find(|h| h.name == up) {
        return Ok(Ipv4(h.addr));
    }
    {
        let f = FOUND.lock();
        if crate::irq::uptime_ms() < f.0 + KNOWN_MS {
            if let Some(f) = f.1.iter().find(|f| f.name == up) {
                return Ok(Ipv4(f.addr));
            }
        }
    }
    if !name.contains('.') {
        if let Some(a) = nbns_query(c, name, smb::netbios::SERVER) {
            return Ok(a);
        }
    }
    let local = up.ends_with(".LOCAL");
    if !local {
        if let Some(a) = socket::resolve(name).ok().and_then(|v| v.first().copied()) {
            return Ok(a);
        }
    }
    if !c.no_discovery && (local || !name.contains('.')) {
        if let Some(a) = mdns_query(name) {
            return Ok(a);
        }
    }
    Err(ERROR_BAD_NETPATH)
}

// ---- Discovery ----

/// The servers the last round of [`discover`] found, and when (uptime).
static FOUND: SpinLock<(u64, Vec<smb::discover::Found>)> = SpinLock::new((0, Vec::new()));
/// One round at a time: who waited takes its result.
static DISCOVERY: crate::sync::Mutex<()> = crate::sync::Mutex::new(());
/// How long a round's answers stand for another NET VIEW.
const FRESH_MS: u64 = 30_000;
/// How long they stand for the machines' addresses.
const KNOWN_MS: u64 = 600_000;
/// How long answers are waited for; both protocols let the answering
/// machine wait up to half a second (so that not all talk at once).
const ANSWERS_MS: u64 = 1300;
/// Devices asked for their description in one round, and the time for all.
const MAX_DEVICES: usize = 64;
const DESCRIBE_MS: u64 = 4000;

fn udp() -> Option<Tcp> {
    socket::create(OWNER, socket::AF_INET, socket::SOCK_DGRAM, 0).ok().map(Tcp)
}

fn group((a, port): ([u8; 4], u16)) -> Endpoint {
    Endpoint::new(Ipv4(a), port)
}

/// mDNS: the address of `name`.local.
fn mdns_query(name: &str) -> Option<Ipv4> {
    let id = nb_id();
    let q = smb::discover::mdns_host(id, name);
    let to = group(smb::discover::MDNS_GROUP);
    (0..2).find_map(|_| nbns(&q, to, 500, false, |p, _| read::mdns_addr(p, id, name)).first().map(|a| Ipv4(*a)))
}

fn new_uuid() -> String {
    let mut b = [0u8; 16];
    smb::Env::random(&KEnv, &mut b);
    smb::discover::uuid(b)
}

/// Ask a WS-Discovery device what it is, until uptime `end`.
fn describe(d: &smb::discover::Device, me: &str, end: u64) -> Option<smb::discover::Found> {
    let s = socket::create(OWNER, socket::AF_INET, socket::SOCK_STREAM, 0).ok()?;
    let t = Tcp(s);
    let ready = |write: bool| {
        let left = end.min(crate::irq::uptime_ms() + 1000).saturating_sub(crate::irq::uptime_ms());
        socket::select(OWNER, &mut [s], !write as usize, write as usize, left as i32).is_ok_and(|n| n > 0)
    };
    socket::ioctl(OWNER, s, socket::FIONBIO, 1).ok()?;
    match socket::connect(OWNER, s, Endpoint::new(Ipv4(d.addr), d.port)) {
        Err(socket::EINPROGRESS) if ready(true) => {}
        Ok(()) => {}
        _ => return None,
    }
    let q = smb::discover::wsd_get(d, &new_uuid(), me);
    socket::send(OWNER, t.0, q.as_bytes(), 0, None).ok().filter(|&n| n == q.len())?;
    let mut answer = Vec::new();
    while answer.len() < 64 << 10 && ready(false) {
        match socket::recv(OWNER, s, 4096, 0) {
            Ok((v, _)) if !v.is_empty() => answer.extend_from_slice(&v),
            _ => break,
        }
        if let Some(f) = read::wsd_computer(&answer, d.addr) {
            return Some(f);
        }
    }
    read::wsd_computer(&answer, d.addr)
}

/// The file servers that answer mDNS and WS-Discovery: Windows, Macs,
/// Samba with Avahi or wsdd. Nothing is logged on to.
pub fn discover(c: &Config) -> Vec<smb::discover::Found> {
    if c.no_discovery {
        return Vec::new();
    }
    let _one = DISCOVERY.lock();
    {
        let f = FOUND.lock();
        if f.0 != 0 && crate::irq::uptime_ms() < f.0 + FRESH_MS {
            return f.1.clone();
        }
    }
    wait_network();
    let mut found: Vec<smb::discover::Found> = Vec::new();
    let mut add = |f: smb::discover::Found| match found.iter_mut().find(|x| x.name == f.name) {
        Some(x) => {
            if x.workgroup.is_empty() {
                x.workgroup = f.workgroup;
            }
            if x.comment.is_empty() {
                x.comment = f.comment;
            }
        }
        None => found.push(f),
    };
    let (id, me) = (nb_id(), new_uuid());
    // The ids of what WS-Discovery was asked: the probe, then a Resolve
    // for each device that did not say where it is.
    let mut messages = alloc::vec![new_uuid()];
    let mut devices: Vec<smb::discover::Device> = Vec::new();
    if let (Some(m), Some(w)) = (udp(), udp()) {
        let (browse, probe) = (smb::discover::mdns_browse(id), smb::discover::wsd_probe(&messages[0]));
        let start = crate::irq::uptime_ms();
        // Twice: datagrams get lost, and the first may wait for nothing.
        let mut sent = 0;
        loop {
            let at = crate::irq::uptime_ms() - start;
            if at >= ANSWERS_MS {
                break;
            }
            if at >= sent * 250 && sent < 2 {
                sent += 1;
                let _ = socket::send(OWNER, m.0, &browse, 0, Some(group(smb::discover::MDNS_GROUP)));
                let _ = socket::send(OWNER, w.0, probe.as_bytes(), 0, Some(group(smb::discover::WSD_GROUP)));
            }
            let next = if sent < 2 { 250 } else { ANSWERS_MS };
            let mut set = [m.0, w.0];
            match socket::select(OWNER, &mut set, 2, 0, next.saturating_sub(at).max(1) as i32) {
                Ok(0) => continue,
                Ok(_) => {}
                // The thread is told to end, say: no wait here waits any
                // more, and the time may stand still meanwhile (this CPU
                // may be the one that counts it). Not kept as the answer.
                Err(_) => return found,
            }
            if set[0] != u32::MAX {
                if let Ok((p, from)) = socket::recv(OWNER, m.0, 9000, 0) {
                    read::mdns_servers(&p, id, from.addr.0).into_iter().for_each(&mut add);
                }
            }
            if set[1] != u32::MAX {
                if let Ok((p, from)) = socket::recv(OWNER, w.0, 9000, 0) {
                    for d in read::wsd_devices(&p, &messages, from.addr.0) {
                        match devices.iter().position(|x| x.id == d.id) {
                            Some(i) if devices[i].port == 0 && d.port != 0 => devices[i] = d,
                            Some(_) => {}
                            None if devices.len() < MAX_DEVICES => {
                                if d.port == 0 {
                                    let m = new_uuid();
                                    let q = smb::discover::wsd_resolve(&m, &d.id);
                                    let _ = socket::send(OWNER, w.0, q.as_bytes(), 0, Some(group(smb::discover::WSD_GROUP)));
                                    messages.push(m);
                                }
                                devices.push(d);
                            }
                            None => {}
                        }
                    }
                }
            }
        }
    }
    let end = crate::irq::uptime_ms() + DESCRIBE_MS;
    for d in devices.iter().filter(|d| d.port != 0) {
        if crate::irq::uptime_ms() >= end {
            break;
        }
        describe(d, &me, end).into_iter().for_each(&mut add);
    }
    *FOUND.lock() = (crate::irq::uptime_ms(), found.clone());
    found
}

// ---- Servers ----

struct Conn {
    sess: Option<Box<dyn Session>>,
    trees: BTreeMap<String, smb::Tree>,
    /// Bumped by every new session: file handles of older ones are gone.
    generation: u32,
    /// Credentials given with NET USE for this server (else the logon's).
    cred: Option<Credentials>,
}

pub struct Server {
    pub name: String,
    conn: Mutex<Conn>,
    /// A session was set up with it once (it exists).
    seen: core::sync::atomic::AtomicBool,
    /// The files open on it, by upper-case `SHARE\path`.
    caches: SpinLock<BTreeMap<String, Weak<FileCache>>>,
    ahead: SpinLock<Reader>,
    ahead_wait: WaitQueue,
}

/// The thread that reads ahead: there while it has something to do, and
/// [`AHEAD_IDLE_S`] longer.
#[derive(Default)]
struct Reader {
    jobs: VecDeque<Job>,
    alive: bool,
    thread: Option<Arc<Thread>>,
    /// What it is at (the id; 0: nothing).
    at: u64,
}

struct Job {
    share: String,
    cache: Arc<FileCache>,
    what: Ahead,
}

const AHEAD_IDLE_S: u64 = 5;

static SERVERS: SpinLock<BTreeMap<String, Arc<Server>>> = SpinLock::new(BTreeMap::new());

pub fn server(name: &str) -> Arc<Server> {
    let key = smb::wire::upper(name);
    SERVERS
        .lock()
        .entry(key.clone())
        .or_insert_with(|| Arc::new(Server {
                name: key,
                conn: Mutex::new(Conn { sess: None, trees: BTreeMap::new(), generation: 0, cred: None }),
                seen: core::sync::atomic::AtomicBool::new(false),
                caches: SpinLock::new(BTreeMap::new()),
                ahead: SpinLock::new(Reader::default()),
                ahead_wait: WaitQueue::new(),
            }))
        .clone()
}

/// A session-level failure: reconnect.
fn session_lost(e: &smb::Error) -> bool {
    e.fatal()
        || matches!(
            e,
            smb::Error::Status(smb::status::NETWORK_NAME_DELETED | smb::status::USER_SESSION_DELETED | smb::status::NETWORK_SESSION_EXPIRED)
        )
}

impl Server {
    fn open_session(&self, cred: &Credentials) -> Result<Box<dyn Session>, u32> {
        let c = config().ok_or(NERR_WKSTA_NOT_STARTED)?;
        let addr = resolve(&c, &self.name)?;
        let mut guid = [0u8; 16];
        smb::Env::random(&KEnv, &mut guid);
        let is_ip = smb::netbios::parse_ipv4(&self.name).is_some();
        let mut o = smb::Options { server: self.name.clone(), calling: c.computer.clone(), cred: cred.clone(), client_guid: guid, encrypt: c.encrypt, ..Default::default() };
        let mut last = ERROR_BAD_NETPATH;
        // Port 445, then the NetBIOS session service.
        for (port, netbios) in [(c.smb_port, false), (c.nb_port, true)] {
            let t = match tcp_connect(Endpoint::new(addr, port)) {
                Ok(t) => t,
                Err(_) => continue,
            };
            o.netbios = netbios;
            if netbios && is_ip {
                o.server = String::from("*SMBSERVER");
            }
            let r = if c.process { super::redirproc::connect(t, &o) } else { smb::connect(Box::new(t), Box::new(KEnv), &o) };
            match r {
                Ok(s) => {
                    crate::trace!("requester: {} on {}:{} ({})", self.name, addr, port, s.dialect());
                    return Ok(s);
                }
                Err(e) => {
                    crate::trace!("requester: {} port {}: {:?}", self.name, port, e);
                    last = match e {
                        smb::Error::Status(_) | smb::Error::Dos(..) => return Err(e.os2()),
                        _ => ERROR_BAD_NETPATH,
                    };
                }
            }
        }
        Err(last)
    }

    fn credentials(&self, conn: &Conn) -> Credentials {
        if let Some(c) = &conn.cred {
            return c.clone();
        }
        let c = config().unwrap_or_default();
        Credentials { user: c.user, password: c.password, domain: c.domain, workstation: c.computer }
    }

    /// Run `f` on the session with share `share` connected (None: no
    /// tree, e.g. share lists). Reconnects once when the session is lost.
    pub fn with<R>(&self, share: Option<&str>, mut f: impl FnMut(&mut dyn Session, u32, u32) -> smb::Result<R>) -> Result<R, u32> {
        let mut g = self.conn.lock();
        for attempt in 0..2 {
            if g.sess.is_none() {
                let cred = self.credentials(&g);
                g.sess = Some(self.open_session(&cred)?);
                self.seen.store(true, Ordering::Relaxed);
                g.trees.clear();
                self.leases_gone();
                g.generation = g.generation.wrapping_add(1);
            }
            let generation = g.generation;
            let conn = &mut *g;
            let sess = conn.sess.as_mut().unwrap();
            let r = (|| {
                let tid = match share {
                    Some(s) => {
                        let key = smb::wire::upper(s);
                        match conn.trees.get(&key) {
                            Some(t) => t.id,
                            None => {
                                let t = sess.tree_connect(s)?;
                                conn.trees.insert(key, t);
                                t.id
                            }
                        }
                    }
                    None => 0,
                };
                f(&mut **sess, tid, generation)
            })();
            if !matches!(&r, Err(e) if session_lost(e)) {
                self.take_breaks(&mut g);
            }
            match r {
                Ok(v) => return Ok(v),
                Err(e) if session_lost(&e) => {
                    crate::trace!("requester: {} session lost ({:?})", self.name, e);
                    g.sess = None;
                    self.leases_gone();
                    if attempt == 1 {
                        return Err(ERROR_UNEXP_NET_ERR);
                    }
                }
                Err(e) => return Err(e.os2()),
            }
        }
        Err(ERROR_UNEXP_NET_ERR)
    }

    /// The cache shared by every open of `path`.
    fn cache(&self, share: &str, path: &str) -> Arc<FileCache> {
        let name = smb::wire::upper(&alloc::format!("{share}\\{path}"));
        let mut key = [0u8; 16];
        smb::Env::random(&KEnv, &mut key);
        let mut m = self.caches.lock();
        if let Some(c) = m.get(&name).and_then(Weak::upgrade) {
            return c;
        }
        m.retain(|_, w| w.strong_count() > 0);
        let c = FileCache::new(key);
        m.insert(name, Arc::downgrade(&c));
        c
    }

    /// `path` becomes another file: later opens take a lease of their own.
    fn forget_cache(&self, share: &str, path: &str) {
        let name = smb::wire::upper(&alloc::format!("{share}\\{path}"));
        self.caches.lock().remove(&name);
    }

    fn all_caches(&self) -> Vec<Arc<FileCache>> {
        let v = self.caches.lock().values().filter_map(Weak::upgrade).collect();
        v
    }

    /// The session ended, and the leases with it.
    fn leases_gone(&self) {
        for c in self.all_caches() {
            c.broken();
        }
    }

    /// Act on the lease breaks that have arrived.
    fn take_breaks(&self, g: &mut Conn) {
        let Some(s) = g.sess.as_mut() else { return };
        match s.broken_leases() {
            Ok(v) if v.is_empty() => {}
            Ok(v) => {
                for c in self.all_caches() {
                    if v.contains(&c.key) {
                        c.broken();
                    }
                }
            }
            Err(e) => {
                crate::trace!("requester: {} session lost ({:?})", self.name, e);
                g.sess = None;
                self.leases_gone();
            }
        }
    }

    /// Have `job` done by the thread that reads ahead.
    fn read_ahead(self: &Arc<Server>, job: Job) {
        let new = {
            let mut a = self.ahead.lock();
            a.jobs.push_back(job);
            !core::mem::replace(&mut a.alive, true)
        };
        if new {
            let me = self.clone();
            crate::task::kthread::spawn("smbahead", move || me.reader());
        } else {
            self.ahead_wait.wake_one();
        }
    }

    fn reader(&self) {
        self.ahead.lock().thread = Some(sched::current());
        loop {
            let end = crate::irq::ticks() + AHEAD_IDLE_S * crate::irq::HZ;
            self.ahead_wait.wait_uninterruptible_until(end, || !self.ahead.lock().jobs.is_empty());
            let job = {
                let mut a = self.ahead.lock();
                let Some(j) = a.jobs.pop_front() else {
                    *a = Reader::default();
                    return;
                };
                sched::current().clear_interrupt();
                a.at = j.what.id;
                j
            };
            let r = self.get_ahead(&job);
            self.ahead.lock().at = 0;
            job.cache.fetched(job.what.id, r);
        }
    }

    /// Read it and put it in the cache; how long that took (ms). Nothing is
    /// connected or opened again for it: the program's own read does that.
    fn get_ahead(&self, j: &Job) -> Option<u64> {
        let (w, share) = (&j.what, smb::wire::upper(&j.share));
        let mut g = self.conn.lock();
        // (The handle is closed with the connection locked, after it was
        // said that nothing wants this any more.)
        if !j.cache.wants(w.id) || g.generation != w.owner.1 {
            return None;
        }
        let tid = g.trees.get(&share)?.id;
        let s = g.sess.as_mut()?;
        let (start, ask) = (crate::irq::uptime_ms(), w.bytes.min(s.max_io() as u64));
        let r = s.read(tid, w.owner.0, w.first * BLOCK, ask as u32);
        let took = crate::irq::uptime_ms() - start;
        match &r {
            Err(e) if session_lost(e) => {
                crate::trace!("requester: {} session lost ({:?})", self.name, e);
                g.sess = None;
                self.leases_gone();
            }
            _ => self.take_breaks(&mut g),
        }
        drop(g);
        j.cache.keep(w.epoch, w.first, ask, &r.ok()?);
        Some(took)
    }

    /// The program that waits for read-ahead `id` is to end, or was
    /// interrupted: as if it had waited for the server itself, that ends the
    /// request (and the session).
    fn interrupt_ahead(&self, id: u64) {
        let t = {
            let a = self.ahead.lock();
            let t = a.thread.clone().filter(|_| a.at == id);
            t.inspect(|t| t.interrupt())
        };
        if let Some(t) = t {
            sched::wake(&t);
        }
    }

    /// Before using what is cached: has the server said anything? (If a
    /// request is under way, its answer brings the news.)
    fn listen(&self) {
        if let Some(mut g) = self.conn.try_lock() {
            self.take_breaks(&mut g);
        }
    }

    /// The share's tree kind (connecting it).
    pub fn tree(&self, share: &str) -> Result<smb::ShareKind, u32> {
        let key = smb::wire::upper(share);
        self.with(Some(share), |_, _, _| Ok(()))?;
        Ok(self.conn.lock().trees.get(&key).map_or(smb::ShareKind::Disk, |t| t.kind))
    }

    /// Use these credentials from now on (a new session if they differ).
    pub fn set_credentials(&self, cred: Option<Credentials>) {
        let mut g = self.conn.lock();
        if g.cred != cred {
            g.cred = cred;
            if let Some(mut s) = g.sess.take() {
                let _ = s.logoff();
            }
            g.trees.clear();
            self.leases_gone();
        }
    }

    pub fn disconnect(&self) {
        let mut g = self.conn.lock();
        if let Some(mut s) = g.sess.take() {
            let _ = s.logoff();
        }
        g.trees.clear();
        self.leases_gone();
    }

    pub fn dialect(&self) -> Option<&'static str> {
        self.conn.lock().sess.as_ref().map(|s| s.dialect())
    }
}

/// Split `\\SERVER\SHARE` (or with `/`), upper-casing the server.
pub fn split_unc(remote: &str) -> Option<(String, String)> {
    let r = remote.strip_prefix("\\\\").or_else(|| remote.strip_prefix("//"))?;
    let mut it = r.splitn(2, ['\\', '/']);
    let server = it.next()?.trim();
    let share = it.next()?.trim_end_matches(['\\', '/']).trim();
    if server.is_empty() || share.is_empty() || share.contains(['\\', '/']) {
        return None;
    }
    Some((smb::wire::upper(server), smb::wire::upper(share)))
}

// ---- Time ----

/// FILETIME (UTC) to FDATE/FTIME (local time).
pub fn stamp(ft: u64) -> Stamp {
    super::stamp_of_utc(ft.saturating_sub(smb::FILETIME_1970) / 10_000_000)
}

/// FDATE/FTIME to FILETIME (0 for an empty stamp).
pub fn filetime(s: Stamp) -> u64 {
    if s.date == 0 {
        return 0;
    }
    smb::FILETIME_1970 + super::utc_of_stamp(s) * 10_000_000
}

fn info_of(name: &str, a: &smb::FileAttrs) -> FileInfo {
    FileInfo {
        name: name.to_string(),
        attr: a.attr & (attr::READONLY | attr::HIDDEN | attr::SYSTEM | attr::DIRECTORY | attr::ARCHIVED),
        size: a.size,
        alloc: a.alloc.max(a.size),
        created: stamp(a.created),
        accessed: stamp(a.accessed),
        modified: stamp(a.written),
        ea_size: a.ea_size,
    }
}

fn basic_of(i: &SetInfo) -> smb::SetBasic {
    smb::SetBasic {
        created: i.created.map_or(0, filetime),
        accessed: i.accessed.map_or(0, filetime),
        written: i.modified.map_or(0, filetime),
        attr: i.attr.map(|a| a & (attr::READONLY | attr::HIDDEN | attr::SYSTEM | attr::ARCHIVED)),
    }
}

fn to_smb_eas(eas: &[Ea]) -> Vec<smb::Ea> {
    eas.iter().map(|e| smb::Ea { flags: e.flags, name: e.name.clone(), value: e.value.clone() }).collect()
}

// ---- The file system of a share ----

pub struct RedirFs {
    pub server: Arc<Server>,
    pub share: String,
}

impl RedirFs {
    pub fn new(server: &str, share: &str) -> Arc<RedirFs> {
        Arc::new(RedirFs { server: self::server(server), share: smb::wire::upper(share) })
    }

    fn with<R>(&self, f: impl FnMut(&mut dyn Session, u32, u32) -> smb::Result<R>) -> Result<R, u32> {
        self.server.with(Some(&self.share), f)
    }

    pub fn unc(&self) -> String {
        alloc::format!("\\\\{}\\{}", self.server.name, self.share)
    }

    fn open_file(&self, path: &str, mut args: OpenArgs, writable: bool) -> Result<Arc<dyn FsFile>, u32> {
        let cache = self.server.cache(&self.share, path);
        args.lease = Some(cache.key);
        let epoch = cache.epoch();
        let (o, generation) = self.with(|s, tid, g| s.open(tid, path, &args).map(|o| (o, g)))?;
        cache.opened(epoch, o.leased, o.attrs.size, (o.file, generation));
        args.disposition = Disposition::Open;
        let name = path.rsplit('\\').next().unwrap_or("").to_string();
        Ok(Arc::new(RemoteFile {
            fs: RedirFs { server: self.server.clone(), share: self.share.clone() },
            path: path.to_string(),
            args,
            writable,
            cache,
            state: SpinLock::new(FileState { fid: o.file, generation, attrs: o.attrs, name, locks: Vec::new(), written: false }),
        }))
    }
}

/// The access and sharing an OS/2 open mode asks of the server.
fn args_of(omode: u32) -> OpenArgs {
    let mut a = OpenArgs::read();
    let access = omode & mode::ACCESS_MASK;
    a.read = access != mode::WRITEONLY;
    a.write = access != mode::READONLY;
    a.directory = Some(false);
    let share = omode & mode::SHARE_MASK;
    a.share_read = !matches!(share, mode::DENYREADWRITE | mode::DENYREAD);
    a.share_write = !matches!(share, mode::DENYREADWRITE | mode::DENYWRITE);
    a
}

impl FileSystem for RedirFs {
    fn name(&self) -> &'static str {
        "LAN"
    }

    fn remote_name(&self) -> Option<String> {
        Some(self.unc())
    }

    fn stat(&self, path: &str) -> Result<FileInfo, u32> {
        if path.is_empty() {
            self.with(|s, tid, _| s.fs_size(tid).map(|_| ()))?;
            return Ok(FileInfo { name: String::new(), attr: attr::DIRECTORY, ..Default::default() });
        }
        // A print share has no files: every CREATE there starts a print
        // job on the server, so looking a name up (DosOpen does before it
        // creates) would print an empty job. A name there is a new file.
        if matches!(self.server.tree(&self.share), Ok(smb::ShareKind::Print)) {
            return Err(crate::api::err::FILE_NOT_FOUND);
        }
        let a = self.with(|s, tid, _| s.stat_path(tid, path))?;
        Ok(info_of(path.rsplit('\\').next().unwrap_or(""), &a))
    }

    fn list(&self, dir: &str) -> Result<Vec<FileInfo>, u32> {
        let v = self.with(|s, tid, _| s.list(tid, dir, "*"))?;
        if v.is_empty() && !dir.is_empty() {
            // An empty listing of a path that is not a directory.
            if !self.stat(dir)?.is_dir() {
                return Err(crate::api::err::PATH_NOT_FOUND);
            }
        }
        Ok(v.iter().map(|e| info_of(&e.name, &e.attrs)).collect())
    }

    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32> {
        let mut a = OpenArgs::read();
        a.directory = Some(false);
        a.write = true;
        match self.open_file(path, a.clone(), true) {
            Err(ERROR_ACCESS_DENIED | crate::api::err::SHARING_VIOLATION) => {
                a.write = false;
                self.open_file(path, a, false)
            }
            r => r,
        }
    }

    fn open_mode(&self, path: &str, omode: u32) -> Result<Arc<dyn FsFile>, u32> {
        let a = args_of(omode);
        let w = a.write;
        self.open_file(path, a, w)
    }

    fn create(&self, path: &str, at: u32) -> Result<Arc<dyn FsFile>, u32> {
        self.create_mode(path, at, mode::READWRITE | mode::DENYNONE)
    }

    fn create_mode(&self, path: &str, at: u32, omode: u32) -> Result<Arc<dyn FsFile>, u32> {
        // Writable whatever the mode says: its size and attributes are set
        // through this handle.
        let mut a = args_of(omode & !mode::ACCESS_MASK | mode::READWRITE);
        a.disposition = Disposition::Create;
        a.attr = (at & (attr::READONLY | attr::HIDDEN | attr::SYSTEM | attr::ARCHIVED)) | smb::attr::ARCHIVE;
        // A read-only file is created writable for this open, then marked.
        let ro = a.attr & attr::READONLY != 0;
        a.attr &= !attr::READONLY;
        let f = self.open_file(path, a, true)?;
        if ro {
            let _ = self.with(|s, tid, _| s.set_basic_path(tid, path, &smb::SetBasic { attr: Some(at), ..Default::default() }));
        }
        Ok(f)
    }

    fn delete(&self, path: &str) -> Result<(), u32> {
        self.with(|s, tid, _| s.delete(tid, path))
    }

    fn mkdir(&self, path: &str) -> Result<(), u32> {
        self.with(|s, tid, _| s.mkdir(tid, path))
    }

    fn rmdir(&self, path: &str) -> Result<(), u32> {
        self.with(|s, tid, _| s.rmdir(tid, path))
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), u32> {
        self.with(|s, tid, _| s.rename(tid, from, to))?;
        self.server.forget_cache(&self.share, from);
        self.server.forget_cache(&self.share, to);
        Ok(())
    }

    fn set_info(&self, path: &str, info: &SetInfo) -> Result<(), u32> {
        let b = basic_of(info);
        self.with(|s, tid, _| s.set_basic_path(tid, path, &b))
    }

    fn volume(&self) -> Result<VolumeInfo, u32> {
        let f = self.with(|s, tid, _| s.fs_size(tid))?;
        // OS/2's FSALLOCATE has 32-bit counts: scale big volumes.
        let (mut spu, mut units, mut free) = (f.sectors_per_unit.max(1) as u64, f.total_units, f.free_units);
        while units > u32::MAX as u64 {
            spu *= 2;
            units /= 2;
            free /= 2;
        }
        let mut label = self.share.clone();
        label.truncate(11);
        Ok(VolumeInfo {
            serial: 0,
            label,
            sectors_per_unit: spu as u32,
            units: units as u32,
            free_units: free as u32,
            bytes_per_sector: f.bytes_per_sector.max(1),
        })
    }

    fn read_eas(&self, path: &str) -> Result<Vec<Ea>, u32> {
        let v = self.with(|s, tid, _| s.eas(tid, path))?;
        Ok(v.into_iter().map(|e| Ea { flags: e.flags, name: e.name, value: e.value }).collect())
    }

    fn write_eas(&self, path: &str, eas: &[Ea]) -> Result<(), u32> {
        // Replace: names no longer listed are removed (empty values).
        let old = self.read_eas(path).unwrap_or_default();
        let mut list = to_smb_eas(eas);
        for o in old {
            if !eas.iter().any(|e| e.name.eq_ignore_ascii_case(&o.name)) {
                list.push(smb::Ea { flags: 0, name: o.name, value: Vec::new() });
            }
        }
        self.with(|s, tid, _| s.set_eas(tid, path, &list)).map_err(|e| if e == ERROR_NOT_SUPPORTED { crate::api::err::EAS_NOT_SUPPORTED } else { e })
    }
}

struct FileState {
    fid: smb::FileId,
    generation: u32,
    attrs: smb::FileAttrs,
    name: String,
    /// Byte-range locks held: (offset, length, shared).
    locks: Vec<(u64, u64, bool)>,
    /// Something was written since the last commit.
    written: bool,
}

/// An open file on a share.
struct RemoteFile {
    fs: RedirFs,
    path: String,
    args: OpenArgs,
    writable: bool,
    cache: Arc<FileCache>,
    state: SpinLock<FileState>,
}

impl RemoteFile {
    fn owner(&self) -> (smb::FileId, u32) {
        let s = self.state.lock();
        (s.fid, s.generation)
    }

    /// Run `f` with the file's handle, reopening it after a reconnect.
    fn with<R>(&self, mut f: impl FnMut(&mut dyn Session, u32, smb::FileId) -> smb::Result<R>) -> Result<R, u32> {
        let (fid, generation) = {
            let s = self.state.lock();
            (s.fid, s.generation)
        };
        let path = self.path.clone();
        let args = self.args.clone();
        let mut fresh: Option<(smb::FileId, u32)> = None;
        let r = self.fs.with(|s, tid, g| {
            let fid = match fresh {
                Some((nf, ng)) if ng == g => nf,
                _ if g == generation => fid,
                _ => {
                    // What was cached went with the old session, and the
                    // new handle has no say in the lease.
                    let nf = s.open(tid, &path, &OpenArgs { lease: None, ..args.clone() })?.file;
                    let locks = self.state.lock().locks.clone();
                    for (off, len, shared) in locks {
                        if let Err(e) = s.lock(tid, nf, off, len, shared) {
                            let _ = s.close(tid, nf);
                            return Err(e);
                        }
                    }
                    fresh = Some((nf, g));
                    nf
                }
            };
            f(s, tid, fid)
        });
        if let Some((nf, g)) = fresh {
            let mut s = self.state.lock();
            s.fid = nf;
            s.generation = g;
        }
        r
    }
}

impl FsFile for RemoteFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        if self.cache.leased() {
            self.fs.server.listen();
        }
        let (mut done, mut exact) = (0, false);
        while done < buf.len() {
            let at = off + done as u64;
            let (b, skip) = (at / BLOCK, (at % BLOCK) as usize);
            if let Some(d) = self.cache.block(b) {
                let n = d.len().saturating_sub(skip).min(buf.len() - done);
                buf[done..done + n].copy_from_slice(&d[skip.min(d.len())..][..n]);
                done += n;
                if (d.len() as u64) < BLOCK {
                    break;
                }
                continue;
            }
            match self.cache.wait(b) {
                Waited::No => {}
                Waited::Yes => continue,
                Waited::Interrupted(id) => {
                    self.fs.server.interrupt_ahead(id);
                    return Err(crate::api::err::INTERRUPT);
                }
            }
            // A small piece of a leased file: read a block or more, and
            // keep it. Otherwise straight from the server.
            let want = buf.len() - done;
            if !exact && self.cache.leased() && (want as u64) < BLOCK {
                let (epoch, ask) = (self.cache.epoch(), self.cache.plan(b));
                let d = self.with(|s, tid, f| s.read(tid, f, b * BLOCK, (ask as u32).min(s.max_io())).map(|d| (d, s.max_io())));
                if d.as_ref().is_err_and(|&e| e == smb::status::ERROR_LOCK_VIOLATION) {
                    // The lock may be on what the program did not ask for.
                    exact = true;
                    continue;
                }
                let d = d?;
                let (d, ask) = (d.0, ask.min(d.1 as u64));
                self.cache.keep(epoch, b, ask, &d);
                let n = d.len().saturating_sub(skip).min(want);
                buf[done..done + n].copy_from_slice(&d[skip.min(d.len())..][..n]);
                done += n;
                if (d.len() as u64) < ask || n == 0 {
                    break;
                }
                continue;
            }
            let v = self.with(|s, tid, f| s.read(tid, f, at, (want as u32).min(s.max_io())))?;
            if v.is_empty() {
                break;
            }
            buf[done..done + v.len()].copy_from_slice(&v);
            done += v.len();
        }
        if let Some(what) = self.cache.follow(off, done as u64, self.owner()) {
            self.fs.server.read_ahead(Job { share: self.fs.share.clone(), cache: self.cache.clone(), what });
        }
        Ok(done)
    }

    fn write(&self, off: u64, data: &[u8]) -> Result<usize, u32> {
        if !self.writable {
            return Err(ERROR_ACCESS_DENIED);
        }
        self.cache.writing(off, off + data.len() as u64);
        self.state.lock().written = true;
        let mut done = 0;
        while done < data.len() {
            let at = off + done as u64;
            let rest = &data[done..];
            let n = self.with(|s, tid, f| {
                let n = rest.len().min(s.max_io() as usize);
                s.write(tid, f, at, &rest[..n])
            })? as usize;
            if n == 0 {
                return Err(crate::api::err::DISK_FULL);
            }
            self.cache.written(at, at + n as u64);
            done += n;
        }
        let mut s = self.state.lock();
        s.attrs.size = s.attrs.size.max(off + done as u64);
        Ok(done)
    }

    fn size(&self) -> u64 {
        if let Some(n) = self.cache.size() {
            return n;
        }
        // Another machine may have changed it.
        self.info().size
    }

    fn set_size(&self, size: u64) -> Result<(), u32> {
        self.with(|s, tid, f| s.set_size(tid, f, size))?;
        self.cache.resized(size);
        self.state.lock().attrs.size = size;
        Ok(())
    }

    fn info(&self) -> FileInfo {
        if let Ok(a) = self.with(|s, tid, f| s.stat(tid, f)) {
            self.state.lock().attrs = a;
        }
        let s = self.state.lock();
        info_of(&s.name, &s.attrs)
    }

    fn set_info(&self, info: &SetInfo) -> Result<(), u32> {
        let b = basic_of(info);
        match self.with(|s, tid, f| s.set_basic(tid, f, &b)) {
            // A handle opened for reading may not; the user may.
            Err(ERROR_ACCESS_DENIED) if !self.writable => self.fs.set_info(&self.path, info),
            r => r,
        }
    }

    fn commit(&self) -> Result<(), u32> {
        if !core::mem::take(&mut self.state.lock().written) {
            return Ok(());
        }
        self.with(|s, tid, f| s.flush(tid, f))
    }

    fn lock(&self, off: u64, len: u64, shared: bool) -> Result<(), u32> {
        match self.with(|s, tid, f| s.lock(tid, f, off, len, shared)) {
            // A server without locks: they hold on this machine only.
            Err(ERROR_NOT_SUPPORTED) => return Ok(()),
            r => r?,
        }
        self.state.lock().locks.push((off, len, shared));
        self.cache.locked();
        Ok(())
    }

    fn unlock(&self, off: u64, len: u64) {
        {
            let mut s = self.state.lock();
            let Some(i) = s.locks.iter().position(|l| (l.0, l.1) == (off, len)) else { return };
            s.locks.remove(i);
        }
        let _ = self.with(|s, tid, f| s.unlock(tid, f, off, len));
    }

    fn read_eas(&self) -> Result<Vec<Ea>, u32> {
        self.fs.read_eas(&self.path)
    }

    fn write_eas(&self, eas: &[Ea]) -> Result<(), u32> {
        self.fs.write_eas(&self.path, eas)
    }
}

impl Drop for RemoteFile {
    fn drop(&mut self) {
        let (fid, generation) = self.owner();
        self.cache.closing((fid, generation));
        // Close on the session the handle belongs to (not after a reconnect).
        let g = &self.fs.server.conn;
        let mut c = g.lock();
        if c.generation != generation {
            return;
        }
        let key = self.fs.share.clone();
        let Some(tid) = c.trees.get(&key).map(|t| t.id) else { return };
        if let Some(s) = c.sess.as_mut() {
            if let Err(e) = s.close(tid, fid) {
                if session_lost(&e) {
                    c.sess = None;
                }
            }
        }
    }
}

// ---- UNC pseudo-drives ----

static UNC: SpinLock<Vec<(String, String)>> = SpinLock::new(Vec::new());

/// The pseudo-drive of `\\server\share` (made on first use).
pub fn unc_drive(server: &str, share: &str) -> Result<u8, u32> {
    let (sv, sh) = (smb::wire::upper(server), smb::wire::upper(share));
    let mut u = UNC.lock();
    if let Some(i) = u.iter().position(|(a, b)| *a == sv && *b == sh) {
        return Ok(UNC_BASE + i as u8);
    }
    if u.len() >= (255 - UNC_BASE as usize) {
        return Err(ERROR_BAD_NETPATH);
    }
    u.push((sv, sh));
    Ok(UNC_BASE + (u.len() - 1) as u8)
}

/// `\\SERVER\SHARE` of a pseudo-drive.
pub fn unc_name(d: u8) -> Option<(String, String)> {
    UNC.lock().get(d.checked_sub(UNC_BASE)? as usize).cloned()
}

/// The file system behind a pseudo-drive.
pub fn unc_fs(d: u8) -> Option<Arc<dyn FileSystem>> {
    let (server, share) = unc_name(d)?;
    config()?;
    Some(RedirFs::new(&server, &share) as Arc<dyn FileSystem>)
}

// ---- Uses ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Local {
    /// Drive (0 = A:).
    Drive(u8),
    /// LPT1-LPT9 (0-based).
    Lpt(u8),
    /// A deviceless connection.
    None,
}

impl Local {
    pub fn parse(s: &str) -> Result<Local, u32> {
        let s = s.trim().trim_end_matches(':').to_ascii_uppercase();
        let b = s.as_bytes();
        match b.len() {
            0 => Ok(Local::None),
            1 if b[0].is_ascii_uppercase() => Ok(Local::Drive(b[0] - b'A')),
            4 if s.starts_with("LPT") && (b'1'..=b'9').contains(&b[3]) => Ok(Local::Lpt(b[3] - b'1')),
            _ => Err(NERR_BAD_DEV),
        }
    }

    pub fn name(&self) -> String {
        match *self {
            Local::Drive(d) => alloc::format!("{}:", (b'A' + d) as char),
            Local::Lpt(n) => alloc::format!("LPT{}", n + 1),
            Local::None => String::new(),
        }
    }
}

#[derive(Clone)]
pub struct Use {
    pub local: Local,
    pub remote: String,
    pub server: Arc<Server>,
    pub share: String,
    pub kind: smb::ShareKind,
}

static USES: SpinLock<Vec<Use>> = SpinLock::new(Vec::new());

/// NET USE / NetUseAdd: connect `local` (a drive, LPTn, or "") to
/// `\\server\share`. `password`/`user` (None: the logon's) apply to the
/// server's session.
pub fn use_add(local: &str, remote: &str, password: Option<&str>, user: Option<&str>) -> Result<(), u32> {
    let _a = ADMIN.lock();
    let c = config().ok_or(NERR_WKSTA_NOT_STARTED)?;
    let local = Local::parse(local)?;
    let (sv, sh) = split_unc(remote).ok_or(crate::api::err::INVALID_PARAMETER)?;
    if local != Local::None && USES.lock().iter().any(|u| u.local == local) {
        return Err(ERROR_ALREADY_ASSIGNED);
    }
    if let Local::Drive(d) = local {
        if super::drive(d).is_some() {
            return Err(ERROR_ALREADY_ASSIGNED);
        }
    }
    let server = server(&sv);
    if password.is_some() || user.is_some() {
        let cred = Credentials {
            user: user.map_or(c.user.clone(), String::from),
            password: password.map_or(c.password.clone(), String::from),
            domain: c.domain.clone(),
            workstation: c.computer.clone(),
        };
        server.set_credentials(Some(cred));
    }
    let kind = server.tree(&sh)?;
    match (local, kind) {
        (Local::Drive(_), smb::ShareKind::Disk) | (Local::Lpt(_), smb::ShareKind::Print) | (Local::None, _) => {}
        (Local::Lpt(_), _) | (Local::Drive(_), _) => return Err(NERR_BAD_DEV),
    }
    if let Local::Drive(d) = local {
        // The letter may have gone to a USB stick meanwhile.
        let _m = super::MOUNTING.lock();
        if super::drive(d).is_some() {
            return Err(ERROR_ALREADY_ASSIGNED);
        }
        super::mount(d, RedirFs::new(&sv, &sh));
    }
    let remote = alloc::format!("\\\\{sv}\\{sh}");
    USES.lock().push(Use { local, remote, server, share: sh, kind });
    Ok(())
}

/// NET USE /D / NetUseDel: `name` is a local device or a UNC name.
/// Without `force`, a drive with open files is refused.
pub fn use_del(name: &str, force: bool) -> Result<(), u32> {
    let _a = ADMIN.lock();
    let target = if name.starts_with("\\\\") || name.starts_with("//") {
        let (sv, sh) = split_unc(name).ok_or(NERR_USE_NOT_FOUND)?;
        let r = alloc::format!("\\\\{sv}\\{sh}");
        let us = USES.lock();
        us.iter().position(|u| u.local == Local::None && u.remote == r).or_else(|| us.iter().position(|u| u.remote == r)).map(|i| us[i].clone())
    } else {
        let l = Local::parse(name).map_err(|_| NERR_USE_NOT_FOUND)?;
        let us = USES.lock();
        us.iter().position(|u| u.local == l).map(|i| us[i].clone())
    };
    let u = target.ok_or(NERR_USE_NOT_FOUND)?;
    if let Local::Drive(d) = u.local {
        if !force && super::open_count(d) > 0 {
            return Err(NERR_OPEN_FILES);
        }
        super::unmount(d);
    }
    USES.lock().retain(|x| !(x.local == u.local && x.remote == u.remote));
    // The last use of a server ends its session.
    if !USES.lock().iter().any(|x| Arc::ptr_eq(&x.server, &u.server)) {
        u.server.disconnect();
        u.server.set_credentials(None);
    }
    Ok(())
}

pub fn uses() -> Vec<Use> {
    USES.lock().clone()
}

/// The print share LPTn is redirected to.
pub fn lpt_use(n: u8) -> Option<Use> {
    USES.lock().iter().find(|u| u.local == Local::Lpt(n)).cloned()
}

static JOBS: AtomicU32 = AtomicU32::new(1);

/// An open of LPTn that is redirected: a new print file on the share.
pub fn open_printer(n: u8) -> Option<Result<(super::FullPath, Arc<dyn FsFile>), u32>> {
    let u = lpt_use(n)?;
    let job = JOBS.fetch_add(1, Ordering::Relaxed);
    let name = alloc::format!("RS2JOB{job:04}");
    let fs = RedirFs { server: u.server.clone(), share: u.share.clone() };
    let mut a = OpenArgs::read();
    a.read = false;
    a.write = true;
    a.disposition = Disposition::OverwriteIf;
    let r = (|| {
        let d = unc_drive(&u.server.name, &u.share)?;
        let f = fs.open_file(&name, a, true)?;
        Ok((super::FullPath { drive: d, parts: alloc::vec![name.clone()] }, f))
    })();
    Some(r)
}

/// The shares of a server.
pub fn shares(server_name: &str) -> Result<Vec<smb::ShareInfo>, u32> {
    config().ok_or(NERR_WKSTA_NOT_STARTED)?;
    server(server_name).with(None, |s, _, _| s.shares())
}

/// A server seen on the network: name, workgroup, comment.
#[derive(Clone, Debug)]
pub struct Seen {
    pub name: String,
    pub workgroup: String,
    pub comment: String,
    pub typ: u32,
}

/// The servers of `domain` (None: all known): LMHOSTS entries, servers
/// with sessions, those that answer mDNS and WS-Discovery, and the browse lists of SMB1 servers among them.
pub fn servers(domain: Option<&str>) -> Result<Vec<Seen>, u32> {
    let c = config().ok_or(NERR_WKSTA_NOT_STARTED)?;
    let mut seen: BTreeMap<String, Seen> = BTreeMap::new();
    let add = |seen: &mut BTreeMap<String, Seen>, s: Seen| {
        let e = seen.entry(s.name.clone()).or_insert(s.clone());
        if e.comment.is_empty() {
            e.comment = s.comment;
        }
        if e.workgroup.is_empty() {
            e.workgroup = s.workgroup;
        }
    };
    for h in lmhosts(&c) {
        let wg = h.domain.clone().unwrap_or_default();
        add(&mut seen, Seen { name: h.name, workgroup: wg, comment: String::new(), typ: 3 });
    }
    let known: Vec<Arc<Server>> = SERVERS.lock().values().cloned().collect();
    for s in &known {
        if smb::netbios::parse_ipv4(&s.name).is_none() && s.seen.load(Ordering::Relaxed) {
            add(&mut seen, Seen { name: s.name.clone(), workgroup: String::new(), comment: String::new(), typ: 3 });
        }
    }
    // The master browser of our workgroup, if NBNS knows one.
    if let Some(a) = nbns_query(&c, &c.workgroup, smb::netbios::MASTER_BROWSER) {
        let names = node_status(&c, a);
        if let Some(n) = names.iter().find(|n| n.typ == smb::netbios::SERVER) {
            add(&mut seen, Seen { name: n.name.clone(), workgroup: c.workgroup.clone(), comment: String::new(), typ: 3 });
        }
    }
    // Browse lists (SMB1 servers keep them) and each server's workgroup.
    let names: Vec<String> = seen.keys().cloned().collect();
    for n in names {
        let srv = server(&n);
        if let Ok(list) = srv.with(None, |s, _, _| s.servers(None, 0xFFFF_FFFF)) {
            for x in list {
                add(&mut seen, Seen { name: x.name, workgroup: String::new(), comment: x.comment, typ: x.typ });
            }
        }
        let wg = srv.with(None, |s, _, _| Ok(s.server_domain())).unwrap_or_default();
        if let Some(e) = seen.get_mut(&n) {
            if e.workgroup.is_empty() {
                e.workgroup = wg;
            }
        }
    }
    for f in discover(&c) {
        add(&mut seen, Seen { name: f.name, workgroup: f.workgroup, comment: f.comment, typ: 3 });
    }
    let mut v: Vec<Seen> = seen.into_values().collect();
    for s in v.iter_mut() {
        if s.workgroup.is_empty() {
            s.workgroup = c.workgroup.clone();
        }
    }
    if let Some(d) = domain {
        let d = smb::wire::upper(d);
        v.retain(|s| s.workgroup == d);
    }
    Ok(v)
}
