//! IPHLPAPI: the interfaces, their addresses, the routes, the ARP cache
//! and the resolver's settings, from rs2's TCP/IP stack. Java lists the
//! network interfaces with these, Oracle's client reads the DNS servers.
//!
//! An interface's index is its place in the stack's list plus 1; the
//! adapters are lan0, lan1... as OS/2 names them, the loopback "lo".

use alloc::vec::Vec;

use os2::net::{self, IfInfo, IF_LINK, IF_LOOPBACK, IF_UP};

use crate::{at, wr16, wr32, wrw, W};

const NO_ERROR: u32 = 0;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_NO_DATA: u32 = 232;

const IF_TYPE_ETHERNET: u32 = 6;
const IF_TYPE_LOOPBACK: u32 = 24;

struct Iface {
    index: u32,
    name: Vec<u8>,
    i: IfInfo,
}

impl Iface {
    fn loopback(&self) -> bool {
        self.i.flags & IF_LOOPBACK != 0
    }

    fn up(&self) -> bool {
        self.i.flags & IF_UP != 0 && (self.loopback() || self.i.flags & IF_LINK != 0)
    }

    fn kind(&self) -> u32 {
        if self.loopback() { IF_TYPE_LOOPBACK } else { IF_TYPE_ETHERNET }
    }

    fn descr(&self) -> Vec<u8> {
        if self.loopback() { b"Loopback Interface".to_vec() } else { alloc::format!("rs2 Ethernet Adapter ({})", self.i.name()).into_bytes() }
    }

    fn addrs(&self) -> Vec<([u8; 4], [u8; 4])> {
        net::if_addrs(self.index - 1)
    }
}

fn ifaces() -> Vec<Iface> {
    let mut lan = 0;
    net::interfaces()
        .into_iter()
        .enumerate()
        .map(|(k, i)| {
            let name = if i.flags & IF_LOOPBACK != 0 {
                b"lo".to_vec()
            } else {
                lan += 1;
                alloc::format!("lan{}", lan - 1).into_bytes()
            };
            Iface { index: k as u32 + 1, name, i }
        })
        .collect()
}

fn ip(a: [u8; 4]) -> u32 {
    u32::from_le_bytes(a)
}

fn put(p: usize, o: usize, b: &[u8]) {
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), (p + o) as *mut u8, b.len()) };
}

fn put_w(p: usize, o: usize, b: &[u8]) {
    for (i, &c) in b.iter().enumerate() {
        wr16(p, o + 2 * i, c as u16);
    }
}

fn clear(p: usize, n: usize) {
    unsafe { core::ptr::write_bytes(p as *mut u8, 0, n) };
}

/// Whether the caller's buffer holds `need` bytes; `*size` becomes what
/// it takes, as these calls answer.
fn room(buf: usize, size: *mut u32, need: usize, short: u32) -> Result<(), u32> {
    if size.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let have = unsafe { *size } as usize;
    unsafe { *size = need as u32 };
    if buf == 0 || have < need { Err(short) } else { Ok(()) }
}

// ---- Interfaces ----

const IFROW: usize = 860;

/// MIB_IFROW.
fn ifrow(p: usize, f: &Iface) {
    clear(p, IFROW);
    put_w(p, 0, &f.name);
    let d = f.descr();
    let up = f.up();
    let o: [(usize, u32); 17] = [
        (512, f.index),
        (516, f.kind()),
        (520, f.i.mtu),
        (524, if f.loopback() { 10_000_000 } else { 1_000_000_000 }),
        (528, if f.loopback() { 0 } else { 6 }),
        (540, 1),
        // MIB_IF_OPER_STATUS_OPERATIONAL or _NON_OPERATIONAL.
        (544, if up { 5 } else { 0 }),
        (552, f.i.rx_bytes),
        (556, f.i.rx_packets),
        (564, f.i.rx_dropped),
        (576, f.i.tx_bytes),
        (580, f.i.tx_packets),
        (548, 0),
        (560, 0),
        (568, 0),
        (572, 0),
        (600, d.len() as u32 + 1),
    ];
    for (k, v) in o {
        wr32(p, k, v);
    }
    if !f.loopback() {
        put(p, 532, &f.i.mac);
    }
    put(p, 604, &d);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetNumberOfInterfaces(n: *mut u32) -> u32 {
    if n.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { *n = ifaces().len() as u32 };
    NO_ERROR
}

/// GetIfTable(table, &size, order): the rows are in the index's order.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIfTable(table: usize, size: *mut u32, _order: i32) -> u32 {
    let v = ifaces();
    if let Err(e) = room(table, size, 4 + IFROW * v.len(), ERROR_INSUFFICIENT_BUFFER) {
        return e;
    }
    wr32(table, 0, v.len() as u32);
    for (k, f) in v.iter().enumerate() {
        ifrow(table + 4 + IFROW * k, f);
    }
    NO_ERROR
}

