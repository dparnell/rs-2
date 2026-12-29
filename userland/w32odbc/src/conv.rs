//! String arguments between the program's character set and the driver's:
//! the code page's bytes (the A functions) or UTF-16 (the W ones). When
//! both are the same the program's own pointers and lengths go through.

use alloc::vec::Vec;

use crate::diag::Diag;
use crate::util::*;
use crate::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Enc {
    A,
    W,
}

/// How a function counts a string's length.
#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    /// In characters: SQLConnect, SQLDescribeCol...
    Chars,
    /// In bytes, in W functions too: SQLGetInfo, SQLGetConnectAttr...
    Bytes,
}

fn per(e: Enc, u: Unit) -> i32 {
    if e == Enc::W && u == Unit::Bytes { 2 } else { 1 }
}

/// A program's string as UTF-16; None for NULL, Err for a bad length.
pub fn text(e: Enc, p: usize, len: i32, u: Unit) -> Result<Option<W>, ()> {
    if p == 0 {
        return Ok(None);
    }
    if len < 0 && len != NTS {
        return Err(());
    }
    let n = (len / per(e, u)) as usize;
    Ok(match (e, len) {
        (Enc::A, NTS) => from_a(p as *const u8),
        (Enc::W, NTS) => from_w(p as *const u16),
        (Enc::A, _) => Some(a2w(unsafe { core::slice::from_raw_parts(p as *const u8, n) })),
        (Enc::W, _) => Some((0..n).map(|i| peek(p + i * 2)).collect()),
    })
}

/// An input string for the driver: its pointer and length, and the
/// converted text they are of.
pub struct In {
    _a: Vec<u8>,
    _w: W,
    pub p: usize,
    pub len: i32,
}

impl In {
    pub fn new(from: Enc, to: Enc, p: usize, len: i32, u: Unit) -> Result<In, ()> {
        if from == to || p == 0 {
            if p != 0 && len < 0 && len != NTS {
                return Err(());
            }
            return Ok(In { _a: Vec::new(), _w: Vec::new(), p, len });
        }
        Ok(In::of(&text(from, p, len, u)?.unwrap_or_default(), to, len == NTS, u))
    }

    /// `t` for the driver, its length given or SQL_NTS.
    pub fn of(t: &[u16], to: Enc, nts: bool, u: Unit) -> In {
        let (mut a, mut w) = (Vec::new(), Vec::new());
        let (p, n) = if to == Enc::W {
            w = z(t);
            (w.as_ptr() as usize, t.len())
        } else {
            a = w2a(t);
            a.push(0);
            (a.as_ptr() as usize, a.len() - 1)
        };
        In { _a: a, _w: w, p, len: if nts { NTS } else { n as i32 * per(to, u) } }
    }
}

/// An output string: the program's buffer, and one of the driver's
/// character set when that is another.
pub struct Out {
    prog: Enc,
    drv: Enc,
    unit: Unit,
    buf: usize,
    cap: i32,
    len: usize,
    /// The length is an SQLINTEGER, not an SQLSMALLINT.
    long: bool,
    tmp: Vec<u16>,
    tmp_cap: i32,
    got: i32,
}

impl Out {
    pub fn new(prog: Enc, drv: Enc, unit: Unit, buf: usize, cap: i32, len: usize, long: bool) -> Out {
        let mut o = Out { prog, drv, unit, buf, cap, len, long, tmp: Vec::new(), tmp_cap: 0, got: -1 };
        if prog != drv {
            // Room for any text whole, so that its length in the
            // program's characters is known when it does not fit.
            let chars = (cap.max(0) / per(prog, unit)).max(1024).min(if long { 1 << 20 } else { 16000 });
            o.tmp = alloc::vec![0; chars as usize + 1];
            o.tmp_cap = if drv == Enc::W { chars * per(drv, unit) } else { chars * 2 };
        }
        o
    }

    /// The buffer, its size and the length's address for the driver.
    pub fn args(&mut self) -> [usize; 3] {
        if self.prog == self.drv {
            return [self.buf, self.cap as usize, self.len];
        }
        [self.tmp.as_mut_ptr() as usize, self.tmp_cap as usize, &mut self.got as *mut i32 as usize]
    }

    /// After the driver's `r`: the text to the program. A text that did
    /// not fit makes SQL_SUCCESS SQL_SUCCESS_WITH_INFO, 01004.
    pub fn done(&mut self, r: Ret, diag: &Diag) -> Ret {
        if self.prog == self.drv || !(ok(r) || r == NEED_DATA) {
            return r;
        }
        let t = if self.drv == Enc::W { from_w(self.tmp.as_ptr()) } else { from_a(self.tmp.as_ptr() as *const u8) };
        let cut = give(self.prog, self.unit, &t.unwrap_or_default(), self.buf, self.cap, self.len, self.long);
        if cut && r == SUCCESS { diag.info("01004") } else { r }
    }
}

/// Write a text to the program's buffer and its length; true if it was
/// cut.
pub fn give(e: Enc, u: Unit, t: &[u16], buf: usize, cap: i32, len: usize, long: bool) -> bool {
    let (n, fits) = match e {
        Enc::W => {
            let c = (cap.max(0) / per(e, u)) as usize;
            (t.len(), put_w(t, buf as *mut u16, c))
        }
        Enc::A => {
            let a = w2a(t);
            (a.len(), put_a(&a, buf as *mut u8, cap.max(0) as usize))
        }
    };
    let n = n as i32 * per(e, u);
    if long { put(len, n) } else { put(len, n as i16) };
    buf != 0 && !fits
}
