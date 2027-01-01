//! The protocol: RFC 4253 (transport), 4252 (login), 4254 (channels), with
//! one algorithm of each kind: curve25519-sha256, ssh-ed25519,
//! aes256-gcm@openssh.com.

use std::collections::HashMap;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use rs2crypto::aead::Gcm;
use rs2crypto::ed25519;
use rs2crypto::sha256::sha256;

use crate::wire::{Rd, Wr, base64};

const VERSION: &str = "SSH-2.0-rs2";

const DISCONNECT: u8 = 1;
const IGNORE: u8 = 2;
const UNIMPLEMENTED: u8 = 3;
const DEBUG: u8 = 4;
const SERVICE_REQUEST: u8 = 5;
const SERVICE_ACCEPT: u8 = 6;
const KEXINIT: u8 = 20;
const NEWKEYS: u8 = 21;
const KEX_INIT: u8 = 30;
const KEX_REPLY: u8 = 31;
const AUTH_REQUEST: u8 = 50;
const AUTH_FAILURE: u8 = 51;
const AUTH_SUCCESS: u8 = 52;
const AUTH_PK_OK: u8 = 60;
const GLOBAL_REQUEST: u8 = 80;
const REQUEST_FAILURE: u8 = 82;
const CH_OPEN: u8 = 90;
const CH_OPEN_OK: u8 = 91;
const CH_OPEN_FAILURE: u8 = 92;
const CH_WINDOW: u8 = 93;
const CH_DATA: u8 = 94;
const CH_EXT_DATA: u8 = 95;
const CH_EOF: u8 = 96;
const CH_CLOSE: u8 = 97;
const CH_REQUEST: u8 = 98;
const CH_SUCCESS: u8 = 99;
const CH_FAILURE: u8 = 100;

/// The longest packet read (RFC 4253 asks for 35000; OpenSSH takes 256 KB).
const LONGEST: usize = 256 * 1024;
/// What a channel may send before it hears more.
const WINDOW: u32 = 2 << 20;
/// The most data in a packet.
const PACKET: u32 = 32 * 1024;
const CHANNELS: usize = 16;

pub struct Server {
    pub seed: [u8; 32],
    pub keys: Vec<[u8; 32]>,
    /// For the batch files of commands.
    pub dir: std::path::PathBuf,
}

fn bad(s: &str) -> Error {
    Error::new(ErrorKind::InvalidData, s.to_string())
}

fn short<T>(v: Option<T>) -> Result<T> {
    v.ok_or_else(|| bad("a message is too short"))
}

/// `ssh-ed25519 BASE64 comment`, as in an .pub file.
pub fn public_key_line(l: &str) -> Option<[u8; 32]> {
    let mut w = l.split_whitespace();
    if w.next()? != "ssh-ed25519" {
        return None;
    }
    key_of(&base64(w.next()?)?)
}

/// The key in a public key blob.
fn key_of(blob: &[u8]) -> Option<[u8; 32]> {
    let mut r = Rd(blob);
    (r.bytes()? == b"ssh-ed25519").then_some(())?;
    let k = r.bytes()?.try_into().ok()?;
    r.0.is_empty().then_some(k)
}

/// One direction's cipher: the packet counter is part of its nonce.
struct Cipher {
    gcm: Gcm,
    iv: [u8; 12],
}

impl Cipher {
    fn step(&mut self) {
        let n = u64::from_be_bytes(self.iv[4..].try_into().unwrap()).wrapping_add(1);
        self.iv[4..].copy_from_slice(&n.to_be_bytes());
    }
}

/// The sending side, shared by all that send.
pub struct Out {
    stream: TcpStream,
    cipher: Option<Cipher>,
}

