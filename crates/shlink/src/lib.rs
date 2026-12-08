//! Windows shortcuts: `.lnk` files (MS-SHLLINK). W32SHELL's ShellLink
//! class writes and reads them; PMWP's desktop runs them, and PMWIN's
//! file icons show the target's icon.
//!
//! Strings are code page 1252 bytes, as a Win32 program's ANSI calls see
//! them (and as rs2's Win32 layer passes them to the file system).

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

/// CLSID_ShellLink, the header's class.
pub const CLSID_SHELLLINK: [u8; 16] = [0x01, 0x14, 0x02, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];

const HAS_ID_LIST: u32 = 0x1;
const HAS_LINK_INFO: u32 = 0x2;
const HAS_NAME: u32 = 0x4;
const HAS_RELATIVE_PATH: u32 = 0x8;
const HAS_WORKING_DIR: u32 = 0x10;
const HAS_ARGUMENTS: u32 = 0x20;
const HAS_ICON_LOCATION: u32 = 0x40;
const IS_UNICODE: u32 = 0x80;
/// The ExtraData blocks that name the target and the icon with
/// environment variables (%windir%\notepad.exe).
const ENVIRONMENT_BLOCK: u32 = 0xa000_0001;
const ICON_ENVIRONMENT_BLOCK: u32 = 0xa000_0007;

/// What a shortcut says.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Link {
    /// The target's path.
    pub path: Vec<u8>,
    pub args: Vec<u8>,
    /// The working directory.
    pub dir: Vec<u8>,
    /// The description (the comment).
    pub desc: Vec<u8>,
    /// Where the icon is (a program, DLL or .ico), and which one.
    pub icon: Vec<u8>,
    pub icon_index: i32,
    /// SW_SHOWNORMAL (1), SW_SHOWMAXIMIZED (3), SW_SHOWMINNOACTIVE (7).
    pub show: i32,
    pub hotkey: u16,
}

/// Code page 1252's upper half as Unicode (0x80-0x9F differ from
/// Latin-1).
const HI: [u16; 32] = [
    0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039, 0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
];

/// Code page 1252 to UTF-16.
pub fn widen(s: &[u8]) -> Vec<u16> {
    s.iter().map(|&c| if (0x80..0xa0).contains(&c) { HI[(c - 0x80) as usize] } else { c as u16 }).collect()
}

/// UTF-16 to code page 1252 ('?' for what it lacks).
pub fn narrow(s: &[u16]) -> Vec<u8> {
    s.iter()
        .map(|&c| {
            if c < 0x80 || (0xa0..0x100).contains(&c) {
                c as u8
            } else {
                (0x80..0xa0u8).find(|&b| HI[(b - 0x80) as usize] == c).unwrap_or(b'?')
            }
        })
        .collect()
}

fn put16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// The shortcut as a .lnk file: header, LinkInfo (the target's local
/// path), then each string (description, working directory, arguments,
/// icon) as a count and UTF-16, then the terminal block.
pub fn build(d: &Link) -> Vec<u8> {
    let mut flags = IS_UNICODE;
    let strings: [(u32, &[u8]); 4] = [(HAS_NAME, &d.desc), (HAS_WORKING_DIR, &d.dir), (HAS_ARGUMENTS, &d.args), (HAS_ICON_LOCATION, &d.icon)];
    if !d.path.is_empty() {
        flags |= HAS_LINK_INFO;
    }
    for (f, s) in strings {
        if !s.is_empty() {
            flags |= f;
        }
    }
    let mut v = Vec::new();
    put32(&mut v, 0x4c);
    v.extend_from_slice(&CLSID_SHELLLINK);
    put32(&mut v, flags);
    // FILE_ATTRIBUTE_ARCHIVE; no times or size.
    put32(&mut v, 0x20);
    v.extend_from_slice(&[0; 28]);
    put32(&mut v, d.icon_index as u32);
    put32(&mut v, d.show as u32);
    put16(&mut v, d.hotkey);
    v.extend_from_slice(&[0; 10]);
    if !d.path.is_empty() {
        // LinkInfo: header (0x1C), VolumeID (a fixed disk, no label), the
        // local base path, an empty common path suffix.
        let volume: [u8; 17] = [17, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0, 0, 0];
        let vol_off = 0x1c;
        let base_off = vol_off + volume.len();
        let suffix_off = base_off + d.path.len() + 1;
        let size = suffix_off + 1;
        put32(&mut v, size as u32);
        put32(&mut v, 0x1c);
        put32(&mut v, 1); // VolumeIDAndLocalBasePath
        put32(&mut v, vol_off as u32);
        put32(&mut v, base_off as u32);
        put32(&mut v, 0);
        put32(&mut v, suffix_off as u32);
        v.extend_from_slice(&volume);
        v.extend_from_slice(&d.path);
        v.push(0);
        v.push(0);
    }
    for (f, s) in strings {
        if flags & f != 0 {
            let w = widen(s);
            put16(&mut v, w.len() as u16);
            for c in w {
                put16(&mut v, c);
            }
        }
    }
    put32(&mut v, 0);
    v
}

