//! The registry as 64-bit Windows programs see it (docs/WIN64.md).
//!
//! 64-bit Windows keeps the 64-bit programs' HKLM\SOFTWARE where it was
//! and the 32-bit ones' in SOFTWARE\Wow6432Node. rs2's registries were
//! there before its 64-bit Windows programs, and OS/2 programs read them
//! too, so here it is the other way round: what 32-bit programs have in
//! HKLM\SOFTWARE stays there, and the 64-bit programs' own part is
//! HKLM\SOFTWARE64. A 64-bit program finds that as HKLM\SOFTWARE, and the
//! 32-bit programs' keys as SOFTWARE\Wow6432Node (and Classes\Wow6432Node)
//! or with KEY_WOW64_32KEY, as on Windows. Some keys all programs share
//! (`SHARED`), as Windows does: the classes (but for CLSID and Interface),
//! Windows' own settings, the installer's data.
//!
//! 32-bit programs (and OS/2 ones) see what they always did: for them rs2
//! is a 32-bit Windows, which ignores the KEY_WOW64 flags.

use alloc::vec::Vec;

use crate::{REG_SZ, store, upper, z};

const SOFTWARE: &[u8] = b"HKLM\\SOFTWARE";
const NODE: &[u8] = b"HKLM\\SOFTWARE64";
const WOW: &[u8] = b"\\WOW6432NODE";

pub const KEY_WOW64_64KEY: u32 = 0x100;
pub const KEY_WOW64_32KEY: u32 = 0x200;

/// Keys below SOFTWARE that both kinds of programs share ...
const SHARED: [&[u8]; 14] = [
    b"\\Classes",
    b"\\Clients",
    b"\\Policies",
    b"\\RegisteredApplications",
    b"\\Microsoft\\Windows",
    b"\\Microsoft\\Windows NT",
    b"\\Microsoft\\Internet Explorer",
    b"\\Microsoft\\SystemCertificates",
    b"\\Microsoft\\EnterpriseCertificates",
    b"\\Microsoft\\Cryptography",
    b"\\Microsoft\\COM3",
    b"\\Microsoft\\OLE",
    b"\\Microsoft\\RPC",
    b"\\Microsoft\\CTF",
];
/// ... but for these.
const OWN: [&[u8]; 3] = [b"\\Classes\\CLSID", b"\\Classes\\Interface", b"\\Microsoft\\Windows\\CurrentVersion\\Uninstall"];

/// What is left of `path` below `key`: empty, or from a backslash on.
fn below<'a>(path: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let (a, b) = path.split_at_checked(key.len())?;
    (a.eq_ignore_ascii_case(key) && matches!(b.first(), None | Some(b'\\'))).then_some(b)
}

fn redirected(rest: &[u8]) -> bool {
    let any = |l: &[&[u8]]| l.iter().any(|k| below(rest, k).is_some());
    any(&OWN) || !any(&SHARED)
}

/// Whether this is a 64-bit Windows program's process.
fn win64() -> bool {
    unsafe extern "C" {
        #[link_name = "RS2API.451"]
        fn Rs2IsWin64Process() -> u32;
    }
    static mut IS: u32 = 2;
    unsafe {
        if IS == 2 {
            IS = Rs2IsWin64Process();
        }
        IS == 1
    }
}

/// Where the key `sub` of `base` (its path) is for this process, names as
/// given; None: where they say. `sam`: the KEY_WOW64 flags. A key opened in
/// one of the views has its subkeys there.
pub fn locate(base: &[u8], sub: &[u8], sam: u32) -> Option<Vec<u8>> {
    if !win64() {
        return None;
    }
    let mut path = base.to_vec();
    for part in sub.split(|&c| c == b'\\').filter(|s| !s.is_empty()) {
        path.push(b'\\');
        path.extend_from_slice(part);
    }
    let (mut rest, mut wide) = if below(base, NODE).is_some() {
        (path[NODE.len()..].to_vec(), true)
    } else {
        let rest = below(&path, SOFTWARE)?.to_vec();
        let there = below(base, SOFTWARE).is_some_and(redirected);
        (rest, !there && sam & KEY_WOW64_32KEY == 0)
    };
    // The 32-bit programs' keys by name.
    for at in [&b""[..], b"\\Classes"] {
        if let Some(r) = below(&rest, at).and_then(|r| below(r, WOW)) {
            rest = [at, r].concat();
            wide = false;
        }
    }
    Some([if wide && redirected(&rest) { NODE } else { SOFTWARE }, &rest].concat())
}

/// The 64-bit part, when a 64-bit program first uses the registry: the
/// shared keys' names, for who lists them, and rs2's own classes, whose
/// DLLs there are for both. 32-bit programs' classes are not taken over.
pub fn seed() {
    /// Counted up when there are more classes.
    const VERSION: &[u8] = b"2";
    const MARK: &[u8] = b"RS2VIEW";
    const DLLS: [&[u8]; 13] = [
        b"hlink.dll",
        b"shdocvw.dll",
        b"shell32.dll",
        b"msxml3.dll",
        b"msxml6.dll",
        b"windowscodecs.dll",
        b"ole32.dll",
        b"oleaut32.dll",
        b"comctl32.dll",
        b"quartz.dll",
        b"devenum.dll",
        b"qcap.dll",
        b"qedit.dll",
    ];
    if !win64() || store::value(NODE, MARK).is_some_and(|v| v.2.starts_with(VERSION)) {
        return;
    }
    store::batch(|| {
        store::create(b"HKLM", b"SOFTWARE64");
        for k in SHARED.iter().chain(&OWN).chain(&[&b"\\Wow6432Node"[..]]) {
            store::create(NODE, k);
        }
        let from = [SOFTWARE, b"\\CLASSES\\CLSID"].concat();
        let to = [NODE, b"\\CLASSES\\CLSID"].concat();
        for (path, name) in store::children(&from) {
            let dll = store::value(&[&path[..], b"\\INPROCSERVER32"].concat(), b"").map(|v| v.2);
            if dll.is_some_and(|d| DLLS.iter().any(|n| d.split(|&c| c == 0).next().is_some_and(|d| d.eq_ignore_ascii_case(n)))) {
                copy(&path, &to, &name);
            }
        }
        store::set_value(NODE, MARK, REG_SZ, &z(VERSION));
    });
}

/// The key at `path` with its subkeys, as `to`'s subkey `name`.
fn copy(path: &[u8], to: &[u8], name: &[u8]) {
    let there = [to, b"\\", &upper(name)].concat();
    if store::exists(&there) || !store::create(to, name) {
        return;
    }
    for (name, ty, data) in store::values(path) {
        store::set_value(&there, &name, ty, &data);
    }
    for (path, name) in store::children(path) {
        copy(&path, &there, &name);
    }
}
