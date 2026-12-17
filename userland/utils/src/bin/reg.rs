//! REG: the registry from the command line, as Windows' REG.EXE (batch
//! files of Windows programs read it: Visual Studio's VCVARS32.BAT).
//!
//!   REG QUERY key [/V name | /VE] [/S]
//!   REG ADD key [/V name | /VE] [/T type] [/S separator] [/D data] [/F]
//!   REG DELETE key [/V name | /VE | /VA] [/F]
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use utils::*;
os2::entry!(main);

unsafe extern "C" {
    #[link_name = "REGISTRY.RegOpenKeyExA"]
    fn open(root: u32, key: *const u8, options: u32, access: u32, h: &mut u32) -> u32;
    #[link_name = "REGISTRY.RegCreateKeyExA"]
    fn create(root: u32, key: *const u8, r: u32, class: u32, options: u32, access: u32, sa: u32, h: &mut u32, made: u32) -> u32;
    #[link_name = "REGISTRY.RegCloseKey"]
    fn close(h: u32) -> u32;
    #[link_name = "REGISTRY.RegDeleteKeyA"]
    fn delete_key(h: u32, name: *const u8) -> u32;
    #[link_name = "REGISTRY.RegDeleteValueA"]
    fn delete_value(h: u32, name: *const u8) -> u32;
    #[link_name = "REGISTRY.RegEnumKeyExA"]
    fn enum_key(h: u32, i: u32, name: *mut u8, n: &mut u32, r: u32, class: u32, cc: u32, time: u32) -> u32;
    #[link_name = "REGISTRY.RegEnumValueA"]
    fn enum_value(h: u32, i: u32, name: *mut u8, n: &mut u32, r: u32, ty: &mut u32, data: *mut u8, len: &mut u32) -> u32;
    #[link_name = "REGISTRY.RegQueryValueExA"]
    fn query(h: u32, name: *const u8, r: u32, ty: &mut u32, data: *mut u8, len: &mut u32) -> u32;
    #[link_name = "REGISTRY.RegSetValueExA"]
    fn set(h: u32, name: *const u8, r: u32, ty: u32, data: *const u8, len: u32) -> u32;
}

const TYPES: [&str; 12] = [
    "REG_NONE", "REG_SZ", "REG_EXPAND_SZ", "REG_BINARY", "REG_DWORD", "REG_DWORD_BIG_ENDIAN", "REG_LINK", "REG_MULTI_SZ", "REG_RESOURCE_LIST", "REG_FULL_RESOURCE_DESCRIPTOR", "REG_RESOURCE_REQUIREMENTS_LIST", "REG_QWORD",
];
const ROOTS: [(&str, &str, u32); 5] = [
    ("HKCR", "HKEY_CLASSES_ROOT", 0x8000_0000),
    ("HKCU", "HKEY_CURRENT_USER", 0x8000_0001),
    ("HKLM", "HKEY_LOCAL_MACHINE", 0x8000_0002),
    ("HKU", "HKEY_USERS", 0x8000_0003),
    ("HKCC", "HKEY_CURRENT_CONFIG", 0x8000_0005),
];

fn z(s: &str) -> Vec<u8> {
    let mut v = os2::text_bytes(&s).into_owned();
    v.push(0);
    v
}

fn text(b: &[u8]) -> String {
    b.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect()
}

fn fail(m: &str) -> u32 {
    eprint(&format!("\r\nERROR: {m}\r\n"));
    1
}

const MISSING: &str = "The system was unable to find the specified registry key or value.";

fn usage() -> u32 {
    out(concat!(
        "REG reads and changes the registry.\r\n",
        "Syntax:\r\n",
        "  REG QUERY key [/V name | /VE] [/S]\r\n",
        "  REG ADD key [/V name | /VE] [/T type] [/S separator] [/D data] [/F]\r\n",
        "  REG DELETE key [/V name | /VE | /VA] [/F]\r\n",
        "where:\r\n",
        "  key   Is HKLM, HKCU, HKCR, HKU or HKCC and a path (HKLM\\Software\\...).\r\n",
        "  /V    Names a value; /VE is the key's default one, /VA all of them.\r\n",
        "  /S    With QUERY: shows the keys below too. With ADD: what separates the\r\n",
        "        strings of a REG_MULTI_SZ (else \\0).\r\n",
        "  /T    REG_SZ (else), REG_EXPAND_SZ, REG_MULTI_SZ, REG_DWORD, REG_BINARY...\r\n",
        "  /F    Does not ask.\r\n",
    ));
    1
}

