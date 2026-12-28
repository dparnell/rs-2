//! Everything else a stranger's bytes reach in the kernel: SMB servers
//! (and, in SMBSRV, clients), access points, what the hypervisor's file
//! shares answer, and ACPI's code.

use std::collections::VecDeque;

use smb::{Credentials, Disposition, Env, OpenArgs, Session, SetBasic};
use smbsrv::{Access, Basic, Conn, Ea, Entry, Host, Info, Kind, Open, Opened, Share, Volume};

use crate::{Rng, about};

fn damage(m: &mut Vec<u8>, r: &mut Rng) {
    for _ in 0..1 + r.below(3) {
        if m.is_empty() {
            return;
        }
        let most = if r.one_in(3) { usize::MAX } else { 160 };
        let o = r.below(m.len().min(most));
        match r.below(8) {
            0 => m[o] ^= 1 << r.below(8),
            1 => m[o] = r.odd() as u8,
            2 | 3 if o + 2 <= m.len() => m[o..o + 2].copy_from_slice(&(r.odd() as u16).to_le_bytes()),
            4 | 5 if o + 4 <= m.len() => m[o..o + 4].copy_from_slice(&(r.odd() as u32).to_le_bytes()),
            6 => m.truncate(r.below(m.len() + 1)),
            _ => m.extend((0..r.below(40)).map(|_| r.next() as u8)),
        }
    }
}

fn noise(r: &mut Rng, most: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for _ in 0..r.below(most / 4 + 1) {
        match r.below(4) {
            0 => v.extend((r.below(200) as u32).to_le_bytes()),
            1 => v.extend((r.below(200) as u16).to_le_bytes()),
            2 => v.extend((r.odd() as u32).to_le_bytes()),
            _ => v.extend(r.next().to_le_bytes()),
        }
    }
    v
}

// ---- SMB ----

/// A small server's files: a few names and one content.
struct Files {
    r: std::cell::RefCell<Rng>,
    data: Vec<u8>,
    eas: Vec<Ea>,
    /// The last one's number.
    leases: u32,
}

impl Files {
    fn it(&self, dir: bool) -> Info {
        Info { size: self.data.len() as u64, alloc: 4096, attrs: if dir { 0x10 } else { 0x20 }, created: 1 << 56, accessed: 1 << 56, written: 1 << 56, id: 7, ea_size: 20 }
    }
}

type Res<T> = smbsrv::Result<T>;

