//! COM classes without registration: those the program's manifest
//! declares (its resource 24, 1, or PROGRAM.EXE.manifest), or the
//! manifests of the private assemblies it depends on, next to it as
//! NAME.manifest or NAME\NAME.manifest. Visual Studio's debugger has the
//! proxies of its interfaces that way only.
//!
//! Read once, at the first class or interface looked for. Contexts a
//! program makes itself (CreateActCtx) don't count, nor do assemblies of
//! WinSxS.

use alloc::{string::String, vec::Vec};

use crate::com::{parse_guid, Guid};
use crate::Global;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetModuleFileNameW"]
    fn GetModuleFileNameW(h: usize, buf: *mut u16, n: u32) -> u32;
    #[link_name = "W32KERN.FindResourceW"]
    fn FindResourceW(h: usize, name: *const u16, ty: *const u16) -> usize;
    #[link_name = "W32KERN.LoadResource"]
    fn LoadResource(h: usize, r: usize) -> usize;
    #[link_name = "W32KERN.LockResource"]
    fn LockResource(h: usize) -> *const u8;
    #[link_name = "W32KERN.SizeofResource"]
    fn SizeofResource(h: usize, r: usize) -> u32;
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, how: u32, attrs: u32, template: u32) -> u32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: u32, high: *mut u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, buf: *mut u8, n: u32, got: *mut u32, ov: usize) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> u32;
}

struct Found {
    /// Classes and their DLLs (with the NUL).
    classes: Vec<(Guid, Vec<u16>, String)>,
    /// Interfaces and their proxies' classes.
    proxies: Vec<(Guid, Guid)>,
}

static FOUND: Global<Option<Found>> = Global::new(None);

fn with<R>(f: impl Fn(&Found) -> Option<R>) -> Option<R> {
    if let Some(r) = FOUND.with(|v| v.as_ref().map(&f)) {
        return r;
    }
    // (Outside the lock: files are read.)
    let new = load();
    FOUND.with(|v| f(v.get_or_insert(new)))
}

/// The DLL of a class the program's manifests declare.
pub fn class(g: &Guid) -> Option<Vec<u16>> {
    with(|f| f.classes.iter().find(|c| c.0 == *g).map(|c| c.1.clone()))
}

/// Such a class's threading model, as the manifest says it.
pub fn model(g: &Guid) -> Option<String> {
    with(|f| f.classes.iter().find(|c| c.0 == *g).map(|c| c.2.clone()))
}

/// An interface's proxy class.
pub fn proxy(iid: &Guid) -> Option<Guid> {
    with(|f| f.proxies.iter().find(|p| p.0 == *iid).map(|p| p.1))
}

fn load() -> Found {
    let mut found = Found { classes: Vec::new(), proxies: Vec::new() };
    let mut path = alloc::vec![0u16; 300];
    let n = unsafe { GetModuleFileNameW(0, path.as_mut_ptr(), 300) } as usize;
    if n == 0 || n >= 300 {
        return found;
    }
    path.truncate(n);
    let dir = path.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1);
    let own = resource().or_else(|| read(&join(&path, ".manifest")));
    path.truncate(dir);
    let mut todo = own.map_or(Vec::new(), |text| take(&text, &path, &mut found));
    let mut done: Vec<String> = Vec::new();
    while let Some(name) = todo.pop() {
        if done.iter().any(|d| d.eq_ignore_ascii_case(&name)) || done.len() > 100 {
            continue;
        }
        let near = join(&path, &alloc::format!("{name}.manifest"));
        let sub = join(&path, &alloc::format!("{name}\\"));
        if let Some(text) = read(&near) {
            todo.extend(take(&text, &path, &mut found));
        } else if let Some(text) = read(&join(&sub, &alloc::format!("{name}.manifest"))) {
            todo.extend(take(&text, &sub, &mut found));
        }
        done.push(name);
    }
    if crate::tracing() && !(found.classes.is_empty() && found.proxies.is_empty()) {
        crate::trace(format_args!("the manifests declare {} classes, {} interfaces", found.classes.len(), found.proxies.len()));
    }
    found
}

fn join(a: &[u16], b: &str) -> Vec<u16> {
    a.iter().copied().chain(b.encode_utf16()).collect()
}

fn resource() -> Option<Vec<u8>> {
    unsafe {
        let r = FindResourceW(0, 1 as *const u16, 24 as *const u16);
        if r == 0 {
            return None;
        }
        let p = LockResource(LoadResource(0, r));
        (!p.is_null()).then(|| core::slice::from_raw_parts(p, SizeofResource(0, r) as usize).to_vec())
    }
}

fn read(path: &[u16]) -> Option<Vec<u8>> {
    let path: Vec<u16> = path.iter().copied().chain([0]).collect();
    unsafe {
        let h = CreateFileW(path.as_ptr(), 0x8000_0000, 1, 0, 3, 0, 0);
        if h == u32::MAX {
            return None;
        }
        let n = GetFileSize(h, core::ptr::null_mut());
        let mut b = alloc::vec![0u8; if n > 4 << 20 { 0 } else { n as usize }];
        let mut got = 0;
        let ok = ReadFile(h, b.as_mut_ptr(), b.len() as u32, &mut got, 0) != 0;
        CloseHandle(h);
        b.truncate(got as usize);
        ok.then_some(b)
    }
}

/// What a manifest declares, its files in `dir`; the assemblies it
/// depends on.
fn take(text: &[u8], dir: &[u16], found: &mut Found) -> Vec<String> {
    let text = String::from_utf8_lossy(text);
    let (mut needs, mut depends, mut file) = (Vec::new(), false, None);
    let mut rest = &text[..];
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        if rest.starts_with("!--") {
            let Some(end) = rest.find("-->") else { break };
            rest = &rest[end..];
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        rest = &rest[end..];
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let closes = tag.starts_with('/');
        let name = if closes { &tag[1..] } else { name };
        match name.trim().rsplit(':').next().unwrap_or("") {
            "dependentAssembly" => depends = !closes,
            "assemblyIdentity" if depends => needs.extend(attribute(tag, "name").map(String::from)),
            "file" => file = if closes || tag.ends_with('/') { None } else { attribute(tag, "name") },
            "comClass" => {
                if let (Some(g), Some(f)) = (guid(tag, "clsid"), file) {
                    let mut p = join(dir, f);
                    p.push(0);
                    found.classes.push((g, p, String::from(attribute(tag, "threadingModel").unwrap_or(""))));
                }
            }
            "comInterfaceExternalProxyStub" => {
                if let (Some(i), Some(c)) = (guid(tag, "iid"), guid(tag, "proxyStubClsid32")) {
                    found.proxies.push((i, c));
                }
            }
            // (The file is its own proxy DLL, its class the interface's IID
            // unless it says otherwise.)
            "comInterfaceProxyStub" => {
                if let (Some(i), Some(f)) = (guid(tag, "iid"), file) {
                    let c = guid(tag, "proxyStubClsid32").unwrap_or(i);
                    let mut p = join(dir, f);
                    p.push(0);
                    found.proxies.push((i, c));
                    found.classes.push((c, p, String::from("Both")));
                }
            }
            _ => {}
        }
    }
    needs
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(i) = tag[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let after = tag[from..].trim_start();
        if !tag[..at].ends_with(char::is_whitespace) || !after.starts_with('=') {
            continue;
        }
        let v = after[1..].trim_start();
        let q = v.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        return v[1..].split(q).next();
    }
    None
}

fn guid(tag: &str, name: &str) -> Option<Guid> {
    let v: Vec<u16> = attribute(tag, name)?.encode_utf16().collect();
    parse_guid(&v)
}