/// A value's data as REG shows it.
fn shown(ty: u32, d: &[u8]) -> String {
    match (ty, d.len()) {
        (1 | 2 | 6, _) => text(d),
        (4, 4..) => format!("0x{:x}", u32::from_le_bytes([d[0], d[1], d[2], d[3]])),
        (11, 8..) => format!("0x{:x}", u64::from_le_bytes(d[..8].try_into().unwrap())),
        (7, _) => {
            let mut v: Vec<String> = d.split(|&c| c == 0).map(text).collect();
            while v.last().is_some_and(|s| s.is_empty()) {
                v.pop();
            }
            v.join("\\0")
        }
        _ => d.iter().map(|b| format!("{b:02X}")).collect(),
    }
}

fn line(name: &str, ty: u32, d: &[u8]) {
    let name = if name.is_empty() { "(Default)" } else { name };
    let t = TYPES.get(ty as usize).map_or_else(|| ty.to_string(), |t| t.to_string());
    outln(&format!("    {name}    {t}    {}", shown(ty, d)));
}

fn ty_of(t: &str) -> u32 {
    TYPES.iter().position(|x| x.eq_ignore_ascii_case(t)).map_or_else(|| t.parse().unwrap_or(3), |i| i as u32)
}

fn value(h: u32, name: &str) -> Option<(u32, Vec<u8>)> {
    let n = z(name);
    let (mut ty, mut len) = (0, 0);
    if unsafe { query(h, n.as_ptr(), 0, &mut ty, core::ptr::null_mut(), &mut len) } != 0 {
        return None;
    }
    let mut d = alloc::vec![0u8; len as usize + 2];
    let mut len = d.len() as u32;
    if unsafe { query(h, n.as_ptr(), 0, &mut ty, d.as_mut_ptr(), &mut len) } != 0 {
        return None;
    }
    d.truncate(len as usize);
    Some((ty, d))
}

fn names(h: u32, keys: bool) -> Vec<String> {
    let mut v = Vec::new();
    for i in 0.. {
        let mut b = alloc::vec![0u8; 16384];
        let mut n = b.len() as u32;
        let rc = unsafe {
            if keys {
                enum_key(h, i, b.as_mut_ptr(), &mut n, 0, 0, 0, 0)
            } else {
                let (mut ty, mut len) = (0, 0);
                enum_value(h, i, b.as_mut_ptr(), &mut n, 0, &mut ty, core::ptr::null_mut(), &mut len)
            }
        };
        if rc != 0 && rc != 234 {
            break;
        }
        v.push(text(&b));
    }
    v
}

struct Key {
    root: u32,
    sub: String,
    full: String,
}

fn key(s: &str) -> Option<Key> {
    let s = s.trim_end_matches('\\');
    let (r, sub) = s.split_once('\\').unwrap_or((s, ""));
    let r = ROOTS.iter().find(|x| x.0.eq_ignore_ascii_case(r) || x.1.eq_ignore_ascii_case(r))?;
    let full = if sub.is_empty() { r.1.to_string() } else { format!("{}\\{sub}", r.1) };
    Some(Key { root: r.2, sub: sub.to_string(), full })
}

impl Key {
    fn open(&self) -> Option<u32> {
        let (mut h, k) = (0, z(&self.sub));
        (unsafe { open(self.root, k.as_ptr(), 0, 0xf003f, &mut h) } == 0).then_some(h)
    }
    fn below(&self, n: &str) -> Key {
        Key { root: self.root, sub: if self.sub.is_empty() { n.to_string() } else { format!("{}\\{n}", self.sub) }, full: format!("{}\\{n}", self.full) }
    }
}

/// Shows a key; how many values were found.
fn show(k: &Key, name: Option<&str>, all: bool) -> Option<u32> {
    let h = k.open()?;
    let mut found = 0;
    let list: Vec<(String, u32, Vec<u8>)> = match name {
        Some(n) => value(h, n).map(|(t, d)| (n.to_string(), t, d)).into_iter().collect(),
        None => names(h, false).into_iter().filter_map(|n| value(h, &n).map(|(t, d)| (n, t, d))).collect(),
    };
    if !list.is_empty() || name.is_none() {
        outln("");
        outln(&k.full);
        list.iter().for_each(|(n, t, d)| line(n, *t, d));
        found += list.len() as u32;
    }
    for n in if name.is_none() || all { names(h, true) } else { Vec::new() } {
        let b = k.below(&n);
        if all {
            found += show(&b, name, true).unwrap_or(0);
        } else {
            outln(&b.full);
        }
    }
    unsafe { close(h) };
    Some(found)
}