impl Out {
    fn packet(&mut self, payload: &[u8]) -> Result<()> {
        // (GCM: the length is outside what has to be whole blocks.)
        let (outside, block) = if self.cipher.is_some() { (0, 16) } else { (4, 8) };
        let mut pad = block - (outside + 1 + payload.len()) % block;
        if pad < 4 {
            pad += block;
        }
        let mut b = Vec::with_capacity(payload.len() + 64);
        b.extend((1 + payload.len() as u32 + pad as u32).to_be_bytes());
        b.push(pad as u8);
        b.extend(payload);
        b.extend(&crate::random::<32>()[..pad]);
        if let Some(c) = &mut self.cipher {
            let (len, data) = b.split_at_mut(4);
            let tag = c.gcm.seal(&c.iv, len, data);
            c.step();
            b.extend(tag);
        }
        self.stream.write_all(&b)
    }
}

/// The sending side as the threads have it.
#[derive(Clone)]
pub struct Sender_(Arc<Mutex<Out>>);

impl Sender_ {
    fn send(&self, m: Wr) -> Result<()> {
        self.0.lock().unwrap().packet(&m.0)
    }
}

/// How much the client takes of a channel.
struct Window {
    left: Mutex<(u32, bool)>,
    more: Condvar,
}

/// Where a channel's output goes: in pieces the client has room for.
#[derive(Clone)]
pub struct Pipe {
    out: Sender_,
    id: u32,
    packet: u32,
    window: Arc<Window>,
}

impl Pipe {
    fn put(&self, kind: Option<u32>, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let n = {
                let mut w = self.window.left.lock().unwrap();
                while w.0 == 0 && !w.1 {
                    w = self.window.more.wait(w).unwrap();
                }
                if w.1 {
                    return Err(ErrorKind::BrokenPipe.into());
                }
                let n = data.len().min(w.0 as usize).min(self.packet as usize);
                w.0 -= n as u32;
                n
            };
            let m = match kind {
                None => Wr::new(CH_DATA).u32(self.id),
                Some(k) => Wr::new(CH_EXT_DATA).u32(self.id).u32(k),
            };
            self.out.send(m.bytes(&data[..n]))?;
            data = &data[n..];
        }
        Ok(())
    }

    pub fn write(&self, data: &[u8]) -> Result<()> {
        self.put(None, data)
    }

    /// The end of it: EOF, the exit status, and the close.
    pub fn end(&self, status: Option<u32>) {
        let _ = self.out.send(Wr::new(CH_EOF).u32(self.id));
        if let Some(s) = status {
            let _ = self.out.send(Wr::new(CH_REQUEST).u32(self.id).text("exit-status").bool(false).u32(s));
        }
        let _ = self.out.send(Wr::new(CH_CLOSE).u32(self.id));
    }
}

struct Channel {
    pipe: Pipe,
    /// What the client sends; dropped at its EOF.
    input: Option<Sender<Vec<u8>>>,
    child: Option<Arc<Mutex<Child>>>,
    /// A terminal was asked for.
    tty: bool,
    line: Vec<u8>,
}

impl Channel {
    fn gone(&mut self) {
        self.input = None;
        self.pipe.window.left.lock().unwrap().1 = true;
        self.pipe.window.more.notify_all();
        if let Some(c) = &self.child {
            let _ = c.lock().unwrap().kill();
        }
    }
}

struct Conn<'a> {
    server: &'a Server,
    stream: TcpStream,
    out: Sender_,
    cipher: Option<Cipher>,
    session: Option<[u8; 32]>,
    client_version: Vec<u8>,
}

fn kexinit() -> Vec<u8> {
    let mut m = Wr::new(KEXINIT).raw(&crate::random::<16>());
    for l in [
        "curve25519-sha256,curve25519-sha256@libssh.org",
        "ssh-ed25519",
        "aes256-gcm@openssh.com",
        "aes256-gcm@openssh.com",
        "hmac-sha2-256",
        "hmac-sha2-256",
        "none",
        "none",
        "",
        "",
    ] {
        m = m.text(l);
    }
    m.bool(false).u32(0).0
}

