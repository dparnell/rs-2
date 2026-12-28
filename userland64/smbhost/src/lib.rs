//! SMBHOST.EXE: the LAN requester's SMB client in a process of its own
//! (docs/LAN.md). The kernel starts it (unless `process = no` stands in
//! IBMLAN.INI) and asks it for everything it wants of a server
//! (kernel/src/fs/redirproc.rs, `smb::remote`); it is of no use started by
//! hand. It has no socket and no file: the bytes of its sessions come from
//! the kernel and go there.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use os2::*;
use smb::remote::{op, ord, read_datagram, Host};

os2::entry!(main);

/// The kernel's calls (`smb::remote::ord`).
mod sys {
    unsafe extern "C" {
        #[link_name = "RS2API.850"]
        pub fn serve(id: u64, data: *const u8, len: usize, req: *mut [u64; 4], buf: *mut u8, cap: usize) -> u32;
        #[link_name = "RS2API.851"]
        pub fn recv(session: u64, buf: *mut u8, cap: usize, got: *mut u32, all: u32) -> u32;
        #[link_name = "RS2API.852"]
        pub fn send(session: u64, data: *const u8, len: usize, data2: *const u8, len2: usize) -> u32;
        #[link_name = "RS2API.853"]
        pub fn pending(session: u64) -> u32;
        #[link_name = "RS2API.854"]
        pub fn env(out: *mut u8) -> u32;
        #[link_name = "RS2API.855"]
        pub fn panic(text: *const u8, len: usize) -> u32;
    }
}

const ERROR_INTERRUPT: u32 = 95;
const STACK: u32 = 256 * 1024;
/// A thread keeps its buffers up to this size (the largest read or write,
/// and what goes with it).
const KEEP: usize = 2 << 20;

// ---- What the client needs ----

/// A session's connection. Small pieces (each message starts with four
/// bytes that say how long it is) come out of a buffer, so that not each
/// is a call.
struct Wire {
    session: u64,
    buf: Vec<u8>,
    at: usize,
    /// What is asked is to look for news. Otherwise the kernel looks itself,
    /// once it has the answer: only what is here already is read.
    listen: Arc<AtomicBool>,
}

/// Bytes read ahead.
const AHEAD: usize = 16 << 10;

impl Wire {
    /// `all`: less than `b` only at the end.
    fn read(&self, b: &mut [u8], all: bool) -> smb::Result<usize> {
        let mut got = 0;
        match unsafe { sys::recv(self.session, b.as_mut_ptr(), b.len(), &mut got, all as u32) } {
            0 => Ok(got as usize),
            e => Err(smb::Error::Io(e)),
        }
    }
}

impl smb::Transport for Wire {
    fn send(&mut self, d: &[u8]) -> smb::Result<()> {
        self.send2(d, &[])
    }
    fn send2(&mut self, a: &[u8], b: &[u8]) -> smb::Result<()> {
        match unsafe { sys::send(self.session, a.as_ptr(), a.len(), b.as_ptr(), b.len()) } {
            0 => Ok(()),
            e => Err(smb::Error::Io(e)),
        }
    }
    fn recv_exact(&mut self, mut b: &mut [u8]) -> smb::Result<()> {
        while !b.is_empty() {
            // (Much of it: in one call, however it arrives.)
            let n = if self.at == self.buf.len() && b.len() >= AHEAD { self.read(b, true)? } else { self.recv(b)? };
            if n == 0 {
                return Err(smb::Error::Closed);
            }
            b = &mut b[n..];
        }
        Ok(())
    }
    fn recv(&mut self, b: &mut [u8]) -> smb::Result<usize> {
        if self.at == self.buf.len() {
            if b.len() >= AHEAD {
                return self.read(b, false);
            }
            let mut v = core::mem::take(&mut self.buf);
            v.resize(AHEAD, 0);
            let n = self.read(&mut v, false)?;
            v.truncate(n);
            (self.buf, self.at) = (v, 0);
        }
        let n = b.len().min(self.buf.len() - self.at);
        b[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
    fn pending(&mut self) -> bool {
        self.at < self.buf.len() || self.listen.load(Ordering::Relaxed) && unsafe { sys::pending(self.session) } != 0
    }
}

struct Env;

impl smb::Env for Env {
    fn now(&self) -> u64 {
        let mut b = [0u8; 8 + ord::RANDOM];
        unsafe { sys::env(b.as_mut_ptr()) };
        u64::from_le_bytes(b[..8].try_into().unwrap())
    }
    fn random(&self, out: &mut [u8]) {
        for piece in out.chunks_mut(ord::RANDOM) {
            let mut b = [0u8; 8 + ord::RANDOM];
            // (Keys come from it: never without.)
            assert!(unsafe { sys::env(b.as_mut_ptr()) } == 0, "no random numbers");
            piece.copy_from_slice(&b[8..8 + piece.len()]);
        }
    }
}

// ---- Threads ----

struct Lock<T>(AtomicBool, UnsafeCell<T>);
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    const fn new(v: T) -> Self {
        Lock(AtomicBool::new(false), UnsafeCell::new(v))
    }
    fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        while self.0.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            unsafe { DosSleep(0) };
        }
        let r = f(unsafe { &mut *self.1.get() });
        self.0.store(false, Ordering::Release);
        r
    }
}