fn delete_all(k: &Key) -> u32 {
    let Some(h) = k.open() else { return 2 };
    let subs = names(h, true);
    unsafe { close(h) };
    for n in subs {
        let rc = delete_all(&k.below(&n));
        if rc != 0 {
            return rc;
        }
    }
    let s = z(&k.sub);
    unsafe { delete_key(k.root, s.as_ptr()) }
}

fn main(s: &os2::Startup) -> u32 {
    let a = args(s);
    let (Some(what), Some(k)) = (a.first(), a.get(1)) else { return usage() };
    let Some(k) = key(k) else { return fail("Invalid key name.") };
    let (mut name, mut all, mut force, mut sep, mut ty, mut data) = (None::<String>, false, false, None, 1, String::new());
    let what = what.to_ascii_uppercase();
    let mut i = 2;
    while i < a.len() {
        let next = a.get(i + 1).cloned();
        let mut took = true;
        match a[i].to_ascii_uppercase().as_str() {
            "/V" => name = next,
            "/T" => ty = ty_of(&next.unwrap_or_default()),
            "/D" => data = next.unwrap_or_default(),
            "/S" if what == "ADD" => sep = next,
            o => {
                took = false;
                match o {
                    "/VE" => name = Some(String::new()),
                    "/S" | "/VA" => all = true,
                    "/F" => force = true,
                    _ => return fail("Invalid syntax."),
                }
            }
        }
        i += 1 + took as usize;
    }
    match what.as_str() {
        "QUERY" => match show(&k, name.as_deref(), all) {
            None => fail(MISSING),
            Some(0) if name.is_some() => fail(MISSING),
            _ => {
                outln("");
                0
            }
        },
        "ADD" => {
            let (mut h, s) = (0, z(&k.sub));
            if unsafe { create(k.root, s.as_ptr(), 0, 0, 0, 0xf003f, 0, &mut h, 0) } != 0 {
                return fail("The key could not be made.");
            }
            if name.is_some() || !data.is_empty() {
                let n = name.unwrap_or_default();
                if !force && value(h, &n).is_some() && !yes(&format!("Value {n} exists, overwrite (Yes/No)? ")) {
                    return 1;
                }
                let d = match ty {
                    4 | 11 => {
                        let v = data.strip_prefix("0x").or(data.strip_prefix("0X")).map_or_else(|| data.parse().ok(), |h| u64::from_str_radix(h, 16).ok());
                        let Some(v) = v else { return fail("Invalid data for the type.") };
                        v.to_le_bytes()[..if ty == 4 { 4 } else { 8 }].to_vec()
                    }
                    3 => {
                        let b = data.as_bytes();
                        (0..b.len() / 2).filter_map(|i| u8::from_str_radix(data.get(i * 2..i * 2 + 2)?, 16).ok()).collect()
                    }
                    7 => {
                        let mut v = z(&data.split(sep.as_deref().unwrap_or("\\0")).collect::<Vec<_>>().join("\0"));
                        v.push(0);
                        v
                    }
                    _ => z(&data),
                };
                if unsafe { set(h, z(&n).as_ptr(), 0, ty, d.as_ptr(), d.len() as u32) } != 0 {
                    return fail("The value could not be set.");
                }
            }
            unsafe { close(h) };
            outln("The operation completed successfully.");
            0
        }
        "DELETE" => {
            let Some(h) = k.open() else { return fail(MISSING) };
            let what = name.clone().unwrap_or_else(|| k.full.clone());
            if !force && !yes(&format!("Permanently delete {what} (Yes/No)? ")) {
                return 1;
            }
            let rc = match &name {
                Some(n) => unsafe { delete_value(h, z(n).as_ptr()) },
                None if all => names(h, false).iter().map(|n| unsafe { delete_value(h, z(n).as_ptr()) }).max().unwrap_or(0),
                None => delete_all(&k),
            };
            unsafe { close(h) };
            if rc != 0 {
                return fail(MISSING);
            }
            outln("The operation completed successfully.");
            0
        }
        _ => usage(),
    }
}