impl Conn<'_> {
    fn packet(&mut self) -> Result<Vec<u8>> {
        let mut len = [0u8; 4];
        self.stream.read_exact(&mut len)?;
        let n = u32::from_be_bytes(len) as usize;
        if !(5..=LONGEST).contains(&n) || (self.cipher.is_some() && n % 16 != 0) {
            return Err(bad("a packet of an impossible length"));
        }
        let mut b = vec![0u8; n];
        self.stream.read_exact(&mut b)?;
        if let Some(c) = &mut self.cipher {
            let mut tag = [0u8; 16];
            self.stream.read_exact(&mut tag)?;
            if !c.gcm.open(&c.iv, &len, &mut b, &tag) {
                return Err(bad("a packet was changed on its way"));
            }
            c.step();
        }
        let pad = b[0] as usize;
        if pad + 2 > n {
            return Err(bad("a packet of padding only"));
        }
        b.truncate(n - pad);
        b.remove(0);
        Ok(b)
    }

    /// The next message that is not for this layer alone.
    fn message(&mut self) -> Result<Vec<u8>> {
        loop {
            let m = self.packet()?;
            match m[0] {
                IGNORE | DEBUG | UNIMPLEMENTED => {}
                DISCONNECT => return Err(ErrorKind::ConnectionAborted.into()),
                // New keys, asked for by the client.
                KEXINIT if self.session.is_some() => self.keys(Some(m))?,
                _ => return Ok(m),
            }
        }
    }

    /// Agree on keys. `theirs`: the client's KEXINIT when it came already.
    fn keys(&mut self, theirs: Option<Vec<u8>>) -> Result<()> {
        // Nothing else may be sent until the new keys are in use.
        let shared = self.out.clone();
        let mut out = shared.0.lock().unwrap();
        let ours = kexinit();
        out.packet(&ours)?;
        let theirs = match theirs {
            Some(m) => m,
            None => self.packet()?,
        };
        if theirs[0] != KEXINIT {
            return Err(bad("no key exchange"));
        }
        let mut r = Rd(&theirs[17.min(theirs.len())..]);
        let mut wrong_guess = false;
        for (i, name) in ["curve25519-sha256", "ssh-ed25519", "aes256-gcm@openssh.com", "aes256-gcm@openssh.com"].iter().enumerate() {
            let l = short(r.text())?;
            let has = |n: &str| l.split(',').any(|x| x == n);
            if !has(name) && !(i == 0 && has("curve25519-sha256@libssh.org")) {
                return Err(bad(&format!("the client has no {name}")));
            }
            wrong_guess |= i < 2 && !l.split(',').next().is_some_and(|x| x.starts_with(name));
        }
        for _ in 4..10 {
            short(r.bytes())?;
        }
        if short(r.bool())? && wrong_guess {
            self.packet()?;
        }
        let m = self.packet()?;
        let mut r = Rd(&m);
        if short(r.u8())? != KEX_INIT {
            return Err(bad("no public value"));
        }
        let qc: [u8; 32] = short(r.bytes())?.try_into().map_err(|_| bad("a public value of the wrong length"))?;
        let secret = crate::random::<32>();
        let mut base = [0u8; 32];
        base[0] = 9;
        let (Some(qs), Some(k)) = (ed25519::x25519(&secret, &base), ed25519::x25519(&secret, &qc)) else {
            return Err(bad("a public value that gives nothing"));
        };
        let host = Wr::default().text("ssh-ed25519").bytes(&ed25519::public_key(&self.server.seed)).0;
        let k = Wr::default().mpint(&k).0;
        let all = Wr::default().bytes(&self.client_version).text(VERSION).bytes(&theirs).bytes(&ours).bytes(&host).bytes(&qc).bytes(&qs).raw(&k);
        let h = sha256(&all.0);
        let sig = Wr::default().text("ssh-ed25519").bytes(&ed25519::sign(&self.server.seed, &h)).0;
        out.packet(&Wr::new(KEX_REPLY).bytes(&host).bytes(&qs).bytes(&sig).0)?;
        out.packet(&[NEWKEYS])?;
        let session = *self.session.get_or_insert(h);
        let make = |x: u8| sha256(&Wr::default().raw(&k).raw(&h).u8(x).raw(&session).0);
        let cipher = |iv: u8, key: u8| Cipher { gcm: Gcm::new(&make(key)), iv: make(iv)[..12].try_into().unwrap() };
        out.cipher = Some(cipher(b'B', b'D'));
        if self.packet()? != [NEWKEYS] {
            return Err(bad("no new keys"));
        }
        self.cipher = Some(cipher(b'A', b'C'));
        Ok(())
    }

    fn login(&mut self) -> Result<String> {
        let mut tries = 0;
        loop {
            let m = self.message()?;
            let mut r = Rd(&m[1..]);
            match m[0] {
                SERVICE_REQUEST => {
                    let name = short(r.text())?;
                    if name != "ssh-userauth" && name != "ssh-connection" {
                        return Err(bad("an unknown service"));
                    }
                    self.out.send(Wr::new(SERVICE_ACCEPT).text(&name))?;
                }
                AUTH_REQUEST => {
                    let (user, service, method) = (short(r.text())?, short(r.text())?, short(r.text())?);
                    if method == "publickey" && service == "ssh-connection" {
                        let signed = short(r.bool())?;
                        let (alg, blob) = (short(r.bytes())?, short(r.bytes())?);
                        let known = key_of(blob).filter(|k| alg == b"ssh-ed25519" && self.server.keys.contains(k));
                        match known {
                            Some(_) if !signed => {
                                self.out.send(Wr::new(AUTH_PK_OK).bytes(alg).bytes(blob))?;
                                continue;
                            }
                            Some(k) => {
                                let mut s = Rd(short(r.bytes())?);
                                let (kind, sig) = (short(s.bytes())?, short(s.bytes())?);
                                let what = Wr::default()
                                    .bytes(&self.session.unwrap())
                                    .u8(AUTH_REQUEST)
                                    .text(&user)
                                    .text(&service)
                                    .text(&method)
                                    .bool(true)
                                    .bytes(alg)
                                    .bytes(blob);
                                if kind == b"ssh-ed25519" && sig.try_into().is_ok_and(|s: &[u8; 64]| ed25519::verify(&k, &what.0, s)) {
                                    self.out.send(Wr::new(AUTH_SUCCESS))?;
                                    return Ok(user);
                                }
                            }
                            None => {}
                        }
                    }
                    // ("none", which asks for the list, is not a try.)
                    tries += (method != "none") as u32;
                    self.out.send(Wr::new(AUTH_FAILURE).text("publickey").bool(false))?;
                    if tries > 20 {
                        return Err(bad("too many tries to log in"));
                    }
                }
                _ => return Err(bad("something else than a login")),
            }
        }
    }

    fn channels(&mut self, list: &mut HashMap<u32, Channel>) -> Result<()> {
        let mut next = 0u32;
        loop {
            let m = self.message()?;
            let mut r = Rd(&m[1..]);
            match m[0] {
                GLOBAL_REQUEST => {
                    short(r.bytes())?;
                    if short(r.bool())? {
                        self.out.send(Wr::new(REQUEST_FAILURE))?;
                    }
                }
                CH_OPEN => {
                    let (kind, id, window, packet) = (short(r.text())?, short(r.u32())?, short(r.u32())?, short(r.u32())?);
                    if kind != "session" || list.len() >= CHANNELS || packet == 0 {
                        self.out.send(Wr::new(CH_OPEN_FAILURE).u32(id).u32(if kind == "session" { 4 } else { 3 }).text("not here").text(""))?;
                        continue;
                    }
                    let pipe = Pipe {
                        out: self.out.clone(),
                        id,
                        packet: packet.min(PACKET),
                        window: Arc::new(Window { left: Mutex::new((window, false)), more: Condvar::new() }),
                    };
                    list.insert(next, Channel { pipe, input: None, child: None, tty: false, line: Vec::new() });
                    self.out.send(Wr::new(CH_OPEN_OK).u32(id).u32(next).u32(WINDOW).u32(PACKET))?;
                    next += 1;
                }
                CH_WINDOW | CH_DATA | CH_EXT_DATA | CH_EOF | CH_CLOSE | CH_REQUEST => {
                    let id = short(r.u32())?;
                    let Some(c) = list.get_mut(&id) else { continue };
                    match m[0] {
                        CH_WINDOW => {
                            let n = short(r.u32())?;
                            let mut w = c.pipe.window.left.lock().unwrap();
                            w.0 = w.0.saturating_add(n);
                            c.pipe.window.more.notify_all();
                        }
                        CH_DATA => {
                            let d = short(r.bytes())?;
                            self.out.send(Wr::new(CH_WINDOW).u32(c.pipe.id).u32(d.len() as u32))?;
                            if c.tty {
                                typed(c, d);
                            } else if let Some(i) = &c.input {
                                let _ = i.send(d.to_vec());
                            }
                        }
                        CH_EOF => c.input = None,
                        CH_CLOSE => {
                            c.gone();
                            // (Ours may have gone out already: then this one
                            // is for a channel the client has forgotten.)
                            let _ = self.out.send(Wr::new(CH_CLOSE).u32(c.pipe.id));
                            list.remove(&id);
                        }
                        CH_REQUEST => {
                            let (what, answer) = (short(r.text())?, short(r.bool())?);
                            let ok = match what.as_str() {
                                "env" | "window-change" => true,
                                "pty-req" => {
                                    c.tty = true;
                                    true
                                }
                                "shell" if c.input.is_none() => start(c, None, &self.server.dir),
                                "exec" if c.input.is_none() => start(c, Some(short(r.text())?), &self.server.dir),
                                "subsystem" if c.input.is_none() && short(r.text())? == "sftp" => {
                                    let (tx, rx) = channel();
                                    c.input = Some(tx);
                                    c.tty = false;
                                    let pipe = c.pipe.clone();
                                    std::thread::spawn(move || {
                                        crate::sftp::serve(rx, &pipe);
                                        pipe.end(Some(0));
                                    });
                                    true
                                }
                                _ => false,
                            };
                            if answer {
                                self.out.send(Wr::new(if ok { CH_SUCCESS } else { CH_FAILURE }).u32(c.pipe.id))?;
                            }
                        }
                        _ => {}
                    }
                }
                _ => self.out.send(Wr::new(UNIMPLEMENTED).u32(0))?,
            }
        }
    }
}