/// GetIfEntry(row): the interface whose dwIndex the row has.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIfEntry(row: usize) -> u32 {
    if row == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let want = crate::rd32(row, 512);
    match ifaces().iter().find(|f| f.index == want) {
        Some(f) => {
            ifrow(row, f);
            NO_ERROR
        }
        None => ERROR_INVALID_DATA,
    }
}

/// GetIpAddrTable(table, &size, order): MIB_IPADDRROW per address.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIpAddrTable(table: usize, size: *mut u32, order: i32) -> u32 {
    let mut v: Vec<(u32, [u8; 4], [u8; 4])> = ifaces().iter().flat_map(|f| f.addrs().into_iter().map(|(a, m)| (f.index, a, m)).collect::<Vec<_>>()).collect();
    if order != 0 {
        v.sort_by_key(|x| x.1);
    }
    if let Err(e) = room(table, size, 4 + 24 * v.len(), ERROR_INSUFFICIENT_BUFFER) {
        return e;
    }
    wr32(table, 0, v.len() as u32);
    for (k, (index, a, m)) in v.iter().enumerate() {
        let p = table + 4 + 24 * k;
        wr32(p, 0, ip(*a));
        wr32(p, 4, *index);
        wr32(p, 8, ip(*m));
        // The broadcast address's host bit, as Windows gives it.
        wr32(p, 12, 1);
        wr32(p, 16, 65535);
        wr16(p, 20, 0);
        // MIB_IPADDR_PRIMARY
        wr16(p, 22, 1);
    }
    NO_ERROR
}

// ---- Adapters ----

/// IP_ADDR_STRING: the next one, the address and mask as text, the
/// address.
const ADDR_STRING: usize = at(40, 48);

fn addr_string(p: usize, a: [u8; 4], m: [u8; 4], next: usize) {
    clear(p, ADDR_STRING);
    wrw(p, 0, next);
    put(p, W, net::ip(a).as_bytes());
    put(p, W + 16, net::ip(m).as_bytes());
    wr32(p, W + 32, ip(a));
}

const ADAPTER_INFO: usize = at(640, 704);

/// GetAdaptersInfo(list, &size): IP_ADAPTER_INFO per adapter (not the
/// loopback), each followed by its further addresses.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAdaptersInfo(buf: usize, size: *mut u32) -> u32 {
    let v: Vec<(Iface, Vec<([u8; 4], [u8; 4])>)> = ifaces().into_iter().filter(|f| !f.loopback()).map(|f| { let a = f.addrs(); (f, a) }).collect();
    if v.is_empty() {
        return ERROR_NO_DATA;
    }
    let need: usize = v.iter().map(|(_, a)| ADAPTER_INFO + ADDR_STRING * a.len().saturating_sub(1)).sum();
    if let Err(e) = room(buf, size, need, ERROR_BUFFER_OVERFLOW) {
        return e;
    }
    // After the pointer to the next, everything is 4 bytes further on in
    // Win64, up to the address lists.
    const LIST: usize = at(428, 440);
    let mut p = buf;
    let n = v.len();
    for (k, (f, addrs)) in v.iter().enumerate() {
        let len = ADAPTER_INFO + ADDR_STRING * addrs.len().saturating_sub(1);
        clear(p, len);
        wrw(p, 0, if k + 1 < n { p + len } else { 0 });
        wr32(p, at(4, 8), f.index);
        put(p, at(8, 12), &f.name);
        put(p, at(268, 272), &f.descr());
        wr32(p, at(400, 404), 6);
        put(p, at(404, 408), &f.i.mac);
        wr32(p, at(412, 416), f.index);
        wr32(p, at(416, 420), IF_TYPE_ETHERNET);
        if addrs.is_empty() {
            addr_string(p + LIST, [0; 4], [0; 4], 0);
        }
        for (j, (a, m)) in addrs.iter().enumerate() {
            let to = if j == 0 { p + LIST } else { p + ADAPTER_INFO + ADDR_STRING * (j - 1) };
            let next = if j + 1 < addrs.len() { p + ADAPTER_INFO + ADDR_STRING * j } else { 0 };
            addr_string(to, *a, *m, next);
        }
        addr_string(p + LIST + ADDR_STRING, f.i.gateway, if f.i.gateway == [0; 4] { [0; 4] } else { [255; 4] }, 0);
        p += len;
    }
    NO_ERROR
}