impl Host for Files {
    fn now(&self) -> u64 {
        1 << 56
    }
    fn random(&self, b: &mut [u8]) {
        b.iter_mut().for_each(|x| *x = self.r.borrow_mut().next() as u8);
    }
    fn name(&self) -> String {
        "BOX".into()
    }
    fn domain(&self) -> String {
        "WG".into()
    }
    fn guid(&self) -> [u8; 16] {
        [3; 16]
    }
    fn password(&self, _: &str) -> Option<[u8; 16]> {
        None
    }
    fn shares(&self) -> Vec<Share> {
        ["DATA", "TWO"].map(|n| Share { name: n.into(), kind: Kind::Disk, remark: "a share".into() }).into()
    }
    fn access(&self, _: &str, _: &str) -> Access {
        Access::Full
    }
    fn open(&mut self, o: &Open) -> Res<Opened> {
        let dir = o.dir.unwrap_or(o.path.is_empty() || o.path.starts_with('d'));
        Ok(Opened { handle: dir as u64, info: self.it(dir), action: 1 })
    }
    fn print(&mut self, _: &str, _: &str) -> Res<u64> {
        Ok(2)
    }
    fn close(&mut self, _: u64) {}
    fn read(&mut self, _: u64, at: u64, len: usize) -> Res<Vec<u8>> {
        let from = (at as usize).min(self.data.len());
        Ok(self.data[from..from.saturating_add(len).min(self.data.len())].to_vec())
    }
    fn write(&mut self, _: u64, _: u64, _: &[u8]) -> Res<()> {
        Ok(())
    }
    fn flush(&mut self, _: u64) -> Res<()> {
        Ok(())
    }
    fn info(&mut self, h: u64) -> Res<Info> {
        Ok(self.it(h == 1))
    }
    fn set_basic(&mut self, _: u64, _: &Basic) -> Res<()> {
        Ok(())
    }
    fn set_size(&mut self, _: u64, _: u64) -> Res<()> {
        Ok(())
    }
    fn rename(&mut self, _: u64, _: &str, _: bool) -> Res<()> {
        Ok(())
    }
    fn set_delete(&mut self, _: u64, _: bool) -> Res<()> {
        Ok(())
    }
    fn list(&mut self, _: u64) -> Res<Vec<Entry>> {
        Ok((0..40).map(|i| Entry { name: format!("entry number {i}.txt"), info: self.it(i % 5 == 0) }).collect())
    }
    fn volume(&mut self, _: &str) -> Res<Volume> {
        Ok(Volume { label: "VOL".into(), serial: 5, total: 1 << 30, free: 1 << 20, unit: 4096 })
    }
    fn lock(&mut self, _: u64, _: u64, _: u64, _: bool) -> Res<()> {
        Ok(())
    }
    fn unlock(&mut self, _: u64, _: u64, _: u64) -> Res<()> {
        Ok(())
    }
    fn lease(&mut self, _: u64, id: u32) -> bool {
        self.leases = id;
        !self.r.borrow_mut().one_in(4)
    }
    fn changed(&mut self) -> Vec<u32> {
        let mut r = self.r.borrow_mut();
        if r.one_in(3) { vec![1 + r.below(self.leases as usize + 1) as u32] } else { Vec::new() }
    }
    fn eas(&mut self, _: u64) -> Res<Vec<Ea>> {
        Ok(self.eas.clone())
    }
    fn set_eas(&mut self, _: u64, eas: &[Ea]) -> Res<()> {
        self.eas = eas.to_vec();
        Ok(())
    }
}

/// The line between client and server, where messages are changed.
struct Line {
    r: Rng,
    /// None: answers are made up (SMB1, which SMBSRV does not speak).
    server: Option<Conn<Files>>,
    inn: VecDeque<u8>,
    /// One answer in so many is damaged, and one request.
    wild: (usize, usize),
    left: u32,
}

/// An answer to an SMB1 request: its header, then something.
fn smb1_answer(q: &[u8], r: &mut Rng) -> Vec<u8> {
    let mut a = q[..32].to_vec();
    a[5..9].fill(0);
    if q[4] == 0x73 && r.one_in(2) {
        a[5..9].copy_from_slice(&0xC000_0016u32.to_le_bytes());
    }
    a[9] |= 0x80;
    if q[4] == 0x72 {
        a.push(17);
        let mut w = [0u8; 34];
        w[0] = 4;
        w[2] = 3;
        w[7..11].copy_from_slice(&[0, 0x40, 0, 0]);
        w[19..23].copy_from_slice(&(r.next() & 0x7fff_ffff | 0x54).to_le_bytes());
        w[33] = 8;
        a.extend(w);
        a.extend([20, 0]);
        a.extend([7; 20]);
        return a;
    }
    let words = r.below(40);
    a.push(words as u8);
    let mut w = noise(r, 200);
    w.resize(words * 2, 0);
    a.extend(w);
    let b = noise(r, 600);
    a.extend((b.len() as u16).to_le_bytes());
    a.extend(b);
    a
}

impl smb::Transport for Line {
    fn send(&mut self, data: &[u8]) -> smb::Result<()> {
        if self.left == 0 {
            return Err(smb::Error::Closed);
        }
        self.left -= 1;
        let mut m = data[4..].to_vec();
        let r = &mut self.r;
        if self.wild.1 != 0 && r.one_in(self.wild.1) {
            damage(&mut m, r);
        }
        let answers = match &mut self.server {
            None if m.len() >= 32 => vec![smb1_answer(&m, r)],
            None => return Ok(()),
            Some(s) => {
                let mut v = s.input(m).map_err(|_| smb::Error::Closed)?;
                v.extend(s.poll());
                v.extend(s.breaks());
                v
            }
        };
        for mut a in answers {
            if self.wild.0 != 0 && r.one_in(self.wild.0) {
                damage(&mut a, r);
            }
            let mut f = smbsrv::frame(&a);
            if self.wild.0 != 0 && r.one_in(60) {
                damage(&mut f, r);
            }
            self.inn.extend(f);
        }
        Ok(())
    }
    fn recv(&mut self, buf: &mut [u8]) -> smb::Result<usize> {
        let n = buf.len().min(self.inn.len()).min(1 + self.r.below(5000));
        for (b, x) in buf.iter_mut().zip(self.inn.drain(..n)) {
            *b = x;
        }
        Ok(n)
    }
    fn pending(&mut self) -> bool {
        !self.inn.is_empty()
    }
}