/// Keys typed at a terminal: there is none behind it, only a pipe, so the
/// line is edited here and goes out when it is complete.
fn typed(c: &mut Channel, d: &[u8]) {
    let mut echo = Vec::new();
    for &b in d {
        match b {
            b'\r' | b'\n' => {
                echo.extend(b"\r\n");
                let mut l = std::mem::take(&mut c.line);
                l.extend(if cfg!(target_os = "linux") { &b"\r\n"[..] } else { b"\n" });
                if let Some(i) = &c.input {
                    let _ = i.send(l);
                }
            }
            8 | 127 => {
                if c.line.pop().is_some() {
                    echo.extend(b"\x08 \x08");
                }
            }
            // Ctrl+C: the line is not meant.
            3 => {
                c.line.clear();
                echo.extend(b"^C\r\n");
            }
            // Ctrl+D on an empty line: the end.
            4 if c.line.is_empty() => c.input = None,
            b if b >= 32 || b == 9 => {
                c.line.push(b);
                echo.push(b);
            }
            _ => {}
        }
    }
    // (Not waited for: the client reads what it typed.)
    if c.pipe.window.left.lock().unwrap().0 as usize > echo.len() {
        let _ = c.pipe.write(&echo);
    }
}

/// The shell, or a command for it. One with quotes goes into the file `batch`.
fn command(line: Option<&str>, batch: Option<&std::path::Path>) -> Command {
    let mut c;
    if cfg!(target_os = "linux") {
        c = Command::new(std::env::var("COMSPEC").unwrap_or("CMD.EXE".into()));
        if let Some(l) = line {
            c.arg("/C");
            if let (true, Some(f)) = (l.contains(['"', '\n']), batch) {
                let _ = std::fs::write(f, format!("@ECHO OFF\r\n{l}\r\n"));
                c.arg(f);
            } else {
                // Word by word: rs2libc puts quotes around one with spaces,
                // and CMD would look for a program of that name.
                c.args(l.split_whitespace());
            }
        }
    } else {
        c = Command::new("/bin/sh");
        if let Some(l) = line {
            c.arg("-c").arg(l);
        }
    }
    c
}