/// A session, and whether it looks for news ([`Wire::listen`]).
struct Session(Lock<Host>, Arc<AtomicBool>);

/// The sessions. The kernel asks for one thing at a time of each, so
/// nobody ever waits for a session's lock.
static SESSIONS: Lock<BTreeMap<u64, Arc<Session>>> = Lock::new(BTreeMap::new());

/// Threads there are, and those that wait for a request.
static THREADS: AtomicU32 = AtomicU32::new(0);
static IDLE: AtomicU32 = AtomicU32::new(0);
/// Servers that can be waited for at once.
const THREADS_MAX: u32 = 64;

/// The kernel wants the process to misbehave on certain names.
static TEST: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn thread(_: usize) {
    serve();
}

fn another() {
    let mut t = 0;
    if THREADS.fetch_add(1, Ordering::Relaxed) >= THREADS_MAX || unsafe { DosCreateThread(&mut t, Some(thread), 0, 0, STACK) } != 0 {
        THREADS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn panicked(i: &core::panic::PanicInfo) {
    let t = i.to_string();
    unsafe { sys::panic(t.as_ptr(), t.len()) };
}

fn main(s: &Startup) -> u32 {
    // (Refused to anybody else.)
    if unsafe { sys::env([0u8; 8 + ord::RANDOM].as_mut_ptr()) } != 0 {
        println!("SMBHOST is started by the LAN requester; it cannot be started by itself.");
        return 1;
    }
    os2::on_panic(panicked);
    TEST.store(s.args().windows(5).any(|w| w == b"/TEST"), Ordering::Relaxed);
    THREADS.store(1, Ordering::Relaxed);
    serve()
}

/// Do what the kernel asks, one request after the other.
fn serve() -> ! {
    // Programs wait for it: above them, as the driver processes are.
    unsafe { DosSetPriority(PRTYS_THREAD, PRTYC_FOREGROUNDSERVER, 0, 0) };
    let mut buf: Vec<u8> = Vec::with_capacity(16 << 10);
    let mut out: Vec<u8> = Vec::new();
    let mut id = 0;
    let mut req = [0u64; 4];
    IDLE.fetch_add(1, Ordering::SeqCst);
    loop {
        let rc = unsafe { sys::serve(id, out.as_ptr(), out.len(), &mut req, buf.as_mut_ptr(), buf.capacity()) };
        id = 0;
        let len = req[3] as usize;
        match rc {
            0 => {}
            ERROR_INTERRUPT => continue,
            ord::MORE_DATA => {
                buf = Vec::with_capacity(len);
                continue;
            }
            _ => {
                unsafe { DosExit(1, rc) };
                loop {}
            }
        }
        unsafe { buf.set_len(len) };
        // Always one left to wait: a server may take its time.
        if IDLE.fetch_sub(1, Ordering::SeqCst) == 1 {
            another();
        }
        id = req[0];
        if out.capacity() > KEEP {
            out = Vec::new();
        }
        answer(req[1], req[2] as u32, &buf, &mut out);
        buf.clear();
        if buf.capacity() > KEEP {
            buf = Vec::with_capacity(16 << 10);
        }
        IDLE.fetch_add(1, Ordering::SeqCst);
    }
}

fn answer(session: u64, what: u32, input: &[u8], out: &mut Vec<u8>) {
    out.clear();
    if TEST.load(Ordering::Relaxed) {
        misbehave(input);
    }
    if session == 0 {
        *out = read_datagram(what, input).unwrap_or_default();
        return;
    }
    if what == op::CLOSED {
        // (What it holds is freed without the lock.)
        drop(SESSIONS.with(|s| s.remove(&session)));
        return;
    }
    let h = SESSIONS.with(|s| s.entry(session).or_insert_with(|| Arc::new(Session(Lock::new(Host::default()), Arc::default()))).clone());
    h.1.store(what == op::LISTEN, Ordering::Relaxed);
    h.0.with(|s| s.answer(what, input, || (Box::new(Wire { session, buf: Vec::new(), at: 0, listen: h.1.clone() }), Box::new(Env)), out))
}

/// `rs2smbtest` on the kernel's command line: a request that names one of
/// these goes wrong in the way it says.
fn misbehave(input: &[u8]) {
    let names = |n: &[u8]| input.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    if names(b"SMBPANIC.TST") {
        panic!("asked to");
    }
    if names(b"SMBWILD.TST") {
        unsafe { (0xffff_ffff_8000_0000u64 as *mut u8).write_volatile(1) };
    }
    if names(b"SMBSOON.TST") {
        // In the middle of whatever it does then.
        let mut t = 0;
        unsafe { DosCreateThread(&mut t, Some(soon), 0, 0, STACK) };
    }
    if names(b"SMBHANG.TST") {
        loop {
            core::hint::spin_loop();
        }
    }
}

unsafe extern "C" fn soon(_: usize) {
    unsafe {
        DosSetPriority(PRTYS_THREAD, PRTYC_TIMECRITICAL, 0, 0);
        DosSleep(150);
        DosExit(1, 1);
    }
}