/// The buffer of GetAdaptersAddresses as it fills: with no buffer, only
/// counted.
struct Out {
    base: usize,
    at: usize,
}

impl Out {
    fn take(&mut self, n: usize) -> usize {
        let p = self.base + self.at;
        self.at += (n + 7) & !7;
        if self.base != 0 {
            clear(p, n);
        }
        p
    }

    fn w32(&self, p: usize, o: usize, v: u32) {
        if self.base != 0 {
            wr32(p, o, v);
        }
    }

    fn word(&self, p: usize, o: usize, v: usize) {
        if self.base != 0 {
            wrw(p, o, v);
        }
    }

    fn wide(&mut self, s: &[u8]) -> usize {
        let p = self.take(2 * s.len() + 2);
        if self.base != 0 {
            put_w(p, 0, s);
        }
        p
    }

    /// A SOCKET_ADDRESS (at `p` + 12, or 16) to a sockaddr_in.
    fn sockaddr(&mut self, p: usize, a: [u8; 4]) {
        let s = self.take(16);
        if self.base != 0 {
            wr16(s, 0, 2);
            put(s, 4, &a);
        }
        self.word(p, at(12, 16), s);
        self.w32(p, at(16, 24), 16);
    }
}

/// IP_ADAPTER_ADDRESSES as Windows XP has it, per interface.
fn adapters(o: &mut Out, flags: u32) {
    let dns = servers();
    let suffix = domain();
    let mut link = 0;
    for f in ifaces() {
        let p = o.take(at(144, 184));
        if link != 0 {
            o.word(link, 0, p);
        }
        link = p + 8;
        o.w32(p, 0, at(144, 184) as u32);
        o.w32(p, 4, f.index);
        let name = o.take(f.name.len() + 1);
        if o.base != 0 {
            put(name, 0, &f.name);
        }
        o.word(p, at(12, 16), name);
        // GAA_FLAG_SKIP_UNICAST, GAA_FLAG_SKIP_DNS_SERVER.
        if flags & 1 == 0 {
            let mut last = p + at(16, 24);
            for (a, _) in f.addrs() {
                let u = o.take(at(48, 64));
                o.word(last, 0, u);
                last = u + 8;
                o.w32(u, 0, at(48, 64) as u32);
                // IP_ADAPTER_ADDRESS_DNS_ELIGIBLE
                o.w32(u, 4, !f.loopback() as u32);
                o.sockaddr(u, a);
                o.w32(u, at(20, 32), 1);
                o.w32(u, at(24, 36), 1);
                // IpDadStatePreferred, for ever.
                o.w32(u, at(28, 40), 4);
                o.w32(u, at(32, 44), u32::MAX);
                o.w32(u, at(36, 48), u32::MAX);
                o.w32(u, at(40, 52), u32::MAX);
            }
        }
        if flags & 8 == 0 && !f.loopback() {
            let mut last = p + at(28, 48);
            for a in &dns {
                let d = o.take(at(24, 32));
                o.word(last, 0, d);
                last = d + 8;
                o.w32(d, 0, at(20, 32) as u32);
                o.sockaddr(d, *a);
            }
        }
        let s = o.wide(if f.loopback() { b"" } else { &suffix });
        o.word(p, at(32, 56), s);
        let s = o.wide(&f.descr());
        o.word(p, at(36, 64), s);
        let s = o.wide(&f.name);
        o.word(p, at(40, 72), s);
        if !f.loopback() {
            if o.base != 0 {
                put(p, at(44, 80), &f.i.mac);
            }
            o.w32(p, at(52, 88), 6);
        }
        o.w32(p, at(60, 96), f.i.mtu);
        o.w32(p, at(64, 100), f.kind());
        o.w32(p, at(68, 104), if f.up() { 1 } else { 2 });
    }
}