struct Now(std::cell::RefCell<Rng>);
impl Env for Now {
    fn now(&self) -> u64 {
        1 << 56
    }
    fn random(&self, b: &mut [u8]) {
        b.iter_mut().for_each(|x| *x = self.0.borrow_mut().next() as u8);
    }
}

fn smb_case(r: &mut Rng) {
    let one = r.one_in(4);
    let opt = smbsrv::Options { guest: true, max_dialect: [0x202, 0x210, 0x300, 0x302, 0x311][r.below(5)], ..Default::default() };
    let data = (0..r.below(200_000)).map(|i| i as u8).collect();
    let files = Files { r: std::cell::RefCell::new(r.clone()), data, eas: vec![("ONE".into(), 0, vec![1, 2, 3]), ("TWO.X".into(), 0x80, vec![9; 300])], leases: 0 };
    let line = Line {
        r: r.clone(),
        server: (!one).then(|| Conn::new(files, opt)),
        inn: VecDeque::new(),
        wild: [(0, 0), (4, 0), (20, 0), (0, 5), (0, 20), (10, 10)][r.below(6)],
        left: 300,
    };
    r.next();
    let o = smb::Options {
        server: "BOX".into(),
        netbios: false,
        calling: "ME".into(),
        cred: if r.one_in(2) { Credentials::default() } else { Credentials { user: "me".into(), password: "x".into(), domain: "WG".into(), workstation: "ME".into() } },
        smb2_only: !one && r.one_in(2),
        smb1_only: one,
        client_guid: [1; 16],
        max_dialect: 0,
        encrypt: false,
    };
    let Ok(mut s) = smb::connect(Box::new(line), Box::new(Now(std::cell::RefCell::new(r.clone()))), &o) else { return };
    smb_use(&mut *s, r);
}

/// The client's process gone wrong: its answers are damaged or noise
/// (`smb::remote`; the kernel trusts none of them).
struct Ill {
    r: Rng,
    host: smb::remote::Host,
    line: Option<Line>,
    wild: usize,
}

impl smb::remote::Link for Ill {
    fn ask(&mut self, op: u32, input: Vec<u8>, most: usize) -> smb::Result<Vec<u8>> {
        let (line, now) = (&mut self.line, Now(std::cell::RefCell::new(self.r.clone())));
        let mut a = Vec::new();
        self.host.answer(op, &input, || (Box::new(line.take().unwrap()), Box::new(now)), &mut a);
        self.r.next();
        if self.wild != 0 && self.r.one_in(self.wild) {
            if self.r.one_in(3) { a = noise(&mut self.r, 400) } else { damage(&mut a, &mut self.r) }
        }
        a.truncate(most);
        Ok(a)
    }
    fn pending(&mut self) -> bool {
        self.r.one_in(4)
    }
}