/// Read a .lnk file (None: not one).
pub fn parse(b: &[u8]) -> Option<Link> {
    let r16 = |o: usize| b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as usize);
    let r32 = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize);
    if r32(0)? != 0x4c || b.get(4..20)? != CLSID_SHELLLINK {
        return None;
    }
    let flags = r32(20)? as u32;
    let mut d = Link { icon_index: r32(56)? as i32, show: r32(60)? as i32, hotkey: r16(64)? as u16, ..Link::default() };
    let mut at = 0x4c;
    if flags & HAS_ID_LIST != 0 {
        at += 2 + r16(at)?;
    }
    if flags & HAS_LINK_INFO != 0 {
        let size = r32(at)?;
        let info = b.get(at..at + size)?;
        let head = r32(at + 4)?;
        let lflags = r32(at + 8)?;
        let cstr_at = |o: usize| info.get(o..).map(|s| s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())].to_vec());
        let wstr_at = |o: usize| {
            info.get(o..).map(|s| {
                let w: Vec<u16> = s.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                narrow(&w)
            })
        };
        if lflags & 1 != 0 {
            // The Unicode offsets follow when the header is 0x24 long.
            let (mut p, suffix) = if head >= 0x24 {
                (wstr_at(r32(at + 28)?)?, wstr_at(r32(at + 32)?).unwrap_or_default())
            } else {
                (cstr_at(r32(at + 16)?)?, cstr_at(r32(at + 24)?).unwrap_or_default())
            };
            if !suffix.is_empty() && !p.ends_with(b"\\") {
                p.push(b'\\');
            }
            p.extend_from_slice(&suffix);
            d.path = p;
        }
        at += size;
    }
    let unicode = flags & IS_UNICODE != 0;
    let next = |at: &mut usize| -> Option<Vec<u8>> {
        let n = r16(*at)?;
        *at += 2;
        let s = if unicode {
            let w = b.get(*at..*at + 2 * n)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<u16>>();
            *at += 2 * n;
            narrow(&w)
        } else {
            let s = b.get(*at..*at + n)?.to_vec();
            *at += n;
            s
        };
        Some(s)
    };
    if flags & HAS_NAME != 0 {
        d.desc = next(&mut at)?;
    }
    if flags & HAS_RELATIVE_PATH != 0 {
        let rel = next(&mut at)?;
        if d.path.is_empty() {
            d.path = rel;
        }
    }
    if flags & HAS_WORKING_DIR != 0 {
        d.dir = next(&mut at)?;
    }
    if flags & HAS_ARGUMENTS != 0 {
        d.args = next(&mut at)?;
    }
    if flags & HAS_ICON_LOCATION != 0 {
        d.icon = next(&mut at)?;
    }
    // ExtraData: the target and icon with environment variables, when the
    // shortcut has no plain path (a 260-byte ANSI string, then Unicode).
    while let Some(size) = r32(at) {
        if size < 8 {
            break;
        }
        let sig = r32(at + 4)? as u32;
        if (sig == ENVIRONMENT_BLOCK || sig == ICON_ENVIRONMENT_BLOCK) && size >= 8 + 260 {
            let a = &b.get(at + 8..at + 8 + 260)?;
            let s = a[..a.iter().position(|&c| c == 0).unwrap_or(a.len())].to_vec();
            if sig == ENVIRONMENT_BLOCK && d.path.is_empty() {
                d.path = s;
            } else if sig == ICON_ENVIRONMENT_BLOCK && !s.is_empty() {
                d.icon = s;
            }
        }
        at += size;
    }
    Some(d)
}

/// `%NAME%` in a shortcut's path, through `var` (left as it is when it
/// gives None).
pub fn expand(s: &[u8], var: impl Fn(&[u8]) -> Option<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' {
            if let Some(n) = s[i + 1..].iter().position(|&c| c == b'%') {
                let name = &s[i + 1..i + 1 + n];
                if let Some(v) = (!name.is_empty()).then(|| var(name)).flatten() {
                    out.extend_from_slice(&v);
                    i += n + 2;
                    continue;
                }
            }
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

/// `%NAME%` from the environment (`env`), with Windows' own names for
/// the Windows directory falling back as rs2's Win32 layer has it
/// (WINDIR, else SystemRoot, else `<boot>:\\WIN32`).
pub fn expand_env(s: &[u8], env: impl Fn(&[u8]) -> Option<Vec<u8>>, boot: u8) -> Vec<u8> {
    expand(s, |n| {
        env(n).or_else(|| {
            let windir = n.eq_ignore_ascii_case(b"WINDIR") || n.eq_ignore_ascii_case(b"SystemRoot");
            windir.then(|| env(b"WINDIR").or_else(|| env(b"SystemRoot")).unwrap_or_else(|| alloc::vec![boot, b':', b'\\', b'W', b'I', b'N', b'3', b'2']))
        })
    })
}

#[cfg(test)]
mod tests;