/// NotifyAddrChange(&handle, overlapped): the event when an address
/// changes, which rs2 does not tell: it stays pending. Without them the
/// call waits for one.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NotifyAddrChange(h: *mut usize, ov: *const usize) -> u32 {
    if h.is_null() || ov.is_null() {
        loop {
            unsafe { crate::Sleep(u32::MAX) };
        }
    }
    unsafe { *h = *ov.add(if crate::W == 8 { 3 } else { 4 }) };
    997 // ERROR_IO_PENDING
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CancelIPChangeNotify(_ov: usize) -> i32 {
    1
}

/// GetAdaptersAddresses(family, flags, 0, list, &size): IPv4 only.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAdaptersAddresses(family: u32, flags: u32, _r: usize, buf: usize, size: *mut u32) -> u32 {
    if family != 0 && family != 2 {
        return ERROR_NO_DATA;
    }
    let mut o = Out { base: 0, at: 0 };
    adapters(&mut o, flags);
    if o.at == 0 {
        return ERROR_NO_DATA;
    }
    // Some room in case an address comes up in between.
    if let Err(e) = room(buf, size, o.at + 512, ERROR_BUFFER_OVERFLOW) {
        return e;
    }
    adapters(&mut Out { base: buf, at: 0 }, flags);
    NO_ERROR
}

// ---- The resolver ----

fn servers() -> Vec<[u8; 4]> {
    tcpipcore::resolv::server_addrs()
}

fn domain() -> Vec<u8> {
    tcpipcore::resolv::domain()
}

/// GetNetworkParams(info, &size): FIXED_INFO, the host's name and
/// domain and the DNS servers.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetNetworkParams(buf: usize, size: *mut u32) -> u32 {
    let dns = servers();
    const INFO: usize = at(584, 600);
    let need = INFO + ADDR_STRING * dns.len().saturating_sub(1);
    if let Err(e) = room(buf, size, need, ERROR_BUFFER_OVERFLOW) {
        return e;
    }
    clear(buf, need);
    let h = net::hostname();
    put(buf, 0, &h.as_bytes()[..h.len().min(131)]);
    let d = domain();
    put(buf, 132, &d[..d.len().min(131)]);
    for (k, a) in dns.iter().enumerate() {
        let to = if k == 0 { buf + at(268, 272) } else { buf + INFO + ADDR_STRING * (k - 1) };
        let next = if k + 1 < dns.len() { buf + INFO + ADDR_STRING * k } else { 0 };
        addr_string(to, *a, [0; 4], next);
    }
    // BROADCAST_NODETYPE; DNS for NetBIOS names.
    wr32(buf, at(308, 320), 1);
    wr32(buf, at(580, 592), 1);
    NO_ERROR
}

// ---- Routes and ARP ----

/// GetIpForwardTable(table, &size, order): MIB_IPFORWARDROW per route.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIpForwardTable(table: usize, size: *mut u32, _order: i32) -> u32 {
    let v = net::routes();
    if let Err(e) = room(table, size, 4 + 56 * v.len(), ERROR_INSUFFICIENT_BUFFER) {
        return e;
    }
    wr32(table, 0, v.len() as u32);
    for (k, r) in v.iter().enumerate() {
        let p = table + 4 + 56 * k;
        clear(p, 56);
        wr32(p, 0, ip(r.dest));
        wr32(p, 4, ip(r.mask));
        wr32(p, 12, ip(r.gateway));
        wr32(p, 16, r.index + 1);
        // Through a gateway (indirect 4) or not (direct 3); set up by
        // the stack (local 2) or by ROUTE (netmgmt 3).
        wr32(p, 20, if r.flags & 2 != 0 { 4 } else { 3 });
        wr32(p, 24, if r.auto { 2 } else { 3 });
        wr32(p, 36, r.metric.max(1));
        for o in [40, 44, 48, 52] {
            wr32(p, o, u32::MAX);
        }
    }
    NO_ERROR
}

/// GetBestInterface(address, &index): the route with the longest mask.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetBestInterface(addr: u32, index: *mut u32) -> u32 {
    if index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let best = if addr as u8 == 127 {
        ifaces().iter().find(|f| f.loopback()).map(|f| f.index)
    } else {
        net::routes().iter().filter(|r| addr & ip(r.mask) == ip(r.dest)).max_by_key(|r| ip(r.mask).count_ones()).map(|r| r.index + 1)
    };
    match best {
        Some(i) => {
            unsafe { *index = i };
            NO_ERROR
        }
        // ERROR_NETWORK_UNREACHABLE
        None => 1231,
    }
}