/// What a request is made of is damaged too: the process reads it.
fn remote_case(r: &mut Rng) {
    let files = Files { r: std::cell::RefCell::new(r.clone()), data: vec![1; 100_000], eas: vec![("ONE".into(), 0, vec![1, 2, 3])], leases: 0 };
    let line = Line { r: r.clone(), server: Some(Conn::new(files, smbsrv::Options { guest: true, ..Default::default() })), inn: VecDeque::new(), wild: (0, 0), left: 300 };
    let link = Ill { r: r.clone(), host: Default::default(), line: Some(line), wild: [0, 1, 3, 10, 30][r.below(5)] };
    r.next();
    let o = smb::Options { server: "BOX".into(), calling: "ME".into(), client_guid: [1; 16], ..Default::default() };
    if let Ok(mut s) = smb::remote::connect(Box::new(link), &o) {
        assert!((1024..=8 << 20).contains(&s.max_io()));
        smb_use(&mut *s, r);
    }
    for _ in 0..20 {
        let q = noise(r, 200);
        let op = r.below(50) as u32;
        smb::remote::read_datagram(op, &q);
        smb::remote::Host::default().answer(op.max(2), &q, || unreachable!(), &mut Vec::new());
        let a = noise(r, 200);
        let ask: smb::remote::asks::Ask = &|_, _, _| Some(a.clone());
        use smb::remote::asks::*;
        name_answer(ask, &q, 1);
        node_status(ask, &q, 1);
        mdns_servers(ask, &q, 1, [1; 4]);
        wsd_devices(ask, &q, &["x".into()], [1; 4]);
        wsd_computer(ask, &q, [1; 4]);
    }
}

fn smb_use(s: &mut dyn Session, r: &mut Rng) {
    let Ok(t) = s.tree_connect("DATA") else { return };
    let mut open = Vec::new();
    for _ in 0..r.below(40) {
        let t = t.id;
        let f = open.get(r.below(open.len())).copied().unwrap_or_default();
        let path = ["", "a.txt", "dir", "dir\\b.txt"][r.below(4)];
        let (off, len) = (r.odd(), r.below(400_000) as u32);
        match r.below(22) {
            0..=3 => {
                let mut a = OpenArgs::read();
                a.write = r.one_in(2);
                a.disposition = [Disposition::Open, Disposition::Create][r.below(2)];
                a.lease = r.one_in(2).then_some([5; 16]);
                if let Ok(o) = s.open(t, path, &a) {
                    open.push(o.file);
                }
            }
            4 | 5 => {
                if let Ok(v) = s.read(t, f, if r.one_in(3) { off } else { len as u64 / 2 }, len.min(s.max_io())) {
                    assert!(v.len() <= len as usize, "more read than asked for");
                }
            }
            6 => {
                let v = vec![1; len.min(s.max_io()) as usize];
                if let Ok(n) = s.write(t, f, off >> 1, &v) {
                    assert!(n as usize <= v.len(), "more written than given");
                }
            }
            7 => drop(s.list(t, path, "*")),
            8 => drop(s.stat(t, f)),
            9 => drop(s.stat_path(t, path)),
            10 => drop(s.eas(t, path)),
            11 => drop(s.set_eas(t, path, &[smb::Ea { flags: 0, name: b"X".to_vec(), value: vec![1; len as usize % 3000] }])),
            12 => drop(s.shares()),
            13 => drop(s.servers(None, u32::MAX)),
            14 => drop(s.fs_size(t)),
            15 => drop(s.broken_leases()),
            16 => drop(s.lock(t, f, off, len as u64, false)),
            17 => drop(s.set_basic_path(t, path, &SetBasic { created: off, accessed: 0, written: 0, attr: Some(1) })),
            18 => drop(s.rename(t, path, "other")),
            19 => drop(s.set_size(t, f, off)),
            20 => drop(s.echo()),
            _ => drop(s.close(t, f)),
        }
    }
    drop(s.logoff());
}

/// Discovery: answers from anyone on the network.
fn discover_case(r: &mut Rng) {
    use smb::{announce, discover};
    let me = announce::Me { name: "RS2BOX".into(), workgroup: "WG".into(), comment: "Attic".into(), uuid: discover::uuid([7; 16]), smb_port: 445, instance: 3 };
    let addr = [10, 0, 0, 1];
    let mut m = match r.below(5) {
        0 => announce::mdns_hello(&me, addr, false),
        1 => discover::mdns_browse(5),
        2 => announce::wsd_hello(&me, addr, "m", false).into_bytes(),
        3 => discover::wsd_probe("m").into_bytes(),
        _ => noise(r, 300),
    };
    damage(&mut m, r);
    let id = if m.len() > 2 { u16::from_be_bytes([m[0], m[1]]) } else { 0 };
    drop(discover::mdns_servers(&m, id, addr));
    let _ = discover::mdns_addr(&m, id, "RS2BOX");
    drop(announce::mdns(&m, 5353, &me, addr));
    drop(announce::nbns(&m, &me, addr));
    let _ = announce::http_whole(&m);
    drop(announce::wsd_http(&m, &me, "m"));
    drop(discover::wsd_computer(&m, addr));
    let t = String::from_utf8_lossy(&m);
    drop(announce::wsd(&t, &me, addr, "m"));
    drop(discover::wsd_devices(&t, &["m".into()], addr));
}

