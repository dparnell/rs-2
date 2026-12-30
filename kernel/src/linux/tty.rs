//! Terminals: a container's own (`container run -t`) and pseudo-terminals.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use linux_support::errno::*;
use linux_support::fs::{mode, Stat, Who};

use super::ctl::Log;
use super::poll::{ERR, HUP, IN, OUT};
use super::signal::{self, Info};
use super::{Container, Notify, Proc, Res};
use crate::sync::SpinLock;

const ICRNL: u32 = 0o400;
const IGNCR: u32 = 0o200;
const INLCR: u32 = 0o100;
const OPOST: u32 = 1;
const ONLCR: u32 = 4;
const ISIG: u32 = 1;
const ICANON: u32 = 2;
const ECHO: u32 = 0o10;
const ECHOE: u32 = 0o20;
const ECHOK: u32 = 0o40;
const ECHONL: u32 = 0o100;
const ECHOCTL: u32 = 0o1000;

/// struct termios (the kernel's): four flag words, the line, 19 characters.
#[derive(Clone, Copy)]
pub struct Termios {
    pub flags: [u32; 4],
    pub line: u8,
    pub cc: [u8; 19],
}

impl Termios {
    fn sane() -> Termios {
        let mut cc = [0; 19];
        // INTR QUIT ERASE KILL EOF TIME MIN SWTC START STOP SUSP EOL ...
        cc[..11].copy_from_slice(&[3, 28, 127, 21, 4, 0, 1, 0, 17, 19, 26]);
        cc[12..16].copy_from_slice(&[18, 15, 23, 22]);
        Termios { flags: [0o2400, 5, 0o277, 0o105073], line: 0, cc }
    }
    pub fn bytes(&self) -> [u8; 36] {
        let mut b = [0; 36];
        for (i, f) in self.flags.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&f.to_le_bytes());
        }
        b[16] = self.line;
        b[17..].copy_from_slice(&self.cc);
        b
    }
    pub fn parse(b: &[u8; 36]) -> Termios {
        let f = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        Termios { flags: [f(0), f(1), f(2), f(3)], line: b[16], cc: b[17..].try_into().unwrap() }
    }
}

struct TtyState {
    t: Termios,
    /// What can be read: whole lines (an empty one: end of file), or in
    /// raw mode as it came.
    input: VecDeque<Vec<u8>>,
    /// The line being typed.
    line: Vec<u8>,
    output: VecDeque<u8>,
    size: [u16; 4],
    session: i32,
    group: i32,
    slaves: i32,
    /// The other side is gone.
    hung: bool,
}

pub struct Tty {
    pub index: u32,
    st: SpinLock<TtyState>,
    pub note: Notify,
    /// A container's terminal writes to its log.
    log: Option<Arc<Log>>,
    c: SpinLock<Weak<Container>>,
}

impl Tty {
    pub fn new(index: u32, log: Option<Arc<Log>>, c: Weak<Container>) -> Arc<Tty> {
        Arc::new(Tty {
            index,
            st: SpinLock::new(TtyState { t: Termios::sane(), input: VecDeque::new(), line: Vec::new(), output: VecDeque::new(), size: [24, 80, 0, 0], session: 0, group: 0, slaves: 0, hung: false }),
            note: Notify::new(),
            log,
            c: SpinLock::new(c),
        })
    }

    /// The master of a new pseudo-terminal, with its /dev/pts entry.
    pub fn new_pty(c: &Arc<Container>) -> Res<Arc<Tty>> {
        let mut g = c.ptys.lock();
        g.retain(|_, t| t.strong_count() > 0);
        let n = (1..256).find(|n| !g.contains_key(n)).ok_or(ENOSPC)?;
        let t = Tty::new(n, None, Arc::downgrade(c));
        g.insert(n, Arc::downgrade(&t));
        drop(g);
        t.enter(c)?;
        Ok(t)
    }

    /// Make the device in /dev/pts.
    pub fn enter(&self, c: &Container) -> Res<()> {
        let mut f = c.dev.fs.lock();
        let d = f.find(b"/pts")?;
        let name = format!("{}", self.index);
        let _ = f.unlink(d, name.as_bytes(), 0);
        f.create(d, name.as_bytes(), mode::CHR | 0o620, 136 << 8 | self.index, Who { uid: 0, gid: 5, now: super::real_ns() })?;
        Ok(())
    }

    /// Its device in /dev/pts: the file system's number and what is known
    /// of the file (ttyname compares them with an open terminal's).
    pub fn device(&self) -> Option<(u64, Stat)> {
        let c = self.c.lock().upgrade()?;
        let mut f = c.dev.fs.lock();
        let i = f.find(self.name().strip_prefix("/dev")?.as_bytes()).ok()?;
        Some((c.dev.id, f.stat(i).ok()?))
    }