/// GetIpNetTable(table, &size, order): the ARP cache.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIpNetTable(table: usize, size: *mut u32, _order: i32) -> u32 {
    let v: Vec<net::ArpEntry> = net::arp_table().into_iter().filter(|e| e.complete).collect();
    if v.is_empty() {
        return ERROR_NO_DATA;
    }
    if let Err(e) = room(table, size, 4 + 24 * v.len(), ERROR_INSUFFICIENT_BUFFER) {
        return e;
    }
    wr32(table, 0, v.len() as u32);
    for (k, e) in v.iter().enumerate() {
        let p = table + 4 + 24 * k;
        clear(p, 24);
        wr32(p, 0, e.index + 1);
        wr32(p, 4, 6);
        put(p, 8, &e.mac);
        wr32(p, 16, ip(e.ip));
        wr32(p, 20, if e.permanent { 4 } else { 3 });
    }
    NO_ERROR
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFriendlyIfIndex(index: u32) -> u32 {
    index & 0x00ff_ffff
}

// ---- Interfaces by name ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn if_nametoindex(name: *const u8) -> u32 {
    let n = unsafe { crate::cstr(name) };
    ifaces().iter().find(|f| f.name.eq_ignore_ascii_case(n)).map_or(0, |f| f.index)
}

/// if_indextoname(index, buffer of IF_NAMESIZE, 257, bytes).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn if_indextoname(index: u32, out: *mut u8) -> *mut u8 {
    match ifaces().iter().find(|f| f.index == index) {
        Some(f) => {
            put(out as usize, 0, &f.name);
            put(out as usize, f.name.len(), &[0]);
            out
        }
        None => core::ptr::null_mut(),
    }
}

// ---- Vista's tables ----

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LocalAlloc"]
    fn LocalAlloc(flags: u32, n: usize) -> usize;
    #[link_name = "W32KERN.LocalFree"]
    fn LocalFree(p: usize) -> usize;
}

const IF_ROW2: usize = 1352;
const UNICAST_ROW: usize = 80;

/// NET_LUID: the type of the interface and its number.
fn luid(f: &Iface) -> u64 {
    (f.kind() as u64) << 48 | (f.index as u64) << 24
}

fn wr64(p: usize, o: usize, v: u64) {
    wr32(p, o, v as u32);
    wr32(p, o + 4, (v >> 32) as u32);
}

/// MIB_IF_ROW2.
fn if_row2(p: usize, f: &Iface) {
    clear(p, IF_ROW2);
    wr64(p, 0, luid(f));
    wr32(p, 8, f.index);
    wr32(p, 12, 0x7252_5332);
    wr32(p, 24, f.index);
    put_w(p, 28, &f.name);
    let d = f.descr();
    put_w(p, 542, &d);
    if !f.loopback() {
        wr32(p, 1056, 6);
        put(p, 1060, &f.i.mac);
        put(p, 1092, &f.i.mac);
    }
    wr32(p, 1124, f.i.mtu);
    wr32(p, 1128, f.kind());
    // NdisMedium802_3, NdisMediumLoopback; NET_IF_ACCESS_BROADCAST or
    // _LOOPBACK.
    wr32(p, 1136, if f.loopback() { 17 } else { 0 });
    wr32(p, 1140, if f.loopback() { 0 } else { 14 });
    wr32(p, 1144, if f.loopback() { 1 } else { 2 });
    // HardwareInterface, ConnectorPresent.
    unsafe { *((p + 1152) as *mut u8) = if f.loopback() { 0 } else { 5 } };
    // IfOperStatusUp or Down, administratively up, connected or not.
    wr32(p, 1156, if f.up() { 1 } else { 2 });
    wr32(p, 1160, 1);
    wr32(p, 1164, if f.up() { 1 } else { 2 });
    wr32(p, 1184, 1);
    wr64(p, 1192, 1_000_000_000);
    wr64(p, 1200, 1_000_000_000);
    wr64(p, 1208, f.i.rx_bytes as u64);
    wr64(p, 1216, f.i.rx_packets as u64);
    wr64(p, 1280, f.i.tx_bytes as u64);
    wr64(p, 1288, f.i.tx_packets as u64);
}