/// Start a command, or the shell, with its input and outputs on the channel.
fn start(c: &mut Channel, line: Option<String>, dir: &std::path::Path) -> bool {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let batch = dir.join(format!("SSH{n:05}.CMD"));
    let child = command(line.as_deref(), Some(&batch)).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            println!("SSHD: cannot start the shell: {e}");
            return false;
        }
    };
    let (mut stdin, mut stdout, mut stderr) = (child.stdin.take().unwrap(), child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let (tx, rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = channel();
    c.input = Some(tx);
    std::thread::spawn(move || {
        for d in rx {
            if stdin.write_all(&d).is_err() {
                break;
            }
        }
    });
    let child = Arc::new(Mutex::new(child));
    c.child = Some(child.clone());
    let (pipe, errors) = (c.pipe.clone(), c.pipe.clone());
    let e = std::thread::spawn(move || copy(&mut stderr, |d| errors.put(Some(1), d)));
    std::thread::spawn(move || {
        copy(&mut stdout, |d| pipe.write(d));
        let _ = e.join();
        // Not with the lock held all the time: a close kills the child.
        let status = loop {
            match child.lock().unwrap().try_wait() {
                Ok(Some(s)) => break s.code().unwrap_or(255) as u32,
                Ok(None) => {}
                Err(_) => break 255,
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let _ = std::fs::remove_file(&batch);
        pipe.end(Some(status));
    });
    true
}

fn copy(from: &mut impl Read, to: impl Fn(&[u8]) -> Result<()>) {
    let mut b = vec![0u8; PACKET as usize];
    loop {
        match from.read(&mut b) {
            Ok(0) | Err(_) => break,
            // (Read on when nobody takes it any more: the child is not to
            // wait for ever.)
            Ok(n) => {
                let _ = to(&b[..n]);
            }
        }
    }
}

pub fn serve(server: &Server, stream: TcpStream) -> Result<()> {
    let _ = stream.set_nodelay(true);
    // To log in in.
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut read = stream.try_clone()?;
    let mut out = Out { stream: stream.try_clone()?, cipher: None };
    out.stream.write_all(format!("{VERSION}\r\n").as_bytes())?;
    let mut client_version = Vec::new();
    loop {
        let mut b = [0u8];
        read.read_exact(&mut b)?;
        if b[0] == b'\n' {
            break;
        }
        client_version.push(b[0]);
        if client_version.len() > 255 {
            return Err(bad("not an SSH client"));
        }
    }
    if client_version.last() == Some(&b'\r') {
        client_version.pop();
    }
    if !client_version.starts_with(b"SSH-2.0-") {
        return Err(bad("not an SSH 2 client"));
    }
    let mut c = Conn { server, stream: read, out: Sender_(Arc::new(Mutex::new(out))), cipher: None, session: None, client_version };
    c.keys(None)?;
    let user = c.login()?;
    println!("SSHD: {} is in, from {}", user, stream.peer_addr().map(|a| a.to_string()).unwrap_or_default());
    stream.set_read_timeout(None)?;
    let mut list = HashMap::new();
    let r = c.channels(&mut list);
    for c in list.values_mut() {
        c.gone();
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
    match r {
        Err(e) if matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset) => Ok(()),
        r => r,
    }
}