// ---- Wireless ----

fn wlan_case(r: &mut Rng) {
    use wlan::{ap::Authenticator, ie, mwifiex, reorder::Reorder, wpa::Supplicant};
    const RSN: [u8; 22] = [48, 20, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0];
    let mut ies = b"\0\x04home\x01\x08\x82\x84\x8b\x96\x0c\x12\x18\x24".to_vec();
    ies.extend(RSN);
    ies.extend([45, 26]);
    ies.extend([0xff; 26]);
    ies.extend([191, 12]);
    ies.extend([0xff; 12]);
    if r.one_in(3) { ies.extend(noise(r, 60)) }
    damage(&mut ies, r);
    let bss = ie::Bss::new([2; 6], -40, 100, 0x11, &ies, r.next() as u8);
    let _ = (bss.security(), bss.standard(), bss.ssid_text(), bss.wmm(), bss.band());
    let mut spec = noise(r, 200);
    drop(mwifiex::associate_body(&bss, Some(&RSN), mwifiex::HwSpec::parse(&spec).map(|s| mwifiex::Caps::from_spec(&s)).as_ref()));
    // A scan's answer: how many, their size, then each with its length.
    let mut one = [2, 2, 2, 2, 2, 2, 200].to_vec();
    one.extend([0u8; 12]);
    one.extend(&ies);
    let mut body = ((one.len() + 2) as u16).to_le_bytes().to_vec();
    body.push(1);
    body.extend((one.len() as u16).to_le_bytes());
    body.extend(&one);
    body.extend(noise(r, 40));
    if r.one_in(2) { damage(&mut body, r) }
    drop(mwifiex::parse_scan_response(&body));
    let mut ext = vec![0, 0, 0, 0, 0, 1];
    ext.extend(0x156u16.to_le_bytes());
    ext.extend(((ies.len() + 18) as u16).to_le_bytes());
    ext.extend([2; 6]);
    ext.extend([0; 12]);
    ext.extend(&ies);
    if r.one_in(2) { damage(&mut ext, r) }
    drop(mwifiex::parse_ext_scan_report(&ext));
    spec.extend(noise(r, 40));
    let _ = (mwifiex::response(&spec), mwifiex::event(&spec), mwifiex::key_api_version(&spec), mwifiex::addba_accept(&spec, 64), mwifiex::addba_req_result(&spec));
    let _ = (mwifiex::delba_tid(&spec), mwifiex::associate_result(&spec));
    // The four-way handshake with damage on the way.
    let (pmk, aa, spa) = ([1; 32], [2; 6], [4; 6]);
    let mut ap = Authenticator::new(pmk, aa, spa, RSN.to_vec());
    let mut me = Supplicant::new(pmk, aa, spa, RSN.to_vec(), [9; 32]);
    me.set_ap_rsn_ie(RSN.to_vec());
    for k in 0..6 {
        let mut p = match k { 0 => ap.msg1(), 1 | 2 => ap.msg3(), _ => ap.group1() };
        if r.one_in(3) { damage(&mut p, r) }
        for a in me.rx_eapol(&p) {
            if let wlan::wpa::Action::Send(mut m) = a {
                if r.one_in(4) { damage(&mut m, r) }
                let _ = (ap.rx_msg2(&m, &RSN), ap.rx_msg4(&m));
            }
        }
    }
    let (mut q, mut out, mut now) = (Reorder::new(), Vec::new(), 0u64);
    for i in 0..60u32 {
        let (tid, seq) = (r.below(3) as u8, if r.one_in(5) { r.next() as u16 } else { i as u16 });
        match r.below(12) {
            0 => q.start(tid, seq, r.odd() as u16, &mut out),
            1 => q.stop(tid, &mut out),
            2 => q.bar(tid, seq, now, &mut out),
            3 => q.tick(now, &mut out),
            _ => q.rx(tid, seq, i, now, &mut out),
        }
        now += r.below(80) as u64;
    }
    q.clear(&mut out);
}