    pub fn name(&self) -> String {
        format!("/dev/pts/{}", self.index)
    }
    pub fn session(&self) -> i32 {
        self.st.lock().session
    }
    pub fn group(&self) -> i32 {
        self.st.lock().group
    }
    pub fn set_group(&self, g: i32) {
        self.st.lock().group = g;
    }
    pub fn termios(&self) -> Termios {
        self.st.lock().t
    }
    pub fn set_termios(&self, t: Termios, flush: bool) {
        {
            let mut s = self.st.lock();
            if s.t.flags[3] & ICANON != 0 && t.flags[3] & ICANON == 0 && !s.line.is_empty() {
                let l = core::mem::take(&mut s.line);
                s.input.push_back(l);
            }
            s.t = t;
            if flush {
                s.input.clear();
                s.line.clear();
            }
        }
        self.note.fire();
    }
    pub fn size(&self) -> [u16; 4] {
        self.st.lock().size
    }
    pub fn set_size(&self, c: &Container, size: [u16; 4]) {
        let group = {
            let mut s = self.st.lock();
            if s.size == size {
                return;
            }
            s.size = size;
            s.group
        };
        self.signal(c, group, signal::SIGWINCH);
    }

    /// The terminal of a session leader that has none.
    pub fn adopt(&self, p: &Proc) {
        let sid = p.sid.load(Ordering::Relaxed);
        let mut s = self.st.lock();
        if sid == p.pid && s.session == 0 {
            s.session = sid;
            s.group = p.pgid.load(Ordering::Relaxed);
        }
    }

    pub fn disown(&self) {
        let mut s = self.st.lock();
        s.session = 0;
        s.group = 0;
    }

    fn signal(&self, c: &Container, group: i32, sig: i32) {
        if group > 0 {
            for p in c.all() {
                if p.pgid.load(Ordering::Relaxed) == group {
                    signal::send(&p, Info::kernel(sig), false);
                }
            }
        }
    }

    pub fn opened(&self, by: i32) {
        let last = {
            let mut s = self.st.lock();
            s.slaves += by;
            s.slaves == 0 && by < 0
        };
        if last {
            self.note.fire();
        }
    }

    /// The master is closed.
    pub fn hang_up(&self) {
        let group = {
            let mut s = self.st.lock();
            s.hung = true;
            s.group
        };
        self.note.fire();
        let c = self.c.lock().upgrade();
        if let Some(c) = c {
            self.signal(&c, group, 1);
            let mut f = c.dev.fs.lock();
            if let Ok(d) = f.find(b"/pts") {
                let _ = f.unlink(d, format!("{}", self.index).as_bytes(), 0);
            }
        }
    }