/// A table of `n` rows of `size` bytes from FreeMibTable's memory.
fn mib_table(out: *mut usize, n: usize, size: usize) -> Result<usize, u32> {
    if out.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let t = unsafe { LocalAlloc(0x40, 8 + size * n.max(1)) };
    if t == 0 {
        return Err(8);
    }
    wr32(t, 0, n as u32);
    unsafe { *out = t };
    Ok(t + 8)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIfTable2(out: *mut usize) -> u32 {
    let v = ifaces();
    match mib_table(out, v.len(), IF_ROW2) {
        Ok(t) => {
            v.iter().enumerate().for_each(|(k, f)| if_row2(t + k * IF_ROW2, f));
            NO_ERROR
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIfTable2Ex(_level: u32, out: *mut usize) -> u32 {
    GetIfTable2(out)
}

/// GetIfEntry2(row): by its LUID or index.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIfEntry2(row: usize) -> u32 {
    if row == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let l = unsafe { (row as *const u64).read_unaligned() };
    let i = unsafe { ((row + 8) as *const u32).read_unaligned() };
    match ifaces().iter().find(|f| if l != 0 { luid(f) == l } else { f.index == i }) {
        Some(f) => {
            if_row2(row, f);
            NO_ERROR
        }
        None => 2,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreeMibTable(t: usize) {
    if t != 0 {
        unsafe { LocalFree(t) };
    }
}

/// GetUnicastIpAddressTable(family, &table): IPv4's.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUnicastIpAddressTable(family: u32, out: *mut usize) -> u32 {
    let mut v = Vec::new();
    if family == 0 || family == 2 {
        for f in ifaces() {
            for a in f.addrs() {
                v.push((luid(&f), f.index, a));
            }
        }
    }
    let t = match mib_table(out, v.len(), UNICAST_ROW) {
        Ok(t) => t,
        Err(e) => return e,
    };
    for (k, (l, index, (a, mask))) in v.into_iter().enumerate() {
        let p = t + k * UNICAST_ROW;
        wr16(p, 0, 2);
        put(p, 4, &a);
        wr64(p, 32, l);
        wr32(p, 40, index);
        // Set by hand, for ever, no duplicate found.
        wr32(p, 44, 1);
        wr32(p, 48, 1);
        wr32(p, 52, u32::MAX);
        wr32(p, 56, u32::MAX);
        unsafe { *((p + 60) as *mut u8) = u32::from_be_bytes(mask).leading_ones() as u8 };
        wr32(p, 64, 4);
    }
    NO_ERROR
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAnycastIpAddressTable(_family: u32, out: *mut usize) -> u32 {
    mib_table(out, 0, 72).map_or_else(|e| e, |_| NO_ERROR)
}

/// "ethernet_1", "loopback_2": the names of the interface's kind and
/// number.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertInterfaceLuidToNameW(l: *const u64, name: usize, len: usize) -> u32 {
    if l.is_null() || name == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let l = unsafe { l.read_unaligned() };
    let Some(f) = ifaces().into_iter().find(|f| luid(f) == l) else { return ERROR_INVALID_PARAMETER };
    let mut n = alloc::format!("{}_{}", if f.loopback() { "loopback" } else { "ethernet" }, f.index).into_bytes();
    n.push(0);
    if n.len() > len {
        return 8;
    }
    put_w(name, 0, &n);
    NO_ERROR
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertInterfaceNameToLuidW(name: *const u16, l: *mut u64) -> u32 {
    if l.is_null() || name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut n = 0u32;
    let mut p = name;
    let mut digits = false;
    // (The number after the last '_'.)
    while let c @ 1.. = unsafe { *p } {
        if c == b'_' as u16 {
            (n, digits) = (0, true);
        } else if digits && (48..58).contains(&c) {
            n = n.wrapping_mul(10).wrapping_add(c as u32 - 48);
        }
        p = unsafe { p.add(1) };
    }
    match ifaces().iter().find(|f| f.index == n) {
        Some(f) => {
            unsafe { l.write_unaligned(luid(f)) };
            NO_ERROR
        }
        None => 123,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertLengthToIpv4Mask(n: u32, mask: *mut u32) -> u32 {
    if n > 32 || mask.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let m = if n == 0 { 0 } else { u32::MAX << (32 - n) };
    unsafe { *mask = m.to_be() };
    NO_ERROR
}