// ---- 9P and FUSE ----

struct Share9(Rng);
impl ninep::Transport for Share9 {
    fn rpc(&mut self, q: &[u8], a: &mut Vec<u8>) -> ninep::Result<()> {
        let r = &mut self.0;
        let mut b = noise(r, 300);
        if q[4] == 100 && !r.one_in(8) {
            b = [&8192u32.to_le_bytes()[..], &8u16.to_le_bytes(), b"9P2000.L"].concat();
        }
        a.clear();
        a.extend(((b.len() + 7) as u32).to_le_bytes());
        a.push(q[4] + 1);
        a.extend(&q[5..7]);
        a.extend(b);
        if r.one_in(6) { damage(a, r) }
        Ok(())
    }
}

struct ShareF(Rng);
impl fuse::Transport for ShareF {
    fn rpc(&mut self, q: &[u8], a: &mut Vec<u8>, room: usize) -> fuse::Result<()> {
        let r = &mut self.0;
        let mut b = noise(r, 400);
        if q[4] == 26 && !r.one_in(8) {
            b = [&7u32.to_le_bytes()[..], &31u32.to_le_bytes(), &[0xff; 56]].concat();
        }
        a.clear();
        a.extend(((b.len() + 16) as u32).to_le_bytes());
        a.extend(0u32.to_le_bytes());
        a.extend(&q[8..16]);
        a.extend(b);
        if r.one_in(6) { damage(a, r) }
        a.truncate(room.max(16));
        Ok(())
    }
}

fn shares_case(r: &mut Rng) {
    let mut buf = vec![0u8; r.below(9000)];
    if let Ok(mut c) = ninep::Client::connect(Share9(r.clone()), 65536, "u", "") {
        for _ in 0..10 {
            let _ = c.walk(0, &["a", "b"]);
            let _ = (c.getattr(1), c.lopen(1, 0), c.statfs(1), c.max_io());
            if let Ok(n) = c.read(1, r.odd(), &mut buf) { assert!(n <= buf.len()) }
            let _ = c.write(1, r.odd(), &buf);
            drop(c.readdir(1));
        }
    }
    if let Ok(mut c) = fuse::Client::connect(ShareF(r.clone()), 65536) {
        for _ in 0..10 {
            let _ = (c.lookup(1, "a"), c.getattr(1), c.open(1, 0), c.statfs());
            if let Ok(n) = c.read(1, 1, r.odd(), &mut buf) { assert!(n <= buf.len()) }
            let _ = c.write(1, 1, r.odd(), &buf);
            drop(c.readdir(1));
        }
    }
}

// ---- ACPI ----

struct Ports(Rng);
impl aml::Host for Ports {
    fn read(&mut self, _: u8, _: u64, _: u8) -> Option<u64> {
        Some(self.0.odd())
    }
    fn write(&mut self, _: u8, _: u64, _: u8, _: u64) -> bool {
        true
    }
}

fn aml_case(r: &mut Rng) {
    let mut t = aml::asm::battery_ssdt(true);
    t.drain(..36);
    for _ in 0..r.below(4) {
        damage(&mut t, r);
    }
    let mut a = aml::Interp::new(Ports(r.clone()), 2);
    a.load(&t);
    for d in a.devices() {
        for m in ["_STA", "_BIF", "_BIX", "_BST", "_HID", "_PSR"] {
            drop(a.eval(&format!("{d}.{m}"), Vec::new()));
        }
    }
    drop(a.take_notifications());
}

pub fn case(seed: u64, filter: &str) {
    let mut r = Rng::new(seed);
    const ALL: [(&str, fn(&mut Rng)); 6] = [("smb", smb_case), ("remote", remote_case), ("discover", discover_case), ("wlan", wlan_case), ("shares", shares_case), ("aml", aml_case)];
    for (n, f) in ALL {
        if n.contains(filter) {
            about(n);
            f(&mut r);
        }
    }
}
