//! The summary information stream (an OLE property set): the package's
//! platform and languages (Template), its package code (Revision Number),
//! the source flags (Word Count) and so on, by property id.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::db::{decode, encode};

pub const PID_CODEPAGE: u32 = 1;
pub const PID_TITLE: u32 = 2;
pub const PID_SUBJECT: u32 = 3;
pub const PID_AUTHOR: u32 = 4;
pub const PID_KEYWORDS: u32 = 5;
pub const PID_COMMENTS: u32 = 6;
pub const PID_TEMPLATE: u32 = 7;
pub const PID_LASTAUTHOR: u32 = 8;
pub const PID_REVNUMBER: u32 = 9;
pub const PID_PAGECOUNT: u32 = 14;
pub const PID_WORDCOUNT: u32 = 15;

pub const VT_I2: u32 = 2;
pub const VT_I4: u32 = 3;
pub const VT_LPSTR: u32 = 30;
pub const VT_FILETIME: u32 = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prop {
    I2(i16),
    I4(i32),
    Str(String),
    FileTime(u64),
}

/// What processor a package is for (the Template's part before the ';').
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// "Intel", nothing, or the old "Alpha": any machine takes it.
    Intel,
    X64,
    /// Itanium, ARM: none of rs2's.
    Other,
}

#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub props: BTreeMap<u32, Prop>,
}

const FMTID: [u8; 16] = [0xE0, 0x85, 0x9F, 0xF2, 0xF9, 0x4F, 0x68, 0x10, 0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9];

impl Summary {
    pub fn read(d: &[u8]) -> Option<Summary> {
        let u32_at = |o: usize| -> Option<u32> { d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) };
        if d.len() < 48 {
            return None;
        }
        let sec = u32_at(44)? as usize;
        let count = u32_at(sec + 4)? as usize;
        let mut s = Summary::default();
        let cp = (0..count).find_map(|i| (u32_at(sec + 8 + 8 * i)? == PID_CODEPAGE).then(|| u32_at(sec + 12 + 8 * i)).flatten());
        let cp = cp.and_then(|o| d.get(sec + o as usize + 4..sec + o as usize + 6)).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32).unwrap_or(1252);
        for i in 0..count.min(256) {
            let pid = u32_at(sec + 8 + 8 * i)?;
            let o = sec + u32_at(sec + 12 + 8 * i)? as usize;
            let ty = u32_at(o)?;
            let p = match ty {
                VT_I2 => Prop::I2(i16::from_le_bytes([*d.get(o + 4)?, *d.get(o + 5)?])),
                VT_I4 => Prop::I4(u32_at(o + 4)? as i32),
                VT_LPSTR => {
                    let n = u32_at(o + 4)? as usize;
                    let b = d.get(o + 8..o + 8 + n)?;
                    let b = &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())];
                    Prop::Str(decode(cp, b))
                }
                VT_FILETIME => Prop::FileTime(u32_at(o + 4)? as u64 | (u32_at(o + 8)? as u64) << 32),
                _ => continue,
            };
            s.props.insert(pid, p);
        }
        Some(s)
    }

    pub fn str(&self, pid: u32) -> &str {
        match self.props.get(&pid) {
            Some(Prop::Str(s)) => s,
            _ => "",
        }
    }
    pub fn int(&self, pid: u32) -> Option<i32> {
        match self.props.get(&pid) {
            Some(Prop::I2(i)) => Some(*i as i32),
            Some(Prop::I4(i)) => Some(*i),
            _ => None,
        }
    }

    /// The package's platform ("x64;1033" is for x64).
    pub fn platform(&self) -> Platform {
        let t = self.str(PID_TEMPLATE);
        let p = t.split(';').next().unwrap_or("");
        let is = |n: &str| p.split(',').any(|x| x.trim().eq_ignore_ascii_case(n));
        if is("x64") || is("AMD64") {
            Platform::X64
        } else if is("Intel64") || is("Arm") || is("Arm64") {
            Platform::Other
        } else {
            Platform::Intel
        }
    }

    pub fn write(&self) -> Vec<u8> {
        let cp = self.int(PID_CODEPAGE).unwrap_or(1252) as u32;
        let mut vals: Vec<(u32, Vec<u8>)> = Vec::new();
        for (&pid, p) in &self.props {
            let mut v = Vec::new();
            match p {
                Prop::I2(i) => {
                    v.extend_from_slice(&VT_I2.to_le_bytes());
                    v.extend_from_slice(&(*i as i32).to_le_bytes());
                }
                Prop::I4(i) => {
                    v.extend_from_slice(&VT_I4.to_le_bytes());
                    v.extend_from_slice(&i.to_le_bytes());
                }
                Prop::Str(s) => {
                    let mut b = encode(cp, s);
                    b.push(0);
                    v.extend_from_slice(&VT_LPSTR.to_le_bytes());
                    v.extend_from_slice(&(b.len() as u32).to_le_bytes());
                    v.extend_from_slice(&b);
                    while v.len() % 4 != 0 {
                        v.push(0);
                    }
                }
                Prop::FileTime(t) => {
                    v.extend_from_slice(&VT_FILETIME.to_le_bytes());
                    v.extend_from_slice(&t.to_le_bytes());
                }
            }
            vals.push((pid, v));
        }
        let mut out = Vec::new();
        out.extend_from_slice(&[0xFE, 0xFF, 0, 0, 5, 1, 2, 0]);
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&FMTID);
        out.extend_from_slice(&48u32.to_le_bytes());
        let head = 8 + 8 * vals.len();
        let size = head + vals.iter().map(|(_, v)| v.len()).sum::<usize>();
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&(vals.len() as u32).to_le_bytes());
        let mut at = head;
        for (pid, v) in &vals {
            out.extend_from_slice(&pid.to_le_bytes());
            out.extend_from_slice(&(at as u32).to_le_bytes());
            at += v.len();
        }
        for (_, v) in vals {
            out.extend_from_slice(&v);
        }
        out
    }
}