    pub fn read(&self, out: &mut [u8]) -> Res<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut s = self.st.lock();
        let canon = s.t.flags[3] & ICANON != 0;
        let mut n = 0;
        while let Some(l) = s.input.front_mut() {
            let k = l.len().min(out.len() - n);
            out[n..n + k].copy_from_slice(&l[..k]);
            n += k;
            if k == l.len() {
                s.input.pop_front();
                if canon {
                    return Ok(n);
                }
            } else {
                l.drain(..k);
            }
            if canon || n == out.len() {
                return Ok(n);
            }
        }
        // MIN 0: a read never waits (TIME is not looked at).
        if n > 0 || s.hung || !canon && s.t.cc[6] == 0 { Ok(n) } else { Err(EAGAIN) }
    }

    /// Put output where the other side reads it.
    fn emit(&self, s: &mut TtyState, data: &[u8], out: &mut Vec<u8>) {
        let cooked = s.t.flags[1] & (OPOST | ONLCR) == OPOST | ONLCR;
        for &b in data {
            if b == b'\n' && cooked {
                out.push(b'\r');
            }
            out.push(b);
        }
    }

    fn flush(&self, out: Vec<u8>) {
        if out.is_empty() {
            return;
        }
        match &self.log {
            Some(l) => l.put(1, &out),
            None => {
                self.st.lock().output.extend(&out);
                self.note.fire();
            }
        }
    }

    pub fn write(&self, data: &[u8]) -> Res<usize> {
        let mut out = Vec::new();
        {
            let mut s = self.st.lock();
            if s.hung {
                return Err(EIO);
            }
            if self.log.is_none() && s.output.len() > 65536 {
                return Err(EAGAIN);
            }
            self.emit(&mut s, data, &mut out);
        }
        self.flush(out);
        Ok(data.len())
    }

    /// What is typed.
    pub fn input(&self, c: &Container, data: &[u8]) {
        let mut out = Vec::new();
        let mut signals = Vec::new();
        {
            let mut s = self.st.lock();
            for &b in data {
                self.key(&mut s, b, &mut out, &mut signals);
            }
        }
        self.flush(out);
        self.note.fire();
        for (g, sig) in signals {
            self.signal(c, g, sig);
        }
    }

    fn key(&self, s: &mut TtyState, b: u8, out: &mut Vec<u8>, signals: &mut Vec<(i32, i32)>) {
        let [iflag, _, _, lflag] = s.t.flags;
        let cc = s.t.cc;
        let b = match b {
            b'\r' if iflag & IGNCR != 0 => return,
            b'\r' if iflag & ICRNL != 0 => b'\n',
            b'\n' if iflag & INLCR != 0 => b'\r',
            b => b,
        };
        let echo = |s: &mut TtyState, b: u8, out: &mut Vec<u8>| {
            if lflag & ECHO != 0 || b == b'\n' && lflag & ECHONL != 0 && lflag & ICANON != 0 {
                if lflag & ECHOCTL != 0 && (b < 32 && b != b'\n' && b != b'\t' || b == 127) {
                    out.extend_from_slice(&[b'^', b ^ 64]);
                } else {
                    self.emit(s, &[b], out);
                }
            }
        };
        if lflag & ISIG != 0 && b != 0 {
            let sig = if b == cc[0] {
                2
            } else if b == cc[1] {
                3
            } else if b == cc[10] {
                signal::SIGTSTP
            } else {
                0
            };
            if sig != 0 {
                s.input.clear();
                s.line.clear();
                echo(s, b, out);
                signals.push((s.group, sig));
                return;
            }
        }
        if lflag & ICANON == 0 {
            echo(s, b, out);
            match s.input.back_mut() {
                Some(l) if l.len() < 4096 => l.push(b),
                _ => s.input.push_back(alloc::vec![b]),
            }
            return;
        }
        let rub = |s: &mut TtyState, out: &mut Vec<u8>| {
            // One character of UTF-8.
            let mut last = s.line.pop();
            while last.is_some_and(|b| b & 0xc0 == 0x80) {
                last = s.line.pop();
            }
            if let Some(l) = last {
                if lflag & (ECHO | ECHOE) == ECHO | ECHOE {
                    out.extend_from_slice(b"\x08 \x08");
                    if l < 32 && lflag & ECHOCTL != 0 {
                        out.extend_from_slice(b"\x08 \x08");
                    }
                }
            }
        };
        if b == cc[2] || b == 8 {
            rub(s, out);
        } else if b == cc[3] && b != 0 {
            while !s.line.is_empty() && lflag & ECHOK != 0 {
                rub(s, out);
            }
            s.line.clear();
        } else if b == cc[14] && b != 0 {
            while s.line.last() == Some(&b' ') {
                rub(s, out);
            }
            while s.line.last().is_some_and(|&c| c != b' ') {
                rub(s, out);
            }
        } else if b == cc[4] && b != 0 {
            let l = core::mem::take(&mut s.line);
            s.input.push_back(l);
        } else {
            echo(s, b, out);
            if s.line.len() < 4095 || b == b'\n' {
                s.line.push(b);
            }
            if b == b'\n' || b != 0 && b == cc[11] {
                let l = core::mem::take(&mut s.line);
                s.input.push_back(l);
            }
        }
    }

    pub fn master_read(&self, out: &mut [u8]) -> Res<usize> {
        let n = {
            let mut s = self.st.lock();
            if s.output.is_empty() {
                return if s.slaves == 0 && s.session != 0 { Err(EIO) } else { Err(EAGAIN) };
            }
            let n = out.len().min(s.output.len());
            for (o, b) in out.iter_mut().zip(s.output.drain(..n)) {
                *o = b;
            }
            n
        };
        self.note.fire();
        Ok(n)
    }

    pub fn available(&self) -> usize {
        self.st.lock().input.iter().map(|l| l.len()).sum()
    }

    pub fn poll(&self) -> u32 {
        let s = self.st.lock();
        (if s.input.is_empty() { 0 } else { IN }) | if s.output.len() <= 65536 { OUT } else { 0 } | if s.hung { HUP | IN | ERR } else { 0 }
    }

    pub fn master_poll(&self) -> u32 {
        let s = self.st.lock();
        OUT | if s.output.is_empty() { 0 } else { IN } | if s.slaves == 0 && s.session != 0 { HUP } else { 0 }
    }
}
